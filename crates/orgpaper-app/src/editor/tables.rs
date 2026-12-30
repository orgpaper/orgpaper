use super::*;

impl EditorView {
    /// Visual `(x, y)` of the caret inside a table widget: the cell
    /// containing it (or the nearest cell boundary for pipe offsets),
    /// in content coordinates.
    pub(super) fn table_visual_pos(
        &self,
        cache: &LayoutCache,
        table_start: usize,
        caret: usize,
        window: &mut Window,
    ) -> Option<(f32, f32)> {
        let cell = cache
            .cells
            .iter()
            .filter(|c| c.table_start == table_start)
            .min_by_key(|c| {
                if caret >= c.cell_src_start && caret <= c.cell_src_end {
                    0
                } else if caret < c.cell_src_start {
                    c.cell_src_start - caret
                } else {
                    caret - c.cell_src_end
                }
            })?;
        let raw = self
            .buffer
            .slice_to_string(cell.cell_src_start..cell.cell_src_end);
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
        let local = caret.clamp(cell.cell_src_start, cell.cell_src_end) - cell.cell_src_start;
        let x = cell.x + 8.0 + f32::from(shaped.x_for_index(local.min(raw.len())));
        Some((x, cell.y + 7.0))
    }

    // -- actions ----------------------------------------------------------------

    /// Backspace at the very start of a cell's text: cross into the
    /// previous cell (like Left) instead of eating the raw spaces/
    /// pipe before it. At the first cell there is nothing to delete
    /// (the keypress is consumed as a no-op). Live mode only, and
    /// only with no active selection (a selection deletes normally).
    pub(super) fn backspace_at_cell_start(&mut self, cx: &mut Context<Self>) -> bool {
        if self.source_mode || self.buffer.anchor != self.buffer.head {
            return false;
        }
        let Some((ts, row, col, (rs, _re))) = self.table_cell_at_caret() else {
            return false;
        };
        if self.buffer.cursor() != rs {
            return false;
        }
        if let Some((prow, pcol)) = self.table_neighbor(ts, row, col, false) {
            if let Some((_, pre)) = self.table_cell_raw(ts, prow, pcol) {
                self.buffer.collapse(pre);
                self.table_nav = Some(TableNav {
                    table_start: ts,
                    row: prow,
                    col: pcol,
                });
                cx.notify();
            }
        }
        true
    }

    /// Delete at the very end of a cell's text: cross into the next
    /// cell (like Right) instead of eating the raw pipe after it.
    pub(super) fn delete_at_cell_end(&mut self, cx: &mut Context<Self>) -> bool {
        if self.source_mode || self.buffer.anchor != self.buffer.head {
            return false;
        }
        let Some((ts, row, col, (_rs, re))) = self.table_cell_at_caret() else {
            return false;
        };
        if self.buffer.cursor() != re {
            return false;
        }
        if let Some((nrow, ncol)) = self.table_neighbor(ts, row, col, true) {
            if let Some((nrs, _)) = self.table_cell_raw(ts, nrow, ncol) {
                self.buffer.collapse(nrs);
                self.table_nav = Some(TableNav {
                    table_start: ts,
                    row: nrow,
                    col: ncol,
                });
                cx.notify();
            }
        }
        true
    }

    /// If the table is the last thing in the buffer (no following
    /// line), append an empty line below it and put the caret there.
    /// Returns `false` when a following line already exists.
    pub(super) fn create_line_below_table(
        &mut self,
        table_start: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, last_end)) = self.table_bounds(table_start) else {
            return false;
        };
        if last_end != self.buffer.len() {
            return false;
        }
        self.buffer
            .replace_range(last_end, last_end, "\n", Group::New);
        self.buffer.collapse(last_end + 1);
        self.table_nav = None;
        self.after_text_change(cx);
        true
    }

    /// Symmetric to `create_line_below_table`: when the table is the
    /// first thing in the buffer (no line above it), insert an
    /// empty line above it and put the caret there, so Up can
    /// always leave the table upwards without source mode.
    /// Returns `false` when a line above already exists.
    pub(super) fn create_line_above_table(
        &mut self,
        table_start: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        if table_start != 0 {
            return false;
        }
        self.buffer.replace_range(0, 0, "\n", Group::New);
        self.buffer.collapse(0);
        self.table_nav = None;
        self.after_text_change(cx);
        true
    }

    /// Hover zone of a table at a mouse position (content coords):
    /// outer left/right/bottom edges and header separator segments.
    pub(super) fn table_hover_at(&self, pos: Point<Pixels>) -> Option<(usize, TableHover)> {
        let cache = self.last_layout.as_ref()?;
        let rel_x = f32::from(pos.x - cache.bounds.left()) - cache.content_x;
        let rel_y = f32::from(pos.y - cache.bounds.top()) + self.scroll_y;
        for (ei, entry) in cache.entries.iter().enumerate() {
            let LayoutEntry::Table(tv) = entry else {
                continue;
            };
            let top = cache.y_tops[ei];
            let w: f32 = tv.col_widths.iter().sum();
            let paint_h: f32 = tv.row_heights.iter().sum();
            let bottom = top + paint_h;
            if rel_y < top - 2.0 || rel_y > bottom + 2.0 || rel_x < -10.0 || rel_x > w + 10.0 {
                continue;
            }
            // Horizontal lines first: rule bands hover whole-width;
            // boundaries between data rows hover on the separator.
            let mut acc = top;
            for (ri, row) in tv.grid.rows.iter().enumerate() {
                let rh = tv.row_heights.get(ri).copied().unwrap_or(30.0);
                if row.rule && rel_y >= acc && rel_y < acc + rh {
                    return Some((tv.table_start, TableHover::RuleBand(ri)));
                }
                acc += rh;
                let next_is_rule = tv.grid.rows.get(ri + 1).map(|r| r.rule).unwrap_or(false);
                if !row.rule
                    && ri + 1 < tv.grid.rows.len()
                    && !next_is_rule
                    && (rel_y - acc).abs() <= 3.0
                {
                    return Some((tv.table_start, TableHover::RowBoundary(ri)));
                }
            }
            if rel_x < 8.0 {
                return Some((tv.table_start, TableHover::Left));
            }
            if rel_x > w - 8.0 {
                return Some((tv.table_start, TableHover::Right));
            }
            if rel_y < top + 8.0 {
                return Some((tv.table_start, TableHover::Top));
            }
            if rel_y > bottom - 6.0 {
                return Some((tv.table_start, TableHover::Bottom));
            }
        }
        None
    }

    /// Click below a table that ends the buffer: create the line
    /// after the table (when missing) and place the caret there.
    pub(super) fn table_below_click(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some(cache) = self.last_layout.clone() else {
            return false;
        };
        let rel_x = f32::from(pos.x - cache.bounds.left()) - cache.content_x;
        let rel_y = f32::from(pos.y - cache.bounds.top()) + self.scroll_y;
        let Some((ei, entry)) = cache.entries.iter().enumerate().last() else {
            return false;
        };
        let LayoutEntry::Table(tv) = entry else {
            return false;
        };
        let bottom = cache.y_tops[ei] + tv.row_heights.iter().sum::<f32>();
        let w: f32 = tv.col_widths.iter().sum();
        if rel_y > bottom + 2.0 && rel_y < bottom + 56.0 && rel_x >= -12.0 && rel_x <= w + 12.0 {
            let ts = tv.table_start;
            return self.create_line_below_table(ts, cx);
        }
        false
    }

    pub(super) fn apply_table_text(
        &mut self,
        edited: orgpaper_core::ops::Edited,
        cx: &mut Context<Self>,
    ) {
        self.apply_core_edited(edited, cx);
    }

    pub(super) fn table_edge_action(
        &mut self,
        ts: usize,
        hover: TableHover,
        cx: &mut Context<Self>,
    ) {
        let text = self.buffer.snapshot();
        let cfg = self.core_cfg.clone();
        let res = match hover {
            TableHover::Left => orgpaper_core::table::insert_column(&text, &cfg, ts, 0),
            TableHover::Right => {
                let cols = self.table_grid(ts).map(|g| g.cols).unwrap_or(0);
                orgpaper_core::table::insert_column(&text, &cfg, ts, cols)
            }
            TableHover::Bottom => {
                let (cols, last_row) = match self.table_grid(ts) {
                    Some(g) => (
                        g.cols,
                        g.rows.iter().filter(|r| !r.rule).last().map(|r| r.addr_row),
                    ),
                    None => (0, None),
                };
                orgpaper_core::table::insert_row(
                    &text,
                    &cfg,
                    ts,
                    last_row,
                    vec![String::new(); cols],
                )
            }
            TableHover::Top => {
                // New row above the title (header) row.
                let cols = self.table_grid(ts).map(|g| g.cols).unwrap_or(0);
                orgpaper_core::table::insert_row(&text, &cfg, ts, None, vec![String::new(); cols])
            }
            TableHover::RuleBand(ri) => {
                // Clicking a rule line removes it (GUI keeps a thin
                // separator there).
                let addr = self
                    .table_grid(ts)
                    .and_then(|g| g.rows.get(ri).map(|r| r.addr_row));
                match addr {
                    Some(a) => orgpaper_core::table::delete_row(&text, &cfg, ts, a),
                    None => return,
                }
            }
            TableHover::RowBoundary(ri) => {
                // Clicking a thin boundary inserts a rule row there.
                let addr = self
                    .table_grid(ts)
                    .and_then(|g| g.rows.get(ri).map(|r| r.addr_row));
                match addr {
                    Some(a) => orgpaper_core::table::insert_rule_row(&text, &cfg, ts, a),
                    None => return,
                }
            }
        };
        match res {
            // No align pass: the source stays compact (the widget
            // renders aligned widths regardless of raw padding).
            Ok(edited) => self.apply_table_text(edited, cx),
            Err(_) => {}
        }
    }

    /// Styled visible segments + text of one cell (markup markers
    /// and cookie tokens removed, as painted).
    pub(super) fn styled_cell(
        &self,
        ts: usize,
        row: usize,
        col: usize,
        range: (usize, usize),
    ) -> Option<(Vec<CellSeg>, String)> {
        let (rs, re) = range;
        let cell_text = self
            .table_grid(ts)
            .and_then(|g| {
                g.rows
                    .iter()
                    .find(|r| r.addr_row == row)
                    .and_then(|r| r.cells.get(col).cloned())
            })
            .unwrap_or_else(|| self.buffer.slice_to_string(rs..re).trim().to_string());
        let markups = match self.document.as_deref() {
            Some(doc) => table_markup_spans(doc, &self.buffer.snapshot()),
            None => Vec::new(),
        };
        let links = match self.document.as_deref() {
            Some(doc) => table_link_spans(doc, &self.buffer.snapshot()),
            None => Vec::new(),
        };
        let (segs, _) = cell_styled_segments(
            &self.buffer.snapshot(),
            Some(range),
            &cell_text,
            &markups,
            &links,
        );
        let visible: String = segs.iter().map(|s| s.text.as_str()).collect();
        Some((segs, visible))
    }

    /// Wrap cap (in display chars) of one column from the last
    /// painted layout; `usize::MAX` (single line) before any paint.
    pub(super) fn table_col_cap(&self, ts: usize, col: usize) -> usize {
        if let Some(cache) = self.last_layout.as_ref() {
            for entry in &cache.entries {
                if let LayoutEntry::Table(tv) = entry {
                    if tv.table_start == ts {
                        return tv.col_cap_chars(col);
                    }
                }
            }
        }
        usize::MAX
    }

    /// Up/Down inside a table cell (Word-like): move by visual
    /// lines within a wrapped cell first; at the cell's top/bottom
    /// visual line move to the cell above/below in the same column
    /// (preserving the whole-cell visible offset, clamped). At the
    /// table edge, leave to the line above/below — creating that
    /// line first when the table touches the buffer edge — so the
    /// table can always be exited by keyboard, no source mode
    /// needed.
    pub(super) fn table_vertical(&mut self, dir: i32, cx: &mut Context<Self>) -> bool {
        if self.source_mode {
            return false;
        }
        let Some((ts, row, col, (rs, re))) = self.table_cell_at_caret() else {
            return false;
        };
        let rows = self.table_data_rows(ts);
        let Some(idx) = rows.iter().position(|(r, _)| *r == row) else {
            return false;
        };
        let Some((segs, visible)) = self.styled_cell(ts, row, col, (rs, re)) else {
            return false;
        };
        let caret = self.buffer.cursor();
        let voff = src_to_cell_visible(&segs, caret).min(visible.len());
        let ranges = wrap_cell_ranges(&visible, self.table_col_cap(ts, col));
        if let Some(target_voff) = vertical_visual_target(&ranges, voff, dir) {
            let off = cell_visible_to_src(&segs, target_voff).clamp(rs, re);
            self.buffer.collapse(off);
            self.table_nav = Some(TableNav {
                table_start: ts,
                row,
                col,
            });
            cx.notify();
            return true;
        }
        let target_idx = idx as i32 + dir;
        if target_idx < 0 {
            // First row: leave upwards to the line above the table.
            if self.create_line_above_table(ts, cx) {
                return true;
            }
            let text = self.buffer.snapshot();
            let prev_end = if ts > 0 && text.as_bytes()[ts - 1] == b'\n' {
                ts - 1
            } else {
                ts
            };
            let prev_start = text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let raw_off = prev_start + voff.min(prev_end - prev_start);
            let off = crate::buffer::clamp_boundary(&text, raw_off);
            self.table_nav = None;
            self.buffer.collapse(off);
            cx.notify();
            return true;
        }
        if target_idx as usize >= rows.len() {
            // Last row: leave downwards (creating the line below at
            // EOF when the table ends the buffer).
            if self.create_line_below_table(ts, cx) {
                return true;
            }
            let Some((_, last_end)) = self.table_bounds(ts) else {
                return false;
            };
            let text = self.buffer.snapshot();
            let line_start = if last_end < text.len() && text.as_bytes()[last_end] == b'\n' {
                last_end + 1
            } else {
                last_end
            };
            let line_end = text[line_start..]
                .find('\n')
                .map(|i| line_start + i)
                .unwrap_or(text.len());
            let raw_off = line_start + voff.min(line_end - line_start);
            let off = crate::buffer::clamp_boundary(&text, raw_off);
            self.table_nav = None;
            self.buffer.collapse(off);
            cx.notify();
            return true;
        }
        let (trow, _) = rows[target_idx as usize];
        let Some((trs, tre)) = self.table_cell_raw(ts, trow, col) else {
            return false;
        };
        let Some((tsegs, tvisible)) = self.styled_cell(ts, trow, col, (trs, tre)) else {
            return false;
        };
        let target_voff = voff.min(tvisible.len());
        let off = cell_visible_to_src(&tsegs, target_voff).clamp(trs, tre);
        self.buffer.collapse(off);
        self.table_nav = Some(TableNav {
            table_start: ts,
            row: trow,
            col,
        });
        cx.notify();
        true
    }

    /// Enter or leave a table vertically when the caret is not inside
    /// a cell:
    ///
    /// * Caret on the line directly below the table + Up, or directly
    ///   above it + Down: step into the nearest edge row, picking the
    ///   column under the caret's x (clamped to the row's cells).
    /// * Caret inside the table's span but outside any cell
    ///   (`#+TBLFM:` line, rule row, blank line): leave the table in
    ///   the direction of travel, creating the line above/below when
    ///   the table touches the buffer edge.
    ///
    /// Returns `true` when the keystroke was consumed.
    pub(super) fn enter_table_vertical(&mut self, dir: i32, cx: &mut Context<Self>) -> bool {
        if self.source_mode {
            return false;
        }
        self.ensure_decorations();
        let caret = self.buffer.cursor();
        let text = self.buffer.snapshot();
        let line_start = text[..caret.min(text.len())]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let Some(doc) = self.document.clone() else {
            return false;
        };
        let Some(cache) = self.last_layout.clone() else {
            return false;
        };
        for table in doc.tables() {
            let Some(first_row) = table.rows().next() else {
                continue;
            };
            let tstart = u32::from(first_row.range().start()) as usize;
            let table_end = u32::from(table.range().end()) as usize;
            let Some(last_row) = table.rows().last() else {
                continue;
            };
            let last_start = u32::from(last_row.range().start()) as usize;
            let last_end = text[last_start..]
                .find('\n')
                .map(|i| last_start + i)
                .unwrap_or(text.len());
            let cells = self.table_all_cells(tstart);
            let in_cell = cells
                .iter()
                .any(|(_, _, (rs, re))| caret >= *rs && caret <= *re);
            // Caret exactly at table_end is the first byte of the line after
            // the table (trailing blank lines are part of the table's span);
            // treat it as outside so vertical motion from there proceeds
            // normally instead of leaving the table again.
            let in_table_range = caret >= tstart && caret < table_end;

            // Leaving the table from outside any cell (`#+TBLFM:` line,
            // rule row, blank line): move in the direction of travel.
            if in_table_range && !in_cell {
                if dir < 0 {
                    // Up from inside the table span but outside any cell.
                    // Enter the last data cell of the first column when the
                    // caret is on a non-blank table line (e.g. `#+TBLFM:` or
                    // a rule row). On a blank line between/after rows, go up
                    // normally so the user lands on the table line first.
                    let line_end = text[caret..]
                        .find('\n')
                        .map(|i| caret + i)
                        .unwrap_or(text.len());
                    let line_is_blank = text[line_start..line_end].trim().is_empty();
                    let caret_on_table_row = table.rows().any(|r| {
                        let rstart = u32::from(r.range().start()) as usize;
                        let rend = u32::from(r.range().end()) as usize;
                        caret >= rstart && caret < rend
                    });
                    let should_enter_table = caret_on_table_row || !line_is_blank;
                    if should_enter_table {
                        let rows = self.table_data_rows(tstart);
                        if let Some(&(addr_row, cell_count)) = rows.last() {
                            if cell_count > 0 {
                                let col = 0;
                                if let Some((rs, _re)) = self.table_cell_raw(tstart, addr_row, col)
                                {
                                    let off = crate::buffer::clamp_boundary(&text, rs);
                                    self.table_nav = None;
                                    self.goal_x = None;
                                    self.buffer.collapse(off);
                                    self.table_nav = Some(TableNav {
                                        table_start: tstart,
                                        row: addr_row,
                                        col,
                                    });
                                    cx.notify();
                                    return true;
                                }
                            }
                        }
                    }
                    // Caret not on a table line (blank line inside the table
                    // span): let normal vertical motion handle it so the user
                    // lands on the table line above first instead of skipping
                    // over the whole table.
                    return false;
                } else {
                    // Down: below the current line (the #+TBLFM: line or
                    // whatever non-cell line we are on), i.e. onto the
                    // line below the table's span.
                    if self.create_line_below_table(tstart, cx) {
                        return true;
                    }
                    let text = self.buffer.snapshot();
                    let line_end = text[caret..]
                        .find('\n')
                        .map(|i| caret + i + 1)
                        .unwrap_or(text.len());
                    let off = crate::buffer::clamp_boundary(&text, line_end);
                    self.table_nav = None;
                    self.goal_x = None;
                    self.buffer.collapse(off);
                    cx.notify();
                    return true;
                }
            }

            // Entering from an adjacent line.
            let adjacent = if dir < 0 {
                // Up from the line directly below the table.
                last_end < text.len() && line_start == last_end + 1
            } else {
                // Down from the line directly above the table: that
                // line's terminating newline is the byte right before
                // the table's first row.
                tstart > 0
                    && text.as_bytes().get(tstart - 1) == Some(&b'\n')
                    && caret >= line_start
                    && caret < tstart
                    && text[caret..tstart].find('\n').map(|i| caret + i) == Some(tstart - 1)
            };
            if !adjacent {
                continue;
            }
            let rows = self.table_data_rows(tstart);
            let Some(&(addr_row, cell_count)) = (if dir < 0 { rows.last() } else { rows.first() })
            else {
                continue;
            };
            if cell_count == 0 {
                continue;
            }
            let Some(tv) = cache.entries.iter().find_map(|e| match e {
                LayoutEntry::Table(tv) if tv.table_start == tstart => Some(tv.clone()),
                _ => None,
            }) else {
                continue;
            };
            let caret_x = cache.entries.iter().find_map(|e| match e {
                LayoutEntry::Text(t) if caret >= t.src_start && caret <= t.src_end => {
                    Some(t.position_for_src(caret).1)
                }
                _ => None,
            });
            let x = self.goal_x.unwrap_or_else(|| caret_x.unwrap_or(0.0));
            let col = column_for_x(&tv.col_x, x).min(cell_count - 1);
            let Some((rs, re)) = self.table_cell_raw(tstart, addr_row, col) else {
                continue;
            };
            let Some((segs, visible)) = self.styled_cell(tstart, addr_row, col, (rs, re)) else {
                continue;
            };
            let voff = (caret - line_start).min(visible.len());
            let off = cell_visible_to_src(&segs, voff).clamp(rs, re);
            self.goal_x = Some(x);
            self.buffer.collapse(off);
            self.table_nav = Some(TableNav {
                table_start: tstart,
                row: addr_row,
                col,
            });
            cx.notify();
            return true;
        }
        false
    }

    /// Home/End inside a live table cell (Word-like): start/end of
    /// the current visual line of the wrapped cell; pressing again
    /// when already there goes to the cell's start/end. Returns
    /// the target source offset, or `None` outside a cell/source
    /// mode (physical-line behavior applies there).
    pub(super) fn table_home_end_target(&mut self, home: bool) -> Option<usize> {
        if self.source_mode {
            return None;
        }
        let (ts, row, col, (rs, re)) = self.table_cell_at_caret()?;
        let (segs, visible) = self.styled_cell(ts, row, col, (rs, re))?;
        let voff = src_to_cell_visible(&segs, self.buffer.cursor()).min(visible.len());
        let ranges = wrap_cell_ranges(&visible, self.table_col_cap(ts, col));
        let li = visual_line_index(&ranges, voff);
        let (ls, le) = ranges[li];
        let target_voff = if home {
            if voff == ls && li > 0 { 0 } else { ls }
        } else if voff == le && li + 1 < ranges.len() {
            visible.len()
        } else {
            le
        };
        Some(cell_visible_to_src(&segs, target_voff).clamp(rs, re))
    }

    // -- table navigation ---------------------------------------------------------

    pub fn table_grid_pub(
        &self,
        table_start: usize,
    ) -> Option<Rc<orgpaper_core::table::TableGrid>> {
        self.table_grid(table_start)
    }

    pub(super) fn table_grid(
        &self,
        table_start: usize,
    ) -> Option<Rc<orgpaper_core::table::TableGrid>> {
        let doc = self.document.as_ref()?;
        let table = doc.tables().find(|t| {
            t.rows()
                .next()
                .map(|r| u32::from(r.range().start()) as usize == table_start)
                .unwrap_or(false)
        })?;
        Some(Rc::new(orgpaper_core::table::grid_of(doc, &table)))
    }

    pub fn sync_table_nav_from_caret(&mut self) {
        if self.source_mode {
            self.table_nav = None;
            return;
        }
        if self.table_nav.is_some() {
            return;
        }
        let Some((table_start, _row)) = self.table_at_caret() else {
            return;
        };
        let caret = self.buffer.cursor();
        let col = self
            .document
            .as_ref()
            .and_then(|doc| {
                doc.tables().find(|t| {
                    t.rows()
                        .next()
                        .map(|r| {
                            u32::from(orgcst::AstNode::range(&r).start()) as usize == table_start
                        })
                        .unwrap_or(false)
                })
            })
            .and_then(|t| t.cell_at(orgcst::TextSize::from(caret as u32)))
            .map(|c| c.address().col())
            .unwrap_or(0);
        let row = self.table_at_caret().map(|(_, r)| r).unwrap_or(0);
        self.table_nav = Some(TableNav {
            table_start,
            row,
            col,
        });
    }

    /// The cell the caret is editing: from the caret position if
    /// it is inside cell content, else from the tracking record
    /// (caret on a pipe/space segment of the tracked cell).
    pub(super) fn current_table_cell(&mut self) -> Option<(usize, usize, usize, (usize, usize))> {
        if let Some(cell) = self.table_cell_at_caret() {
            return Some(cell);
        }
        let nav = self.table_nav.clone()?;
        let range = self.table_cell_raw(nav.table_start, nav.row, nav.col)?;
        Some((nav.table_start, nav.row, nav.col, range))
    }

    /// Select a cell's whole content (Tab entry, Word-like) and
    /// start tracking it. Typing/backspace/paste then replace the
    /// selection through the ordinary buffer paths.
    pub(super) fn select_cell_content(
        &mut self,
        ts: usize,
        row: usize,
        col: usize,
        range: (usize, usize),
    ) {
        self.buffer.anchor = range.0;
        self.buffer.head = range.1;
        self.table_nav = Some(TableNav {
            table_start: ts,
            row,
            col,
        });
    }

    /// Place the caret at visible offset `voff` (clamped) in a cell.
    pub(super) fn place_caret_in_cell(
        &mut self,
        ts: usize,
        row: usize,
        col: usize,
        range: (usize, usize),
        voff: usize,
    ) -> bool {
        let Some((segs, visible)) = self.styled_cell(ts, row, col, range) else {
            return false;
        };
        let off = cell_visible_to_src(&segs, voff.min(visible.len())).clamp(range.0, range.1);
        self.buffer.collapse(off);
        self.table_nav = Some(TableNav {
            table_start: ts,
            row,
            col,
        });
        true
    }

    /// Visible offset of the caret within its current cell.
    pub(super) fn caret_visible_offset(
        &mut self,
        ts: usize,
        row: usize,
        col: usize,
        range: (usize, usize),
    ) -> usize {
        match self.styled_cell(ts, row, col, range) {
            Some((segs, visible)) => {
                src_to_cell_visible(&segs, self.buffer.cursor()).min(visible.len())
            }
            None => 0,
        }
    }

    /// Collapse a whole-cell selection (as made by Tab) to the
    /// cell start. Returns `true` when there was one to collapse.
    pub(super) fn deselect_cell_content(&mut self) -> bool {
        let Some((_ts, _row, _col, (rs, re))) = self.current_table_cell() else {
            return false;
        };
        if rs == re {
            return false;
        }
        let (a, b) = self.buffer.selection_range();
        if a == rs && b == re {
            self.buffer.collapse(rs);
            true
        } else {
            false
        }
    }

    /// Esc inside a live table: drop a whole-cell selection (from
    /// Tab) back to a caret at the cell start. No align pass, no
    /// text change. Returns `false` when there is nothing
    /// table-specific to consume, so the caller falls through to
    /// the ordinary Esc handling (mark, menus).
    pub fn escape_table_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.source_mode {
            return false;
        }
        let Some((ts, row, col, _range)) = self.current_table_cell() else {
            return false;
        };
        if self.deselect_cell_content() {
            self.table_nav = Some(TableNav {
                table_start: ts,
                row,
                col,
            });
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Insert a new empty row below the last data row; returns the
    /// new row's addr_row. (No align pass afterwards.)
    pub(super) fn append_table_row(&mut self, ts: usize, cx: &mut Context<Self>) -> Option<usize> {
        let grid = self.table_grid(ts)?;
        let last_row = grid
            .rows
            .iter()
            .filter(|r| !r.rule)
            .last()
            .map(|r| r.addr_row)?;
        let empty: Vec<String> = vec![String::new(); grid.cols];
        let edited = orgpaper_core::table::insert_row(
            &self.buffer.snapshot(),
            &self.core_cfg,
            ts,
            Some(last_row),
            empty,
        )
        .ok()?;
        self.apply_core_edited(edited, cx);
        // The document is stale until rebuilt: without this the
        // "new last row" below still comes from the pre-insert
        // grid, and the caller places the caret in the old last
        // row instead of the freshly appended one.
        self.ensure_decorations();
        self.table_data_rows(ts).last().map(|(r, _)| *r)
    }

    /// TAB: move to the next cell and select its content. In the
    /// last cell, append a new row and select its first cell
    /// (Word/Excel behavior).
    pub fn table_tab(&mut self, cx: &mut Context<Self>) {
        if self.source_mode {
            return;
        }
        self.sync_table_nav_from_caret();
        let Some((ts, row, col, _range)) = self.current_table_cell() else {
            return;
        };
        if let Some((nrow, ncol)) = self.table_neighbor(ts, row, col, true) {
            if let Some(nrange) = self.table_cell_raw(ts, nrow, ncol) {
                self.select_cell_content(ts, nrow, ncol, nrange);
                cx.notify();
            }
            return;
        }
        if let Some(new_row) = self.append_table_row(ts, cx) {
            if let Some(nrange) = self.table_cell_raw(ts, new_row, 0) {
                self.select_cell_content(ts, new_row, 0, nrange);
                cx.notify();
            }
        }
    }

    /// Shift+TAB: previous cell with its content selected.
    pub fn table_tab_prev(&mut self, cx: &mut Context<Self>) {
        if self.source_mode {
            return;
        }
        self.sync_table_nav_from_caret();
        let Some((ts, row, col, _range)) = self.current_table_cell() else {
            return;
        };
        if let Some((prow, pcol)) = self.table_neighbor(ts, row, col, false) {
            if let Some(prange) = self.table_cell_raw(ts, prow, pcol) {
                self.select_cell_content(ts, prow, pcol, prange);
                cx.notify();
            }
        }
    }

    /// RET: move to the same column in the next row at the same
    /// intra-cell offset (creating a new row below the last one).
    /// From a whole-cell selection (after Tab) the offset is 0.
    pub fn table_ret(&mut self, cx: &mut Context<Self>) {
        if self.source_mode {
            return;
        }
        self.sync_table_nav_from_caret();
        let Some((ts, row, col, range)) = self.current_table_cell() else {
            return;
        };
        let (rs, re) = range;
        let whole_cell_selected = rs != re && self.buffer.selection_range() == (rs, re);
        let voff = if whole_cell_selected {
            0
        } else {
            self.caret_visible_offset(ts, row, col, range)
        };
        let rows = self.table_data_rows(ts);
        let Some(idx) = rows.iter().position(|(r, _)| *r == row) else {
            return;
        };
        let target_row = if idx + 1 < rows.len() {
            rows[idx + 1].0
        } else {
            match self.append_table_row(ts, cx) {
                Some(r) => r,
                None => return,
            }
        };
        if let Some(trange) = self.table_cell_raw(ts, target_row, col) {
            if self.place_caret_in_cell(ts, target_row, col, trange, voff) {
                cx.notify();
            }
        }
    }

    /// Leave table tracking without touching the text (no align
    /// pass): collapse a whole-cell selection if present and drop
    /// the tracking record. Used by C-g/Abort and by clicks
    /// outside the widget.
    pub fn table_exit(&mut self, cx: &mut Context<Self>) {
        if !self.source_mode {
            let _ = self.deselect_cell_content();
        }
        self.table_nav = None;
        cx.notify();
    }

    /// The single recalculation path every entry point shares (the
    /// `#+TBLFM:` button, C-c C-c / C-c *, the context menu, M-x):
    /// run the core formula engine over the table at `table_start`
    /// in `scope` and apply the result — unless the scope held no
    /// formulas, in which case the text is left untouched (the
    /// outcome's `edited` would differ only by alignment).
    pub fn recalc_table(
        &mut self,
        table_start: usize,
        scope: orgpaper_core::table::RecalcScope,
        cx: &mut Context<Self>,
    ) -> Result<orgpaper_core::table::RecalcOutcome, String> {
        let text = self.buffer.snapshot();
        let out =
            orgpaper_core::table::recalc_with_scope(&text, &self.core_cfg, table_start, scope)
                .map_err(|e| e.to_string())?;
        if out.had_formulas {
            // `out` itself is returned to callers, so the applied copy
            // is cloned; callers read only warnings/had_formulas.
            self.apply_core_edited(out.edited.clone(), cx);
        }
        Ok(out)
    }

    /// `org-table-iterate`: recalculate the whole table at
    /// `table_start` until its text stops changing (core cap of
    /// `max_iterations` passes; Emacs defaults to 10) and apply
    /// the converged result.
    pub fn iterate_table(
        &mut self,
        table_start: usize,
        max_iterations: usize,
        cx: &mut Context<Self>,
    ) -> Result<orgpaper_core::table::IterateOutcome, String> {
        let text = self.buffer.snapshot();
        let out = orgpaper_core::table::iterate_table(
            &text,
            &self.core_cfg,
            table_start,
            max_iterations,
        )
        .map_err(|e| e.to_string())?;
        if out.edited.text != text {
            self.apply_core_edited(out.edited.clone(), cx);
        }
        Ok(out)
    }

    /// `(table_start, row_index)` of the table around the caret, if any.
    /// (table_start, addr_row, col, raw_range) of the cell containing
    /// the caret, if any.
    pub fn table_cell_at_caret(&mut self) -> Option<(usize, usize, usize, (usize, usize))> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        let caret = self.buffer.cursor();
        for table in doc.tables() {
            let Some(cell) = table.cell_at(orgcst::TextSize::from(caret as u32)) else {
                continue;
            };
            let r = cell.content_range();
            let raw = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
            if caret < raw.0 || caret > raw.1 {
                continue;
            }
            // orgcst clamps cell_at at EOF to the last cell; require
            // the caret to be on that cell's source line so the line
            // below the table isn't mistaken for inside it.
            let addr = cell.address();
            if let Some(row) = table.rows().nth(addr.row()) {
                let row_start = u32::from(row.range().start()) as usize;
                let line_end = self
                    .buffer
                    .slice_to_string(row_start..)
                    .find('\n')
                    .map(|i| row_start + i)
                    .unwrap_or(self.buffer.len());
                if caret < row_start || caret > line_end {
                    continue;
                }
            }
            let start = table
                .rows()
                .next()
                .map(|row| u32::from(row.range().start()) as usize)
                .unwrap_or(0);
            return Some((start, addr.row(), addr.col(), raw));
        }
        None
    }

    pub(super) fn table_data_rows(&self, table_start: usize) -> Vec<(usize, usize)> {
        match self.table_grid(table_start) {
            Some(grid) => grid
                .rows
                .iter()
                .filter(|r| !r.rule)
                .map(|r| (r.addr_row, r.cells.len()))
                .collect(),
            None => Vec::new(),
        }
    }

    pub(super) fn table_cell_raw(
        &mut self,
        table_start: usize,
        addr_row: usize,
        col: usize,
    ) -> Option<(usize, usize)> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        let table = doc.tables().find(|t| {
            t.rows()
                .next()
                .map(|r| u32::from(r.range().start()) as usize == table_start)
                .unwrap_or(false)
        })?;
        let cell = table.rows().nth(addr_row)?.cells().nth(col)?;
        let r = cell.content_range();
        Some((u32::from(r.start()) as usize, u32::from(r.end()) as usize))
    }

    /// Every data cell of a table as `(addr_row, col, raw_range)`.
    /// `addr_row` counts rule rows too (the grid's all-rows index).
    pub(super) fn table_all_cells(
        &mut self,
        table_start: usize,
    ) -> Vec<(usize, usize, (usize, usize))> {
        self.ensure_decorations();
        let Some(doc) = self.document.clone() else {
            return Vec::new();
        };
        let Some(table) = doc.tables().find(|t| {
            t.rows()
                .next()
                .map(|r| u32::from(r.range().start()) as usize == table_start)
                .unwrap_or(false)
        }) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (addr_row, row) in table.rows().enumerate() {
            if row.is_rule() {
                continue;
            }
            for (col, cell) in row.cells().enumerate() {
                let r = cell.content_range();
                out.push((
                    addr_row,
                    col,
                    (u32::from(r.start()) as usize, u32::from(r.end()) as usize),
                ));
            }
        }
        out
    }

    /// `(first_row_start, last_row_end_excl_newline)` for a table.
    pub(super) fn table_bounds(&mut self, table_start: usize) -> Option<(usize, usize)> {
        self.ensure_decorations();
        let doc = self.document.clone()?;
        let table = doc.tables().find(|t| {
            t.rows()
                .next()
                .map(|r| u32::from(orgcst::AstNode::range(&r).start()) as usize == table_start)
                .unwrap_or(false)
        })?;
        let last_start = table
            .rows()
            .last()
            .map(|r| u32::from(orgcst::AstNode::range(&r).start()) as usize)?;
        let text = self.buffer.snapshot();
        let last_end = text[last_start..]
            .find('\n')
            .map(|i| last_start + i)
            .unwrap_or(text.len());
        Some((table_start, last_end))
    }

    pub(super) fn set_table_edit_caret(
        &mut self,
        table_start: usize,
        row: usize,
        col: usize,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        self.buffer.collapse(crate::buffer::clamp_boundary(
            &self.buffer.snapshot(),
            offset,
        ));
        self.table_nav = Some(TableNav {
            table_start,
            row,
            col,
        });
        cx.notify();
    }

    /// Horizontal arrow handling at table edges (preview widget only):
    /// stepping left/right from just outside the widget — or from a
    /// raw pipe/space offset inside it — lands in the nearest cell
    /// instead of traversing invisible punctuation. Returns `true`
    /// when the keystroke was consumed.
    pub(super) fn enter_table_step(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        if self.source_mode {
            return false;
        }
        self.ensure_decorations();
        let caret = self.buffer.cursor();
        let text = self.buffer.snapshot();
        let doc = match self.document.clone() {
            Some(d) => d,
            None => return false,
        };
        // Candidate tables: caret inside the table's line span, or on
        // the line directly above (forward) / below (backward).
        for table in doc.tables() {
            let Some(first_row) = table.rows().next() else {
                continue;
            };
            let tstart = u32::from(orgcst::AstNode::range(&first_row).start()) as usize;
            let Some(last_row) = table.rows().last() else {
                continue;
            };
            let last_start = u32::from(orgcst::AstNode::range(&last_row).start()) as usize;
            let last_end = text[last_start..]
                .find('\n')
                .map(|i| last_start + i)
                .unwrap_or(text.len());
            let inside = caret >= tstart && caret <= last_end;
            let above = forward
                && caret + 1 < text.len()
                && text.as_bytes().get(caret) == Some(&b'\n')
                && tstart == caret + 1;
            let below = !forward
                && caret > 0
                && text.as_bytes().get(caret - 1) == Some(&b'\n')
                && last_end + 1 == caret;
            if !inside && !above && !below {
                continue;
            }
            let cells = self.table_all_cells(tstart);
            if cells.is_empty() {
                return false;
            }
            // Already inside a cell: let the normal handler run.
            // (This must come before the searches below: in the
            // last cell there is no cell starting at/after the
            // caret, and in the first cell none ending at/before
            // it — neither must read as "past the cell".)
            if cells
                .iter()
                .any(|(_, _, (rs, re))| caret >= *rs && caret <= *re)
            {
                return false;
            }
            if forward {
                // First cell boundary at or after the caret.
                if let Some((row, col, (rs, _))) =
                    cells.iter().find(|(_, _, (rs, _))| *rs >= caret).copied()
                {
                    self.set_table_edit_caret(tstart, row, col, rs, cx);
                    return true;
                }
                if inside {
                    // Past the last cell: exit to the next line start.
                    let off = text[caret..]
                        .find('\n')
                        .map(|i| caret + i + 1)
                        .unwrap_or(text.len());
                    self.table_nav = None;
                    self.buffer.collapse(off);
                    cx.notify();
                    return true;
                }
                return false;
            } else {
                if let Some((row, col, (_, re))) = cells
                    .iter()
                    .rev()
                    .find(|(_, _, (_, re))| *re <= caret)
                    .copied()
                {
                    self.set_table_edit_caret(tstart, row, col, re, cx);
                    return true;
                }
                if inside {
                    // Before the first cell: exit to the previous line end.
                    let off = if tstart > 0 && text.as_bytes()[tstart - 1] == b'\n' {
                        tstart - 1
                    } else {
                        tstart
                    };
                    self.table_nav = None;
                    self.buffer.collapse(off);
                    cx.notify();
                    return true;
                }
                return false;
            }
        }
        false
    }

    /// Previous/next (addr_row, col) in table reading order.
    pub(super) fn table_neighbor(
        &self,
        table_start: usize,
        row: usize,
        col: usize,
        forward: bool,
    ) -> Option<(usize, usize)> {
        let rows = self.table_data_rows(table_start);
        neighbor_in_rows(&rows, row, col, forward)
    }

    pub fn table_at_caret(&mut self) -> Option<(usize, usize)> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        let caret = self.buffer.cursor();
        for table in doc.tables() {
            let ts = {
                let r = table.range();
                u32::from(r.start()) as usize
            };
            // In-table means on an actual grid-row line: the orgcst
            // table range also spans trailing blank lines, and a
            // caret there is NOT in the table (RET must make a plain
            // newline, not a table row).
            let start = table
                .rows()
                .next()
                .map(|r| u32::from(r.range().start()) as usize)
                .unwrap_or(ts);
            let mut row_idx = 0usize;
            for row in table.rows() {
                let r = row.range();
                let row_start = u32::from(r.start()) as usize;
                let line_end = self
                    .buffer
                    .slice_to_string(row_start..)
                    .find('\n')
                    .map(|i| row_start + i)
                    .unwrap_or(self.buffer.len());
                if caret >= row_start && caret <= line_end {
                    return Some((start, row_idx));
                }
                row_idx += 1;
            }
        }
        None
    }

    /// `(table_start, line_start)` when the caret is on one of a
    /// table's `#+TBLFM:` lines (the lines directly after the grid).
    pub fn tblfm_at_caret(&mut self) -> Option<(usize, usize)> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        let caret = self.buffer.cursor();
        for table in doc.tables() {
            let tstart = table
                .rows()
                .next()
                .map(|r| u32::from(orgcst::AstNode::range(&r).start()) as usize)
                .unwrap_or(u32::from(table.range().start()) as usize);
            for kw in table.formulas() {
                let r = orgcst::AstNode::range(&kw);
                let (s, e) = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
                if caret >= s && caret <= e {
                    return Some((tstart, s));
                }
            }
        }
        None
    }

    /// The caret's table context, if any (see [`TableContext`]).
    pub fn table_context_at_caret(&mut self) -> Option<TableContext> {
        if let Some((table_start, line_start)) = self.tblfm_at_caret() {
            return Some(TableContext::FormulaLine {
                table_start,
                line_start,
            });
        }
        if let Some((table_start, addr_row, col, _)) = self.table_cell_at_caret() {
            return Some(TableContext::Cell {
                table_start,
                addr_row,
                col,
            });
        }
        self.table_at_caret()
            .map(|(table_start, addr_row)| TableContext::GridRow {
                table_start,
                addr_row,
            })
    }
}
