use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WhichPlanning {
    Scheduled,
    Deadline,
}

impl WorkspaceView {
    pub(crate) fn open_minibuffer(
        &mut self,
        mode: MiniMode,
        prompt: &str,
        candidates: Vec<Candidate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Opening the minibuffer consumes any key prefix: a stale
        // `C-c` pending chord would otherwise repaint the which-key
        // popup over the minibuffer after the idle delay.
        self.keymap.reset();
        self.clear_which_state();
        let frecency = self.service.frecency_snapshot();
        self.minibuffer.update(cx, |mb, mcx| {
            mb.set_frecency(frecency);
            mb.open(mode, prompt.to_string(), candidates, window, mcx);
        });
    }

    /// Open a text prompt that resolves dates, with the live
    /// timestamp chip enabled (schedule/deadline/goto prompts).
    pub(crate) fn open_date_text_prompt(
        &mut self,
        prompt: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_minibuffer(MiniMode::TextPrompt, prompt, Vec::new(), window, cx);
        let today = self.service.today();
        self.minibuffer
            .update(cx, |mb, mcx| mb.set_date_today(Some(today), mcx));
    }

    /// `SCHEDULED Date+time [2026-12-16]: ` prompt label; the
    /// bracket shows the slot's current date when one exists.
    pub(crate) fn planning_prompt_label(slot: &str, current: Option<&str>) -> String {
        match current {
            Some(d) => format!("{slot} Date+time [{d}]: "),
            None => format!("{slot} Date+time: "),
        }
    }

    /// Current SCHEDULED/DEADLINE date (`YYYY-MM-DD`) of the entry
    /// at the editor caret, for the planning prompt label.
    pub(crate) fn editor_planning_date(&self, which: &WhichPlanning, cx: &App) -> Option<String> {
        let ed = self.focused_editor();
        let (text, caret, path) = {
            let e = ed.read(cx);
            (
                e.buffer.snapshot(),
                e.buffer.cursor(),
                e.buffer
                    .path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("scratch.org")),
            )
        };
        let eff_cfg = self.service.effective_core_config(&path, &text);
        let entries = orgpaper_core::model::parse_entries(&text, &path, &eff_cfg);
        let entry = entries.iter().rfind(|e| e.start <= caret)?;
        let ts = match which {
            WhichPlanning::Scheduled => &entry.scheduled,
            WhichPlanning::Deadline => &entry.deadline,
        };
        ts.as_ref().map(|t| t.date.clone())
    }

    /// `(entry start, local Effort, buffer path)` for the entry at
    /// the editor caret, for the buffer effort prompt. The local
    /// value is what the prompt edits; inherited Effort is left
    /// untouched.
    fn editor_entry_effort(&self, cx: &App) -> Option<(usize, Option<String>, PathBuf)> {
        let ed = self.focused_editor();
        let (text, caret, path) = {
            let e = ed.read(cx);
            (
                e.buffer.snapshot(),
                e.buffer.cursor(),
                e.buffer
                    .path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("scratch.org")),
            )
        };
        let eff_cfg = self.service.effective_core_config(&path, &text);
        let entries = orgpaper_core::model::parse_entries(&text, &path, &eff_cfg);
        let entry = entries.iter().rfind(|e| e.start <= caret)?;
        Some((entry.start, entry.effort.clone(), path))
    }

    /// `org-set-effort` (C-c C-x e): prompt for the Effort property
    /// of the entry at point in the buffer, prefilled with its
    /// current local value; empty clears it.
    pub(crate) fn open_set_effort_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, current, path)) = self.editor_entry_effort(cx) else {
            self.set_status("No entry at point", cx);
            return;
        };
        let candidates: Vec<Candidate> = self
            .service
            .property_all_values(&path, "Effort")
            .into_iter()
            .map(|v| Candidate::new(v, "", Payload::TextInput))
            .collect();
        self.pending_set_effort = true;
        self.open_minibuffer(
            MiniMode::TextPrompt,
            "Effort (e.g. 1:30, empty clears): ",
            candidates,
            window,
            cx,
        );
        if let Some(cur) = current {
            self.minibuffer.update(cx, |mb, mcx| {
                mb.prefill(cur);
                mcx.notify();
            });
        }
    }

    pub(crate) fn close_minibuffer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.minibuffer.update(cx, |mb, mcx| mb.close(mcx));
        self.pending_inspector = None;
        self.pending_set_effort = false;
        self.pending_create = None;
        self.pending_make_directory = false;
        self.pending_structure_template = false;
        self.pending_emphasize = false;
        self.minibuffer_ctrl_x_pending = false;
        self.confirm_help = false;
        self.focus_editor_view(window, cx);
    }

    /// Ask for a new file/folder name inside `parent` (trailing `/`
    /// creates a folder). Used by the Files `+` hover button and the
    /// context-menu "New file or folder…" item.
    pub(crate) fn prompt_create_in(
        &mut self,
        parent: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_create = Some(parent.clone());
        let label = parent
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| parent.display().to_string());
        self.open_minibuffer(
            MiniMode::TextPrompt,
            &format!("New in {label}/ (end with / for folder): "),
            Vec::new(),
            window,
            cx,
        );
    }

    pub(crate) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Title is the command name (find-file), the annotation
        // carries the description; matching considers both (like
        // Emacs `M-x`), in either profile.
        use crate::keymap::cmd_info;
        let profile = self.keymap.profile();
        let mut seen: Vec<Cmd> = Vec::new();
        let mut cands: Vec<Candidate> = Vec::new();
        for (seq, cmd) in self.keymap.bindings_list() {
            if seen.contains(&cmd) {
                continue;
            }
            seen.push(cmd);
            let keys = seq
                .iter()
                .map(|c| chord_display_for(c, profile))
                .collect::<Vec<_>>()
                .join(" ");
            let (name, desc) = cmd_info(cmd);
            cands.push(Candidate::new(
                format!("{name} ({keys})"),
                desc,
                Payload::Command(name.to_string()),
            ));
        }
        cands.push(Candidate::new(
            "rename-file",
            "Rename this buffer's file (disk + buffer)",
            Payload::Command("rename-file".into()),
        ));
        cands.push(Candidate::new(
            "make-directory",
            "Create directory (including parents)",
            Payload::Command("make-directory".into()),
        ));
        for (name, desc) in [
            ("org-insert-heading", "Insert heading"),
            ("org-insert-subheading", "Insert subheading"),
            ("org-insert-todo-heading", "Insert TODO heading"),
            ("org-promote-subtree", "Promote subtree"),
            ("org-demote-subtree", "Demote subtree"),
            ("org-move-subtree-up", "Move subtree up"),
            ("org-move-subtree-down", "Move subtree down"),
            ("org-insert-item", "Insert list item"),
            ("org-insert-link", "Insert link"),
            ("org-time-stamp", "Insert active timestamp"),
            ("org-time-stamp-inactive", "Insert inactive timestamp"),
            (
                "org-insert-structure-template",
                "Insert structure template (src/quote/comment)",
            ),
            (
                "org-table-create-or-convert-from-region",
                "Create/convert table",
            ),
            ("org-footnote-new", "New footnote"),
            ("org-insert-drawer", "Insert drawer"),
            ("org-emphasize", "Emphasize region/word"),
            ("org-table-insert-row", "Insert table row"),
            ("org-table-kill-row", "Delete table row"),
            ("org-table-insert-column", "Insert table column"),
            ("org-table-delete-column", "Delete table column"),
            ("org-table-recalculate", "Recalculate current row"),
            ("org-table-calc-current-TBLFM", "Apply this #+TBLFM line"),
            ("org-table-iterate", "Recalculate table until stable"),
            ("org-ctrl-c-ctrl-c", "Contextual command at point"),
            ("org-ctrl-c-star", "Recalculate row or toggle heading"),
            ("org-toggle-heading", "Toggle heading at point"),
            ("org-capture", "Capture"),
            ("org-open-at-point", "Open link at point"),
            ("org-copy-link-address", "Copy link address"),
            ("org-cycle", "Fold/unfold at point (TAB)"),
            (
                "spell-change-languages",
                "Change spellcheck languages for this buffer",
            ),
            ("files-open", "Open file in editor"),
            ("files-open-externally", "Open file externally"),
            ("files-open-in-split-below", "Open file in split below"),
            ("files-open-in-split-right", "Open file in split right"),
            ("files-open-in-files", "Open folder in Files"),
            ("files-open-in-file-manager", "Reveal in file manager"),
            ("files-new", "New file or directory"),
            ("files-cut", "Cut file"),
            ("files-copy", "Copy file"),
            ("files-paste", "Paste file"),
            ("files-duplicate", "Duplicate file"),
            ("files-copy-path", "Copy path"),
            ("files-move-to-trash", "Move to trash"),
        ] {
            cands.push(Candidate::new(
                name,
                desc,
                Payload::Command(name.to_string()),
            ));
        }
        cands.push(Candidate::new(
            "search-entries",
            "Search entries by heading",
            Payload::Command("search-entries".to_string()),
        ));
        // Commands with no keybinding still belong in M-x: the
        // line-number toggles never have one, and the
        // agenda/sidebar/inspector toggles have one only through a
        // [[keybinding]] entry (then they already appear above,
        // with their keys, and are not duplicated here).
        for cmd in palette_always_commands(&seen, profile) {
            let (name, desc) = cmd_info(cmd);
            cands.push(Candidate::new(
                name,
                desc,
                Payload::Command(name.to_string()),
            ));
        }
        cands.sort_by(|a, b| a.title.cmp(&b.title));
        self.open_minibuffer(
            MiniMode::Palette,
            profile.palette_prompt(),
            cands,
            window,
            cx,
        );
    }

    pub(crate) fn open_buffer_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cands: Vec<Candidate> = self
            .editors
            .iter()
            .enumerate()
            .map(|(_i, e)| {
                let b = &e.read(cx).buffer;
                Candidate::new(
                    b.display_name(),
                    if b.is_dirty() { "modified" } else { "" },
                    Payload::BufferId(b.id),
                )
                .with_aux(
                    orgpaper_service::config::doc_title_from_text(&b.snapshot())
                        .unwrap_or_default(),
                )
            })
            .collect();
        let _ = cands.len();
        self.open_minibuffer(MiniMode::Buffers, "Switch to buffer: ", cands, window, cx);
    }

    pub(crate) fn open_capture_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cands: Vec<Candidate> = self
            .service
            .config()
            .capture_templates
            .iter()
            .map(|t| {
                // No key hints: the template keys are not C-c
                // chords in this app, so annotating them as such
                // would only mislead.
                Candidate::new(t.name.clone(), "", Payload::CaptureKey(t.key.clone()))
            })
            .collect();
        if cands.is_empty() {
            self.set_status("No capture templates configured (see capture.toml)", cx);
            return;
        }
        self.open_minibuffer(MiniMode::Capture, "Capture: ", cands, window, cx);
    }

    /// Quit flow shared by C-x C-c and the titlebar close button:
    /// confirm when file buffers are dirty, else quit. (Never call
    /// window.remove_window() from a mouse handler: removing the
    /// window mid-dispatch crashes GPUI.)
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.any_dirty_file_buffer(cx) {
            self.pending_quit = true;
            self.open_confirm(
                "Save modified buffers? (s)ave all (d)iscard (c)ancel",
                "quit",
                window,
                cx,
            );
        } else {
            cx.quit();
        }
    }

    /// Create `path`'s parent directory (and parents) when it is
    /// missing; a no-op when it already exists.
    pub(crate) fn create_missing_parent_dir(&self, path: &Path) -> Result<(), String> {
        match self.service.missing_parent_dir(path) {
            Some(dir) => self.service.make_directory(&dir).map(|_| ()),
            None => Ok(()),
        }
    }

    /// Finish `C-x d` / `M-x dired`: resolve `path` to a directory
    /// (itself, or its containing directory for a file) and show
    /// it in Files as the external root. A missing/unreadable
    /// directory is echoed and the minibuffer stays open so the
    /// typed path can be fixed (mirrors find-file on a directory).
    pub(crate) fn finish_open_directory(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = crate::nav::dired_target_dir(path) else {
            self.set_status(format!("No directory for {}", path.display()), cx);
            return;
        };
        if let Err(e) = self.service.list_dir_entries(&dir) {
            self.set_status(e, cx);
            return;
        }
        self.close_minibuffer(window, cx);
        self.show_dir_in_files_external(&dir, cx);
    }

    /// Record a file opening in the frecency stats (prescient-
    /// style). Centralized here so every open path (find-file,
    /// sidebar, agenda, links, search entries) counts exactly
    /// once (persisted); keys match `payload_frecency_key`.
    pub(crate) fn record_file_use(&self, path: &Path) {
        self.service
            .record_frecency(&format!("file:{}", path.display()));
    }

    /// Session-only counterpart for buffer switching (`C-x b`):
    /// boosts the buffer's file for the rest of this launch without
    /// writing to `frecency.tsv`, so restarts are unaffected.
    pub(crate) fn record_file_use_session(&self, path: &Path) {
        self.service
            .record_frecency_session(&format!("file:{}", path.display()));
    }

    /// Directory counterpart of [`Self::record_file_use`]:
    /// find-file TAB/RET navigation and showing a directory in
    /// Files both land here, so intermediate directories of a
    /// deep path count too.
    pub(crate) fn record_dir_use(&self, path: &Path) {
        self.service
            .record_frecency(&format!("dir:{}", path.display()));
    }

    /// Record one completed minibuffer choice in the frecency
    /// stats: commands, and save-as targets (a write counts as
    /// use). File opens and directory shows are recorded
    /// centrally by `record_file_use`/`record_dir_use` at the
    /// open/show call sites, so they are not repeated here.
    pub(crate) fn record_minibuffer_use(
        &mut self,
        mode: MiniMode,
        input: &str,
        cx: &mut Context<Self>,
    ) {
        let (payload, input_selected) = {
            let mb = self.minibuffer.read(cx);
            (mb.state.accept(), mb.state.input_selected)
        };
        // Save-as directory targets fall through to
        // `enter_find_dir`/`show_dir_in_files`, which record the
        // directory centrally; only actual file targets are
        // recorded here.
        let key = match &payload {
            Some(Payload::Command(name)) => Some(format!("cmd:{name}")),
            Some(Payload::FilePath(p)) if mode == MiniMode::SaveAs && !p.is_dir() => {
                Some(format!("file:{}", p.display()))
            }
            _ if mode == MiniMode::SaveAs && (input_selected || payload.is_none()) => {
                let p = crate::nav::resolve_typed_path(
                    input,
                    &self.find_base_dir.clone(),
                    &dirs_home(),
                );
                if p.is_dir() {
                    None
                } else {
                    Some(format!("file:{}", p.display()))
                }
            }
            _ => None,
        };
        if let Some(key) = key {
            self.service.record_frecency(&key);
        }
    }

    // -- agenda commands ---------------------------------------------------

    // -- agenda execution ----------------------------------------------------

    pub(crate) fn handle_minibuffer_accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.minibuffer.read(cx).state.mode;
        let input = self.minibuffer.read(cx).state.input.clone();
        // Confirm mode: single-key answers (also immediate y/n/r keys).
        if mode == MiniMode::Confirm {
            let ch = input.trim().to_lowercase();
            let answer = if ["s", "d", "c", "y", "n", "r"].contains(&ch.as_str()) {
                ch.clone()
            } else {
                "c".to_string()
            };
            self.dispatch_confirm_answer(&answer, window, cx);
            return;
        }
        if mode == MiniMode::SpellLanguages {
            // RET confirms the whole comma-separated line.
            self.spell_languages_apply_from_input(window, cx);
            return;
        }
        if mode == MiniMode::SpellLanguagesSave {
            let (chosen, bid, payload) = {
                let mb = self.minibuffer.read(cx);
                (
                    mb.state.spell_chosen.clone(),
                    mb.state.spell_buffer_id,
                    mb.state.accept(),
                )
            };
            self.close_minibuffer(window, cx);
            match (payload, bid) {
                (Some(Payload::SpellSaveToFile), Some(bid)) => {
                    self.save_spell_languages_to_file(bid, &chosen, cx)
                }
                _ => self.set_status("Spell languages set for this buffer", cx),
            }
            return;
        }
        // Text prompts for agenda actions resolve here. List
        // pickers (TODO state, bulk TODO) also set a pending prompt
        // but resolve through their payloads in the Palette branch.
        if self.pending_agenda_prompt.is_some() && mode != MiniMode::Palette {
            let pending = self.pending_agenda_prompt.take();
            self.close_minibuffer(window, cx);
            self.handle_agenda_prompt_accept(pending.expect("checked"), &input, window, cx);
            return;
        }
        if mode == MiniMode::Palette {
            // Typed free-text fallbacks for list pickers.
            if self.minibuffer.read(cx).state.accept().is_none() {
                if self.pending_refile.is_some() {
                    let dest = self
                        .pending_refile
                        .as_ref()
                        .map(|(_, _, d)| d.clone())
                        .unwrap_or_default();
                    self.close_minibuffer(window, cx);
                    let h = input.trim();
                    let heading = if h.is_empty() {
                        None
                    } else {
                        Some(h.to_string())
                    };
                    self.do_refile_finish(dest, heading, cx);
                    return;
                }
                if self.pending_agenda_prompt.is_some() {
                    let pending = self.pending_agenda_prompt.take();
                    self.close_minibuffer(window, cx);
                    self.handle_agenda_prompt_accept(pending.expect("checked"), &input, window, cx);
                    return;
                }
            }
            if let Some(payload) = self.minibuffer.read(cx).state.accept() {
                match payload {
                    Payload::AgendaTodo(state) => {
                        self.close_minibuffer(window, cx);
                        match self.pending_agenda_prompt.take() {
                            Some(PendingAgendaPrompt::TodoNote { hit, .. }) => {
                                self.agenda_after_todo_choice(&hit, state, window, cx);
                            }
                            Some(PendingAgendaPrompt::BulkTodo) => {
                                let hits = self.agenda_bulk_hits();
                                self.agenda_bulk_todo(&hits, state, cx);
                                self.agenda.marks.clear();
                            }
                            _ => {}
                        }
                        return;
                    }
                    Payload::AgendaTodoKeyword(kw) => {
                        let append = self.pending_agenda_append;
                        self.pending_agenda_append = false;
                        self.close_minibuffer(window, cx);
                        self.agenda_set_spec(
                            AgendaSpecKey::TodoSelect { keyword: kw },
                            append,
                            window,
                            cx,
                        );
                        return;
                    }
                    Payload::AgendaFilterTag(tag) => {
                        self.close_minibuffer(window, cx);
                        self.agenda_apply_filter(&format!("+{tag}"), cx);
                        return;
                    }
                    Payload::RefileHeading(heading) => {
                        self.close_minibuffer(window, cx);
                        if let Some((_, _, dest)) = self.pending_refile.clone() {
                            let h = if heading.is_empty() {
                                None
                            } else {
                                Some(heading)
                            };
                            self.do_refile_finish(dest, h, cx);
                        }
                        return;
                    }
                    _ => {}
                }
            }
        }
        if mode == MiniMode::TextPrompt {
            // Take pending-create before close clears it.
            let create_parent = self.pending_create.take();
            let rename_old = self.pending_rename.take();
            let make_directory_prompt = std::mem::take(&mut self.pending_make_directory);
            let structure_prompt = std::mem::take(&mut self.pending_structure_template);
            let emphasize_prompt = std::mem::take(&mut self.pending_emphasize);
            // Take before close: `close_minibuffer` clears these.
            let inspector_prompt = self.pending_inspector.take();
            let set_effort_prompt = std::mem::take(&mut self.pending_set_effort);
            self.close_minibuffer(window, cx);
            if let Some(parent) = create_parent {
                let name = input.trim().trim_end_matches('/').to_string();
                let is_folder = input.trim().ends_with('/');
                if !name.is_empty() {
                    // Sanitize: keep the entry inside the parent.
                    let rel = Path::new(&name);
                    let safe: PathBuf = rel
                        .components()
                        .filter(|c| matches!(c, std::path::Component::Normal(_)))
                        .map(|c| c.as_os_str().to_os_string())
                        .collect();
                    if !safe.as_os_str().is_empty() {
                        let target = parent.join(&safe);
                        let result = if is_folder {
                            self.service.create_dir(&target)
                        } else {
                            self.service.create_file(&target)
                        };
                        match result {
                            Ok(()) => {
                                self.expand_dir_chain(&parent);
                                self.refresh_files();
                                if is_folder {
                                    self.set_status(
                                        format!("Created folder {}", target.display()),
                                        cx,
                                    );
                                } else {
                                    self.open_file_replace(&target, None, cx);
                                    self.focus_editor_view(window, cx);
                                }
                            }
                            Err(e) => self.set_status(e, cx),
                        }
                    }
                }
                return;
            }
            if structure_prompt {
                let action = match input.trim().to_lowercase().as_str() {
                    "src" => Some(EditorMenuAction::InsertSrc),
                    "quote" => Some(EditorMenuAction::InsertQuote),
                    "comment" => Some(EditorMenuAction::InsertComment),
                    _ => None,
                };
                match action {
                    Some(a) => self.do_editor_action(a, window, cx),
                    None => {
                        self.set_status("Structure template type must be src, quote or comment", cx)
                    }
                }
                return;
            }
            if emphasize_prompt {
                let marker: Option<&'static str> = match input.trim() {
                    "*" => Some("*"),
                    "/" => Some("/"),
                    "_" => Some("_"),
                    "+" => Some("+"),
                    "~" => Some("~"),
                    "=" => Some("="),
                    _ => None,
                };
                match marker {
                    Some(m) => self.do_editor_action(EditorMenuAction::Wrap(m), window, cx),
                    None => self.set_status("Emphasis marker must be one of * / _ + ~ =", cx),
                }
                return;
            }
            if let Some(old) = rename_old {
                self.finish_rename(&old, &input, window, cx);
                return;
            }
            if make_directory_prompt {
                self.finish_make_directory(&input, cx);
                return;
            }
            if let Some(mut pc) = self.pending_capture.take() {
                let prompt = pc.prompts.pop_front().unwrap_or(PromptRequest {
                    key: String::new(),
                    label: String::new(),
                    default: String::new(),
                    completions: Vec::new(),
                    kind: PromptKind::Text,
                });
                let mut answer = input.trim().to_string();
                if matches!(prompt.kind, PromptKind::Date { .. }) && !answer.is_empty() {
                    // %^t answers are dates; expand to an active stamp.
                    match parse_date_input(&answer, self.service.today()) {
                        DateInput::Date(d) => {
                            answer = format!(
                                "<{:04}-{:02}-{:02} {}>",
                                d.year,
                                d.month,
                                d.day,
                                weekday_abbr(d)
                            );
                        }
                        DateInput::Clear => answer.clear(),
                        DateInput::Invalid => {}
                    }
                }
                if !answer.is_empty() {
                    pc.ctx.prompt_answers.insert(prompt.key.clone(), answer);
                }
                if let Some(next) = pc.prompts.front().cloned() {
                    self.pending_capture = Some(pc);
                    self.open_minibuffer(
                        MiniMode::TextPrompt,
                        &Self::capture_prompt_label(&next),
                        Vec::new(),
                        window,
                        cx,
                    );
                } else {
                    self.finish_capture(&pc.key.clone(), pc.ctx, window, cx);
                }
                return;
            }
            if let Some(which) = inspector_prompt {
                self.apply_inspector_planning(which, input.trim(), cx);
                return;
            }
            if set_effort_prompt {
                self.apply_set_effort(input.trim(), cx);
                return;
            }
            if let Some((src, start, dest)) = self.pending_refile.take() {
                let headline = {
                    let t = input.trim();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    }
                };
                self.pending_refile = Some((src, start, dest.clone()));
                self.do_refile_finish(dest, headline, cx);
            }
            return;
        }
        // Frecency: record the choice before the branches below
        // consume/close the minibuffer (typed paths included).
        self.record_minibuffer_use(mode, &input, cx);
        // C-x d (`dired`): same minibuffer/completion/navigation
        // as find-file, but RET always lands on a directory shown
        // in Files (external root) — the typed/selected directory
        // itself, or a file's containing directory. Never a buffer.
        if mode == MiniMode::FindDir {
            let payload = self.minibuffer.read(cx).state.accept();
            let chosen = match payload {
                Some(Payload::DirPath(p) | Payload::FilePath(p)) => Some(p),
                _ => None,
            };
            let base = self.find_base_dir.clone();
            let path = chosen
                .unwrap_or_else(|| crate::nav::resolve_typed_path(&input, &base, &dirs_home()));
            self.finish_open_directory(&path, window, cx);
            return;
        }
        // Find-file/save-as with the input row selected (or no
        // candidate): RET acts on the typed path itself. A directory
        // is entered (never opened as a buffer); a file is opened
        // (created as an empty buffer when it does not exist yet).
        if matches!(mode, MiniMode::FindFile | MiniMode::SaveAs) {
            let st = self.minibuffer.read(cx).state.clone();
            if st.input_selected || st.selected_candidate().is_none() {
                let resolved = crate::nav::resolve_typed_path(
                    &input,
                    &self.find_base_dir.clone(),
                    &dirs_home(),
                );
                if resolved.is_dir() {
                    // Permission problems surface as an empty list;
                    // match on read access explicitly for a clear echo.
                    if let Err(e) = self.service.list_dir_entries(&resolved) {
                        self.set_status(e, cx);
                        return;
                    }
                    if mode == MiniMode::FindFile && self.pending_refile.is_none() {
                        // RET on a directory finishes: show it in Files.
                        self.close_minibuffer(window, cx);
                        self.show_dir_in_files(&resolved, cx);
                    } else {
                        self.enter_find_dir(&resolved, cx);
                    }
                    return;
                }
                self.close_minibuffer(window, cx);
                if mode == MiniMode::SaveAs {
                    self.do_save_as(&resolved, window, cx);
                } else if self.pending_refile.is_some() {
                    let (src, start, _) = self.pending_refile.take().unwrap();
                    self.pending_refile = Some((src, start, resolved.clone()));
                    self.open_refile_heading_picker(&resolved, window, cx);
                } else {
                    self.open_file_replace(&resolved, None, cx);
                    self.focus_editor_view(window, cx);
                }
                return;
            }
        }
        // File/directory payloads get path-completion behavior.
        let payload = self.minibuffer.read(cx).state.accept();
        match payload {
            Some(Payload::DirPath(dir)) => {
                if mode == MiniMode::FindFile && self.pending_refile.is_none() {
                    self.close_minibuffer(window, cx);
                    self.show_dir_in_files(&dir, cx);
                } else if matches!(mode, MiniMode::FindFile | MiniMode::SaveAs) {
                    self.enter_find_dir(&dir, cx);
                } else {
                    let cands = self.file_candidates(&dir);
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.open(
                            mode,
                            format!("Find file: {}", dir.display()),
                            cands,
                            window,
                            mcx,
                        );
                    });
                }
            }
            Some(Payload::FilePath(path)) => {
                if path.is_dir() {
                    // A directory is navigation, never a buffer.
                    self.show_dir_in_files(&path, cx);
                    self.close_minibuffer(window, cx);
                    return;
                }
                self.close_minibuffer(window, cx);
                if mode == MiniMode::SaveAs {
                    self.do_save_as(&path, window, cx);
                } else if self.pending_refile.is_some() {
                    if let Some((src, start, _)) = self.pending_refile.take() {
                        self.pending_refile = Some((src, start, path.clone()));
                        self.open_refile_heading_picker(&path, window, cx);
                    }
                } else if crate::workspace::is_org_path(&path) || mode == MiniMode::FindFile {
                    self.open_file_replace(&path, None, cx);
                    self.focus_editor_view(window, cx);
                } else {
                    match self.service.open_external(&path) {
                        Ok(()) => {}
                        Err(e) => self.set_status(e, cx),
                    }
                }
            }
            Some(Payload::BufferId(id)) => {
                self.close_minibuffer(window, cx);
                if let Some(idx) = self.editors.iter().position(|e| e.read(cx).buffer.id == id) {
                    self.switch_to_buffer(idx, window, cx);
                }
            }
            Some(Payload::Command(name)) => {
                self.close_minibuffer(window, cx);
                self.command_by_name(&name, window, cx);
            }
            Some(Payload::CaptureKey(key)) => {
                self.close_minibuffer(window, cx);
                self.do_capture(&key, window, cx);
            }
            Some(Payload::SearchEntry(file, start)) => {
                self.close_minibuffer(window, cx);
                self.open_file(&file, None, cx);
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| {
                    e.buffer.collapse(start.min(e.buffer.len()));
                    ecx.notify();
                });
                self.focus_editor_view(window, cx);
            }
            Some(Payload::TextInput) => {
                self.close_minibuffer(window, cx);
            }
            Some(
                Payload::AgendaTodo(_)
                | Payload::AgendaTodoKeyword(_)
                | Payload::AgendaFilterTag(_)
                | Payload::RefileHeading(_),
            ) => {
                // Handled in the Palette branch above; stale here.
                self.close_minibuffer(window, cx);
            }
            Some(
                Payload::SpellLanguage(_)
                | Payload::SpellUnavailable(_)
                | Payload::SpellBufferOnly
                | Payload::SpellSaveToFile,
            ) => {
                // Handled by the SpellLanguages modes above; reaching
                // here means a stale minibuffer — just close it.
                self.close_minibuffer(window, cx);
            }
            None => {
                // Typed a path manually.
                let typed = input.trim().to_string();
                if mode == MiniMode::Buffers && !typed.is_empty() {
                    // `C-x b` on a name with no matching buffer:
                    // create a path-less scratch buffer under that
                    // name (Emacs `get-buffer-or-create`). Saving
                    // it later prompts for a file, exactly like
                    // *scratch* — it must not silently land in
                    // `org_dir` the way the typed-path fallback
                    // below would put it.
                    self.close_minibuffer(window, cx);
                    self.open_named_scratch(&typed, window, cx);
                } else if !typed.is_empty() {
                    let p = expand_home(&typed);
                    let p = if p.is_absolute() {
                        p
                    } else {
                        self.service.config().org_dir.join(p)
                    };
                    if p.is_dir() {
                        let cands = self.file_candidates(&p);
                        self.minibuffer.update(cx, |mb, mcx| {
                            mb.open(
                                MiniMode::FindFile,
                                format!("Find file: {}", p.display()),
                                cands,
                                window,
                                mcx,
                            );
                        });
                        return;
                    }
                    self.close_minibuffer(window, cx);
                    if mode == MiniMode::SaveAs {
                        self.do_save_as(&p, window, cx);
                    } else {
                        self.open_file_replace(&p, None, cx);
                        self.focus_editor_view(window, cx);
                    }
                }
            }
        }
    }
}
