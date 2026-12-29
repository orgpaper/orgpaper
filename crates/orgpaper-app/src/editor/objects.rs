use super::*;

impl EditorView {
    pub fn cycle_todo_at_caret(&mut self, cx: &mut Context<Self>) {
        let Some(start) = self.entry_start_at(self.buffer.cursor()) else {
            return;
        };
        match orgpaper_core::ops::cycle_todo(
            &self.buffer.snapshot(),
            self.buffer
                .path
                .as_deref()
                .unwrap_or(std::path::Path::new("scratch.org")),
            &self.core_cfg,
            start,
            self.service.now(),
        ) {
            Ok(e) => self.apply_core_edited(e, cx),
            Err(_) => {}
        }
    }

    /// Clock out of the entry at the caret (`org-clock-out`): closes
    /// its running clock when one runs. Returns whether the text
    /// changed, so callers can say so when nothing was running.
    pub fn clock_out_at_caret(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(start) = self.entry_start_at(self.buffer.cursor()) else {
            return false;
        };
        let now = self.service.now();
        match orgpaper_core::ops::clock_out(&self.buffer.snapshot(), &self.core_cfg, start, now) {
            Ok(e) if e.text != self.buffer.snapshot() => {
                self.apply_core_edited(e, cx);
                true
            }
            _ => false,
        }
    }

    /// Clock in on the entry at the caret (`org-clock-in`): closes
    /// any other running clock first (core `clock_in`). Returns
    /// whether the text changed; already running here is a no-op,
    /// as in Emacs.
    pub fn clock_in_at_caret(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(start) = self.entry_start_at(self.buffer.cursor()) else {
            return false;
        };
        if orgpaper_core::ops::has_running_clock(&self.buffer.snapshot(), &self.core_cfg, start) {
            return false;
        }
        let now = self.service.now();
        match orgpaper_core::ops::clock_in(&self.buffer.snapshot(), &self.core_cfg, start, now) {
            Ok(e) if e.text != self.buffer.snapshot() => {
                self.apply_core_edited(e, cx);
                true
            }
            _ => false,
        }
    }

    /// Cancel the entry's running clock (`org-clock-cancel`): deletes
    /// the open `CLOCK:` line without stamping a duration. Returns
    /// whether the text changed.
    pub fn clock_cancel_at_caret(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(start) = self.entry_start_at(self.buffer.cursor()) else {
            return false;
        };
        match orgpaper_core::ops::clock_cancel(&self.buffer.snapshot(), &self.core_cfg, start) {
            Ok(e) if e.text != self.buffer.snapshot() => {
                self.apply_core_edited(e, cx);
                true
            }
            _ => false,
        }
    }

    /// Entry start when the caret is on a heading line itself.
    pub fn heading_line_at_caret(&mut self) -> Option<usize> {
        self.ensure_decorations();
        let dec = self.decorations.as_ref()?;
        let caret = self.buffer.cursor();
        dec.lines.iter().find_map(|l| match l.block {
            BlockClass::Heading { entry_start, .. }
                if caret >= l.src_start && caret <= l.src_end =>
            {
                Some(entry_start)
            }
            _ => None,
        })
    }

    pub fn cycle_todo_dir(&mut self, backward: bool, cx: &mut Context<Self>) {
        if !backward {
            self.cycle_todo_at_caret(cx);
            return;
        }
        let Some(start) = self.entry_start_at(self.buffer.cursor()) else {
            return;
        };
        let path = self
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("scratch.org"));
        let entries =
            orgpaper_core::model::parse_entries(&self.buffer.snapshot(), &path, &self.core_cfg);
        let Some(entry) = entries.iter().find(|e| e.start == start) else {
            return;
        };
        let seqs = CoreConfig::sequences_from_orgcst(
            self.document
                .as_ref()
                .map(|d| d.config().todo_sequences())
                .unwrap_or(&[]),
        );
        let all: Vec<String> = match &entry.todo {
            Some(kw) => match CoreConfig::sequence_of(&seqs, kw) {
                Some((_, seq)) => seq.all_keywords(),
                None => return,
            },
            None => match seqs.first() {
                Some(seq) => seq.all_keywords(),
                None => return,
            },
        };
        let prev: Option<String> = match &entry.todo {
            None => all.last().cloned(),
            Some(kw) => {
                let idx = all.iter().position(|k| k == kw).unwrap_or(0);
                if idx == 0 {
                    None
                } else {
                    Some(all[idx - 1].clone())
                }
            }
        };
        match orgpaper_core::ops::set_todo(
            &self.buffer.snapshot(),
            &path,
            &self.core_cfg,
            start,
            prev.as_deref(),
            self.service.now(),
        ) {
            Ok(e) => self.apply_core_edited(e, cx),
            Err(_) => {}
        }
    }

    /// Shift+Up/Down on a heading: cycle priority through the
    /// document's `#+PRIORITIES:` range (down = next, up = previous).
    pub fn cycle_priority(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(start) = self.entry_start_at(self.buffer.cursor()) else {
            return;
        };
        let path = self
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("scratch.org"));
        match orgpaper_core::ops::cycle_priority(
            &self.buffer.snapshot(),
            &path,
            &self.core_cfg,
            start,
            down,
        ) {
            Ok(e) => self.apply_core_edited(e, cx),
            Err(_) => {}
        }
    }

    pub fn entry_start_at(&mut self, offset: usize) -> Option<usize> {
        self.ensure_decorations();
        let dec = self.decorations.as_ref()?;
        let mut current: Option<usize> = None;
        for line in &dec.lines {
            if let BlockClass::Heading { entry_start, .. } = line.block {
                if entry_start <= offset {
                    current = Some(entry_start);
                }
            }
        }
        current
    }

    pub(super) fn widget_action(
        &mut self,
        widget: &WidgetKind,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        // The `#+TBLFM:` button: same single recalculation path as the
        // keyboard/context-menu/M-x entry points, with its outcome
        // reported in the workspace echo area.
        if let WidgetKind::TableRecalc {
            table_start,
            line_start,
        } = widget
        {
            match self.recalc_table(
                *table_start,
                orgpaper_core::table::RecalcScope::FormulaLine(*line_start),
                cx,
            ) {
                Ok(out) => {
                    if !out.had_formulas {
                        self.echo("No formulas in this table", cx);
                    } else if !out.warnings.is_empty() {
                        let msg = out.warnings.join("; ");
                        self.echo_owned(msg, cx);
                    }
                }
                Err(e) => self.echo_owned(e, cx),
            }
            return;
        }
        if let WidgetKind::FootnoteJump { target } = widget {
            let t = (*target).min(self.buffer.len());
            let t = self.buffer.clamp_boundary(t);
            self.buffer.collapse(t);
            cx.notify();
            return;
        }
        // The `#+transclude:` Open button: the same target logic as
        // the block's context menu (init.org splits right, Org
        // replaces the buffer, anything else opens externally).
        if let WidgetKind::TranscludeOpen { anchor } = widget {
            let Some(path) = self
                .decorations
                .as_ref()
                .and_then(|dec| dec.transclude_at(*anchor))
                .map(|b| b.path.clone())
            else {
                return;
            };
            self.open_transclude_target(&path, cx);
            return;
        }
        let path = self
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        let now = self.service.now();
        let run = |text: &str, cfg: &CoreConfig| -> Option<orgpaper_core::ops::Edited> {
            match widget {
                WidgetKind::Checkbox { item_start } => {
                    // GUI click is binary: [ ] <-> [X] on the clicked
                    // item itself (parents may still become [-]);
                    // Shift+click toggles the partial state instead:
                    // [ ]/[X] -> [-] <-> [ ].
                    if shift {
                        orgpaper_core::ops::toggle_checkbox_partial(text, cfg, *item_start).ok()
                    } else {
                        orgpaper_core::ops::toggle_checkbox_binary(text, cfg, *item_start).ok()
                    }
                }
                WidgetKind::TodoBadge { entry_start } => {
                    orgpaper_core::ops::cycle_todo(text, &path, cfg, *entry_start, now).ok()
                }
                WidgetKind::Priority { entry_start } => {
                    // Same document-aware cycle as Shift+Up/Down,
                    // forward direction (wraps none -> highest).
                    orgpaper_core::ops::cycle_priority(text, &path, cfg, *entry_start, true).ok()
                }
                // Handled above, before this closure is built.
                WidgetKind::TableRecalc { .. }
                | WidgetKind::FootnoteJump { .. }
                | WidgetKind::TranscludeOpen { .. } => None,
            }
        };
        if let Some(e) = run(&self.buffer.snapshot(), &self.core_cfg) {
            self.arm_goggle();
            self.apply_core_edited(e, cx);
        }
    }

    pub fn toggle_fold_at_caret(&mut self, cx: &mut Context<Self>) -> bool {
        self.ensure_decorations();
        let Some(dec) = self.decorations.clone() else {
            return false;
        };
        let caret = self.buffer.cursor();
        match fold_key_on_caret_line(&dec.folds, &dec.lines, caret) {
            Some(key) => {
                self.toggle_fold_key(key, cx);
                true
            }
            None => false,
        }
    }

    /// Toggle one fold by key (fringe click, org-cycle).
    pub fn toggle_fold_key(&mut self, key: usize, cx: &mut Context<Self>) {
        if self.folds.contains(&key) {
            self.folds.remove(&key);
        } else {
            self.folds.insert(key);
            // Folding over the caret (chevron click with the caret
            // in the body) would strand it in hidden text: park it
            // at the header line's end, the visible chip boundary.
            self.ensure_decorations();
            if let Some(dec) = self.decorations.clone() {
                if let Some(f) = dec.folds.iter().find(|f| f.key == key) {
                    let caret = self.buffer.cursor();
                    if caret >= f.start && caret < f.end {
                        let at = dec
                            .lines
                            .iter()
                            .find(|l| l.src_start == key)
                            .map(|l| l.src_end)
                            .unwrap_or(key);
                        self.buffer.collapse(at);
                    }
                }
            }
        }
        // A virtual caret inside a just-folded transclude block
        // revalidates out: the parked buffer caret already sits at a
        // visible position (the directive line's end).
        self.validate_virtual_positions();
        self.shape_cache.clear();
        cx.notify();
    }

    /// Keep a forward-motion landing visible: snap out of any
    /// folded interval it falls into (see `snap_pos_forward`).
    pub(super) fn snap_forward(&self, pos: usize) -> usize {
        let Some(dec) = &self.decorations else {
            return pos;
        };
        let intervals = merged_fold_intervals(&dec.folds, &self.folds);
        if intervals.is_empty() {
            return pos;
        }
        snap_pos_forward(pos, &intervals, &dec.lines)
    }

    /// Backward counterpart of `snap_forward` (header-line end).
    pub(super) fn snap_backward(&self, pos: usize) -> usize {
        let Some(dec) = &self.decorations else {
            return pos;
        };
        let intervals = merged_fold_intervals(&dec.folds, &self.folds);
        if intervals.is_empty() {
            return pos;
        }
        snap_pos_backward(pos, &intervals, &dec.lines)
    }

    /// org-cycle: TAB toggles a fold only when the caret is on the
    /// fold's own header line — a heading line for subtrees, the
    /// `#+begin_…` line for blocks, the drawer opener for drawers.
    /// In a body (heading text, block body, drawer body) TAB does
    /// nothing here and is left free for other uses. Returns
    /// whether a fold toggled.
    pub fn org_cycle(&mut self, cx: &mut Context<Self>) -> bool {
        self.toggle_fold_at_caret(cx)
    }

    /// org-toggle-heading: the caret's line becomes a heading
    /// (`* ` prefix), or an existing heading loses its stars and
    /// becomes plain text. Single line only (a region toggle is not
    /// implemented). The caret keeps its column where possible.
    pub fn toggle_heading_at_caret(&mut self, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        let text = self.buffer.snapshot();
        let line_start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let line_end = text[caret..]
            .find('\n')
            .map(|i| caret + i)
            .unwrap_or(text.len());
        let line = text[line_start..line_end].to_string();
        let (new_line, caret_off) = toggle_heading_in_line(&line, caret - line_start);
        self.buffer
            .replace_range(line_start, line_end, &new_line, Group::New);
        self.buffer.collapse(line_start + caret_off);
        self.after_text_change(cx);
    }

    /// Org link range + raw target at the caret, if any.
    /// Returns (start, end, target-as-written before any description).
    /// The target comes from the link node's own `raw_link()`, so
    /// angle links lose their `<>` and bracket escapes are honored —
    /// slicing the raw text here used to misclassify `<https://…>`
    /// as a fuzzy heading.
    pub fn link_at_caret(&mut self) -> Option<(usize, usize, String)> {
        let caret = self.buffer.cursor();
        self.link_at_offset(caret)
    }

    /// Like [`Self::link_at_caret`] but for an arbitrary offset
    /// (ctrl+click hit-testing).
    pub fn link_at_offset(&mut self, offset: usize) -> Option<(usize, usize, String)> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        for link in doc.links() {
            let r = link.range();
            let (s, e) = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
            if offset >= s && offset <= e && e <= self.buffer.len() {
                return Some((s, e, link.raw_link()));
            }
        }
        None
    }

    /// Full link context at the caret: shape-aware classification,
    /// description text, and the document's `#+LINK:` abbreviations —
    /// everything follow-time resolution and capture need.
    pub fn link_context_at_caret(&mut self) -> Option<LinkContext> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        let caret = self.buffer.cursor();
        for link in doc.links() {
            let r = link.range();
            let (s, e) = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
            if caret >= s && caret <= e {
                let description = link.description().map(|d| doc.slice(d.range()).to_string());
                return Some(LinkContext {
                    start: s,
                    end: e,
                    raw_target: link.raw_link(),
                    description,
                    classified: link.classified(),
                    abbrevs: doc
                        .link_abbrevs()
                        .map(|a| (a.key().to_string(), a.template().to_string()))
                        .collect(),
                });
            }
        }
        None
    }

    /// Footnote jump target at the caret: a named reference jumps to
    /// its definition; on a definition label, to its first reference.
    pub fn footnote_target_at_caret(&mut self) -> Option<usize> {
        let caret = self.buffer.cursor();
        self.footnote_target_at_offset(caret)
    }

    pub fn footnote_target_at_offset(&mut self, offset: usize) -> Option<usize> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        for r in doc.footnote_references() {
            if r.shape() != orgcst::FootnoteShape::Named {
                continue;
            }
            let rr = r.range();
            let (s, e) = (u32::from(rr.start()) as usize, u32::from(rr.end()) as usize);
            if offset >= s && offset <= e {
                let label = r.label().map(|lr| doc.slice(lr).to_string())?;
                let foot = doc.footnote(&label);
                let def = foot.definition()?;
                let dr = def.range();
                return Some(u32::from(dr.start()) as usize);
            }
        }
        for d in doc.footnote_definitions() {
            // Only the [fn:label] header itself jumps back — RET
            // anywhere else in the definition body keeps editing.
            let Some(lr) = d.part_range(orgcst::FootnotePart::Label) else {
                continue;
            };
            let (s, e) = (u32::from(lr.start()) as usize, u32::from(lr.end()) as usize);
            if offset >= s && offset <= e {
                let label = d
                    .part_content_range(orgcst::FootnotePart::Label)
                    .map(|lr| doc.slice(lr).to_string())?;
                let foot = doc.footnote(&label);
                let first = foot.references().first()?;
                let rr = first.range();
                return Some(u32::from(rr.start()) as usize);
            }
        }
        None
    }

    /// Radio-link jump target at the caret: on an occurrence, its
    /// `<<<target>>>` definition; on the definition, its first
    /// occurrence. This is what Emacs `org-open-at-point` does.
    pub fn radio_target_at_caret(&mut self) -> Option<usize> {
        let caret = self.buffer.cursor();
        self.radio_target_at_offset(caret)
    }

    pub fn radio_target_at_offset(&mut self, offset: usize) -> Option<usize> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        for occ in doc.radio_links() {
            let r = occ.range();
            let (s, e) = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
            if offset >= s && offset <= e {
                let dr = occ.target().range();
                return Some(u32::from(dr.start()) as usize);
            }
        }
        for def in doc.radio_targets() {
            let dr = def.range();
            let (s, e) = (u32::from(dr.start()) as usize, u32::from(dr.end()) as usize);
            if offset >= s && offset <= e {
                return doc
                    .radio_links()
                    .iter()
                    .find(|o| o.target().key_range() == def.key_range())
                    .map(|o| u32::from(o.range().start()) as usize);
            }
        }
        None
    }

    pub(super) fn entry_at_caret_entry(&self) -> Option<orgpaper_core::model::Entry> {
        let path = self
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("scratch.org"));
        let entries =
            orgpaper_core::model::parse_entries(&self.buffer.snapshot(), &path, &self.core_cfg);
        let caret = self.buffer.cursor();
        entries
            .into_iter()
            .rev()
            .find(|e| e.start <= caret && caret < e.subtree_end.max(e.start + 1))
            .or_else(|| {
                // Caret exactly at subtree_end (last line without newline).
                let path2 = self
                    .buffer
                    .path
                    .clone()
                    .unwrap_or_else(|| std::path::PathBuf::from("scratch.org"));
                orgpaper_core::model::parse_entries(&self.buffer.snapshot(), &path2, &self.core_cfg)
                    .into_iter()
                    .rev()
                    .find(|e| e.start <= caret)
            })
    }

    /// Insert an empty heading above the heading at the caret.
    pub fn insert_heading_above(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.entry_at_caret_entry() else {
            return;
        };
        // Only when the caret is on the heading line itself.
        let caret = self.buffer.cursor();
        if caret > entry.heading_end {
            return;
        }
        let stars = "*".repeat(entry.level.max(1));
        let insert = format!("{stars} \n");
        self.buffer
            .replace_range(entry.start, entry.start, &insert, Group::New);
        self.buffer.collapse(entry.start + stars.len() + 1);
        self.after_text_change(cx);
    }

    /// Insert a subheading right after the heading line at the caret.
    pub fn insert_subheading_at_caret(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.entry_at_caret_entry() else {
            return;
        };
        let caret = self.buffer.cursor();
        if caret > entry.heading_end {
            return;
        }
        let stars = "*".repeat(entry.level + 1);
        let at = entry.heading_end.min(self.buffer.len());
        let insert = format!("\n{stars} ");
        self.buffer.replace_range(at, at, &insert, Group::New);
        self.buffer.collapse(at + 1 + stars.len() + 1);
        self.after_text_change(cx);
    }

    pub(super) fn apply_subtree_text(
        &mut self,
        entry_start: usize,
        entry_end: usize,
        new_sub: String,
        cx: &mut Context<Self>,
    ) {
        // One replacement of the subtree span; the entry offsets come
        // from the current buffer parse, so the range is in bounds and
        // on char boundaries by construction.
        let ts = |n: usize| orgcst::TextSize::from(u32::try_from(n).unwrap_or(u32::MAX));
        let edits = orgcst::EditSet::single(
            &self.buffer.snapshot(),
            orgcst::TextRange::new(ts(entry_start), ts(entry_end)),
            new_sub,
        )
        .expect("subtree span is inside the buffer by construction");
        let edited = orgpaper_core::ops::Edited::from_hops(&self.buffer.snapshot(), vec![edits]);
        self.apply_core_edited(edited, cx);
    }

    /// org-promote-subtree (delta=-1) / org-demote-subtree (+1):
    /// relevels the whole subtree at point, like Emacs.
    pub fn promote_demote_subtree(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(entry) = self.entry_at_caret_entry() else {
            return;
        };
        let new_level = entry.level as i32 + delta;
        if new_level < 1 {
            return;
        }
        let subtree = self.buffer.slice_to_string(entry.start..entry.subtree_end);
        match orgpaper_core::ops::relevel_text(&subtree, &self.core_cfg, new_level as usize) {
            Ok(new_sub) => {
                let (s, e) = (entry.start, entry.subtree_end);
                self.apply_subtree_text(s, e, new_sub, cx);
            }
            Err(_) => {}
        }
    }

    /// org-move-subtree-up / -down: swap with the previous/next
    /// sibling heading of the same level (whole subtrees move).
    pub fn move_subtree(&mut self, down: bool, cx: &mut Context<Self>) {
        let path = self
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("scratch.org"));
        let entries =
            orgpaper_core::model::parse_entries(&self.buffer.snapshot(), &path, &self.core_cfg);
        let caret = self.buffer.cursor();
        let Some(idx) = entries
            .iter()
            .position(|e| e.start <= caret && caret < e.subtree_end.max(e.start + 1))
            .or_else(|| entries.iter().rposition(|e| e.start <= caret))
        else {
            return;
        };
        let entry = &entries[idx];
        let level = entry.level;
        let other_idx = if down {
            entries[idx + 1..]
                .iter()
                .position(|e| e.level == level)
                .map(|i| idx + 1 + i)
        } else {
            entries[..idx].iter().rposition(|e| e.level == level)
        };
        let Some(other_idx) = other_idx else {
            return; // first/last sibling: Emacs errors; we stay put.
        };
        let (a, b) = if down {
            (entries[idx].clone(), entries[other_idx].clone())
        } else {
            (entries[other_idx].clone(), entries[idx].clone())
        };
        // a = earlier sibling, b = later sibling; swap spans. One
        // replacement of [a.start, b.subtree_end): the caret is moved
        // by hand below, so no finer mapping through the swap is needed.
        let text = self.buffer.snapshot();
        let swapped =
            swapped_sibling_span(&text, (a.start, a.subtree_end), (b.start, b.subtree_end));
        let ts = |n: usize| orgcst::TextSize::from(u32::try_from(n).unwrap_or(u32::MAX));
        let edits = orgcst::EditSet::single(
            &text,
            orgcst::TextRange::new(ts(a.start), ts(b.subtree_end)),
            swapped,
        )
        .expect("sibling spans are inside the buffer by construction");
        let edited = orgpaper_core::ops::Edited::from_hops(&text, vec![edits]);
        // Keep the caret inside the moved subtree (shift by span delta).
        let caret = self.buffer.cursor();
        let (s, e) = (entry.start, entry.subtree_end);
        let new_caret = if down {
            let other = &entries[other_idx];
            caret + (other.subtree_end - other.start)
        } else {
            let other = &entries[other_idx];
            caret.saturating_sub(other.subtree_end - other.start)
        };
        let _ = (s, e);
        self.apply_core_edited(edited, cx);
        self.buffer.collapse(new_caret.min(self.buffer.len()));
        self.shape_cache.clear();
        cx.notify();
    }

    /// org-footnote-new (simple form): insert `[fn:1]` at point and
    /// its definition at the end of the buffer, caret in the definition.
    pub fn insert_footnote(&mut self, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        self.buffer
            .replace_range(caret, caret, "[fn:1] ", Group::New);
        let mut tail = String::new();
        if !self.buffer.snapshot().ends_with('\n') {
            tail.push('\n');
        }
        tail.push_str("\n[fn:1] ");
        let at = self.buffer.len();
        self.buffer.replace_range(at, at, &tail, Group::New);
        self.buffer.collapse(self.buffer.len());
        self.after_text_change(cx);
    }

    /// Alt+RET (`org-meta-return` on a list item): start the next item
    /// at the caret, using the enclosing item when the caret is on a
    /// continuation line. Returns `false` outside lists.
    pub fn insert_next_list_item(&mut self, cx: &mut Context<Self>) -> bool {
        let caret = self.buffer.cursor();
        let text = self.buffer.snapshot();
        let Some(info) = list_item_at(&text, caret).or_else(|| list_parent_item(&text, caret))
        else {
            return false;
        };
        let insert = info.next_item_prefix();
        self.table_nav = None;
        self.buffer.insert_at_cursor(&insert, Group::New);
        self.after_text_change(cx);
        true
    }

    /// Ctrl+RET (`org-insert-heading-respect-content`): insert a new
    /// heading with the current entry's level at the end of its
    /// subtree — after the whole body, before the next heading (or at
    /// the end of the buffer when there is none).
    pub fn insert_heading_after_subtree(&mut self, cx: &mut Context<Self>) {
        self.ensure_decorations();
        let caret = self.buffer.cursor();
        let (insert_at, insert) =
            heading_insert_after_subtree(&self.buffer.snapshot(), &self.core_cfg, caret);
        self.table_nav = None;
        self.buffer
            .replace_range(insert_at, insert_at, &insert, Group::New);
        // Caret after `*…* `, before the trailing newline (if any).
        let caret_at = insert_at + insert.len() - usize::from(insert.ends_with('\n'));
        self.buffer.collapse(caret_at);
        self.after_text_change(cx);
    }
}
