use super::*;

impl WorkspaceView {
    pub fn sync_buffer_payload(
        &mut self,
        buffer_id: usize,
        rope: crop::Rope,
        chain: Vec<crate::undo::AppEditSet>,
        base_rev: u64,
        result_rev: u64,
        cx: &mut Context<Self>,
    ) {
        for ed in self.all_editor_entities() {
            if ed.read(cx).buffer.id == buffer_id {
                ed.update(cx, |e, ecx| {
                    e.sync_from_peer(rope.clone(), chain.clone(), base_rev, result_rev, ecx)
                });
            }
        }
    }

    /// Wholesale rope adoption for reload-style syncs (no chain).
    pub fn sync_buffer_rope(
        &mut self,
        buffer_id: usize,
        rope: crop::Rope,
        result_rev: u64,
        cx: &mut Context<Self>,
    ) {
        for ed in self.all_editor_entities() {
            if ed.read(cx).buffer.id == buffer_id {
                ed.update(cx, |e, ecx| {
                    e.sync_from_peer(rope.clone(), Vec::new(), u64::MAX, result_rev, ecx)
                });
            }
        }
    }

    // -- shared per-file undo history ---------------------------------

    pub(super) fn history_for_file(&mut self, canon: &Path) -> crate::undo::HistoryHandle {
        if let Some(h) = self.histories.get(canon) {
            return h.clone();
        }
        const MAX_HISTORIES: usize = 64;
        if self.histories.len() >= MAX_HISTORIES
            && let Some(old) = self.history_order.first().cloned()
        {
            self.history_order.remove(0);
            self.histories.remove(&old);
        }
        let h = crate::undo::new_history(Some(canon.to_path_buf()));
        self.histories.insert(canon.to_path_buf(), h.clone());
        self.history_order.push(canon.to_path_buf());
        h
    }

    pub(super) fn history_for_path(&self, canon: &Path) -> Option<crate::undo::HistoryHandle> {
        self.histories.get(canon).cloned()
    }

    /// Register `handle` under a new path (write-file-as): drop any
    /// previous registry key for the same handle, adopt the new one.
    pub(super) fn adopt_history(&mut self, canon: &Path, handle: crate::undo::HistoryHandle) {
        let mut stale = Vec::new();
        for (k, v) in &self.histories {
            if std::rc::Rc::ptr_eq(v, &handle) && k != canon {
                stale.push(k.clone());
            }
        }
        for k in stale {
            self.histories.remove(&k);
            self.history_order.retain(|p| p != &k);
        }
        handle.borrow_mut().file = Some(canon.to_path_buf());
        if !self.histories.contains_key(canon) {
            self.histories.insert(canon.to_path_buf(), handle);
            self.history_order.push(canon.to_path_buf());
        }
    }

    /// Save-first for open dirty buffers of `file` (service-op
    /// precondition so the on-disk operation sees buffer text and
    /// the buffer starts the history entry from a saved state).
    pub(super) fn save_first_buffers_of(
        &mut self,
        file: &Path,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let target = canon_or(file.to_path_buf());
        for ed in self.all_editor_entities() {
            let (path, dirty, bid) = {
                let b = &ed.read(cx).buffer;
                (b.path.clone(), b.is_dirty(), b.id)
            };
            let hit = path
                .as_deref()
                .map(|p| canon_or(p.to_path_buf()) == target)
                .unwrap_or(false);
            if hit && dirty {
                let hash = ed.update(cx, |e, _| e.save())?;
                if let Some(h) = hash {
                    self.sync_buffer_saved(bid, h, cx);
                }
            }
        }
        Ok(())
    }

    /// Record a completed single-file service operation (already
    /// written to disk by the service) in the file's shared
    /// history and apply it to open buffers. Buffers must be clean
    /// (save-first beforehand); dirty ones are skipped.
    pub(super) fn record_and_apply_service_edit(
        &mut self,
        file: &Path,
        before: &str,
        edited: &orgpaper_core::ops::Edited,
        label: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if edited.text == before {
            return false;
        }
        let canon = canon_or(file.to_path_buf());
        let hash_before = orgpaper_service::fsio::hash_text(before);
        let hash_after = orgpaper_service::fsio::hash_text(&edited.text);
        // Convert hop chain, capturing replaced text stepwise.
        let mut forward: Vec<crate::undo::AppEditSet> = Vec::new();
        let mut cur = before.to_string();
        for hop in &edited.hops {
            let set = crate::undo::AppEditSet::from_orgcst(hop, &cur);
            cur = set.apply_to_text(&cur);
            forward.push(set);
        }
        if forward.is_empty() || cur != edited.text {
            self.record_snapshot(
                vec![(canon.clone(), before.to_string(), edited.text.clone())],
                label,
                &canon,
                cx,
            );
            return true;
        }
        // Open clean buffers of this file receive the chain; the
        // first one records the history entry.
        let mut targets: Vec<Entity<EditorView>> = Vec::new();
        for ed in self.all_editor_entities() {
            let (path, at_before) = {
                let b = &ed.read(cx).buffer;
                (
                    b.path.clone(),
                    orgpaper_service::fsio::hash_text(&b.snapshot()) == hash_before,
                )
            };
            let hit = at_before
                && path
                    .as_deref()
                    .map(|p| canon_or(p.to_path_buf()) == canon)
                    .unwrap_or(false);
            if hit {
                targets.push(ed);
            }
        }
        if targets.is_empty() {
            let h = self.history_for_file(&canon);
            let mut hb = h.borrow_mut();
            let state_before = hb.current_state;
            let state_after = hb.alloc_state();
            let inverse: Vec<crate::undo::AppEditSet> =
                forward.iter().rev().map(|s| s.inverse()).collect();
            hb.push_entry(crate::undo::HistoryEntry {
                seq: crate::undo::next_seq(),
                origin: crate::undo::Origin::Service,
                label: label.to_string(),
                state_before,
                state_after,
                hash_before: Some(hash_before),
                hash_after: Some(hash_after),
                disk_backed: true,
                caret_before: None,
                caret_after: None,
                kind: crate::undo::HistoryKind::Edits { forward, inverse },
            });
            hb.saved_state = state_after;
            hb.last_own_hash = Some(hash_after);
            return true;
        }
        for (i, ed) in targets.iter().enumerate() {
            let hash_after_c = hash_after;
            ed.update(cx, |e, ecx| {
                let changed = e.apply_history_chain(
                    &forward,
                    i == 0,
                    label,
                    Some(hash_before),
                    Some(hash_after_c),
                    ecx,
                );
                if changed {
                    e.buffer.mark_saved(hash_after_c);
                }
            });
        }
        true
    }

    /// Record a multi-part/multi-file operation as one snapshot
    /// entry in the primary file's history (already written to
    /// disk) and adopt the new texts in clean open buffers.
    /// Non-primary files get their histories reset (their local
    /// undo no longer describes the adopted content).
    pub(super) fn record_snapshot(
        &mut self,
        files: Vec<(PathBuf, String, String)>,
        label: &str,
        primary: &Path,
        cx: &mut Context<Self>,
    ) {
        let canon_primary = canon_or(primary.to_path_buf());
        let snapshots: Vec<crate::undo::FileSnapshot> = files
            .iter()
            .map(|(p, before, after)| crate::undo::FileSnapshot {
                path: canon_or(p.clone()),
                before: before.clone(),
                after: after.clone(),
                hash_before: orgpaper_service::fsio::hash_text(before),
                hash_after: orgpaper_service::fsio::hash_text(after),
            })
            .collect();
        let (hash_before, hash_after) = snapshots
            .iter()
            .find(|s| s.path == canon_primary)
            .map(|s| (s.hash_before, s.hash_after))
            .unwrap_or((0, 0));
        {
            let h = self.history_for_file(&canon_primary);
            let mut hb = h.borrow_mut();
            let state_before = hb.current_state;
            let state_after = hb.alloc_state();
            hb.push_entry(crate::undo::HistoryEntry {
                seq: crate::undo::next_seq(),
                origin: crate::undo::Origin::Service,
                label: label.to_string(),
                state_before,
                state_after,
                hash_before: Some(hash_before),
                hash_after: Some(hash_after),
                disk_backed: true,
                caret_before: None,
                caret_after: None,
                kind: crate::undo::HistoryKind::Snapshot {
                    files: snapshots.clone(),
                },
            });
            hb.saved_state = state_after;
            hb.last_own_hash = Some(hash_after);
        }
        for snap in &snapshots {
            if snap.path != canon_primary {
                let dh = self.history_for_file(&snap.path);
                dh.borrow_mut().reset_to_saved(snap.hash_after);
            }
        }
        // Adopt after-texts in clean open buffers.
        for snap in &snapshots {
            for ed in self.all_editor_entities() {
                let (path, at_before) = {
                    let b = &ed.read(cx).buffer;
                    (
                        b.path.clone(),
                        orgpaper_service::fsio::hash_text(&b.snapshot()) == snap.hash_before,
                    )
                };
                let hit = at_before
                    && path
                        .as_deref()
                        .map(|p| canon_or(p.to_path_buf()) == snap.path)
                        .unwrap_or(false);
                if hit {
                    let after = snap.after.clone();
                    let ha = snap.hash_after;
                    ed.update(cx, |e, ecx| {
                        e.adopt_snapshot_text(after, ecx);
                        e.buffer.mark_saved(ha);
                    });
                }
            }
        }
    }

    /// Execute one history move. Peek-validates first (stacks and
    /// documents untouched on refusal), then applies text/disk
    /// effects, then moves the entry between stacks.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute_entry(
        &mut self,
        handle: &crate::undo::HistoryHandle,
        primary: &Path,
        redo: bool,
        requesting: Option<Entity<EditorView>>,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let entry = {
            let hb = handle.borrow();
            if redo {
                hb.peek_redo().cloned()
            } else {
                hb.peek_undo().cloned()
            }
        }
        .ok_or_else(|| {
            if redo {
                "Nothing to redo"
            } else {
                "Nothing to undo"
            }
            .to_string()
        })?;
        match &entry.kind {
            crate::undo::HistoryKind::Edits { forward, inverse } => {
                let chain: &[crate::undo::AppEditSet] = if redo { forward } else { inverse };
                let base_hash = if redo {
                    entry.hash_before
                } else {
                    entry.hash_after
                };
                let (cur_text, cur_hash) = if entry.disk_backed {
                    let (t, h) = self.service.read_file(primary).map_err(|e| e.to_string())?;
                    if Some(h) != base_hash {
                        return Err(format!(
                            "{} changed on disk since the last operation; \
                             the history entry is kept — revert or fix the file",
                            primary.display()
                        ));
                    }
                    (t, h)
                } else {
                    (String::new(), 0)
                };
                let canon = canon_or(primary.to_path_buf());
                let mut applied: Vec<Entity<EditorView>> = Vec::new();
                for ed in self.all_editor_entities() {
                    let (path, snap_hash_ok) = {
                        let b = &ed.read(cx).buffer;
                        let ok = !entry.disk_backed
                            || base_hash == Some(orgpaper_service::fsio::hash_text(&b.snapshot()));
                        (
                            b.path
                                .as_deref()
                                .map(|p| canon_or(p.to_path_buf()) == canon)
                                .unwrap_or(false),
                            ok,
                        )
                    };
                    if path && snap_hash_ok {
                        applied.push(ed);
                    }
                }
                // Disk first (from the validated disk text), so a
                // failed write leaves buffers and stacks untouched.
                let mut new_hash: Option<u64> = None;
                if entry.disk_backed {
                    let mut text = cur_text.clone();
                    for set in chain {
                        text = set.apply_to_text(&text);
                    }
                    let h = self
                        .service
                        .write_file(primary, &text, Some(cur_hash))
                        .map_err(|e| e.to_string())?;
                    new_hash = Some(h);
                }
                for ed in &applied {
                    let chain_c: Vec<crate::undo::AppEditSet> = chain.to_vec();
                    ed.update(cx, |e, ecx| {
                        e.apply_history_chain(&chain_c, false, "", None, None, ecx);
                        e.unfold_touching_edits(&chain_c);
                    });
                }
                {
                    let mut hb = handle.borrow_mut();
                    if redo {
                        hb.move_redo_to_undo();
                    } else {
                        hb.move_undo_to_redo();
                    }
                    if let Some(h) = new_hash {
                        hb.last_own_hash = Some(h);
                    }
                }
                if let Some(h) = new_hash {
                    for ed in &applied {
                        ed.update(cx, |e, _| e.buffer.mark_saved(h));
                    }
                }
                if let Some(req) = &requesting {
                    let caret = if redo {
                        entry.caret_after
                    } else {
                        entry.caret_before
                    };
                    if let Some((a, hd)) = caret {
                        req.update(cx, |e, _| e.buffer.set_selection(a, hd));
                    }
                }
                if entry.disk_backed {
                    self.refresh_agenda_hits();
                }
                Ok(entry.label.clone())
            }
            crate::undo::HistoryKind::Snapshot { files } => {
                // Validate every file's current hash first.
                let mut currents: Vec<(String, u64)> = Vec::with_capacity(files.len());
                for f in files {
                    let expect = if redo { f.hash_before } else { f.hash_after };
                    let (text, hash) = match self.service.read_file(&f.path) {
                        Ok(v) => v,
                        Err(_) => (String::new(), orgpaper_service::fsio::hash_text("")),
                    };
                    if hash != expect {
                        return Err(format!(
                            "{} changed on disk since the last operation; \
                             the history entry is kept — revert or fix the file",
                            f.path.display()
                        ));
                    }
                    currents.push((text, hash));
                }
                // Non-primary files must not have newer operations.
                let canon_primary = canon_or(primary.to_path_buf());
                for f in files {
                    if f.path != canon_primary
                        && let Some(dh) = self.history_for_path(&f.path)
                        && let Some(top) = dh.borrow().peek_undo().cloned()
                        && top.seq > entry.seq
                    {
                        return Err(format!(
                            "{} has newer changes; undo them first",
                            f.path.display()
                        ));
                    }
                    for ed in self.all_editor_entities() {
                        let (path, dirty) = {
                            let b = &ed.read(cx).buffer;
                            (
                                b.path
                                    .as_deref()
                                    .map(|p| canon_or(p.to_path_buf()) == f.path)
                                    .unwrap_or(false),
                                b.is_dirty(),
                            )
                        };
                        if path && dirty {
                            return Err(format!(
                                "{} has unsaved changes; undo or save them first",
                                f.path.display()
                            ));
                        }
                    }
                }
                // Write disks.
                let mut new_hashes: Vec<u64> = Vec::with_capacity(files.len());
                for (i, f) in files.iter().enumerate() {
                    let target = if redo {
                        f.after.clone()
                    } else {
                        f.before.clone()
                    };
                    let h = self
                        .service
                        .write_file(&f.path, &target, Some(currents[i].1))
                        .map_err(|e| e.to_string())?;
                    new_hashes.push(h);
                }
                {
                    let mut hb = handle.borrow_mut();
                    if redo {
                        hb.move_redo_to_undo();
                    } else {
                        hb.move_undo_to_redo();
                    }
                }
                // Adopt texts in clean open buffers.
                for (i, f) in files.iter().enumerate() {
                    let target = if redo {
                        f.after.clone()
                    } else {
                        f.before.clone()
                    };
                    let (ds, doe, _) = crate::undo::changed_span(&currents[i].0, &target);
                    let base_hash = if redo { f.hash_before } else { f.hash_after };
                    for ed in self.all_editor_entities() {
                        let hit = {
                            let b = &ed.read(cx).buffer;
                            orgpaper_service::fsio::hash_text(&b.snapshot()) == base_hash
                                && b.path
                                    .as_deref()
                                    .map(|p| canon_or(p.to_path_buf()) == f.path)
                                    .unwrap_or(false)
                        };
                        if hit {
                            let ha = new_hashes[i];
                            let t = target.clone();
                            ed.update(cx, |e, ecx| {
                                e.adopt_snapshot_text(t, ecx);
                                e.unfold_for_replaced_range(ds, doe);
                                e.buffer.mark_saved(ha);
                            });
                        }
                    }
                }
                // Primary history bookkeeping when no buffer adopted.
                {
                    let mut hb = handle.borrow_mut();
                    hb.saved_state = hb.current_state;
                    if let Some(pos) = files.iter().position(|f| f.path == canon_primary) {
                        hb.last_own_hash = Some(new_hashes[pos]);
                    }
                }
                self.refresh_agenda_hits();
                Ok(entry.label.clone())
            }
        }
    }

    /// Editor-initiated undo/redo of a disk-backed or snapshot
    /// entry (routed from `EditorView::do_undo`/`do_redo`).
    pub fn execute_history_undo_for_buffer(&mut self, buffer_id: usize, cx: &mut Context<Self>) {
        self.execute_history_for_buffer(buffer_id, false, cx);
    }

    pub fn execute_history_redo_for_buffer(&mut self, buffer_id: usize, cx: &mut Context<Self>) {
        self.execute_history_for_buffer(buffer_id, true, cx);
    }

    fn execute_history_for_buffer(&mut self, buffer_id: usize, redo: bool, cx: &mut Context<Self>) {
        let found = self
            .all_editor_entities()
            .into_iter()
            .find(|ed| ed.read(cx).buffer.id == buffer_id);
        let Some(ed) = found else { return };
        let (path, handle) = {
            let b = &ed.read(cx).buffer;
            (b.path.clone(), b.history_handle())
        };
        let Some(file) = path else { return };
        let canon = canon_or(file);
        match self.execute_entry(&handle, &canon, redo, Some(ed), cx) {
            Ok(label) => self.set_status(
                format!("{} {}", if redo { "Redid" } else { "Undid" }, label),
                cx,
            ),
            Err(m) => self.set_status(m, cx),
        }
        cx.notify();
    }

    /// Agenda selection: the latest service entry overall (undo)
    /// or the earliest undone service entry (redo), refused when
    /// it is not on top of its file's stack (editor changes in
    /// between must be undone/redone in the editor first).
    fn select_agenda_entry(
        &self,
        redo: bool,
    ) -> Result<
        (
            crate::undo::HistoryHandle,
            PathBuf,
            crate::undo::HistoryEntry,
        ),
        String,
    > {
        let all: Vec<(PathBuf, crate::undo::HistoryHandle)> = self
            .histories
            .iter()
            .map(|(p, h)| (p.clone(), h.clone()))
            .collect();
        let (file, seq) = crate::undo::select_service_entry(&all, redo)?;
        let handle = self
            .history_for_path(&file)
            .expect("selected file is registered");
        let entry = {
            let hb = handle.borrow();
            let top = if redo { hb.peek_redo() } else { hb.peek_undo() };
            top.filter(|e| e.seq == seq)
                .cloned()
                .expect("selected entry is the stack top")
        };
        Ok((handle, file, entry))
    }

    pub(super) fn agenda_history_undo(&mut self, cx: &mut Context<Self>) {
        self.agenda_history_move(false, cx);
    }

    pub(super) fn agenda_history_redo(&mut self, cx: &mut Context<Self>) {
        self.agenda_history_move(true, cx);
    }

    fn agenda_history_move(&mut self, redo: bool, cx: &mut Context<Self>) {
        match self.select_agenda_entry(redo) {
            Ok((handle, file, _entry)) => {
                if let Err(e) = self.save_first_buffers_of(&file, cx) {
                    self.set_status(e, cx);
                    return;
                }
                match self.execute_entry(&handle, &file, redo, None, cx) {
                    Ok(label) => self.set_status(
                        format!("{} {}", if redo { "Redid" } else { "Undid" }, label),
                        cx,
                    ),
                    Err(m) => self.set_status(m, cx),
                }
            }
            Err(m) => self.set_status(m, cx),
        }
        cx.notify();
    }

    /// Push effective line-number visibility (global OR per-window
    /// local) into every pane editor. Called on toggles and from
    /// render_panes so splits/buffer changes pick it up.
    pub(super) fn apply_line_numbers(&mut self, cx: &mut Context<Self>) {
        let global = self.line_numbers_global;
        for (win, _) in self.leaves() {
            let on = global || self.line_numbers_local.get(&win).copied().unwrap_or(false);
            let ed = self.pane_editor_for(win);
            ed.update(cx, |e, ecx| e.set_line_numbers(on, ecx));
        }
    }

    pub fn sync_buffer_saved(&mut self, buffer_id: usize, hash: u64, cx: &mut Context<Self>) {
        for ed in self.all_editor_entities() {
            if ed.read(cx).buffer.id == buffer_id {
                ed.update(cx, |e, _| e.sync_saved_from_peer(hash));
            }
        }
    }

    pub fn wire_all_editors(&mut self, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        for ed in self.all_editor_entities() {
            let weak2 = weak.clone();
            ed.update(cx, |e, _| {
                e.context_menu_target = Some(weak2);
            });
        }
    }

    pub(super) fn make_editor(&self, buffer: Buffer, cx: &mut Context<Self>) -> Entity<EditorView> {
        let service = self.service.clone();
        let theme = self.theme;
        // Setup-file aware: the buffer's effective config (its
        // setup's `#+TODO:` vocabulary included), not just global.
        let core_cfg = match buffer.path.as_deref() {
            Some(p) => self.service.effective_core_config(p, &buffer.snapshot()),
            None => self.service.core_config().clone(),
        };
        let aliases = self.service.config().syntax_aliases.clone();
        let source = self.source_mode;
        let entity = cx.new(|ec| {
            let mut e = EditorView::new(buffer, service, theme, ec);
            e.set_core_config(core_cfg);
            e.set_syntax_aliases(aliases);
            e.source_mode = source;
            e
        });
        let weak = cx.weak_entity();
        entity.update(cx, |e, _| {
            e.context_menu_target = Some(weak);
        });
        entity
    }

    pub(super) fn find_or_create_buffer(
        &mut self,
        canon: &Path,
        cx: &mut Context<Self>,
    ) -> Result<usize, String> {
        if let Some(idx) = self
            .editors
            .iter()
            .position(|e| e.read(cx).buffer.path.as_deref() == Some(canon))
        {
            return Ok(idx);
        }
        if canon.is_dir() {
            return Err(format!("{} is a directory", canon.display()));
        }
        let (text, hash) = if canon.exists() {
            self.service.read_file(canon)?
        } else {
            // find-file on a new path: empty buffer, file written on save.
            (String::new(), orgpaper_service::fsio::hash_text(""))
        };
        let id = self.next_buffer_id;
        self.next_buffer_id += 1;
        let mut buffer = Buffer::from_file(id, canon.to_path_buf(), text, hash);
        let history = self.history_for_file(canon);
        {
            // The file may have changed on disk while no buffer was
            // open (watcher events for unopened files only reindex):
            // stored history then no longer describes this text.
            let mut hb = history.borrow_mut();
            match hb.last_own_hash {
                Some(h) if h != hash => hb.reset_to_saved(hash),
                Some(_) => {}
                None => hb.last_own_hash = Some(hash),
            }
        }
        buffer.attach_history(history);
        let entity = self.make_editor(buffer, cx);
        self.editors.push(entity);
        Ok(self.editors.len() - 1)
    }

    /// Open the path-less scratch buffer called `name`, creating it
    /// when no buffer carries that display name yet (Emacs
    /// `get-buffer-or-create` for `C-x b` on a fresh name). Saving
    /// prompts for a file like any scratch buffer; nothing is ever
    /// written under `org_dir` unless the user picks that path in
    /// the write-file prompt.
    pub(super) fn open_named_scratch(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(idx) = self
            .editors
            .iter()
            .position(|e| e.read(cx).buffer.display_name() == name)
        {
            self.switch_to_buffer(idx, window, cx);
            return;
        }
        let id = self.next_buffer_id;
        self.next_buffer_id += 1;
        let buffer = Buffer::new_named_scratch(id, name.to_string(), String::new());
        let entity = self.make_editor(buffer, cx);
        self.editors.push(entity);
        let idx = self.editors.len() - 1;
        self.switch_to_buffer(idx, window, cx);
    }

    pub fn open_file(&mut self, path: &Path, search: Option<SearchOption>, cx: &mut Context<Self>) {
        let canon = canon_or(path.to_path_buf());
        if canon.is_dir() {
            self.show_dir_in_files(&canon, cx);
            return;
        }
        let buf_idx = match self.find_or_create_buffer(&canon, cx) {
            Ok(i) => i,
            Err(e) => {
                self.set_status(e, cx);
                return;
            }
        };
        self.record_file_use(&canon);
        self.display_buffer(buf_idx, cx);
        self.jump_to_search(&search, cx);
        self.expand_dirs_to(&canon);
        self.touch_recent(canon);
        self.mark_stats_dirty(cx);
        cx.notify();
    }

    /// Open a file by replacing the focused window's buffer (plain click /
    /// FindFile semantics). The replaced buffer stays in the buffer list
    /// (dirty or not), so replacing never loses unsaved edits — the user
    /// reaches it again via Buffers / switch-to-buffer. Splits happen
    /// only on explicit request (menu, M-x, window hotkeys).
    pub fn open_file_replace(
        &mut self,
        path: &Path,
        search: Option<SearchOption>,
        cx: &mut Context<Self>,
    ) {
        let canon = canon_or(path.to_path_buf());
        if canon.is_dir() {
            self.show_dir_in_files(&canon, cx);
            return;
        }
        let buf_idx = match self.find_or_create_buffer(&canon, cx) {
            Ok(i) => i,
            Err(e) => {
                self.set_status(e, cx);
                return;
            }
        };
        self.record_file_use(&canon);
        if let Some(w) = self.window_of_buffer(buf_idx) {
            self.win_focus = w;
            self.ensure_pane_editors(cx);
            self.jump_to_search(&search, cx);
            cx.notify();
            return;
        }
        let win = self.focused_leaf();
        self.set_leaf_buffer(win, buf_idx);
        self.win_focus = win;
        self.ensure_pane_editors(cx);
        self.jump_to_search(&search, cx);
        self.expand_dirs_to(&canon);
        self.touch_recent(canon);
        self.mark_stats_dirty(cx);
        cx.notify();
    }

    pub(super) fn touch_recent(&mut self, path: PathBuf) {
        self.recent.retain(|p| p != &path);
        self.recent.insert(0, path);
        self.recent.truncate(10);
    }

    /// Open `path` in a new window split from the focused one:
    /// `horizontal=true` splits to the right, `false` below.
    pub(crate) fn open_in_split(&mut self, path: &Path, horizontal: bool, cx: &mut Context<Self>) {
        let canon = canon_or(path.to_path_buf());
        if canon.is_dir() {
            self.show_dir_in_files(&canon, cx);
            return;
        }
        let buf_idx = match self.find_or_create_buffer(&canon, cx) {
            Ok(i) => i,
            Err(e) => {
                self.set_status(e, cx);
                return;
            }
        };
        self.record_file_use(&canon);
        if self.focused_editor().read(cx).buffer.is_scratch() {
            let win = self.focused_leaf();
            self.set_leaf_buffer(win, buf_idx);
            self.ensure_pane_editors(cx);
            return;
        }
        if self.split_focused_with(horizontal, buf_idx, cx).is_none() {
            let win = self.focused_leaf();
            self.set_leaf_buffer(win, buf_idx);
            self.ensure_pane_editors(cx);
        }
    }

    pub(super) fn kill_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let buf_idx = self.focused_buffer_idx();
        self.kill_buffer_by_index(buf_idx, window, cx);
    }

    pub(super) fn kill_buffer_by_index(
        &mut self,
        buf_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if buf_idx >= self.editors.len() {
            return;
        }
        let (is_scratch, dirty) = {
            let b = &self.editors[buf_idx].read(cx).buffer;
            (b.is_scratch(), b.is_dirty())
        };
        if !is_scratch && dirty {
            self.pending_kill_buffer = Some(buf_idx);
            self.open_confirm(
                "Save modified buffer? (s)ave (d)iscard (c)ancel",
                "kill-buffer",
                window,
                cx,
            );
            return;
        }
        self.remove_buffer(buf_idx, cx);
        self.focus_editor_view(window, cx);
    }

    pub(super) fn remove_buffer(&mut self, buf_idx: usize, cx: &mut Context<Self>) {
        if buf_idx >= self.editors.len() {
            return;
        }
        let dead_id = self.editors[buf_idx].read(cx).buffer.id;
        self.editors.remove(buf_idx);
        if self.editors.is_empty() {
            let id = self.next_buffer_id;
            self.next_buffer_id += 1;
            let scratch = Buffer::new_scratch(id);
            let entity = self.make_editor(scratch, cx);
            self.editors.push(entity);
            let win = self.leaves().first().map(|(w, _)| *w).unwrap_or(0);
            self.win_tree = WinNode::Leaf { id: win, buf: 0 };
            self.win_focus = win;
            self.pane_editors.clear();
            return;
        }
        let replacement = buf_idx.min(self.editors.len() - 1);
        for_each_leaf_mut(&mut self.win_tree, &mut |buf| {
            if *buf > buf_idx {
                *buf -= 1;
            } else if *buf == buf_idx {
                *buf = replacement;
            }
        });
        self.pane_editors
            .retain(|_, e| e.read(cx).buffer.id != dead_id);
        let leaves = self.leaves();
        if !leaves.iter().any(|(id, _)| *id == self.win_focus) {
            self.win_focus = leaves.first().map(|(id, _)| *id).unwrap_or(0);
        }
        self.ensure_pane_editors(cx);
    }

    pub(super) fn any_dirty_file_buffer(&self, cx: &Context<Self>) -> bool {
        self.editors
            .iter()
            .any(|e| !e.read(cx).buffer.is_scratch() && e.read(cx).buffer.is_dirty())
    }

    pub(super) fn save_all_dirty(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        for ed in self.editors.clone() {
            let needs = !ed.read(cx).buffer.is_scratch() && ed.read(cx).buffer.is_dirty();
            if needs {
                let bid = ed.read(cx).buffer.id;
                let hash = ed.update(cx, |e, _| e.save())?;
                if let Some(h) = hash {
                    self.sync_buffer_saved(bid, h, cx);
                }
            }
        }
        Ok(())
    }

    /// Start dragging the divider between children `index - 1` and
    /// `index` of the split at `path`. Weights and the container's
    /// pixel length are snapshotted from the last paint so the drag
    /// math stays stable while the layout moves under the pointer.
    pub(super) fn resize_focused(&mut self, vertical: bool, delta: i32, cx: &mut Context<Self>) {
        // Height resize adjusts stacked (non-horizontal) splits;
        // width resize adjusts side-by-side splits. One step is
        // roughly one line of height / a few columns of width.
        let step = if vertical { 0.08 } else { 0.04 } * delta as f32;
        let focused = self.focused_leaf();
        if resize_path(&mut self.win_tree, focused, !vertical, step) {
            cx.notify();
        } else {
            self.set_status("No split to resize", cx);
        }
    }

    pub(super) fn balance_windows(&mut self, cx: &mut Context<Self>) {
        balance_node(&mut self.win_tree);
        cx.notify();
    }

    /// True when the file changed on disk since it was visited or
    /// last saved (external edit), for the buffer behind `ed`.
    pub(super) fn buffer_changed_on_disk(&self, path: &Path, saved_hash: Option<u64>) -> bool {
        match saved_hash {
            Some(h) => path.is_file() && self.service.disk_hash(path) != Some(h),
            None => false,
        }
    }

    /// `(bid, name)` when `b` is dirty, its file changed on disk
    /// since it was visited/saved (or since the change was last
    /// confirmed for editing — confirming moves the visited
    /// baseline in `saved_hash` to the disk content, see the
    /// EditAnyway answer) — the next edit attempt must ask.
    pub(super) fn edit_conflict(&self, b: &Buffer) -> Option<(usize, String)> {
        if !b.is_dirty() {
            return None;
        }
        let changed = b
            .path
            .as_deref()
            .is_some_and(|p| self.buffer_changed_on_disk(p, b.saved_hash));
        changed.then(|| (b.id, b.display_name()))
    }

    /// Open the changed-on-disk confirmation as an *edit* question:
    /// yes allows editing (and acknowledges this disk content),
    /// it does not save.
    pub(super) fn open_edit_conflict_prompt(
        &mut self,
        bid: usize,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_confirm = Some(ConfirmKind::EditAnyway { bid });
        self.open_confirm_yn(&external_change_prompt(name), window, cx);
    }

    /// If the focused editor buffer has an unconfirmed on-disk
    /// conflict, prompt for it now and return true (the caller
    /// swallows the pending edit).
    pub(super) fn prompt_edit_conflict_if_any(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.pending_confirm.is_some()
            || self.minibuffer.read(cx).is_open()
            || (self.agenda.focused && self.agenda.open)
        {
            return false;
        }
        let ed = self.focused_editor();
        let Some((bid, name)) = self.edit_conflict(&ed.read(cx).buffer) else {
            return false;
        };
        self.open_edit_conflict_prompt(bid, &name, window, cx);
        true
    }

    pub(super) fn save_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        if ed.read(cx).buffer.path.is_none() {
            self.open_find_file(MiniMode::SaveAs, "Write file: ", window, cx);
            return;
        }
        let bid = ed.read(cx).buffer.id;
        self.save_buffer_by_id(bid, window, cx);
    }

    /// Save one buffer by id, with the external-change y/r/n prompt
    /// (regardless of dirty state).
    pub(super) fn save_buffer_by_id(
        &mut self,
        bid: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ed) = self
            .editors
            .iter()
            .find(|e| e.read(cx).buffer.id == bid)
            .cloned()
        else {
            self.set_status("Buffer gone", cx);
            return;
        };
        if ed.read(cx).buffer.path.is_none() {
            self.open_find_file(MiniMode::SaveAs, "Write file: ", window, cx);
            return;
        }
        let (saved_path, name, changed) = {
            let b = &ed.read(cx).buffer;
            (
                b.path.clone(),
                b.display_name(),
                // A disk change already confirmed at edit time
                // moved `saved_hash` to the disk content, so this
                // reads as unchanged and the save just writes.
                b.path
                    .as_deref()
                    .map(|p| self.buffer_changed_on_disk(p, b.saved_hash))
                    .unwrap_or(false),
            )
        };
        // Missing parent directory (e.g. C-x C-f on a new file in a
        // directory that does not exist yet): offer to create it
        // instead of failing the save with an io error (Emacs
        // `basic-save-buffer` does the same).
        if let Some(dir) = saved_path
            .as_deref()
            .and_then(|p| self.service.missing_parent_dir(p))
        {
            self.pending_confirm = Some(ConfirmKind::CreateDirForSave { bid });
            self.open_confirm_yn(
                &format!(
                    "Directory {} does not exist; create it? (y or n) ",
                    dir.display()
                ),
                window,
                cx,
            );
            return;
        }
        // External-change confirmation (never silently overwrite),
        // whether or not this buffer has unsaved edits.
        if changed {
            self.pending_confirm = Some(ConfirmKind::SaveAnyway { bid });
            self.open_confirm_yn(&external_change_prompt(&name), window, cx);
            return;
        }
        match ed.update(cx, |e, _| e.save()) {
            Ok(hash) => {
                if let Some(h) = hash {
                    self.sync_buffer_saved(bid, h, cx);
                }
                // Re-resolve spell languages from the now-saved header
                // (and reload config when the saved file is a settings
                // TOML file, which sets its own status).
                let is_settings = saved_path
                    .as_deref()
                    .map(|p| self.saved_path_is_settings_toml(p))
                    .unwrap_or(false);
                self.after_saved_path(saved_path.as_deref(), cx);
                if !is_settings {
                    self.set_status("Saved", cx);
                }
            }
            Err(e) => {
                self.set_status_error(e, cx);
            }
        }
    }

    /// Write buffer `bid` to `path` and adopt it as the buffer's file
    /// (write-file completion). Errors are echoed, never swallowed.
    pub(super) fn write_buffer_to(&mut self, bid: usize, path: &Path, cx: &mut Context<Self>) {
        let canon = canon_or(path.to_path_buf());
        let Some(ed) = self
            .editors
            .iter()
            .find(|e| e.read(cx).buffer.id == bid)
            .cloned()
        else {
            self.set_status("Buffer gone", cx);
            return;
        };
        let text = ed.read(cx).buffer.snapshot();
        match self.service.write_file(&canon, &text, None) {
            Ok(hash) => {
                let p2 = canon.clone();
                let handle = ed.read(cx).buffer.history_handle();
                ed.update(cx, |e, ecx| {
                    e.buffer.path = Some(p2);
                    e.buffer.mark_saved(hash);
                    ecx.notify();
                });
                self.adopt_history(&canon, handle);
                self.sync_buffer_saved(bid, hash, cx);
                self.touch_recent(canon.clone());
                self.refresh_files();
                // Re-resolve spell languages from the saved header
                // (a settings-TOML reload inside sets its own status).
                let is_settings = self.saved_path_is_settings_toml(&canon);
                self.after_saved_path(Some(&canon), cx);
                if !is_settings {
                    self.set_status(format!("Saved {}", canon.display()), cx);
                }
            }
            Err(err) => self.set_status_error(err.to_string(), cx),
        }
    }

    /// Revert buffer `bid` from disk (confirm "r").
    pub(super) fn revert_buffer(&mut self, bid: usize, cx: &mut Context<Self>) {
        let Some(ed) = self
            .editors
            .iter()
            .find(|e| e.read(cx).buffer.id == bid)
            .cloned()
        else {
            self.set_status("Buffer gone", cx);
            return;
        };
        let Some(path) = ed.read(cx).buffer.path.clone() else {
            self.set_status("Buffer has no file", cx);
            return;
        };
        match self.service.read_file(&path) {
            Ok((text, hash)) => {
                let text_clone = text.clone();
                let rev = ed.update(cx, |e, ecx| {
                    let r = e.buffer.reload(text, hash);
                    ecx.notify();
                    r
                });
                self.sync_buffer_rope(bid, crop::Rope::from(text_clone), rev, cx);
                self.refresh_spell_for_buffer(bid, cx, true);
                self.set_status(format!("Reverted {}", path.display()), cx);
            }
            Err(e) => self.set_status_error(e, cx),
        }
    }

    /// Defer opening the next queued changed-on-disk confirmation
    /// to the main window (the watcher/poll ticks have no `Window`).
    pub(super) fn schedule_external_prompt(&mut self, cx: &mut Context<Self>) {
        if self.external_prompt_queue.is_empty() {
            return;
        }
        let Some(main) = self.main_window_handle else {
            return;
        };
        cx.defer(move |cx| {
            let _ = main.update(cx, |view, win, cx| {
                if let Ok(ent) = view.downcast::<WorkspaceView>() {
                    ent.update(cx, |ws, cx| ws.open_next_external_prompt(win, cx));
                }
            });
        });
    }

    fn open_next_external_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bid) = self.external_prompt_queue.front().copied() else {
            return;
        };
        if self.minibuffer.read(cx).is_open() {
            return; // retries on the next poll tick
        }
        self.external_prompt_queue.pop_front();
        let info = self
            .editors
            .iter()
            .find(|ed| ed.read(cx).buffer.id == bid)
            .map(|ed| {
                let b = &ed.read(cx).buffer;
                (b.display_name(), self.edit_conflict(b).is_some())
            });
        match info {
            Some((name, true)) => {
                // An external change landing under a dirty buffer
                // asks the *edit* question: yes acknowledges the
                // new disk content without saving over it.
                self.pending_confirm = Some(ConfirmKind::EditAnyway { bid });
                self.open_confirm_yn(&external_change_prompt(&name), window, cx);
            }
            _ => {
                if !self.external_prompt_queue.is_empty() {
                    self.schedule_external_prompt(cx);
                }
            }
        }
    }

    /// A watcher- (or poll-) confirmed external change to `path`:
    /// reload clean buffers (clearing their history via `reload`),
    /// flag dirty ones and clear their shared history.
    pub(super) fn on_external_change(&mut self, path: &Path, cx: &mut Context<Self>) {
        let mut msg = None;
        let mut syncs: Vec<(usize, crop::Rope, u64)> = Vec::new();
        for ed in self.editors.clone() {
            let needs = ed.read(cx).buffer.path.as_deref() == Some(path);
            if needs {
                let dirty = ed.read(cx).buffer.is_dirty();
                if !dirty {
                    if let Ok((text, hash)) = self.service.read_file(path) {
                        self.external_reported.insert(path.to_path_buf(), hash);
                        let bid = ed.read(cx).buffer.id;
                        let text_clone = text.clone();
                        let rev = ed.update(cx, |e, ecx| {
                            let r = e.buffer.reload(text, hash);
                            ecx.notify();
                            r
                        });
                        syncs.push((bid, crop::Rope::from(text_clone), rev));
                        msg = Some(format!("Reloaded {}", path.display()));
                    }
                } else {
                    // Confirmed external change: stored history no
                    // longer describes either side, so drop it
                    // (buffer text and its dirty state untouched),
                    // and ask right away with the changed-on-disk
                    // confirmation instead of only echoing a status.
                    if let Some(h) = self.history_for_path(path) {
                        h.borrow_mut().clear();
                    }
                    if let Some(h) = self.service.disk_hash(path) {
                        self.external_reported.insert(path.to_path_buf(), h);
                    }
                    let bid = ed.read(cx).buffer.id;
                    if !self.external_prompt_queue.contains(&bid) {
                        self.external_prompt_queue.push_back(bid);
                    }
                    self.schedule_external_prompt(cx);
                }
            }
        }
        for (bid, rope, rev) in syncs {
            self.sync_buffer_rope(bid, rope, rev, cx);
        }
        if let Some(m) = msg {
            self.set_status(m, cx);
        }
    }

    /// Poll fallback for external changes to open files outside
    /// the watcher root (`org_dir`): stat every open file each
    /// tick, verify by hash only when (mtime, len) changed, and
    /// route confirmed changes through `on_external_change`
    /// (deduplicated against watcher reports by disk hash).
    pub(super) fn poll_open_buffer_files(&mut self, cx: &mut Context<Self>) {
        if !self.external_prompt_queue.is_empty() {
            self.schedule_external_prompt(cx);
        }
        let mut open_paths: Vec<PathBuf> = Vec::new();
        for ed in &self.editors {
            if let Some(p) = ed.read(cx).buffer.path.clone() {
                let c = canon_or(p);
                if !open_paths.contains(&c) {
                    open_paths.push(c);
                }
            }
        }
        self.open_file_stats.retain(|p, _| open_paths.contains(p));
        self.external_reported.retain(|p, _| open_paths.contains(p));
        for path in open_paths {
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            let stamp = (meta.modified().unwrap_or(std::time::UNIX_EPOCH), meta.len());
            if self.open_file_stats.get(&path) == Some(&stamp) {
                continue;
            }
            let saved_hash = self
                .editors
                .iter()
                .find(|ed| {
                    ed.read(cx)
                        .buffer
                        .path
                        .as_deref()
                        .map(|p| canon_or(p.to_path_buf()) == path)
                        .unwrap_or(false)
                })
                .and_then(|ed| ed.read(cx).buffer.saved_hash);
            let Some(saved_hash) = saved_hash else {
                self.open_file_stats.insert(path, stamp);
                continue;
            };
            let Some(disk_hash) = self.service.disk_hash(&path) else {
                continue;
            };
            self.open_file_stats.insert(path.clone(), stamp);
            if disk_hash == saved_hash {
                continue; // our own write
            }
            if self.external_reported.get(&path) == Some(&disk_hash) {
                continue; // already handled (watcher or earlier poll)
            }
            self.on_external_change(&path, cx);
        }
    }

    pub(super) fn reload_buffers_of(&mut self, file: &Path, cx: &mut Context<Self>) {
        if let Ok((text, hash)) = self.service.read_file(file) {
            let target = canon_or(file.to_path_buf());
            for ed in self.editors.clone() {
                // Canonical comparison: callers pass spellings that
                // may differ from the buffer's (archive targets,
                // typed destinations). Dirty buffers are skipped —
                // their unsaved edits win, and the save-time hash
                // check surfaces the divergence instead of silently
                // discarding them.
                let is_target = ed
                    .read(cx)
                    .buffer
                    .path
                    .as_deref()
                    .map(|p| canon_or(p.to_path_buf()))
                    == Some(target.clone());
                if is_target {
                    if ed.read(cx).buffer.is_dirty() {
                        let name = ed.read(cx).buffer.display_name();
                        // Same message as the watcher external-change
                        // path: the file on disk is newer than the
                        // buffer's saved hash, so the user sees the
                        // conflict now (not only on save).
                        self.set_status(
                            format!("{name} changed on disk (buffer has unsaved changes)"),
                            cx,
                        );
                    } else {
                        let bid = ed.read(cx).buffer.id;
                        let text_clone = text.clone();
                        let rev = ed.update(cx, |e, ecx| {
                            let r = e.buffer.reload(text.clone(), hash);
                            ecx.notify();
                            r
                        });
                        self.sync_buffer_rope(bid, crop::Rope::from(text_clone), rev, cx);
                    }
                }
            }
        }
    }

    pub(super) fn do_save_as(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let canon = canon_or(path.to_path_buf());
        if canon.is_dir() {
            self.set_status(
                format!("Cannot save to a directory: {}", canon.display()),
                cx,
            );
            return;
        }
        let ed = self.focused_editor();
        let (bid, current, name) = {
            let b = &ed.read(cx).buffer;
            (b.id, b.path.clone(), b.display_name())
        };
        // Missing parent directory: offer to create it (and
        // parents), then retry write-file — same as save-buffer.
        if let Some(dir) = self.service.missing_parent_dir(&canon) {
            self.pending_confirm = Some(ConfirmKind::CreateDirForSaveAs {
                path: canon.clone(),
            });
            self.open_confirm_yn(
                &format!(
                    "Directory {} does not exist; create it? (y or n) ",
                    dir.display()
                ),
                window,
                cx,
            );
            return;
        }
        // Overwriting a *different* existing file: confirm first.
        if canon.exists() && current.as_deref() != Some(canon.as_path()) {
            self.pending_confirm = Some(ConfirmKind::SaveAsOverwrite {
                bid,
                path: canon.clone(),
            });
            let fname = canon
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| canon.display().to_string());
            self.open_confirm_yn(
                &format!("{fname} already exists. Overwrite? (y or n) "),
                window,
                cx,
            );
            return;
        }
        // Same path, but the file changed on disk: ask like save-buffer.
        if current.as_deref() == Some(canon.as_path()) {
            let changed = {
                let b = &ed.read(cx).buffer;
                b.is_dirty() && self.buffer_changed_on_disk(&canon, b.saved_hash)
            };
            if changed {
                self.pending_confirm = Some(ConfirmKind::SaveAnyway { bid });
                self.open_confirm_yn(&external_change_prompt(&name), window, cx);
                return;
            }
        }
        self.write_buffer_to(bid, &canon, cx);
    }
}
