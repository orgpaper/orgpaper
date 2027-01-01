use super::*;
/// Build the keymap for the current config: the profile defaults
/// with the `[[keybinding]]` entries layered on top (all-or-nothing:
/// on a validation error the result is the defaults alone and the
/// report carries every problem for the diagnostic).
pub(crate) fn make_keymap(service: &OrgService) -> (Keymap, KeybindingReport) {
    let cfg = service.config();
    let profile = KeymapProfile::from_config(&cfg.keymap_profile);
    if cfg.keybindings.is_empty() {
        // No user entries: the profile defaults as they are.
        return (
            Keymap::new_for_profile(profile),
            KeybindingReport::default(),
        );
    }
    let (bindings, report) = crate::keymap::apply_user_keybindings(profile, &cfg.keybindings);
    (Keymap::build(bindings, profile), report)
}

/// Commands whose execution edits the focused editor buffer's
/// text (directly, or by opening a prompt that will). Used to
/// guard editing past an unconfirmed on-disk change in
/// `exec_command`. Agenda commands are excluded: they run through
/// the service with their own save-first flow, and the focused
/// agenda panel is read-only.
fn cmd_may_edit_buffer(cmd: Cmd) -> bool {
    matches!(
        cmd,
        Cmd::CycleTodo
            | Cmd::SetTodoState
            | Cmd::SetPriority
            | Cmd::ClockToggle
            | Cmd::ClockIn
            | Cmd::ClockOut
            | Cmd::ClockCancel
            | Cmd::InspectorScheduled
            | Cmd::InspectorDeadline
            | Cmd::OrgSetEffort
            | Cmd::Refile
            | Cmd::Archive
            | Cmd::Undo
            | Cmd::Redo
            | Cmd::OrgIdNew
            | Cmd::OrgIdGetCreate
            | Cmd::TableRecalculate
            | Cmd::CalcCurrentTblfm
            | Cmd::TableIterate
            | Cmd::ToggleHeading
            | Cmd::OrgCtrlCCtrlC
    )
}

/// Contextual C-c sequences for which-key, by caret context, each
/// paired with the command it will actually run here: `C-c *` is
/// `org-toggle-heading` on a plain line, `org-table-recalculate`
/// in a table, and `org-table-calc-current-TBLFM` on a formula
/// line; `C-c C-c` (`org-ctrl-c-ctrl-c`) is listed in a table
/// (current row, the whole table with a prefix argument) and on
/// a formula line (that line). Elsewhere it can only report that
/// it can do nothing useful, so it is not advertised there.
pub(crate) fn contextual_c_c_completions(ctx: Option<TableContext>) -> Vec<(Vec<Chord>, Cmd)> {
    let star = Chord {
        ctrl: false,
        alt: false,
        cmd: false,
        shift: true,
        key: "*".into(),
    };
    match ctx {
        Some(TableContext::FormulaLine { .. }) => vec![
            (vec![Chord::ctrl("c"), star.clone()], Cmd::CalcCurrentTblfm),
            (vec![Chord::ctrl("c"), Chord::ctrl("c")], Cmd::OrgCtrlCCtrlC),
        ],
        Some(_) => vec![
            (vec![Chord::ctrl("c"), star], Cmd::TableRecalculate),
            (vec![Chord::ctrl("c"), Chord::ctrl("c")], Cmd::OrgCtrlCCtrlC),
        ],
        None => vec![(vec![Chord::ctrl("c"), star], Cmd::ToggleHeading)],
    }
}

/// Commands that always appear in the command palette even when
/// they have no keybinding (the line-number toggles never do; the
/// agenda/sidebar/inspector toggles only through a [[keybinding]]
/// entry — in that case they already appear from the bindings list,
/// with their keys, and are filtered out here by `seen`). Archive has no
/// chord in either profile, so it comes from here. In the system
/// profile the Emacs-only chords (schedule/deadline/clock/refile,
/// mark exchange, window resizing, ...) are unbound, so they are
/// listed here too and drop out via `seen` whenever they are bound.
pub(crate) fn palette_always_commands(seen: &[Cmd], profile: KeymapProfile) -> Vec<Cmd> {
    let mut always = vec![
        Cmd::LineNumberMode,
        Cmd::GlobalLineNumberMode,
        Cmd::AgendaDispatch,
        Cmd::AgendaQuit,
        Cmd::AgendaRedo,
        Cmd::AgendaTodo,
        Cmd::AgendaClockIn,
        Cmd::AgendaClockOut,
        Cmd::AgendaClockCancel,
        Cmd::AgendaSearchForward,
        Cmd::AgendaSearchBackward,
        Cmd::AgendaLater,
        Cmd::AgendaEarlier,
        Cmd::AgendaGotoToday,
        Cmd::AgendaGotoDate,
        Cmd::AgendaDayView,
        Cmd::AgendaWeekView,
        Cmd::AgendaFortnightView,
        Cmd::AgendaMonthView,
        Cmd::AgendaYearView,
        Cmd::AgendaResetView,
        Cmd::AgendaViewDispatch,
        Cmd::AgendaFilter,
        Cmd::AgendaFilterByTag,
        Cmd::AgendaFilterByRegexp,
        Cmd::AgendaFilterByEffort,
        Cmd::AgendaFilterByCategory,
        Cmd::AgendaFilterByTopHeadline,
        Cmd::AgendaFilterRemoveAll,
        Cmd::AgendaRefile,
        Cmd::AgendaKill,
        Cmd::AgendaArchive,
        Cmd::AgendaSchedule,
        Cmd::AgendaDeadline,
        Cmd::AgendaDatePrompt,
        Cmd::AgendaPriorityUp,
        Cmd::AgendaPriorityDown,
        Cmd::AgendaSetPriority,
        Cmd::AgendaSetTags,
        Cmd::AgendaSetEffort,
        Cmd::OrgSetEffort,
        Cmd::AgendaAddNote,
        Cmd::AgendaShowEntry,
        Cmd::AgendaRecenter,
        Cmd::AgendaSaveAll,
        Cmd::AgendaFollowMode,
        Cmd::AgendaLogMode,
        Cmd::AgendaClockReportMode,
        Cmd::AgendaAppendView,
        Cmd::AgendaDeleteOtherWindows,
        Cmd::AgendaList,
        Cmd::TodoList,
        Cmd::TodoListSelect,
        Cmd::TagsView,
        Cmd::TagsTodoView,
        Cmd::SearchView,
        Cmd::SearchTodoView,
        Cmd::StuckProjects,
        Cmd::OrgIdNew,
        Cmd::OrgIdGetCreate,
        Cmd::OrgIdCopy,
        Cmd::OrgIdGoto,
        Cmd::SidebarToggle,
        Cmd::InspectorToggle,
        Cmd::AgendaToggle,
        Cmd::SpellToggle,
        Cmd::Archive,
    ];
    if profile.is_system() {
        always.extend([
            Cmd::CycleTodo,
            Cmd::InspectorScheduled,
            Cmd::InspectorDeadline,
            Cmd::ClockToggle,
            Cmd::ClockOut,
            Cmd::ClockIn,
            Cmd::ClockInLast,
            Cmd::ClockCancel,
            Cmd::ClockGoto,
            Cmd::Refile,
            Cmd::KillBuffer,
            Cmd::ExchangeMark,
            Cmd::DeleteOtherWindows,
            Cmd::EnlargeWindow,
            Cmd::ShrinkWindow,
            Cmd::EnlargeWindowHorizontally,
            Cmd::ShrinkWindowHorizontally,
            Cmd::BalanceWindows,
            Cmd::Abort,
            Cmd::FocusToggle,
        ]);
    }
    always.into_iter().filter(|c| !seen.contains(c)).collect()
}

pub fn bind_app_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("cmd-q", QuitApp, None)]);
}

impl WorkspaceView {
    /// Entry under the focused editor's caret, as a stable ref
    /// (for last-clocked tracking in the clock commands).
    fn caret_entry_ref(&self, cx: &mut Context<Self>) -> Option<orgpaper_core::model::EntryRef> {
        let ed = self.focused_editor();
        let (path, text, caret) = {
            let b = &ed.read(cx).buffer;
            (b.path.clone(), b.snapshot(), b.cursor())
        };
        let path = path.unwrap_or_else(|| PathBuf::from("scratch.org"));
        let cfg = self.service.core_config();
        orgpaper_core::model::parse_entries(&text, &path, &cfg)
            .iter()
            .rfind(|e| e.start <= caret)
            .map(orgpaper_core::model::EntryRef::from_entry)
    }

    /// Open `r`'s file and put the caret on the entry (resolved
    /// against the fresh buffer text, so stale offsets from unsaved
    /// edits above the heading do not strand the caret).
    fn goto_entry_ref(
        &mut self,
        r: &orgpaper_core::model::EntryRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file(&r.file, None, cx);
        let ed = self.focused_editor();
        let text = ed.read(cx).buffer.snapshot();
        let cfg = self.service.effective_core_config(&r.file, &text);
        let entries = orgpaper_core::model::parse_entries(&text, &r.file, &cfg);
        let start = r.resolve(&entries).map(|e| e.start).unwrap_or(r.start);
        ed.update(cx, |e, ecx| {
            e.buffer.collapse(start.min(e.buffer.len()));
            ecx.notify();
        });
        self.focus_editor_view(window, cx);
    }

    pub(crate) fn exec_command(&mut self, cmd: Cmd, window: &mut Window, cx: &mut Context<Self>) {
        // A command that would edit a dirty buffer whose file
        // changed on disk asks first; the command is dropped and
        // must be re-invoked after answering yes, like the
        // swallowed keystroke in `mode_text`.
        if cmd_may_edit_buffer(cmd) && self.prompt_edit_conflict_if_any(window, cx) {
            return;
        }
        match cmd {
            Cmd::OpenFile => self.open_find_file(MiniMode::FindFile, "Find file: ", window, cx),
            Cmd::OpenDirectory => {
                self.open_find_file(MiniMode::FindDir, "Open directory: ", window, cx)
            }
            Cmd::SwitchBuffer => self.open_buffer_switcher(window, cx),
            Cmd::KillBuffer => self.kill_focused(window, cx),
            Cmd::Quit => self.request_quit(window, cx),
            Cmd::CommandPalette => self.open_palette(window, cx),
            Cmd::CycleTodo => {
                if self.agenda.focused && self.agenda.open {
                    self.exec_agenda_command(AgendaCommand::Todo, window, cx);
                } else if self.prefix_arg.is_some() {
                    // C-u C-c C-t: cycle with a forced note prompt.
                    self.prefix_arg = None;
                    self.cycle_todo_with_note_prompt(window, cx);
                } else {
                    let ed = self.focused_editor();
                    ed.update(cx, |e, ecx| e.cycle_todo_at_caret(ecx));
                    self.mark_stats_dirty(cx);
                    self.mark_clocks_dirty(cx);
                }
            }
            Cmd::ClockToggle => {
                let entry_ref = self.caret_entry_ref(cx);
                let ed = self.focused_editor();
                let clocked_out = ed.update(cx, |e, ecx| e.clock_out_at_caret(ecx));
                if clocked_out {
                    if let Some(r) = entry_ref {
                        self.last_clocked = Some(r);
                    }
                } else {
                    let clocked_in = ed.update(cx, |e, ecx| e.clock_in_at_caret(ecx));
                    if clocked_in {
                        if let Some(r) = entry_ref {
                            self.last_clocked = Some(r);
                        }
                    }
                }
                self.mark_clocks_dirty(cx);
            }
            Cmd::ClockIn => {
                let entry_ref = self.caret_entry_ref(cx);
                let ed = self.focused_editor();
                let changed = ed.update(cx, |e, ecx| e.clock_in_at_caret(ecx));
                if changed {
                    if let Some(r) = entry_ref {
                        self.last_clocked = Some(r);
                    }
                    self.mark_clocks_dirty(cx);
                } else if entry_ref.is_none() {
                    self.set_status("No entry at point", cx);
                } else {
                    self.set_status("Already clocked in on this entry", cx);
                }
            }
            Cmd::ClockOut => {
                let ed = self.focused_editor();
                let changed = ed.update(cx, |e, ecx| e.clock_out_at_caret(ecx));
                if changed {
                    self.mark_clocks_dirty(cx);
                } else {
                    self.set_status("No running clock on this entry", cx);
                }
            }
            Cmd::ClockCancel => {
                let ed = self.focused_editor();
                let changed = ed.update(cx, |e, ecx| e.clock_cancel_at_caret(ecx));
                if changed {
                    self.mark_clocks_dirty(cx);
                } else {
                    self.set_status("No running clock on this entry", cx);
                }
            }
            Cmd::ClockInLast => {
                // Synchronous reader below: refresh now, not at
                // the next render.
                self.refresh_running_clocks(cx);
                let target = self
                    .last_clocked
                    .clone()
                    .or_else(|| self.running_clocks.last().map(|c| c.entry_ref.clone()));
                match target {
                    None => self.set_status("No last clocked task", cx),
                    Some(r) => {
                        let _ = self.save_first_buffers_of(&r.file, cx);
                        let resolved =
                            self.service.read_file(&r.file).ok().and_then(|(text, _)| {
                                let before = text.clone();
                                let cfg = self.service.effective_core_config(&r.file, &text);
                                let entries =
                                    orgpaper_core::model::parse_entries(&text, &r.file, &cfg);
                                r.resolve(&entries).map(|e| (e.start, before))
                            });
                        match resolved {
                            Some((start, before)) => {
                                let now = self.service.now();
                                match self.service.op_clock_in(&r.file, start, now) {
                                    Ok(edited) => {
                                        self.last_clocked = Some(r.clone());
                                        self.record_and_apply_service_edit(
                                            &r.file,
                                            &before,
                                            &edited,
                                            "clock change",
                                            cx,
                                        );
                                        self.mark_clocks_dirty(cx);
                                        self.goto_entry_ref(&r, window, cx);
                                        self.set_status(
                                            format!("Clocked in: {}", r.file.display()),
                                            cx,
                                        );
                                    }
                                    Err(e) => self.set_status_error(e, cx),
                                }
                            }
                            None => self.set_status("Last clocked entry no longer exists", cx),
                        }
                    }
                }
            }
            Cmd::ClockGoto => {
                // Synchronous reader below: refresh now, not at
                // the next render.
                self.refresh_running_clocks(cx);
                let target = self
                    .last_clocked
                    .clone()
                    .or_else(|| self.running_clocks.last().map(|c| c.entry_ref.clone()));
                match target {
                    Some(r) => self.goto_entry_ref(&r, window, cx),
                    None => self.set_status("No clocked task to go to", cx),
                }
            }
            Cmd::InspectorScheduled => {
                if self.agenda.focused && self.agenda.open {
                    self.exec_agenda_command(AgendaCommand::Schedule, window, cx);
                    return;
                }
                self.pending_inspector = Some(WhichPlanning::Scheduled);
                let current = self.editor_planning_date(&WhichPlanning::Scheduled, cx);
                let label = Self::planning_prompt_label("SCHEDULED", current.as_deref());
                self.open_date_text_prompt(&label, window, cx);
            }
            Cmd::InspectorDeadline => {
                if self.agenda.focused && self.agenda.open {
                    self.exec_agenda_command(AgendaCommand::DeadlineCmd, window, cx);
                    return;
                }
                self.pending_inspector = Some(WhichPlanning::Deadline);
                let current = self.editor_planning_date(&WhichPlanning::Deadline, cx);
                let label = Self::planning_prompt_label("DEADLINE", current.as_deref());
                self.open_date_text_prompt(&label, window, cx);
            }
            Cmd::OrgSetEffort => {
                if self.agenda.focused && self.agenda.open {
                    self.exec_agenda_command(AgendaCommand::SetEffort, window, cx);
                    return;
                }
                self.open_set_effort_prompt(window, cx);
            }
            Cmd::AgendaDispatch => {
                self.open_agenda_dispatcher(false, window, cx);
            }
            Cmd::AgendaList => self.open_agenda_view_key("a", false, window, cx),
            Cmd::TodoList => self.open_agenda_view_key("t", false, window, cx),
            Cmd::TodoListSelect => self.open_agenda_view_key("T", false, window, cx),
            Cmd::TagsView => self.open_agenda_view_key("m", false, window, cx),
            Cmd::TagsTodoView => self.open_agenda_view_key("M", false, window, cx),
            Cmd::SearchView => self.open_agenda_view_key("s", false, window, cx),
            Cmd::SearchTodoView => self.open_agenda_view_key("S", false, window, cx),
            Cmd::StuckProjects => self.open_agenda_view_key("#", false, window, cx),
            Cmd::OrgIdNew => self.exec_org_id_new(window, cx),
            Cmd::OrgIdGetCreate => self.exec_org_id(OrgIdMode::GetCreate, window, cx),
            Cmd::OrgIdCopy => self.exec_org_id(OrgIdMode::Copy, window, cx),
            Cmd::OrgIdGoto => self.exec_org_id_goto(window, cx),
            _ if cmd_to_agenda_command(cmd).is_some() => {
                let acmd = cmd_to_agenda_command(cmd).expect("checked");
                if self.agenda.open {
                    if !self.agenda.focused {
                        self.agenda.focused = true;
                    }
                    self.exec_agenda_command(acmd, window, cx);
                } else {
                    self.set_status("Agenda is not open", cx);
                }
            }
            Cmd::SidebarToggle => {
                self.sidebar_open = !self.sidebar_open;
                cx.notify();
            }
            Cmd::InspectorToggle => {
                self.inspector_open = !self.inspector_open;
                cx.notify();
            }
            Cmd::AgendaToggle => self.toggle_agenda_panel(window, cx),
            Cmd::SpellToggle => self.toggle_spellcheck(window, cx),
            Cmd::Save => self.save_focused(window, cx),
            Cmd::SaveAs => self.open_find_file(MiniMode::SaveAs, "Write file: ", window, cx),
            Cmd::Undo => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.do_undo(ecx));
            }
            Cmd::Redo => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.do_redo(ecx));
            }
            Cmd::Abort => {
                if self.agenda_menu.is_some() {
                    // C-g/Esc closes the context menu only.
                    self.close_agenda_menu();
                    cx.notify();
                } else if self.agenda.focused && self.agenda.open {
                    // C-g cancels a pending panel prefix; it never
                    // closes the panel (q/x do). Idle: no-op.
                    self.agenda.pending = None;
                    self.agenda.digit_arg = None;
                    cx.notify();
                } else if self.search_active {
                    // C-g during isearch: restore the starting point.
                    let origin = self.search_origin;
                    self.finish_search(cx);
                    let ed = self.focused_editor();
                    ed.update(cx, |e, ecx| {
                        e.buffer.collapse(origin);
                        e.clear_mark(ecx);
                    });
                    cx.notify();
                } else if self.minibuffer.read(cx).is_open() {
                    // Cancelling a prompt cancels its pending action too.
                    self.pending_confirm = None;
                    self.close_minibuffer(window, cx);
                } else {
                    let ed = self.focused_editor();
                    ed.update(cx, |e, ecx| {
                        e.table_exit(ecx);
                        if e.mark_active() {
                            e.clear_mark(ecx);
                        }
                    });
                    self.keymap.reset();
                    cx.notify();
                }
            }
            Cmd::FocusToggle => {
                self.focus_mode = !self.focus_mode;
                cx.notify();
            }
            Cmd::NextBuffer => {
                self.cycle_buffer(1, window, cx);
            }
            Cmd::PrevBuffer => {
                self.cycle_buffer(-1, window, cx);
            }
            Cmd::Capture => self.open_capture_picker(window, cx),
            Cmd::Refile => {
                if self.agenda.focused && self.agenda.open {
                    self.exec_agenda_command(AgendaCommand::Refile, window, cx);
                } else {
                    self.do_refile_start(window, cx);
                }
            }
            Cmd::Archive => {
                if self.agenda.focused && self.agenda.open {
                    self.exec_agenda_command(AgendaCommand::ArchiveCmd, window, cx);
                } else {
                    self.do_archive(cx);
                }
            }
            Cmd::SelectAll => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.select_all_cmd(ecx));
            }
            Cmd::ExchangeMark => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.exchange_mark(ecx));
            }
            Cmd::OtherWindow => {
                self.focus_window_by(1, window, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::OtherWindow);
            }
            Cmd::PrevWindow => {
                self.focus_window_by(-1, window, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::OtherWindow);
            }
            Cmd::DeleteOtherWindows => {
                let buf = self.focused_buffer_idx();
                let win = self.focused_leaf();
                self.win_tree = WinNode::Leaf { id: win, buf };
                self.win_focus = win;
                self.pane_editors.clear();
                self.focus_editor_view(window, cx);
                cx.notify();
            }
            Cmd::DeleteWindow => {
                if self.leaves().len() <= 1 {
                    self.set_status("Only one window", cx);
                } else {
                    let win = self.focused_leaf();
                    self.close_pane(win, cx);
                    let next = self.focused_leaf();
                    self.focus_pane(next, window, cx);
                }
            }
            Cmd::EnlargeWindow => {
                self.resize_focused(true, 1, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::Resize);
            }
            Cmd::ShrinkWindow => {
                self.resize_focused(true, -1, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::Resize);
            }
            Cmd::EnlargeWindowHorizontally => {
                self.resize_focused(false, 1, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::Resize);
            }
            Cmd::ShrinkWindowHorizontally => {
                self.resize_focused(false, -1, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::Resize);
            }
            Cmd::BalanceWindows => {
                self.balance_windows(cx);
                // Not repeatable (Emacs repeat map has no +).
                self.repeat_mode = false;
                self.repeat_cmd = None;
                self.repeat_kind = None;
            }
            Cmd::LineNumberMode => {
                let win = self.focused_leaf();
                let cur = self.line_numbers_local.get(&win).copied().unwrap_or(false);
                self.line_numbers_local.insert(win, !cur);
                self.apply_line_numbers(cx);
                cx.notify();
            }
            Cmd::GlobalLineNumberMode => {
                self.line_numbers_global = !self.line_numbers_global;
                self.apply_line_numbers(cx);
                cx.notify();
            }
            // Not trie bindings (contextual intercepts run first);
            // these name the actions the contextual sequences run
            // per context. Dispatched only if reached directly.
            Cmd::TableRecalculate => self.recalc_row_from_context(cx),
            Cmd::CalcCurrentTblfm => self.recalc_line_from_context(cx),
            Cmd::TableIterate => {
                // Emacs: a numeric prefix is the iteration cap
                // (C-u alone counts 4); default 10.
                let max_iterations = match self.prefix_arg.take() {
                    Some(PrefixArg::Numeric(n)) => n.clamp(1, 1000) as usize,
                    Some(PrefixArg::Universal(n)) => (n.clamp(1, 1000)) as usize,
                    None => 10,
                };
                self.iterate_table_from_context(max_iterations, cx);
            }
            Cmd::OrgCtrlCCtrlC => self.org_ctrl_c_ctrl_c(cx),
            Cmd::ToggleHeading => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.toggle_heading_at_caret(ecx));
            }
            Cmd::SplitWindowBelow => {
                // Same buffer in both windows (Emacs split-window-below);
                // the user then opens another buffer there via C-x C-f
                // or the Files sidebar.
                let buf = self.focused_buffer_idx();
                if self.split_focused_with(false, buf, cx).is_some() {
                    self.focus_editor_view(window, cx);
                }
                cx.notify();
            }
            Cmd::SplitWindowRight => {
                let buf = self.focused_buffer_idx();
                if self.split_focused_with(true, buf, cx).is_some() {
                    self.focus_editor_view(window, cx);
                }
                cx.notify();
            }
            // Parameterized commands: the value comes from the caller
            // (inspector chips) through `exec_command_arg`; the bare
            // command has nothing to apply.
            Cmd::SetTodoState => self.set_status("org-todo-set: no state given", cx),
            Cmd::SetPriority => self.set_status("org-set-priority: no priority given", cx),
            _ => {}
        }
        // The prefix argument applies to this one command (Emacs
        // semantics): handlers that consume it take it above, and
        // anything left over is dropped here so a stale `C-u`
        // cannot swallow later digits as an argument.
        self.prefix_arg = None;
    }

    /// Run `cmd` with the value a parameterized command needs. The
    /// keymap trie yields bare [`Cmd`]s; parameterized commands
    /// (inspector chips) carry their value as a [`CmdArg`]. Without
    /// the value the command echoes what it needs (see
    /// `exec_command`).
    pub(crate) fn exec_command_arg(
        &mut self,
        cmd: Cmd,
        arg: Option<CmdArg>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cmd_may_edit_buffer(cmd) && self.prompt_edit_conflict_if_any(window, cx) {
            return;
        }
        match (cmd, arg) {
            (Cmd::SetTodoState, Some(CmdArg::TodoState(keyword))) => {
                self.apply_todo_state(&keyword, cx)
            }
            (Cmd::SetPriority, Some(CmdArg::Priority(priority))) => {
                self.apply_priority(priority, cx)
            }
            _ => self.exec_command(cmd, window, cx),
        }
    }

    /// The entry under the caret, resolved against the live buffer
    /// text: `(text, path, start)`. Callers act on what the inspector
    /// shows (the entry at point); re-resolving at click time keeps a
    /// stale render offset from landing the edit elsewhere.
    fn entry_at_caret_for_op(&self, cx: &Context<Self>) -> Option<(String, PathBuf, usize)> {
        let ed = self.focused_editor();
        let (text, path) = {
            let b = &ed.read(cx).buffer;
            (
                b.snapshot(),
                b.path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("scratch.org")),
            )
        };
        let caret = ed.read(cx).buffer.cursor();
        let entries =
            orgpaper_core::model::parse_entries(&text, &path, &self.service.core_config());
        entries
            .iter()
            .rfind(|e| e.start <= caret)
            .map(|e| (text, path, e.start))
    }

    /// `org-todo-set`: set the TODO state at point to `keyword`
    /// (inspector chip). Failures stay silent, as the chips always
    /// pass a keyword from the configured sequence.
    fn apply_todo_state(&mut self, keyword: &str, cx: &mut Context<Self>) {
        let Some((text, path, start)) = self.entry_at_caret_for_op(cx) else {
            return;
        };
        let edited = match orgpaper_core::ops::set_todo(
            &text,
            &path,
            &self.service.core_config(),
            start,
            Some(keyword),
            self.service.now(),
        ) {
            Ok(e) => e,
            Err(_) => return,
        };
        let ed = self.focused_editor();
        ed.update(cx, |e, ecx| e.apply_core_edited(edited, ecx));
        self.mark_stats_dirty(cx);
    }

    /// `org-set-priority`: set the priority at point; `None` clears
    /// it (inspector chip). Failures stay silent, like
    /// `apply_todo_state`.
    fn apply_priority(&mut self, priority: Option<Priority>, cx: &mut Context<Self>) {
        let Some((text, _path, start)) = self.entry_at_caret_for_op(cx) else {
            return;
        };
        let edited = match orgpaper_core::ops::set_priority(
            &text,
            &self.service.core_config(),
            start,
            priority,
        ) {
            Ok(e) => e,
            Err(_) => return,
        };
        let ed = self.focused_editor();
        ed.update(cx, |e, ecx| e.apply_core_edited(edited, ecx));
    }

    pub(crate) fn command_by_name(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Emacs command names (see `cmd_info` in keymap) plus legacy
        // palette ids as aliases. Simple name->Cmd lookups go through
        // the single command registry in keymap/commands.rs; commands
        // with custom handling stay below.
        if let Some(cmd) = crate::keymap::cmd_by_name(name) {
            self.exec_command(cmd, window, cx);
            return;
        }
        // Commands with custom handling (not a plain exec_command):
        match name {
            "find-file" | "open-file" => Some(Cmd::OpenFile),
            "dired" => Some(Cmd::OpenDirectory),
            "switch-to-buffer" | "switch-buffer" => Some(Cmd::SwitchBuffer),
            "kill-buffer" => Some(Cmd::KillBuffer),
            "kill-emacs" | "quit" => Some(Cmd::Quit),
            "execute-extended-command" => Some(Cmd::CommandPalette),
            "org-todo" | "cycle-todo" => Some(Cmd::CycleTodo),
            "org-clock-in-out" | "clock" => Some(Cmd::ClockToggle),
            "org-clock-in" => Some(Cmd::ClockIn),
            "org-clock-out" => Some(Cmd::ClockOut),
            "org-clock-in-last" => Some(Cmd::ClockInLast),
            "org-clock-cancel" => Some(Cmd::ClockCancel),
            "org-clock-goto" => Some(Cmd::ClockGoto),
            "org-schedule" => Some(Cmd::InspectorScheduled),
            "org-deadline" => Some(Cmd::InspectorDeadline),
            "org-agenda" | "agenda" => Some(Cmd::AgendaDispatch),
            "org-agenda-quit" => Some(Cmd::AgendaQuit),
            "org-agenda-redo" | "org-agenda-redo-all" => Some(Cmd::AgendaRedo),
            "org-agenda-todo" => Some(Cmd::AgendaTodo),
            "org-agenda-clock-in" => Some(Cmd::AgendaClockIn),
            "org-agenda-clock-out" => Some(Cmd::AgendaClockOut),
            "org-agenda-clock-cancel" => Some(Cmd::AgendaClockCancel),
            "org-agenda-search-forward" => Some(Cmd::AgendaSearchForward),
            "org-agenda-search-backward" => Some(Cmd::AgendaSearchBackward),
            "org-agenda-later" => Some(Cmd::AgendaLater),
            "org-agenda-earlier" => Some(Cmd::AgendaEarlier),
            "org-agenda-goto-today" => Some(Cmd::AgendaGotoToday),
            "org-agenda-goto-date" => Some(Cmd::AgendaGotoDate),
            "org-agenda-day-view" => Some(Cmd::AgendaDayView),
            "org-agenda-week-view" => Some(Cmd::AgendaWeekView),
            "org-agenda-fortnight-view" => Some(Cmd::AgendaFortnightView),
            "org-agenda-month-view" => Some(Cmd::AgendaMonthView),
            "org-agenda-year-view" => Some(Cmd::AgendaYearView),
            "org-agenda-reset-view" => Some(Cmd::AgendaResetView),
            "org-agenda-view-mode-dispatch" => Some(Cmd::AgendaViewDispatch),
            "org-agenda-filter" => Some(Cmd::AgendaFilter),
            "org-agenda-filter-by-tag" => Some(Cmd::AgendaFilterByTag),
            "org-agenda-filter-by-regexp" => Some(Cmd::AgendaFilterByRegexp),
            "org-agenda-filter-by-effort" => Some(Cmd::AgendaFilterByEffort),
            "org-agenda-filter-by-category" => Some(Cmd::AgendaFilterByCategory),
            "org-agenda-filter-by-top-headline" => Some(Cmd::AgendaFilterByTopHeadline),
            "org-agenda-filter-remove-all" => Some(Cmd::AgendaFilterRemoveAll),
            "org-agenda-refile" => Some(Cmd::AgendaRefile),
            "org-agenda-kill" => Some(Cmd::AgendaKill),
            "org-agenda-archive" => Some(Cmd::AgendaArchive),
            "org-agenda-schedule" => Some(Cmd::AgendaSchedule),
            "org-agenda-deadline" => Some(Cmd::AgendaDeadline),
            "org-agenda-date-prompt" => Some(Cmd::AgendaDatePrompt),
            "org-agenda-priority-up" => Some(Cmd::AgendaPriorityUp),
            "org-agenda-priority-down" => Some(Cmd::AgendaPriorityDown),
            "org-agenda-priority" => Some(Cmd::AgendaSetPriority),
            "org-agenda-set-tags" => Some(Cmd::AgendaSetTags),
            "org-agenda-set-effort" => Some(Cmd::AgendaSetEffort),
            "org-set-effort" => Some(Cmd::OrgSetEffort),
            "org-agenda-add-note" => Some(Cmd::AgendaAddNote),
            "org-agenda-show-and-scroll-up" => Some(Cmd::AgendaShowEntry),
            "org-agenda-recenter" => Some(Cmd::AgendaRecenter),
            "org-save-all-org-buffers" => Some(Cmd::AgendaSaveAll),
            "org-agenda-follow-mode" => Some(Cmd::AgendaFollowMode),
            "org-agenda-log-mode" => Some(Cmd::AgendaLogMode),
            "org-agenda-clockreport-mode" => Some(Cmd::AgendaClockReportMode),
            "org-agenda-list" => Some(Cmd::AgendaList),
            "org-todo-list" => Some(Cmd::TodoList),
            "org-tags-view" => Some(Cmd::TagsView),
            "org-search-view" => Some(Cmd::SearchView),
            "org-agenda-list-stuck-projects" => Some(Cmd::StuckProjects),
            "org-id-new" => Some(Cmd::OrgIdNew),
            "org-id-get-create" => Some(Cmd::OrgIdGetCreate),
            "org-id-copy" => Some(Cmd::OrgIdCopy),
            "org-id-goto" => Some(Cmd::OrgIdGoto),
            "toggle-sidebar" => Some(Cmd::SidebarToggle),
            "toggle-inspector" => Some(Cmd::InspectorToggle),
            "save-buffer" | "save" => Some(Cmd::Save),
            "write-file" => Some(Cmd::SaveAs),
            "undo" => Some(Cmd::Undo),
            "undo-redo" | "redo" => Some(Cmd::Redo),
            "keyboard-quit" => Some(Cmd::Abort),
            "focus-mode" | "focus" => Some(Cmd::FocusToggle),
            "other-window" => Some(Cmd::OtherWindow),
            "previous-window" => Some(Cmd::PrevWindow),
            "next-buffer" => Some(Cmd::NextBuffer),
            "previous-buffer" => Some(Cmd::PrevBuffer),
            "org-capture" | "capture" => Some(Cmd::Capture),
            "org-archive-subtree" | "archive" => Some(Cmd::Archive),
            "org-refile" | "refile" => Some(Cmd::Refile),
            "mark-whole-buffer" => Some(Cmd::SelectAll),
            "exchange-point-and-mark" => Some(Cmd::ExchangeMark),
            "delete-other-windows" => Some(Cmd::DeleteOtherWindows),
            "delete-window" => Some(Cmd::DeleteWindow),
            "split-window-below" => Some(Cmd::SplitWindowBelow),
            "split-window-right" => Some(Cmd::SplitWindowRight),
            "enlarge-window" => Some(Cmd::EnlargeWindow),
            "shrink-window" => Some(Cmd::ShrinkWindow),
            "enlarge-window-horizontally" => Some(Cmd::EnlargeWindowHorizontally),
            "shrink-window-horizontally" => Some(Cmd::ShrinkWindowHorizontally),
            "balance-windows" => Some(Cmd::BalanceWindows),
            "line-number-mode" => Some(Cmd::LineNumberMode),
            "global-line-number-mode" => Some(Cmd::GlobalLineNumberMode),
            "rename-file" => {
                let ed = self.focused_editor();
                match ed.read(cx).buffer.path.clone() {
                    Some(p) => self.prompt_rename(&p, window, cx),
                    None => self.set_status("Buffer has no file to rename", cx),
                }
                None
            }
            "make-directory" => {
                self.prompt_make_directory(window, cx);
                None
            }
            // Editor/menu commands (org-*): same cores as context menus.
            "org-insert-heading" => {
                self.do_editor_action(EditorMenuAction::InsertHeading, window, cx);
                None
            }
            "org-insert-subheading" => {
                self.do_editor_action(EditorMenuAction::InsertSubheading, window, cx);
                None
            }
            "org-insert-todo-heading" => {
                self.do_editor_action(EditorMenuAction::InsertTodoHeading, window, cx);
                None
            }
            "org-promote-subtree" => {
                self.do_editor_action(EditorMenuAction::PromoteSubtree, window, cx);
                None
            }
            "org-demote-subtree" => {
                self.do_editor_action(EditorMenuAction::DemoteSubtree, window, cx);
                None
            }
            "org-move-subtree-up" => {
                self.do_editor_action(EditorMenuAction::MoveSubtreeUp, window, cx);
                None
            }
            "org-move-subtree-down" => {
                self.do_editor_action(EditorMenuAction::MoveSubtreeDown, window, cx);
                None
            }
            "org-insert-item" => {
                self.do_editor_action(EditorMenuAction::InsertListItem, window, cx);
                None
            }
            "org-insert-link" => {
                self.do_editor_action(EditorMenuAction::InsertLink, window, cx);
                None
            }
            "org-time-stamp" => {
                self.do_editor_action(EditorMenuAction::InsertTimestamp, window, cx);
                None
            }
            "org-time-stamp-inactive" => {
                self.do_editor_action(EditorMenuAction::InsertInactiveTimestamp, window, cx);
                None
            }
            "org-insert-structure-template" => {
                self.pending_structure_template = true;
                self.open_minibuffer(
                    MiniMode::TextPrompt,
                    "Structure template (src/quote/comment): ",
                    Vec::new(),
                    window,
                    cx,
                );
                None
            }
            "org-table-create-or-convert-from-region" => {
                self.do_editor_action(EditorMenuAction::InsertTable, window, cx);
                None
            }
            "org-footnote-new" => {
                self.do_editor_action(EditorMenuAction::InsertFootnote, window, cx);
                None
            }
            "org-insert-drawer" => {
                self.do_editor_action(EditorMenuAction::InsertDrawer, window, cx);
                None
            }
            "org-emphasize" => {
                self.pending_emphasize = true;
                self.open_minibuffer(
                    MiniMode::TextPrompt,
                    "Emphasize with (*, /, _, +, ~): ",
                    Vec::new(),
                    window,
                    cx,
                );
                None
            }
            "org-table-insert-row" => {
                self.do_editor_action(EditorMenuAction::TableInsertRow, window, cx);
                None
            }
            "org-table-kill-row" => {
                self.do_editor_action(EditorMenuAction::TableDeleteRow, window, cx);
                None
            }
            "org-table-insert-column" => {
                self.do_editor_action(EditorMenuAction::TableInsertColumn, window, cx);
                None
            }
            "org-table-delete-column" => {
                self.do_editor_action(EditorMenuAction::TableDeleteColumn, window, cx);
                None
            }
            "org-table-recalculate" => {
                self.do_editor_action(EditorMenuAction::TableRecalcRow, window, cx);
                None
            }
            "org-table-calc-current-TBLFM" => {
                self.do_editor_action(EditorMenuAction::TableRecalcLine, window, cx);
                None
            }
            "org-table-iterate" => {
                self.iterate_table_from_context(10, cx);
                None
            }
            "org-ctrl-c-ctrl-c" => {
                self.org_ctrl_c_ctrl_c(cx);
                None
            }
            "org-ctrl-c-star" => {
                self.org_ctrl_c_star(cx);
                None
            }
            "org-toggle-heading" => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.toggle_heading_at_caret(ecx));
                None
            }
            "org-open-at-point" => {
                self.do_editor_action(EditorMenuAction::OpenLink, window, cx);
                None
            }
            "org-copy-link-address" => {
                self.do_editor_action(EditorMenuAction::CopyLinkAddress, window, cx);
                None
            }
            "org-cycle" => {
                let ed = self.focused_editor();
                let _ = ed.update(cx, |e, ecx| e.org_cycle(ecx));
                None
            }
            // Spellcheck commands: same cores as the modeline
            // spell button (left-click toggle, right-click menu).
            "spell-change-languages" => {
                let ed = self.focused_editor();
                self.open_change_languages(&ed, window, cx);
                None
            }
            // Legacy palette alias of `toggle-spell` (renamed for
            // consistency with toggle-sidebar/toggle-inspector/
            // toggle-agenda).
            "spell-toggle" => {
                self.exec_command(Cmd::SpellToggle, window, cx);
                None
            }
            // Files commands (files-*): context = files_selected or
            // the focused buffer's file (never a random object).
            "files-open" => {
                match self.files_command_target(cx) {
                    Some(p) if p.is_dir() => self.show_dir_in_files(&p, cx),
                    Some(p) if is_org_path(&p) => {
                        self.open_file_replace(&p, None, cx);
                        self.focus_editor_view(window, cx);
                    }
                    Some(p) => {
                        if let Err(e) = self.service.open_external(&p) {
                            self.set_status(e, cx);
                        }
                    }
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-open-externally" => {
                match self.files_command_target(cx) {
                    Some(p) => {
                        if let Err(e) = self.service.open_external(&p) {
                            self.set_status(e, cx);
                        }
                    }
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-open-in-split-below" => {
                match self.files_command_target(cx) {
                    Some(p) => self.open_in_split(&p, false, cx),
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-open-in-split-right" => {
                match self.files_command_target(cx) {
                    Some(p) => self.open_in_split(&p, true, cx),
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-open-in-files" => {
                match self.files_command_target(cx) {
                    Some(p) => {
                        let dir = if p.is_dir() {
                            p.clone()
                        } else {
                            p.parent()
                                .map(|d| d.to_path_buf())
                                .unwrap_or_else(|| p.clone())
                        };
                        self.show_dir_in_files(&dir, cx);
                    }
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-open-in-file-manager" => {
                match self.files_command_target(cx) {
                    Some(p) => {
                        if let Err(e) = self.service.reveal(&p) {
                            self.set_status(e, cx);
                        }
                    }
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-new" => {
                match self.files_command_target(cx) {
                    Some(p) => {
                        let parent = if p.is_dir() {
                            p.clone()
                        } else {
                            p.parent()
                                .map(|d| d.to_path_buf())
                                .unwrap_or_else(|| self.files_root())
                        };
                        self.prompt_create_in(parent, window, cx);
                    }
                    None => {
                        let root = self.files_root();
                        self.prompt_create_in(root, window, cx);
                    }
                }
                None
            }
            "files-cut" => {
                match self.files_command_target(cx) {
                    Some(p) => self.files_cut(&p, cx),
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-copy" => {
                match self.files_command_target(cx) {
                    Some(p) => self.files_copy(&p, cx),
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-paste" => {
                let dest = match self.files_command_target(cx) {
                    Some(p) if p.is_dir() => p.clone(),
                    Some(p) => p
                        .parent()
                        .map(|d| d.to_path_buf())
                        .unwrap_or_else(|| self.files_root()),
                    None => self.files_root(),
                };
                self.file_clipboard_paste(&dest, cx);
                None
            }
            "files-duplicate" => {
                match self.files_command_target(cx) {
                    Some(p) => self.files_duplicate(&p, cx),
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-copy-path" => {
                match self.files_command_target(cx) {
                    Some(p) => {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                            p.display().to_string(),
                        ));
                        self.set_status("Path copied", cx);
                    }
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-move-to-trash" => {
                match self.files_command_target(cx) {
                    Some(p) => self.trash_sidebar_path(&p, window, cx),
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "search-entries" => {
                self.open_search_entries(window, cx);
                None
            }
            _ => None,
        };
    }
}

#[cfg(test)]
mod contextual_completions_tests {
    use super::*;

    pub(crate) fn second_displays(comps: &[(Vec<Chord>, Cmd)]) -> Vec<String> {
        comps
            .iter()
            .map(|(seq, _)| crate::keymap::chord_display(&seq[1]))
            .collect()
    }

    #[test]
    pub(crate) fn contextual_c_c_by_context() {
        // Plain line: only `*`, running org-toggle-heading.
        let plain = contextual_c_c_completions(None);
        assert_eq!(second_displays(&plain), ["*"]);
        assert!(matches!(plain[0].1, Cmd::ToggleHeading));
        assert_eq!(crate::keymap::cmd_info(plain[0].1).0, "org-toggle-heading");
        // Inside a table: `*` runs org-table-recalculate, and
        // `C-c C-c` runs org-ctrl-c-ctrl-c (current row, or the
        // whole table with a prefix argument).
        let cell = contextual_c_c_completions(Some(TableContext::Cell {
            table_start: 0,
            addr_row: 2,
            col: 1,
        }));
        assert_eq!(second_displays(&cell), ["*", "C-c"]);
        assert!(matches!(cell[0].1, Cmd::TableRecalculate));
        assert_eq!(
            crate::keymap::cmd_info(cell[0].1).0,
            "org-table-recalculate"
        );
        assert!(matches!(cell[1].1, Cmd::OrgCtrlCCtrlC));
        assert_eq!(crate::keymap::cmd_info(cell[1].1).0, "org-ctrl-c-ctrl-c");
        // On a formula line: `*` applies the line
        // (org-table-calc-current-TBLFM), `C-c C-c` runs
        // org-ctrl-c-ctrl-c (which applies the line there too).
        let formula = contextual_c_c_completions(Some(TableContext::FormulaLine {
            table_start: 0,
            line_start: 10,
        }));
        assert_eq!(second_displays(&formula), ["*", "C-c"]);
        assert!(matches!(formula[0].1, Cmd::CalcCurrentTblfm));
        assert_eq!(
            crate::keymap::cmd_info(formula[0].1).0,
            "org-table-calc-current-TBLFM"
        );
        assert!(matches!(formula[1].1, Cmd::OrgCtrlCCtrlC));
    }

    #[test]
    pub(crate) fn palette_always_lists_unbound_toggles() {
        // Nothing bound (no [[keybinding]] entries): all panel
        // toggles still listed in the palette, without a
        // keybinding.
        let cmds = palette_always_commands(&[], KeymapProfile::Emacs);
        for cmd in [
            Cmd::AgendaDispatch,
            Cmd::SidebarToggle,
            Cmd::InspectorToggle,
            Cmd::AgendaToggle,
            Cmd::SpellToggle,
        ] {
            assert!(cmds.contains(&cmd), "{cmd:?} missing from palette");
        }
        assert_eq!(crate::keymap::cmd_info(Cmd::SpellToggle).0, "toggle-spell");
        assert_eq!(
            crate::keymap::cmd_info(Cmd::AgendaToggle).0,
            "toggle-agenda"
        );
        // Archive has no chord in either profile: always listed.
        assert!(cmds.contains(&Cmd::Archive), "archive missing from palette");
        assert_eq!(
            crate::keymap::cmd_info(Cmd::Archive).0,
            "org-archive-subtree"
        );
        // One explicitly bound: it is already in the bindings list
        // (seen) and must not be duplicated; the rest remain.
        let cmds = palette_always_commands(&[Cmd::SidebarToggle], KeymapProfile::Emacs);
        assert!(!cmds.contains(&Cmd::SidebarToggle));
        assert!(cmds.contains(&Cmd::AgendaDispatch));
        assert!(cmds.contains(&Cmd::InspectorToggle));
        // All three toggles bound: none duplicated, line-numbers and
        // the always-listed agenda *commands* (M-x parity) remain.
        let cmds = palette_always_commands(
            &[
                Cmd::AgendaDispatch,
                Cmd::SidebarToggle,
                Cmd::InspectorToggle,
            ],
            KeymapProfile::Emacs,
        );
        assert!(!cmds.contains(&Cmd::AgendaDispatch));
        assert!(!cmds.contains(&Cmd::SidebarToggle));
        assert!(!cmds.contains(&Cmd::InspectorToggle));
        assert!(cmds.contains(&Cmd::LineNumberMode));
        assert!(cmds.contains(&Cmd::Archive));
        assert!(cmds.contains(&Cmd::AgendaTodo));
        assert!(cmds.contains(&Cmd::AgendaClockIn));
        assert!(cmds.contains(&Cmd::TagsView));
        assert!(cmds.contains(&Cmd::OrgIdNew));
        // System profile: the Emacs-only chords are unbound, so
        // their commands must still be listed; bound ones drop out.
        let cmds = palette_always_commands(&[], KeymapProfile::SystemOther);
        for cmd in [
            Cmd::CycleTodo,
            Cmd::InspectorScheduled,
            Cmd::InspectorDeadline,
            Cmd::ClockToggle,
            Cmd::ClockOut,
            Cmd::ClockIn,
            Cmd::ClockInLast,
            Cmd::ClockCancel,
            Cmd::ClockGoto,
            Cmd::Refile,
            Cmd::KillBuffer,
            Cmd::ExchangeMark,
            Cmd::DeleteOtherWindows,
            Cmd::Abort,
            Cmd::FocusToggle,
        ] {
            assert!(cmds.contains(&cmd), "{cmd:?} missing from system palette");
        }
        let cmds = palette_always_commands(&[Cmd::FocusToggle], KeymapProfile::SystemOther);
        assert!(
            !cmds.contains(&Cmd::FocusToggle),
            "F11-bound focus toggle must not be duplicated"
        );
    }
}
