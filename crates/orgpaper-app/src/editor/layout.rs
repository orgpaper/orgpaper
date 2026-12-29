use super::*;

/// The fold whose header/begin line contains `caret`, if any.
/// Every fold's `key` is its header line's start (heading line,
/// block `#+begin_…` line, drawer opener), so TAB toggles only
/// from that one line — not from the body the fold hides.
pub(super) fn fold_key_on_caret_line(
    folds: &[FoldRange],
    lines: &[LineDeco],
    caret: usize,
) -> Option<usize> {
    for f in folds {
        let header_line_end = lines
            .iter()
            .find(|l| l.src_start == f.key)
            .map(|l| l.src_end)
            .unwrap_or(f.key);
        if caret >= f.key && caret <= header_line_end {
            return Some(f.key);
        }
    }
    None
}

/// Active folds as merged `[start, end)` hidden intervals, each
/// with the outermost fold's key (its header line stays visible).
/// Nested folds merge into their parent so a snap out of a folded
/// subtree lands past the whole subtree, not inside the next
/// nested fold.
pub(super) fn merged_fold_intervals(
    folds: &[FoldRange],
    active: &HashSet<usize>,
) -> Vec<(usize, usize, usize)> {
    let mut ivs: Vec<(usize, usize, usize)> = folds
        .iter()
        .filter(|f| active.contains(&f.key))
        .map(|f| (f.start, f.end, f.key))
        .collect();
    ivs.sort_unstable();
    let mut merged: Vec<(usize, usize, usize)> = Vec::with_capacity(ivs.len());
    for (s, e, k) in ivs {
        if let Some(last) = merged.last_mut() {
            if s < last.1 {
                if e > last.1 {
                    last.1 = e;
                }
                continue;
            }
        }
        merged.push((s, e, k));
    }
    merged
}

/// Is `src_start` hidden by any merged fold interval?
pub(super) fn fold_hidden(intervals: &[(usize, usize, usize)], src_start: usize) -> bool {
    let i = intervals.partition_point(|&(s, _, _)| s <= src_start);
    i > 0 && src_start < intervals[i - 1].1
}

/// Snap a forward-motion landing out of a folded interval: the
/// first visible line at/after the interval end, or the end of
/// the last visible line when the fold runs to the buffer end.
/// Identity when `pos` is already visible. This keeps Right,
/// word/paragraph-forward and End from stranding the caret
/// inside folded (unpainted) text.
pub(super) fn snap_pos_forward(
    pos: usize,
    intervals: &[(usize, usize, usize)],
    lines: &[LineDeco],
) -> usize {
    let Some(&(_, end, _)) = intervals.iter().find(|&&(s, e, _)| pos >= s && pos < e) else {
        return pos;
    };
    for l in lines {
        if l.src_start >= end && !fold_hidden(intervals, l.src_start) {
            return l.src_start;
        }
    }
    lines
        .iter()
        .rev()
        .find(|l| !fold_hidden(intervals, l.src_start))
        .map(|l| l.src_end)
        .unwrap_or(pos)
}

/// Snap a backward-motion landing out of a folded interval: the
/// end of the interval's header line (the visible fold-chip
/// boundary). Identity when `pos` is already visible.
pub(super) fn snap_pos_backward(
    pos: usize,
    intervals: &[(usize, usize, usize)],
    lines: &[LineDeco],
) -> usize {
    let Some(&(_, _, key)) = intervals.iter().find(|&&(s, e, _)| pos >= s && pos < e) else {
        return pos;
    };
    lines
        .iter()
        .find(|l| l.src_start == key)
        .map(|l| l.src_end)
        .unwrap_or(key)
}

pub(super) fn build_layout(
    view: &mut EditorView,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    _cx: &mut App,
) -> Rc<LayoutCache> {
    let dec = view.decorations.clone().expect("decorations ensured");
    let bw = f32::from(bounds.right() - bounds.left());
    let bh = f32::from(bounds.bottom() - bounds.top());
    // Gutter columns packed with one equal gap between neighbours:
    // `[chevron][gap][numbers][gap][text]` (numbers column dropped
    // when off: `[chevron][gap][text]`). The numbers column is sized
    // by the widest number actually shaped, so the chevron keeps the
    // same distance to the numbers column at any file length; the
    // text column shifts right (and narrows) to make room.
    let numbers_w = if view.line_numbers {
        let max_num = dec.lines.len().max(1).to_string();
        let run = TextRun {
            len: max_num.len(),
            font: window.text_style().font(),
            color: view.theme.faint,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window.text_system().shape_line(
            SharedString::from(max_num.clone()),
            px(12.0),
            &[run],
            None,
        );
        f32::from(shaped.x_for_index(max_num.len())) + GUTTER_GAP
    } else {
        0.0
    };
    let gutter_w = numbers_w + GUTTER_GAP + CHEVRON_W;
    let content_w = (bw - PAGE_PAD_X * 2.0 - gutter_w)
        .min(PAGE_MAX_WIDTH)
        .max(120.0);
    let content_x = (bw - content_w - gutter_w) / 2.0 + gutter_w;
    // ---- Phase A: enumerate visible entries and their heights,
    // shaping nothing. Heights come from the shape/table caches when
    // available, else from cheap estimates (wrapped-row counts from
    // display lengths, table rows at a nominal height). Folded lines
    // are skipped via merged fold intervals (binary search) instead
    // of the old per-line scan over every fold.
    let mut fold_intervals: Vec<(usize, usize)> = dec
        .folds
        .iter()
        .filter(|f| view.folds.contains(&f.key))
        .map(|f| (f.start, f.end))
        .collect();
    fold_intervals.sort_unstable();
    let mut merged_folds: Vec<(usize, usize)> = Vec::with_capacity(fold_intervals.len());
    for (s, e) in fold_intervals {
        if let Some(last) = merged_folds.last_mut() {
            if s <= last.1 {
                if e > last.1 {
                    last.1 = e;
                }
                continue;
            }
        }
        merged_folds.push((s, e));
    }
    let is_hidden = |src_start: usize| -> bool {
        let i = merged_folds.partition_point(|&(s, _)| s <= src_start);
        i > 0 && src_start < merged_folds[i - 1].1
    };
    let fold_keys: HashSet<usize> = dec.folds.iter().map(|f| f.key).collect();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PhaseKind {
        Text,
        Table,
        Image,
        Transclude,
    }
    struct PhaseEntry {
        kind: PhaseKind,
        line_idx: usize,
        line_end: usize,
        table_start: usize,
        src_start: usize,
        src_end: usize,
        height: f32,
        shape_key: Option<(u64, u64, u32)>,
        image: Option<ImageLineInfo>,
        /// `Decorations::transcludes` index for `PhaseKind::Transclude`.
        block_idx: Option<usize>,
    }

    let caret = view.buffer.cursor();
    let (sel_a, sel_b) = view.buffer.selection_range();
    let mut phases: Vec<PhaseEntry> = Vec::new();
    let mut idx = 0usize;
    while idx < dec.lines.len() {
        let line = &dec.lines[idx];
        if is_hidden(line.src_start) {
            idx += 1;
            continue;
        }
        // Table widget: the whole table is one entry. Group the
        // consecutive dec lines belonging to it.
        if !view.source_mode {
            if let BlockClass::Table { table_start } = line.block {
                let mut end_idx = idx + 1;
                while end_idx < dec.lines.len() {
                    match dec.lines[end_idx].block {
                        BlockClass::Table { table_start: ts } if ts == table_start => {
                            end_idx += 1;
                        }
                        _ => break,
                    }
                }
                let table_end = dec.lines[end_idx - 1].src_end;
                let height = view
                    .cached_table_height(table_start, table_end, content_w)
                    .unwrap_or_else(|| (end_idx - idx) as f32 * 28.0 + 8.0);
                phases.push(PhaseEntry {
                    kind: PhaseKind::Table,
                    line_idx: idx,
                    line_end: end_idx,
                    table_start,
                    src_start: line.src_start,
                    src_end: table_end,
                    height,
                    shape_key: None,
                    image: None,
                    block_idx: None,
                });
                idx = end_idx;
                continue;
            }
        }
        // `#+transclude:` directive line: the line itself is text;
        // its read-only target content follows as one Transclude
        // entry (never in source mode, never while folded — the fold
        // hides the virtual lines, the directive line stays).
        if !view.source_mode
            && !view.folds.contains(&line.src_start)
            && let Some(bi) = dec
                .transcludes
                .iter()
                .position(|b| b.anchor == line.src_start)
        {
            let key = view.shape_key(line, content_w);
            let height = view
                .shaped_height(&key)
                .unwrap_or_else(|| view.estimate_text_height(line, content_w));
            phases.push(PhaseEntry {
                kind: PhaseKind::Text,
                line_idx: idx,
                line_end: idx + 1,
                table_start: 0,
                src_start: line.src_start,
                src_end: line.src_end,
                height,
                shape_key: Some(key),
                image: None,
                block_idx: None,
            });
            // An empty target contributes no entry: Down from the
            // directive line then lands on the next physical line
            // instead of dead-ending on an invisible block. An
            // unreadable target keeps its single error line.
            let n_rows = match &dec.transcludes[bi].lines {
                Some(lines) => lines.len(),
                None => 1,
            };
            if n_rows > 0 {
                phases.push(PhaseEntry {
                    kind: PhaseKind::Transclude,
                    line_idx: idx,
                    line_end: idx + 1,
                    table_start: 0,
                    src_start: line.src_start,
                    src_end: line.src_end,
                    height: n_rows as f32 * TRANS_LINE_HEIGHT,
                    shape_key: None,
                    image: None,
                    block_idx: Some(bi),
                });
            }
            idx += 1;
            continue;
        }
        // Standalone image line. When the caret/selection touches
        // the line, fall through to the raw text line so the Org
        // link stays editable (13.3). Missing files still get an
        // Image entry — Phase B paints them as a placeholder box.
        if matches!(line.block, BlockClass::Body) && !view.source_mode {
            let touched = (caret >= line.src_start && caret <= line.src_end)
                || (sel_b > line.src_start && sel_a < line.src_end);
            if !touched {
                if let Some(info) = view.image_line_info(line) {
                    let caption_h = if info.caption.is_some() { 20.0 } else { 0.0 };
                    let height = view
                        .image_disp_size(&info.path, content_w)
                        .map(|(_, h)| h + 12.0 + caption_h)
                        .unwrap_or(96.0 + 12.0 + caption_h);
                    phases.push(PhaseEntry {
                        kind: PhaseKind::Image,
                        line_idx: idx,
                        line_end: idx + 1,
                        table_start: 0,
                        src_start: line.src_start,
                        src_end: line.src_end,
                        height,
                        shape_key: None,
                        image: Some(info),
                        block_idx: None,
                    });
                    idx += 1;
                    continue;
                }
            }
        }
        let key = view.shape_key(line, content_w);
        let height = view
            .shaped_height(&key)
            .unwrap_or_else(|| view.estimate_text_height(line, content_w));
        phases.push(PhaseEntry {
            kind: PhaseKind::Text,
            line_idx: idx,
            line_end: idx + 1,
            table_start: 0,
            src_start: line.src_start,
            src_end: line.src_end,
            height,
            shape_key: Some(key),
            image: None,
            block_idx: None,
        });
        idx += 1;
    }

    // ---- Phase B: shape only entries in or near the viewport. ----
    // The shaped range is the viewport plus one screen of margin on
    // each side (absorbs height-estimate error so lines that become
    // visible are always real), expanded contiguously to the caret
    // entry when the caret jumped outside it (search, page moves):
    // those lines' heights become exact before the caret-visibility
    // adjustment below reads them. Everything else stays a
    // placeholder carrying its estimated height — paint culls
    // off-screen entries, and hit-testing only ever sees visible
    // ones, which are shaped by construction.
    let view_top = view.scroll_y;
    let view_bot = view.scroll_y + bh;
    let margin_top = view_top - bh;
    let margin_bot = view_bot + bh;
    let mut y_ests: Vec<f32> = Vec::with_capacity(phases.len());
    {
        let mut y_est = PAGE_PAD_TOP;
        for ph in &phases {
            y_ests.push(y_est);
            y_est += ph.height;
        }
    }
    let mut shaped: Vec<bool> = vec![false; phases.len()];
    for (i, ph) in phases.iter().enumerate() {
        shaped[i] = y_ests[i] + ph.height > margin_top && y_ests[i] < margin_bot;
    }
    if let Some(ci) = phases
        .iter()
        .position(|ph| caret >= ph.src_start && caret <= ph.src_end)
    {
        let in_margin = y_ests[ci] + phases[ci].height > margin_top && y_ests[ci] < margin_bot;
        if !in_margin {
            // First phase intersecting the actual viewport (by estimate).
            let mut anchor = ci;
            for (i, ph) in phases.iter().enumerate() {
                if y_ests[i] + ph.height > view_top && y_ests[i] < view_bot {
                    anchor = i;
                    break;
                }
            }
            let (lo, hi) = if ci < anchor {
                (ci, anchor)
            } else {
                (anchor, ci)
            };
            for s in shaped.iter_mut().take(hi + 1).skip(lo) {
                *s = true;
            }
        }
        shaped[ci] = true;
    }

    enum HitSource {
        Text {
            line_idx: usize,
        },
        Table {
            tv: Rc<TableVisual>,
            table_start: usize,
        },
    }
    let mut entries: Vec<LayoutEntry> = Vec::new();
    let mut heights: Vec<f32> = Vec::new();
    let mut hit_sources: Vec<Option<HitSource>> = Vec::new();
    let mut widgets: Vec<HitWidget> = Vec::new();
    let mut cells: Vec<CellHit> = Vec::new();
    let mut fold_hits: Vec<FoldHit> = Vec::new();

    for (pi, ph) in phases.iter().enumerate() {
        if !shaped[pi] {
            match ph.kind {
                PhaseKind::Table => {
                    entries.push(LayoutEntry::Table(placeholder_table_visual(
                        ph.table_start,
                        &dec.lines[ph.line_idx..ph.line_end],
                    )));
                }
                PhaseKind::Transclude => {
                    entries.push(LayoutEntry::Transclude(
                        view.placeholder_transclude_visual(
                            ph.block_idx
                                .expect("transclude phase carries a block index"),
                            ph.src_start,
                            ph.src_end,
                            ph.height,
                        ),
                    ));
                }
                _ => {
                    let line = &dec.lines[ph.line_idx];
                    let (_, line_height) = view.font_size_for(line);
                    entries.push(LayoutEntry::Text(placeholder_text_visual(
                        ph.line_idx,
                        line,
                        ph.height,
                        line_height,
                    )));
                }
            }
            heights.push(ph.height);
            hit_sources.push(None);
            continue;
        }
        match ph.kind {
            PhaseKind::Text => {
                let line = &dec.lines[ph.line_idx];
                let visual = view.build_text_visual_key(
                    ph.line_idx,
                    line,
                    window,
                    content_w,
                    ph.shape_key.unwrap(),
                );
                heights.push(visual.height);
                entries.push(LayoutEntry::Text((*visual).clone()));
                hit_sources.push(Some(HitSource::Text {
                    line_idx: ph.line_idx,
                }));
            }
            PhaseKind::Transclude => {
                let block_idx = ph
                    .block_idx
                    .expect("transclude phase carries a block index");
                match view.transclude_visual(block_idx, window) {
                    Some(tv) => {
                        heights.push(tv.height);
                        entries.push(LayoutEntry::Transclude(tv));
                        hit_sources.push(None);
                    }
                    None => {
                        heights.push(ph.height);
                        entries.push(LayoutEntry::Transclude(view.placeholder_transclude_visual(
                            block_idx,
                            ph.src_start,
                            ph.src_end,
                            ph.height,
                        )));
                        hit_sources.push(None);
                    }
                }
            }
            PhaseKind::Image => {
                let info = ph.image.clone().unwrap();
                // The caption lives on its own #+CAPTION: line above the
                // image; the image entry itself carries no text.
                let caption_h = if info.caption.is_some() { 20.0 } else { 0.0 };
                match view.image_disp_size(&info.path, content_w) {
                    Some((disp_w, disp_h)) => {
                        heights.push(disp_h + 12.0 + caption_h);
                        entries.push(LayoutEntry::Image {
                            src_line_start: ph.src_start,
                            src_line_end: ph.src_end,
                            bounds_h: disp_h + caption_h,
                            disp_w,
                            disp_h,
                            path: info.path,
                            caption: info.caption,
                            missing: false,
                        });
                        hit_sources.push(None);
                    }
                    None => {
                        // Missing/unloadable: grey placeholder box
                        // (never raw link text) at a fixed height.
                        let disp_h = 96.0;
                        let disp_w = content_w.min(480.0).max(160.0);
                        heights.push(disp_h + 12.0 + caption_h);
                        entries.push(LayoutEntry::Image {
                            src_line_start: ph.src_start,
                            src_line_end: ph.src_end,
                            bounds_h: disp_h + caption_h,
                            disp_w,
                            disp_h,
                            path: info.path,
                            caption: info.caption,
                            missing: true,
                        });
                        hit_sources.push(None);
                    }
                }
            }
            PhaseKind::Table => {
                match view.table_visual(ph.table_start, ph.src_end, content_w) {
                    Some(tv) => {
                        heights.push(tv.row_heights.iter().sum::<f32>() + 8.0);
                        entries.push(LayoutEntry::Table((*tv).clone()));
                        hit_sources.push(Some(HitSource::Table {
                            tv: tv.clone(),
                            table_start: ph.table_start,
                        }));
                    }
                    None => {
                        // Doc/table mismatch: fall back to raw text
                        // lines for the group (previous behavior).
                        for li in ph.line_idx..ph.line_end {
                            let line = &dec.lines[li];
                            let visual = view.build_text_visual(li, line, window, content_w);
                            heights.push(visual.height);
                            entries.push(LayoutEntry::Text((*visual).clone()));
                            hit_sources.push(Some(HitSource::Text { line_idx: li }));
                        }
                    }
                }
            }
        }
    }

    // Final y positions from shaped/estimated heights.
    let mut y_tops: Vec<f32> = Vec::with_capacity(entries.len());
    let mut y = PAGE_PAD_TOP;
    for h in &heights {
        y_tops.push(y);
        y += *h;
    }

    // Hit rects for shaped entries only — they are the visible ones.
    for (ei, hit) in hit_sources.iter().enumerate() {
        match hit {
            Some(HitSource::Text { line_idx }) => {
                let line = &dec.lines[*line_idx];
                if let LayoutEntry::Text(visual) = &entries[ei] {
                    // Fold indicator hitbox for foldable header lines.
                    if fold_keys.contains(&line.src_start) {
                        fold_hits.push(FoldHit {
                            x: -gutter_w,
                            y: y_tops[ei],
                            w: CHEVRON_W + GUTTER_GAP,
                            h: visual.line_height,
                            key: line.src_start,
                        });
                        // The "…" chip at the header line's end is a
                        // fold hit too (click = unfold), at the same
                        // rect paint_layout draws it (22x16, 8px past
                        // the last row's text).
                        if view.folds.contains(&line.src_start) {
                            if let Some(last_row) = visual.rows.last() {
                                fold_hits.push(FoldHit {
                                    x: last_row.x_offset + last_row.width + 8.0,
                                    y: y_tops[ei]
                                        + (visual.rows.len().saturating_sub(1)) as f32
                                            * visual.line_height
                                        + (visual.line_height - 16.0) / 2.0,
                                    w: 22.0,
                                    h: 16.0,
                                    key: line.src_start,
                                });
                            }
                        }
                    }
                    collect_widgets(view, line, visual, y_tops[ei], content_w, &mut widgets);
                    // Right-edge Recalculate button on #+TBLFM: lines
                    // (painted in paint_layout from the same rect).
                    if !view.source_mode {
                        if let Some(tstart) = view
                            .deco_store
                            .as_ref()
                            .and_then(|s| s.tblfm_table_start(line.src_start))
                        {
                            if let Some((x, y, w, h)) =
                                recalc_button_rect(visual, content_w, window)
                            {
                                widgets.push(HitWidget {
                                    x,
                                    y: y_tops[ei] + y,
                                    w,
                                    h,
                                    kind: WidgetKind::TableRecalc {
                                        table_start: tstart,
                                        line_start: line.src_start,
                                    },
                                });
                            }
                        }
                        // Right-edge Open button on #+transclude:
                        // directive lines (same rect pattern).
                        if dec.transclude_at(line.src_start).is_some()
                            && let Some((x, y, w, h)) =
                                transclude_open_button_rect(visual, content_w, window)
                        {
                            widgets.push(HitWidget {
                                x,
                                y: y_tops[ei] + y,
                                w,
                                h,
                                kind: WidgetKind::TranscludeOpen {
                                    anchor: line.src_start,
                                },
                            });
                        }
                    }
                }
            }
            Some(HitSource::Table { tv, table_start }) => {
                let mut cy = y_tops[ei];
                for (ri, row) in tv.grid.rows.iter().enumerate() {
                    let rh = tv.row_heights.get(ri).copied().unwrap_or(30.0);
                    if row.rule {
                        cy += rh;
                        continue;
                    }
                    for (ci, _cell) in row.cells.iter().enumerate() {
                        let (crs, cre) = tv
                            .cell_ranges
                            .get(row.addr_row)
                            .and_then(|v| v.as_ref())
                            .and_then(|ranges| ranges.get(ci))
                            .copied()
                            .unwrap_or((row.range.0, row.range.0));
                        cells.push(CellHit {
                            table_start: *table_start,
                            addr_row: row.addr_row,
                            col: ci,
                            x: tv.col_x.get(ci).copied().unwrap_or(0.0),
                            y: cy,
                            w: tv.col_widths.get(ci).copied().unwrap_or(48.0),
                            h: rh,
                            cell_src_start: crs,
                            cell_src_end: cre,
                        });
                    }
                    cy += rh;
                }
            }
            None => {}
        }
    }

    // Keep the caret visible when it moved (typing/arrows), without
    // fighting manual scrolling: only adjust on caret change.
    {
        let caret = view.buffer.cursor();
        if caret != view.last_visible_caret {
            view.last_visible_caret = caret;
            let mut caret_y: Option<f32> = None;
            for (ei, entry) in entries.iter().enumerate() {
                if let LayoutEntry::Table(tv) = entry {
                    let rows = &tv.grid.rows;
                    let first = rows.first().map(|r| r.range.0).unwrap_or(0);
                    let last = rows.last().map(|r| r.range.1).unwrap_or(0);
                    if caret >= first && caret <= last {
                        let mut acc = y_tops[ei];
                        for (ri, row) in rows.iter().enumerate() {
                            let rh = tv.row_heights.get(ri).copied().unwrap_or(30.0);
                            if caret >= row.range.0 && caret <= row.range.1 {
                                caret_y = Some(acc + rh / 2.0);
                                break;
                            }
                            acc += rh;
                        }
                        if caret_y.is_none() {
                            caret_y = Some(y_tops[ei]);
                        }
                        break;
                    }
                }
                if let LayoutEntry::Text(t) = entry {
                    if caret >= t.src_start && caret <= t.src_end {
                        let disp = src_to_disp(t, caret);
                        let local_y = t.position_for_disp(disp).2;
                        caret_y = Some(y_tops[ei] + local_y);
                        break;
                    }
                }
            }
            if let Some(cy) = caret_y {
                if cy < view.scroll_y + PAGE_PAD_TOP {
                    view.scroll_y = (cy - PAGE_PAD_TOP).max(0.0);
                } else if cy > view.scroll_y + bh - 48.0 {
                    view.scroll_y = cy - bh + 72.0;
                }
            }
        }
    }
    let total_height = y + PAGE_PAD_TOP;
    // Clamp scroll.
    let max_scroll = (total_height - bh).max(0.0);
    if view.scroll_y > max_scroll {
        view.scroll_y = max_scroll;
    }
    Rc::new(LayoutCache {
        bounds,
        content_x,
        content_w,
        gutter_w,
        numbers_w,
        entries,
        y_tops,
        widgets,
        cells,
        fold_hits,
        total_height,
    })
}

/// Off-screen text line placeholder for viewport layout: carries
/// the estimated height and source range but no shaped rows.
/// Paint culls it before use; hit-testing only sees shaped lines.
pub(super) fn placeholder_text_visual(
    line_idx: usize,
    line: &LineDeco,
    height: f32,
    line_height: f32,
) -> TextVisual {
    TextVisual {
        line_idx,
        rows: Vec::new(),
        line_height,
        disp_to_src: Rc::new(vec![line.src_start]),
        breakpoints: Rc::new(vec![(line.src_start, 0), (line.src_end, 0)]),
        src_start: line.src_start,
        src_end: line.src_end,
        height,
        block: line.block,
        caret_style: None,
        base_x_offset: 0.0,
        cont_px: 0.0,
    }
}

/// Off-screen table placeholder: real row ranges (for source-range
/// queries) with nominal row heights matching the layout estimate,
/// no cells/markup. Replaced by the computed visual when the table
/// enters the shaped range.
pub(super) fn placeholder_table_visual(table_start: usize, lines: &[LineDeco]) -> TableVisual {
    let rows: Vec<orgpaper_core::table::GridRow> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| orgpaper_core::table::GridRow {
            addr_row: i,
            rule: false,
            cells: Vec::new(),
            range: (l.src_start, l.src_end),
        })
        .collect();
    let n = rows.len();
    TableVisual {
        table_start,
        grid: Rc::new(orgpaper_core::table::TableGrid { rows, cols: 1 }),
        cell_ranges: Vec::new(),
        col_widths: vec![120.0],
        col_x: vec![0.0],
        aligns: vec![ColAlign::Left],
        row_heights: vec![28.0; n],
        markups: Vec::new(),
        links: Vec::new(),
        header_addr: None,
    }
}

pub(super) fn collect_widgets(
    _view: &EditorView,
    line: &LineDeco,
    visual: &TextVisual,
    y_top: f32,
    _content_w: f32,
    out: &mut Vec<HitWidget>,
) {
    for seg in &line.segs {
        let Some(widget) = &seg.widget else { continue };
        // Display x-span of this segment inside the (unwrapped) line.
        let disp_start = visual
            .breakpoints
            .iter()
            .find(|(s, _)| *s == seg.src_start)
            .map(|(_, d)| *d)
            .unwrap_or(0);
        let disp_end = visual
            .breakpoints
            .iter()
            .find(|(s, _)| *s == seg.src_end)
            .map(|(_, d)| *d)
            .unwrap_or(disp_start);
        let (row0, x0, wy) = visual.position_for_disp(disp_start);
        let (row1, x1, _) = visual.position_for_disp(disp_end);
        let x1 = if row1 == row0 {
            x1
        } else {
            visual
                .rows
                .get(row0)
                .map(|r| r.width + r.x_offset)
                .unwrap_or(x1)
        };
        out.push(HitWidget {
            x: x0,
            y: y_top + wy,
            w: (x1 - x0).max(1.0),
            h: visual.line_height,
            kind: widget.clone(),
        });
    }
}

/// Aspect-preserving display size from intrinsic dimensions,
/// capped like `load_image_size` was.
/// Label of the button painted at the right edge of a `#+TBLFM:`
/// line. Fixed text, so the button's width is stable.
const RECALC_LABEL: &str = "Recalculate";

/// Right-edge button geometry for a formula line, in content
/// coordinates (`x` relative to the text column, `y` relative to
/// the line's first visual row): `(x, y, w, h)`. `None` when the
/// formula text itself reaches the right edge, so the button never
/// paints over (or shifts) the text — the keyboard and menu entry
/// points still work on such lines.
pub(super) fn recalc_button_rect(
    visual: &TextVisual,
    content_w: f32,
    window: &mut Window,
) -> Option<(f32, f32, f32, f32)> {
    edge_button_rect(RECALC_LABEL, visual, content_w, window)
}

/// Paint the right-edge Recalculate button for a formula line
/// (quiet chip surface, ink label — the same colors as text chips).
pub(super) fn paint_recalc_button(
    view: &EditorView,
    visual: &TextVisual,
    origin: Point<Pixels>,
    content_w: f32,
    window: &mut Window,
    cx: &mut App,
) {
    let Some((x, y, w, h)) = recalc_button_rect(visual, content_w, window) else {
        return;
    };
    paint_edge_button(view, RECALC_LABEL, (x, y, w, h), origin, window, cx);
}

/// Label of the right-edge button on a `#+transclude:` directive
/// line: opens the target (externally, or in a split for init.org).
const OPEN_LABEL: &str = "Open";

/// Right-edge button geometry for a transclude directive line, in
/// content coordinates — same pattern as the Recalculate button.
pub(super) fn transclude_open_button_rect(
    visual: &TextVisual,
    content_w: f32,
    window: &mut Window,
) -> Option<(f32, f32, f32, f32)> {
    edge_button_rect(OPEN_LABEL, visual, content_w, window)
}

/// Paint the right-edge Open button for a directive line.
pub(super) fn paint_open_button(
    view: &EditorView,
    visual: &TextVisual,
    origin: Point<Pixels>,
    content_w: f32,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(rect) = transclude_open_button_rect(visual, content_w, window) else {
        return;
    };
    paint_edge_button(view, OPEN_LABEL, rect, origin, window, cx);
}

/// Shared geometry: the button never paints over (or shifts) the line
/// text — `None` when the text itself reaches the right edge.
fn edge_button_rect(
    label: &str,
    visual: &TextVisual,
    content_w: f32,
    window: &mut Window,
) -> Option<(f32, f32, f32, f32)> {
    let run = TextRun {
        len: label.len(),
        font: font(crate::theme::DOC_FONT, FontWeight::NORMAL),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(SharedString::from(label), px(13.5), &[run], None);
    let bw = f32::from(shaped.width()) + 16.0;
    let first_row_w = visual.rows.first().map(|r| r.width).unwrap_or(0.0);
    if first_row_w + 8.0 + bw > content_w {
        return None;
    }
    let bh = visual.line_height;
    Some((content_w - bw, 0.0, bw, bh))
}

/// Shared paint: quiet chip surface, ink label (the text-chip colors).
fn paint_edge_button(
    view: &EditorView,
    label: &str,
    (x, y, w, h): (f32, f32, f32, f32),
    origin: Point<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let theme = &view.theme;
    let bx = origin.x + px(x);
    let by = origin.y + px(y);
    window.paint_quad(fill(
        Bounds::new(point(bx, by), size(px(w), px(h))),
        theme.chip_bg,
    ));
    let run = TextRun {
        len: label.len(),
        font: font(crate::theme::DOC_FONT, FontWeight::NORMAL),
        color: theme.ink,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line(SharedString::from(label), px(13.5), &[run], None);
    let tw = f32::from(shaped.width());
    let _ = shaped.paint(
        point(bx + px((w - tw) / 2.0), by),
        px(h),
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

pub(super) fn image_disp(iw: f32, ih: f32, content_w: f32) -> (f32, f32) {
    let max_w = content_w.min(720.0).max(1.0);
    let max_h = 520.0f32;
    let scale = (max_w / iw).min(max_h / ih).min(2.0);
    (iw * scale, ih * scale)
}

/// Decode (width, height) from an image file header.
pub(super) fn image_dimensions(path: &std::path::Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut buf = vec![0u8; 64 * 1024];
    let mut f = std::fs::File::open(path).ok()?;
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);
    let b = &buf[..];
    // PNG: signature, IHDR width/height BE at 16/20.
    if b.len() >= 24 && b[..8] == [137, 80, 78, 71, 13, 10, 26, 10] {
        let w = u32::from_be_bytes([b[16], b[17], b[18], b[19]]);
        let h = u32::from_be_bytes([b[20], b[21], b[22], b[23]]);
        return Some((w, h));
    }
    // GIF: "GIF8", LE u16 at 6/8.
    if b.len() >= 10 && &b[..4] == b"GIF8" {
        let w = u16::from_le_bytes([b[6], b[7]]) as u32;
        let h = u16::from_le_bytes([b[8], b[9]]) as u32;
        return Some((w, h));
    }
    // BMP: "BM", LE i32 at 18/22.
    if b.len() >= 26 && &b[..2] == b"BM" {
        let w = i32::from_le_bytes([b[18], b[19], b[20], b[21]]);
        let h = i32::from_le_bytes([b[22], b[23], b[24], b[25]]);
        return Some((w.max(0) as u32, h.unsigned_abs()));
    }
    // JPEG: scan segments for SOF0..SOF15 (excl. DHT/JPG/DAC).
    if b.len() >= 4 && b[0] == 0xFF && b[1] == 0xD8 {
        let mut i = 2usize;
        while i + 9 < b.len() {
            if b[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = b[i + 1];
            if (0xC0..=0xCF).contains(&marker) && !matches!(marker, 0xC4 | 0xC8 | 0xCC) {
                let h = u16::from_be_bytes([b[i + 5], b[i + 6]]) as u32;
                let w = u16::from_be_bytes([b[i + 7], b[i + 8]]) as u32;
                return Some((w, h));
            }
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
            if len < 2 {
                break;
            }
            i += 2 + len;
        }
        return None;
    }
    // WebP RIFF.
    if b.len() >= 30 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        match &b[12..16] {
            b"VP8X" if b.len() >= 30 => {
                let w = 1 + u32::from_le_bytes([b[24], b[25], b[26], 0]);
                let h = 1 + u32::from_le_bytes([b[27], b[28], b[29], 0]);
                return Some((w, h));
            }
            b"VP8 " if b.len() >= 30 => {
                // Lossy keyframe: 14-bit dims at offsets 26/28 after
                // the 3-byte frame tag + 3-byte magic (rough scan).
                let w = u16::from_le_bytes([b[26], b[27]]) & 0x3FFF;
                let h = u16::from_le_bytes([b[28], b[29]]) & 0x3FFF;
                return Some((w as u32, h as u32));
            }
            b"VP8L" if b.len() >= 25 => {
                let v = u32::from_le_bytes([b[21], b[22], b[23], b[24]]);
                return Some(((v & 0x3FFF) + 1, ((v >> 14) & 0x3FFF) + 1));
            }
            _ => return None,
        }
    }
    // ICO: reserved/count header, first entry w/h bytes (0 = 256).
    if b.len() >= 8 && b[0] == 0 && b[1] == 0 && b[2] == 1 && b[3] == 0 {
        let dim = |v: u8| if v == 0 { 256 } else { v as u32 };
        return Some((dim(b[6]), dim(b[7])));
    }
    // SVG: look for width/height attributes or viewBox.
    let head = String::from_utf8_lossy(&b[..b.len().min(4096)]);
    if head.contains("<svg") {
        let attr = |name: &str| -> Option<u32> {
            let idx = head.find(name)?;
            let rest = &head[idx + name.len()..];
            let rest = rest.trim_start_matches(['=', '"', '\'', ' ']);
            let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            num.parse().ok()
        };
        if let (Some(w), Some(h)) = (attr("width"), attr("height")) {
            if w > 0 && h > 0 {
                return Some((w, h));
            }
        }
        if let Some(vb) = head.find("viewBox") {
            let rest = &head[vb..];
            let nums: Vec<f64> = rest
                .chars()
                .skip_while(|c| *c != '"')
                .skip(1)
                .take_while(|c| *c != '"')
                .collect::<String>()
                .split([' ', ',', '\t'])
                .filter_map(|t| t.parse().ok())
                .collect();
            if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
                return Some((nums[2] as u32, nums[3] as u32));
            }
        }
    }
    None
}

pub(super) fn dec_has_fold(view: &EditorView, src_start: usize) -> bool {
    view.decorations
        .as_ref()
        .map(|dec| dec.folds.iter().any(|f| f.key == src_start))
        .unwrap_or(false)
}
