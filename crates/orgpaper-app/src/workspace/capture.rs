use super::*;

#[derive(Debug, Clone)]
pub(super) struct PendingCapture {
    pub(super) key: String,
    pub(super) ctx: CaptureCtx,
    pub(super) prompts: std::collections::VecDeque<PromptRequest>,
}

impl WorkspaceView {
    pub(super) fn capture_ctx(&mut self, cx: &mut Context<Self>) -> CaptureCtx {
        let ed = self.focused_editor();
        let (a, b) = ed.read(cx).buffer.selection_range();
        let initial = ed.read(cx).buffer.snapshot()[a..b].to_string();
        let file = ed.read(cx).buffer.path.clone();
        let base_dir = file
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()));
        // Link-at-point context (the GUI subset of org-store-link).
        let link = ed.update(cx, |e, _| e.link_context_at_caret()).map(|lc| {
            let desc = lc.description.clone().unwrap_or_default();
            let annotation = if desc.is_empty() {
                format!("[[{}]]", lc.raw_target)
            } else {
                format!("[[{}][{}]]", lc.raw_target, desc)
            };
            CaptureLink {
                content: if desc.is_empty() {
                    lc.raw_target.clone()
                } else {
                    desc.clone()
                },
                literal: annotation.clone(),
                annotation,
                raw_target: lc.raw_target,
                description: desc,
            }
        });
        let mut link_keywords: HashMap<String, String> = HashMap::new();
        if let Some(l) = &link {
            link_keywords.insert("link".into(), l.raw_target.clone());
            link_keywords.insert("description".into(), l.description.clone());
            link_keywords.insert("annotation".into(), l.annotation.clone());
        }
        // Active-clock context (%k/%K): refresh first so a clock
        // started in the editor a moment ago counts; the oldest
        // running clock is the current one (Emacs keeps a single
        // clock marker). The link prefers the entry ID, else a
        // file::heading search link, like org-store-link.
        self.refresh_running_clocks(cx);
        let (clock_title, clock_link) = match self.running_clocks.first() {
            Some(c) => {
                let raw_target = match &c.entry_ref.id {
                    Some(id) => format!("id:{id}"),
                    None => {
                        format!("file:{}::*{}", c.entry_ref.file.display(), c.title)
                    }
                };
                let annotation = format!("[[{}][{}]]", raw_target, c.title);
                (
                    Some(c.title.clone()),
                    Some(CaptureLink {
                        content: c.title.clone(),
                        literal: annotation.clone(),
                        annotation,
                        raw_target,
                        description: c.title.clone(),
                    }),
                )
            }
            None => (None, None),
        };
        // Kill-ring head + system clipboard snapshots, taken once.
        let kill_ring_head = ed.update(cx, |e, ecx| e.kill_ring_head(ecx));
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        // Property names in this buffer, for `%^{PROP}p` completions.
        let mut property_completions: Vec<String> = Vec::new();
        for line in ed.read(cx).buffer.snapshot().lines() {
            let t = line.trim_start();
            if let Some(rest) = t.strip_prefix(':') {
                if let Some(key) = rest.split(':').next() {
                    let key = key.trim();
                    if !key.is_empty()
                        && key
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ' ')
                        && !property_completions.iter().any(|k| k == key)
                    {
                        property_completions.push(key.to_string());
                    }
                }
            }
        }
        CaptureCtx {
            now: Some(self.service.now_datetime()),
            initial,
            file,
            user: std::env::var("USER").unwrap_or_default(),
            prompt_answers: Default::default(),
            files: Default::default(),
            link,
            kill_ring_head,
            clipboard,
            link_keywords,
            property_completions,
            base_dir,
            clock_title,
            clock_link,
        }
    }

    pub(super) fn capture_prompt_label(prompt: &PromptRequest) -> String {
        if matches!(prompt.kind, PromptKind::Date { .. }) {
            "Date (YYYY-MM-DD): ".to_string()
        } else {
            format!("{}: ", prompt.label)
        }
    }

    pub(super) fn do_capture(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let ctx = self.capture_ctx(cx);
        match self.service.capture_expand(key, &ctx) {
            Ok(expanded) if !expanded.prompts.is_empty() => {
                let first = expanded.prompts[0].clone();
                self.pending_capture = Some(PendingCapture {
                    key: key.to_string(),
                    ctx,
                    prompts: expanded.prompts.into_iter().collect(),
                });
                self.open_minibuffer(
                    MiniMode::TextPrompt,
                    &Self::capture_prompt_label(&first),
                    Vec::new(),
                    window,
                    cx,
                );
            }
            Ok(_) => self.finish_capture(key, ctx, window, cx),
            Err(e) => self.set_status(e, cx),
        }
    }

    pub(super) fn finish_capture(
        &mut self,
        key: &str,
        ctx: CaptureCtx,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.service.capture_add(Some(key), None, None, None, ctx) {
            Ok((path, cursor, before)) => {
                if let Ok((after, _)) = self.service.read_file(&path) {
                    self.record_snapshot(vec![(path.clone(), before, after)], "capture", &path, cx);
                }
                self.refresh_files();
                self.open_file(&path, None, cx);
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| {
                    e.buffer.collapse(cursor.min(e.buffer.len()));
                    ecx.notify();
                });
                self.focus_editor_view(window, cx);
                self.set_status(format!("Captured into {}", path.display()), cx);
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    pub(super) fn do_archive(&mut self, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        let Some(path) = ed.read(cx).buffer.path.clone() else {
            self.set_status("Cannot archive the scratch buffer", cx);
            return;
        };
        let caret = ed.read(cx).buffer.cursor();
        // Save first so the archive sees the current text.
        if ed.read(cx).buffer.is_dirty() {
            if let Err(e) = ed.update(cx, |e, _| e.save()) {
                self.set_status_error(e, cx);
                return;
            }
        }
        let entries = self.service.all_entries();
        let Some(entry) = entries
            .iter()
            .rev()
            .find(|e| e.file == crate::workspace::canon_or(path.clone()) && e.start <= caret)
            .cloned()
        else {
            // Fall back: parse the buffer text directly.
            let text = ed.read(cx).buffer.snapshot();
            let parsed =
                orgpaper_core::model::parse_entries(&text, &path, &self.service.core_config());
            match parsed.iter().rfind(|e| e.start <= caret) {
                Some(e) => {
                    let _ = e.start;
                }
                None => {
                    self.set_status("No entry at point", cx);
                    return;
                }
            }
            self.set_status("Use a saved file buffer for archive", cx);
            return;
        };
        let before = self
            .service
            .read_file(&path)
            .map(|(t, _)| t)
            .unwrap_or_default();
        match self
            .service
            .archive_entry(&path, entry.start, self.service.now())
        {
            Ok(archive) => {
                self.set_status(format!("Archived to {}", archive.display()), cx);
                if let Ok((after, _)) = self.service.read_file(&path) {
                    self.record_snapshot(
                        vec![(path.clone(), before, after)],
                        "archive entry",
                        &path,
                        cx,
                    );
                }
                // The archive file may be open in a buffer (show the
                // new entries there too) and may be brand new (the
                // Files tree would not show it until a refresh; our
                // own write produces no watcher event).
                self.reload_buffers_of(&archive, cx);
                self.refresh_files();
                self.mark_stats_dirty(cx);
            }
            Err(e) => self.set_status_error(e, cx),
        }
    }

    pub(super) fn do_refile_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        let Some(path) = ed.read(cx).buffer.path.clone() else {
            self.set_status("Cannot refile the scratch buffer", cx);
            return;
        };
        let caret = ed.read(cx).buffer.cursor();
        let text = ed.read(cx).buffer.snapshot();
        let parsed = orgpaper_core::model::parse_entries(&text, &path, &self.service.core_config());
        let Some(entry) = parsed.iter().rfind(|e| e.start <= caret) else {
            self.set_status("No entry at point", cx);
            return;
        };
        if ed.read(cx).buffer.is_dirty() {
            if let Err(e) = ed.update(cx, |e, _| e.save()) {
                self.set_status_error(e, cx);
                return;
            }
        }
        self.pending_refile = Some((path.clone(), entry.start, PathBuf::new()));
        self.pending_inspector = None;
        self.open_find_file(MiniMode::FindFile, "Refile to file: ", window, cx);
    }

    /// Second refile stage: choose the target heading from the
    /// destination file's headlines (fuzzy list), or type a name
    /// (empty = end of file).
    pub(super) fn open_refile_heading_picker(
        &mut self,
        dest: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cands = vec![Candidate::new(
            "(end of file)",
            dest.display().to_string(),
            Payload::RefileHeading(String::new()),
        )];
        let dest_c = canon_or(dest.to_path_buf());
        for e in self.service.all_entries() {
            if e.file == dest_c {
                let stars = "*".repeat(e.level.max(1));
                cands.push(Candidate::new(
                    format!("{stars} {}", e.title),
                    dest.display().to_string(),
                    Payload::RefileHeading(e.title.clone()),
                ));
            }
        }
        self.open_minibuffer(
            MiniMode::Palette,
            "Refile under heading: ",
            cands,
            window,
            cx,
        );
    }

    pub(super) fn do_refile_finish(
        &mut self,
        dest: PathBuf,
        headline: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some((src, start, _)) = self.pending_refile.take() else {
            return;
        };
        let _ = self.save_first_buffers_of(&dest, cx);
        let src_before = self
            .service
            .read_file(&src)
            .map(|(t, _)| t)
            .unwrap_or_default();
        let dest_before = self
            .service
            .read_file(&dest)
            .map(|(t, _)| t)
            .unwrap_or_default();
        match self
            .service
            .refile_entry(&src, start, &dest, headline.as_deref(), self.service.now())
        {
            Ok(()) => {
                self.set_status(format!("Refiled to {}", dest.display()), cx);
                let src_after = self
                    .service
                    .read_file(&src)
                    .map(|(t, _)| t)
                    .unwrap_or_default();
                let dest_after = self
                    .service
                    .read_file(&dest)
                    .map(|(t, _)| t)
                    .unwrap_or_default();
                self.record_snapshot(
                    vec![
                        (src.clone(), src_before, src_after),
                        (dest.clone(), dest_before, dest_after),
                    ],
                    "refile entry",
                    &src,
                    cx,
                );
                // The destination file may have just been created.
                self.refresh_files();
                self.mark_stats_dirty(cx);
            }
            Err(e) => self.set_status_error(e, cx),
        }
    }

    pub(super) fn apply_inspector_planning(
        &mut self,
        which: WhichPlanning,
        value: &str,
        cx: &mut Context<Self>,
    ) {
        let ed = self.focused_editor();
        let path = ed
            .read(cx)
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        let text = ed.read(cx).buffer.snapshot();
        let caret = ed.read(cx).buffer.cursor();
        let eff_cfg = self.service.effective_core_config(&path, &text);
        let entries = orgpaper_core::model::parse_entries(&text, &path, &eff_cfg);
        let Some(entry) = entries.iter().rfind(|e| e.start <= caret) else {
            self.set_status("No entry at point", cx);
            return;
        };
        let start = entry.start;
        let parsed_date = parse_date_input(value, self.service.today());
        let slot = match &parsed_date {
            DateInput::Date(d) => Slot::Set(TimestampData::simple(*d)),
            DateInput::Clear => Slot::Clear,
            DateInput::Invalid => {
                self.set_status(format!("Cannot parse date {value:?}"), cx);
                return;
            }
        };
        use orgcst::SlotPatch;
        let (sched, dead, closed) = match which {
            WhichPlanning::Scheduled => (slot, SlotPatch::Keep, SlotPatch::Keep),
            WhichPlanning::Deadline => (SlotPatch::Keep, slot, SlotPatch::Keep),
        };
        match orgpaper_core::ops::set_planning(&text, &eff_cfg, start, sched, dead, closed) {
            Ok(e) => {
                ed.update(cx, |e2, ecx| {
                    e2.apply_core_edited(e, ecx);
                });
            }
            Err(e) => self.set_status(e.to_string(), cx),
        }
    }

    /// Apply a buffer effort answer (`org-set-effort`): set or
    /// delete the entry-at-caret's local `Effort` property (the
    /// drawer is created when missing, removed when its last
    /// property goes).
    pub(super) fn apply_set_effort(&mut self, value: &str, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        let path = ed
            .read(cx)
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        let text = ed.read(cx).buffer.snapshot();
        let caret = ed.read(cx).buffer.cursor();
        let eff_cfg = self.service.effective_core_config(&path, &text);
        let entries = orgpaper_core::model::parse_entries(&text, &path, &eff_cfg);
        let Some(entry) = entries.iter().rfind(|e| e.start <= caret) else {
            self.set_status("No entry at point", cx);
            return;
        };
        let value = if value.is_empty() { None } else { Some(value) };
        match orgpaper_core::ops::set_property(&text, &eff_cfg, entry.start, "Effort", value) {
            Ok(e) => {
                ed.update(cx, |e2, ecx| {
                    e2.apply_core_edited(e, ecx);
                });
            }
            Err(e) => self.set_status(e.to_string(), cx),
        }
    }
}
