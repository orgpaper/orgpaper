use super::*;

impl WorkspaceView {
    pub(crate) fn agenda_apply_op<F>(
        &mut self,
        hit: &AgendaHit,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: F,
    ) -> bool
    where
        F: FnOnce(&OrgService, &Path, usize) -> Result<orgpaper_core::ops::Edited, String>,
    {
        // Save-first for an open dirty buffer of the same file, so
        // the on-disk op sees the buffer's text (archive/refile
        // precedent in this workspace).
        let file = hit.entry_ref.file.clone();
        for ed in self.editors.clone() {
            if ed.read(cx).buffer.path.as_deref() == Some(file.as_path())
                && ed.read(cx).buffer.is_dirty()
            {
                if let Err(e) = ed.update(cx, |e2, _| e2.save()) {
                    self.set_status(e, cx);
                    return false;
                }
                self.sync_buffer_saved(ed.read(cx).buffer.id, 0, cx);
            }
        }
        let before = match self.service.read_file(&file) {
            Ok((t, _)) => t,
            Err(e) => {
                self.set_status(e, cx);
                return false;
            }
        };
        // Resolve the hit against the text as it is now: an edit
        // above the entry that changes its byte length (for
        // example a rewritten `#+PRIORITIES:` line) moves every
        // heading below it, so the offset captured when the hit
        // was built may no longer name this entry.
        let core = self.service.effective_core_config(&file, &before);
        let entries_now = orgpaper_core::model::parse_entries(&before, &file, &core);
        let Some(resolved) = hit.entry_ref.resolve(&entries_now) else {
            self.set_status(format!("Entry \"{}\" no longer exists", hit.title), cx);
            return false;
        };
        let resolved_start = resolved.start;
        let mark = AgendaMark {
            entry_ref: orgpaper_core::model::EntryRef::from_entry(resolved),
            kind: hit.kind,
            date: hit.date,
        };
        let ok = match f(&self.service, &file, resolved_start) {
            Ok(edited) => {
                if edited.text != before {
                    self.agenda
                        .undo_stack
                        .push((file.clone(), before, edited.text.clone()));
                    if self.agenda.undo_stack.len() > 32 {
                        self.agenda.undo_stack.remove(0);
                    }
                }
                // Reload open buffers of the file.
                self.reload_buffers_of(&file, cx);
                self.refresh_agenda_hits_inner(Some(mark));
                // Clock in/out/cancel change the running-clock set:
                // refresh it now so the modeline chip appears or
                // disappears with this operation, not at the next
                // agenda toggle.
                self.running_clocks = self.service.running_clocks();
                self.last_clock_tick = Instant::now();
                cx.notify();
                true
            }
            Err(e) => {
                self.set_status(e, cx);
                false
            }
        };
        let _ = window;
        ok
    }

    pub(crate) fn agenda_hit_todo_prompt(
        &mut self,
        hit: &AgendaHit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file = hit.entry_ref.file.clone();
        let seqs = match self.service.file_todo_sequences(&file) {
            Ok(s) => s,
            Err(e) => {
                self.set_status(e, cx);
                return;
            }
        };
        let mut cands = vec![Candidate::new(
            "(none)",
            "no TODO keyword",
            Payload::AgendaTodo(None),
        )];
        for seq in &seqs {
            for kw in seq.all_keywords() {
                let done = seq.done.contains(&kw);
                cands.push(Candidate::new(
                    kw.clone(),
                    if done { "done state" } else { "active state" },
                    Payload::AgendaTodo(Some(kw)),
                ));
            }
        }
        self.pending_agenda_prompt = Some(PendingAgendaPrompt::TodoNote {
            hit: hit.clone(),
            state: None,
        });
        self.open_minibuffer(MiniMode::Palette, "TODO state: ", cands, window, cx);
    }

    pub(crate) fn agenda_after_todo_choice(
        &mut self,
        hit: &AgendaHit,
        state: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file = hit.entry_ref.file.clone();
        let start = hit.entry_ref.start;
        let needs = self
            .service
            .todo_note_requirement(&file, start, state.as_deref());
        match needs {
            Some(_) => {
                self.pending_agenda_prompt = Some(PendingAgendaPrompt::TodoNote {
                    hit: hit.clone(),
                    state: state.clone(),
                });
                self.open_minibuffer(
                    MiniMode::TextPrompt,
                    "Note (empty = timestamp only): ",
                    Vec::new(),
                    window,
                    cx,
                );
            }
            None => {
                let now = self.service.now();
                let st = state.clone();
                self.agenda_apply_op(hit, window, cx, move |svc, path, s| {
                    svc.op_set_todo_with_note(path, s, st.as_deref(), None, now)
                });
            }
        }
    }

    pub(crate) fn agenda_planning_prompt(
        &mut self,
        hit: &AgendaHit,
        slot: orgpaper_service::PlanningSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_agenda_prompt = Some(PendingAgendaPrompt::Planning {
            slot,
            hit: hit.clone(),
        });
        let label = match slot {
            orgpaper_service::PlanningSlot::Scheduled => "SCHEDULED",
            orgpaper_service::PlanningSlot::Deadline => "DEADLINE",
        };
        let current = self.hit_planning_date(hit, slot);
        let prompt = Self::planning_prompt_label(label, current.as_deref());
        self.open_date_text_prompt(&prompt, window, cx);
    }

    /// Current planning-slot date of a hit's entry, if any.
    pub(crate) fn hit_planning_date(
        &self,
        hit: &AgendaHit,
        slot: orgpaper_service::PlanningSlot,
    ) -> Option<String> {
        self.service
            .all_entries()
            .iter()
            .find(|e| e.file == hit.entry_ref.file && e.start == hit.entry_ref.start)
            .and_then(|e| match slot {
                orgpaper_service::PlanningSlot::Scheduled => e.scheduled.as_ref(),
                orgpaper_service::PlanningSlot::Deadline => e.deadline.as_ref(),
            })
            .map(|t| t.date.clone())
    }

    pub(crate) fn agenda_prompt_text(
        &mut self,
        prompt: &str,
        pending: PendingAgendaPrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_agenda_prompt = Some(pending);
        self.open_minibuffer(MiniMode::TextPrompt, prompt, Vec::new(), window, cx);
    }

    /// Like `agenda_prompt_text`, with the live date chip enabled.
    pub(crate) fn agenda_date_prompt_text(
        &mut self,
        prompt: &str,
        pending: PendingAgendaPrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_agenda_prompt = Some(pending);
        self.open_date_text_prompt(prompt, window, cx);
    }

    pub(crate) fn agenda_prompt_list(
        &mut self,
        prompt: &str,
        pending: PendingAgendaPrompt,
        cands: Vec<Candidate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_agenda_prompt = Some(pending);
        self.open_minibuffer(MiniMode::Palette, prompt, cands, window, cx);
    }

    /// Search-the-files prompt for `b:`/body-aware search entry.
    pub(crate) fn agenda_search_prompt_entry(
        &mut self,
        todo_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_agenda_prompt = Some(PendingAgendaPrompt::SearchWords { todo_only });
        self.open_minibuffer(
            MiniMode::TextPrompt,
            "Search (words, or b:words for body): ",
            Vec::new(),
            window,
            cx,
        );
    }

    pub(crate) fn agenda_set_spec(
        &mut self,
        key: AgendaSpecKey,
        append: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if append {
            let specs = self.agenda_specs_for_key(&key);
            self.agenda.extra_specs.extend(specs);
        } else {
            self.agenda.spec_key = key.clone();
            self.agenda.extra_specs.clear();
            if let AgendaSpecKey::Builtin(t) = key {
                self.agenda.tab = t;
            }
            self.agenda.selected = 0;
        }
        self.agenda_ensure_open();
        self.agenda.ensure_frames = 2;
        self.refresh_agenda_hits();
        cx.notify();
        let _ = window;
    }

    /// (key, title, annotation) rows of the agenda dispatcher:
    /// the built-in views first, then every custom
    /// `[[agenda_command]]`.
    pub(crate) fn agenda_dispatcher_entries(&self) -> Vec<(String, String, String)> {
        let builtins: [(&str, &str, &str); 9] = [
            ("a", "Agenda", "calendar week view"),
            ("t", "All TODOs", "global TODO list"),
            ("T", "TODOs by keyword", "choose a TODO keyword"),
            ("n", "Agenda + all TODOs", "week plus global list"),
            ("m", "Tags view", "headlines matching tags/properties"),
            ("M", "Tags visit TODOs", "TODO headlines matching"),
            ("s", "Search view", "title/tag/body search"),
            ("S", "Search TODOs", "TODO entries only"),
            ("#", "Stuck projects", "projects without a next action"),
        ];
        let mut out: Vec<(String, String, String)> = builtins
            .into_iter()
            .map(|(k, t, a)| (k.to_string(), t.to_string(), a.to_string()))
            .collect();
        for cmd in self.service.config().agenda_commands.clone() {
            out.push((
                cmd.key.clone(),
                cmd.display_name(),
                format!("custom: {}", cmd.typ),
            ));
        }
        out
    }

    /// Open the agenda dispatcher as a floating single-key popup
    /// (like Emacs' dispatcher buffer): one keypress runs the
    /// view. It is deliberately not a minibuffer prompt — the
    /// minibuffer is a text input and cannot do single-key dispatch.
    pub(crate) fn open_agenda_dispatcher(
        &mut self,
        append: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.minibuffer.read(cx).is_open() {
            self.close_minibuffer(window, cx);
        }
        self.pending_agenda_append = append;
        self.agenda_dispatcher_selected = 0;
        self.agenda_dispatcher_open = true;
        self.keymap.reset();
        self.clear_which_state();
        cx.notify();
    }

    /// Run the dispatcher entry for `key` and close the popup.
    pub(crate) fn agenda_dispatcher_choose(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.agenda_dispatcher_open = false;
        let append = self.pending_agenda_append;
        self.open_agenda_view_key(key, append, window, cx);
        // Direct views consumed `append`; views that now wait on a
        // prompt/picker keep it in `pending_agenda_append` for
        // their accept handlers (which clear it).
        let prompting = self.pending_agenda_prompt.is_some() || self.minibuffer.read(cx).is_open();
        if !prompting {
            self.pending_agenda_append = false;
        }
    }

    /// Key handling while the dispatcher popup is open. Returns
    /// true when the key was consumed.
    pub(crate) fn handle_agenda_dispatcher_key(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.agenda_dispatcher_open {
            return false;
        }
        let m = &ks.modifiers;
        let entries = self.agenda_dispatcher_entries();
        let plain = !m.control && !m.alt && !m.platform;
        // The character this keystroke produces, GPUI-style:
        // "space" for the spacebar, lowercase key + uppercase
        // `key_char` for shifted letters.
        let ch: Option<char> = if ks.key == "space" {
            Some(' ')
        } else if m.shift {
            ks.key_char
                .as_deref()
                .filter(|c| c.chars().count() == 1)
                .and_then(|c| c.chars().next())
        } else if ks.key.chars().count() == 1 {
            ks.key.chars().next()
        } else {
            None
        };
        if ks.key == "escape" || (m.control && ks.key == "g") {
            self.agenda_dispatcher_open = false;
            cx.stop_propagation();
            cx.notify();
            return true;
        }
        if ks.key == "down" || (m.control && ks.key == "n") {
            if !entries.is_empty() {
                let n = entries.len();
                self.agenda_dispatcher_selected = (self.agenda_dispatcher_selected + 1) % n;
            }
            cx.stop_propagation();
            cx.notify();
            return true;
        }
        if ks.key == "up" || (m.control && ks.key == "p") {
            if !entries.is_empty() {
                let n = entries.len();
                self.agenda_dispatcher_selected = (self.agenda_dispatcher_selected + n - 1) % n;
            }
            cx.stop_propagation();
            cx.notify();
            return true;
        }
        if ks.key == "enter" {
            if let Some((key, _, _)) = entries.get(self.agenda_dispatcher_selected).cloned() {
                self.agenda_dispatcher_choose(&key, window, cx);
            }
            cx.stop_propagation();
            return true;
        }
        if plain {
            if let Some(c) = ch {
                let key_str = c.to_string();
                if entries.iter().any(|(k, _, _)| *k == key_str) {
                    self.agenda_dispatcher_choose(&key_str, window, cx);
                    cx.stop_propagation();
                    return true;
                }
                if c == 'q' {
                    self.agenda_dispatcher_open = false;
                    cx.stop_propagation();
                    cx.notify();
                    return true;
                }
            }
        }
        // Swallow everything else while the popup is up: keys must
        // not leak into the editor behind it.
        cx.stop_propagation();
        true
    }

    pub(crate) fn open_agenda_view_key(
        &mut self,
        key: &str,
        append: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key {
            "a" => self.agenda_set_spec(
                AgendaSpecKey::Builtin(AgendaTab::Agenda),
                append,
                window,
                cx,
            ),
            "t" => {
                self.agenda_set_spec(AgendaSpecKey::Builtin(AgendaTab::Todos), append, window, cx)
            }
            "n" => self.agenda_set_spec(
                AgendaSpecKey::Builtin(AgendaTab::Combined),
                append,
                window,
                cx,
            ),
            "T" => {
                // TODO-keyword picker over every keyword the
                // agenda files know (global + setup-file vocab).
                let mut cands = Vec::new();
                for kw in self.service.all_todo_keywords() {
                    cands.push(Candidate::new(
                        kw.clone(),
                        "TODO keyword",
                        Payload::AgendaTodoKeyword(kw),
                    ));
                }
                self.pending_agenda_append = append;
                self.open_minibuffer(MiniMode::Palette, "TODO keyword: ", cands, window, cx);
            }
            "m" => {
                self.pending_agenda_append = append;
                self.agenda_prompt_text(
                    "Tags/property match: ",
                    PendingAgendaPrompt::TagsExpr { todo_only: false },
                    window,
                    cx,
                );
            }
            "M" => {
                self.pending_agenda_append = append;
                self.agenda_prompt_text(
                    "Tags/property match (TODO only): ",
                    PendingAgendaPrompt::TagsExpr { todo_only: true },
                    window,
                    cx,
                );
            }
            "s" => {
                self.pending_agenda_append = append;
                self.agenda_search_prompt_entry(false, window, cx);
            }
            "S" => {
                self.pending_agenda_append = append;
                self.agenda_search_prompt_entry(true, window, cx);
            }
            "#" => {
                self.pending_agenda_append = append;
                let def = self.service.core_config().stuck_match.clone();
                self.agenda_prompt_text(
                    "Stuck projects match: ",
                    PendingAgendaPrompt::StuckExpr,
                    window,
                    cx,
                );
                // Pre-fill with the configured expression, caret
                // at the end so RET accepts it as-is and typing
                // extends it.
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.prefill(def);
                    mcx.notify();
                });
            }
            other => {
                if self
                    .service
                    .config()
                    .agenda_commands
                    .iter()
                    .any(|c| c.key == other)
                {
                    self.agenda_set_spec(
                        AgendaSpecKey::Custom(other.to_string()),
                        append,
                        window,
                        cx,
                    );
                } else {
                    self.set_status(format!("No agenda command {other:?}"), cx);
                }
            }
        }
    }

    pub(crate) fn agenda_set_span(&mut self, span: AgendaSpan, cx: &mut Context<Self>) {
        self.agenda.span = span;
        self.agenda.pending = None;
        // `date` is a reference day inside the span (today, or the
        // day `f`/`b` shifted to), never the span start: assigning
        // the aligned start here would poison every later view
        // switch (`v m` then `v d` would anchor on the 1st).
        self.agenda.shifted = self.agenda.date != self.agenda.origin;
        self.agenda.ensure_frames = 2;
        self.refresh_agenda_hits();
        cx.notify();
    }

    pub(crate) fn agenda_shift_span(&mut self, dir: i64, cx: &mut Context<Self>) {
        let rep = self.agenda_repeat();
        let days = self.agenda.span.days(self.agenda.date) as i64;
        self.agenda.date = self.agenda.date.add_days(dir * days * rep);
        self.agenda.shifted = self.agenda.date != self.agenda.origin;
        self.agenda.ensure_frames = 2;
        self.refresh_agenda_hits();
        cx.notify();
    }

    pub(crate) fn agenda_apply_filter(&mut self, raw: &str, cx: &mut Context<Self>) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.agenda.matcher = None;
            self.agenda.filter_raw = None;
        } else {
            match AgendaMatcher::compile(trimmed) {
                Ok(m) => {
                    if let Some(w) = &m.warning {
                        self.set_status(format!("Filter: {w}"), cx);
                    }
                    self.agenda.filter_raw = Some(trimmed.to_string());
                    self.agenda.matcher = Some(m);
                }
                Err(e) => {
                    self.set_status(format!("Bad filter: {e}"), cx);
                    return;
                }
            }
        }
        self.agenda.selected = 0;
        self.agenda.ensure_frames = 2;
        self.refresh_agenda_hits();
        cx.notify();
    }

    pub(crate) fn agenda_bulk_hits(&self) -> Vec<AgendaHit> {
        if self.agenda.marks.is_empty() {
            return self.agenda_selected_hit().into_iter().collect();
        }
        self.agenda
            .flat_hits()
            .into_iter()
            .filter(|h| self.agenda.marks.contains(&AgendaMark::from(h)))
            .collect()
    }

    pub(crate) fn agenda_bulk_todo(
        &mut self,
        hits: &[AgendaHit],
        state: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let now = self.service.now();
        // Save-first any open dirty buffers in the target files.
        let files: HashSet<PathBuf> = hits.iter().map(|h| h.entry_ref.file.clone()).collect();
        for ed in self.editors.clone() {
            let p = ed.read(cx).buffer.path.clone();
            if let Some(p) = &p {
                if files.contains(p) && ed.read(cx).buffer.is_dirty() {
                    let _ = ed.update(cx, |e, _| e.save());
                }
            }
        }
        // Descending order per file so offsets stay valid while we
        // rewrite each file from its latest text.
        let mut by_file: HashMap<PathBuf, Vec<AgendaHit>> = HashMap::new();
        for h in hits {
            by_file
                .entry(h.entry_ref.file.clone())
                .or_default()
                .push(h.clone());
        }
        let mut failures = 0usize;
        for (file, hs) in by_file {
            let mut text = match self.service.read_file(&file) {
                Ok((t, _)) => t,
                Err(_) => {
                    failures += hs.len();
                    continue;
                }
            };
            let before_file = text.clone();
            let core = self.service.effective_core_config(&file, &before_file);
            // Resolve each hit against the current text first (a
            // length-changing edit above an entry moves it), then
            // apply in descending offset order.
            let entries_now = orgpaper_core::model::parse_entries(&before_file, &file, &core);
            let mut resolved: Vec<(AgendaHit, usize)> = hs
                .iter()
                .map(|h| {
                    let start = h
                        .entry_ref
                        .resolve(&entries_now)
                        .map(|e| e.start)
                        .unwrap_or(h.entry_ref.start);
                    (h.clone(), start)
                })
                .collect();
            resolved.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
            for (_h, start) in &resolved {
                match orgpaper_core::ops::set_todo_with_note(
                    &text,
                    &file,
                    &core,
                    *start,
                    state.as_deref(),
                    None,
                    now,
                ) {
                    Ok(e) => text = e.text,
                    Err(_) => failures += 1,
                }
            }
            if text != before_file {
                if let Ok((cur, hash)) = self.service.read_file(&file) {
                    if cur == before_file {
                        let _ = self.service.write_file(&file, &text, Some(hash));
                        self.agenda
                            .undo_stack
                            .push((file.clone(), before_file, text.clone()));
                    }
                }
            }
        }
        self.reload_buffers_of(
            &hits
                .first()
                .map(|h| h.entry_ref.file.clone())
                .unwrap_or_default(),
            cx,
        );
        for f in hits
            .iter()
            .map(|h| h.entry_ref.file.clone())
            .collect::<HashSet<_>>()
        {
            self.reload_buffers_of(&f, cx);
        }
        self.refresh_agenda_hits();
        if failures > 0 {
            self.set_status(format!("{failures} entries unchanged (errors)"), cx);
        } else if !hits.is_empty() {
            let label = state.as_deref().unwrap_or("(none)");
            self.set_status(format!("Bulk: {} entries -> {label}", hits.len()), cx);
        }
        cx.notify();
    }

    pub(crate) fn agenda_bulk_archive(&mut self, hits: &[AgendaHit], cx: &mut Context<Self>) {
        let mut last_file: Option<PathBuf> = None;
        let mut archived = 0usize;
        for h in hits {
            let file = h.entry_ref.file.clone();
            let before = self
                .service
                .read_file(&file)
                .map(|(t, _)| t)
                .unwrap_or_default();
            match self
                .service
                .archive_entry(&file, h.entry_ref.start, self.service.now())
            {
                Ok(_) => {
                    archived += 1;
                    if let Ok((after, _)) = self.service.read_file(&file) {
                        self.agenda.undo_stack.push((file.clone(), before, after));
                    }
                    last_file = Some(file);
                }
                Err(e) => {
                    self.set_status(e, cx);
                    break;
                }
            }
        }
        if let Some(f) = &last_file {
            self.reload_buffers_of(f, cx);
        }
        self.refresh_agenda_hits();
        if archived > 0 && archived == hits.len() {
            self.set_status(format!("Bulk: {archived} entries archived"), cx);
        }
        cx.notify();
    }
}
