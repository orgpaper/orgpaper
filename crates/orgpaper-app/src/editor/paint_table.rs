use super::*;

pub(super) fn paint_table(
    view: &EditorView,
    tv: &TableVisual,
    origin: Point<Pixels>,
    cache: &LayoutCache,
    window: &mut Window,
    cx: &mut App,
) -> Option<(Bounds<Pixels>, Hsla)> {
    let theme = &view.theme;
    // One highlight source: `table_nav` when present, otherwise the
    // cell holding the text caret. (Previously both painted, so Tab
    // lit the old caret cell *and* the new nav cell.)
    let caret = view.buffer.cursor();
    let nav_here = view
        .table_nav
        .as_ref()
        .filter(|n| n.table_start == tv.table_start);
    let first_start = tv
        .grid
        .rows
        .first()
        .map(|r| r.range.0)
        .unwrap_or(tv.table_start);
    let last_end = tv
        .grid
        .rows
        .last()
        .map(|r| r.range.1)
        .unwrap_or(tv.table_start);
    // Row ranges may include the trailing newline; exclude it so a
    // caret on the line below isn't claimed by the table fallback.
    let last_end = if last_end > first_start
        && view.buffer.snapshot().as_bytes().get(last_end - 1) == Some(&b'\n')
    {
        last_end - 1
    } else {
        last_end
    };
    let caret_in_table_range = caret >= first_start && caret <= last_end;
    // Selection spanning beyond a single cell highlights the whole
    // table (selecting/deleting/copying a table is the useful unit).
    let (sel_a, sel_b) = view.buffer.selection_range();
    let mut within_single_cell = false;
    for ranges in tv.cell_ranges.iter().flatten() {
        for (rs, re) in ranges {
            if sel_a >= *rs && sel_b <= *re {
                within_single_cell = true;
            }
        }
    }
    let whole_table_selected =
        sel_b > sel_a && sel_a < last_end && sel_b > first_start && !within_single_cell;
    let mut caret_rect: Option<Bounds<Pixels>> = None;
    let mut caret_in_any_cell = false;
    let mut fallback: Option<(usize, Bounds<Pixels>)> = None;
    // The active cell is recorded during the loop and painted
    // last, on top of every other cell (Excel-style): its raw
    // text (markup markers visible while editing) can exceed
    // the column — by cookie/marker width or by the scaled-down
    // allocation in a narrow window — and must stay fully
    // visible instead of being clipped at the column border or
    // overpainted by the following cells/rows.
    struct ActivePaint {
        x: f32,
        y: Pixels,
        w: f32,
        h: f32,
        highlighted: bool,
        text: String,
        rs: usize,
        caret_local: usize,
        sel: (usize, usize),
        wraps: bool,
        cap: usize,
    }
    let mut active_paint: Option<ActivePaint> = None;
    let mut y = origin.y;
    let hover_here = view
        .hover_table
        .filter(|(ts, _)| *ts == tv.table_start)
        .map(|(_, h)| h);
    let header_addr = tv.header_addr;
    for (ri, row) in tv.grid.rows.iter().enumerate() {
        let rh = tv.row_heights.get(ri).copied().unwrap_or(30.0);
        if row.rule {
            // Header separator: slightly thicker line under the header.
            let total_w: f32 = tv.col_widths.iter().sum();
            if whole_table_selected {
                window.paint_quad(fill(
                    Bounds::new(point(origin.x, y), size(px(total_w), px(rh))),
                    theme.selection,
                ));
            }
            let q = Bounds::new(point(origin.x, y + px(5.0)), size(px(total_w), px(2.0)));
            window.paint_quad(fill(q, theme.border));
            if hover_here == Some(TableHover::RuleBand(ri)) {
                let total_w2: f32 = tv.col_widths.iter().sum();
                let mut hl = theme.accent;
                hl.a = 0.4;
                window.paint_quad(fill(
                    Bounds::new(point(origin.x, y), size(px(total_w2), px(rh))),
                    hl,
                ));
            }
            y += px(rh);
            continue;
        }
        let is_header = Some(row.addr_row) == header_addr;
        // Row background.
        let total_w: f32 = tv.col_widths.iter().sum();
        window.paint_quad(fill(
            Bounds::new(point(origin.x, y), size(px(total_w), px(rh))),
            if whole_table_selected {
                theme.selection
            } else if row.addr_row % 2 == 0 {
                theme.bg
            } else {
                theme.table_alt
            },
        ));
        for (ci, cell) in row.cells.iter().enumerate() {
            let cw = tv.col_widths.get(ci).copied().unwrap_or(48.0);
            let cx0 = tv.col_x.get(ci).copied().unwrap_or(0.0);
            let raw_range = tv.cell_range(row.addr_row, ci);
            // Active = caret within the full pipe-to-pipe segment
            // (typed trailing spaces stay in the segment even though
            // the trimmed content range excludes them).
            let seg_range = raw_range.map(|(rs, re)| {
                let text = view.buffer.snapshot();
                let s0 = text[..rs].rfind('|').map(|i| i + 1).unwrap_or(rs);
                let e0 = text[re..].find('|').map(|i| re + i).unwrap_or(re);
                (s0, e0)
            });
            let is_active = matches!(seg_range, Some((s0, e0)) if caret >= s0 && caret <= e0);
            let selected = match nav_here {
                Some(n) => n.row == row.addr_row && n.col == ci,
                None => is_active,
            };
            if selected {
                window.paint_quad(fill(
                    Bounds::new(point(origin.x + px(cx0), y), size(px(cw), px(rh))),
                    theme.selection,
                ));
            }
            // For the active cell, paint its trimmed content
            // range (extended over the caret/selection in the
            // padding), never the raw pipe-to-pipe segment: the
            // segment's alignment padding would otherwise paint
            // as leading spaces and push typed text into the
            // middle of the cell.
            let raw_range = if is_active {
                seg_range.map(|seg| {
                    let content = raw_range.unwrap_or(seg);
                    active_cell_range(&view.buffer.snapshot(), seg, content, caret, (sel_a, sel_b))
                })
            } else {
                raw_range
            };
            // Inactive cells show the full text; cookie tokens are
            // painted faint (visible but unobtrusive). The active
            // cell shows raw text in ink (editing).
            let display_text: String = shape_safe(&if is_active {
                raw_range
                    .map(|(rs, re)| view.buffer.slice_to_string(rs..re))
                    .unwrap_or_else(|| cell.clone())
            } else {
                cell.clone()
            });
            let fnt = font(crate::theme::DOC_FONT, gpui::FontWeight::NORMAL);
            let runs: Vec<TextRun> = if is_active {
                vec![TextRun {
                    len: display_text.len(),
                    font: fnt.clone(),
                    color: theme.ink,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }]
            } else {
                cookie_segments(&display_text)
                    .iter()
                    .map(|(seg, tok)| TextRun {
                        len: seg.len(),
                        font: fnt.clone(),
                        color: if *tok { theme.faint } else { theme.ink },
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    })
                    .collect()
            };
            let line = window.text_system().shape_line(
                SharedString::from(display_text.clone()),
                px(14.5),
                &runs,
                None,
            );
            // Active cell: record it for the overlay pass after
            // the loop (painted last, on top of all neighbours)
            // and skip the in-place painting below.
            if is_active {
                caret_in_any_cell = true;
                if let Some((rs, re)) = raw_range {
                    let raw = view.buffer.slice_to_string(rs..re);
                    let cap = tv.col_cap_chars(ci);
                    active_paint = Some(ActivePaint {
                        x: cx0,
                        y,
                        w: cw,
                        h: rh,
                        highlighted: selected,
                        text: raw.to_string(),
                        rs,
                        caret_local: caret.saturating_sub(rs),
                        sel: (sel_a, sel_b),
                        wraps: UnicodeWidthStr::width(raw.as_str()) > cap,
                        cap,
                    });
                }
                if ci + 1 < row.cells.len() {
                    window.paint_quad(fill(
                        Bounds::new(point(origin.x + px(cx0 + cw), y), size(px(1.0), px(rh))),
                        theme.border,
                    ));
                }
                continue;
            }
            if caret_in_table_range {
                // Caret on raw pipes/spaces between cells: remember
                // the nearest cell boundary so the caret stays visible
                // instead of vanishing inside the widget.
                if let Some((rs, re)) = raw_range {
                    let boundary = if caret < rs { rs } else { re };
                    let dist = caret.abs_diff(boundary);
                    // Wrapped cell: the end boundary sits at the end
                    // of the last visual line, not past the cell.
                    let (bx, by) = if boundary == rs {
                        (cx0 + 8.0, 7.0)
                    } else {
                        let cap = tv.col_cap_chars(ci);
                        let visible = cell_visible_text(
                            &view.buffer.snapshot(),
                            raw_range,
                            &display_text,
                            &tv.markups,
                            &tv.links,
                        );
                        if UnicodeWidthStr::width(visible.as_str()) > cap {
                            let wrapped = wrap_cell_text(&visible, cap);
                            let last = shape_safe(&wrapped.last().cloned().unwrap_or_default());
                            let lrun = TextRun {
                                len: last.len(),
                                font: fnt.clone(),
                                color: theme.ink,
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let last_line = window.text_system().shape_line(
                                SharedString::from(last),
                                px(14.5),
                                &[lrun],
                                None,
                            );
                            let tw = f32::from(last_line.width());
                            let align = if is_header {
                                ColAlign::Left
                            } else {
                                tv.aligns.get(ci).copied().unwrap_or(ColAlign::Left)
                            };
                            let tx = match align {
                                ColAlign::Right => cx0 + cw - 8.0 - tw,
                                ColAlign::Center => cx0 + ((cw - tw) / 2.0).max(8.0),
                                ColAlign::Left => cx0 + 8.0,
                            };
                            (
                                tx + tw,
                                7.0 + (wrapped.len().saturating_sub(1)) as f32 * 19.0,
                            )
                        } else {
                            (cx0 + 8.0 + f32::from(line.width()), 7.0)
                        }
                    };
                    let rect = Bounds::new(
                        point(origin.x + px(bx), y + px(by)),
                        size(px(2.0), px(16.0)),
                    );
                    if fallback.as_ref().map(|(d, _)| dist < *d).unwrap_or(true) {
                        fallback = Some((dist, rect));
                    }
                }
            }
            // Text placement: the active cell shows raw text flowing
            // from the left padding (caret math depends on it);
            // inactive cells follow column alignment and wrap when
            // the visible text exceeds the column's wrap cap.
            // Header cells stay left-aligned (like org-table-align);
            // the numeric auto rule applies to data cells.
            let align = if is_header {
                ColAlign::Left
            } else {
                tv.aligns.get(ci).copied().unwrap_or(ColAlign::Left)
            };
            let align_x = |tw: f32| -> f32 {
                match align {
                    ColAlign::Right => cx0 + cw - 8.0 - tw,
                    ColAlign::Center => cx0 + ((cw - tw) / 2.0).max(8.0),
                    ColAlign::Left => cx0 + 8.0,
                }
            };
            let cap = tv.col_cap_chars(ci);
            if is_active {
                let tx = cx0 + 8.0;
                let _ = line.paint(
                    point(origin.x + px(tx), y + px(7.0)),
                    px(16.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            } else {
                // Inactive: styled segments (markup markers hidden,
                // emphasis styled like in body text), wrapped to
                // the column cap; cookie tokens ride faintly after
                // the last line.
                let (segs, tokens) = cell_styled_segments(
                    &view.buffer.snapshot(),
                    raw_range,
                    &display_text,
                    &tv.markups,
                    &tv.links,
                );
                let visible: String = segs.iter().map(|s| s.text.as_str()).collect();
                let ranges = wrap_cell_ranges(&visible, cap);
                let mut last_end_x = cx0 + 8.0;
                let nlines = ranges.len();
                for (li, &(ls, le)) in ranges.iter().enumerate() {
                    let runs = cell_line_runs(&visible, &segs, ls, le, theme, view.source_mode);
                    let wl_line = window.text_system().shape_line(
                        SharedString::from(visible[ls..le].to_string()),
                        px(14.5),
                        &runs,
                        None,
                    );
                    let tw = f32::from(wl_line.width());
                    let tx = align_x(tw);
                    if li + 1 == nlines {
                        last_end_x = tx + tw;
                    }
                    let _ = wl_line.paint(
                        point(origin.x + px(tx), y + px(7.0 + li as f32 * 19.0)),
                        px(16.0),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
                // Faint cookie tokens after the last line (aligned
                // into the cell when there is no visible text).
                let last_y = y + px(7.0 + (nlines.saturating_sub(1)) as f32 * 19.0);
                let mut token_lines: Vec<(gpui::ShapedLine, f32)> = Vec::new();
                let mut token_total = 0.0f32;
                for tok_text in &tokens {
                    let trun = TextRun {
                        len: tok_text.len(),
                        font: fnt.clone(),
                        color: theme.faint,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let tline = window.text_system().shape_line(
                        SharedString::from(tok_text.clone()),
                        px(14.5),
                        &[trun],
                        None,
                    );
                    let tw = f32::from(tline.width());
                    token_total += tw + 4.0;
                    token_lines.push((tline, tw));
                }
                let mut tx = if visible.is_empty() {
                    align_x(token_total.max(0.0))
                } else {
                    last_end_x + 4.0
                };
                for (tline, tw) in token_lines {
                    let _ = tline.paint(
                        point(origin.x + px(tx), last_y),
                        px(16.0),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                    tx += tw + 4.0;
                }
            }
            // Cell right border (skipped for the last column: the
            // outer frame draws that edge, else it doubles thick).
            if ci + 1 < row.cells.len() {
                window.paint_quad(fill(
                    Bounds::new(point(origin.x + px(cx0 + cw), y), size(px(1.0), px(rh))),
                    theme.border,
                ));
            }
        }
        // Thin separator under this row (rules draw their own line).
        let next_is_rule = tv.grid.rows.get(ri + 1).map(|r| r.rule).unwrap_or(false);
        if ri + 1 < tv.grid.rows.len() && !next_is_rule {
            let total_w: f32 = tv.col_widths.iter().sum();
            let (sep_color, sep_h) = if hover_here == Some(TableHover::RowBoundary(ri)) {
                let mut c = theme.accent;
                c.a = 0.6;
                (c, 2.0)
            } else {
                (theme.border, 1.0)
            };
            window.paint_quad(fill(
                Bounds::new(
                    point(origin.x, y + px(rh - sep_h)),
                    size(px(total_w), px(sep_h)),
                ),
                sep_color,
            ));
        }
        y += px(rh);
    }
    // Outer frame: thin lines on all four sides, like the frame
    // dividers between windows.
    let total_w: f32 = tv.col_widths.iter().sum();
    let total_h = f32::from(y - origin.y);
    window.paint_quad(fill(
        Bounds::new(point(origin.x, origin.y), size(px(total_w), px(1.0))),
        theme.border,
    ));
    window.paint_quad(fill(
        Bounds::new(point(origin.x, y - px(1.0)), size(px(total_w), px(1.0))),
        theme.border,
    ));
    window.paint_quad(fill(
        Bounds::new(point(origin.x, origin.y), size(px(1.0), px(total_h))),
        theme.border,
    ));
    window.paint_quad(fill(
        Bounds::new(
            point(origin.x + px(total_w - 1.0), origin.y),
            size(px(1.0), px(total_h)),
        ),
        theme.border,
    ));
    // Hover affordance on the outer edges (not the top): accent bar
    // + a "+" at the middle — click inserts a column/row there.
    if let Some(hover) = hover_here {
        let mut bar = theme.accent;
        bar.a = 0.55;
        let (bx, by, bw, bh) = match hover {
            TableHover::Left => (origin.x, origin.y, px(3.0), px(total_h)),
            TableHover::Right => (origin.x + px(total_w - 3.0), origin.y, px(3.0), px(total_h)),
            TableHover::Top => (origin.x, origin.y, px(total_w), px(3.0)),
            TableHover::Bottom => (origin.x, y - px(3.0), px(total_w), px(3.0)),
            TableHover::RuleBand(_) | TableHover::RowBoundary(_) => {
                (origin.x, origin.y, px(0.0), px(0.0))
            }
        };
        if bw > px(0.0) {
            window.paint_quad(fill(Bounds::new(point(bx, by), size(bw, bh)), bar));
            let prun = TextRun {
                len: 1,
                font: font(crate::theme::DOC_FONT, gpui::FontWeight::BOLD),
                color: theme.accent,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let plus =
                window
                    .text_system()
                    .shape_line(SharedString::from("+"), px(16.0), &[prun], None);
            let pw = f32::from(plus.width());
            let (pxx, pyy) = match hover {
                TableHover::Bottom => (origin.x + px((total_w - pw) / 2.0), y - px(26.0)),
                TableHover::Top => (origin.x + px((total_w - pw) / 2.0), origin.y + px(4.0)),
                _ => (
                    bx + px((f32::from(bw) - pw) / 2.0) - px(1.0),
                    origin.y + px((total_h - 16.0) / 2.0),
                ),
            };
            let _ = plus.paint(point(pxx, pyy), px(16.0), TextAlign::Left, None, window, cx);
        }
    }
    // Active-cell overlay: repaint the cell being edited on top
    // of everything (neighbours, borders, frame) so its full raw
    // text stays visible. Wrapped cells get a background covering
    // all their visual lines (which may extend past the row the
    // height allocation reserved, since markers count here but
    // not there); single-line cells widen to the right over the
    // following columns, scrolling horizontally to keep the
    // caret visible when even the table edge is not enough.
    if let Some(ap) = active_paint {
        caret_in_any_cell = true;
        let fnt = font(crate::theme::DOC_FONT, gpui::FontWeight::NORMAL);
        let bg = if ap.highlighted {
            theme.selection
        } else {
            theme.table_alt
        };
        let outline =
            |window: &mut Window, x: f32, y: Pixels, w: f32, h: f32, color: Hsla, cx: &mut App| {
                let _ = cx;
                window.paint_quad(fill(
                    Bounds::new(point(origin.x + px(x), y), size(px(w), px(1.0))),
                    color,
                ));
                window.paint_quad(fill(
                    Bounds::new(
                        point(origin.x + px(x), y + px(h - 1.0)),
                        size(px(w), px(1.0)),
                    ),
                    color,
                ));
                window.paint_quad(fill(
                    Bounds::new(point(origin.x + px(x), y), size(px(1.0), px(h))),
                    color,
                ));
                window.paint_quad(fill(
                    Bounds::new(point(origin.x + px(x + w - 1.0), y), size(px(1.0), px(h))),
                    color,
                ));
            };
        if ap.wraps {
            let ranges = wrap_cell_ranges(&ap.text, ap.cap);
            let nlines = ranges.len().max(1);
            let rect_h = ap.h.max(7.0 + nlines as f32 * 19.0 + 4.0);
            window.paint_quad(fill(
                Bounds::new(point(origin.x + px(ap.x), ap.y), size(px(ap.w), px(rect_h))),
                bg,
            ));
            outline(window, ap.x, ap.y, ap.w, rect_h, theme.border, cx);
            let raw = ap.text.clone();
            for (li, (ls, le)) in ranges.iter().enumerate() {
                let seg_text = shape_safe(&raw[*ls..*le]);
                let srun = TextRun {
                    len: seg_text.len(),
                    font: fnt.clone(),
                    color: theme.ink,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let seg_line = window.text_system().shape_line(
                    SharedString::from(seg_text),
                    px(14.5),
                    &[srun],
                    None,
                );
                let ly = ap.y + px(7.0 + li as f32 * 19.0);
                let gap_end = ranges.get(li + 1).map(|r| r.0).unwrap_or(raw.len());
                let x_at = |off: usize, window: &mut Window| -> f32 {
                    if off <= *le {
                        f32::from(seg_line.x_for_index(off.saturating_sub(*ls)))
                    } else {
                        let gap = shape_safe(&raw[*le..off.min(raw.len())]);
                        f32::from(seg_line.width())
                            + trailing_run_width(window, &fnt, theme.ink, &gap)
                    }
                };
                if ap.highlighted {
                    let ia = ap.sel.0.max(ap.rs + ls);
                    let ib = ap.sel.1.min(ap.rs + gap_end);
                    if ib > ia {
                        let mut sel_color = theme.accent;
                        sel_color.a = 0.45;
                        let x0 = x_at(ia - ap.rs, window);
                        let x1 = x_at(ib - ap.rs, window);
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + px(ap.x + 8.0 + x0), ly),
                                size(px((x1 - x0).max(0.0)), px(19.0)),
                            ),
                            sel_color,
                        ));
                    }
                }
                let _ = seg_line.paint(
                    point(origin.x + px(ap.x + 8.0), ly),
                    px(16.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                if visual_line_index(&ranges, ap.caret_local) == li {
                    let cxpos = x_at(ap.caret_local, window);
                    caret_rect = Some(Bounds::new(
                        point(origin.x + px(ap.x + 8.0 + cxpos), ly),
                        size(px(2.0), px(16.0)),
                    ));
                }
            }
            if caret_rect.is_none() {
                caret_rect = Some(Bounds::new(
                    point(origin.x + px(ap.x + 8.0), ap.y + px(7.0)),
                    size(px(2.0), px(16.0)),
                ));
            }
        } else {
            let text = shape_safe(&ap.text);
            let run = TextRun {
                len: text.len(),
                font: fnt.clone(),
                color: theme.ink,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(
                SharedString::from(text.clone()),
                px(14.5),
                &[run],
                None,
            );
            let tw = f32::from(line.width());
            let caret_x = shaped_x_for_offset(
                window,
                &fnt,
                theme.ink,
                &line,
                &text,
                ap.caret_local.min(text.len()),
            );
            // Widen rightwards over following columns, up to the
            // table's right edge or the window edge (whichever
            // comes first); scroll inside that span for longer
            // text so the caret stays in view.
            let table_right = (total_w - ap.x).max(ap.w);
            let win_right = (f32::from(cache.bounds.right() - origin.x) - ap.x).max(ap.w);
            let limit = table_right.min(win_right).max(17.0);
            let bg_w = (tw + 16.0).min(limit).max(ap.w.min(limit));
            let avail = (bg_w - 16.0).max(1.0);
            let scroll = (caret_x + 2.0 - avail).max(0.0).min((tw - avail).max(0.0));
            window.paint_quad(fill(
                Bounds::new(point(origin.x + px(ap.x), ap.y), size(px(bg_w), px(ap.h))),
                bg,
            ));
            outline(window, ap.x, ap.y, bg_w, ap.h, theme.border, cx);
            // Visible substring only: painting the full shaped
            // line would spill past the overlay on both sides.
            let raw_start = line.closest_index_for_x(px(scroll)).min(text.len());
            let raw_end = line
                .closest_index_for_x(px(scroll + avail))
                .min(text.len())
                .max(raw_start);
            let vis_start = (raw_start..=raw_end)
                .find(|i| text.is_char_boundary(*i))
                .unwrap_or(raw_start);
            let vis_end = (raw_start..=raw_end)
                .rev()
                .find(|i| text.is_char_boundary(*i))
                .unwrap_or(raw_end);
            let sub = &text[vis_start..vis_end];
            let srun = TextRun {
                len: sub.len(),
                font: fnt.clone(),
                color: theme.ink,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let sub_line = window.text_system().shape_line(
                SharedString::from(sub.to_string()),
                px(14.5),
                &[srun],
                None,
            );
            let sub_x0 = f32::from(line.x_for_index(vis_start));
            let text_x = ap.x + 8.0 + (sub_x0 - scroll).max(0.0);
            if ap.highlighted {
                let ia = ap.sel.0.max(ap.rs);
                let ib = ap.sel.1.min(ap.rs + text.len());
                if ib > ia {
                    let mut sel_color = theme.accent;
                    sel_color.a = 0.45;
                    let x0 = shaped_x_for_offset(window, &fnt, theme.ink, &line, &text, ia - ap.rs)
                        .clamp(scroll, scroll + avail);
                    let x1 = shaped_x_for_offset(window, &fnt, theme.ink, &line, &text, ib - ap.rs)
                        .clamp(scroll, scroll + avail);
                    if x1 > x0 {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(origin.x + px(ap.x + 8.0 + x0 - scroll), ap.y),
                                size(px(x1 - x0), px(ap.h)),
                            ),
                            sel_color,
                        ));
                    }
                }
            }
            let _ = sub_line.paint(
                point(origin.x + px(text_x), ap.y + px(7.0)),
                px(16.0),
                TextAlign::Left,
                None,
                window,
                cx,
            );
            caret_rect = Some(Bounds::new(
                point(origin.x + px(ap.x + 8.0 + caret_x - scroll), ap.y + px(7.0)),
                size(px(2.0), px(16.0)),
            ));
        }
    }
    if let Some(rect) = caret_rect {
        return Some((rect, theme.accent));
    }
    if !caret_in_any_cell {
        if let Some((_, rect)) = fallback {
            return Some((rect, theme.accent));
        }
    }
    None
}

/// Shaped width of one run of `text` at the table font size.
fn shaped_run_width(window: &mut Window, fnt: &gpui::Font, color: Hsla, text: &str) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let run = TextRun {
        len: text.len(),
        font: fnt.clone(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(14.5),
        &[run],
        None,
    );
    f32::from(line.width())
}

/// Width of a whitespace run that sits at a shaped line's end.
/// Shaping the run on its own (or at the end of a word) can trim
/// it to nothing, so bracket it with sentinel letters and
/// subtract the sentinel-only width.
fn trailing_run_width(window: &mut Window, fnt: &gpui::Font, color: Hsla, gap: &str) -> f32 {
    if gap.is_empty() {
        return 0.0;
    }
    let bracketed = format!("a{gap}a");
    let extra = shaped_run_width(window, fnt, color, &bracketed)
        - shaped_run_width(window, fnt, color, "aa");
    extra.max(0.0)
}

/// X for byte offset `off` in a shaped table line, advancing over
/// a trailing-space run ending at `off` (which `x_for_index`
/// leaves glued to the preceding word).
fn shaped_x_for_offset(
    window: &mut Window,
    fnt: &gpui::Font,
    color: Hsla,
    line: &gpui::ShapedLine,
    text: &str,
    off: usize,
) -> f32 {
    let off = off.min(text.len());
    let Some(upto) = text.get(..off) else {
        return f32::from(line.x_for_index(off));
    };
    let trimmed = upto.trim_end_matches(' ');
    let base = f32::from(line.x_for_index(trimmed.len()));
    if trimmed.len() == off {
        base
    } else {
        base + trailing_run_width(window, fnt, color, &upto[trimmed.len()..])
    }
}

// ---------------------------------------------------------------------------
// Render + input handler
// ---------------------------------------------------------------------------
