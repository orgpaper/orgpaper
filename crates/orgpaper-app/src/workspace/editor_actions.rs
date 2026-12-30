use super::*;

impl WorkspaceView {
    pub fn toggle_source_mode(&mut self, cx: &mut Context<Self>) {
        self.source_mode = !self.source_mode;
        let on = self.source_mode;
        for ed in self.all_editor_entities() {
            ed.update(cx, |e, ecx| e.set_source_mode(on, ecx));
        }
        cx.notify();
    }

    pub(crate) fn open_link_at_caret_inner(
        &mut self,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let ed = self.focused_editor();
        let Some(link_ctx) = ed.update(cx, |e, _| e.link_context_at_caret()) else {
            // A `#+transclude:` directive's file link opens its target
            // like any link. Keyword values hold no CST objects, so
            // `link_context_at_caret` never matches it: this is the
            // shared fallback for RET, ctrl+click and the OpenLink
            // menu item.
            if let Some(path) = ed.update(cx, |e, _| e.transclude_link_target_at_caret()) {
                ed.update(cx, |e, ecx| e.open_transclude_target(&path, ecx));
                return;
            }
            // Caret on a footnote reference/definition jumps between them.
            if let Some(target) = ed.update(cx, |e, _| e.footnote_target_at_caret()) {
                ed.update(cx, |e, ecx| {
                    e.buffer.collapse(target.min(e.buffer.len()));
                    ecx.notify();
                });
                if let Some(w) = window.as_deref_mut() {
                    self.focus_editor_view(w, cx);
                }
                return;
            }
            // Radio target: occurrence -> definition, definition ->
            // first occurrence (Emacs org-open-at-point semantics).
            if let Some(target) = ed.update(cx, |e, _| e.radio_target_at_caret()) {
                ed.update(cx, |e, ecx| {
                    e.buffer.collapse(target.min(e.buffer.len()));
                    ecx.notify();
                });
                if let Some(w) = window.as_deref_mut() {
                    self.focus_editor_view(w, cx);
                }
                return;
            }
            self.set_status("No link at point", cx);
            return;
        };
        let source = ed
            .read(cx)
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        match self.service.resolve_classified_with_abbrevs(
            &source,
            &link_ctx.classified,
            &link_ctx.abbrevs,
        ) {
            orgpaper_core::link::Resolution::File { path, search } => {
                if path.is_dir() {
                    self.show_dir_in_files(&path, cx);
                } else if is_org_path(&path) {
                    self.open_file_replace(&path, search, cx);
                    if let Some(w) = window.as_deref_mut() {
                        self.focus_editor_view(w, cx);
                    }
                } else if let Err(e) = self.service.open_external(&path) {
                    self.set_status(e, cx);
                }
            }
            orgpaper_core::link::Resolution::External(url) => {
                if let Err(e) = self.service.open_url(&url) {
                    self.set_status(e, cx);
                }
            }
            orgpaper_core::link::Resolution::Id(id) => match self.service.entry_by_id(&id) {
                Some(entry) => {
                    self.open_file(&entry.file, None, cx);
                    let ed2 = self.focused_editor();
                    let start = entry.start;
                    ed2.update(cx, |e, ecx| {
                        e.buffer.collapse(start.min(e.buffer.len()));
                        ecx.notify();
                    });
                    if let Some(w) = window.as_deref_mut() {
                        self.focus_editor_view(w, cx);
                    }
                }
                None => self.set_status(format!("No entry with ID {id}"), cx),
            },
            orgpaper_core::link::Resolution::Fuzzy(heading) => {
                let text = ed.read(cx).buffer.snapshot();
                let doc = orgcst::parse_with(&text, &self.service.config().core.parse_config());
                match orgpaper_core::link::find_heading(&doc, &heading) {
                    Some(off) => {
                        ed.update(cx, |e, ecx| {
                            e.buffer.collapse(off);
                            ecx.notify();
                        });
                        if let Some(w) = window.as_deref_mut() {
                            self.focus_editor_view(w, cx);
                        }
                    }
                    None => {
                        // Emacs also searches the agenda files; fall
                        // back to the index with an exact normalized
                        // title match, then to any open buffer (live
                        // text, unsaved content counts). Files outside
                        // org_dir that were never opened are invisible
                        // to both fallbacks, like `id:` links.
                        let want =
                            orgpaper_core::link::normalize_title(heading.trim_start_matches('*'));
                        let mut hits: Vec<_> = self
                            .service
                            .search_entries(&heading)
                            .into_iter()
                            .filter(|e| {
                                !e.commented
                                    && orgpaper_core::link::normalize_title(&e.title) == want
                            })
                            .collect();
                        if hits.is_empty() {
                            let mut buffer_hit: Option<(PathBuf, usize)> = None;
                            for cand in &self.editors {
                                let (btext, bpath) = {
                                    let b = &cand.read(cx).buffer;
                                    (b.snapshot(), b.path.clone())
                                };
                                let Some(bpath) = bpath else { continue };
                                let bdoc = orgcst::parse_with(
                                    &btext,
                                    &self.service.config().core.parse_config(),
                                );
                                if let Some(off) =
                                    orgpaper_core::link::find_heading(&bdoc, &heading)
                                {
                                    buffer_hit = Some((bpath, off));
                                    break;
                                }
                            }
                            match buffer_hit {
                                Some((p, off)) => {
                                    self.open_file(&p, None, cx);
                                    let ed2 = self.focused_editor();
                                    ed2.update(cx, |e, ecx| {
                                        e.reveal_offset(off);
                                        e.buffer.collapse(off.min(e.buffer.len()));
                                        ecx.notify();
                                    });
                                    if let Some(w) = window.as_deref_mut() {
                                        self.focus_editor_view(w, cx);
                                    }
                                }
                                None => self.set_status(format!("No heading {heading:?}"), cx),
                            }
                        } else {
                            let first = hits.remove(0);
                            let ambiguous = !hits.is_empty();
                            self.open_file(&first.file, None, cx);
                            let ed2 = self.focused_editor();
                            let start = first.start;
                            ed2.update(cx, |e, ecx| {
                                e.buffer.collapse(start.min(e.buffer.len()));
                                ecx.notify();
                            });
                            if let Some(w) = window.as_deref_mut() {
                                self.focus_editor_view(w, cx);
                            }
                            if ambiguous {
                                self.set_status(
                                    "Multiple headings with that title; opened the first",
                                    cx,
                                );
                            }
                        }
                    }
                }
            }
            orgpaper_core::link::Resolution::CustomId(id) => {
                let text = ed.read(cx).buffer.snapshot();
                let doc = orgcst::parse_with(&text, &self.service.config().core.parse_config());
                match orgpaper_core::link::find_custom_id(&doc, &id) {
                    Some(off) => {
                        ed.update(cx, |e, ecx| {
                            e.buffer.collapse(off);
                            ecx.notify();
                        });
                        if let Some(w) = window.as_deref_mut() {
                            self.focus_editor_view(w, cx);
                        }
                    }
                    None => self.set_status(format!("No heading with CUSTOM_ID {id}"), cx),
                }
            }
            orgpaper_core::link::Resolution::Coderef(label) => {
                let text = ed.read(cx).buffer.snapshot();
                // Skip the coderef link's own "(label)" spelling:
                // a bare find would land on the link itself and the
                // jump would look like nothing happened.
                let needle = format!("({label})");
                let mut found_off: Option<usize> = None;
                let mut from = 0usize;
                while let Some(i) = text[from..].find(&needle) {
                    let s = from + i;
                    let e = s + needle.len();
                    if s >= link_ctx.end || e <= link_ctx.start {
                        found_off = Some(s);
                        break;
                    }
                    from = s + 1;
                }
                match found_off {
                    Some(off) => {
                        ed.update(cx, |e, ecx| {
                            e.buffer.collapse(off);
                            ecx.notify();
                        });
                        if let Some(w) = window.as_deref_mut() {
                            self.focus_editor_view(w, cx);
                        }
                    }
                    None => self.set_status(format!("Coderef not resolved: ({label})"), cx),
                }
            }
            orgpaper_core::link::Resolution::Unsupported(msg) => self.set_status(msg, cx),
        }
    }

    /// Copy the address of the link at the caret to the clipboard.
    pub(crate) fn copy_link_at_caret(&mut self, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        let Some(link_ctx) = ed.update(cx, |e, _| e.link_context_at_caret()) else {
            self.set_status("No link at point", cx);
            return;
        };
        let source = ed
            .read(cx)
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        let raw = link_ctx.raw_target.clone();
        let addr = match self.service.resolve_classified_with_abbrevs(
            &source,
            &link_ctx.classified,
            &link_ctx.abbrevs,
        ) {
            orgpaper_core::link::Resolution::File { path, .. } => path.display().to_string(),
            orgpaper_core::link::Resolution::External(url) => url,
            orgpaper_core::link::Resolution::Id(id) => format!("id:{id}"),
            _ => raw.clone(),
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(addr));
        self.set_status("Link address copied", cx);
    }

    /// The focused editor's caret table context, if any.
    pub(crate) fn caret_table_context(&mut self, cx: &mut Context<Self>) -> Option<TableContext> {
        let ed = self.focused_editor();
        ed.update(cx, |e, _| e.table_context_at_caret())
    }

    /// Contextual completions for `prefix` (which-key): the C-c
    /// sequences the caret context actually offers right now.
    pub(crate) fn contextual_completions(
        &mut self,
        prefix: &[Chord],
        cx: &mut Context<Self>,
    ) -> Vec<(Vec<Chord>, Cmd)> {
        // The C-c sequences exist only in the Emacs profile.
        if !self.keymap.profile().is_emacs() || prefix != [Chord::ctrl("c")] {
            return Vec::new();
        }
        let ctx = self.caret_table_context(cx);
        contextual_c_c_completions(ctx)
    }

    /// Run the one shared recalculation path and report its outcome
    /// in the status line. Every entry point (button, C-c C-c / C-c *,
    /// context menu, M-x) funnels here through the editor method.
    pub(crate) fn apply_table_recalc(
        &mut self,
        table_start: usize,
        scope: orgpaper_core::table::RecalcScope,
        cx: &mut Context<Self>,
    ) {
        let ed = self.focused_editor();
        match ed.update(cx, |e, ecx| e.recalc_table(table_start, scope, ecx)) {
            Ok(out) => {
                if !out.had_formulas {
                    let msg = match scope {
                        orgpaper_core::table::RecalcScope::Row(_) => "No formulas for this row",
                        orgpaper_core::table::RecalcScope::FormulaLine(_) => {
                            "No formulas in this line"
                        }
                        orgpaper_core::table::RecalcScope::Table => "No formulas in this table",
                    };
                    self.set_status(msg, cx);
                } else if !out.warnings.is_empty() {
                    let msg = out.warnings.join("; ");
                    self.set_status(msg, cx);
                }
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    /// Whole-table recalculation for the table at the caret.
    pub(crate) fn recalc_table_from_context(&mut self, cx: &mut Context<Self>) {
        use orgpaper_core::table::RecalcScope;
        match self.caret_table_context(cx) {
            Some(ctx) => {
                let ts = ctx.table_start();
                self.apply_table_recalc(ts, RecalcScope::Table, cx);
            }
            None => self.set_status("No table at point", cx),
        }
    }

    /// `org-table-iterate`: recalculate the table at the caret
    /// until stable, reporting convergence like Emacs.
    pub(crate) fn iterate_table_from_context(&mut self, max_iterations: usize, cx: &mut Context<Self>) {
        match self.caret_table_context(cx) {
            Some(ctx) => {
                let ts = ctx.table_start();
                let ed = self.focused_editor();
                match ed.update(cx, |e, ecx| e.iterate_table(ts, max_iterations, ecx)) {
                    Ok(out) => {
                        if !out.warnings.is_empty() {
                            self.set_status(out.warnings.join("; "), cx);
                        } else if out.iterations <= 1 {
                            self.set_status("Table was already stable", cx);
                        } else {
                            self.set_status(
                                format!("Convergence after {} iterations", out.iterations),
                                cx,
                            );
                        }
                    }
                    Err(e) => self.set_status(e, cx),
                }
            }
            None => self.set_status("No table at point", cx),
        }
    }

    /// Current-row recalculation (a formula line applies its own line).
    pub(crate) fn recalc_row_from_context(&mut self, cx: &mut Context<Self>) {
        use orgpaper_core::table::RecalcScope;
        match self.caret_table_context(cx) {
            Some(TableContext::FormulaLine {
                table_start,
                line_start,
            }) => self.apply_table_recalc(table_start, RecalcScope::FormulaLine(line_start), cx),
            Some(ctx) => {
                let ts = ctx.table_start();
                let row = ctx.addr_row().unwrap_or(0);
                self.apply_table_recalc(ts, RecalcScope::Row(row), cx);
            }
            None => self.set_status("No table at point", cx),
        }
    }

    /// Apply the `#+TBLFM:` line at the caret (Emacs
    /// `org-table-calc-current-TBLFM`).
    pub(crate) fn recalc_line_from_context(&mut self, cx: &mut Context<Self>) {
        use orgpaper_core::table::RecalcScope;
        match self.caret_table_context(cx) {
            Some(TableContext::FormulaLine {
                table_start,
                line_start,
            }) => self.apply_table_recalc(table_start, RecalcScope::FormulaLine(line_start), cx),
            _ => self.set_status("No #+TBLFM at point", cx),
        }
    }

    /// Emacs `org-ctrl-c-ctrl-c` (C-c C-c): on a `#+TBLFM:` line,
    /// apply that line; inside a table, align and recalculate the
    /// current row; elsewhere there is nothing useful to do.
    pub fn org_ctrl_c_ctrl_c(&mut self, cx: &mut Context<Self>) {
        match self.caret_table_context(cx) {
            Some(TableContext::FormulaLine { .. }) => self.recalc_line_from_context(cx),
            Some(_) => {
                // C-u C-c C-c: recalculate the whole table.
                if self.prefix_arg.take().is_some() {
                    self.recalc_table_from_context(cx);
                } else {
                    self.recalc_row_from_context(cx)
                }
            }
            None => {
                let what = if self.keymap.profile().is_emacs() {
                    "C-c C-c"
                } else {
                    "org-ctrl-c-ctrl-c"
                };
                self.set_status(format!("{what} can do nothing useful here"), cx)
            }
        }
        cx.notify();
    }

    /// Emacs `org-ctrl-c-star` (C-c *): in a table, recalculate the
    /// current row (on a formula line, that line); anywhere else,
    /// toggle the current line's heading status.
    pub fn org_ctrl_c_star(&mut self, cx: &mut Context<Self>) {
        match self.caret_table_context(cx) {
            Some(TableContext::FormulaLine { .. }) => self.recalc_line_from_context(cx),
            Some(_) => {
                if self.prefix_arg.take().is_some() {
                    self.recalc_table_from_context(cx);
                } else {
                    self.recalc_row_from_context(cx)
                }
            }
            None => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.toggle_heading_at_caret(ecx));
            }
        }
        cx.notify();
    }

    /// Execute an editor-menu/M-x action without menu bookkeeping.
    pub(crate) fn do_editor_action(
        &mut self,
        action: EditorMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ed = self.focused_editor();
        match action {
            EditorMenuAction::Wrap(m) => {
                ed.update(cx, |e, ecx| {
                    let (a, b) = e.buffer.selection_range();
                    if a < b {
                        let text = e.buffer.snapshot();
                        let sel = text[a..b].to_string();
                        let ml = m.len();
                        // Already emphasized? Unwrap instead of doubling.
                        let outside = a >= ml && text[a - ml..a] == *m && text[b..].starts_with(m);
                        let inside = sel.len() > 2 * ml && sel.starts_with(m) && sel.ends_with(m);
                        if outside {
                            e.buffer
                                .replace_range(a - ml, b + ml, &sel, crate::buffer::Group::New);
                            e.buffer.anchor = a - ml;
                            e.buffer.head = b - ml;
                        } else if inside {
                            let inner = sel[ml..sel.len() - ml].to_string();
                            e.buffer
                                .replace_range(a, b, &inner, crate::buffer::Group::New);
                            e.buffer.anchor = a;
                            e.buffer.head = a + inner.len();
                        } else {
                            e.buffer.replace_range(
                                a,
                                b,
                                &format!("{m}{sel}{m}"),
                                crate::buffer::Group::New,
                            );
                            e.buffer.anchor = a + ml;
                            e.buffer.head = b + ml;
                        }
                    }
                    ecx.notify();
                });
            }
            EditorMenuAction::InsertHeading
            | EditorMenuAction::InsertTodoHeading
            | EditorMenuAction::InsertInactiveTimestamp
            | EditorMenuAction::InsertQuote
            | EditorMenuAction::InsertComment
            | EditorMenuAction::InsertDrawer
            | EditorMenuAction::InsertPropertyDrawer
            | EditorMenuAction::InsertTask
            | EditorMenuAction::InsertCheckbox
            | EditorMenuAction::InsertListItem
            | EditorMenuAction::InsertLink
            | EditorMenuAction::InsertTimestamp
            | EditorMenuAction::InsertHr
            | EditorMenuAction::InsertSrc
            | EditorMenuAction::InsertTable => {
                let now = self.service.now();
                ed.update(cx, |e, ecx| {
                    let (a, b) = e.buffer.selection_range();
                    let caret = e.buffer.cursor();
                    let at_line_start =
                        e.buffer.slice_to_string(..caret).ends_with('\n') || caret == 0;
                    let insert = |e: &mut EditorView,
                                  text: &str,
                                  caret_after: usize,
                                  group: crate::buffer::Group| {
                        let start = a;
                        e.buffer.replace_range(a, b, text, group);
                        e.buffer.collapse(start + caret_after);
                    };
                    match action {
                        EditorMenuAction::InsertHeading => {
                            if at_line_start {
                                insert(e, "* ", 2, crate::buffer::Group::New);
                            } else {
                                insert(e, "\n* ", 3, crate::buffer::Group::New);
                            }
                        }
                        EditorMenuAction::InsertTask => {
                            if at_line_start {
                                insert(e, "* TODO ", 7, crate::buffer::Group::New);
                            } else {
                                insert(e, "\n* TODO ", 8, crate::buffer::Group::New);
                            }
                        }
                        EditorMenuAction::InsertListItem => {
                            if at_line_start {
                                insert(e, "- ", 2, crate::buffer::Group::New);
                            } else {
                                insert(e, "\n- ", 3, crate::buffer::Group::New);
                            }
                        }
                        EditorMenuAction::InsertCheckbox => {
                            if at_line_start {
                                insert(e, "- [ ] ", 6, crate::buffer::Group::New);
                            } else {
                                insert(e, "\n- [ ] ", 7, crate::buffer::Group::New);
                            }
                        }
                        EditorMenuAction::InsertTodoHeading => {
                            if at_line_start {
                                insert(e, "* TODO ", 7, crate::buffer::Group::New);
                            } else {
                                insert(e, "\n* TODO ", 8, crate::buffer::Group::New);
                            }
                        }
                        EditorMenuAction::InsertLink => {
                            if e.table_at_caret().is_some() {
                                // Inside a table cell the plain
                                // placeholder would contain a raw `|`
                                // and split the cell; use a proper
                                // `[[file:][desc]]` skeleton (no pipe
                                // char) and escape pipes in the
                                // description. Caret lands after
                                // `file:` for typing the path.
                                let escaped =
                                    e.buffer.slice_to_string(a..b).replace('|', "\\vert{}");
                                if a < b {
                                    insert(
                                        e,
                                        &format!("[[file:][{escaped}]]"),
                                        7,
                                        crate::buffer::Group::New,
                                    );
                                } else {
                                    insert(e, "[[file:]]", 7, crate::buffer::Group::New);
                                }
                            } else if a < b {
                                // Selected text becomes the description;
                                // caret lands inside the target brackets.
                                let sel = e.buffer.slice_to_string(a..b);
                                insert(e, &format!("[[|{sel}]]"), 2, crate::buffer::Group::New);
                            } else {
                                insert(e, "[[]]", 2, crate::buffer::Group::New);
                            }
                        }
                        EditorMenuAction::InsertTimestamp => {
                            let stamp = now.stamp(true);
                            insert(e, &stamp, stamp.len(), crate::buffer::Group::New);
                        }
                        EditorMenuAction::InsertInactiveTimestamp => {
                            let stamp = now.stamp(false);
                            insert(e, &stamp, stamp.len(), crate::buffer::Group::New);
                        }
                        EditorMenuAction::InsertQuote => {
                            insert(
                                e,
                                "#+begin_quote\n\n#+end_quote\n",
                                14,
                                crate::buffer::Group::New,
                            );
                        }
                        EditorMenuAction::InsertComment => {
                            insert(
                                e,
                                "#+begin_comment\n\n#+end_comment\n",
                                16,
                                crate::buffer::Group::New,
                            );
                        }
                        EditorMenuAction::InsertDrawer => {
                            insert(e, ":DRAWER:\n\n:END:\n", 1, crate::buffer::Group::New);
                        }
                        EditorMenuAction::InsertPropertyDrawer => {
                            insert(e, ":PROPERTIES:\n\n:END:\n", 13, crate::buffer::Group::New);
                        }
                        EditorMenuAction::InsertHr => {
                            insert(e, "\n\n-----\n\n", 7, crate::buffer::Group::New);
                        }
                        EditorMenuAction::InsertSrc => {
                            insert(
                                e,
                                "#+begin_src \n\n#+end_src\n",
                                12,
                                crate::buffer::Group::New,
                            );
                        }
                        EditorMenuAction::InsertTable => {
                            let sel_text = e.buffer.slice_to_string(a..b);
                            if sel_text.contains('\n') && !sel_text.trim().is_empty() {
                                // org-table-create-or-convert-from-region:
                                // whitespace-separated columns per line.
                                let rows: Vec<String> = sel_text
                                    .lines()
                                    .filter(|l| !l.trim().is_empty())
                                    .map(|l| {
                                        format!(
                                            "| {} |",
                                            l.split_whitespace().collect::<Vec<_>>().join(" | ")
                                        )
                                    })
                                    .collect();
                                let table = format!("{}\n", rows.join("\n"));
                                insert(e, &table, 1, crate::buffer::Group::New);
                            } else {
                                insert(
                                    e,
                                    "\n|  |  |\n|---+---|\n|  |  |\n",
                                    4,
                                    crate::buffer::Group::New,
                                );
                            }
                        }
                        _ => unreachable!(),
                    }
                    ecx.notify();
                });
            }
            EditorMenuAction::InsertHeadingAbove => {
                ed.update(cx, |e, ecx| e.insert_heading_above(ecx));
            }
            EditorMenuAction::InsertHeadingBelow => {
                ed.update(cx, |e, ecx| e.insert_heading_after_subtree(ecx));
            }
            EditorMenuAction::InsertSubheading => {
                ed.update(cx, |e, ecx| e.insert_subheading_at_caret(ecx));
            }
            EditorMenuAction::InsertFootnote => {
                ed.update(cx, |e, ecx| e.insert_footnote(ecx));
            }
            EditorMenuAction::PromoteSubtree => {
                ed.update(cx, |e, ecx| e.promote_demote_subtree(-1, ecx));
            }
            EditorMenuAction::DemoteSubtree => {
                ed.update(cx, |e, ecx| e.promote_demote_subtree(1, ecx));
            }
            EditorMenuAction::MoveSubtreeUp => {
                ed.update(cx, |e, ecx| e.move_subtree(false, ecx));
            }
            EditorMenuAction::MoveSubtreeDown => {
                ed.update(cx, |e, ecx| e.move_subtree(true, ecx));
            }
            EditorMenuAction::OpenLink => self.open_link_at_caret(window, cx),
            EditorMenuAction::CopyLinkAddress => self.copy_link_at_caret(cx),
            EditorMenuAction::TranscludeOpen(path) => {
                ed.update(cx, |e, ecx| e.open_transclude_target(&path, ecx));
            }
            EditorMenuAction::TranscludeCopy(anchor) => {
                ed.update(cx, |e, ecx| e.copy_transclude_block(anchor, ecx));
            }
            EditorMenuAction::CycleTodo => {
                ed.update(cx, |e, ecx| e.cycle_todo_at_caret(ecx));
                self.mark_stats_dirty(cx);
            }
            EditorMenuAction::TableRecalc => self.recalc_table_from_context(cx),
            EditorMenuAction::TableRecalcRow => self.recalc_row_from_context(cx),
            EditorMenuAction::TableRecalcLine => self.recalc_line_from_context(cx),
            EditorMenuAction::TableInsertRow
            | EditorMenuAction::TableInsertRowAbove
            | EditorMenuAction::TableDeleteRow
            | EditorMenuAction::TableInsertColumn
            | EditorMenuAction::TableInsertColumnLeft
            | EditorMenuAction::TableDeleteColumn => {
                let found = ed.update(cx, |e, _| e.table_at_caret());
                if let Some((table_start, row)) = found {
                    let cfg = self.service.core_config().clone();
                    let text = ed.read(cx).buffer.snapshot();
                    let result = match action {
                        EditorMenuAction::TableInsertColumn
                        | EditorMenuAction::TableInsertColumnLeft
                        | EditorMenuAction::TableDeleteColumn => {
                            let col = ed
                                .update(cx, |e, _| e.table_cell_at_caret())
                                .map(|(_, _, c, _)| c)
                                .unwrap_or(0);
                            let r = match action {
                                EditorMenuAction::TableInsertColumn => {
                                    orgpaper_core::table::insert_column(
                                        &text,
                                        &cfg,
                                        table_start,
                                        col + 1,
                                    )
                                }
                                EditorMenuAction::TableInsertColumnLeft => {
                                    orgpaper_core::table::insert_column(
                                        &text,
                                        &cfg,
                                        table_start,
                                        col,
                                    )
                                }
                                _ => orgpaper_core::table::delete_column(
                                    &text,
                                    &cfg,
                                    table_start,
                                    col,
                                ),
                            };
                            r.map_err(|e| e.to_string())
                        }
                        // Recalculation variants are handled above,
                        // before this structural-operations block.
                        EditorMenuAction::TableRecalc
                        | EditorMenuAction::TableRecalcRow
                        | EditorMenuAction::TableRecalcLine => unreachable!(),
                        EditorMenuAction::TableInsertRow
                        | EditorMenuAction::TableInsertRowAbove => {
                            let cols = ed.update(cx, |e, _| {
                                e.table_grid_pub(table_start).map(|g| g.cols).unwrap_or(2)
                            });
                            let after = if matches!(action, EditorMenuAction::TableInsertRowAbove) {
                                row.checked_sub(1)
                            } else {
                                Some(row)
                            };
                            orgpaper_core::table::insert_row(
                                &text,
                                &cfg,
                                table_start,
                                after,
                                vec![String::new(); cols],
                            )
                            .map_err(|e| e.to_string())
                        }
                        _ => orgpaper_core::table::delete_row(&text, &cfg, table_start, row)
                            .map_err(|e| e.to_string()),
                    };
                    match result {
                        Ok(edited) => {
                            ed.update(cx, |e, ecx| e.apply_core_edited(edited, ecx));
                        }
                        Err(msg) => self.set_status(msg, cx),
                    }
                }
            }
            EditorMenuAction::Cut => ed.update(cx, |e, ecx| e.cut_selection(window, ecx)),
            EditorMenuAction::Copy => ed.update(cx, |e, ecx| e.copy_selection(window, ecx)),
            EditorMenuAction::Paste => ed.update(cx, |e, ecx| e.paste_from_clipboard(window, ecx)),
            EditorMenuAction::SpellReplace(replacement) => {
                let replacement = replacement.clone();
                ed.update(cx, |e, ecx| {
                    if let Some(m) = e.misspelling_at_caret() {
                        e.replace_misspelling(&m, &replacement, ecx);
                    }
                    ecx.notify();
                });
            }
            EditorMenuAction::SpellAddWord(lang) => {
                let lang = lang.clone();
                let word = ed.update(cx, |e, _| e.misspelling_at_caret().map(|m| m.word));
                match word {
                    Some(word) => match self.service.spell_add_word(&word, &lang) {
                        Ok(true) => {
                            ed.update(cx, |e, ecx| {
                                e.force_spell_recheck();
                                ecx.notify();
                            });
                            self.set_status(format!("Added {word} to dictionary ({lang})"), cx);
                        }
                        Ok(false) => {
                            self.set_status(format!("{word} is already in dictionary ({lang})"), cx)
                        }
                        Err(e) => self.set_status_error(e, cx),
                    },
                    None => self.set_status("No misspelling at point", cx),
                }
            }
            EditorMenuAction::SpellManageDictionaries | EditorMenuAction::SpellChangeLanguages => {
                let ed2 = ed.clone();
                self.open_change_languages(&ed2, window, cx);
            }
            EditorMenuAction::SpellToggle => self.toggle_spellcheck(window, cx),
            EditorMenuAction::SpellOpenSettings => {
                let init = self.service.locations().init_file.clone();
                self.open_file_replace(&init, None, cx);
                self.focus_editor_view(window, cx);
            }
        }
        cx.notify();
    }
}
