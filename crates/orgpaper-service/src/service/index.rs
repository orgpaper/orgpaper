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
    /// with the `#+SETUPFILE:` chain merged in — TODO sequences
    /// (the file's own `#+TODO:` lines still win inside its
    /// document, per orgcst resolution), plus `#+FILETAGS:`,
    /// `#+PROPERTY:`, `#+PRIORITIES:` and exclusive `#+TAGS:`
    /// groups, which core applies under the document's own
    /// declarations. Setup chains are depth-capped and cycle-safe;
    /// an unreadable or cyclic setup file contributes nothing
    /// (the file still indexes).
    pub fn effective_core_config(&self, path: &Path, text: &str) -> CoreConfig {
        let base = self.config().core.clone();
        let mut visited: HashSet<PathBuf> = HashSet::new();
        visited.insert(canon_path(path));
        let mut merged: Option<Vec<orgpaper_core::config::TodoSequenceCfg>> = None;
        let mut setup_file_tags: Vec<String> = Vec::new();
        let mut setup_file_properties: Vec<(String, String)> = Vec::new();
        let mut setup_priority_range: Option<(
            orgpaper_core::model::Priority,
            orgpaper_core::model::Priority,
            orgpaper_core::model::Priority,
        )> = None;
        let mut setup_tag_groups: Vec<orgpaper_core::config::SetupTagGroupCfg> = Vec::new();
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
            for t in sdoc.file_tags() {
                let name = t.name().to_string();
                if !setup_file_tags.iter().any(|x| x.eq_ignore_ascii_case(&name)) {
                    setup_file_tags.push(name);
                }
            }
            for (p, _) in sdoc.file_properties() {
                let pair = (p.base_key().to_string(), p.value().to_string());
                if !setup_file_properties.contains(&pair) {
                    setup_file_properties.push(pair);
                }
            }
            if setup_priority_range.is_none() {
                if let Some(r) = sdoc.priority_range() {
                    if r.problem().is_none() {
                        setup_priority_range = Some((
                            orgpaper_core::model::Priority::from_atom(r.highest),
                            orgpaper_core::model::Priority::from_atom(r.lowest),
                            orgpaper_core::model::Priority::from_atom(r.default),
                        ));
                    }
                }
            }
            if let Some(declared) = sdoc.declared_tags() {
                for decl in declared.entries() {
                    if let orgcst::TagDeclaration::Group(g) = decl {
                        if g.kind() == orgcst::TagGroupKind::Exclusive {
                            setup_tag_groups.push(orgpaper_core::config::SetupTagGroupCfg {
                                members: g
                                    .members()
                                    .iter()
                                    .map(|t| t.name().to_string())
                                    .collect(),
                            });
                        }
                    }
                }
            }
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
        let mut cfg = base;
        if let Some(seqs) = merged {
            cfg.todo = seqs;
        }
        cfg.setup_file_tags = setup_file_tags;
        cfg.setup_file_properties = setup_file_properties;
        cfg.setup_priority_range = setup_priority_range;
        cfg.setup_tag_groups = setup_tag_groups;
        cfg
    }

    /// Emit one batch to subscribers, or queue it as backlog when
    /// nobody is subscribed (one locked batch, so a rescan batch
    /// stays contiguous with its `Rescanned` last).
    pub(super) fn queue_pending(&self, events: &[ServiceEvent]) {
        bus_emit(&self.event_bus, events);
    }

    pub(super) fn drain_pending(&self) -> Vec<ServiceEvent> {
        match self.event_bus.lock() {
            Ok(mut bus) => bus.backlog.drain(..).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Subscribe to the push bus. Events emitted before the first
    /// subscription (startup rescan, launch protocol URL) are
    /// replayed from the backlog in order.
    pub fn subscribe_events(&self) -> async_channel::Receiver<ServiceEvent> {
        let (tx, rx) = async_channel::unbounded::<ServiceEvent>();
        if let Ok(mut bus) = self.event_bus.lock() {
            for ev in bus.backlog.drain(..) {
                let _ = tx.try_send(ev);
            }
            bus.senders.push(tx);
        }
        rx
    }

    /// Scan `org_dir`: reindex changed Org files, drop vanished ones.
    /// Returns the number of indexed entries. Emits one pending
    /// batch: per-file `Created`/`ExternalChange`/`Removed`, then
    /// `Rescanned` as the batch barrier.
    pub fn rescan_all(&self) -> Result<usize, String> {
        let on_disk: HashSet<PathBuf> = self
            .org_files()
            .into_iter()
            .map(|p| canon_path(&p))
            .collect();
        let mut total = 0usize;
        let mut events: Vec<ServiceEvent> = Vec::new();
        for f in &on_disk {
            let indexed_hash = self.index.file_hash(f);
            let Ok(hash) = fsio::hash_file(f) else {
                continue;
            };
            if indexed_hash == Some(hash) {
                continue;
            }
            match self.index_file(f) {
                Ok(n) => {
                    total += n;
                    events.push(if indexed_hash.is_some() {
                        ServiceEvent::ExternalChange(f.clone())
                    } else {
                        ServiceEvent::Created(f.clone())
                    });
                }
                Err(_) => {
                    if indexed_hash.is_none() {
                        events.push(ServiceEvent::Created(f.clone()));
                    }
                }
            }
        }
        for f in self.index.all_file_paths() {
            if !on_disk.contains(&f) {
                let _ = self.index.delete_file(&f);
                events.push(ServiceEvent::Removed(f));
            }
        }
        events.push(ServiceEvent::Rescanned);
        self.queue_pending(&events);
        Ok(total)
    }

    /// Classify one debounced watcher batch into typed events,
    /// reindexing what the index needs. Hidden paths (leading dot
    /// in the file name) are skipped: the Files tree never shows
    /// them. Existence events (`Created`/`Removed`) are filesystem
    /// facts and fire regardless of index state; `ExternalChange`
    /// fires only for a previously indexed file whose reindex
    /// succeeded. Directories produce no event on creation (their
    /// removal does, as `Removed`).
    pub(super) fn classify_paths(&self, changed: HashSet<PathBuf>) -> Vec<ServiceEvent> {
        let mut events = Vec::new();
        for path in changed {
            let hidden = path
                .file_name()
                .map(|n| n.to_string_lossy().starts_with('.'))
                .unwrap_or(false);
            if hidden {
                continue;
            }
            let path = canon_path(&path);
            if !path.exists() {
                if self.index.file_hash(&path).is_some() {
                    let _ = self.index.delete_file(&path);
                }
                events.push(ServiceEvent::Removed(path));
                continue;
            }
            let is_dir = std::fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false);
            if is_dir {
                continue;
            }
            let indexed_hash = self.index.file_hash(&path);
            if indexed_hash.is_none() {
                if let Ok(hash) = fsio::hash_file(&path) {
                    if self.index.file_hash(&path) != Some(hash) {
                        let _ = self.index_file(&path);
                    }
                }
                events.push(ServiceEvent::Created(path));
                continue;
            }
            if !path_is_org(&path) {
                continue;
            }
            let Ok(hash) = fsio::hash_file(&path) else {
                continue;
            };
            if indexed_hash == Some(hash) {
                continue; // our own write (or no-op touch)
            }
            if self.index_file(&path).is_ok() {
                events.push(ServiceEvent::ExternalChange(path));
            }
        }
        events
    }

    /// Start the directory watcher plus its classification pump:
    /// a dedicated thread blocks on the debounced path batches,
    /// classifies and reindexes them, and pushes the typed events
    /// to the bus. Takes `&Arc<Self>` because the pump thread
    /// owns the service for as long as it runs.
    pub fn start_watcher(self: &Arc<Self>, debounce_ms: u64) -> Result<(), String> {
        if self._watcher.lock().map(|w| w.is_some()).unwrap_or(false) {
            return Ok(());
        }
        let (rx, handle) = spawn_watcher(
            self.config().org_dir.clone(),
            Duration::from_millis(debounce_ms),
        )?;
        let this = Arc::clone(self);
        std::thread::spawn(move || {
            while let Ok(batch) = rx.recv() {
                let changed: HashSet<PathBuf> = batch.into_iter().collect();
                if changed.is_empty() {
                    continue;
                }
                let events = this.classify_paths(changed);
                bus_emit(&this.event_bus, &events);
            }
        });
        *self._watcher.lock().map_err(|_| "lock poisoned")? = Some(handle);
        Ok(())
    }

    /// Drain events queued while nobody was subscribed (the
    /// no-subscriber backlog: service tests and any caller that
    /// prefers polling). With a live subscription, events are
    /// delivered there instead and this returns only what the
    /// subscription missed (nothing, in normal operation).
    /// Classification/reindexing happens on the watcher pump
    /// thread, not here.
    pub fn poll_events(&self) -> Vec<ServiceEvent> {
        self.drain_pending()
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
