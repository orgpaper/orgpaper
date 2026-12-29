use super::*;

/// Build decorations for the whole buffer. `caret`/`selection` drive the
/// reveal rule; `today` drives timestamp chips.
/// Convenience wrapper (parse + [`build_with_doc`]) used by tests;
/// the editor drives `build_with_doc` directly to reuse documents.
#[allow(dead_code)]
pub fn build(
    text: &str,
    cfg: &CoreConfig,
    caret: usize,
    selection: (usize, usize),
    today: Date,
    reveal_all: bool,
) -> (Decorations, Document) {
    let doc = orgcst::parse_with(text, &cfg.parse_config());
    let (dec, _store) = build_with_doc(
        &doc,
        caret,
        selection,
        today,
        DateLocale::EN_US,
        reveal_all,
        &BTreeMap::new(),
        None,
        &mut TransReadCache::default(),
    );
    (dec, doc)
}

/// Build decorations over an already-parsed document, also returning
/// the [`DecoStore`] the per-line builders consult. Keeping the store
/// lets the editor recompute only reveal-affected lines on caret or
/// selection moves ([`rebuild_affected`]) instead of rebuilding the
/// whole buffer (and reparsing) per keystroke.
#[allow(clippy::too_many_arguments)]
pub fn build_with_doc(
    doc: &Document,
    caret: usize,
    selection: (usize, usize),
    today: Date,
    locale: DateLocale,
    reveal_all: bool,
    aliases: &BTreeMap<String, String>,
    base: Option<&Path>,
    trans_read_cache: &mut TransReadCache,
) -> (Decorations, DecoStore) {
    let text = doc.source();
    let mut lines_spans: Vec<(usize, usize)> = Vec::new();
    let mut pos = 0usize;
    for part in text.split_inclusive('\n') {
        let end = pos + part.len();
        let trimmed_end = end - if part.ends_with('\n') { 1 } else { 0 };
        lines_spans.push((pos, trimmed_end));
        pos = end;
    }
    if pos == 0 || text.ends_with('\n') {
        lines_spans.push((pos, pos));
    }

    let reveal_ctx = RevealCtx {
        caret,
        sel: selection,
        all: reveal_all,
    };

    // Collect each discovery walk once and reuse it below: tasks feed
    // headings, planning, property drawers and subtree folds.
    let tasks: Vec<Task> = doc.tasks().collect();
    let mut heading_by_line: HashMap<usize, Task> = HashMap::new();
    let mut planning_by_line: HashMap<usize, usize> = HashMap::new();
    for task in &tasks {
        let ls = sz(task.star_line_range()).0;
        heading_by_line.insert(ls, task.clone());
        if let Some(pl) = task.planning() {
            planning_by_line.insert(sz(pl.range()).0, ls);
        }
    }
    let mut table_line_start: HashMap<usize, usize> = HashMap::new();
    let mut tblfm_lines: HashMap<usize, usize> = HashMap::new();
    for table in doc.tables() {
        let tstart = table
            .rows()
            .next()
            .map(|r| sz(r.range()).0)
            .unwrap_or(sz(table.range()).0);
        // Only actual grid-row lines are table lines: orgcst's table
        // range also spans trailing blank lines, which must stay
        // ordinary (empty) text lines or they vanish from layout.
        let row_ranges: Vec<(usize, usize)> = table.rows().map(|r| sz(r.range())).collect();
        for (ls, _le) in &lines_spans {
            if row_ranges.iter().any(|(rs, re)| *ls >= *rs && *ls < *re) {
                table_line_start.insert(*ls, tstart);
            }
        }
        for kw in table.formulas() {
            tblfm_lines.insert(sz(kw.range()).0, tstart);
        }
    }

    let mut objects: Vec<Object> = doc.objects().collect();
    objects.sort_by_key(|o| sz(o.range()).0);
    let mut timestamps: Vec<orgcst::Timestamp> = doc.timestamps().collect();
    timestamps.sort_by_key(|t| sz(t.range()).0);
    let mut item_by_line: HashMap<usize, Item> = HashMap::new();
    for item in doc.map::<Item>() {
        item_by_line.insert(sz(item.range()).0, item);
    }

    // Src blocks & drawers by line.
    let mut src_header_lines: HashMap<usize, ()> = HashMap::new();
    let mut src_body_lines: HashMap<usize, ()> = HashMap::new();
    let mut drawer_header_lines: HashMap<usize, ()> = HashMap::new();
    let mut drawer_body_lines: HashMap<usize, ()> = HashMap::new();
    let mut export_header_lines: HashMap<usize, ()> = HashMap::new();
    let mut export_body_lines: HashMap<usize, ()> = HashMap::new();
    let mut comment_header_lines: HashMap<usize, ()> = HashMap::new();
    let mut comment_body_lines: HashMap<usize, ()> = HashMap::new();
    let mut latex_header_lines: HashMap<usize, ()> = HashMap::new();
    let mut latex_body_lines: HashMap<usize, ()> = HashMap::new();
    let mut dynamic_header_lines: HashMap<usize, ()> = HashMap::new();
    let mut greater_by_line: HashMap<usize, GreaterLine> = HashMap::new();
    let mut folds: Vec<FoldRange> = Vec::new();
    let mut syntax_by_line: HashMap<usize, Vec<Seg>> = HashMap::new();

    for block in doc.map::<orgcst::Block>() {
        let (bs, be) = sz(block.range());
        let interior = sz(block.interior_range());
        // The end-marker line is the first line at/after
        // interior.1; the block range can trail into following
        // blank lines, which must not inherit header treatment
        // (or keep a greater-block bar alive below the block).
        let end_line_ls = lines_spans
            .iter()
            .map(|(ls, _)| *ls)
            .find(|ls| *ls >= interior.1 && *ls < be);
        let end_line_end = end_line_ls
            .and_then(|el| {
                lines_spans
                    .iter()
                    .find(|(ls, _)| *ls == el)
                    .map(|(_, le)| *le)
            })
            .unwrap_or(be);
        match block.kind() {
            BlockKind::Src | BlockKind::Example => {
                src_header_lines.insert(bs, ());
                for (ls, _) in &lines_spans {
                    if *ls >= interior.0 && *ls < interior.1 {
                        src_body_lines.insert(*ls, ());
                    }
                    // The #+END_SRC line itself is a muted header too.
                    if Some(*ls) == end_line_ls {
                        src_header_lines.insert(*ls, ());
                    }
                }
                highlight_block_body(
                    doc,
                    block.language().as_deref(),
                    aliases,
                    &lines_spans,
                    interior,
                    &mut syntax_by_line,
                );
                folds.push(FoldRange {
                    key: bs,
                    kind: FoldKind::SrcBlock,
                    start: interior.0,
                    end: interior.1,
                });
            }
            BlockKind::Export | BlockKind::Comment => {
                let (headers, bodies) = if block.kind() == BlockKind::Export {
                    (&mut export_header_lines, &mut export_body_lines)
                } else {
                    (&mut comment_header_lines, &mut comment_body_lines)
                };
                headers.insert(bs, ());
                for (ls, _) in &lines_spans {
                    if *ls >= interior.0 && *ls < interior.1 {
                        bodies.insert(*ls, ());
                    }
                    if Some(*ls) == end_line_ls {
                        headers.insert(*ls, ());
                    }
                }
                // Export bodies are highlighted like src bodies (the
                // backend is the language); comment bodies stay plain
                // muted mono (classify_line), so they are skipped.
                if block.kind() == BlockKind::Export {
                    highlight_block_body(
                        doc,
                        block.language().as_deref(),
                        aliases,
                        &lines_spans,
                        interior,
                        &mut syntax_by_line,
                    );
                }
                folds.push(FoldRange {
                    key: bs,
                    kind: FoldKind::GreaterBlock,
                    start: interior.0,
                    end: end_line_end,
                });
            }
            BlockKind::Quote | BlockKind::Center | BlockKind::Special | BlockKind::Verse => {
                let (label, chip) = match block.kind() {
                    BlockKind::Quote => ("Quote".to_string(), RunStyle::MetaChip),
                    BlockKind::Center => ("Center".to_string(), RunStyle::MetaChip),
                    BlockKind::Verse => ("Verse".to_string(), RunStyle::MetaChip),
                    _ => {
                        let name = block.name().unwrap_or_else(|| block.block_name());
                        let chip = match name.to_ascii_lowercase().as_str() {
                            "note" => RunStyle::NoteChip,
                            "warning" => RunStyle::WarningChip,
                            "tip" => RunStyle::TipChip,
                            _ => RunStyle::MetaChip,
                        };
                        // Display label title-cased (`note` -> `Note`).
                        let label = match name.chars().next() {
                            Some(f) if f.is_ascii_alphabetic() => {
                                f.to_ascii_uppercase().to_string() + &name[f.len_utf8()..]
                            }
                            _ => name.clone(),
                        };
                        (label, chip)
                    }
                };
                for (ls, _) in &lines_spans {
                    let role = if *ls == bs {
                        Some(GreaterRole::Begin)
                    } else if *ls >= interior.0 && *ls < interior.1 {
                        Some(GreaterRole::Body)
                    } else if Some(*ls) == end_line_ls {
                        Some(GreaterRole::End)
                    } else {
                        None
                    };
                    if let Some(role) = role {
                        greater_by_line.insert(
                            *ls,
                            GreaterLine {
                                start: bs,
                                end: end_line_end,
                                label: label.clone(),
                                chip,
                                role,
                            },
                        );
                    }
                }
                folds.push(FoldRange {
                    key: bs,
                    kind: FoldKind::GreaterBlock,
                    start: interior.0,
                    end: end_line_end,
                });
            }
            BlockKind::Dynamic => {
                dynamic_header_lines.insert(bs, ());
                for (ls, _) in &lines_spans {
                    if Some(*ls) == end_line_ls {
                        dynamic_header_lines.insert(*ls, ());
                    }
                }
                folds.push(FoldRange {
                    key: bs,
                    kind: FoldKind::GreaterBlock,
                    start: interior.0,
                    end: end_line_end,
                });
            }
        }
    }
    // LaTeX environments: begin/end lines are headers, the rest raw body.
    for env in doc.map::<orgcst::LatexEnvironment>() {
        let (bs, be) = sz(env.latex_range());
        let begin_line = lines_spans
            .iter()
            .map(|(ls, _)| *ls)
            .filter(|ls| *ls <= bs)
            .last();
        let end_line = lines_spans
            .iter()
            .map(|(ls, _)| *ls)
            .filter(|ls| *ls <= be.saturating_sub(1).max(bs))
            .last();
        if let (Some(bl), Some(el)) = (begin_line, end_line) {
            for (ls, _) in &lines_spans {
                if *ls == bl || *ls == el {
                    latex_header_lines.insert(*ls, ());
                } else if *ls > bl && *ls < el {
                    latex_body_lines.insert(*ls, ());
                }
            }
        }
    }
    // Comment lines and fixed-width areas (incl. `#​+RESULTS:` output).
    let mut comment_line_lines: std::collections::HashSet<usize> = Default::default();
    for c in doc.map::<orgcst::Comment>() {
        let (s, e) = sz(c.range());
        for (ls, _) in &lines_spans {
            if *ls >= s && *ls < e {
                comment_line_lines.insert(*ls);
            }
        }
    }
    let mut fixed_width_lines: std::collections::HashSet<usize> = Default::default();
    for fw in doc.map::<orgcst::FixedWidth>() {
        let (s, e) = sz(fw.range());
        // Only the `: …` lines themselves: the element range also
        // spans following blank lines, which must stay ordinary
        // empty lines (selection must not swallow them).
        for (ls, le) in &lines_spans {
            if *ls < s || *ls >= e {
                continue;
            }
            if doc.source()[*ls..*le].trim().is_empty() {
                break;
            }
            fixed_width_lines.insert(*ls);
        }
    }
    // Footnote definitions and their first references.
    let mut footnote_defs: HashMap<String, usize> = HashMap::new();
    let mut footnote_def_lines: HashMap<usize, usize> = HashMap::new();
    for def in doc.footnote_definitions() {
        let (ds, de) = sz(def.range());
        if let Some(lr) = def.part_content_range(FootnotePart::Label) {
            let label = doc.slice(lr).to_string();
            footnote_defs.insert(label, ds);
        }
        for (ls, _) in &lines_spans {
            if *ls >= ds && *ls < de {
                footnote_def_lines.insert(*ls, ds);
            }
        }
    }
    let mut footnote_first_ref: HashMap<String, usize> = HashMap::new();
    for r in doc.footnote_references() {
        if r.shape() == FootnoteShape::Named {
            if let Some(lr) = r.label() {
                let label = doc.slice(lr).to_string();
                footnote_first_ref
                    .entry(label)
                    .or_insert_with(|| sz(r.range()).0);
            }
        }
    }
    // Clocks (their timestamps are excluded from doc.objects()).
    let mut clocks: Vec<orgcst::Clock> = doc.clocks().collect();
    clocks.sort_by_key(|c| sz(c.range()).0);
    let mut clock_line_starts: std::collections::HashSet<usize> = Default::default();
    for c in &clocks {
        let (s, _) = sz(c.range());
        if let Some(ls) = lines_spans
            .iter()
            .map(|(ls, _)| *ls)
            .filter(|ls| *ls <= s)
            .last()
        {
            clock_line_starts.insert(ls);
        }
    }
    // Radio-link occurrences and macro definitions.
    let radio_occs: Vec<(usize, usize)> = doc.radio_links().iter().map(|r| sz(r.range())).collect();
    let mut macros: HashMap<String, (Vec<String>, String)> = HashMap::new();
    for m in doc.macros() {
        macros.insert(
            m.name().to_string(),
            (m.args().to_vec(), m.body().to_string()),
        );
    }
    // Ordered-list display labels and hanging-indent anchors.
    let mut ordered_labels: HashMap<usize, String> = HashMap::new();
    let mut hang_by_line: HashMap<usize, usize> = HashMap::new();
    let mut cont_by_line: HashMap<usize, (usize, usize)> = HashMap::new();
    for list in doc.map::<orgcst::PlainList>() {
        let items: Vec<Item> = list.items().collect();
        let mut next_num: Option<u64> = None;
        let mut next_letter: Option<char> = None;
        if list.kind() == orgcst::ListKind::Ordered {
            if let Some(first) = items.first() {
                match first.counter().and_then(|c| c.form()) {
                    Some(orgcst::CounterForm::Number(n)) => next_num = Some(n as u64),
                    Some(orgcst::CounterForm::Letter(c)) => next_letter = Some(c),
                    None => match first.bullet().style() {
                        orgcst::BulletStyle::Number(_) => {
                            next_num = first
                                .bullet()
                                .text()
                                .trim_end_matches(['.', ')'])
                                .trim()
                                .parse::<u64>()
                                .ok();
                        }
                        orgcst::BulletStyle::LowerLetter(_) => {
                            next_letter = first
                                .bullet()
                                .text()
                                .chars()
                                .find(|c| c.is_ascii_alphabetic())
                                .map(|c| c.to_ascii_lowercase());
                        }
                        orgcst::BulletStyle::UpperLetter(_) => {
                            next_letter = first
                                .bullet()
                                .text()
                                .chars()
                                .find(|c| c.is_ascii_alphabetic())
                                .map(|c| c.to_ascii_uppercase());
                        }
                        _ => {}
                    },
                }
            }
        }
        for item in &items {
            let (is, _) = sz(item.range());
            if list.kind() == orgcst::ListKind::Ordered {
                let delim = if item.bullet().text().trim_end().ends_with(')') {
                    ")"
                } else {
                    "."
                };
                if let Some(n) = next_num {
                    ordered_labels.insert(is, format!("{n}{delim}"));
                    next_num = Some(n + 1);
                } else if let Some(c) = next_letter {
                    ordered_labels.insert(is, format!("{c}{delim}"));
                    next_letter = char::from_u32(c as u32 + 1);
                }
            }
            if let Some((ls, _)) = lines_spans
                .iter()
                .find(|(ls, le)| is >= *ls && is < *le.max(ls))
            {
                let text_start = sz(item.content_range()).0;
                if text_start > *ls {
                    hang_by_line.insert(*ls, text_start);
                    // Continuation source lines of this item align
                    // under the item text (editor measures the
                    // prefix width; decorations trims their spaces).
                    let item_end = sz(item.range()).1;
                    for (cls, _) in &lines_spans {
                        if *cls > *ls && *cls < item_end {
                            cont_by_line.insert(*cls, (*ls, text_start));
                        }
                    }
                }
            }
        }
    }
    for drawer in doc.drawers() {
        let (ds, de) = sz(drawer.range());
        drawer_header_lines.insert(ds, ());
        let body = sz(drawer.body_range());
        // Body = every line strictly between the :DRAWER: header and
        // its :END: line. (orgcst's body_range excludes property
        // lines of PROPERTIES drawers, which must still be muted.)
        // The :END: line is the marker line itself, not whatever
        // blank lines the drawer range trails into.
        let end_line = lines_spans
            .iter()
            .map(|(ls, _)| *ls)
            .find(|ls| {
                *ls > ds
                    && *ls < de
                    && text[*ls..]
                        .split('\n')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case(":END:")
            })
            .unwrap_or_else(|| {
                lines_spans
                    .iter()
                    .map(|(ls, _)| *ls)
                    .filter(|ls| *ls < de)
                    .last()
                    .unwrap_or(ds)
            });
        let end_line_end = lines_spans
            .iter()
            .find(|(ls, _)| *ls == end_line)
            .map(|(_, le)| *le)
            .unwrap_or(de);
        for (ls, _) in &lines_spans {
            if *ls > ds && *ls < end_line {
                drawer_body_lines.insert(*ls, ());
            }
            let _ = body;
            // The :END: line is a muted header like the drawer start.
            if *ls == end_line && *ls != ds {
                drawer_header_lines.insert(*ls, ());
            }
        }
        folds.push(FoldRange {
            key: ds,
            kind: FoldKind::Drawer,
            start: body.0,
            // Include the :END: line: folded drawers render as just
            // ":PROPERTIES:…" (header line + indicator).
            end: end_line_end,
        });
    }
    // Property drawers are a separate node kind (not in doc.drawers()):
    // classify their lines as drawer lines too, and fold them.
    let mut prop_ranges: Vec<(usize, usize)> = Vec::new();
    for task in &tasks {
        if let Some(pd) = task.property_drawer() {
            prop_ranges.push(sz(pd.range()));
        }
    }
    if let Some(pd) = doc.file_property_drawer() {
        prop_ranges.push(sz(pd.range()));
    }
    for (ds, de) in prop_ranges {
        drawer_header_lines.insert(ds, ());
        // The :END: line is the marker line itself, not whatever
        // blank lines the drawer range trails into.
        let end_line = lines_spans
            .iter()
            .map(|(ls, _)| *ls)
            .find(|ls| {
                *ls > ds
                    && *ls < de
                    && text[*ls..]
                        .split('\n')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case(":END:")
            })
            .unwrap_or_else(|| {
                lines_spans
                    .iter()
                    .map(|(ls, _)| *ls)
                    .filter(|ls| *ls < de)
                    .last()
                    .unwrap_or(ds)
            });
        let end_line_end = lines_spans
            .iter()
            .find(|(ls, _)| *ls == end_line)
            .map(|(_, le)| *le)
            .unwrap_or(de);
        let mut body_start = end_line;
        for (ls, _) in &lines_spans {
            if *ls > ds && *ls < end_line {
                drawer_body_lines.insert(*ls, ());
                body_start = body_start.min(*ls);
            }
            if *ls == end_line && *ls != ds {
                drawer_header_lines.insert(*ls, ());
            }
        }
        folds.push(FoldRange {
            key: ds,
            kind: FoldKind::Drawer,
            start: body_start,
            end: end_line_end,
        });
    }
    for task in &tasks {
        if let Some(outline) = task.as_outline() {
            let start = sz(outline.heading().range()).0;
            let entry_end = sz(outline.subtree_range()).1;
            // Every heading can fold its body (incl. leaf headings
            // without child headings). Start after the star line:
            // heading().range() spans the whole subtree, so use the
            // star-line range for the fold boundary.
            folds.push(FoldRange {
                key: start,
                kind: FoldKind::Subtree,
                start: sz(task.star_line_range()).1,
                end: entry_end,
            });
        }
    }

    // `#+transclude:` directive lines: resolve each target and read
    // its content through the cache (an unchanged file is not
    // re-read; an external edit re-reads on the next build). Each
    // directive also gets an empty-range fold: the chevron and TAB
    // toggle live on the directive line, and the layout drops the
    // virtual display lines when it is active. Scanned after the
    // block walks: a directive-looking line inside a block body (src,
    // export, comment, latex, drawer, fixed width) is body text, not
    // a directive.
    let mut transclude_lines: std::collections::HashSet<usize> = Default::default();
    let mut transcludes: Vec<TranscludeBlock> = Vec::new();
    for (ls, le) in &lines_spans {
        let in_body = src_body_lines.contains_key(ls)
            || export_body_lines.contains_key(ls)
            || comment_body_lines.contains_key(ls)
            || latex_body_lines.contains_key(ls)
            || drawer_body_lines.contains_key(ls)
            || fixed_width_lines.contains(ls);
        if in_body {
            continue;
        }
        let Some(dir) = crate::transclude::parse_directive(&text[*ls..*le]) else {
            continue;
        };
        transclude_lines.insert(*ls);
        transcludes.push(crate::transclude::build_block(
            *ls,
            *le,
            &dir,
            base,
            trans_read_cache,
            aliases,
        ));
        folds.push(FoldRange {
            key: *ls,
            kind: FoldKind::Transclude,
            start: le + 1,
            end: le + 1,
        });
    }

    let mut keyword_lines: std::collections::HashSet<usize> = Default::default();
    let mut keyword_by_line: HashMap<usize, orgcst::Keyword> = HashMap::new();
    for k in doc.keywords() {
        let ls = sz(k.range()).0;
        keyword_lines.insert(ls);
        keyword_by_line.insert(ls, k);
    }
    let mut babel_by_line: HashMap<usize, orgcst::BabelCall> = HashMap::new();
    for bc in doc.map::<orgcst::BabelCall>() {
        babel_by_line.insert(sz(bc.range()).0, bc);
    }
    let store = DecoStore {
        locale,
        heading_by_line,
        planning_by_line,
        table_line_start,
        tblfm_lines,
        objects,
        timestamps,
        item_by_line,
        src_header_lines,
        src_body_lines,
        drawer_header_lines,
        drawer_body_lines,
        keyword_lines,
        keyword_by_line,
        babel_by_line,
        macros,
        footnote_defs,
        footnote_first_ref,
        clocks,
        clock_line_starts,
        radio_occs,
        greater_by_line,
        export_header_lines,
        export_body_lines,
        comment_header_lines,
        comment_body_lines,
        latex_header_lines,
        latex_body_lines,
        dynamic_header_lines,
        fixed_width_lines,
        comment_line_lines,
        footnote_def_lines,
        ordered_labels,
        hang_by_line,
        cont_by_line,
        syntax_aliases: aliases.clone(),
        syntax_by_line,
        transclude_lines,
    };

    let mut lines: Vec<LineDeco> = Vec::with_capacity(lines_spans.len());
    for (ls, le) in &lines_spans {
        let (block, segs) = classify_line(&store, doc, *ls, *le, reveal_ctx, today);
        lines.push(LineDeco {
            src_start: *ls,
            src_end: *le,
            block,
            segs,
            hang_src: store.hang_by_line.get(ls).copied(),
            cont_indent: store.cont_by_line.get(ls).copied(),
        });
    }

    (
        Decorations {
            lines,
            folds,
            transcludes,
        },
        store,
    )
}
