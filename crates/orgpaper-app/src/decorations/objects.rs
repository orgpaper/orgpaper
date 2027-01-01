use super::*;

/// Segments for one Org object. `base` is the surrounding text style
/// (Body in body lines, Heading in titles); `line_end` clips objects
/// whose range runs past the line (line breaks include the newline).
/// Shared by heading titles and body lines — the two used to carry
/// copy-pasted match arms.
pub(super) fn one_object_segs(
    store: &DecoStore,
    doc: &Document,
    obj: &Object,
    reveal_el: bool,
    base: RunStyle,
    today: Date,
    line_end: usize,
) -> Vec<Seg> {
    let mut out: Vec<Seg> = Vec::new();
    let (s, e) = sz(obj.range());
    let raw_of = |r: orgcst::TextRange| doc.slice(r).to_string();
    match obj {
        Object::Markup(m) => {
            let raw = doc.slice(m.range());
            let marker = m.kind().marker();
            let dlen = raw
                .chars()
                .take_while(|c| *c == marker)
                .map(|c| c.len_utf8())
                .sum::<usize>();
            let style = match m.kind() {
                MarkupKind::Bold => RunStyle::Bold,
                MarkupKind::Italic => RunStyle::Italic,
                MarkupKind::Underline => RunStyle::Underline,
                MarkupKind::StrikeThrough => RunStyle::Strike,
                MarkupKind::Code | MarkupKind::Verbatim => RunStyle::Code,
            };
            if dlen == 0 || dlen * 2 >= raw.len() {
                // No content between delimiters (e.g. typing "***"
                // bold opener): show the raw text as-is.
                out.push(Seg::plain(s, e, raw, style));
            } else {
                if reveal_el {
                    out.push(Seg::plain(s, s + dlen, &raw[..dlen], RunStyle::Faint));
                } else {
                    out.push(Seg::hidden(s, s + dlen));
                }
                out.push(Seg::plain(
                    s + dlen,
                    e - dlen,
                    &raw[dlen..raw.len() - dlen],
                    style,
                ));
                if reveal_el {
                    out.push(Seg::plain(
                        e - dlen,
                        e,
                        &raw[raw.len() - dlen..],
                        RunStyle::Faint,
                    ));
                } else {
                    out.push(Seg::hidden(e - dlen, e));
                }
            }
        }
        Object::Link(link) => {
            if reveal_el {
                out.push(Seg::plain(
                    s,
                    e,
                    doc.slice(link.range()),
                    RunStyle::LinkPathRaw,
                ));
            } else if let Some(desc) = link.description() {
                let (ds, de) = sz(desc.range());
                out.push(Seg::hidden(s, ds));
                out.push(Seg::plain(
                    ds,
                    de,
                    doc.slice(desc.range()),
                    RunStyle::LinkText,
                ));
                out.push(Seg::hidden(de, e));
            } else {
                // No description: show only the target text,
                // underlined, with the brackets hidden (revealed
                // raw on the caret, above). Applies uniformly to
                // bracket/plain/angle/fuzzy/custom/coderef links.
                match link.part_range(orgcst::LinkPart::Path) {
                    Some(pr) => {
                        let (ps, pe) = sz(pr);
                        if ps > s {
                            out.push(Seg::hidden(s, ps));
                        }
                        out.push(Seg::plain(ps, pe, &link.raw_link(), RunStyle::LinkText));
                        if pe < e {
                            out.push(Seg::hidden(pe, e));
                        }
                    }
                    None => out.push(Seg::plain(s, e, &link.raw_link(), RunStyle::LinkText)),
                }
            }
        }
        Object::Timestamp(ts) => {
            if reveal_el {
                out.push(Seg::plain(
                    s,
                    e,
                    doc.slice(ts.range()),
                    RunStyle::TimestampChip,
                ));
            } else if let Some(data) = TimestampData::from_org(ts) {
                out.push(Seg {
                    src_start: s,
                    src_end: e,
                    display: format!(
                        " {} ",
                        humanize_timestamp(&data, today, store.locale, false)
                    ),
                    style: RunStyle::TimestampChip,
                    widget: None,
                });
            }
        }
        Object::StatisticsCookie(_) => {
            out.push(Seg {
                src_start: s,
                src_end: e,
                display: doc.slice(obj.range()).to_string(),
                style: RunStyle::CookieChip,
                widget: None,
            });
        }
        Object::Entity(ent) => {
            let display = if reveal_el {
                raw_of(ent.range())
            } else {
                doc.config()
                    .entity_get(&ent.name())
                    .map(|def| def.utf8().to_string())
                    .unwrap_or_else(|| raw_of(ent.range()))
            };
            out.push(Seg::plain(s, e, &display, base));
        }
        Object::Subscript(v) => {
            script_segs(
                doc,
                s,
                e,
                v.part_content_range(ScriptPart::Body),
                false,
                reveal_el,
                base,
                &mut out,
            );
        }
        Object::Superscript(v) => {
            script_segs(
                doc,
                s,
                e,
                v.part_content_range(ScriptPart::Body),
                true,
                reveal_el,
                base,
                &mut out,
            );
        }
        Object::FootnoteReference(fr) => match fr.shape() {
            FootnoteShape::Named => {
                let label_range = fr.label().map(sz);
                let label = label_range
                    .map(|(ls, le)| doc.source()[ls..le].to_string())
                    .unwrap_or_default();
                let target = store.footnote_defs.get(&label).copied();
                if reveal_el {
                    out.push(Seg {
                        src_start: s,
                        src_end: e,
                        display: raw_of(fr.range()),
                        style: base,
                        widget: target.map(|t| WidgetKind::FootnoteJump { target: t }),
                    });
                } else if let Some(mapped) = map_script_text(&label, true) {
                    out.push(Seg {
                        src_start: s,
                        src_end: e,
                        display: mapped,
                        style: base,
                        widget: target.map(|t| WidgetKind::FootnoteJump { target: t }),
                    });
                } else {
                    let mut seg = chip_seg(s, e, &label, RunStyle::MetaChip);
                    seg.widget = target.map(|t| WidgetKind::FootnoteJump { target: t });
                    out.push(seg);
                }
            }
            FootnoteShape::Inline | FootnoteShape::Anonymous => {
                out.push(Seg::plain(s, e, &raw_of(fr.range()), RunStyle::Muted));
            }
        },
        Object::Macro(m) => {
            if reveal_el {
                out.push(Seg::plain(s, e, &raw_of(m.range()), RunStyle::Muted));
            } else {
                let name = m.name();
                let args = m.arguments();
                // Babel `{{{results(...)}}}` reads as muted word +
                // code result, like inline src/babel callees — not as
                // a chip competing with the sentence around it.
                if name == "results" && !store.macros.contains_key(&name) {
                    out.push(Seg::plain(s, e, "results ", RunStyle::Muted));
                    if !args.is_empty() {
                        let disp = args
                            .iter()
                            .map(|a| strip_one_markup_layer(a))
                            .collect::<Vec<_>>()
                            .join(", ");
                        out.push(Seg {
                            src_start: e,
                            src_end: e,
                            display: format!(" {disp} "),
                            style: RunStyle::Code,
                            widget: None,
                        });
                    }
                    return out;
                }
                // Defined macro: just the expansion, no chip —
                // the macro call itself is hidden until the caret
                // is on it (reveal arm above shows the raw source).
                if let Some((_, body)) = store.macros.get(&name) {
                    let expanded = expand_macro_body(body, &args);
                    if !expanded.is_empty() {
                        out.push(Seg::hidden(s, e));
                        out.push(Seg {
                            src_start: e,
                            src_end: e,
                            display: expanded,
                            style: RunStyle::Muted,
                            widget: None,
                        });
                        return out;
                    }
                }
                // Undefined macro: drawn exactly as written, in
                // verbatim (=…=) style with padding spaces, nothing
                // substituted.
                if !store.macros.contains_key(&name) {
                    out.push(Seg::plain(
                        s,
                        e,
                        &format!(" {} ", raw_of(m.range())),
                        RunStyle::Code,
                    ));
                    return out;
                }
                out.push(chip_seg(
                    s,
                    e,
                    &["{{{", &name, "}}}"].concat(),
                    RunStyle::MetaChip,
                ));
                if let Some((_, body)) = store.macros.get(&name) {
                    let expanded = expand_macro_body(body, &args);
                    if !expanded.is_empty() {
                        out.push(Seg {
                            src_start: e,
                            src_end: e,
                            display: expanded,
                            style: RunStyle::Muted,
                            widget: None,
                        });
                    }
                } else if !args.is_empty() {
                    let disp = args
                        .iter()
                        .map(|a| strip_one_markup_layer(a))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push(Seg {
                        src_start: e,
                        src_end: e,
                        display: disp,
                        style: RunStyle::Code,
                        widget: None,
                    });
                }
            }
        }
        Object::Target(t) => {
            if reveal_el {
                out.push(Seg::plain(s, e, &raw_of(t.range()), RunStyle::Muted));
            } else {
                let (ns, ne) = sz(t.name_range());
                out.push(Seg::hidden(s, ns));
                // The angle brackets stay visible in the chip label:
                // without them there is no telling what kind of
                // object this is.
                out.push(chip_seg(
                    ns,
                    ne,
                    &format!("<<{}>>", t.name()),
                    RunStyle::MetaChip,
                ));
                out.push(Seg::hidden(ne, e));
            }
        }
        Object::RadioTarget(r) => {
            if reveal_el {
                out.push(Seg::plain(s, e, &raw_of(r.range()), RunStyle::Muted));
            } else {
                let (ks, ke) = sz(r.key_range());
                out.push(Seg::hidden(s, ks));
                out.push(chip_seg(
                    ks,
                    ke,
                    &["<<<", &raw_of(r.key_range()), ">>>"].concat(),
                    RunStyle::MetaChip,
                ));
                out.push(Seg::hidden(ke, e));
            }
        }
        Object::Citation(c) => {
            if reveal_el {
                out.push(Seg::plain(s, e, &raw_of(c.range()), RunStyle::Muted));
            } else {
                // `[cite` (+ `/style`) and the closing `]` hide; each
                // `@key` becomes a muted chip. Prefixes/suffixes and
                // separators stay as muted plain text (visual only —
                // no citation processor in v1).
                let opener_end = match c.style() {
                    Some(r) => sz(r).1 + 1, // + ':'
                    None => s + 6,          // "[cite:"
                }
                .min(e);
                out.push(Seg::hidden(s, opener_end));
                let mut cur = opener_end;
                for r in c.references() {
                    let (rs, _re) = sz(r.range());
                    if rs > cur {
                        out.push(Seg::plain(cur, rs, &doc.source()[cur..rs], RunStyle::Muted));
                        cur = rs;
                    }
                    if let Some(pr) = r.part_range(orgcst::CitationReferencePart::Prefix) {
                        let (ps, pe) = sz(pr);
                        if pe > ps {
                            out.push(Seg::plain(ps, pe, &doc.source()[ps..pe], RunStyle::Muted));
                            cur = pe;
                        }
                    }
                    let key = r.key();
                    if let Some(kr) = r.part_content_range(orgcst::CitationReferencePart::Key) {
                        let (ks, ke) = sz(kr);
                        let at = ks.saturating_sub(1);
                        out.push(chip_seg(at, ke, &format!("@{key}"), RunStyle::MetaChip));
                        cur = ke;
                    }
                    if let Some(sr) = r.part_range(orgcst::CitationReferencePart::Suffix) {
                        let (ss, se) = sz(sr);
                        if se > ss {
                            out.push(Seg::plain(ss, se, &doc.source()[ss..se], RunStyle::Muted));
                            cur = se;
                        }
                    }
                }
                if cur < e.saturating_sub(1) {
                    out.push(Seg::plain(
                        cur,
                        e - 1,
                        &doc.source()[cur..e - 1],
                        RunStyle::Muted,
                    ));
                }
                if e > s {
                    out.push(Seg::hidden(e - 1, e));
                }
            }
        }
        Object::CitationReference(r) => {
            if reveal_el {
                out.push(Seg::plain(s, e, &raw_of(r.range()), RunStyle::Muted));
            } else {
                out.push(chip_seg(s, e, &format!("@{}", r.key()), RunStyle::MetaChip));
            }
        }
        Object::InlineSrcBlock(v) => {
            let lang = v.part_content_range(InlineSrcPart::Language).map(sz);
            let body = v.part_content_range(InlineSrcPart::Body).map(sz);
            match (lang, body) {
                (Some((_ls, le)), Some((bs, be))) if !reveal_el => {
                    // Just the highlighted body with code-background
                    // padding spaces on both sides, like a ~verbatim~
                    // span: the src_LANG{…} spelling (incl. the
                    // language word) is hidden until the caret is on
                    // it (reveal arm below shows the raw source).
                    out.push(Seg::hidden(s, le));
                    if bs > le {
                        // Parameters (if any) plus the `{` itself
                        // (body content starts right after it).
                        out.push(Seg::hidden(le, bs));
                    }
                    out.push(Seg {
                        src_start: bs,
                        src_end: bs,
                        display: " ".to_string(),
                        style: RunStyle::Code,
                        widget: None,
                    });
                    // Highlight the body with its language grammar; the
                    // naive highlighter stays as the no-grammar fallback.
                    let body_text = &doc.source()[bs..be];
                    let lang = v.language();
                    let highlighted = crate::syntax::highlight_block(
                        Some(lang.as_str()),
                        &store.syntax_aliases,
                        &[body_text],
                    )
                    .and_then(|mut l| l.pop())
                    .map(|toks| {
                        toks.into_iter()
                            .map(|(s2, e2, role)| {
                                Seg::plain(
                                    bs + s2,
                                    bs + e2,
                                    &body_text[s2..e2],
                                    RunStyle::Syntax(role),
                                )
                            })
                            .collect::<Vec<Seg>>()
                    });
                    match highlighted {
                        Some(segs) => out.extend(segs),
                        None => out.extend(src_body_segs(bs, body_text)),
                    }
                    out.push(Seg {
                        src_start: be,
                        src_end: be,
                        display: " ".to_string(),
                        style: RunStyle::Code,
                        widget: None,
                    });
                    out.push(Seg::hidden(be, e));
                }
                _ => out.push(Seg::plain(s, e, &raw_of(v.range()), RunStyle::MonoMuted)),
            }
        }
        Object::InlineBabelCall(v) => {
            let name = v.part_content_range(InlineBabelCallPart::Name).map(sz);
            let args = v.part_range(InlineBabelCallPart::Arguments).map(sz);
            match (name, args) {
                (Some((ns, ne)), Some((as_, ae))) if !reveal_el => {
                    let name_text = doc.source()[ns..ne].to_string();
                    out.push(Seg::hidden(s, ns));
                    // Muted callee word + plain space + code-span args,
                    // matching the inline-src treatment (no chip).
                    out.push(Seg::plain(ns, ne, &name_text, RunStyle::Muted));
                    out.push(Seg {
                        src_start: ne,
                        src_end: ne,
                        display: " ".to_string(),
                        style: base,
                        widget: None,
                    });
                    if as_ > ne {
                        out.push(Seg::hidden(ne, as_));
                    }
                    out.push(Seg::plain(
                        as_,
                        ae,
                        &format!(" {} ", &doc.source()[as_..ae]),
                        RunStyle::Code,
                    ));
                    out.push(Seg::hidden(ae, e));
                }
                _ => out.push(Seg::plain(s, e, &raw_of(v.range()), RunStyle::MonoMuted)),
            }
        }
        Object::ExportSnippet(_) => {
            // One continuous code span including the @@backend:
            // opener and @@ closer (like ~verbatim~), so the whole
            // snippet reads as one highlighted fragment.
            let style = if reveal_el {
                RunStyle::MonoMuted
            } else {
                RunStyle::Code
            };
            out.push(Seg::plain(s, e, &raw_of(obj.range()), style));
        }
        Object::LatexFragment(_) => {
            out.push(Seg::plain(s, e, &raw_of(obj.range()), RunStyle::Muted));
        }
        Object::LineBreak(_) => {
            // Range includes the trailing newline; clip to the line.
            // Live mode only draws the muted marker — a real forced
            // break is export semantics (roadmap).
            let ce = e.min(line_end);
            if ce > s {
                out.push(Seg::plain(s, ce, &doc.source()[s..ce], RunStyle::Faint));
            }
        }
    }
    out
}

pub(super) fn script_segs(
    doc: &Document,
    s: usize,
    e: usize,
    body_range: Option<orgcst::TextRange>,
    superscript: bool,
    reveal_el: bool,
    base: RunStyle,
    out: &mut Vec<Seg>,
) {
    let Some(body_r) = body_range else {
        out.push(Seg::plain(
            s,
            e,
            doc.slice(orgcst::TextRange::new((s as u32).into(), (e as u32).into())),
            base,
        ));
        return;
    };
    let (bs, be) = sz(body_r);
    if reveal_el {
        out.push(Seg::plain(s, e, &doc.source()[s..e], base));
        return;
    }
    out.push(Seg::hidden(s, bs));
    let body_text = expand_entities_in_text(&doc.source()[bs..be], doc);
    let display = map_script_text(&body_text, superscript).unwrap_or(body_text);
    out.push(Seg::plain(bs, be, &display, base));
    if be < e {
        out.push(Seg::hidden(be, e));
    }
}

pub(super) fn object_segs_in(
    store: &DecoStore,
    doc: &Document,
    range_start: usize,
    range_end: usize,
    reveal: RevealCtx,
    _inner_text: &str,
    _line_start: usize,
    base_style: RunStyle,
    today: Date,
) -> Vec<Seg> {
    let mut out = Vec::new();
    for obj in store.objects_within(range_start, range_end) {
        let (s, e) = sz(obj.range());
        if s < range_start || e > range_end {
            continue;
        }
        out.extend(one_object_segs(
            store,
            doc,
            obj,
            reveal.on_element(s, e),
            base_style,
            today,
            range_end,
        ));
    }
    out
}
