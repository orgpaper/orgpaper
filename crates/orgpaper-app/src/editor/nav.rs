use super::*;

// Count graphemes from `line_start` to `pos` in `text`.
fn graphemes_between(text: &str, line_start: usize, pos: usize) -> usize {
    text.get(line_start..pos.min(text.len()))
        .unwrap_or("")
        .graphemes(true)
        .count()
}

/// Advance `n` graphemes from `line_start` in `text`, returning the byte
/// offset after those graphemes (start of the (n+1)th grapheme, or end of
/// line when `n` equals or exceeds the grapheme count).
fn advance_graphemes(text: &str, line_start: usize, n: usize) -> usize {
    let slice = text.get(line_start..).unwrap_or("");
    slice
        .grapheme_indices(true)
        .nth(n)
        .map(|(i, _)| line_start + i)
        .unwrap_or(line_start + slice.len())
}

impl EditorView {
    // -- movement ---------------------------------------------------------------

    pub(super) fn move_left(&mut self, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.goal_column = None;
        self.yank_span = None;
        self.ensure_decorations();
        if self.buffer.anchor != self.buffer.head {
            let (s, _) = self.buffer.selection_range();
            let s = self.snap_backward(s);
            self.buffer.collapse(s);
        } else {
            let prev = self.buffer.prev_grapheme_boundary(self.buffer.head);
            let prev = self.snap_backward(prev);
            self.buffer.collapse(prev);
        }
        cx.notify();
    }

    pub(super) fn move_right(&mut self, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.goal_column = None;
        self.yank_span = None;
        self.ensure_decorations();
        if self.buffer.anchor != self.buffer.head {
            let (_, e) = self.buffer.selection_range();
            let e = self.snap_forward(e);
            self.buffer.collapse(e);
        } else {
            let next = self.buffer.next_grapheme_boundary(self.buffer.head);
            // Step out of a folded range instead of into its hidden
            // text: from the header end Right lands on the first
            // visible line after the fold.
            let next = self.snap_forward(next);
            self.buffer.collapse(next);
        }
        cx.notify();
    }

    pub(super) fn select_left(&mut self, cx: &mut Context<Self>) {
        self.ensure_decorations();
        let prev = self.buffer.prev_grapheme_boundary(self.buffer.head);
        self.buffer.head = self.snap_backward(prev);
        cx.notify();
    }

    pub(super) fn select_right(&mut self, cx: &mut Context<Self>) {
        self.ensure_decorations();
        let next = self.buffer.next_grapheme_boundary(self.buffer.head);
        self.buffer.head = self.snap_forward(next);
        cx.notify();
    }

    pub(super) fn move_vertical(
        &mut self,
        dir: i32,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.yank_span = None;
        self.ensure_decorations();
        let caret = self.buffer.cursor();
        let Some(cache) = self.last_layout.clone() else {
            return;
        };
        // Current visual position (content coordinates).
        let mut cur_pos: Option<(f32, f32, f32)> = None; // (x, y, line_height)
        // Last visible entry entirely before the caret: the seed
        // for recovering when the caret sits inside folded text
        // (no entry contains it, so Up/Down used to dead-end).
        let mut prev_pos: Option<(f32, f32, f32)> = None;
        for (ei, entry) in cache.entries.iter().enumerate() {
            let top = cache.y_tops[ei];
            match entry {
                LayoutEntry::Text(t) if caret >= t.src_start && caret <= t.src_end => {
                    let (_row, x, y_local) = t.position_for_src(caret);
                    let (x, y) = (x, top + y_local);
                    cur_pos = Some((x, y, t.line_height));
                    break;
                }
                LayoutEntry::Text(t2) => {
                    if t2.src_end < caret {
                        let (_row, x, y_local) = t2.position_for_src(t2.src_end);
                        prev_pos = Some((x, top + y_local, t2.line_height));
                    }
                    continue;
                }
                LayoutEntry::Table(tv) => {
                    let (s0, mut e0) = entry.src_range();
                    // Exclude the trailing newline after the last row:
                    // the line below the table is not inside it.
                    if e0 > s0 && self.buffer.snapshot().as_bytes().get(e0 - 1) == Some(&b'\n') {
                        e0 -= 1;
                    }
                    if caret >= s0 && caret <= e0 {
                        cur_pos = self
                            .table_visual_pos(&cache, tv.table_start, caret, window)
                            .map(|(x, y)| (x, y, 30.0))
                            .or(Some((0.0, top + 14.0, 28.0)));
                        break;
                    } else if caret > e0 {
                        prev_pos = Some((0.0, top + 14.0, 28.0));
                    }
                }
                LayoutEntry::Image { .. } => {
                    let (s0, e0) = entry.src_range();
                    if caret >= s0 && caret <= e0 {
                        cur_pos = Some((0.0, top + 14.0, 28.0));
                        break;
                    } else if caret > e0 {
                        prev_pos = Some((0.0, top + 14.0, 28.0));
                    }
                }
                // The parked caret (directive line end) matches the
                // directive's Text entry first; the block entry never
                // seeds vertical motion.
                LayoutEntry::Transclude(_) => {}
            }
        }
        // Caret inside folded text matches no entry: seed from the
        // nearest preceding visible entry so vertical motion
        // still moves (down lands past the fold, up above it).
        let Some((cur_x, y, step)) = cur_pos.or(prev_pos) else {
            return;
        };
        let x = self.goal_x.unwrap_or(cur_x);
        self.goal_x = Some(x);
        if self.goal_column.is_none() {
            let line_start = self.buffer.line_start_of(caret);
            self.goal_column = Some(graphemes_between(
                &self.buffer.snapshot(),
                line_start,
                caret,
            ));
        }
        let target_y = y + dir as f32 * step;
        // Hard clamps: above the first line -> buffer start; below the
        // last line -> buffer end.
        let first_top = cache.y_tops.first().copied().unwrap_or(0.0);
        let last_bottom = cache
            .entries
            .last()
            .map(|e| cache.y_tops.last().copied().unwrap_or(0.0) + e.height(28.0))
            .unwrap_or(0.0);
        if target_y < first_top {
            let off = 0usize;
            if extend {
                self.buffer.set_head(off);
            } else {
                self.buffer.collapse(off);
            }
            cx.notify();
            return;
        }
        if target_y >= last_bottom {
            // End of the last *visible* entry, snapped out of any
            // trailing fold (raw buffer end may be folded away).
            let last_end = cache.entries.last().map(|e| e.src_range().1).unwrap_or(0);
            let off = self.snap_forward(self.buffer.clamp_boundary(last_end));
            if extend {
                self.buffer.set_head(off);
            } else {
                self.buffer.collapse(off);
            }
            cx.notify();
            return;
        }
        // Find target entry by physical line order (Emacs C-p/C-n): the
        // entry containing the caret, then offset by dir. The y-mapping
        // below is only used to pick the x position within the target
        // line — it must not decide *which* line we land on, because
        // overlapping visual ranges would skip lines.
        let current_entry_idx = cache
            .entries
            .iter()
            .position(|e| {
                let (s, e_end) = e.src_range();
                caret >= s && caret <= e_end
            })
            .unwrap_or(cache.entries.len().saturating_sub(1));
        let mut target_entry = if dir < 0 {
            current_entry_idx.saturating_sub(1)
        } else {
            (current_entry_idx + 1).min(cache.entries.len().saturating_sub(1))
        };
        // Stepping onto a transclude block: the caret never enters
        // it — skip its display lines entirely (down lands on the
        // next real line after the directive, up on the directive
        // line itself). Navigation never edits the buffer.
        while matches!(
            cache.entries.get(target_entry),
            Some(LayoutEntry::Transclude(_))
        ) {
            if dir > 0 {
                if target_entry + 1 >= cache.entries.len() {
                    // The block is the last entry (directive at
                    // EOF): there is no real line below, so the
                    // motion ends at the buffer end.
                    let off = self.snap_forward(self.buffer.len());
                    if extend {
                        self.buffer.set_head(off);
                    } else {
                        self.buffer.collapse(off);
                    }
                    cx.notify();
                    return;
                }
                target_entry += 1;
            } else {
                target_entry = target_entry.saturating_sub(1);
            }
        }
        let top = cache.y_tops.get(target_entry).copied().unwrap_or(0.0);
        let mut new_offset = match cache.entries.get(target_entry) {
            Some(LayoutEntry::Text(t)) => {
                let mut off = t.src_for_position(x, (target_y - top).max(0.0));
                if off == caret {
                    // Safety net: the inverse mapping landed back
                    // on the caret (float row boundary, or a
                    // display plateau over hidden markers/chips).
                    // Walk grapheme by grapheme until the visual
                    // row actually changes, so Down/C-n always
                    // makes progress inside the buffer.
                    let cur_row = t.position_for_src(caret).0;
                    let mut o = caret;
                    loop {
                        let next = if dir > 0 {
                            self.buffer.next_grapheme_boundary(o)
                        } else {
                            self.buffer.prev_grapheme_boundary(o)
                        };
                        if next == o || next < t.src_start || next > t.src_end {
                            break;
                        }
                        o = next;
                        if t.position_for_src(o).0 != cur_row {
                            off = o;
                            break;
                        }
                    }
                }
                off
            }
            Some(LayoutEntry::Table(tv)) => {
                // Land in the cell nearest the goal point (entering the
                // widget from the line above/below), preserving the
                // intra-cell offset when possible.
                let mut chosen: Option<(usize, usize, f32, f32, f32, (usize, usize))> = None;
                let mut best = f32::MAX;
                for c in cache
                    .cells
                    .iter()
                    .filter(|c| c.table_start == tv.table_start)
                {
                    let dy = if target_y < c.y {
                        c.y - target_y
                    } else if target_y >= c.y + c.h {
                        target_y - (c.y + c.h)
                    } else {
                        0.0
                    };
                    let dx = if x < c.x {
                        c.x - x
                    } else if x >= c.x + c.w {
                        x - (c.x + c.w)
                    } else {
                        0.0
                    };
                    let score = dy * 1000.0 + dx;
                    if score < best {
                        best = score;
                        chosen = Some((
                            c.addr_row,
                            c.col,
                            c.x,
                            c.y,
                            c.w,
                            (c.cell_src_start, c.cell_src_end),
                        ));
                    }
                }
                match chosen {
                    Some((_row, _col, cx0, _cy0, _cw, (crs, cre))) => {
                        let raw = self.buffer.slice_to_string(crs..cre);
                        let run = TextRun {
                            len: raw.len(),
                            font: font(crate::theme::DOC_FONT, FontWeight::NORMAL),
                            color: self.theme.ink,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped = window.text_system().shape_line(
                            SharedString::from(raw.to_string()),
                            px(14.5),
                            &[run],
                            None,
                        );
                        let local_x = (x - cx0 - 8.0).max(0.0);
                        let local = shaped.closest_index_for_x(px(local_x)).min(cre - crs);
                        crs + local
                    }
                    None => tv.grid.rows.first().map(|r| r.range.0).unwrap_or(caret),
                }
            }
            Some(entry) => entry.src_range().0,
            None => caret,
        };
        // Landing in the blank-line gap below the target entry: the
        // empty separator line between blocks has no layout entry of
        // its own, so the y-target falls between entries and the
        // inverse mapping clamps to the entry's last line, skipping
        // the blank line entirely (Up from a heading jumped over it
        // to the line above). Stop on the blank line instead: the
        // target entry's end offset is the start of the following
        // line, which is empty exactly in the separator case.
        if let Some(entry) = cache.entries.get(target_entry) {
            if target_y >= top + entry.height(28.0) {
                let end = entry.src_range().1.min(self.buffer.len());
                let on_empty_line = end == self.buffer.len()
                    || self.buffer.slice_to_string(end..).starts_with('\n');
                if on_empty_line && end != caret {
                    new_offset = end;
                }
            }
        }
        // Stall net: the inverse mapping (and the in-entry walk
        // above) can still return the caret itself at an entry
        // boundary — e.g. starting from the blank-line stop, where
        // the entry above owns the offset. Step one grapheme in the
        // move direction (snapped out of folds) so vertical motion
        // always progresses inside the buffer.
        if new_offset == caret {
            let stepped = if dir > 0 {
                self.buffer.next_grapheme_boundary(caret)
            } else {
                self.buffer.prev_grapheme_boundary(caret)
            };
            let snapped = if dir > 0 {
                self.snap_forward(stepped)
            } else {
                self.snap_backward(stepped)
            };
            if snapped != caret {
                new_offset = snapped;
            }
        }
        // Emacs goal column: clamp the mapped offset to the target
        // line length at the remembered symbolic column. This keeps
        // consecutive Up/Down on one visual column and prevents the
        // cursor from drifting left when crossing short/empty lines
        // (the blank separator between preamble keywords and the first
        // heading has no layout entry, so the y-mapping can land past
        // it).
        //
        // target_line is computed from target_entry's own source range
        // (not from the possibly-modified new_offset), so it always
        // corresponds to the entry we're moving to.
        let entry_range = cache.entries.get(target_entry).map(|e| e.src_range());
        let target_line_start = entry_range
            .map(|(s, _)| self.buffer.line_start_of(s))
            .unwrap_or_else(|| self.buffer.line_start_of(new_offset));
        let target_line_end = self
            .buffer
            .slice_to_string(target_line_start..)
            .find('\n')
            .map(|i| target_line_start + i)
            .unwrap_or(self.buffer.len());
        // Goal column is a grapheme count from line start, not a byte offset.
        // This keeps consecutive Up/Down on one visual column even when
        // crossing lines with multi-byte (e.g. Cyrillic) characters: column 1
        // after `:` stays column 1 after `:` regardless of character width.
        let target_line_len_graphemes = self
            .buffer
            .slice_to_string(target_line_start..target_line_end)
            .graphemes(true)
            .count();
        // desired_col can equal grapheme count → end of line (Emacs: column N
        // means after N characters, so column == line length = end of line).
        let desired_col = self
            .goal_column
            .map(|g| g.min(target_line_len_graphemes))
            .unwrap_or(0);
        new_offset = advance_graphemes(&self.buffer.snapshot(), target_line_start, desired_col);
        if extend {
            self.buffer.set_head(new_offset);
        } else {
            self.buffer.collapse(new_offset);
        }
        cx.notify();
    }

    pub(super) fn scroll_by_lines(&mut self, lines: i32, cx: &mut Context<Self>) {
        self.scroll_y = (self.scroll_y + lines as f32 * 40.0).max(0.0);
        cx.notify();
    }

    pub(super) fn on_word_left(
        &mut self,
        _: &EditorWordLeft,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_extend(false, false, cx);
    }

    pub(super) fn on_word_right(
        &mut self,
        _: &EditorWordRight,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_extend(true, false, cx);
    }

    pub(super) fn on_select_word_left(
        &mut self,
        _: &EditorSelectWordLeft,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_extend(false, true, cx);
    }

    pub(super) fn on_select_word_right(
        &mut self,
        _: &EditorSelectWordRight,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_extend(true, true, cx);
    }

    pub(super) fn on_prev_paragraph(
        &mut self,
        _: &EditorPrevParagraph,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_paragraph(false, false, cx);
    }

    pub(super) fn on_next_paragraph(
        &mut self,
        _: &EditorNextParagraph,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_paragraph(true, false, cx);
    }

    pub(super) fn on_select_prev_paragraph(
        &mut self,
        _: &EditorSelectPrevParagraph,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_paragraph(false, true, cx);
    }

    pub(super) fn on_select_next_paragraph(
        &mut self,
        _: &EditorSelectNextParagraph,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_paragraph(true, true, cx);
    }

    pub(super) fn on_left(&mut self, _: &EditorLeft, _w: &mut Window, cx: &mut Context<Self>) {
        if self.mark_mode {
            self.yank_span = None;
            self.select_left(cx);
            return;
        }
        // An active selection (e.g. cell content selected by Tab)
        // collapses to its start first, like plain text.
        if self.buffer.anchor != self.buffer.head {
            self.move_left(cx);
            return;
        }
        // At the very start of a cell's text, Left crosses into the
        // previous cell (Word/Excel behavior); at the first cell
        // it leaves the widget to the end of the previous line.
        // (Source mode: plain text movement, no cell crossing.)
        let cell_at = if self.source_mode {
            None
        } else {
            self.table_cell_at_caret()
        };
        if let Some((ts, row, col, (rs, _re))) = cell_at {
            if self.buffer.cursor() == rs {
                if let Some((prow, pcol)) = self.table_neighbor(ts, row, col, false) {
                    if let Some((_, pre)) = self.table_cell_raw(ts, prow, pcol) {
                        self.buffer.collapse(pre);
                        self.table_nav = Some(TableNav {
                            table_start: ts,
                            row: prow,
                            col: pcol,
                        });
                        cx.notify();
                        return;
                    }
                }
                let off = if ts > 0 && self.buffer.snapshot().as_bytes().get(ts - 1) == Some(&b'\n')
                {
                    ts - 1
                } else {
                    ts
                };
                self.table_nav = None;
                self.buffer.collapse(off);
                cx.notify();
                return;
            }
        }
        if self.enter_table_step(false, cx) {
            return;
        }
        self.move_left(cx);
    }

    pub(super) fn on_right(&mut self, _: &EditorRight, _w: &mut Window, cx: &mut Context<Self>) {
        if self.mark_mode {
            self.yank_span = None;
            self.select_right(cx);
            return;
        }
        // An active selection collapses to its end first (plain
        // text semantics), instead of crossing out of the cell.
        if self.buffer.anchor != self.buffer.head {
            self.move_right(cx);
            return;
        }
        let cell_at = if self.source_mode {
            None
        } else {
            self.table_cell_at_caret()
        };
        if let Some((ts, row, col, (_rs, re))) = cell_at {
            if self.buffer.cursor() == re {
                if let Some((nrow, ncol)) = self.table_neighbor(ts, row, col, true) {
                    if let Some((nrs, _)) = self.table_cell_raw(ts, nrow, ncol) {
                        self.buffer.collapse(nrs);
                        self.table_nav = Some(TableNav {
                            table_start: ts,
                            row: nrow,
                            col: ncol,
                        });
                        cx.notify();
                        return;
                    }
                }
                // At the last cell's end: leave to the next line start.
                let off = self
                    .buffer
                    .slice_to_string(re..)
                    .find('\n')
                    .map(|i| re + i + 1)
                    .unwrap_or(self.buffer.len());
                self.table_nav = None;
                self.buffer.collapse(off);
                cx.notify();
                return;
            }
        }
        if self.enter_table_step(true, cx) {
            return;
        }
        self.move_right(cx);
    }

    pub(super) fn on_up(&mut self, _: &EditorUp, w: &mut Window, cx: &mut Context<Self>) {
        if self.mark_mode {
            self.yank_span = None;
            self.move_vertical(-1, true, w, cx);
            return;
        }
        if self.buffer.anchor == self.buffer.head && self.table_vertical(-1, cx) {
            return;
        }
        if self.buffer.anchor == self.buffer.head && self.enter_table_vertical(-1, cx) {
            return;
        }
        if self.buffer.cursor() == 0 {
            self.echo("Beginning of buffer", cx);
            cx.notify();
            return;
        }
        self.move_vertical(-1, false, w, cx);
    }

    pub(super) fn on_down(&mut self, _: &EditorDown, w: &mut Window, cx: &mut Context<Self>) {
        if self.mark_mode {
            self.yank_span = None;
            self.move_vertical(1, true, w, cx);
            return;
        }
        if self.buffer.anchor == self.buffer.head && self.table_vertical(1, cx) {
            return;
        }
        if self.buffer.anchor == self.buffer.head && self.enter_table_vertical(1, cx) {
            return;
        }
        if self.buffer.cursor() >= self.buffer.len() {
            self.echo("End of buffer", cx);
            cx.notify();
            return;
        }
        self.move_vertical(1, false, w, cx);
    }

    pub(super) fn on_select_left(
        &mut self,
        _: &EditorSelectLeft,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_left(cx);
    }

    pub(super) fn on_select_right(
        &mut self,
        _: &EditorSelectRight,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_right(cx);
    }

    pub(super) fn on_select_up(
        &mut self,
        _: &EditorSelectUp,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_vertical(-1, true, w, cx);
    }

    pub(super) fn on_select_down(
        &mut self,
        _: &EditorSelectDown,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_vertical(1, true, w, cx);
    }

    pub(super) fn on_home(&mut self, _: &EditorHome, _w: &mut Window, cx: &mut Context<Self>) {
        let col_start = match self.table_home_end_target(true) {
            Some(off) => off,
            None => self
                .buffer
                .slice_to_string(..self.buffer.head)
                .rfind('\n')
                .map(|i| i + 1)
                .unwrap_or(0),
        };
        if self.mark_mode {
            self.buffer.set_head(col_start);
        } else {
            self.buffer.collapse(col_start);
        }
        // C-a / Home explicitly moves to line start: reset goal column
        // so subsequent Up/Down use column 0 (Emacs behavior).
        self.goal_x = None;
        self.goal_column = None;
        self.yank_span = None;
        cx.notify();
    }

    pub(super) fn on_end(&mut self, _: &EditorEnd, _w: &mut Window, cx: &mut Context<Self>) {
        let end = match self.table_home_end_target(false) {
            Some(off) => off,
            None => self
                .buffer
                .slice_to_string(self.buffer.head..)
                .find('\n')
                .map(|i| self.buffer.head + i)
                .unwrap_or(self.buffer.len()),
        };
        if self.mark_mode {
            self.buffer.set_head(end);
        } else {
            self.buffer.collapse(end);
        }
        // C-e / End explicitly moves to line end: reset goal column
        // so subsequent Up/Down use the end column.
        self.goal_x = None;
        self.goal_column = None;
        self.yank_span = None;
        cx.notify();
    }

    pub(super) fn on_select_all(
        &mut self,
        _: &EditorSelectAll,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_virtual();
        self.buffer.anchor = 0;
        self.buffer.head = self.buffer.len();
        cx.notify();
    }

    // -- Emacs command surface (called from the workspace interceptor) -------

    pub fn cmd_left(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_left(&EditorLeft, w, cx);
    }

    pub fn cmd_right(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_right(&EditorRight, w, cx);
    }

    pub fn cmd_up(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_up(&EditorUp, w, cx);
    }

    pub fn cmd_down(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_down(&EditorDown, w, cx);
    }

    pub fn cmd_home(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_home(&EditorHome, w, cx);
    }

    pub fn cmd_end(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_end(&EditorEnd, w, cx);
    }

    pub fn cmd_delete_forward(&mut self, cx: &mut Context<Self>) {
        self.buffer.delete_forward();
        self.mark_mode = false;
        self.last_was_kill = false;
        self.yank_span = None;
        self.after_text_change(cx);
    }

    /// M-</M->: jump to buffer start/end (extending the region in mark mode).
    pub fn move_to_buffer_start(&mut self, cx: &mut Context<Self>) {
        self.clear_virtual();
        if self.mark_mode {
            self.buffer.set_head(0);
        } else {
            self.buffer.collapse(0);
        }
        self.yank_span = None;
        cx.notify();
    }

    pub fn move_to_buffer_end(&mut self, cx: &mut Context<Self>) {
        self.ensure_decorations();
        self.clear_virtual();
        let end = self.snap_forward(self.buffer.len());
        if self.mark_mode {
            self.buffer.set_head(end);
        } else {
            self.buffer.collapse(end);
        }
        self.yank_span = None;
        cx.notify();
    }

    pub fn cmd_page_down(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_page_down(&EditorPageDown, w, cx);
    }

    pub fn cmd_page_up(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_page_up(&EditorPageUp, w, cx);
    }

    pub fn mark_active(&self) -> bool {
        self.mark_mode
    }

    /// C-Space: set the mark at the caret; movement extends the region.
    pub fn set_mark(&mut self, cx: &mut Context<Self>) {
        self.clear_virtual();
        self.buffer.anchor = self.buffer.cursor();
        self.mark_mode = true;
        self.yank_span = None;
        cx.notify();
    }

    /// Clear mark mode, collapsing the selection to the caret.
    pub fn clear_mark(&mut self, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        self.mark_mode = false;
        self.clear_virtual();
        self.buffer.collapse(caret);
        cx.notify();
    }

    pub fn select_all_cmd(&mut self, cx: &mut Context<Self>) {
        self.mark_mode = false;
        self.clear_virtual();
        self.buffer.anchor = 0;
        self.buffer.head = self.buffer.len();
        cx.notify();
    }

    /// C-x C-x: exchange point and mark.
    pub fn exchange_mark(&mut self, cx: &mut Context<Self>) {
        self.clear_virtual();
        std::mem::swap(&mut self.buffer.anchor, &mut self.buffer.head);
        self.mark_mode = true;
        cx.notify();
    }

    /// Set a search selection (anchor at one end, point at the other).
    /// Unfold every folded range covering `offset` (search jumps
    /// and link follows must land on a visible line, not inside a
    /// folded subtree/drawer/block).
    pub fn reveal_offset(&mut self, offset: usize) {
        self.ensure_decorations();
        self.clear_virtual();
        let Some(dec) = self.decorations.clone() else {
            return;
        };
        let mut changed = false;
        for f in &dec.folds {
            if offset >= f.start && offset < f.end && self.folds.remove(&f.key) {
                changed = true;
            }
        }
        if changed {
            self.shape_cache.clear();
        }
    }

    pub fn set_search_selection(&mut self, a: usize, b: usize, point_at_end: bool) {
        self.reveal_offset(a);
        let (anchor, head) = if point_at_end { (a, b) } else { (b, a) };
        self.buffer.set_selection(anchor, head);
        self.mark_mode = false;
        self.yank_span = None;
    }

    pub fn move_word(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.move_word_extend(forward, false, cx);
    }

    /// Word motion (M-f/M-b, Ctrl+Left/Right); `extend` (Ctrl+Shift)
    /// keeps the anchor and moves the head, like mark mode.
    pub fn move_word_extend(&mut self, forward: bool, extend: bool, cx: &mut Context<Self>) {
        self.ensure_decorations();
        let caret = self.buffer.cursor();
        let target = if forward {
            let t = word_forward_pos(&self.buffer.snapshot(), caret);
            self.snap_forward(t)
        } else {
            let t = word_backward_pos(&self.buffer.snapshot(), caret);
            self.snap_backward(t)
        };
        if extend || self.mark_mode {
            self.buffer.set_head(target);
        } else {
            self.buffer.collapse(target);
        }
        self.last_was_kill = false;
        self.yank_span = None;
        cx.notify();
    }

    /// Paragraph motion (Ctrl+Up/Down): to the start of the previous
    /// paragraph (or of the current paragraph when already past its
    /// start), resp. to the start of the next paragraph. Paragraphs
    /// are separated by blank lines. `extend` keeps the anchor.
    pub fn move_paragraph(&mut self, forward: bool, extend: bool, cx: &mut Context<Self>) {
        // Paragraph motion leaves a transclude block: the caret parks
        // at the directive line and the jump runs from there.
        if self.vcaret.is_some() || self.vanchor.is_some() {
            self.clear_virtual();
        }
        // Inside a live table cell, vertical widget motion wins
        // (same column, adjacent row) over raw paragraph jumps.
        if !extend
            && !self.mark_mode
            && self.buffer.anchor == self.buffer.head
            && self.table_vertical(if forward { 1 } else { -1 }, cx)
        {
            return;
        }
        self.ensure_decorations();
        let caret = self.buffer.cursor();
        let target = if forward {
            let t = next_paragraph_pos(&self.buffer.snapshot(), caret);
            self.snap_forward(t)
        } else {
            let t = prev_paragraph_pos(&self.buffer.snapshot(), caret);
            self.snap_backward(t)
        };
        if extend || self.mark_mode {
            self.buffer.set_head(target);
        } else {
            self.buffer.collapse(target);
        }
        self.table_nav = None;
        self.last_was_kill = false;
        self.yank_span = None;
        cx.notify();
    }

    /// Ask for the caret to be centered after the next paint
    /// (the paint's fresh layout is what `center_caret` needs).
    pub fn center_caret_deferred(&mut self, cx: &mut Context<Self>) {
        self.pending_center_caret = true;
        cx.notify();
    }

    /// C-l: center the caret line in the viewport.
    pub fn center_caret(&mut self, cx: &mut Context<Self>) {
        let Some(cache) = self.last_layout.clone() else {
            return;
        };
        let bh = f32::from(cache.bounds.bottom() - cache.bounds.top());
        let caret = self.buffer.cursor();
        let mut caret_y: Option<f32> = None;
        for (ei, entry) in cache.entries.iter().enumerate() {
            let top = cache.y_tops[ei];
            match entry {
                LayoutEntry::Text(t) if caret >= t.src_start && caret <= t.src_end => {
                    let disp = src_to_disp(t, caret);
                    caret_y = Some(top + t.position_for_disp(disp).2);
                    break;
                }
                LayoutEntry::Table(tv) => {
                    let mut acc = top;
                    for row in &tv.grid.rows {
                        let rh = if row.rule { 12.0 } else { 30.0 };
                        if caret >= row.range.0 && caret <= row.range.1 {
                            caret_y = Some(acc);
                            break;
                        }
                        acc += rh;
                    }
                    if caret_y.is_some() {
                        break;
                    }
                }
                _ => continue,
            }
        }
        if let Some(cy) = caret_y {
            self.scroll_y = (cy - bh / 2.0).max(0.0);
        }
        cx.notify();
    }

    pub(super) fn on_paste(&mut self, _: &EditorPaste, _w: &mut Window, cx: &mut Context<Self>) {
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        if let Some(item) = cx.read_from_clipboard() {
            if let Some(s) = item.text() {
                self.buffer.insert_at_cursor(&s, Group::New);
                self.after_text_change(cx);
            }
        }
    }

    pub(super) fn on_copy(&mut self, _: &EditorCopy, _w: &mut Window, cx: &mut Context<Self>) {
        // An active selection touching transclude blocks copies the
        // display text (virtual lines join with newlines).
        if self.vselect
            && let Some(text) = self.virtual_selection_text()
        {
            if !text.is_empty() {
                set_clipboard(cx, &text);
            }
            return;
        }
        let (a, b) = self.buffer.selection_range();
        if a < b {
            let copied = self.buffer.slice_to_string(a..b);
            set_clipboard(cx, &copied);
        }
    }

    pub(super) fn on_cut(&mut self, _: &EditorCut, w: &mut Window, cx: &mut Context<Self>) {
        self.on_copy(&EditorCopy, w, cx);
        // Transclude content is display-only: a cut over it copies but
        // deletes nothing (the real selection is empty while a virtual
        // one is active).
        if self.buffer.delete_selection(Group::New) {
            self.arm_goggle();
            self.after_text_change(cx);
        }
    }

    pub(super) fn on_undo(&mut self, _: &EditorUndo, _w: &mut Window, cx: &mut Context<Self>) {
        self.do_undo(cx);
    }

    pub(super) fn on_redo(&mut self, _: &EditorRedo, _w: &mut Window, cx: &mut Context<Self>) {
        self.do_redo(cx);
    }

    pub(super) fn on_page_up(&mut self, _: &EditorPageUp, w: &mut Window, cx: &mut Context<Self>) {
        // Emacs C-v/M-v: scroll a page AND move point with it. A
        // virtual caret leaves the block first (the jump runs from the
        // parked directive line).
        self.clear_virtual();
        self.scroll_by_lines(-10, cx);
        for _ in 0..10 {
            self.move_vertical(-1, false, w, cx);
        }
    }

    pub(super) fn on_newline(
        &mut self,
        _: &EditorNewline,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.newline_impl(cx);
    }

    /// Plain RET in a list continues the item on an indented line (Org
    /// `org-return` paragraph continuation). On an empty item or an
    /// empty continuation line, RET drops back one list level (the
    /// bullet is removed / the line dedents). Starting the next item
    /// is Alt+RET
    /// ([`Self::insert_next_list_item`]); Shift+RET is a plain newline.
    pub(super) fn newline_impl(&mut self, cx: &mut Context<Self>) {
        // RET on a footnote reference jumps to its definition (and
        // on a definition label back to the first reference), like
        // clicking it. Everywhere else RET keeps its editing meaning.
        if let Some(t) = self.footnote_target_at_caret() {
            let t = self.buffer.clamp_boundary(t.min(self.buffer.len()));
            self.buffer.collapse(t);
            cx.notify();
            return;
        }
        let caret = self.buffer.cursor();
        let text = self.buffer.snapshot();
        let sel = self.buffer.selection_range();
        match newline_replacement(&text, caret, sel) {
            // RET in a list: continue the item, or end (a level of)
            // the list on an empty item/continuation — see
            // `newline_replacement`.
            Some((start, end, replacement)) => {
                self.buffer
                    .replace_range(start, end, &replacement, Group::New);
            }
            None => {
                self.buffer.insert_at_cursor("\n", Group::New);
            }
        }
        self.after_text_change(cx);
    }

    pub(super) fn on_page_down(
        &mut self,
        _: &EditorPageDown,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_virtual();
        self.scroll_by_lines(10, cx);
        for _ in 0..10 {
            self.move_vertical(1, false, w, cx);
        }
    }
}
