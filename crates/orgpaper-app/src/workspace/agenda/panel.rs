use super::*;

impl WorkspaceView {
    /// The section templates for the current command (+ appended
    /// sections), with the live filter layered over core queries.
    pub(crate) fn agenda_specs(&self) -> Vec<QuerySpec> {
        let mut specs = self.agenda_specs_for_key(&self.agenda.spec_key);
        specs.extend(self.agenda.extra_specs.iter().cloned());
        if let Some(f) = &self.agenda.matcher {
            for spec in &mut specs {
                if let AgendaQueryKind::Core(q) = &mut spec.kind {
                    q.matcher = Some(match q.matcher.take() {
                        Some(m) => m.and(f),
                        None => f.clone(),
                    });
                }
            }
        }
        specs
    }

    pub(crate) fn agenda_specs_for_key(&self, key: &AgendaSpecKey) -> Vec<QuerySpec> {
        let date = self.agenda.date;
        let span = self.agenda.span;
        let core = |view: AgendaView,
                    title: Option<String>,
                    grouped: bool,
                    span: Option<(Date, u32)>| QuerySpec {
            kind: AgendaQueryKind::Core(Box::new(AgendaQuery::new(view))),
            title,
            grouped_by_day: grouped,
            span,
        };
        let span_spec = |span: AgendaSpan, title: Option<String>| {
            let (start, days) = span.anchored(date);
            core(
                AgendaView::Span { start, days },
                title,
                true,
                Some((start, days)),
            )
        };
        match key {
            AgendaSpecKey::Builtin(AgendaTab::Agenda) => vec![span_spec(span, None)],
            AgendaSpecKey::Builtin(AgendaTab::Todos) => {
                vec![core(
                    AgendaView::All,
                    Some("Global list of TODO items of type: ALL".to_string()),
                    false,
                    None,
                )]
            }
            AgendaSpecKey::Builtin(AgendaTab::Combined) => vec![
                span_spec(span, None),
                core(
                    AgendaView::All,
                    Some("Global list of TODO items of type: ALL".to_string()),
                    false,
                    None,
                ),
            ],
            AgendaSpecKey::TodoSelect { keyword } => vec![{
                let mut q = AgendaQuery::new(AgendaView::All);
                q.matcher =
                    AgendaMatcher::compile(&format!("TODO=\"{}\"", keyword.replace('"', ""))).ok();
                QuerySpec {
                    kind: AgendaQueryKind::Core(Box::new(q)),
                    title: Some(format!("Global list of TODO items of type: {keyword}")),
                    grouped_by_day: false,
                    span: None,
                }
            }],
            AgendaSpecKey::Tags { raw, todo_only } => vec![{
                let mut q = AgendaQuery::new(AgendaView::Search {
                    todo_only: *todo_only,
                    show_done: false,
                });
                q.matcher = AgendaMatcher::compile(raw).ok();
                QuerySpec {
                    kind: AgendaQueryKind::Core(Box::new(q)),
                    title: Some(format!(
                        "Headlines matching {raw} in {}",
                        tilde_display(&self.service.config().org_dir)
                    )),
                    grouped_by_day: false,
                    span: None,
                }
            }],
            AgendaSpecKey::Search { raw, todo_only } => vec![QuerySpec {
                kind: AgendaQueryKind::SearchText {
                    words: raw.clone(),
                    todo_only: *todo_only,
                },
                title: Some(format!(
                    "Search: {raw} in {}",
                    tilde_display(&self.service.config().org_dir)
                )),
                grouped_by_day: false,
                span: None,
            }],
            AgendaSpecKey::Stuck { raw } => vec![QuerySpec {
                kind: AgendaQueryKind::Stuck {
                    matcher: AgendaMatcher::compile(raw).unwrap_or_else(|_| AgendaMatcher::all()),
                },
                title: Some("Stuck projects".to_string()),
                grouped_by_day: false,
                span: None,
            }],
            AgendaSpecKey::Custom(k) => {
                let found = self
                    .service
                    .config()
                    .agenda_commands
                    .iter()
                    .find(|c| &c.key == k)
                    .cloned();
                match found {
                    Some(cmd) => self.agenda_specs_for_command(&cmd),
                    None => Vec::new(),
                }
            }
        }
    }

    pub(crate) fn agenda_specs_for_command(
        &self,
        cmd: &orgpaper_service::AgendaCommandCfg,
    ) -> Vec<QuerySpec> {
        let date = self.agenda.date;
        let title = Some(cmd.display_name());
        let settings_apply = |q: &mut AgendaQuery, cmd: &orgpaper_service::AgendaCommandCfg| {
            if let Some(s) = &cmd.settings {
                q.warning_days = s.warning_days;
                q.dedup = s.dedup;
                q.future_repeats = s.future_repeats.as_deref().map(|v| match v {
                    "next" => orgpaper_core::config::FutureRepeats::Next,
                    "none" => orgpaper_core::config::FutureRepeats::None,
                    _ => orgpaper_core::config::FutureRepeats::All,
                });
            }
        };
        let show_done = |cmd: &orgpaper_service::AgendaCommandCfg| {
            cmd.settings
                .as_ref()
                .and_then(|s| s.show_done)
                .unwrap_or(false)
        };
        let core_spec = |view: AgendaView,
                         c: &orgpaper_service::AgendaCommandCfg,
                         title: Option<String>,
                         grouped: bool,
                         span: Option<(Date, u32)>| {
            let mut q = AgendaQuery::new(view);
            settings_apply(&mut q, c);
            QuerySpec {
                kind: AgendaQueryKind::Core(Box::new(q)),
                title,
                grouped_by_day: grouped,
                span,
            }
        };
        match cmd.typ.as_str() {
            "block" => cmd
                .parts
                .iter()
                .flat_map(|p| self.agenda_specs_for_command(p))
                .collect(),
            "agenda" => {
                let span = cmd
                    .span
                    .unwrap_or_else(|| self.service.core_config().agenda_span);
                let start = match cmd.start_day.as_deref() {
                    Some("today") => date,
                    _ => span.align(date),
                };
                let days = span.days(start);
                vec![core_spec(
                    AgendaView::Span { start, days },
                    cmd,
                    title,
                    true,
                    Some((start, days)),
                )]
            }
            "todo" => {
                let mut spec = core_spec(AgendaView::All, cmd, title, false, None);
                if let AgendaQueryKind::Core(q) = &mut spec.kind {
                    let kws: Vec<&str> = cmd
                        .match_
                        .split('|')
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if !kws.is_empty() {
                        q.matcher =
                            AgendaMatcher::compile(&format!("TODO=\"{}\"", kws.join("|"))).ok();
                    }
                }
                vec![spec]
            }
            "alltodo" => vec![core_spec(AgendaView::All, cmd, title, false, None)],
            "upcoming" => {
                let days = cmd.span.map(|s| s.days(date)).unwrap_or(30);
                vec![core_spec(
                    AgendaView::Upcoming { days },
                    cmd,
                    title,
                    false,
                    None,
                )]
            }
            "tags" | "tags-todo" => {
                let mut spec = core_spec(
                    AgendaView::Search {
                        todo_only: cmd.typ == "tags-todo",
                        show_done: show_done(cmd),
                    },
                    cmd,
                    title,
                    false,
                    None,
                );
                if let AgendaQueryKind::Core(q) = &mut spec.kind {
                    q.matcher = AgendaMatcher::compile(&cmd.match_).ok();
                }
                vec![spec]
            }
            "search" => vec![QuerySpec {
                kind: AgendaQueryKind::SearchText {
                    words: cmd.match_.clone(),
                    todo_only: false,
                },
                title,
                grouped_by_day: false,
                span: None,
            }],
            "stuck" => vec![QuerySpec {
                kind: AgendaQueryKind::Stuck {
                    matcher: {
                        let expr = if cmd.match_.is_empty() {
                            self.service.core_config().stuck_match.clone()
                        } else {
                            cmd.match_.clone()
                        };
                        AgendaMatcher::compile(&expr).unwrap_or_else(|_| AgendaMatcher::all())
                    },
                },
                title,
                grouped_by_day: false,
                span: None,
            }],
            _ => Vec::new(),
        }
    }

    pub(crate) fn refresh_agenda_hits(&mut self) {
        self.refresh_agenda_hits_inner(None);
    }

    /// Deferred agenda refresh (render flush): recompute only
    /// while the panel is open, restoring the selection by mark
    /// so an external change does not jump the cursor. The dirty
    /// flag is cleared only by an actual refresh.
    pub(crate) fn refresh_agenda_if_dirty(&mut self) {
        if !self.agenda_dirty || !self.agenda.open {
            return;
        }
        let restore = self
            .agenda
            .flat_hit(self.agenda.selected)
            .map(|h| AgendaMark::from(&h));
        self.refresh_agenda_hits_inner(restore);
        self.agenda_dirty = false;
    }

    pub(crate) fn refresh_agenda_hits_inner(&mut self, restore: Option<AgendaMark>) {
        let today = self.service.today();
        let specs = self.agenda_specs();
        let mut sections: Vec<AgendaSection> = Vec::new();
        for spec in &specs {
            let mut hits = match &spec.kind {
                AgendaQueryKind::Core(q) => self.service.agenda_query(q, today),
                AgendaQueryKind::SearchText { words, todo_only } => {
                    self.service.search_hits(words, *todo_only, false, today)
                }
                AgendaQueryKind::Stuck { matcher } => self.service.agenda_stuck(matcher, today),
            };
            if let Some(cat) = &self.agenda.category_filter {
                let cat = cat.clone();
                hits.retain(|h| h.category.eq_ignore_ascii_case(&cat));
            }
            // Invariant: every selectable hit is rendered exactly
            // once. Grouped sections render only the span days, so
            // a hit dated outside the span would be a selectable
            // invisible row (motion could walk onto rows that are
            // not on screen). Drop such hits here as a guard; the
            // core span queries already stay inside their span.
            if spec.grouped_by_day
                && let Some((start, days)) = spec.span
            {
                let end = start.add_days(days as i64 - 1);
                hits.retain(|h| h.date >= start && h.date <= end);
            }
            sections.push(AgendaSection {
                title: spec.title.clone(),
                hits,
                grouped_by_day: spec.grouped_by_day,
                span: spec.span,
            });
        }
        self.agenda.sections = sections;
        // Log view: merge log items into each day-grouped section
        // (interleaved by date, then entry offset).
        if let Some(scope) = self.agenda.show_log {
            for section in &mut self.agenda.sections {
                if let Some((start, days)) = section.span {
                    let mut hits = self.service.log_hits(start, days, scope);
                    section.hits.append(&mut hits);
                    section
                        .hits
                        .sort_by_key(|h| (h.date.to_days(), h.entry_ref.start));
                }
            }
        }
        // Clock report rows for the current span window.
        if self.agenda.clock_report_on {
            let (start, days) = self.agenda.span.anchored(self.agenda.date);
            self.agenda.clock_report_rows = self.service.clock_report(start, days);
        } else {
            self.agenda.clock_report_rows.clear();
        }
        let n = self.agenda.selectable_count();
        let mut moved = false;
        if let Some(mark) = &restore {
            if let Some(pos) = self.agenda.flat_position(mark) {
                moved = pos != self.agenda.selected;
                self.agenda.selected = pos;
            }
        }
        if self.agenda.selected >= n {
            let clamped = n.saturating_sub(1);
            moved |= clamped != self.agenda.selected;
            self.agenda.selected = clamped;
        }
        if moved && n > 0 {
            self.agenda.ensure_frames = 2;
        }
    }

    /// Open the entry a clock-report row names (preview in the
    /// focused window, panel stays open).
    pub(crate) fn open_clock_report_row(
        &mut self,
        row: &ClockReportRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_replace(&row.entry_ref.file, None, cx);
        let start = row.entry_ref.start;
        let ed = self.focused_editor();
        ed.update(cx, |e, ecx| {
            e.buffer.collapse(start.min(e.buffer.len()));
            ecx.notify();
        });
        self.focus_editor_view(window, cx);
    }

    pub(crate) fn agenda_selected_hit(&self) -> Option<AgendaHit> {
        self.agenda.flat_hit(self.agenda.selected)
    }

    /// RET/TAB/SPC on an agenda line: open its entry in the focused
    /// editor window. `SwitchTo` hides the panel and moves focus;
    /// `Goto` keeps the panel and moves focus; `Show` keeps both
    /// the panel and panel focus (preview), optionally recentering.
    pub(crate) fn agenda_open_hit(
        &mut self,
        hit: &AgendaHit,
        mode: AgendaOpenMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_replace(&hit.entry_ref.file, None, cx);
        let start = hit.entry_ref.start;
        let ed = self.focused_editor();
        let recenter = mode == AgendaOpenMode::ShowRecenter;
        ed.update(cx, |e, ecx| {
            e.buffer.collapse(start.min(e.buffer.len()));
            if recenter {
                // The cached layout still describes the previous
                // buffer; center after the next paint instead.
                e.center_caret_deferred(ecx);
            }
            ecx.notify();
        });
        match mode {
            AgendaOpenMode::SwitchTo => {
                self.agenda.open = false;
                self.agenda.focused = false;
                self.focus_editor_view(window, cx);
            }
            AgendaOpenMode::Goto => {
                self.agenda.focused = false;
                self.focus_editor_view(window, cx);
            }
            AgendaOpenMode::Show | AgendaOpenMode::ShowRecenter => {
                self.agenda.focused = true;
            }
        }
        cx.notify();
    }

    pub(crate) fn agenda_open_selected(
        &mut self,
        hide_agenda: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hit) = self.agenda_selected_hit() else {
            return;
        };
        let mode = if hide_agenda {
            AgendaOpenMode::SwitchTo
        } else {
            AgendaOpenMode::Goto
        };
        self.agenda_open_hit(&hit, mode, window, cx);
    }

    pub(crate) fn agenda_repeat(&mut self) -> i64 {
        match self.prefix_arg.take() {
            Some(PrefixArg::Numeric(n)) => n,
            _ => 1,
        }
    }

    pub(crate) fn agenda_ensure_open(&mut self) {
        if !self.agenda.open {
            self.agenda.open = true;
            self.agenda.origin = self.service.today();
            self.agenda.date = self.agenda.origin;
        }
        self.agenda.focused = true;
    }

    /// Show/hide the agenda panel exactly as it was left: the
    /// modeline Agenda button (left-click) and the `toggle-agenda`
    /// command share this body. Hiding closes the context menu and
    /// returns focus to the editor; showing keeps view, date, span,
    /// filter and selection.
    pub(crate) fn toggle_agenda_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agenda.open {
            self.agenda.open = false;
            self.agenda.focused = false;
            self.close_agenda_menu();
            self.focus_editor_view(window, cx);
        } else {
            self.agenda_show(cx);
        }
        cx.notify();
    }

    /// Show the panel exactly as it was hidden (modeline
    /// toggle): same view, date, span, filter and selection. The
    /// first show populates the default week agenda view, because
    /// `AgendaState::new` starts there with no sections yet.
    pub(crate) fn agenda_show(&mut self, cx: &mut Context<Self>) {
        self.agenda.open = true;
        self.agenda.focused = true;
        // Refresh (files may have changed while hidden) keeping
        // the selected entry by identity, not just by index.
        let mark = self.agenda_selected_hit().map(|h| AgendaMark::from(&h));
        self.refresh_agenda_hits_inner(mark);
        self.agenda.ensure_frames = 2;
        cx.notify();
    }

    /// C-u `org-todo` in the editor: determine the cycled state,
    /// then prompt for a note before applying it to the buffer.
    pub(crate) fn cycle_todo_with_note_prompt(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ed = self.focused_editor();
        let text = ed.read(cx).buffer.snapshot();
        let path = ed
            .read(cx)
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        let caret = ed.read(cx).buffer.cursor();
        let cfg = self.service.core_config();
        let entries = orgpaper_core::model::parse_entries(&text, &path, &cfg);
        let Some(entry) = entries.iter().rfind(|e| e.start <= caret).cloned() else {
            self.set_status("No entry at point", cx);
            return;
        };
        // Learn the cycled keyword by running the pure op.
        let cycled = match orgpaper_core::ops::cycle_todo(
            &text,
            &path,
            &cfg,
            entry.start,
            self.service.now(),
        ) {
            Ok(edited) => {
                let parsed = orgpaper_core::model::parse_entries(&edited.text, &path, &cfg);
                parsed
                    .iter()
                    .find(|e| e.start == entry.start)
                    .and_then(|e| e.todo.clone())
            }
            Err(e) => {
                self.set_status(e.to_string(), cx);
                return;
            }
        };
        let hit = AgendaHit {
            entry_ref: orgpaper_core::model::EntryRef::from_entry(&entry),
            title: entry.title.clone(),
            todo: entry.todo.clone(),
            is_done: entry.is_done,
            priority_cookie: entry.priority.map(|p| p.cookie()),
            kind: AgendaKind::Todo,
            date: self.service.today(),
            category: String::new(),
            tags: entry.tags_all.clone(),
            time_label: None,
            label: String::new(),
            effort: entry.effective_effort().map(|s| s.to_string()),
            top_headline: String::new(),
            clock_started_minutes: entry
                .running_clock
                .as_ref()
                .and_then(|t| t.absolute_minutes()),
        };
        self.pending_agenda_prompt = Some(PendingAgendaPrompt::TodoNote { hit, state: cycled });
        self.open_minibuffer(
            MiniMode::TextPrompt,
            "Note (empty = timestamp only): ",
            Vec::new(),
            window,
            cx,
        );
    }

    /// org-protocol capture: `org-protocol://capture?template=l&url=…&title=…&body=…`.
    /// Routed into the existing capture pipeline with the browser
    /// selection as the annotation (template `p` placeholders).
    pub(crate) fn handle_protocol_url(&mut self, url: &str, cx: &mut Context<Self>) {
        let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
        let get = |k: &str| -> String {
            for part in query.split('&') {
                if let Some((kk, vv)) = part.split_once('=') {
                    if kk == k {
                        return percent_decode(vv);
                    }
                }
            }
            String::new()
        };
        let template = {
            let t = get("template");
            let cfg = self.service.config();
            if !t.is_empty() && cfg.capture_templates.iter().any(|c| c.key == t) {
                t
            } else if cfg.capture_templates.iter().any(|c| c.key == "l") {
                "l".to_string()
            } else {
                cfg.capture_templates
                    .first()
                    .map(|c| c.key.clone())
                    .unwrap_or_else(|| "l".to_string())
            }
        };
        let page_url = get("url");
        let title = get("title");
        let body = get("body");
        let annotation = if body.is_empty() {
            title.clone()
        } else {
            format!("{title}\n{body}")
        };
        let raw = if page_url.is_empty() {
            title.clone()
        } else if title.is_empty() {
            page_url.clone()
        } else {
            format!("{page_url}")
        };
        let mut keywords: HashMap<String, String> = HashMap::new();
        keywords.insert("link".to_string(), page_url.clone());
        keywords.insert("description".to_string(), title.clone());
        keywords.insert("annotation".to_string(), annotation.clone());
        let ctx = CaptureCtx {
            now: Some(self.service.now_datetime()),
            link: Some(orgpaper_core::capture::CaptureLink {
                raw_target: page_url.clone(),
                description: title.clone(),
                annotation: annotation.clone(),
                literal: format!("[[{raw}][{title}]]"),
                content: if title.is_empty() {
                    raw.clone()
                } else {
                    title.clone()
                },
            }),
            link_keywords: keywords,
            ..Default::default()
        };
        match self
            .service
            .capture_add(Some(&template), None, None, None, ctx)
        {
            Ok((file, _, before)) => {
                if let Ok((after, _)) = self.service.read_file(&file) {
                    self.record_snapshot(vec![(file.clone(), before, after)], "capture", &file, cx);
                }
                self.set_status(format!("Captured to {}", file.display()), cx);
                self.mark_stats_dirty(cx);
            }
            Err(e) => self.set_status(format!("org-protocol capture failed: {e}"), cx),
        }
    }
}
