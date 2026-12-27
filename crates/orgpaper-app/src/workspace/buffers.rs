use super::*;

impl WorkspaceView {
    pub fn sync_buffer_text(&mut self, buffer_id: usize, text: String, cx: &mut Context<Self>) {
        for ed in self.all_editor_entities() {
            if ed.read(cx).buffer.id == buffer_id {
                ed.update(cx, |e, ecx| e.sync_text_from_peer(text.clone(), ecx));
            }
        }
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
            Some(p) => self.service.effective_core_config(p, &buffer.text),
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
        let buffer = Buffer::from_file(id, canon.to_path_buf(), text, hash);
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
        self.refresh_stats(cx);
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
        self.refresh_stats(cx);
        cx.notify();
    }

    pub(super) fn touch_recent(&mut self, path: PathBuf) {
        self.recent.retain(|p| p != &path);
        self.recent.insert(0, path);
        self.recent.truncate(10);
    }

    /// Open `path` in a new window split from the focused one:
    /// `horizontal=true` splits to the right, `false` below.
    pub(super) fn open_in_split(&mut self, path: &Path, horizontal: bool, cx: &mut Context<Self>) {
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
            self.open_confirm_yn(
                &format!(
                    "{name} changed on disk; really edit the buffer? (y, n, r or {}) ",
                    confirm_help_key(self.keymap.profile())
                ),
                window,
                cx,
            );
            return;
        }
        match ed.update(cx, |e, _| e.save()) {
            Ok(hash) => {
                if let Some(h) = hash {
                    self.sync_buffer_saved(bid, h, cx);
                }
                // Re-resolve spell languages from the now-saved header
                // (and reload config when the saved file is init.org,
                // which sets its own status).
                let is_init = saved_path
                    .as_deref()
                    .map(|p| self.saved_path_is_init(p))
                    .unwrap_or(false);
                self.after_saved_path(saved_path.as_deref(), cx);
                if !is_init {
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
        let text = ed.read(cx).buffer.text.clone();
        match self.service.write_file(&canon, &text, None) {
            Ok(hash) => {
                let p2 = canon.clone();
                ed.update(cx, |e, ecx| {
                    e.buffer.path = Some(p2);
                    e.buffer.mark_saved(hash);
                    ecx.notify();
                });
                self.sync_buffer_saved(bid, hash, cx);
                self.touch_recent(canon.clone());
                self.refresh_files();
                // Re-resolve spell languages from the saved header
                // (init.org reload inside sets its own status).
                let is_init = self.saved_path_is_init(&canon);
                self.after_saved_path(Some(&canon), cx);
                if !is_init {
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
                ed.update(cx, |e, ecx| {
                    e.buffer.reload(text, hash);
                    ecx.notify();
                });
                self.sync_buffer_text(bid, text_clone, cx);
                self.refresh_spell_for_buffer(bid, cx, true);
                self.set_status(format!("Reverted {}", path.display()), cx);
            }
            Err(e) => self.set_status_error(e, cx),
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
                        ed.update(cx, |e, ecx| {
                            e.buffer.reload(text.clone(), hash);
                            ecx.notify();
                        });
                        self.sync_buffer_text(bid, text_clone, cx);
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
                self.open_confirm_yn(
                    &format!(
                        "{name} changed on disk; really edit the buffer? (y, n, r or {}) ",
                        confirm_help_key(self.keymap.profile())
                    ),
                    window,
                    cx,
                );
                return;
            }
        }
        self.write_buffer_to(bid, &canon, cx);
    }
}
