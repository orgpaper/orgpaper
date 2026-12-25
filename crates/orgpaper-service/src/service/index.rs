use super::*;

impl OrgService {
    // -- indexing -----------------------------------------------------------

    /// (Re)index one file from its current disk content.
    pub fn index_file(&self, path: &Path) -> Result<usize, String> {
        let path = canon_path(path);
        let text = fsio::read_text(&path)?;
        let hash = fsio::hash_text(&text);
        self.index_text(&path, &text, hash)
    }

    pub fn index_text(&self, path: &Path, text: &str, hash: u64) -> Result<usize, String> {
        let path = canon_path(path);
        let core = self.effective_core_config(&path, text);
        let doc = orgcst::parse_with(text, &core.parse_config());
        let entries = extract_entries(&doc, &path, &core);
        let bodies: Vec<String> = entries.iter().map(|e| entry_body(text, e)).collect();
        let category = doc.category().map(|s| s.trim().to_string());
        let doc_title = crate::config::doc_title_from_text(text);
        let n = entries.len();
        self.index.upsert_file(
            &path,
            hash,
            &entries,
            &bodies,
            category.as_deref(),
            doc_title.as_deref(),
        )?;
        Ok(n)
    }

    /// The core config effective for one file: the global config
    /// with `#+SETUPFILE:` TODO sequences merged in (the file's own
    /// `#+TODO:` lines still win inside its document, per orgcst
    /// resolution). Setup chains are depth-capped and cycle-safe;
    /// an unreadable or cyclic setup file leaves the global config
    /// in effect (the file still indexes).
    pub fn effective_core_config(&self, path: &Path, text: &str) -> CoreConfig {
        let base = self.config().core.clone();
        let mut visited: HashSet<PathBuf> = HashSet::new();
        visited.insert(canon_path(path));
        let mut merged: Option<Vec<orgpaper_core::config::TodoSequenceCfg>> = None;
        let mut queue: Vec<PathBuf> = setup_files_of(text, path);
        let mut depth = 0;
        while let Some(p) = queue.first().cloned() {
            queue.remove(0);
            let cp = canon_path(&p);
            if visited.contains(&cp) || depth >= 8 {
                continue;
            }
            visited.insert(cp.clone());
            depth += 1;
            let Ok(stext) = fsio::read_text(&p) else {
                continue;
            };
            let sdoc = orgcst::parse_with(&stext, &base.parse_config());
            let seqs = CoreConfig::sequences_from_orgcst(sdoc.config().todo_sequences());
            if !seqs.is_empty() {
                let has_todo_line = stext.lines().any(|l| {
                    // Byte-index slicing would panic when a
                    // multi-byte character crosses the cut; compare
                    // on a lowercased prefix instead.
                    l.trim_start()
                        .get(..6)
                        .map(|p| p.eq_ignore_ascii_case("#+todo"))
                        .unwrap_or(false)
                });
                if has_todo_line {
                    merged = Some(seqs);
                }
            }
            for sub in setup_files_of(&stext, &p) {
                if !visited.contains(&canon_path(&sub)) {
                    queue.push(sub);
                }
            }
        }
        match merged {
            Some(seqs) => {
                let mut cfg = base;
                cfg.todo = seqs;
                cfg
            }
            None => base,
        }
    }

    /// Scan `org_dir`: reindex changed Org files, drop vanished ones.
    /// Returns the number of indexed entries.
    pub fn rescan_all(&self) -> Result<usize, String> {
        let on_disk: HashSet<PathBuf> = self
            .org_files()
            .into_iter()
            .map(|p| canon_path(&p))
            .collect();
        let mut total = 0usize;
        for f in &on_disk {
            let Ok(hash) = fsio::hash_file(f) else {
                continue;
            };
            if self.index.file_hash(f) != Some(hash) {
                if let Ok(n) = self.index_file(f) {
                    total += n;
                }
            }
        }
        for f in self.index.all_file_paths() {
            if !on_disk.contains(&f) {
                let _ = self.index.delete_file(&f);
            }
        }
        if let Ok(mut done) = self.rescan_done.lock() {
            *done = true;
        }
        Ok(total)
    }

    pub fn start_watcher(&self, debounce_ms: u64) -> Result<(), String> {
        if self._watcher.lock().map(|w| w.is_some()).unwrap_or(false) {
            return Ok(());
        }
        let (rx, handle) = spawn_watcher(
            self.config().org_dir.clone(),
            Duration::from_millis(debounce_ms),
        )?;
        *self.watcher_rx.lock().map_err(|_| "lock poisoned")? = Some(rx);
        *self._watcher.lock().map_err(|_| "lock poisoned")? = Some(handle);
        Ok(())
    }

    /// Drain pending watcher batches, reindexing changed files. Own writes
    /// are suppressed by the index hash comparison. The app's bridge calls
    /// this periodically and forwards the events to views.
    pub fn poll_events(&self) -> Vec<ServiceEvent> {
        let mut events = Vec::new();
        if let Ok(mut done) = self.rescan_done.lock() {
            if *done {
                *done = false;
                events.push(ServiceEvent::Rescanned);
            }
        }
        let batches: Vec<Vec<PathBuf>> = {
            let guard = match self.watcher_rx.lock() {
                Ok(g) => g,
                Err(_) => return events,
            };
            let Some(rx) = guard.as_ref() else {
                return events;
            };
            let mut acc = Vec::new();
            while let Ok(batch) = rx.try_recv() {
                acc.push(batch);
            }
            acc
        };
        let mut changed: HashSet<PathBuf> = HashSet::new();
        for b in batches {
            changed.extend(b);
        }
        for path in changed {
            if !path_is_org(&path) {
                continue;
            }
            let path = canon_path(&path);
            if !path.exists() {
                let _ = self.index.delete_file(&path);
                events.push(ServiceEvent::Removed(path));
                continue;
            }
            let Ok(hash) = fsio::hash_file(&path) else {
                continue;
            };
            if self.index.file_hash(&path) == Some(hash) {
                continue; // our own write (or no-op touch)
            }
            if self.index_file(&path).is_ok() {
                events.push(ServiceEvent::ExternalChange(path));
            }
        }
        events
    }

}

/// The entry's own-section-plus-subtree text between the heading
/// line and the subtree end — the FTS body. Kept verbatim (planning
/// line and PROPERTIES drawer included) so byte offsets into the
/// file stay meaningful: `search_body` derives the caret offset of
/// a hit as `heading_end + index in this body`.
fn entry_body(text: &str, e: &Entry) -> String {
    text.get(e.heading_end.min(text.len())..e.subtree_end.min(text.len()))
        .unwrap_or("")
        .to_string()
}
