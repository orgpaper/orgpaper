use super::*;

/// Classify one line and build its segments against `store`/`doc`:
/// the single-line core shared by the full build and by
/// [`rebuild_affected`].
pub(super) fn classify_line(
    store: &DecoStore,
    doc: &Document,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
    today: Date,
) -> (BlockClass, Vec<Seg>) {
    let line_text = &doc.source()[ls..le];
    if let Some(task) = store.heading_by_line.get(&ls) {
        (
            BlockClass::Heading {
                level: task.level().min(255) as u8,
                entry_start: ls,
            },
            heading_segs(store, doc, task, ls, le, reveal, today),
        )
    } else if let Some(entry_start) = store.planning_by_line.get(&ls) {
        (
            BlockClass::Planning {
                entry_start: *entry_start,
            },
            planning_segs(store, doc, ls, le, reveal, today),
        )
    } else if store.transclude_lines.contains(&ls) {
        // `#+transclude:` directive line: an editable Org line. Its
        // target content renders below as read-only display lines
        // (the editor's Transclude layout entry), never as buffer
        // text. Checked before the keyword branch: orgcst classifies
        // the line as a plain keyword.
        (
            BlockClass::TranscludeHeader,
            transclude_header_segs(ls, le, line_text, reveal),
        )
    } else if store.src_header_lines.contains_key(&ls) {
        (
            BlockClass::SrcHeader,
            header_line_segs(ls, le, line_text, reveal),
        )
    } else if store.src_body_lines.contains_key(&ls) {
        (
            BlockClass::SrcBody,
            store
                .syntax_by_line
                .get(&ls)
                .cloned()
                .unwrap_or_else(|| src_body_segs(ls, line_text)),
        )
    } else if let Some(gl) = store.greater_by_line.get(&ls) {
        let class = if gl.label == "Center" {
            BlockClass::CenterBlock { start: gl.start }
        } else {
            BlockClass::GreaterBlock { start: gl.start }
        };
        (class, greater_segs(store, doc, ls, le, reveal, today, gl))
    } else if store.comment_header_lines.contains_key(&ls) {
        (
            BlockClass::CommentBlock,
            header_line_segs(ls, le, line_text, reveal),
        )
    } else if store.comment_body_lines.contains_key(&ls) {
        (
            BlockClass::CommentBlock,
            vec![Seg::plain(ls, le, line_text, RunStyle::MonoMuted)],
        )
    } else if store.export_header_lines.contains_key(&ls) {
        (
            BlockClass::ExportHeader,
            header_line_segs(ls, le, line_text, reveal),
        )
    } else if store.export_body_lines.contains_key(&ls) {
        (
            BlockClass::ExportBody,
            store
                .syntax_by_line
                .get(&ls)
                .cloned()
                .unwrap_or_else(|| src_body_segs(ls, line_text)),
        )
    } else if store.latex_header_lines.contains_key(&ls) {
        (
            BlockClass::LatexBlock,
            header_line_segs(ls, le, line_text, reveal),
        )
    } else if store.latex_body_lines.contains_key(&ls) {
        (
            BlockClass::LatexBlock,
            vec![Seg::plain(ls, le, line_text, RunStyle::MonoMuted)],
        )
    } else if store.dynamic_header_lines.contains_key(&ls) {
        (
            BlockClass::DynamicHeader,
            header_line_segs(ls, le, line_text, reveal),
        )
    } else if store.drawer_header_lines.contains_key(&ls) {
        (
            BlockClass::DrawerHeader,
            vec![Seg::plain(ls, le, line_text, RunStyle::Muted)],
        )
    } else if store.drawer_body_lines.contains_key(&ls) {
        (
            BlockClass::DrawerBody,
            drawer_body_segs(store, doc, ls, le, reveal, today),
        )
    } else if is_horizontal_rule(line_text) {
        // Reveal the raw dashes when the caret/selection is on the
        // line: hidden, every caret step across them (and every
        // backspace) would paint at the left margin.
        (
            BlockClass::HorizontalRule,
            vec![Seg::plain(
                ls,
                le,
                if reveal.all || reveal.on_element(ls, le) {
                    line_text
                } else {
                    ""
                },
                RunStyle::Faint,
            )],
        )
    } else if let Some(tstart) = store.table_line_start.get(&ls) {
        (
            BlockClass::Table {
                table_start: *tstart,
            },
            vec![Seg::plain(ls, le, line_text, RunStyle::Body)],
        )
    } else if store.babel_by_line.contains_key(&ls) {
        (
            BlockClass::Keyword,
            babel_call_segs(store, doc, ls, le, reveal),
        )
    } else if store.keyword_lines.contains(&ls) {
        // A `#+TBLFM:` line gets its Recalculate button painted at
        // the right edge of the line by the editor (keyed off
        // `store.tblfm_lines`), so the line's own text is untouched.
        // `#+TITLE:` gets its own class so the line sizes like a
        // second-level heading (see `font_size_for`).
        let is_title = store
            .keyword_by_line
            .get(&ls)
            .is_some_and(|k| k.key_eq("title"));
        (
            if is_title {
                BlockClass::TitleKeyword
            } else {
                BlockClass::Keyword
            },
            keyword_segs(store, doc, ls, le, reveal),
        )
    } else if store.fixed_width_lines.contains(&ls) {
        (
            BlockClass::FixedWidth,
            vec![Seg::plain(ls, le, line_text, RunStyle::MonoMuted)],
        )
    } else if store.comment_line_lines.contains(&ls) {
        (
            BlockClass::CommentLine,
            vec![Seg::plain(ls, le, line_text, RunStyle::Muted)],
        )
    } else if let Some(def_start) = store.footnote_def_lines.get(&ls) {
        (
            BlockClass::FootnoteDef {
                def_start: *def_start,
            },
            footnote_def_segs(store, doc, ls, le, reveal, today, *def_start),
        )
    } else if store.clock_line_starts.contains(&ls) {
        let mut sp = clock_specials(store, doc, ls, le, reveal, today);
        (
            BlockClass::ClockLine,
            merge_line(ls, le, &mut sp, RunStyle::Body, line_text),
        )
    } else {
        let mut segs = body_segs(store, doc, ls, le, reveal, today);
        // Source mode shows the raw line (spaces included): the
        // editor adds no continuation offset there, so trimming
        // would drop the indent from the display while the caret
        // column still counts it.
        if !reveal.all && store.cont_by_line.contains_key(&ls) {
            trim_leading_space_segs(&mut segs);
        }
        (BlockClass::Body, segs)
    }
}

/// Recompute segments (and block class) only for `affected` lines after
/// a caret/selection move with unchanged text. With unchanged text the
/// only thing that can change is the per-element reveal state, which
/// depends on caret/selection overlap with each element — an element
/// lives inside one line in the builders above, so lines untouched by
/// both the old and the new caret/selection keep identical segments.
pub fn rebuild_affected(
    store: &DecoStore,
    doc: &Document,
    lines: &mut [LineDeco],
    affected: &[usize],
    caret: usize,
    selection: (usize, usize),
    today: Date,
    reveal_all: bool,
) {
    let reveal = RevealCtx {
        caret,
        sel: selection,
        all: reveal_all,
    };
    for &idx in affected {
        if let Some(line) = lines.get_mut(idx) {
            let (ls, le) = (line.src_start, line.src_end);
            let (block, segs) = classify_line(store, doc, ls, le, reveal, today);
            line.block = block;
            line.segs = segs;
        }
    }
}

/// Line indices whose segments may change when the caret/selection
/// moves from `(old_caret, old_sel)` to `(new_caret, new_sel)`.
pub fn affected_line_indices(
    lines: &[LineDeco],
    old_caret: usize,
    old_sel: (usize, usize),
    new_caret: usize,
    new_sel: (usize, usize),
) -> Vec<usize> {
    fn touched(ls: usize, le: usize, caret: usize, sel: (usize, usize)) -> bool {
        (caret >= ls && caret <= le)
            || (sel.0 >= ls && sel.0 <= le)
            || (sel.1 >= ls && sel.1 <= le)
            || (ls >= sel.0 && le <= sel.1)
    }
    let mut touched_idx: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            touched(l.src_start, l.src_end, old_caret, old_sel)
                || touched(l.src_start, l.src_end, new_caret, new_sel)
        })
        .map(|(i, _)| i)
        .collect();
    // Greater-block begin lines reveal based on the caret being
    // anywhere inside the block, so entering/leaving the block
    // must recompute every line of touched blocks (begin included),
    // not only the lines under the old/new caret themselves.
    let starts: Vec<usize> = touched_idx
        .iter()
        .filter_map(|&i| match lines[i].block {
            BlockClass::GreaterBlock { start } | BlockClass::CenterBlock { start } => Some(start),
            _ => None,
        })
        .collect();
    if !starts.is_empty() {
        for (i, l) in lines.iter().enumerate() {
            let st = match l.block {
                BlockClass::GreaterBlock { start } | BlockClass::CenterBlock { start } => start,
                _ => continue,
            };
            if starts.contains(&st) && !touched_idx.contains(&i) {
                touched_idx.push(i);
            }
        }
        touched_idx.sort_unstable();
    }
    touched_idx.into_iter().map(|i| i).collect()
}

pub(super) fn is_horizontal_rule(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 5 && t.chars().all(|c| c == '-')
}
