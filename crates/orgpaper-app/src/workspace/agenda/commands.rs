use super::*;

impl WorkspaceView {
    pub(crate) fn exec_agenda_command(
        &mut self,
        cmd: AgendaCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Any command other than a timestamp shift ends the
        // Shift+arrow session (its base date is forgotten).
        if !matches!(cmd, AgendaCommand::DateShift(_)) {
            self.agenda.shift_base = None;
        }
        // Digit argument and C-u are consumed here for repeated
        // commands; plain commands reset them.
        match &cmd {
            AgendaCommand::Motion(d) => {
                let rep = self.agenda_repeat();
                let n = self.agenda.selectable_count();
                if n > 0 {
                    let cur = self.agenda.selected as i64;
                    let next = cur
                        .saturating_add((*d as i64).saturating_mul(rep))
                        .clamp(0, n as i64 - 1) as usize;
                    if next != self.agenda.selected {
                        self.agenda.selected = next;
                        self.agenda.ensure_frames = 2;
                        self.agenda.ensure_up_anchor = *d < 0;
                        if self.agenda.follow {
                            if let Some(hit) = self.agenda_selected_hit() {
                                self.agenda_open_hit(&hit, AgendaOpenMode::Show, window, cx);
                                self.agenda.focused = true;
                            }
                        }
                    }
                }
                self.agenda.digit_arg = None;
                cx.notify();
                return;
            }
            AgendaCommand::Digit(d) => {
                let cur = self.agenda.digit_arg.unwrap_or(0);
                self.agenda.digit_arg = Some(cur.saturating_mul(10).saturating_add(*d));
                self.prefix_arg = Some(PrefixArg::Numeric(self.agenda.digit_arg.unwrap()));
                self.arm_prefix_which_delay(cx);
                return;
            }
            AgendaCommand::UniversalArg => {
                let next = match self.prefix_arg {
                    Some(p) => p.times_four(),
                    None => PrefixArg::Universal(4),
                };
                self.prefix_arg = Some(next);
                self.arm_prefix_which_delay(cx);
                return;
            }
            AgendaCommand::SearchForward => {
                self.start_agenda_search(false, window, cx);
                return;
            }
            AgendaCommand::SearchBackward => {
                self.start_agenda_search(true, window, cx);
                return;
            }
            _ => {}
        }
        let hit = self.agenda_selected_hit();
        match cmd {
            AgendaCommand::SwitchTo => {
                if let Some(h) = hit {
                    self.agenda_open_hit(&h, AgendaOpenMode::SwitchTo, window, cx);
                }
            }
            AgendaCommand::Goto => {
                if let Some(h) = hit {
                    self.agenda_open_hit(&h, AgendaOpenMode::Goto, window, cx);
                }
            }
            AgendaCommand::ShowEntry => {
                if let Some(h) = hit {
                    self.agenda_open_hit(&h, AgendaOpenMode::Show, window, cx);
                }
            }
            AgendaCommand::Recenter => {
                if let Some(h) = hit {
                    self.agenda_open_hit(&h, AgendaOpenMode::ShowRecenter, window, cx);
                }
            }
            AgendaCommand::Later => self.agenda_shift_span(1, cx),
            AgendaCommand::Earlier => self.agenda_shift_span(-1, cx),
            AgendaCommand::GotoToday => {
                let today = self.service.today();
                self.agenda.origin = today;
                self.agenda.date = today;
                self.agenda.shifted = false;
                self.agenda.ensure_frames = 2;
                self.refresh_agenda_hits();
                cx.notify();
            }
            AgendaCommand::GotoDate => {
                self.agenda_date_prompt_text("Date: ", PendingAgendaPrompt::GotoDate, window, cx);
            }
            AgendaCommand::DayView => self.agenda_set_span(AgendaSpan::Day, cx),
            AgendaCommand::WeekView => self.agenda_set_span(AgendaSpan::Week, cx),
            AgendaCommand::FortnightView => self.agenda_set_span(AgendaSpan::Fortnight, cx),
            AgendaCommand::MonthView => self.agenda_set_span(AgendaSpan::Month, cx),
            AgendaCommand::YearView => self.agenda_set_span(AgendaSpan::Year, cx),
            AgendaCommand::ResetView => {
                // Back to the configured span anchored at the
                // origin (today), undoing any `f`/`b` shift.
                let span = self.service.core_config().agenda_span;
                self.agenda.date = self.agenda.origin;
                self.agenda.shifted = false;
                self.agenda_set_span(span, cx);
            }
            AgendaCommand::ViewDispatch => self.agenda_pending_view(cx),
            AgendaCommand::CancelPending => {
                self.agenda.pending = None;
                self.agenda.digit_arg = None;
                self.prefix_arg = None;
                self.clear_which_state();
                cx.notify();
            }
            AgendaCommand::Redo => {
                self.mark_stats_dirty(cx);
                cx.notify();
            }
            AgendaCommand::Todo => {
                if let Some(h) = hit {
                    self.agenda_hit_todo_prompt(&h, window, cx);
                }
            }
            AgendaCommand::ClockIn => {
                if let Some(h) = hit {
                    let entry_ref = h.entry_ref.clone();
                    let now = self.service.now();
                    let ok = self.agenda_apply_op(
                        &h,
                        window,
                        cx,
                        "clock change",
                        move |svc, path, s| svc.op_clock_in(path, s, now),
                    );
                    if ok {
                        self.last_clocked = Some(entry_ref);
                    }
                }
            }
            AgendaCommand::ClockOut => {
                if let Some(h) = hit {
                    let now = self.service.now();
                    self.agenda_apply_op(&h, window, cx, "clock change", move |svc, path, s| {
                        svc.op_clock_out(path, s, now)
                    });
                }
            }
            AgendaCommand::ClockCancel => {
                if let Some(h) = hit {
                    self.agenda_apply_op(&h, window, cx, "clock change", move |svc, path, s| {
                        svc.op_clock_cancel(path, s)
                    });
                }
            }
            AgendaCommand::Refile => {
                if let Some(h) = hit {
                    let file = h.entry_ref.file.clone();
                    // Save-first so the refile sees the buffer text.
                    for ed in self.editors.clone() {
                        if ed.read(cx).buffer.path.as_deref() == Some(file.as_path())
                            && ed.read(cx).buffer.is_dirty()
                        {
                            let _ = ed.update(cx, |e, _| e.save());
                        }
                    }
                    self.pending_refile = Some((file, h.entry_ref.start, PathBuf::new()));
                    self.pending_inspector = None;
                    self.open_find_file(MiniMode::FindFile, "Refile to file: ", window, cx);
                }
            }
            AgendaCommand::Kill => {
                if let Some(h) = hit {
                    self.pending_confirm = Some(ConfirmKind::AgendaKill { hit: h.clone() });
                    self.open_confirm_yn(&format!("Kill \"{}\"? (y)es (n)o", h.title), window, cx);
                }
            }
            AgendaCommand::ArchiveCmd => {
                if let Some(h) = hit {
                    self.pending_confirm = Some(ConfirmKind::AgendaArchive { hit: h.clone() });
                    self.open_confirm_yn(
                        &format!("Archive \"{}\"? (y)es (n)o", h.title),
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::Schedule => {
                if let Some(h) = hit {
                    self.agenda_planning_prompt(
                        &h,
                        orgpaper_service::PlanningSlot::Scheduled,
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::DeadlineCmd => {
                if let Some(h) = hit {
                    self.agenda_planning_prompt(
                        &h,
                        orgpaper_service::PlanningSlot::Deadline,
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::DatePrompt => {
                if let Some(h) = hit {
                    let slot = match h.kind {
                        AgendaKind::Deadline => orgpaper_service::PlanningSlot::Deadline,
                        _ => orgpaper_service::PlanningSlot::Scheduled,
                    };
                    let label = match slot {
                        orgpaper_service::PlanningSlot::Scheduled => "SCHEDULED",
                        orgpaper_service::PlanningSlot::Deadline => "DEADLINE",
                    };
                    let current = self.hit_planning_date(&h, slot);
                    let prompt = Self::planning_prompt_label(label, current.as_deref());
                    self.agenda_date_prompt_text(
                        &prompt,
                        PendingAgendaPrompt::DatePrompt { hit: h.clone() },
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::DateShift(delta) => {
                if let Some(h) = hit {
                    let rep = self.agenda_repeat();
                    let slot = match h.kind {
                        AgendaKind::Deadline => orgpaper_service::PlanningSlot::Deadline,
                        _ => orgpaper_service::PlanningSlot::Scheduled,
                    };
                    let d = delta * rep;
                    let base = self
                        .hit_planning_date(&h, slot)
                        .and_then(|s| Date::parse(&s))
                        .unwrap_or(h.date);
                    // Cumulative shift from the date this entry's
                    // Shift+arrow session started at; back at that
                    // date the chip carries no delta suffix.
                    let origin = match &self.agenda.shift_base {
                        Some((f, s, b)) if *f == h.entry_ref.file && *s == h.entry_ref.start => *b,
                        _ => base,
                    };
                    let shifted = base.add_days(d);
                    let ok = self.agenda_apply_op(
                        &h,
                        window,
                        cx,
                        "schedule change",
                        move |svc, path, s| svc.op_shift_planning(path, s, slot, d),
                    );
                    if ok {
                        self.agenda.shift_base =
                            Some((h.entry_ref.file.clone(), h.entry_ref.start, origin));
                        let cumulative = shifted.to_days() - origin.to_days();
                        let chip = if cumulative != 0 {
                            format!("=> {} {cumulative:+}d", timestamp_chip(shifted))
                        } else {
                            format!("=> {}", timestamp_chip(shifted))
                        };
                        self.set_status_with_chip("Timestamp changed", chip, cx);
                    }
                }
            }
            AgendaCommand::PriorityUp => {
                if let Some(h) = hit {
                    self.agenda_apply_op(&h, window, cx, "priority change", move |svc, path, s| {
                        svc.op_cycle_priority(path, s, false)
                    });
                }
            }
            AgendaCommand::PriorityDown => {
                if let Some(h) = hit {
                    self.agenda_apply_op(&h, window, cx, "priority change", move |svc, path, s| {
                        svc.op_cycle_priority(path, s, true)
                    });
                }
            }
            AgendaCommand::SetPriority => {
                if let Some(h) = hit {
                    self.agenda_prompt_text(
                        "Priority (A-C, 0-9, or empty clears): ",
                        PendingAgendaPrompt::Priority { hit: h.clone() },
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::SetTags => {
                if let Some(h) = hit {
                    self.agenda_prompt_text(
                        "Tags (space-separated): ",
                        PendingAgendaPrompt::Tags { hit: h.clone() },
                        window,
                        cx,
                    );
                    let init = h.tags.join(" ");
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.prefill(init);
                        mcx.notify();
                    });
                }
            }
            AgendaCommand::SetEffort => {
                if let Some(h) = hit {
                    let candidates: Vec<Candidate> = self
                        .service
                        .property_all_values(&h.entry_ref.file, "Effort")
                        .into_iter()
                        .map(|v| Candidate::new(v, "", Payload::TextInput))
                        .collect();
                    self.agenda_prompt_text_with_candidates(
                        "Effort (e.g. 1:30, empty clears): ",
                        PendingAgendaPrompt::Effort { hit: h.clone() },
                        candidates,
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::AddNote => {
                if let Some(h) = hit {
                    self.agenda_prompt_text(
                        "Note: ",
                        PendingAgendaPrompt::AddNote { hit: h.clone() },
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::BulkMark => {
                if let Some(h) = hit {
                    for _ in 0..self.agenda_repeat() {
                        self.agenda.marks.insert(AgendaMark::from(&h));
                        let n = self.agenda.selectable_count();
                        if self.agenda.selected + 1 < n {
                            self.agenda.selected += 1;
                        }
                    }
                    cx.notify();
                }
            }
            AgendaCommand::BulkMarkAll => {
                self.agenda.marks = self
                    .agenda
                    .flat_hits()
                    .iter()
                    .map(AgendaMark::from)
                    .collect();
                cx.notify();
            }
            AgendaCommand::BulkUnmark => {
                if let Some(h) = hit {
                    self.agenda.marks.remove(&AgendaMark::from(&h));
                    cx.notify();
                }
            }
            AgendaCommand::BulkUnmarkAll => {
                self.agenda.marks.clear();
                cx.notify();
            }
            AgendaCommand::BulkMarkRegexp => {
                self.agenda_prompt_text(
                    "Mark lines matching regexp: ",
                    PendingAgendaPrompt::BulkRegexpMark,
                    window,
                    cx,
                );
            }
            AgendaCommand::BulkActionPending => self.agenda_pending_bulk(cx),
            AgendaCommand::BulkDo(kind) => self.agenda_bulk_do(kind, window, cx),
            AgendaCommand::Filter => {
                self.agenda_prompt_text(
                    "Filter (+tag -tag KEY=val /regexp/): ",
                    PendingAgendaPrompt::FilterText,
                    window,
                    cx,
                );
                if let Some(raw) = &self.agenda.filter_raw {
                    let raw = raw.clone();
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.prefill(raw);
                        mcx.notify();
                    });
                }
            }
            AgendaCommand::FilterByTag => {
                let mut seen: Vec<String> = Vec::new();
                for h in self.agenda.flat_hits() {
                    for t in h.tags {
                        let t = t.trim_start_matches('@').to_string();
                        if !seen.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
                            seen.push(t);
                        }
                    }
                }
                seen.sort();
                let cands: Vec<Candidate> = seen
                    .into_iter()
                    .map(|t| Candidate::new(format!(":{t}:"), "tag", Payload::AgendaFilterTag(t)))
                    .collect();
                self.agenda_prompt_list(
                    "Filter by tag: ",
                    PendingAgendaPrompt::FilterText,
                    cands,
                    window,
                    cx,
                );
            }
            AgendaCommand::FilterByRegexp => {
                self.agenda_prompt_text(
                    "Filter by headline regexp: ",
                    PendingAgendaPrompt::FilterRegexp,
                    window,
                    cx,
                );
            }
            AgendaCommand::FilterByEffort => {
                self.agenda_prompt_text(
                    "Filter by effort (<0:10, >1:00, =1:00): ",
                    PendingAgendaPrompt::FilterEffort,
                    window,
                    cx,
                );
            }
            AgendaCommand::FilterByCategory => {
                if let Some(h) = hit {
                    self.agenda.category_filter = Some(h.category.clone());
                    self.agenda.selected = 0;
                    self.agenda.ensure_frames = 2;
                    self.refresh_agenda_hits();
                }
                cx.notify();
            }
            AgendaCommand::FilterByTopHeadline => {
                if let Some(h) = hit {
                    let title = h.top_headline.clone();
                    let m = orgpaper_core::matcher::top_headline_matcher(&title);
                    self.agenda.filter_raw = Some(format!("^{title}"));
                    self.agenda.matcher = Some(m);
                    self.agenda.selected = 0;
                    self.agenda.ensure_frames = 2;
                    self.refresh_agenda_hits();
                }
                cx.notify();
            }
            AgendaCommand::FilterRemoveAll => {
                self.agenda.matcher = None;
                self.agenda.filter_raw = None;
                self.agenda.category_filter = None;
                self.agenda.selected = 0;
                self.agenda.ensure_frames = 2;
                self.refresh_agenda_hits();
                cx.notify();
            }
            AgendaCommand::SaveAll => {
                for ed in self.editors.clone() {
                    if ed.read(cx).buffer.is_dirty() {
                        if let Err(e) = ed.update(cx, |e, _| e.save()) {
                            self.set_status(e, cx);
                        }
                    }
                }
                self.mark_stats_dirty(cx);
                cx.notify();
            }
            AgendaCommand::Quit => {
                self.agenda.open = false;
                self.agenda.focused = false;
                self.agenda.pending = None;
                self.prefix_arg = None;
                self.close_agenda_menu();
                self.focus_editor_view(window, cx);
                cx.notify();
            }
            AgendaCommand::FollowToggle => {
                self.agenda.follow = !self.agenda.follow;
                self.set_status(
                    if self.agenda.follow {
                        "Follow mode on"
                    } else {
                        "Follow mode off"
                    },
                    cx,
                );
                if self.agenda.follow {
                    if let Some(h) = hit {
                        self.agenda_open_hit(&h, AgendaOpenMode::Show, window, cx);
                        self.agenda.focused = true;
                        cx.notify();
                    }
                }
            }
            AgendaCommand::ToggleLog => {
                self.agenda.show_log = if self.agenda.show_log == Some(LogScope::ClosedClock) {
                    None
                } else {
                    Some(LogScope::ClosedClock)
                };
                self.set_status(
                    if self.agenda.show_log.is_some() {
                        "Log mode is on"
                    } else {
                        "Log mode is off"
                    },
                    cx,
                );
                self.refresh_agenda_hits();
                self.agenda.ensure_frames = 2;
                cx.notify();
            }
            AgendaCommand::ToggleLogAll => {
                self.agenda.show_log = if self.agenda.show_log == Some(LogScope::All) {
                    None
                } else {
                    Some(LogScope::All)
                };
                self.set_status(
                    if self.agenda.show_log == Some(LogScope::All) {
                        "Log mode is on (all items)"
                    } else {
                        "Log mode is off"
                    },
                    cx,
                );
                self.refresh_agenda_hits();
                self.agenda.ensure_frames = 2;
                cx.notify();
            }
            AgendaCommand::ToggleClockReport => {
                self.agenda.clock_report_on = !self.agenda.clock_report_on;
                self.set_status(
                    if self.agenda.clock_report_on {
                        "Clocktable mode is on"
                    } else {
                        "Clocktable mode is off"
                    },
                    cx,
                );
                self.refresh_agenda_hits();
                cx.notify();
            }
            AgendaCommand::AppendView => {
                self.open_agenda_dispatcher(true, window, cx);
            }
            AgendaCommand::DeleteOtherWindows => {
                if let Some(h) = hit {
                    self.agenda_open_hit(&h, AgendaOpenMode::SwitchTo, window, cx);
                }
            }
            AgendaCommand::Undo => {
                self.agenda_history_undo(cx);
            }
            AgendaCommand::HistoryRedo => {
                self.agenda_history_redo(cx);
            }
            AgendaCommand::Motion(_)
            | AgendaCommand::Digit(_)
            | AgendaCommand::UniversalArg
            | AgendaCommand::SearchForward
            | AgendaCommand::SearchBackward => {
                unreachable!()
            }
        }
        self.prefix_arg = None;
        self.agenda.digit_arg = None;
    }

    pub(crate) fn agenda_pending_view(&mut self, cx: &mut Context<Self>) {
        self.agenda.pending = Some(AgendaPending::ViewDispatch);
        self.which_prefix = vec![];
        self.which_since = Some(Instant::now());
        self.which_gen += 1;
        self.which_page = 0;
        self.which_wait = false;
        self.spawn_agenda_which_wakeup(cx);
        cx.notify();
    }

    pub(crate) fn agenda_pending_bulk(&mut self, cx: &mut Context<Self>) {
        self.agenda.pending = Some(AgendaPending::BulkAction);
        self.which_prefix = vec![];
        self.which_since = Some(Instant::now());
        self.which_gen += 1;
        self.which_page = 0;
        self.which_wait = false;
        self.spawn_agenda_which_wakeup(cx);
        cx.notify();
    }

    pub(crate) fn agenda_bulk_do(
        &mut self,
        kind: BulkKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.agenda.pending = None;
        let hits = self.agenda_bulk_hits();
        if hits.is_empty() {
            self.set_status(
                if self.agenda.marks.is_empty() {
                    "No entry marked"
                } else {
                    "Marked entries not visible"
                },
                cx,
            );
            return;
        }
        match kind {
            BulkKind::Todo => {
                let file = hits[0].entry_ref.file.clone();
                let seqs = self.service.file_todo_sequences(&file).unwrap_or_default();
                let mut cands = vec![Candidate::new(
                    "(none)",
                    "no keyword",
                    Payload::AgendaTodo(None),
                )];
                for seq in &seqs {
                    for kw in seq.all_keywords() {
                        cands.push(Candidate::new(
                            kw.clone(),
                            "bulk TODO",
                            Payload::AgendaTodo(Some(kw)),
                        ));
                    }
                }
                self.agenda_prompt_list(
                    "Bulk TODO state: ",
                    PendingAgendaPrompt::BulkTodo,
                    cands,
                    window,
                    cx,
                );
            }
            BulkKind::Archive => {
                self.agenda_bulk_archive(&hits, cx);
                self.agenda.marks.clear();
            }
            BulkKind::Refile => {
                self.agenda_prompt_text(
                    "Refile to file: ",
                    PendingAgendaPrompt::BulkRefile { hits },
                    window,
                    cx,
                );
            }
            BulkKind::Schedule => {
                self.agenda_date_prompt_text(
                    "Schedule all on: ",
                    PendingAgendaPrompt::BulkSchedule { deadline: false },
                    window,
                    cx,
                );
            }
            BulkKind::Deadline => {
                self.agenda_date_prompt_text(
                    "Deadline all on: ",
                    PendingAgendaPrompt::BulkSchedule { deadline: true },
                    window,
                    cx,
                );
            }
        }
    }

    pub(crate) fn exec_org_id_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.exec_org_id(OrgIdMode::New, window, cx);
    }

    /// Emacs `org-id-get-create` / `org-id-copy` core: return the
    /// entry's `:ID:`, creating and stamping one first when it has
    /// none. `New` is the legacy `org-id-new` palette name, kept
    /// as an alias (in Emacs `org-id-new` is the non-interactive
    /// generator; the interactive command is `org-id-get-create`).
    pub(crate) fn exec_org_id(
        &mut self,
        mode: OrgIdMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Echo / copy the outcome for an id that already exists.
        let existing = |ws: &mut Self, id: &str, cx: &mut Context<Self>| match mode {
            OrgIdMode::New => ws.set_status("Entry already has an ID", cx),
            OrgIdMode::GetCreate => ws.set_status(format!("ID: {id}"), cx),
            OrgIdMode::Copy => {
                crate::editor::copy_to_kill_ring(cx, id);
                ws.set_status(format!("Copied ID {id}"), cx);
            }
        };
        let created = |ws: &mut Self, id: &str, cx: &mut Context<Self>| match mode {
            OrgIdMode::Copy => {
                crate::editor::copy_to_kill_ring(cx, id);
                ws.set_status(format!("Copied ID {id}"), cx);
            }
            _ => ws.set_status(format!("Created ID {id}"), cx),
        };
        if self.agenda.focused && self.agenda.open {
            if let Some(h) = self.agenda_selected_hit() {
                if let Some(id) = &h.entry_ref.id {
                    let id = id.clone();
                    existing(self, &id, cx);
                    return;
                }
                let id = OrgService::new_uuid();
                let id_for_op = id.clone();
                if self.agenda_apply_op(&h, window, cx, "property change", move |svc, path, s| {
                    svc.op_set_property(path, s, "ID", Some(&id_for_op))
                }) {
                    created(self, &id, cx);
                }
                return;
            }
        }
        let ed = self.focused_editor();
        let path = match ed.read(cx).buffer.path.clone() {
            Some(p) => p,
            None => {
                self.set_status("No file for this buffer", cx);
                return;
            }
        };
        let text = ed.read(cx).buffer.snapshot();
        let caret = ed.read(cx).buffer.cursor();
        let entries =
            orgpaper_core::model::parse_entries(&text, &path, &self.service.core_config());
        let Some(entry) = entries.iter().rfind(|e| e.start <= caret) else {
            self.set_status("No entry at point", cx);
            return;
        };
        if let Some(id) = &entry.id {
            let id = id.clone();
            existing(self, &id, cx);
            return;
        }
        let start = entry.start;
        let id = OrgService::new_uuid();
        match orgpaper_core::ops::set_property(
            &text,
            &self.service.core_config(),
            start,
            "ID",
            Some(&id),
        ) {
            Ok(edited) => {
                ed.update(cx, |e, ecx| {
                    e.apply_core_edited(edited, ecx);
                });
                created(self, &id, cx);
            }
            Err(e) => self.set_status(e.to_string(), cx),
        }
    }

    /// `M-x org-id-goto`: ask for an ID and jump to its entry in
    /// the index (no id-location file to maintain here).
    pub(crate) fn exec_org_id_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_agenda_prompt = Some(PendingAgendaPrompt::IdGoto);
        self.open_minibuffer(MiniMode::TextPrompt, "ID: ", Vec::new(), window, cx);
    }

    /// Map a keystroke in the focused panel to an agenda command.
    /// Pure with respect to `ks` + `self.agenda.pending` (the unit
    /// test covers the table); both profiles use the same map.
    pub(crate) fn agenda_key_command(&self, ks: &gpui::Keystroke) -> Option<AgendaCommand> {
        Self::agenda_key_command_for(
            self.agenda.pending,
            self.agenda.digit_arg,
            self.prefix_arg.is_some(),
            ks,
        )
    }

    /// Pure panel key table (see `WorkspaceView::agenda_key_command`);
    /// factored out so the mapping is unit-testable without a view
    /// instance (called as `WorkspaceView::agenda_key_command_for`).
    pub(crate) fn agenda_key_command_for(
        pending: Option<AgendaPending>,
        digit_arg: Option<i64>,
        prefix_active: bool,
        ks: &gpui::Keystroke,
    ) -> Option<AgendaCommand> {
        let m = &ks.modifiers;
        // GPUI delivers the spacebar as "space" and shifted letters
        // as the lowercase key with shift held and the uppercase
        // character in `key_char` — normalize both to the character
        // the tables below match on.
        let key_owned: String = if ks.key == "space" {
            " ".to_string()
        } else if m.shift {
            match ks.key_char.as_deref() {
                Some(c) if c.chars().count() == 1 => c.to_string(),
                _ => ks.key.clone(),
            }
        } else {
            ks.key.clone()
        };
        let key = key_owned.as_str();
        // C-u universal argument; digits accumulate after it (and
        // after a previous digit). Plain digits start an argument
        // only in the panel (Emacs digit-argument).
        if m.control && !m.alt && !m.platform && key == "u" {
            return Some(AgendaCommand::UniversalArg);
        }
        if prefix_active && !m.control && !m.alt && !m.platform {
            if key.len() == 1 && key.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(d) = key.parse::<i64>() {
                    return Some(AgendaCommand::Digit(d));
                }
            }
        }
        if !m.control
            && !m.alt
            && !m.platform
            && !m.shift
            && key.len() == 1
            && key.chars().all(|c| c.is_ascii_digit())
            && digit_arg.is_some()
        {
            if let Ok(d) = key.parse::<i64>() {
                return Some(AgendaCommand::Digit(d));
            }
        }
        // C-? history redo (Ctrl+Shift+/ arrives as "?" or as
        // shifted "/"); must win over the C-_ arm below.
        if m.control && !m.alt && !m.platform && (key == "?" || (key == "/" && m.shift)) {
            return Some(AgendaCommand::HistoryRedo);
        }
        // C-_ undo (in the panel; falls through otherwise so the
        // editor's own undo keeps working outside).
        if m.control && !m.alt && !m.platform && key == "_" {
            return Some(AgendaCommand::Undo);
        }
        // Pending prefixes first.
        match pending {
            Some(AgendaPending::ViewDispatch) => {
                if m.control || m.alt || m.platform {
                    return None;
                }
                return match key {
                    "d" => Some(AgendaCommand::DayView),
                    "w" => Some(AgendaCommand::WeekView),
                    "t" => Some(AgendaCommand::FortnightView),
                    "m" => Some(AgendaCommand::MonthView),
                    "y" => Some(AgendaCommand::YearView),
                    "l" => Some(AgendaCommand::ToggleLog),
                    "L" => Some(AgendaCommand::ToggleLogAll),
                    "R" | "r" => Some(AgendaCommand::ToggleClockReport),
                    " " => Some(AgendaCommand::ResetView),
                    "q" | "escape" => Some(AgendaCommand::CancelPending),
                    _ => Some(AgendaCommand::CancelPending),
                };
            }
            Some(AgendaPending::BulkAction) => {
                if m.control || m.alt || m.platform {
                    return None;
                }
                return match key {
                    "t" => Some(AgendaCommand::BulkDo(BulkKind::Todo)),
                    "$" => Some(AgendaCommand::BulkDo(BulkKind::Archive)),
                    "r" => Some(AgendaCommand::BulkDo(BulkKind::Refile)),
                    "s" => Some(AgendaCommand::BulkDo(BulkKind::Schedule)),
                    "d" => Some(AgendaCommand::BulkDo(BulkKind::Deadline)),
                    "q" | "escape" => Some(AgendaCommand::CancelPending),
                    _ => Some(AgendaCommand::CancelPending),
                };
            }
            None => {}
        }

        // Shift+arrows move the entry's timestamp / priority, not
        // the selection (they must win over the plain arrow arms
        // below and over the control block).
        if m.shift && !m.alt && !m.platform {
            match key {
                "left" => return Some(AgendaCommand::DateShift(-1)),
                "right" => return Some(AgendaCommand::DateShift(1)),
                "up" => return Some(AgendaCommand::PriorityUp),
                "down" => return Some(AgendaCommand::PriorityDown),
                _ => {}
            }
        }
        let plain = !m.control && !m.alt && !m.platform;
        // C-c sequences belong to the global keymap / contextual
        // handling below; C-w is agenda refile when focused.
        if m.control && !m.alt && !m.platform {
            return match key {
                "n" => Some(AgendaCommand::Motion(1)),
                "p" => Some(AgendaCommand::Motion(-1)),
                "w" => Some(AgendaCommand::Refile),
                "k" => Some(AgendaCommand::Kill),
                // C-s / C-r: incremental search over the panel
                // rows (Emacs isearch in the agenda buffer).
                // Scheduling stays C-c C-s via the global trie.
                "s" => Some(AgendaCommand::SearchForward),
                "r" => Some(AgendaCommand::SearchBackward),
                "d" => Some(AgendaCommand::DeadlineCmd),
                // No C-x arm: C-x starts a global prefix sequence
                // (C-x C-s save, …) even in the focused panel.
                "h" | "e" => None,
                _ => None,
            };
        }
        if !plain {
            return match (key, m.shift) {
                ("left", true) => Some(AgendaCommand::DateShift(-1)),
                ("right", true) => Some(AgendaCommand::DateShift(1)),
                ("up", true) => Some(AgendaCommand::PriorityUp),
                ("down", true) => Some(AgendaCommand::PriorityDown),
                _ => None,
            };
        }
        if m.shift && key.len() == 1 {
            // Shifted letters/symbols are commands too (I/O, SPC…).
            return Some(match key {
                "I" => AgendaCommand::ClockIn,
                "O" => AgendaCommand::ClockOut,
                "X" => AgendaCommand::ClockCancel,
                "R" => AgendaCommand::ToggleClockReport,
                "L" => AgendaCommand::Recenter,
                "F" => AgendaCommand::FollowToggle,
                "A" => AgendaCommand::AppendView,
                "B" => AgendaCommand::BulkActionPending,
                "U" => AgendaCommand::BulkUnmarkAll,
                "T" => AgendaCommand::SetTags,
                "+" => AgendaCommand::PriorityUp,
                "-" => AgendaCommand::PriorityDown,
                "*" => AgendaCommand::BulkMarkAll,
                "%" => AgendaCommand::BulkMarkRegexp,
                "$" => AgendaCommand::BulkDo(BulkKind::Archive),
                "|" => AgendaCommand::FilterRemoveAll,
                " " => AgendaCommand::ShowEntry,
                // Shifted symbols reach here with shift held on
                // some platforms (e.g. macOS Shift+- is `-`+`_`).
                "_" => AgendaCommand::FilterByEffort,
                ">" => AgendaCommand::DatePrompt,
                "<" => AgendaCommand::FilterByCategory,
                "^" => AgendaCommand::FilterByTopHeadline,
                "," => AgendaCommand::SetPriority,
                ":" => AgendaCommand::SetTags,
                "/" => AgendaCommand::Filter,
                "\\" => AgendaCommand::FilterByTag,
                "=" => AgendaCommand::FilterByRegexp,
                _ => AgendaCommand::CancelPending,
            });
        }
        match key {
            "enter" => Some(AgendaCommand::SwitchTo),
            "tab" => Some(AgendaCommand::Goto),
            "escape" => Some(AgendaCommand::CancelPending),
            "down" | "right" => Some(AgendaCommand::Motion(1)),
            "up" | "left" => Some(AgendaCommand::Motion(-1)),
            "n" => Some(AgendaCommand::Motion(1)),
            "p" => Some(AgendaCommand::Motion(-1)),
            "q" | "x" => Some(AgendaCommand::Quit),
            " " => Some(AgendaCommand::ShowEntry),
            "r" | "g" => Some(AgendaCommand::Redo),
            "t" => Some(AgendaCommand::Todo),
            "o" => Some(AgendaCommand::DeleteOtherWindows),
            "a" => Some(AgendaCommand::ArchiveCmd),
            "e" => Some(AgendaCommand::SetEffort),
            "z" => Some(AgendaCommand::AddNote),
            "s" => Some(AgendaCommand::SaveAll),
            "j" => Some(AgendaCommand::GotoDate),
            "." => Some(AgendaCommand::GotoToday),
            "f" => Some(AgendaCommand::Later),
            "b" => Some(AgendaCommand::Earlier),
            "v" => Some(AgendaCommand::ViewDispatch),
            "l" => Some(AgendaCommand::ToggleLog),
            "d" => Some(AgendaCommand::DayView),
            "w" => Some(AgendaCommand::WeekView),
            "y" => Some(AgendaCommand::YearView),
            "m" => Some(AgendaCommand::BulkMark),
            "u" => Some(AgendaCommand::BulkUnmark),
            "B" => Some(AgendaCommand::BulkActionPending),
            ">" => Some(AgendaCommand::DatePrompt),
            "," => Some(AgendaCommand::SetPriority),
            ":" => Some(AgendaCommand::SetTags),
            "/" => Some(AgendaCommand::Filter),
            "\\" => Some(AgendaCommand::FilterByTag),
            "=" => Some(AgendaCommand::FilterByRegexp),
            "_" => Some(AgendaCommand::FilterByEffort),
            "<" => Some(AgendaCommand::FilterByCategory),
            "^" => Some(AgendaCommand::FilterByTopHeadline),
            "|" => Some(AgendaCommand::FilterRemoveAll),
            "+" => Some(AgendaCommand::PriorityUp),
            "-" => Some(AgendaCommand::PriorityDown),
            "*" => Some(AgendaCommand::BulkMarkAll),
            "%" => Some(AgendaCommand::BulkMarkRegexp),
            "$" => Some(AgendaCommand::BulkDo(BulkKind::Archive)),
            _ => {
                if key.len() == 1 && key.chars().all(|c| c.is_ascii_digit()) {
                    key.parse::<i64>().ok().map(AgendaCommand::Digit)
                } else {
                    None
                }
            }
        }
    }

    pub(crate) fn handle_agenda_prompt_accept(
        &mut self,
        pending: PendingAgendaPrompt,
        input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.trim();
        match pending {
            PendingAgendaPrompt::GotoDate => match parse_date_input(text, self.service.today()) {
                DateInput::Date(d) => {
                    self.agenda.origin = self.service.today();
                    self.agenda.date = d;
                    self.agenda.shifted = d != self.agenda.origin;
                    self.agenda.ensure_frames = 2;
                    self.refresh_agenda_hits();
                }
                DateInput::Clear => {}
                DateInput::Invalid => self.set_status(format!("Cannot parse date {text:?}"), cx),
            },
            PendingAgendaPrompt::IdGoto => {
                if text.is_empty() {
                    self.set_status("Empty ID", cx);
                } else {
                    match self.service.entry_by_id(text) {
                        Some(entry) => {
                            self.open_file(&entry.file, None, cx);
                            let start = entry.start;
                            let ed = self.focused_editor();
                            ed.update(cx, |e, ecx| {
                                e.buffer.collapse(start.min(e.buffer.len()));
                                ecx.notify();
                            });
                            self.agenda.focused = false;
                            self.focus_editor_view(window, cx);
                        }
                        None => self.set_status(format!("No entry with ID {text}"), cx),
                    }
                }
            }
            PendingAgendaPrompt::FilterText => {
                let f = if let Some(prev) = &self.agenda.filter_raw {
                    if let Some(rest) = text.strip_prefix('+') {
                        if !rest.starts_with('+') {
                            format!("{prev}{text}")
                        } else {
                            text.to_string()
                        }
                    } else {
                        text.to_string()
                    }
                } else {
                    text.to_string()
                };
                self.agenda_apply_filter(&f, cx);
            }
            PendingAgendaPrompt::FilterRegexp => {
                let expr = format!("/{text}/");
                self.agenda_apply_filter(&expr, cx);
            }
            PendingAgendaPrompt::FilterEffort => {
                let expr = format!("Effort{text}");
                self.agenda_apply_filter(&expr, cx);
            }
            PendingAgendaPrompt::TagsExpr { todo_only } => {
                let append = self.pending_agenda_append;
                self.pending_agenda_append = false;
                if text.is_empty() {
                    self.set_status("Empty match", cx);
                } else {
                    self.agenda_set_spec(
                        AgendaSpecKey::Tags {
                            raw: text.to_string(),
                            todo_only,
                        },
                        append,
                        window,
                        cx,
                    );
                }
            }
            PendingAgendaPrompt::SearchWords { todo_only } => {
                let append = self.pending_agenda_append;
                self.pending_agenda_append = false;
                let (body_only, words) = match text.strip_prefix("b:") {
                    Some(w) => (true, w.trim()),
                    None => (false, text),
                };
                if words.is_empty() {
                    self.set_status("Empty search", cx);
                } else if body_only {
                    let hits = self.service.search_body(words);
                    let today = self.service.today();
                    self.agenda.spec_key = AgendaSpecKey::Search {
                        raw: words.to_string(),
                        todo_only,
                    };
                    let mut section_hits: Vec<AgendaHit> = Vec::new();
                    for h in hits {
                        let e = &h.entry;
                        if todo_only && e.todo.is_none() {
                            continue;
                        }
                        if e.is_done {
                            continue;
                        }
                        section_hits.push(AgendaHit {
                            entry_ref: orgpaper_core::model::EntryRef::from_entry(e),
                            title: e.title.clone(),
                            todo: e.todo.clone(),
                            is_done: e.is_done,
                            priority_cookie: e.priority.map(|p| p.cookie()),
                            kind: AgendaKind::Search,
                            date: today,
                            category: e
                                .file
                                .file_stem()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "General".to_string()),
                            tags: e.tags_all.clone(),
                            time_label: None,
                            label: String::new(),
                            effort: e.effective_effort().map(|s| s.to_string()),
                            top_headline: String::new(),
                            clock_started_minutes: e
                                .running_clock
                                .as_ref()
                                .and_then(|t| t.absolute_minutes()),
                        });
                    }
                    self.agenda.sections = vec![AgendaSection {
                        title: Some(format!("Search: {words}")),
                        hits: section_hits,
                        grouped_by_day: false,
                        span: None,
                    }];
                    self.agenda.selected = 0;
                    self.agenda.ensure_frames = 2;
                    self.agenda.open = true;
                    self.agenda.focused = true;
                } else {
                    self.agenda_set_spec(
                        AgendaSpecKey::Search {
                            raw: words.to_string(),
                            todo_only,
                        },
                        append,
                        window,
                        cx,
                    );
                }
            }
            PendingAgendaPrompt::StuckExpr => {
                let append = self.pending_agenda_append;
                self.pending_agenda_append = false;
                let raw = if text.is_empty() {
                    self.service.core_config().stuck_match.clone()
                } else {
                    text.to_string()
                };
                self.agenda_set_spec(AgendaSpecKey::Stuck { raw }, append, window, cx);
            }
            PendingAgendaPrompt::TodoNote { hit, state } => {
                let note = if text.is_empty() {
                    None
                } else {
                    Some(text.to_string())
                };
                let now = self.service.now();
                let st = state.clone();
                self.agenda_apply_op(&hit, window, cx, "TODO change", move |svc, path, s| {
                    svc.op_set_todo_with_note(path, s, st.as_deref(), note.as_deref(), now)
                });
            }
            PendingAgendaPrompt::Planning { slot, hit } => {
                match parse_date_input(text, self.service.today()) {
                    DateInput::Date(d) => {
                        let _ = d;
                        self.agenda_apply_op(
                            &hit,
                            window,
                            cx,
                            "schedule change",
                            move |svc, path, s| svc.op_set_planning_date(path, s, slot, Some(d)),
                        );
                    }
                    DateInput::Clear => {
                        self.agenda_apply_op(
                            &hit,
                            window,
                            cx,
                            "schedule change",
                            move |svc, path, s| svc.op_set_planning_date(path, s, slot, None),
                        );
                    }
                    DateInput::Invalid => {
                        self.set_status(format!("Cannot parse date {text:?}"), cx)
                    }
                }
            }
            PendingAgendaPrompt::DatePrompt { hit } => {
                let slot = match hit.kind {
                    AgendaKind::Deadline => orgpaper_service::PlanningSlot::Deadline,
                    _ => orgpaper_service::PlanningSlot::Scheduled,
                };
                match parse_date_input(text, self.service.today()) {
                    DateInput::Date(d) => {
                        self.agenda_apply_op(
                            &hit,
                            window,
                            cx,
                            "schedule change",
                            move |svc, path, s| svc.op_set_planning_date(path, s, slot, Some(d)),
                        );
                    }
                    DateInput::Clear => {
                        self.set_status("Timestamp kept (empty answer)", cx);
                    }
                    DateInput::Invalid => {
                        self.set_status(format!("Cannot parse date {text:?}"), cx)
                    }
                }
            }
            PendingAgendaPrompt::Priority { hit } => {
                let value = if text.is_empty() {
                    None
                } else {
                    match Priority::parse(text) {
                        Some(p) => Some(p),
                        None => {
                            self.set_status(format!("Cannot parse priority {text:?}"), cx);
                            return;
                        }
                    }
                };
                self.agenda_apply_op(&hit, window, cx, "priority change", move |svc, path, s| {
                    svc.op_set_priority(path, s, value)
                });
            }
            PendingAgendaPrompt::Tags { hit } => {
                let tags: Vec<String> = text
                    .split_whitespace()
                    .map(|t| t.trim_matches(':').to_string())
                    .filter(|t| !t.is_empty())
                    .collect();
                self.agenda_apply_op(&hit, window, cx, "tags change", move |svc, path, s| {
                    svc.op_set_tags(path, s, &tags)
                });
            }
            PendingAgendaPrompt::Effort { hit } => {
                let value = if text.is_empty() {
                    None
                } else {
                    Some(text.to_string())
                };
                self.agenda_apply_op(&hit, window, cx, "Effort change", move |svc, path, s| {
                    svc.op_set_property(path, s, "Effort", value.as_deref())
                });
            }
            PendingAgendaPrompt::AddNote { hit } => {
                if text.is_empty() {
                    self.set_status("Empty note, nothing written", cx);
                } else {
                    let now = self.service.now();
                    let note = text.to_string();
                    self.agenda_apply_op(&hit, window, cx, "note", move |svc, path, s| {
                        svc.op_add_note(path, s, &note, now)
                    });
                }
            }
            PendingAgendaPrompt::BulkTodo => {
                // The state choice arrived via the payload branch;
                // a bare text answer names the keyword directly.
                let state = if text.is_empty() {
                    None
                } else {
                    Some(text.to_string())
                };
                let hits = self.agenda_bulk_hits();
                self.agenda_bulk_todo(&hits, state, cx);
                self.agenda.marks.clear();
            }
            PendingAgendaPrompt::BulkSchedule { deadline } => {
                let hits = self.agenda_bulk_hits();
                match parse_date_input(text, self.service.today()) {
                    DateInput::Date(d) => {
                        let slot = if deadline {
                            orgpaper_service::PlanningSlot::Deadline
                        } else {
                            orgpaper_service::PlanningSlot::Scheduled
                        };
                        let now = self.service.now();
                        let _ = now;
                        for f in hits
                            .iter()
                            .map(|h| h.entry_ref.file.clone())
                            .collect::<HashSet<_>>()
                        {
                            let _ = self.save_first_buffers_of(&f, cx);
                        }
                        for h in &hits {
                            let before = self
                                .service
                                .read_file(&h.entry_ref.file)
                                .map(|(t, _)| t)
                                .unwrap_or_default();
                            if let Ok(edited) = self.service.op_set_planning_date(
                                &h.entry_ref.file,
                                h.entry_ref.start,
                                slot,
                                Some(d),
                            ) {
                                self.record_and_apply_service_edit(
                                    &h.entry_ref.file,
                                    &before,
                                    &edited,
                                    "schedule change",
                                    cx,
                                );
                            }
                        }
                        self.agenda.marks.clear();
                        self.refresh_agenda_hits();
                    }
                    _ => self.set_status(format!("Cannot parse date {text:?}"), cx),
                }
            }
            PendingAgendaPrompt::BulkRefile { hits } => {
                // Typed paths resolve like elsewhere: `~/` expands,
                // relative paths are under the org directory. A
                // missing destination file is created by refile.
                let raw_dest = PathBuf::from(text);
                let dest = if raw_dest.is_absolute() {
                    raw_dest
                } else if let Some(rest) = text.strip_prefix("~/") {
                    dirs_home().join(rest)
                } else {
                    self.service.config().org_dir.join(raw_dest)
                };
                let now = self.service.now();
                // Descending offsets per file keep the remaining
                // hits' starts valid as entries are removed.
                let mut ordered = hits.clone();
                ordered.sort_by(|a, b| {
                    a.entry_ref
                        .file
                        .cmp(&b.entry_ref.file)
                        .then_with(|| b.entry_ref.start.cmp(&a.entry_ref.start))
                });
                let _ = self.save_first_buffers_of(&dest, cx);
                let mut moved = 0usize;
                for h in &ordered {
                    let _ = self.save_first_buffers_of(&h.entry_ref.file, cx);
                    let src_before = self
                        .service
                        .read_file(&h.entry_ref.file)
                        .map(|(t, _)| t)
                        .unwrap_or_default();
                    let dest_before = self
                        .service
                        .read_file(&dest)
                        .map(|(t, _)| t)
                        .unwrap_or_default();
                    if let Err(e) = self.service.refile_entry(
                        &h.entry_ref.file,
                        h.entry_ref.start,
                        &dest,
                        None,
                        now,
                    ) {
                        self.set_status_error(e, cx);
                        break;
                    }
                    moved += 1;
                    let src_after = self
                        .service
                        .read_file(&h.entry_ref.file)
                        .map(|(t, _)| t)
                        .unwrap_or_default();
                    let dest_after = self
                        .service
                        .read_file(&dest)
                        .map(|(t, _)| t)
                        .unwrap_or_default();
                    self.record_snapshot(
                        vec![
                            (h.entry_ref.file.clone(), src_before, src_after),
                            (dest.clone(), dest_before, dest_after),
                        ],
                        "refile entry",
                        &h.entry_ref.file,
                        cx,
                    );
                }
                if moved == ordered.len() && moved > 0 {
                    self.set_status(format!("Bulk: {moved} entries refiled"), cx);
                }
                // The destination file may have just been created.
                self.refresh_files();
                self.agenda.marks.clear();
                self.refresh_agenda_hits();
                cx.notify();
            }
            PendingAgendaPrompt::BulkRegexpMark => {
                let re = orgpaper_core::regexp::EmacsRegexp::new(text);
                for h in self.agenda.flat_hits() {
                    if re.is_match(&h.title) || h.tags.iter().any(|t| re.is_match(t)) {
                        self.agenda.marks.insert(AgendaMark::from(&h));
                    }
                }
                cx.notify();
            }
        }
    }
}
