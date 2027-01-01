use super::*;

pub(super) fn heading_segs(
    store: &DecoStore,
    doc: &Document,
    task: &Task,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
    today: Date,
) -> Vec<Seg> {
    let text = &doc.source()[ls..le];
    let level = task.level();
    let style = RunStyle::Heading(level.min(6) as u8);
    let mut specials: Vec<Seg> = Vec::new();

    // Heading stars are always shown (raw glyphs for now; a later
    // iteration may replace them with drawn glyphs).
    let (ss, se) = sz(task.stars_range());
    specials.push(Seg::plain(ss, se, &text[ss - ls..se - ls], RunStyle::Faint));
    // Custom leading indent in Typora: keep one space segment style body
    // (the space after stars is plain text between specials).

    if let Some(todo) = task.todo_keyword() {
        let (ts, te) = sz(todo.range());
        let kw = doc.slice(todo.range()).trim().to_string();
        let badge_style = if doc.config().todo_kind(&kw) == Some(orgcst::TodoKind::Done) {
            RunStyle::TodoDone
        } else {
            RunStyle::TodoActive
        };
        // On the element: raw keyword text, badge background retained.
        let display = if reveal.on_element(ts, te) {
            text[ts - ls..te - ls].to_string()
        } else {
            format!(" {kw} ")
        };
        specials.push(Seg {
            src_start: ts,
            src_end: te,
            display,
            style: badge_style,
            widget: Some(WidgetKind::TodoBadge { entry_start: ls }),
        });
    }
    if let Some(pri) = task.priority() {
        let (ps, pe) = sz(pri.range());
        // Raw cookie text always; chip background retained either way.
        let _ = reveal;
        specials.push(Seg {
            src_start: ps,
            src_end: pe,
            display: text[ps - ls..pe - ls].to_string(),
            style: RunStyle::PriorityChip,
            widget: Some(WidgetKind::Priority { entry_start: ls }),
        });
    }
    if task.is_commented() {
        // Find COMMENT word after stars/todo/priority: raw muted segment
        // via plain text search within the line.
        if let Some(at) = text.find("COMMENT") {
            specials.push(Seg::plain(ls + at, ls + at + 7, "COMMENT", RunStyle::Faint));
        }
    }

    // Title inner objects.
    let title = task.title();
    let (tts, tte) = sz(title.range());
    for sp in object_segs_in(
        store,
        doc,
        tts,
        tte,
        reveal,
        &text[tts - ls..tte - ls],
        ls,
        style,
        today,
    ) {
        specials.push(sp);
    }

    // Tags: each tag becomes a chip. On the element itself the chip
    // shows the raw `:name:` form (chip background retained); the colon
    // gap segments stay hidden because the chip glyphs include them.
    // The gaps reveal as plain text while the caret is anywhere in
    // the group, so steps through them stay visible instead of
    // collapsing onto the neighbouring chip's edge.
    if let Some(tags) = task.tags() {
        let (gs, ge) = sz(tags.range());
        if reveal.all {
            specials.push(Seg::plain(gs, ge, &text[gs - ls..ge - ls], RunStyle::Faint));
        } else {
            let group_revealed = reveal.on_element(gs, ge);
            let mut cur = gs;
            for tag in tags.iter() {
                let (a, b) = sz(tag.range());
                let name = tag.name();
                if a > cur {
                    if group_revealed {
                        specials.push(Seg::plain(cur, a, &text[cur - ls..a - ls], RunStyle::Faint));
                    } else {
                        specials.push(Seg::hidden(cur, a));
                    }
                }
                let display = if reveal.on_element(a, b) {
                    format!(":{name}:")
                } else {
                    format!(" {name} ")
                };
                specials.push(Seg {
                    src_start: a,
                    src_end: b,
                    display,
                    style: RunStyle::TagChip,
                    widget: None,
                });
                cur = b;
            }
            if ge > cur {
                if group_revealed {
                    specials.push(Seg::plain(
                        cur,
                        ge,
                        &text[cur - ls..ge - ls],
                        RunStyle::Faint,
                    ));
                } else {
                    specials.push(Seg::hidden(cur, ge));
                }
            }
        }
    }

    merge_line(ls, le, &mut specials, style, text)
}

pub(super) fn planning_segs(
    store: &DecoStore,
    doc: &Document,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
    today: Date,
) -> Vec<Seg> {
    let text = &doc.source()[ls..le];
    if reveal.all {
        return vec![Seg::plain(ls, le, text, RunStyle::Faint)];
    }
    // Find the task owning this planning line via the line maps built
    // in `build` (planning line -> entry start -> heading task).
    let mut specials: Vec<Seg> = Vec::new();
    let task = store
        .planning_by_line
        .get(&ls)
        .and_then(|entry_start| store.heading_by_line.get(entry_start));
    // Relative urgency (`Nd overdue`) belongs to the planning
    // slots of an open entry only: a finished entry's dates are
    // history, and CLOSED is a fact in the past by definition.
    let owner_done = task.and_then(|t| t.todo_keyword()).is_some_and(|kw| {
        doc.config().todo_kind(doc.slice(kw.range()).trim()) == Some(orgcst::TodoKind::Done)
    });
    if let Some(pl) = task.and_then(|t| t.planning()) {
        for (ts, relative) in [
            (pl.scheduled(), !owner_done),
            (pl.deadline(), !owner_done),
            (pl.closed(), false),
        ]
        .into_iter()
        .filter_map(|(o, r)| o.map(|t| (t, r)))
        {
            let (s, e) = sz(ts.range());
            if let Some(data) = TimestampData::from_org(&ts) {
                let display = if reveal.on_element(s, e) {
                    doc.slice(ts.range()).to_string()
                } else {
                    format!(
                        " {} ",
                        humanize_timestamp(&data, today, store.locale, relative)
                    )
                };
                specials.push(Seg {
                    src_start: s,
                    src_end: e,
                    display,
                    style: RunStyle::PlanningChip,
                    widget: None,
                });
            }
        }
    }
    merge_line(ls, le, &mut specials, RunStyle::Muted, text)
}

/// `#+BEGIN_SRC python :var a=0` header line: marker muted, the
/// language token as a keyword, switches/params monospace muted —
/// all at the shared meta size (13.5), same as keyword lines.
pub(super) fn header_line_segs(ls: usize, le: usize, text: &str, reveal: RevealCtx) -> Vec<Seg> {
    let first_end = text
        .find(|c: char| c == ' ' || c == '\t')
        .unwrap_or(text.len());
    let mut segs = vec![Seg::plain(
        ls,
        ls + first_end,
        &text[..first_end],
        RunStyle::SrcHeader,
    )];
    // The gap after the marker is its own muted segment (plain page
    // background), never swallowed into the colored language run —
    // a trailing-space-only header (`#+begin_src `) keeps its space
    // glyph so the caret has somewhere visible to sit.
    let mut i = first_end;
    let sp_start = i;
    while i < text.len() && (text.as_bytes()[i] == b' ' || text.as_bytes()[i] == b'\t') {
        i += 1;
    }
    if i > sp_start {
        segs.push(Seg::plain(
            ls + sp_start,
            ls + i,
            &text[sp_start..i],
            RunStyle::SrcHeader,
        ));
    }
    if i >= text.len() {
        return segs;
    }
    let tok_end = text[i..]
        .find(|c: char| c == ' ' || c == '\t' || c == '[' || c == '(')
        .map(|p| i + p)
        .unwrap_or(text.len());
    // The language token is a chip with visual padding spaces, so
    // the gap after the marker reads clearly on both sides. With
    // the caret on the line it reveals as the raw token (no pads).
    if reveal.all || reveal.on_element(ls, le) {
        segs.push(Seg::plain(
            ls + i,
            ls + tok_end,
            &text[i..tok_end],
            RunStyle::MonoKeyword,
        ));
    } else {
        segs.push(chip_seg(
            ls + i,
            ls + tok_end,
            &text[i..tok_end],
            RunStyle::MetaChip,
        ));
    }
    if tok_end < text.len() {
        segs.push(Seg::plain(
            ls + tok_end,
            le,
            &text[tok_end..],
            RunStyle::MetaMono,
        ));
    }
    segs
}

/// `#+KEY: value` line: key muted, value monospace muted. A
/// `#+RESULTS:` line gets a chip for the keyword itself. A
/// `#+TITLE:` value is heading-styled (bold, heading ink) and its
/// line is sized like a second-level heading (`TitleKeyword`).
pub(super) fn keyword_segs(
    store: &DecoStore,
    doc: &Document,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
) -> Vec<Seg> {
    let text = &doc.source()[ls..le];
    let Some(ci) = text.find(':') else {
        return vec![Seg::plain(ls, le, text, RunStyle::Muted)];
    };
    let kw = store.keyword_by_line.get(&ls);
    let chip_word = if kw.is_some_and(|k| k.key_eq("results")) {
        Some("RESULTS")
    } else if kw.is_some_and(|k| k.key_eq("caption")) {
        Some("CAPTION")
    } else {
        None
    };
    // Chip only while the caret is elsewhere; on the line (or in
    // source mode) the raw `#+KEY: value` form shows. CAPTION
    // lines stay visible as chip + caption text (they are not
    // hidden when the editor also shows the caption by an image).
    if let Some(word) = chip_word {
        if !reveal.all && !reveal.on_element(ls, le) {
            let mut segs = vec![chip_seg(ls, ls + ci, word, RunStyle::MetaChip)];
            let name = text[ci + 1..].trim_start();
            if !name.is_empty() {
                // Display without the colon separator; the segment range
                // still covers the raw rest for caret mapping.
                segs.push(Seg {
                    src_start: ls + ci,
                    src_end: le,
                    display: format!(" {name}"),
                    style: RunStyle::MetaMono,
                    widget: None,
                });
            }
            return segs;
        }
    }
    let mut segs = vec![Seg::plain(
        ls,
        ls + ci + 1,
        &text[..ci + 1],
        RunStyle::Muted,
    )];
    if ci + 1 < text.len() {
        let value_style = if kw.is_some_and(|k| k.key_eq("title")) {
            RunStyle::Heading(2)
        } else {
            RunStyle::MetaMono
        };
        segs.push(Seg::plain(ls + ci + 1, le, &text[ci + 1..], value_style));
    }
    segs
}

/// `#+transclude:` directive line: key muted, the `[[file:…]]` link
/// in the link style, the `:lines`/`:src` properties monospace muted.
/// The link element follows the body-link rule: with a description
/// the description is the link's name until the caret or selection
/// touches the link, then the raw `[[file:…][desc]]` shows; without
/// one the whole bracket link is the link's face (always visible —
/// there is nothing to hide). The rest of the line stays raw (it is
/// editable text; there are no other hidden markers).
pub(super) fn transclude_header_segs(
    ls: usize,
    le: usize,
    text: &str,
    reveal: RevealCtx,
) -> Vec<Seg> {
    let mut segs = Vec::new();
    let colon = text.find(':').unwrap_or(text.len());
    let key_end = (colon + 1).min(text.len());
    if key_end > 0 {
        segs.push(Seg::plain(
            ls,
            ls + key_end,
            &text[..key_end],
            RunStyle::Muted,
        ));
    }
    let rest_start = key_end;
    if let Some((rel_start, rel_end)) = crate::transclude::link_span(&text[rest_start..]) {
        let link_start = rest_start + rel_start;
        let link_end = (rest_start + rel_end).min(le);
        if link_start > rest_start {
            segs.push(Seg::plain(
                ls + rest_start,
                ls + link_start,
                &text[rest_start..link_start],
                RunStyle::Muted,
            ));
        }
        let link_text = &text[link_start..link_end];
        let desc = crate::transclude::desc_span(link_text);
        if let Some((ds, de)) = desc.filter(|_| !reveal.on_element(ls + link_start, ls + link_end))
        {
            // The description is the link's name; the brackets and
            // path hide around it like a body link.
            segs.push(Seg::hidden(ls + link_start, ls + link_start + ds));
            segs.push(Seg::plain(
                ls + link_start + ds,
                ls + link_start + de,
                &link_text[ds..de],
                RunStyle::LinkText,
            ));
            segs.push(Seg::hidden(ls + link_start + de, ls + link_end));
        } else {
            // No description, or the caret reveals the raw link.
            let style = if desc.is_some() {
                RunStyle::LinkPathRaw
            } else {
                RunStyle::LinkText
            };
            segs.push(Seg::plain(ls + link_start, ls + link_end, link_text, style));
        }
        if link_end < text.len() {
            segs.push(Seg::plain(
                ls + link_end,
                le,
                &text[link_end..],
                RunStyle::MetaMono,
            ));
        }
    } else if rest_start < text.len() {
        segs.push(Seg::plain(
            ls + rest_start,
            le,
            &text[rest_start..],
            RunStyle::MetaMono,
        ));
    }
    segs
}

/// `#+call:name(args)` element line: callee name as a chip, rest meta.
/// Visual only — babel execution is a non-goal in v1. Like the other
/// chips, the name reveals raw when the caret is on the line (and in
/// source mode), so caret steps across it paint where they land.
pub(super) fn babel_call_segs(
    store: &DecoStore,
    doc: &Document,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
) -> Vec<Seg> {
    let text = &doc.source()[ls..le];
    if reveal.all || reveal.on_element(ls, le) {
        return vec![Seg::plain(ls, le, text, RunStyle::Muted)];
    }
    let Some(bc) = store.babel_by_line.get(&ls) else {
        return vec![Seg::plain(ls, le, text, RunStyle::Muted)];
    };
    let Some(nr) = bc.part_content_range(orgcst::BabelCallPart::Name).map(sz) else {
        return vec![Seg::plain(ls, le, text, RunStyle::Muted)];
    };
    let (ns, ne) = nr;
    let mut segs = Vec::new();
    if ns > ls {
        segs.push(Seg::plain(ls, ns, &doc.source()[ls..ns], RunStyle::Muted));
    }
    segs.push(chip_seg(ns, ne, &doc.source()[ns..ne], RunStyle::MetaChip));
    if ne < le {
        segs.push(Seg::plain(
            ne,
            le,
            &doc.source()[ne..le],
            RunStyle::MetaMono,
        ));
    }
    segs
}

/// Special segments for the clocks on one line: humanized timestamp
/// chip + duration chip. ("CLOCK:" itself stays plain base text.)
pub(super) fn clock_specials(
    store: &DecoStore,
    doc: &Document,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
    today: Date,
) -> Vec<Seg> {
    let mut specials = Vec::new();
    for clock in store.clocks_within(ls, le) {
        if let Some(ts) = clock.timestamp() {
            let (s, e) = sz(ts.range());
            if s >= ls && e <= le {
                if reveal.on_element(s, e) {
                    specials.push(Seg::plain(
                        s,
                        e,
                        doc.slice(ts.range()),
                        RunStyle::TimestampChip,
                    ));
                } else if let Some(data) = TimestampData::from_org(&ts) {
                    specials.push(Seg {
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
        }
        if let Some(dr) = clock.part_range(ClockPart::Duration) {
            let (s, e) = sz(dr);
            if s >= ls && e <= le {
                if reveal.on_element(s, e) {
                    specials.push(Seg::plain(s, e, &doc.source()[s..e], RunStyle::MetaChip));
                } else {
                    specials.push(chip_seg(
                        s,
                        e,
                        doc.source()[s..e].trim(),
                        RunStyle::MetaChip,
                    ));
                }
            }
        }
    }
    specials
}

pub(super) fn greater_segs(
    store: &DecoStore,
    doc: &Document,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
    today: Date,
    gl: &GreaterLine,
) -> Vec<Seg> {
    let text = &doc.source()[ls..le];
    match gl.role {
        GreaterRole::Begin => {
            // Caret anywhere inside the block reveals the raw
            // begin line; otherwise the label chip stands. Raw
            // marker lines are monospace (only content is prose).
            if reveal.all || reveal.on_element(gl.start, gl.end) {
                vec![Seg::plain(ls, le, text, RunStyle::MetaMono)]
            } else {
                vec![chip_seg(ls, le, &gl.label, gl.chip)]
            }
        }
        GreaterRole::End => {
            // The end line stays visible (mono raw text, no code
            // background — like a comment block's end header).
            vec![Seg::plain(ls, le, text, RunStyle::MetaMono)]
        }
        GreaterRole::Body => {
            let base = if gl.label == "Verse" {
                RunStyle::Muted
            } else {
                RunStyle::Body
            };
            let mut segs = body_segs_with_base(store, doc, ls, le, reveal, today, base);
            if !reveal.all && store.cont_by_line.contains_key(&ls) {
                trim_leading_space_segs(&mut segs);
            }
            segs
        }
    }
}

pub(super) fn footnote_def_segs(
    store: &DecoStore,
    doc: &Document,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
    today: Date,
    def_start: usize,
) -> Vec<Seg> {
    if ls != def_start {
        return body_segs(store, doc, ls, le, reveal, today);
    }
    let text = &doc.source()[ls..le];
    let Some(close) = text.find(']') else {
        return body_segs(store, doc, ls, le, reveal, today);
    };
    let Some(label) = text.strip_prefix("[fn:").map(|t| &t[..close - 4]) else {
        return body_segs(store, doc, ls, le, reveal, today);
    };
    let label_end = ls + close + 1;
    let target = store.footnote_first_ref.get(label).copied();
    let (display, style) = if reveal.on_element(ls, label_end) {
        (text[..close + 1].to_string(), RunStyle::Body)
    } else if let Some(mapped) = map_script_text(label, true) {
        (mapped, RunStyle::Body)
    } else {
        (format!(" {label} "), RunStyle::MetaChip)
    };
    let mut specials = vec![Seg {
        src_start: ls,
        src_end: label_end,
        display,
        style,
        widget: target.map(|t| WidgetKind::FootnoteJump { target: t }),
    }];
    for obj in store.objects_within(ls, le) {
        let (s, e) = sz(obj.range());
        if s >= label_end && e <= le {
            specials.extend(one_object_segs(
                store,
                doc,
                obj,
                reveal.on_element(s, e),
                RunStyle::Body,
                today,
                le,
            ));
        }
    }
    merge_line(ls, le, &mut specials, RunStyle::Body, text)
}
