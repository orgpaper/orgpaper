use super::*;
#[derive(Debug, Clone, PartialEq)]
pub(super) enum FilesRowKind {
    Dir(PathBuf),
    File(PathBuf),
    /// Synthetic ".." row, painted only while a Files drag (internal
    /// or external) hovers the sidebar: dropping here lands in the
    /// parent of the displayed root.
    Parent(PathBuf),
}

#[derive(Debug, Clone)]
pub(super) enum SidebarRow {
    Dir(PathBuf, usize),
    File(PathBuf, usize, bool),
}

/// Which root the Files tree shows: the configured `org_dir` ("org")
/// or a free-standing external directory ("external").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FilesMode {
    Org,
    External,
}

impl WorkspaceView {
    pub(super) fn toggle_pin(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let pinned = !self.pinned.contains(&path);
        match self.service.set_pin(&path, pinned) {
            Ok(effective) => {
                self.pinned = effective;
                cx.notify();
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    pub(super) fn saved_path_is_settings_toml(&self, path: &Path) -> bool {
        self.service.locations().is_settings_toml(path)
    }

    /// When the saved buffer is a settings file (`*.toml` in the
    /// config dir), reload config and re-apply theme/core/pinned
    /// live. For any other file, re-resolve that buffer's spell
    /// languages from its (now saved) header.
    pub(super) fn after_saved_path(&mut self, path: Option<&Path>, cx: &mut Context<Self>) {
        let Some(path) = path else { return };
        if !self.saved_path_is_settings_toml(path) {
            let canon = canon_or(path.to_path_buf());
            let bid = self
                .editors
                .iter()
                .find(|e| {
                    e.read(cx)
                        .buffer
                        .path
                        .as_deref()
                        .map(|p| canon_or(p.to_path_buf()) == canon)
                        .unwrap_or(false)
                })
                .map(|e| e.read(cx).buffer.id);
            if let Some(bid) = bid {
                self.refresh_spell_for_buffer(bid, cx, true);
            }
            // The save already reindexed the file; refresh the
            // agenda hits and counters now, or the panel keeps
            // addressing entries by their pre-edit byte offsets
            // (a length-changing edit above a heading moves it).
            self.mark_stats_dirty(cx);
            return;
        }
        match self.service.reload_config() {
            Ok(cfg) => {
                self.theme_choice = cfg.theme;
                if cfg.theme != ThemeChoice::System {
                    self.theme = Theme::resolve(cfg.theme, false);
                }
                let theme = self.theme;
                let core = cfg.core.clone();
                let aliases = cfg.syntax_aliases.clone();
                for ed in self.all_editor_entities() {
                    let (path, text) = {
                        let e = ed.read(cx);
                        (e.buffer.path.clone(), e.buffer.snapshot())
                    };
                    let eff = match path.as_deref() {
                        Some(p) => self.service.effective_core_config(p, &text),
                        None => core.clone(),
                    };
                    ed.update(cx, |e, _| {
                        e.set_theme(theme);
                        e.set_core_config(eff);
                        e.set_syntax_aliases(aliases.clone());
                    });
                }
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.set_theme(theme);
                    mcx.notify();
                });
                self.pinned = self.service.pinned_docs();
                self.line_numbers_global = cfg.line_numbers;
                self.apply_line_numbers(cx);
                // User keybindings are all-or-nothing: a validation
                // error leaves the current keymap untouched and the
                // report echoes instead.
                let (keymap, keybinding_report) = make_keymap(&self.service);
                let keybindings_ok = keybinding_report.is_clean();
                if keybindings_ok {
                    self.keymap = keymap;
                }
                // org_display_root is a startup-cached spelling of
                // org_dir; when the new org_dir no longer contains
                // it (the usual case after editing org_dir), Files
                // would keep showing the old root until restart.
                let new_root = self.org_root_lex();
                if self.files_mode == FilesMode::Org
                    && !self.org_display_root.starts_with(&new_root)
                {
                    self.org_display_root = new_root;
                }
                self.refresh_files();
                self.mark_stats_dirty(cx);
                if keybindings_ok {
                    self.set_status("Settings applied", cx);
                }
                self.echo_keybinding_report(&keybinding_report, cx);
                // New defaults/dictionaries apply to every buffer;
                // bad spell_path entries echo in the error tone.
                self.refresh_all_spell_states(cx);
                self.echo_spell_diagnostics(cx);
            }
            Err(e) => {
                // One-line summary in the echo area (error tone);
                // the full TOML diagnostic rides along as its tooltip.
                let detail = e.detail.clone();
                self.set_status_error_with_detail(
                    format!("Settings error: {}", e.summary),
                    detail,
                    cx,
                );
            }
        }
    }

    /// Canonical org root (the "." org_dir").
    pub(super) fn org_root(&self) -> PathBuf {
        canon_or(self.service.config().org_dir.clone())
    }

    pub(super) fn org_root_lex(&self) -> PathBuf {
        lex_abs(&self.service.config().org_dir)
    }

    /// Map any path to its Files-tree display spelling: inside the
    /// org tree it is spelled through the configured org_dir
    /// (symlinks preserved), elsewhere lexically absolute.
    pub(super) fn tree_display_path(&self, path: &Path) -> PathBuf {
        let org_canon = self.org_root();
        let pc = canon_or(path.to_path_buf());
        if let Ok(rel) = pc.strip_prefix(&org_canon) {
            return self.org_root_lex().join(rel);
        }
        lex_abs(path)
    }

    /// Root directory currently shown by the Files tree (lexical,
    /// unresolved — symlink spellings are preserved for display).
    pub(super) fn files_root(&self) -> PathBuf {
        match self.files_mode {
            FilesMode::Org => lex_abs(&self.org_display_root),
            FilesMode::External => lex_abs(&self.current_dir),
        }
    }

    /// Navigate Files to `dir`, respecting the mode rule: inside
    /// org -> Org mode rooted there; outside -> External mode.
    pub(super) fn navigate_files_to(&mut self, dir: &Path) {
        let dir = self.tree_display_path(dir);
        let org_lex = self.org_root_lex();
        if dir.starts_with(&org_lex) {
            self.files_mode = FilesMode::Org;
            self.org_display_root = dir;
        } else {
            self.files_mode = FilesMode::External;
            self.current_dir = dir;
        }
        self.files_nav_open = false;
        self.refresh_files();
    }

    /// Point Files at an explicit directory ("external" mode),
    /// expanding it in the tree. Used by find-file-on-a-directory,
    /// the Files context menu and the path-line navigation.
    pub(super) fn show_dir_in_files(&mut self, dir: &Path, cx: &mut Context<Self>) {
        self.record_dir_use(&lex_abs(dir));
        let dir = self.tree_display_path(dir);
        self.navigate_files_to(&dir);
        self.expanded_dirs.insert(dir);
        self.pulse_files_header(cx);
    }

    /// Like [`Self::show_dir_in_files`], but always roots Files in
    /// external mode — even inside the org tree (`C-x d` / `M-x
    /// dired`). The configured org root is left untouched, so
    /// switching the Files mode back to Org restores it.
    pub(super) fn show_dir_in_files_external(&mut self, dir: &Path, cx: &mut Context<Self>) {
        self.record_dir_use(&lex_abs(dir));
        let dir = self.tree_display_path(dir);
        self.files_mode = FilesMode::External;
        self.current_dir = dir.clone();
        self.files_nav_open = false;
        self.refresh_files();
        self.expanded_dirs.insert(dir);
        self.pulse_files_header(cx);
    }

    /// Brief, shift-free pulse on the Files header.
    pub(super) fn pulse_files_header(&mut self, cx: &mut Context<Self>) {
        self.files_pulse_until = Some(Instant::now() + Duration::from_millis(950));
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(950))
                    .await;
                let _ = this.update(cx, |ws, cx| {
                    ws.files_pulse_until = None;
                    cx.notify();
                });
            },
        )
        .detach();
        cx.notify();
    }

    /// "=" button under Files: jump back to the active buffer's folder.
    pub(super) fn goto_active_buffer_dir(&mut self, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        match ed.read(cx).buffer.path.clone() {
            Some(p) => {
                let parent = p
                    .parent()
                    .map(|d| d.to_path_buf())
                    .unwrap_or_else(|| p.clone());
                self.show_dir_in_files(&parent, cx);
            }
            None => self.set_status("Active buffer has no file", cx),
        }
    }

    pub(super) fn ancestors_expanded(&self, path: &Path) -> bool {
        let root = self.files_root();
        let path = lex_abs(path);
        let Ok(rel) = path.strip_prefix(&root) else {
            return true;
        };
        let comps: Vec<_> = rel.components().collect();
        let mut cur = root;
        for comp in &comps[..comps.len().saturating_sub(1)] {
            cur.push(comp.as_os_str());
            if !self.expanded_dirs.contains(&cur) {
                return false;
            }
        }
        true
    }

    /// Lazily (re)build the Files rows for the current root: only the
    /// root level plus expanded directories are scanned, so a large
    /// "external" (e.g. $HOME) never triggers a full recursive walk.
    pub(super) fn rebuild_sidebar_rows(&mut self) {
        fn walk(
            service: &OrgService,
            dir: &Path,
            depth: usize,
            expanded: &HashSet<PathBuf>,
            rows: &mut Vec<SidebarRow>,
            files: &mut Vec<FileEntry>,
        ) {
            let Ok(mut entries) = service.list_dir_entries(dir) else {
                return;
            };
            entries.retain(|e| {
                !e.path
                    .file_name()
                    .map(|n| n.to_string_lossy().starts_with('.'))
                    .unwrap_or(false)
            });
            // Service order is directories first, then files.
            for e in entries {
                let path = e.path.clone();
                if e.is_dir {
                    rows.push(SidebarRow::Dir(path.clone(), depth));
                    if expanded.contains(&path) {
                        walk(service, &path, depth + 1, expanded, rows, files);
                    }
                } else {
                    files.push(FileEntry {
                        is_org: e.is_org,
                        path: path.clone(),
                    });
                    rows.push(SidebarRow::File(path, depth, e.is_org));
                }
            }
        }
        let root = self.files_root();
        let mut rows = Vec::new();
        let mut files = Vec::new();
        walk(
            &self.service,
            &root,
            0,
            &self.expanded_dirs,
            &mut rows,
            &mut files,
        );
        self.sidebar_rows = rows;
        self.files = files;
    }

    pub(super) fn refresh_files(&mut self) {
        self.rebuild_sidebar_rows();
    }

    /// Recompute only the modeline Today/Overdue counters.
    pub(super) fn refresh_stats_counts(&mut self) {
        let today = self.service.today();
        let hits = self.service.agenda(AgendaView::Today, today);
        self.today_count = hits.len();
        self.overdue_count = hits.iter().filter(|h| h.date < today).count();
        self.agenda.stats_date = today;
        self.stats_dirty = false;
    }

    /// Immediate full refresh (startup and synchronous readers);
    /// ordinary call sites mark dirty instead and let the render
    /// flush run the same queries once per frame.
    pub(super) fn refresh_stats(&mut self, cx: &mut Context<Self>) {
        self.refresh_stats_counts();
        self.refresh_agenda_hits();
        self.agenda_dirty = false;
        // Overlay open-buffer clocks so editor clock operations show
        // up before save and do not disappear after save/index reload.
        self.refresh_running_clocks(cx);
        self.clocks_dirty = false;
    }

    /// Ask for the counters, agenda hits and running clocks to be
    /// recomputed at the next render (the old `refresh_stats` did
    /// all three synchronously).
    pub(super) fn mark_stats_dirty(&mut self, cx: &mut Context<Self>) {
        self.stats_dirty = true;
        self.agenda_dirty = true;
        self.clocks_dirty = true;
        cx.notify();
    }

    /// Ask for the running-clock set to be re-read at the next
    /// render (editor clock commands; service-side changes arrive
    /// as `ClockChanged` events).
    pub(super) fn mark_clocks_dirty(&mut self, cx: &mut Context<Self>) {
        self.clocks_dirty = true;
        cx.notify();
    }

    /// Run pending deferred refreshes. Called at the top of
    /// render, before the statusbar and agenda panel draw, so
    /// they never paint stale values. Agenda hits refresh only
    /// while the panel is open; the flag stays set until then.
    pub(super) fn flush_dirty(&mut self, cx: &mut Context<Self>) {
        self.refresh_agenda_if_dirty();
        if self.clocks_dirty {
            self.clocks_dirty = false;
            self.refresh_running_clocks(cx);
        }
        if self.stats_dirty {
            self.refresh_stats_counts();
        }
    }

    /// Running clocks for the modeline and the agenda clock chips:
    /// index entries for files that are not open, buffer-derived
    /// clocks for files that are. Editor clock/todo operations edit
    /// the buffer only and the index catches up at save, so reading
    /// the index alone left the chip showing the previous clock
    /// until the file was saved again; the open buffer is newer.
    /// Buffer hits also patch `clock_started_minutes` on open
    /// agenda rows (matched by entry offset) for the same reason.
    pub(super) fn refresh_running_clocks(&mut self, cx: &mut Context<Self>) {
        let mut clocks = self.service.running_clocks();
        let cfg = self.service.core_config();
        let mut open_files: Vec<PathBuf> = Vec::new();
        let mut buffer_entries: Vec<(PathBuf, Vec<orgpaper_core::model::Entry>)> = Vec::new();
        for ed in self.editors.clone() {
            let (path, text) = {
                let b = &ed.read(cx).buffer;
                (b.path.clone(), b.snapshot())
            };
            let Some(path) = path else { continue };
            let canon = canon_or(path);
            if !open_files.contains(&canon) {
                open_files.push(canon.clone());
            }
            let entries = orgpaper_core::model::parse_entries(&text, &canon, &cfg);
            buffer_entries.push((canon, entries));
        }
        // Drop index clocks for files that are open; the buffer
        // (possibly dirty) is the fresher source for them.
        clocks.retain(|c| !open_files.contains(&c.entry_ref.file));
        for (_, entries) in &buffer_entries {
            for e in entries {
                if let Some(minutes) = e.running_clock.as_ref().and_then(|t| t.absolute_minutes()) {
                    clocks.push(orgpaper_service::RunningClock {
                        title: e.title.clone(),
                        entry_ref: orgpaper_core::model::EntryRef::from_entry(e),
                        started_minutes: minutes,
                    });
                }
            }
        }
        clocks.sort_by_key(|c| c.started_minutes);
        self.running_clocks = clocks;
        if !buffer_entries.is_empty() {
            for section in &mut self.agenda.sections {
                for hit in &mut section.hits {
                    let Some((_, entries)) = buffer_entries
                        .iter()
                        .find(|(f, _)| *f == hit.entry_ref.file)
                    else {
                        continue;
                    };
                    if let Some(e) = entries.iter().find(|e| e.start == hit.entry_ref.start) {
                        hit.clock_started_minutes =
                            e.running_clock.as_ref().and_then(|t| t.absolute_minutes());
                    }
                }
            }
        }
    }

    pub(super) fn expand_dirs_to(&mut self, path: &Path) {
        // Only within the currently shown Files root: opening a file
        // elsewhere must not silently switch the Files directory.
        let root = self.files_root();
        let path = self.tree_display_path(path);
        let mut cur = root.clone();
        if let Ok(rel) = path.strip_prefix(&root) {
            for comp in rel
                .components()
                .take(rel.components().count().saturating_sub(1))
            {
                cur.push(comp.as_os_str());
                self.expanded_dirs.insert(cur.clone());
            }
        }
    }

    /// Move a sidebar path to the trash, closing its buffer first when
    /// one is open (dirty buffers are refused with a status hint).
    pub(super) fn trash_sidebar_path(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let canon = canon_or(path.to_path_buf());
        if let Some(idx) = self
            .editors
            .iter()
            .position(|e| e.read(cx).buffer.path.as_deref() == Some(canon.as_path()))
        {
            if self.editors[idx].read(cx).buffer.is_dirty() {
                self.set_status("Close the modified buffer before deleting", cx);
                return;
            }
            self.kill_buffer_by_index(idx, window, cx);
        }
        match self.service.trash(path) {
            Ok(()) => {
                self.set_status(format!("Moved to trash: {}", path.display()), cx);
                self.refresh_files();
                cx.notify();
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    /// Expand `dir` and every ancestor up to the Files root.
    pub(super) fn expand_dir_chain(&mut self, dir: &Path) {
        let root = self.files_root();
        let mut cur = self.tree_display_path(dir);
        loop {
            self.expanded_dirs.insert(cur.clone());
            if cur == root {
                break;
            }
            match cur.parent() {
                Some(p) if p.starts_with(&root) => cur = p.to_path_buf(),
                _ => break,
            }
        }
    }

    /// Prompt for a new name/path for `old` (rename-file). The
    /// initial input is the current file name, editable in place.
    pub(super) fn prompt_rename(
        &mut self,
        old: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old_c = canon_or(old.to_path_buf());
        self.pending_rename = Some(old_c.clone());
        let name = old_c
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| old_c.display().to_string());
        let caret_pos = name.rfind('.').filter(|i| *i > 0).unwrap_or(name.len());
        self.minibuffer.update(cx, |mb, mcx| {
            mb.open_with_input(
                MiniMode::TextPrompt,
                format!("Rename {name} to: "),
                name,
                Vec::new(),
                false,
                window,
                mcx,
            );
            mb.set_caret(caret_pos);
        });
    }

    /// `M-x make-directory`: prompt for a directory to create. Like
    /// Emacs, the initial input is the current buffer's directory
    /// (its file's parent — the missing directory itself when the
    /// buffer visits a new file there), so RET RET creates it and
    /// its parents; the text stays editable for any other path.
    pub(super) fn prompt_make_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_make_directory = true;
        let start = self.find_start_dir(cx);
        let input = Self::find_input_for_dir(&start);
        self.minibuffer.update(cx, |mb, mcx| {
            mb.open_with_input(
                MiniMode::TextPrompt,
                "Make directory: ",
                input,
                Vec::new(),
                false,
                window,
                mcx,
            );
        });
    }

    /// Create the directory named in the `make-directory` prompt
    /// (parents included, Emacs-style). Relative names resolve
    /// against the focused buffer's directory.
    pub(super) fn finish_make_directory(&mut self, input: &str, cx: &mut Context<Self>) {
        let typed = input.trim();
        if typed.is_empty() {
            return;
        }
        let base = self.find_start_dir(cx);
        let dir = crate::nav::resolve_typed_path(typed, &base, &dirs_home());
        match self.service.make_directory(&dir) {
            Ok(already) => {
                self.expand_dir_chain(&dir);
                self.refresh_files();
                if already {
                    self.set_status(format!("Directory already exists: {}", dir.display()), cx);
                } else {
                    self.set_status(format!("Created directory {}", dir.display()), cx);
                }
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    pub(super) fn finish_rename(
        &mut self,
        old: &Path,
        input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = input.trim();
        if typed.is_empty() {
            return;
        }
        let old_c = canon_or(old.to_path_buf());
        let parent = old_c
            .parent()
            .map(|d| d.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let new = if typed.starts_with("~/") || typed == "~" || typed.starts_with('/') {
            crate::nav::resolve_typed_path(typed, &parent, &dirs_home())
        } else {
            crate::nav::normalize_lexical(&parent.join(typed))
        };
        let new_c = join_canon(parent.clone(), &new);
        if new_c == old_c {
            self.set_status("Name unchanged", cx);
            return;
        }
        if new_c.is_dir() {
            self.set_status(
                format!("Cannot rename to a directory: {}", new_c.display()),
                cx,
            );
            return;
        }
        // Buffer-backed source changed (or vanished) on disk?
        let changed = self.editors.iter().any(|e| {
            let b = &e.read(cx).buffer;
            b.path.as_deref() == Some(old_c.as_path())
                && match b.saved_hash {
                    Some(h) => !old_c.is_file() || self.service.disk_hash(&old_c) != Some(h),
                    None => false,
                }
        });
        if changed {
            self.pending_confirm = Some(ConfirmKind::RenameChanged {
                old: old_c.clone(),
                new: new_c.clone(),
            });
            let name = old_c
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.open_confirm_yn(
                &format!(
                    "{name} has changed on disk since visited or saved. Rename anyway? (y or n) "
                ),
                window,
                cx,
            );
            return;
        }
        if new_c.exists() {
            self.pending_confirm = Some(ConfirmKind::RenameOverwrite {
                old: old_c.clone(),
                new: new_c.clone(),
            });
            let fname = new_c
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.open_confirm_yn(
                &format!("{fname} already exists. Overwrite? (y or n) "),
                window,
                cx,
            );
            return;
        }
        self.perform_rename(&old_c, &new_c, false, cx);
    }

    /// Perform the rename: disk first (symlink itself moves), then
    /// every buffer showing `old` adopts `new` keeping its text,
    /// saved hash and dirty state.
    pub(super) fn perform_rename(
        &mut self,
        old: &Path,
        new: &Path,
        overwrite: bool,
        cx: &mut Context<Self>,
    ) {
        let old_c = canon_or(old.to_path_buf());
        let new_c = canon_or(new.to_path_buf());
        let has_buffer = self
            .editors
            .iter()
            .any(|e| e.read(cx).buffer.path.as_deref() == Some(old_c.as_path()));
        let on_disk = old_c.exists() || old_c.symlink_metadata().is_ok();
        if on_disk {
            if new_c.exists() && !overwrite {
                self.set_status(format!("{} already exists", new_c.display()), cx);
                return;
            }
            if let Err(e) = self.service.rename_path(&old_c, &new_c) {
                self.set_status(e, cx);
                return;
            }
        } else if !has_buffer {
            self.set_status(format!("No such file: {}", old_c.display()), cx);
            return;
        }
        // Buffer(s) follow; dirty state and saved hash are preserved.
        for ed in self.all_editor_entities() {
            let p2 = new_c.clone();
            ed.update(cx, |e, ecx| {
                if e.buffer.path.as_deref() == Some(old_c.as_path()) {
                    e.buffer.path = Some(p2);
                }
                ecx.notify();
            });
        }
        // Sidebar bookkeeping follows a directory rename too.
        let replace_prefix = |p: &Path| -> PathBuf {
            if p == old_c {
                new_c.clone()
            } else if let Ok(rest) = p.strip_prefix(&old_c) {
                new_c.join(rest)
            } else {
                p.to_path_buf()
            }
        };
        self.pinned = self.pinned.iter().map(|p| replace_prefix(p)).collect();
        self.recent = self.recent.iter().map(|p| replace_prefix(p)).collect();
        self.current_dir = replace_prefix(&self.current_dir.clone());
        let expanded: HashSet<PathBuf> = self
            .expanded_dirs
            .iter()
            .map(|p| replace_prefix(p))
            .collect();
        self.expanded_dirs = expanded;
        if let Some(sel) = self.files_selected.clone() {
            self.files_selected = Some(replace_prefix(&sel));
        }
        let _ = overwrite;
        self.refresh_files();
        self.mark_stats_dirty(cx);
        self.set_status(
            format!("Renamed {} -> {}", old_c.display(), new_c.display()),
            cx,
        );
        cx.notify();
    }

    // -- Files clipboard / commands (context menu + M-x files-*) -----------

    /// Target for files-* commands: last clicked Files entry, else
    /// the focused buffer's file.
    pub(super) fn files_command_target(&self, cx: &Context<Self>) -> Option<PathBuf> {
        self.files_selected
            .clone()
            .or_else(|| self.focused_editor().read(cx).buffer.path.clone())
    }

    pub(super) fn files_cut(&mut self, path: &Path, cx: &mut Context<Self>) {
        let p = canon_or(path.to_path_buf());
        self.file_clipboard = Some((p.clone(), true));
        self.set_status(
            format!(
                "Cut {}",
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ),
            cx,
        );
        cx.notify();
    }

    pub(super) fn files_copy(&mut self, path: &Path, cx: &mut Context<Self>) {
        let p = canon_or(path.to_path_buf());
        self.file_clipboard = Some((p.clone(), false));
        self.set_status(
            format!(
                "Copied {}",
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ),
            cx,
        );
        cx.notify();
    }

    pub(super) fn files_duplicate(&mut self, path: &Path, cx: &mut Context<Self>) {
        match self.service.duplicate_path(path) {
            Ok(new) => {
                self.set_status(format!("Duplicated to {}", new.display()), cx);
                self.refresh_files();
            }
            Err(e) => self.set_status(e, cx),
        }
        cx.notify();
    }

    /// Paste the Files clipboard into `dest_dir` (move for cut,
    /// copy otherwise). Conflicts are reported, never overwritten.
    pub(super) fn file_clipboard_paste(&mut self, dest_dir: &Path, cx: &mut Context<Self>) {
        let Some((src, is_cut)) = self.file_clipboard.clone() else {
            self.set_status("Nothing to paste", cx);
            return;
        };
        let dest_dir = canon_or(dest_dir.to_path_buf());
        let name = match src.file_name() {
            Some(n) => n.to_os_string(),
            None => {
                self.set_status("Cannot paste this path", cx);
                return;
            }
        };
        let dest = dest_dir.join(&name);
        if dest == src {
            self.set_status("Source and destination are the same", cx);
            return;
        }
        if src.is_dir() && dest_dir.starts_with(&src) {
            self.set_status("Cannot move/copy a directory into itself", cx);
            return;
        }
        if dest.exists() || dest.symlink_metadata().is_ok() {
            self.set_status(format!("{} already exists", dest.display()), cx);
            return;
        }
        let result = if is_cut {
            self.service.move_path(&src, &dest)
        } else {
            self.service.copy_path(&src, &dest)
        };
        match result {
            Ok(()) => {
                if is_cut {
                    self.file_clipboard = None;
                }
                self.expanded_dirs.insert(dest_dir.clone());
                self.refresh_files();
                self.set_status(
                    format!(
                        "{} {}",
                        if is_cut { "Moved" } else { "Copied" },
                        dest.display()
                    ),
                    cx,
                );
            }
            Err(e) => self.set_status(e, cx),
        }
        cx.notify();
    }
}
