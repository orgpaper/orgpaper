use super::*;

pub(super) fn body_segs(
    store: &DecoStore,
    doc: &Document,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
    today: Date,
) -> Vec<Seg> {
    body_segs_with_base(store, doc, ls, le, reveal, today, RunStyle::Body)
}

pub(super) fn body_segs_with_base(
    store: &DecoStore,
    doc: &Document,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
    today: Date,
    base: RunStyle,
) -> Vec<Seg> {
    let text = &doc.source()[ls..le];
    let mut specials: Vec<Seg> = Vec::new();
    // Checkbox of a list item starting on this line.
    if let Some(item) = store.item_by_line.get(&ls) {
        let (is, _ie) = sz(item.range());
        if let Some(state) = item.checkbox() {
            if let Some(range) = item.part_range(ItemPart::Checkbox) {
                let (cs, ce) = sz(range);
                let label = match state {
                    CheckboxState::Checked => "[X]",
                    CheckboxState::Partial => "[-]",
                    CheckboxState::Unchecked => "[ ]",
                };
                // Source mode shows the box exactly as written
                // (a lowercase `[x]` stays lowercase).
                let label = if reveal.all {
                    &doc.source()[cs..ce]
                } else {
                    label
                };
                specials.push(Seg {
                    src_start: cs,
                    src_end: ce,
                    display: label.to_string(),
                    style: RunStyle::Checkbox,
                    widget: Some(WidgetKind::Checkbox { item_start: is }),
                });
            }
        }
    }
    // Objects within the line (timestamps use the real `today` here).
    for obj in store.objects_within(ls, le) {
        let (s, e) = sz(obj.range());
        if s < ls {
            continue;
        }
        // LineBreak ranges include the newline and run past `le`;
        // the helper clips them to the line.
        if e > le && !matches!(obj, Object::LineBreak(_)) {
            continue;
        }
        specials.extend(one_object_segs(
            store,
            doc,
            obj,
            reveal.on_element(s, e.min(le)),
            base,
            today,
            le,
        ));
    }
    // Radio-link occurrences: prose matching a <<<target>>> definition
    // (not a tree node; the query in orgcst finds them). Followed with
    // Ctrl+click / org-open-at-point to the definition.
    for &(os, oe) in &store.radio_occs {
        if os >= ls && oe <= le {
            specials.push(Seg::plain(
                os,
                oe,
                &doc.source()[os..oe],
                RunStyle::LinkText,
            ));
        }
    }
    // List item extras starting on this line.
    if let Some(item) = store.item_by_line.get(&ls) {
        let (is, _ie) = sz(item.range());
        if let Some(label) = store.ordered_labels.get(&is) {
            let range = item
                .part_range(ItemPart::Counter)
                .or_else(|| item.part_range(ItemPart::Bullet));
            if let Some(r) = range {
                let (cs, ce) = sz(r);
                // Computed number as plain text (no chip): the source
                // space after the bullet stays an ordinary space.
                let display = if reveal.on_element(cs, ce) {
                    doc.source()[cs..ce].to_string()
                } else {
                    label.clone()
                };
                specials.push(Seg {
                    src_start: cs,
                    src_end: ce,
                    display,
                    style: RunStyle::Body,
                    widget: None,
                });
            }
        }
        if let Some(tag) = item.tag() {
            let (ts, te) = sz(tag.range());
            if te <= le {
                if let Some(ci) = doc.source()[te..le].find("::") {
                    let suf_end = te + ci + 2;
                    // Bold the term's plain gaps; markup pieces inside
                    // the term keep their own styles.
                    let mut covered: Vec<(usize, usize)> = specials
                        .iter()
                        .map(|sg| (sg.src_start, sg.src_end))
                        .filter(|&(a, b)| b > ts && a < te)
                        .collect();
                    covered.sort();
                    let mut cur = ts;
                    for (a, b) in covered {
                        let a = a.max(ts);
                        if a > cur {
                            specials.push(Seg::plain(
                                cur,
                                a,
                                &doc.source()[cur..a],
                                RunStyle::Bold,
                            ));
                        }
                        cur = cur.max(b.min(te));
                    }
                    if cur < te {
                        specials.push(Seg::plain(cur, te, &doc.source()[cur..te], RunStyle::Bold));
                    }
                    // ` ::` stays visible but muted (same glyphs on
                    // reveal, just the term's bold context changes).
                    specials.push(Seg::plain(
                        te,
                        suf_end,
                        &doc.source()[te..suf_end],
                        RunStyle::Faint,
                    ));
                }
            }
        }
    }
    merge_line(ls, le, &mut specials, base, text)
}

const SRC_KEYWORDS: &[&str] = &[
    "fn", "let", "pub", "impl", "struct", "enum", "trait", "use", "mod", "return", "if", "else",
    "for", "while", "loop", "match", "const", "static", "type", "where", "def", "class", "import",
    "from", "print", "function", "var", "var", "new", "int", "string", "bool", "true", "false",
    "null", "nil", "None", "True", "False",
];

/// Drawer body line: muted mono text with timestamp chips
/// (e.g. `:CREATED: [2026-12-16 Wed 01:03]` renders as a chip).
pub(super) fn drawer_body_segs(
    store: &DecoStore,
    doc: &Document,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
    today: Date,
) -> Vec<Seg> {
    // CLOCK lines: their timestamps are excluded from doc.objects(),
    // so without this they render as plain muted drawer text.
    if !store.clocks_within(ls, le).is_empty() {
        let text = &doc.source()[ls..le];
        let mut sp = clock_specials(store, doc, ls, le, reveal, today);
        return merge_line(ls, le, &mut sp, RunStyle::MonoMuted, text);
    }
    let mut segs = Vec::new();
    let mut cur = ls;
    for ts in store.timestamps_within(ls, le) {
        let (s, e) = sz(ts.range());
        if s < ls || e > le {
            continue;
        }
        if s > cur {
            segs.push(Seg::plain(
                cur,
                s,
                &doc.source()[cur..s],
                RunStyle::MonoMuted,
            ));
        }
        if reveal.on_element(s, e) {
            segs.push(Seg::plain(
                s,
                e,
                doc.slice(ts.range()),
                RunStyle::TimestampChip,
            ));
        } else if let Some(data) = TimestampData::from_org(&ts) {
            segs.push(Seg {
                src_start: s,
                src_end: e,
                display: format!(
                    " {} ",
                    humanize_timestamp(&data, today, store.locale, false)
                ),
                style: RunStyle::TimestampChip,
                widget: None,
            });
        } else {
            segs.push(Seg::plain(s, e, doc.slice(ts.range()), RunStyle::MonoMuted));
        }
        cur = e;
    }
    if cur < le {
        segs.push(Seg::plain(
            cur,
            le,
            &doc.source()[cur..le],
            RunStyle::MonoMuted,
        ));
    }
    if segs.is_empty() {
        segs.push(Seg::plain(
            ls,
            le,
            &doc.source()[ls..le],
            RunStyle::MonoMuted,
        ));
    }
    segs
}

/// Highlight a block body — the lines whose start falls in
/// `[interior.0, interior.1)` — as a whole (the syntect highlighter is
/// stateful, so block comments and multi-line strings carry across
/// lines) and insert the resulting per-line segments into
/// `syntax_by_line`. Segment source offsets are absolute and their
/// display equals the source slice, so the editor's exact caret
/// mapping applies. No-op when the language resolves to no grammar;
/// `classify_line` then falls back to [`src_body_segs`].
pub(super) fn highlight_block_body(
    doc: &Document,
    lang: Option<&str>,
    aliases: &BTreeMap<String, String>,
    lines_spans: &[(usize, usize)],
    interior: (usize, usize),
    syntax_by_line: &mut HashMap<usize, Vec<Seg>>,
) {
    let mut bodies: Vec<(usize, &str)> = Vec::new();
    for (ls, le) in lines_spans {
        if *ls >= interior.0 && *ls < interior.1 {
            bodies.push((*ls, &doc.source()[*ls..*le]));
        }
    }
    if bodies.is_empty() {
        return;
    }
    let texts: Vec<&str> = bodies.iter().map(|(_, t)| *t).collect();
    let Some(out) = crate::syntax::highlight_block(lang, aliases, &texts) else {
        return;
    };
    for (b, toks) in bodies.iter().zip(out.iter()) {
        let (ls, text) = (b.0, b.1);
        let mut segs = Vec::with_capacity(toks.len());
        for &(s, e, role) in toks {
            segs.push(Seg::plain(
                ls + s,
                ls + e,
                &text[s..e],
                RunStyle::Syntax(role),
            ));
        }
        syntax_by_line.insert(ls, segs);
    }
}

pub(super) fn src_body_segs(ls: usize, line_text: &str) -> Vec<Seg> {
    // Naive highlighter: strings, comments (# or //), numbers, keywords.
    let mut segs = Vec::new();
    let bytes = line_text.as_bytes();
    let mut i = 0usize;
    let mut word_start = 0usize;
    let push_word = |segs: &mut Vec<Seg>, word: &str, s: usize, e: usize| {
        if s == e {
            return;
        }
        let style = if SRC_KEYWORDS.contains(&word) {
            RunStyle::MonoKeyword
        } else if word.chars().all(|c| c.is_ascii_digit() || c == '.')
            && word.chars().any(|c| c.is_ascii_digit())
        {
            RunStyle::MonoNumber
        } else {
            RunStyle::Mono
        };
        segs.push(Seg::plain(ls + s, ls + e, word, style));
    };
    while i < bytes.len() {
        let c = line_text[i..].chars().next().unwrap();
        if c == '"' || c == '\'' {
            if word_start < i {
                push_word(&mut segs, &line_text[word_start..i], word_start, i);
            }
            let start = i;
            i += c.len_utf8();
            while i < bytes.len() {
                let ch = line_text[i..].chars().next().unwrap();
                i += ch.len_utf8();
                if ch == c {
                    break;
                }
            }
            segs.push(Seg::plain(
                ls + start,
                ls + i,
                &line_text[start..i],
                RunStyle::MonoString,
            ));
            word_start = i;
            continue;
        }
        if c == '#' || line_text[i..].starts_with("//") {
            if word_start < i {
                push_word(&mut segs, &line_text[word_start..i], word_start, i);
            }
            segs.push(Seg::plain(
                ls + i,
                ls + line_text.len(),
                &line_text[i..],
                RunStyle::MonoComment,
            ));
            word_start = line_text.len();
            break;
        }
        if c.is_alphanumeric() || c == '_' || c == '.' {
            i += c.len_utf8();
            continue;
        }
        if word_start < i {
            push_word(&mut segs, &line_text[word_start..i], word_start, i);
        }
        segs.push(Seg::plain(
            ls + i,
            ls + i + c.len_utf8(),
            &line_text[i..i + c.len_utf8()],
            RunStyle::Mono,
        ));
        i += c.len_utf8();
        word_start = i;
    }
    if word_start < line_text.len() {
        push_word(
            &mut segs,
            &line_text[word_start..],
            word_start,
            line_text.len(),
        );
    }
    if segs.is_empty() {
        segs.push(Seg::plain(
            ls,
            ls + line_text.len(),
            line_text,
            RunStyle::Mono,
        ));
    }
    segs
}
