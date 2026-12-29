use super::*;

impl EditorView {
    // -- mouse ----------------------------------------------------------------------

    pub(super) fn offset_for_point(
        &self,
        pos: Point<Pixels>,
        window: &mut Window,
    ) -> Option<usize> {
        let cache = self.last_layout.as_ref()?;
        let cx_rel = f32::from(pos.x) - f32::from(cache.bounds.left()) - cache.content_x;
        let cy = f32::from(pos.y) - f32::from(cache.bounds.top()) + self.scroll_y;
        // Above the first line: buffer start (not end!).
        if let Some(first_top) = cache.y_tops.first() {
            if cy < *first_top {
                return Some(0);
            }
        }
        // Find entry by y.
        for (ei, entry) in cache.entries.iter().enumerate() {
            let top = cache.y_tops[ei];
            let h = entry.height(28.0);
            if cy >= top && cy < top + h {
                return match entry {
                    LayoutEntry::Text(t) => {
                        let y_in_line = cy - top;
                        Some(crate::buffer::clamp_boundary(
                            &self.buffer.snapshot(),
                            t.src_for_position(cx_rel, y_in_line),
                        ))
                    }
                    LayoutEntry::Table(tv) => {
                        let col = tv
                            .col_x
                            .iter()
                            .rposition(|x| cx_rel >= *x)
                            .unwrap_or(0)
                            .min(tv.col_widths.len().saturating_sub(1));
                        let grid_row_y = cy - top;
                        // The header row paints left-aligned
                        // regardless of the column alignment.
                        let header_addr = tv.header_addr;
                        let mut acc = 0.0f32;
                        for (ri, row) in tv.grid.rows.iter().enumerate() {
                            let rh = tv.row_heights.get(ri).copied().unwrap_or(if row.rule {
                                12.0
                            } else {
                                30.0
                            });
                            if grid_row_y >= acc && grid_row_y < acc + rh {
                                if row.rule {
                                    // Click on a rule row: land in the
                                    // nearest data cell, never on a pipe.
                                    let target =
                                        tv.grid.rows.iter().skip(ri + 1).find(|r| !r.rule).or_else(
                                            || tv.grid.rows.iter().take(ri).rev().find(|r| !r.rule),
                                        );
                                    if let Some(trow) = target {
                                        if let Some(ranges) = tv
                                            .cell_ranges
                                            .get(trow.addr_row)
                                            .and_then(|v| v.as_ref())
                                        {
                                            if let Some((rs, _)) =
                                                ranges.get(col.min(ranges.len().saturating_sub(1)))
                                            {
                                                return Some(crate::buffer::clamp_boundary(
                                                    &self.buffer.snapshot(),
                                                    *rs,
                                                ));
                                            }
                                        }
                                    }
                                    return Some(row.range.0);
                                }
                                let raw_range = tv
                                    .cell_ranges
                                    .get(row.addr_row)
                                    .and_then(|v| v.as_ref())
                                    .and_then(|ranges| {
                                        ranges.get(col.min(ranges.len().saturating_sub(1)))
                                    })
                                    .copied();
                                if let Some((rs, re)) = raw_range {
                                    // Clicking the currently active
                                    // cell: it paints its RAW text
                                    // (markers visible), so map the
                                    // click through the raw range
                                    // exactly like the paint does —
                                    // mapping through the marker-free
                                    // visible text would shift the
                                    // caret by the marker widths.
                                    {
                                        let text = self.buffer.snapshot();
                                        let s0 = text[..rs].rfind('|').map(|i| i + 1).unwrap_or(rs);
                                        let e0 = text[re..].find('|').map(|i| re + i).unwrap_or(re);
                                        let caret_now = self.buffer.cursor();
                                        if caret_now >= s0 && caret_now <= e0 {
                                            // Same display range the
                                            // active cell paints
                                            // (`active_cell_range`):
                                            // trimmed content, so a
                                            // click maps through the
                                            // text as laid out.
                                            let (ds, de) = active_cell_range(
                                                &text,
                                                (s0, e0),
                                                (rs, re),
                                                rs,
                                                (rs, rs),
                                            );
                                            let raw_owned = shape_safe(&text[ds..de]);
                                            let cap = tv.col_cap_chars(col);
                                            let local_x = (cx_rel - tv.col_x[col] - 8.0).max(0.0);
                                            if UnicodeWidthStr::width(raw_owned.as_str()) > cap {
                                                let ranges = wrap_cell_ranges(&raw_owned, cap);
                                                let y_in_row = grid_row_y - acc;
                                                let li = (((y_in_row - 7.0) / 19.0).floor() as i64)
                                                    .clamp(0, ranges.len().saturating_sub(1) as i64)
                                                    as usize;
                                                let (ls, le) = ranges[li];
                                                let shaped = window.text_system().shape_line(
                                                    SharedString::from(
                                                        raw_owned[ls..le].to_string(),
                                                    ),
                                                    px(14.5),
                                                    &[TextRun {
                                                        len: le - ls,
                                                        font: font(
                                                            crate::theme::DOC_FONT,
                                                            FontWeight::NORMAL,
                                                        ),
                                                        color: self.theme.ink,
                                                        background_color: None,
                                                        underline: None,
                                                        strikethrough: None,
                                                    }],
                                                    None,
                                                );
                                                let local = shaped
                                                    .closest_index_for_x(px(local_x))
                                                    .min(le - ls);
                                                return Some(crate::buffer::clamp_boundary(
                                                    &self.buffer.snapshot(),
                                                    ds + ls + local,
                                                ));
                                            }
                                            let shaped = window.text_system().shape_line(
                                                SharedString::from(raw_owned.clone()),
                                                px(14.5),
                                                &[TextRun {
                                                    len: raw_owned.len(),
                                                    font: font(
                                                        crate::theme::DOC_FONT,
                                                        FontWeight::NORMAL,
                                                    ),
                                                    color: self.theme.ink,
                                                    background_color: None,
                                                    underline: None,
                                                    strikethrough: None,
                                                }],
                                                None,
                                            );
                                            let local = shaped
                                                .closest_index_for_x(px(local_x))
                                                .min(de - ds);
                                            return Some(crate::buffer::clamp_boundary(
                                                &self.buffer.snapshot(),
                                                ds + local,
                                            ));
                                        }
                                    }
                                    // Map through the visible text
                                    // (markup markers hidden, as
                                    // painted) and the visual line
                                    // under the click.
                                    let cell_text = row
                                        .cells
                                        .get(col)
                                        .cloned()
                                        .unwrap_or_else(|| self.buffer.slice_to_string(rs..re));
                                    let (segs, _) = cell_styled_segments(
                                        &self.buffer.snapshot(),
                                        Some((rs, re)),
                                        &cell_text,
                                        &tv.markups,
                                        &tv.links,
                                    );
                                    let visible: String =
                                        segs.iter().map(|s| s.text.as_str()).collect();
                                    let cap = tv.col_cap_chars(col);
                                    let ranges = wrap_cell_ranges(&visible, cap);
                                    let li = if UnicodeWidthStr::width(visible.as_str()) > cap {
                                        let y_in_row = grid_row_y - acc;
                                        (((y_in_row - 7.0) / 19.0).floor() as i64)
                                            .clamp(0, ranges.len().saturating_sub(1) as i64)
                                            as usize
                                    } else {
                                        0
                                    };
                                    let (ls, le) = ranges[li];
                                    let runs = cell_line_runs(
                                        &visible,
                                        &segs,
                                        ls,
                                        le,
                                        &self.theme,
                                        self.source_mode,
                                    );
                                    let shaped = window.text_system().shape_line(
                                        SharedString::from(visible[ls..le].to_string()),
                                        px(14.5),
                                        &runs,
                                        None,
                                    );
                                    let tw = f32::from(shaped.width());
                                    let cw = tv.col_widths.get(col).copied().unwrap_or(48.0);
                                    let align = if Some(row.addr_row) == header_addr {
                                        ColAlign::Left
                                    } else {
                                        tv.aligns.get(col).copied().unwrap_or(ColAlign::Left)
                                    };
                                    // The active cell paints raw text
                                    // from the left padding; inactive
                                    // cells follow column alignment.
                                    let caret = self.buffer.cursor();
                                    let tx_rel = if caret >= rs && caret <= re {
                                        8.0
                                    } else {
                                        match align {
                                            ColAlign::Right => cw - 8.0 - tw,
                                            ColAlign::Center => ((cw - tw) / 2.0).max(8.0),
                                            ColAlign::Left => 8.0,
                                        }
                                    };
                                    let local_x = (cx_rel - tv.col_x[col] - tx_rel).max(0.0);
                                    let local = shaped.closest_index_for_x(px(local_x));
                                    let src =
                                        cell_visible_to_src(&segs, ls + local).min(re).max(rs);
                                    return Some(crate::buffer::clamp_boundary(
                                        &self.buffer.snapshot(),
                                        src,
                                    ));
                                }
                                return Some(row.range.0);
                            }
                            acc += rh;
                        }
                        // Below the last row: end of the last data cell.
                        tv.grid
                            .rows
                            .iter()
                            .rev()
                            .find(|r| !r.rule)
                            .and_then(|r| {
                                tv.cell_ranges
                                    .get(r.addr_row)
                                    .and_then(|v| v.as_ref())
                                    .and_then(|ranges| ranges.last())
                            })
                            .map(|(_, re)| self.buffer.clamp_boundary(*re))
                            .or_else(|| Some(tv.grid.rows.first().map(|r| r.range.0).unwrap_or(0)))
                    }
                    LayoutEntry::Image { src_line_start, .. } => Some(*src_line_start),
                    // Transclude content is not buffer text: clicks
                    // there go through `transclude_at` (virtual
                    // caret), never a buffer offset.
                    LayoutEntry::Transclude(_) => None,
                };
            }
        }
        // Below the end: end of buffer (snapped out of a trailing
        // fold whose last lines have no entries).
        Some(self.snap_forward(self.buffer.len()))
    }

    /// Virtual position under a point: (block index, line, grapheme
    /// column) inside a transclude block's display lines. Shaped
    /// entries only (off-screen placeholders carry no rows).
    pub(super) fn transclude_at(&self, pos: Point<Pixels>) -> Option<(usize, usize, usize)> {
        let cache = self.last_layout.as_ref()?;
        let cx_rel = f32::from(pos.x) - f32::from(cache.bounds.left()) - cache.content_x;
        let cy = f32::from(pos.y) - f32::from(cache.bounds.top()) + self.scroll_y;
        for (ei, entry) in cache.entries.iter().enumerate() {
            let LayoutEntry::Transclude(tv) = entry else {
                continue;
            };
            let top = cache.y_tops[ei];
            let h = tv.rows.len() as f32 * tv.line_height;
            if cy >= top && cy < top + h && !tv.rows.is_empty() {
                let ri = row_for_y_local(cy - top, tv.line_height, tv.rows.len());
                let row = &tv.rows[ri];
                let col = match &row.shaped {
                    Some(shaped) if cx_rel >= 0.0 => {
                        let text = self
                            .decorations
                            .as_ref()?
                            .transcludes
                            .get(tv.block_idx)?
                            .lines
                            .as_ref()?
                            .get(ri)
                            .map(|tl| tl.text.as_str())
                            .unwrap_or("");
                        let dbyte = shaped
                            .closest_index_for_x(px(cx_rel))
                            .min(crate::transclude::display_len(text));
                        col_for_display_byte(text, dbyte)
                    }
                    _ => 0,
                };
                return Some((tv.block_idx, ri, col));
            }
        }
        None
    }

    pub(super) fn fold_at(&self, pos: Point<Pixels>) -> Option<usize> {
        let cache = self.last_layout.as_ref()?;
        let cx_rel = f32::from(pos.x) - f32::from(cache.bounds.left()) - cache.content_x;
        let cy = f32::from(pos.y) - f32::from(cache.bounds.top()) + self.scroll_y;
        for f in &cache.fold_hits {
            if cx_rel >= f.x && cx_rel < f.x + f.w && cy >= f.y && cy < f.y + f.h {
                return Some(f.key);
            }
        }
        None
    }

    pub(super) fn widget_at(&self, pos: Point<Pixels>) -> Option<WidgetKind> {
        let cache = self.last_layout.as_ref()?;
        let cx_rel = f32::from(pos.x) - f32::from(cache.bounds.left()) - cache.content_x;
        let cy = f32::from(pos.y) - f32::from(cache.bounds.top()) + self.scroll_y;
        for w in &cache.widgets {
            if cx_rel >= w.x && cx_rel < w.x + w.w && cy >= w.y && cy < w.y + w.h {
                return Some(w.kind.clone());
            }
        }
        None
    }

    pub(super) fn cell_at(&self, pos: Point<Pixels>) -> Option<CellHit> {
        let cache = self.last_layout.as_ref()?;
        let cx_rel = f32::from(pos.x) - f32::from(cache.bounds.left()) - cache.content_x;
        let cy = f32::from(pos.y) - f32::from(cache.bounds.top()) + self.scroll_y;
        for c in &cache.cells {
            if cx_rel >= c.x && cx_rel < c.x + c.w && cy >= c.y && cy < c.y + c.h {
                return Some(CellHit {
                    table_start: c.table_start,
                    addr_row: c.addr_row,
                    col: c.col,
                    x: c.x,
                    y: c.y,
                    w: c.w,
                    h: c.h,
                    cell_src_start: c.cell_src_start,
                    cell_src_end: c.cell_src_end,
                });
            }
        }
        None
    }

    /// Count consecutive clicks at the same offset (450ms window,
    /// capped at 3) and remember this click for the next one.
    pub(super) fn register_click(&mut self, off: usize) -> u8 {
        let now = Instant::now();
        let clicks = match self.last_click {
            Some((t, last_off, count))
                if now.duration_since(t) < Duration::from_millis(450) && last_off == off =>
            {
                (count + 1).min(3)
            }
            _ => 1,
        };
        self.last_click = Some((now, off, clicks));
        // A real-text click breaks any transclude click sequence
        // (and vice versa below): the two counters must not chain
        // across element types.
        self.last_trans_click = None;
        clicks
    }

    /// Count consecutive clicks on transclude block content (same
    /// 450ms window and cap as [`Self::register_click`], kept in a
    /// separate counter): a block's key is its directive's anchor,
    /// which is also a real buffer offset — one counter would let a
    /// block double-click continue into a directive-line click. The
    /// display line is part of the key: clicks on different rows of
    /// one block are not a double-click (only the same row counts).
    pub(super) fn register_trans_click(&mut self, anchor: usize, line: usize) -> u8 {
        let now = Instant::now();
        let clicks = match self.last_trans_click {
            Some((t, (last_anchor, last_line), count))
                if now.duration_since(t) < Duration::from_millis(450)
                    && last_anchor == anchor
                    && last_line == line =>
            {
                (count + 1).min(3)
            }
            _ => 1,
        };
        self.last_trans_click = Some((now, (anchor, line), clicks));
        self.last_click = None;
        clicks
    }

    /// Source range of the click-drag unit (word / logical line /
    /// table cell) containing `off`. For `Cell`, falls back to the
    /// logical line when the offset is not inside any cell.
    pub(super) fn click_unit_range(&self, unit: ClickDragUnit, off: usize) -> (usize, usize) {
        match unit {
            ClickDragUnit::Word => word_range_at(&self.buffer.snapshot(), off),
            ClickDragUnit::Line => line_range_at(&self.buffer.snapshot(), off),
            ClickDragUnit::Cell => {
                if let Some(cache) = self.last_layout.as_ref() {
                    // Cells are disjoint and roughly ordered; pick
                    // the one containing the offset.
                    for c in &cache.cells {
                        if off >= c.cell_src_start && off <= c.cell_src_end {
                            return (c.cell_src_start, c.cell_src_end);
                        }
                    }
                }
                line_range_at(&self.buffer.snapshot(), off)
            }
        }
    }

    pub(super) fn on_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sb_drag.is_some() {
            cx.stop_propagation();
            return;
        }
        // Mouse click explicitly repositions the caret: reset goal column
        // so subsequent Up/Down start from the clicked line/column rather
        // than a stale value from a previous keyboard navigation.
        self.goal_x = None;
        self.goal_column = None;
        self.hover_pointer = false;
        window.focus(&self.focus_handle, cx);
        window.request_virtual_keyboard();
        if !ev.modifiers.shift {
            self.mark_mode = false;
        }
        if let Some(key) = self.fold_at(ev.position) {
            self.toggle_fold_key(key, cx);
            return;
        }
        // Widget clicks (checkbox toggle, TODO/priority cycling,
        // TBLFM recalc, footnote jump) are WYSIWYG-only: in raw
        // (source) mode a click lands in the raw text like any
        // other line, so e.g. clicking "[ ]" places the caret
        // between the brackets instead of toggling the checkbox.
        // Mirrors the source-mode guards on the link/table mouse
        // paths below and on `clickable_at` (hover).
        let widget_hit = if self.source_mode {
            None
        } else {
            self.widget_at(ev.position)
        };
        if let Some(widget) = widget_hit {
            self.widget_action(&widget, ev.modifiers.shift, cx);
            return;
        }
        // Transclude block content: display-only — the buffer caret
        // never lands here. A plain click only records the drag anchor;
        // dragging (or Shift+click, double-click for the line,
        // triple-click for the block) builds the selection, which the
        // copy commands and the context menu read.
        if !self.source_mode {
            if let Some((bi, li, col)) = self.transclude_at(ev.position) {
                // Clone the decorations handle: the block data is
                // read up front, then the view mutates freely.
                let Some(dec) = self.decorations.clone() else {
                    return;
                };
                let Some(b) = dec.transcludes.get(bi) else {
                    return;
                };
                let anchor = b.anchor;
                let line_len = b
                    .lines
                    .as_ref()
                    .and_then(|ls| ls.get(li))
                    .map(|tl| crate::transclude::grapheme_count(&tl.text, tl.text.len()))
                    .unwrap_or(col);
                let block_end = b
                    .lines
                    .as_ref()
                    .map(|ls| (ls.len().saturating_sub(1), ls.last()))
                    .and_then(|(last, tl)| {
                        tl.map(|tl| {
                            (
                                last,
                                crate::transclude::grapheme_count(&tl.text, tl.text.len()),
                            )
                        })
                    });
                drop(dec);
                self.table_nav = None;
                let point = crate::transclude::VPos {
                    anchor,
                    line: li,
                    col,
                };
                if ev.modifiers.shift {
                    // Shift+click extends: the mark lazily becomes the
                    // previous point (a plain click leaves no mark).
                    if !self.vselect && self.vanchor.is_none() {
                        self.vanchor = self.vcaret;
                    }
                    self.begin_virtual_selection();
                    self.vcaret = Some(point);
                } else {
                    match self.register_trans_click(anchor, li) {
                        2 => {
                            // Double-click: the whole virtual line.
                            self.begin_virtual_selection();
                            self.vanchor = Some(crate::transclude::VPos {
                                anchor,
                                line: li,
                                col: 0,
                            });
                            self.vcaret = Some(crate::transclude::VPos {
                                anchor,
                                line: li,
                                col: line_len,
                            });
                        }
                        3 => {
                            // Triple-click: the whole block.
                            if let Some((last, last_col)) = block_end {
                                self.begin_virtual_selection();
                                self.vanchor = Some(crate::transclude::VPos {
                                    anchor,
                                    line: 0,
                                    col: 0,
                                });
                                self.vcaret = Some(crate::transclude::VPos {
                                    anchor,
                                    line: last,
                                    col: last_col,
                                });
                            }
                        }
                        _ => {
                            // A plain click records the drag anchor;
                            // nothing is selected or painted until the
                            // pointer moves (or a select-click lands).
                            self.vanchor = Some(point);
                            self.vcaret = Some(point);
                            self.vselect = false;
                        }
                    }
                }
                self.click_drag = None;
                self.selecting = true;
                cx.notify();
                return;
            }
            // A click on real text ends the virtual selection: plain
            // click clears it; Shift+click keeps a virtual mark as the
            // mark and moves the point to the real text.
            if self.virtual_active() {
                if ev.modifiers.shift {
                    self.vcaret = None;
                    self.vselect = self.vanchor.is_some();
                } else {
                    self.clear_virtual();
                }
            }
        }
        // Ctrl+click follows links (browser-style): plain click
        // still just places the caret and reveals the raw path.
        // Footnote widgets above already jump on any click. Caret
        // is collapsed onto the link first, then the workspace
        // opens it deferred (we are inside our own update).
        if follow_modifiers(&ev.modifiers) && !self.source_mode {
            if let Some(off) = self.offset_for_point(ev.position, window) {
                if self.link_at_offset(off).is_some()
                    || self.radio_target_at_offset(off).is_some()
                    || self.transclude_link_at_offset(off)
                {
                    self.buffer.collapse(off);
                    if let Some(target) = self.context_menu_target.clone() {
                        // Window-scoped defer keeps the Window, so
                        // the workspace can focus the editor after a
                        // jump (caret must be visible, not just set).
                        window.defer(cx, move |window, cx| {
                            let _ = target.update(cx, |ws, cx| {
                                ws.open_link_at_caret(window, cx);
                            });
                        });
                    }
                    cx.notify();
                    return;
                }
            }
        }
        // Table outer-edge / separator hover zones act on click.
        // (None of the table widget mouse paths run in source mode:
        // clicks there land in the raw text, like any other line.)
        let hover_hit = if self.source_mode {
            None
        } else {
            self.table_hover_at(ev.position)
        };
        if let Some((ts, hover)) = hover_hit {
            self.table_edge_action(ts, hover, cx);
            return;
        }
        let cell_hit = if self.source_mode {
            None
        } else {
            self.cell_at(ev.position)
        };
        if let Some(cell) = cell_hit {
            // Click in a cell (Word-like): single click places the
            // caret, double click selects the word, triple click
            // selects the cell content; holding and dragging then
            // extends by that unit (also out of the cell). Shift+
            // click extends from the existing anchor.
            self.table_nav = Some(TableNav {
                table_start: cell.table_start,
                row: cell.addr_row,
                col: cell.col,
            });
            if let Some(off) = self.offset_for_point(ev.position, window) {
                if ev.modifiers.shift {
                    self.buffer.head = off;
                    self.click_drag = None;
                } else {
                    match self.register_click(off) {
                        2 => {
                            let (ws, we) = word_range_at(&self.buffer.snapshot(), off);
                            self.buffer.anchor = ws;
                            self.buffer.head = we;
                            self.click_drag = Some((ClickDragUnit::Word, ws, we));
                        }
                        3 => {
                            let (cs, ce) = (cell.cell_src_start, cell.cell_src_end);
                            self.buffer.anchor = cs;
                            self.buffer.head = ce;
                            self.click_drag = Some((ClickDragUnit::Cell, cs, ce));
                        }
                        _ => {
                            self.buffer.collapse(off);
                            self.click_drag = None;
                        }
                    }
                }
                self.selecting = true;
            }
            cx.notify();
            return;
        }
        // Clicking just below a table that ends the buffer creates
        // the line after the table and puts the caret there.
        if !self.source_mode && self.table_below_click(ev.position, cx) {
            return;
        }
        if !self.source_mode && self.table_nav.is_some() {
            self.table_exit(cx);
        }
        self.table_nav = None;
        let Some(off) = self.offset_for_point(ev.position, window) else {
            return;
        };
        if !ev.modifiers.shift {
            match self.register_click(off) {
                2 => {
                    let (ws, we) = word_range_at(&self.buffer.snapshot(), off);
                    self.buffer.anchor = ws;
                    self.buffer.head = we;
                    self.click_drag = Some((ClickDragUnit::Word, ws, we));
                    self.selecting = true;
                    cx.notify();
                    return;
                }
                3 => {
                    let (ls, le) = line_range_at(&self.buffer.snapshot(), off);
                    self.buffer.anchor = ls;
                    self.buffer.head = le;
                    self.click_drag = Some((ClickDragUnit::Line, ls, le));
                    self.selecting = true;
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }
        if ev.modifiers.shift {
            self.buffer.head = off;
        } else {
            self.buffer.collapse(off);
        }
        self.click_drag = None;
        self.selecting = true;
        cx.notify();
    }

    pub(super) fn clickable_at(&mut self, pos: Point<Pixels>, window: &mut Window) -> bool {
        !self.source_mode
            && (self.widget_at(pos).is_some()
                || self.offset_for_point(pos, window).is_some_and(|off| {
                    self.link_at_offset(off).is_some()
                        || self.radio_target_at_offset(off).is_some()
                        || self.footnote_target_at_offset(off).is_some()
                        || self.transclude_link_at_offset(off)
                }))
    }

    /// Is `pos` over the visible scrollbar thumb (right-edge strip)?
    pub(super) fn sb_hover_at(&self, pos: Point<Pixels>) -> bool {
        if self.sb_drag.is_some() {
            return true;
        }
        let Some(cache) = self.last_layout.as_ref() else {
            return false;
        };
        if !self.sb_vis.is_visible(Instant::now()) {
            return false;
        }
        let Some((top, len, _, _, track_top)) = self.sb_geo() else {
            return false;
        };
        let x = f32::from(pos.x);
        let y = f32::from(pos.y);
        let right = f32::from(cache.bounds.right());
        x >= right - crate::scrollbar::HIT_W
            && x <= right
            && y >= track_top + top
            && y <= track_top + top + len
    }

    pub(super) fn refresh_hover_pointer(
        &mut self,
        follow: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ptr = follow
            && self
                .last_mouse_pos
                .is_some_and(|pos| self.clickable_at(pos, window));
        if ptr != self.hover_pointer {
            self.hover_pointer = ptr;
            cx.notify();
        }
    }

    /// Ctrl/Cmd press or release without moving the mouse must flip
    /// the cursor immediately (GPUI modifiers-changed event, the
    /// same mechanism the Shift-alternate context menu uses).
    pub(super) fn on_modifiers_changed(
        &mut self,
        ev: &gpui::ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_hover_pointer(follow_modifiers(&ev.modifiers), window, cx);
    }

    pub(super) fn on_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_mouse_pos = Some(ev.position);
        if let Some(grab) = self.sb_drag {
            if let Some((_, len, vp, total, track_top)) = self.sb_geo() {
                let new_top =
                    (f32::from(ev.position.y) - track_top - grab).clamp(0.0, (vp - len).max(0.0));
                self.scroll_y = crate::scrollbar::scroll_from_thumb_top(
                    new_top,
                    vp,
                    total,
                    crate::scrollbar::MIN_THUMB,
                );
            }
            self.poke_sb(cx);
            cx.notify();
            return;
        }
        let hov = self.sb_hover_at(ev.position);
        if hov != self.hover_sb {
            self.hover_sb = hov;
            cx.notify();
        }
        self.poke_sb(cx);
        if !self.selecting {
            // Track table edge hover (insert affordances).
            let hover = self.table_hover_at(ev.position);
            if hover != self.hover_table {
                self.hover_table = hover;
                cx.notify();
            }
            // Pointing-hand cursor while Ctrl is held over a
            // clickable (link / footnote / widget).
            self.refresh_hover_pointer(follow_modifiers(&ev.modifiers), window, cx);
            return;
        }
        // Dragging into a transclude block moves the virtual caret
        // (the point); dragging out of it returns the point to real
        // text below.
        if let Some((bi, li, col)) = self.transclude_at(ev.position) {
            let anchor = self
                .decorations
                .as_ref()
                .and_then(|d| d.transcludes.get(bi))
                .map(|b| b.anchor);
            if let Some(anchor) = anchor {
                // Dragging is a selection intent: the mark lazily
                // becomes the drag-start point (or stays the existing
                // mark / real anchor). The buffer caret stays put.
                if !self.vselect && self.vanchor.is_none() {
                    self.vanchor = self.vcaret;
                }
                self.begin_virtual_selection();
                self.vcaret = Some(crate::transclude::VPos {
                    anchor,
                    line: li,
                    col,
                });
                self.goal_x = None;
                self.goal_column = None;
                cx.notify();
                return;
            }
        } else if self.vcaret.is_some() {
            // Dragged out of the block: the point returns to real
            // text; a virtual mark stays the mark (selection continues
            // from it), otherwise the drag selects real text only.
            self.vcaret = None;
            self.vselect = self.vanchor.is_some();
        }
        if let Some(off) = self.offset_for_point(ev.position, window) {
            if let Some((unit, a0, a1)) = self.click_drag {
                // Double/triple-click held down: extend the
                // selection by whole units (words/lines/cells)
                // from the originally selected unit.
                let (us, ue) = self.click_unit_range(unit, off);
                if off < a0 {
                    self.buffer.anchor = a1;
                    self.buffer.head = us;
                } else {
                    self.buffer.anchor = a0;
                    self.buffer.head = ue;
                }
            } else {
                self.buffer.head = off;
            }
            // Mouse drag moves the caret: reset goal column like a click.
            self.goal_x = None;
            self.goal_column = None;
            cx.notify();
        }
    }

    pub(super) fn on_mouse_up(
        &mut self,
        _: &MouseUpEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sb_drag.is_some() {
            self.sb_drag = None;
            self.sb_vis.set_dragging(false);
            self.poke_sb(cx);
            cx.notify();
            return;
        }
        self.selecting = false;
        self.click_drag = None;
        cx.notify();
    }

    pub(super) fn on_external_drag_move(
        &mut self,
        ev: &DragMoveEvent<ExternalPaths>,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = self.drag_pos.is_none();
        self.drag_pos = Some(ev.event.position);
        if first {
            // Leaving the Files sidebar area: clear its drop
            // highlight/hint (deferred like the context menu).
            if let Some(target) = self.context_menu_target.clone() {
                cx.defer(move |cx| {
                    let _ = target.update(cx, |ws, cx| ws.clear_drag_state(cx));
                });
            }
        }
    }

    pub(super) fn on_external_drop(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = self.context_menu_target.clone() {
            cx.defer(move |cx| {
                let _ = target.update(cx, |ws, cx| ws.clear_drag_state(cx));
            });
        }
        let pos = self
            .drag_pos
            .take()
            .unwrap_or_else(|| window.mouse_position());
        self.insert_dropped_links(paths.paths(), pos, window, cx);
    }

    /// Insert Org links for externally dropped files at `pos`.
    /// Directories are ignored; an existing selection is NOT
    /// replaced (the caret collapses to the drop point first).
    pub fn insert_dropped_links(
        &mut self,
        paths: &[PathBuf],
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let files: Vec<&PathBuf> = paths.iter().filter(|p| !p.is_dir()).collect();
        if files.is_empty() {
            return;
        }
        let Some(off) = self.offset_for_point(pos, window) else {
            return;
        };
        self.buffer.collapse(off);
        let source = self.buffer.path.clone();
        let links: Vec<String> = files
            .iter()
            .map(|f| crate::nav::org_link_for_file(source.as_deref(), f))
            .collect();
        let text = links.join("\n");
        self.buffer.replace_range(off, off, &text, Group::New);
        self.buffer.collapse(off + text.len());
        self.after_text_change(cx);
    }

    pub(super) fn on_mouse_down_right(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shift = ev.modifiers.shift;
        window.focus(&self.focus_handle, cx);
        if let Some(off) = self.offset_for_point(ev.position, window) {
            let (a, b) = self.buffer.selection_range();
            if !(a <= off && off <= b && a != b) {
                self.buffer.collapse(off);
            }
        }
        if let Some(target) = self.context_menu_target.clone() {
            let buffer_id = self.buffer.id;
            let pos = ev.position;
            // Deferred: we are inside this editor's own update (listener);
            // GPUI panics on read/update of another entity that reads us
            // back reentrantly. Run after the current effect cycle.
            let parent_bounds = window.bounds();
            cx.defer(move |cx| {
                let _ = target.update(cx, |ws, cx| {
                    ws.open_editor_context_menu(pos, buffer_id, shift, parent_bounds, cx);
                });
            });
        }
        cx.notify();
    }

    pub(super) fn poke_sb(&mut self, cx: &mut Context<Self>) {
        if self.sb_vis.poke() {
            crate::scrollbar::schedule_fade(cx, move |v| &mut v.sb_vis);
        }
    }

    /// Thumb `(top, len, viewport, total, track_top)` in window px from
    /// the last laid-out frame, for the overlay scrollbar.
    pub(super) fn sb_geo(&self) -> Option<(f32, f32, f32, f32, f32)> {
        let cache = self.last_layout.as_ref()?;
        let viewport = f32::from(cache.bounds.bottom() - cache.bounds.top());
        let (top, len) = crate::scrollbar::thumb_geometry(
            viewport,
            cache.total_height,
            self.scroll_y,
            crate::scrollbar::MIN_THUMB,
        )?;
        Some((
            top,
            len,
            viewport,
            cache.total_height,
            f32::from(cache.bounds.origin.y),
        ))
    }

    pub(super) fn on_sb_down(
        &mut self,
        ev: &MouseDownEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((top, len, _, _, track_top)) = self.sb_geo() {
            let grab = f32::from(ev.position.y) - (track_top + top);
            if (-2.0..=len + 2.0).contains(&grab) {
                self.sb_drag = Some(grab);
                self.sb_vis.set_dragging(true);
                self.poke_sb(cx);
                cx.notify();
            }
        }
        cx.stop_propagation();
    }

    pub(super) fn on_scroll(&mut self, ev: &ScrollEvent, _w: &mut Window, cx: &mut Context<Self>) {
        // Precise deltas (trackpad) follow the platform's natural
        // scrolling convention via the platform sign (macOS reads
        // the system preference; Linux/libinput is already
        // positive-down). Wheel lines (mouse) are normalized by
        // the platform wheel sign: traditional direction on Linux
        // (GPUI's Linux axis sign is opposite to macOS's), and on
        // macOS left as GPUI delivers them.
        let dy = match ev.delta {
            ScrollDelta::Pixels(p) => f32::from(p.y) * self.service.scroll_delta_sign(),
            ScrollDelta::Lines(p) => f32::from(p.y) * 40.0 * self.service.scroll_wheel_sign(),
        };
        self.scroll_y = (self.scroll_y + dy).max(0.0);
        self.poke_sb(cx);
        cx.notify();
    }
}
