//! Decorations: per-line display segments derived from the orgcst tree.
//!
//! Each logical line becomes a list of segments mapping source byte
//! ranges to display text + style. Markers (heading stars, emphasis
//! delimiters, bracket-link paths, tag colons) are hidden unless the
//! caret/selection touches the line — the Typora reveal rule. Badges and
//! chips are segments with widget kinds the editor hit-tests.
//!
//! Tables are *not* segmented here: the editor renders them as a widget
//! from the core grid and marks their lines with [`BlockClass::Table`].

use std::collections::HashMap;

use orgpaper_core::config::CoreConfig;
use orgpaper_core::date::{Date, month_short};
use orgpaper_core::model::TimestampData;
use orgcst::{
    AstNode, BlockKind, CheckboxState, Document, HasParts, Headline, Item, ItemPart, MarkupKind,
    Object, Task,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunStyle {
    Body,
    Heading(u8),
    Muted,
    Faint,
    Mono,
    MonoMuted,
    MonoString,
    MonoComment,
    MonoNumber,
    MonoKeyword,
    Bold,
    Italic,
    Underline,
    Strike,
    Code,
    SrcHeader,
    TodoActive,
    TodoDone,
    PriorityChip,
    TagChip,
    PlanningChip,
    LinkText,
    LinkPathRaw,
    TimestampChip,
    CookieChip,
    Checkbox,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WidgetKind {
    /// Click toggles the checkbox whose list item starts at this offset.
    Checkbox { item_start: usize },
    /// Clicking cycles TODO for the entry starting here.
    TodoBadge { entry_start: usize },
    /// Clicking cycles priority for the entry starting here.
    Priority { entry_start: usize },
    /// Clicking recalculates with the single `#+TBLFM:` line starting
    /// at `line_start` (the button at that line's right edge).
    TableRecalc {
        table_start: usize,
        line_start: usize,
    },
    /// Jump to the footnote definition at this source offset. Plain
    /// click still places the caret (Typora reveal); Ctrl+click and
    /// RET on the reference activate it, like links.
    FootnoteJump { target: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    pub src_start: usize,
    pub src_end: usize,
    pub display: String,
    pub style: RunStyle,
    pub widget: Option<WidgetKind>,
}

impl Seg {
    fn plain(src_start: usize, src_end: usize, text: &str, style: RunStyle) -> Seg {
        Seg {
            src_start,
            src_end,
            display: text.to_string(),
            style,
            widget: None,
        }
    }

    fn hidden(src_start: usize, src_end: usize) -> Seg {
        Seg {
            src_start,
            src_end,
            display: String::new(),
            style: RunStyle::Faint,
            widget: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockClass {
    Heading { level: u8, entry_start: usize },
    Planning { entry_start: usize },
    Keyword,
    SrcHeader,
    SrcBody,
    DrawerHeader,
    DrawerBody,
    Table { table_start: usize },
    HorizontalRule,
    Body,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineDeco {
    pub src_start: usize,
    /// Excluding the trailing newline.
    pub src_end: usize,
    pub block: BlockClass,
    pub segs: Vec<Seg>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldKind {
    Subtree,
    Drawer,
    SrcBlock,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoldRange {
    /// Byte offset identifying the fold (heading start / drawer start /
    /// block start). Editor fold state is a set of these keys.
    pub key: usize,
    pub kind: FoldKind,
    /// Lines with src_start in [start, end) are hidden when folded.
    pub start: usize,
    pub end: usize,
}

/// Per-element reveal decision: an element shows its raw source (keeping
/// its decorative style/background) only when the caret or selection is
/// on that element itself. Heading stars are the exception: they reveal
/// whenever the caret is anywhere on the heading line.
#[derive(Debug, Clone, Copy)]
pub struct RevealCtx {
    pub caret: usize,
    pub sel: (usize, usize),
    pub all: bool,
}

impl RevealCtx {
    pub fn on_element(&self, s: usize, e: usize) -> bool {
        self.all || (s <= self.caret && self.caret <= e) || (s < self.sel.1 && self.sel.0 < e)
    }
}

pub struct Decorations {
    pub lines: Vec<LineDeco>,
    pub folds: Vec<FoldRange>,
}

fn sz(r: orgcst::TextRange) -> (usize, usize) {
    (u32::from(r.start()) as usize, u32::from(r.end()) as usize)
}

/// Human chip label for a timestamp: `Dec 20 · today +1w -2d`.
pub fn humanize_timestamp(ts: &TimestampData, today: Date) -> String {
    let Some(d) = ts.date_parsed() else {
        return ts.date.clone();
    };
    let mut s = format!("{} {}", month_short(d.month), d.day);
    let diff = d.diff_days(today);
    let rel = match diff {
        0 => "today",
        1 => "tomorrow",
        -1 => "yesterday",
        x if x < -1 => {
            return format!("{s} · {}d overdue", -x);
        }
        x => return format!("{s} · in {x}d"),
    };
    s.push_str(" · ");
    s.push_str(rel);
    if let Some(t) = &ts.time {
        s.push_str(&format!(" {t}"));
    }
    if let Some(r) = &ts.repeater {
        s.push_str(&format!(" {}", r.format()));
    }
    if let Some(dl) = &ts.delay {
        s.push_str(&format!(" {}", dl.format()));
    }
    s
}

/// Everything the per-line segment builders consult, collected once
/// per full build and kept by the editor so caret/selection moves can
/// recompute only the affected lines ([`rebuild_affected`]) instead
/// of rebuilding (and reparsing) the whole buffer.
pub struct DecoStore {
    heading_by_line: HashMap<usize, Task>,
    planning_by_line: HashMap<usize, usize>, // line start -> entry start
    table_line_start: HashMap<usize, usize>, // line start -> table start
    tblfm_lines: HashMap<usize, usize>,      // #+TBLFM: line start -> table start
    // Collected once per build, sorted by range start: per-line segment
    // builders binary-search these instead of re-walking the whole
    // syntax tree (`doc.objects()` / `doc.map::<Item>()`) for every line.
    objects: Vec<Object>,
    timestamps: Vec<orgcst::Timestamp>,
    item_by_line: HashMap<usize, Item>, // item range start -> item
    src_header_lines: HashMap<usize, ()>,
    src_body_lines: HashMap<usize, ()>,
    drawer_header_lines: HashMap<usize, ()>,
    drawer_body_lines: HashMap<usize, ()>,
    keyword_lines: std::collections::HashSet<usize>,
}

impl DecoStore {
    /// Table start when `line_start` is one of its `#+TBLFM:` lines.
    pub fn tblfm_table_start(&self, line_start: usize) -> Option<usize> {
        self.tblfm_lines.get(&line_start).copied()
    }

    /// Objects fully inside `[start, end]`. The vec is sorted by range
    /// start, so candidates are the slice whose starts fall in range.
    fn objects_within(&self, start: usize, end: usize) -> &[Object] {
        let lo = self.objects.partition_point(|o| sz(o.range()).0 < start);
        let hi = self.objects.partition_point(|o| sz(o.range()).0 < end);
        &self.objects[lo..hi]
    }

    /// Timestamps whose range starts in `[start, end]`, in source order.
    fn timestamps_within(&self, start: usize, end: usize) -> &[orgcst::Timestamp] {
        let lo = self
            .timestamps
            .partition_point(|t| sz(t.range()).0 < start);
        let hi = self
            .timestamps
            .partition_point(|t| sz(t.range()).0 < end);
        &self.timestamps[lo..hi]
    }
}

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
    let (dec, _store) = build_with_doc(&doc, caret, selection, today, reveal_all);
    (dec, doc)
}

/// Build decorations over an already-parsed document, also returning
/// the [`DecoStore`] the per-line builders consult. Keeping the store
/// lets the editor recompute only reveal-affected lines on caret or
/// selection moves ([`rebuild_affected`]) instead of rebuilding the
/// whole buffer (and reparsing) per keystroke.
pub fn build_with_doc(
    doc: &Document,
    caret: usize,
    selection: (usize, usize),
    today: Date,
    reveal_all: bool,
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
    let mut folds: Vec<FoldRange> = Vec::new();

    for block in doc.map::<orgcst::Block>() {
        let (bs, be) = sz(block.range());
        let interior = sz(block.interior_range());
        if matches!(block.kind(), BlockKind::Src | BlockKind::Example) {
            src_header_lines.insert(bs, ());
            for (ls, _) in &lines_spans {
                if *ls >= interior.0 && *ls < interior.1 {
                    src_body_lines.insert(*ls, ());
                }
                // The #+END_SRC line itself is a muted header too.
                if *ls >= interior.1 && *ls < be {
                    src_header_lines.insert(*ls, ());
                }
            }
            folds.push(FoldRange {
                key: bs,
                kind: FoldKind::SrcBlock,
                start: interior.0,
                end: interior.1,
            });
        }
    }
    for drawer in doc.drawers() {
        let (ds, de) = sz(drawer.range());
        drawer_header_lines.insert(ds, ());
        let body = sz(drawer.body_range());
        // Body = every line strictly between the :DRAWER: header and
        // its :END: line. (orgcst's body_range excludes property
        // lines of PROPERTIES drawers, which must still be muted.)
        let end_line = lines_spans
            .iter()
            .map(|(ls, _)| *ls)
            .filter(|ls| *ls < de)
            .last()
            .unwrap_or(ds);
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
            end: de,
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
        let end_line = lines_spans
            .iter()
            .map(|(ls, _)| *ls)
            .filter(|ls| *ls < de)
            .last()
            .unwrap_or(ds);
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
            end: de,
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

    let keyword_lines: std::collections::HashSet<usize> =
        doc.keywords().map(|k| sz(k.range()).0).collect();

    let store = DecoStore {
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
    };

    let mut lines: Vec<LineDeco> = Vec::with_capacity(lines_spans.len());
    for (ls, le) in &lines_spans {
        let (block, segs) = classify_line(&store, doc, *ls, *le, reveal_ctx, today);
        lines.push(LineDeco {
            src_start: *ls,
            src_end: *le,
            block,
            segs,
        });
    }

    (Decorations { lines, folds }, store)
}

/// Classify one line and build its segments against `store`/`doc`:
/// the single-line core shared by the full build and by
/// [`rebuild_affected`].
fn classify_line(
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
    } else if store.src_header_lines.contains_key(&ls) {
        (
            BlockClass::SrcHeader,
            vec![Seg::plain(ls, le, line_text, RunStyle::SrcHeader)],
        )
    } else if store.src_body_lines.contains_key(&ls) {
        (BlockClass::SrcBody, src_body_segs(ls, line_text))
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
        (
            BlockClass::HorizontalRule,
            vec![Seg::plain(
                ls,
                le,
                if reveal.all { line_text } else { "" },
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
    } else if store.keyword_lines.contains(&ls) {
        // A `#+TBLFM:` line gets its Recalculate button painted at
        // the right edge of the line by the editor (keyed off
        // `store.tblfm_lines`), so the line's own text is untouched.
        (
            BlockClass::Keyword,
            vec![Seg::plain(ls, le, line_text, RunStyle::Muted)],
        )
    } else {
        (BlockClass::Body, body_segs(store, doc, ls, le, reveal, today))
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
    lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            touched(l.src_start, l.src_end, old_caret, old_sel)
                || touched(l.src_start, l.src_end, new_caret, new_sel)
        })
        .map(|(i, _)| i)
        .collect()
}

fn is_horizontal_rule(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 5 && t.chars().all(|c| c == '-')
}

/// Merge sorted special segments (absolute source ranges within the line)
/// with plain text between them.
fn merge_line(
    line_start: usize,
    _line_end: usize,
    specials: &mut Vec<Seg>,
    base_style: RunStyle,
    text: &str,
) -> Vec<Seg> {
    specials.sort_by_key(|s| s.src_start);
    let mut out: Vec<Seg> = Vec::new();
    let mut cur = line_start;
    for sp in specials.drain(..) {
        if sp.src_start < cur {
            continue;
        }
        if sp.src_start > cur {
            let a = cur - line_start;
            let b = sp.src_start - line_start;
            out.push(Seg::plain(cur, sp.src_start, &text[a..b], base_style));
        }
        out.push(sp);
        cur = out.last().map(|s: &Seg| s.src_end).unwrap_or(cur);
    }
    if cur - line_start < text.len() {
        let a = cur - line_start;
        out.push(Seg::plain(
            cur,
            line_start + text.len(),
            &text[a..],
            base_style,
        ));
    }
    out
}

fn heading_segs(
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
    if let Some(tags) = task.tags() {
        let (gs, ge) = sz(tags.range());
        if reveal.all {
            specials.push(Seg::plain(gs, ge, &text[gs - ls..ge - ls], RunStyle::Faint));
        } else {
            let mut cur = gs;
            for tag in tags.iter() {
                let (a, b) = sz(tag.range());
                let name = tag.name();
                if a > cur {
                    specials.push(Seg::hidden(cur, a));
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
                specials.push(Seg::hidden(cur, ge));
            }
        }
    }

    merge_line(ls, le, &mut specials, style, text)
}

fn planning_segs(store: &DecoStore, doc: &Document, ls: usize, le: usize, reveal: RevealCtx, today: Date) -> Vec<Seg> {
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
    if let Some(pl) = task.and_then(|t| t.planning()) {
        for ts in [pl.scheduled(), pl.deadline(), pl.closed()]
            .into_iter()
            .flatten()
        {
            let (s, e) = sz(ts.range());
            if let Some(data) = TimestampData::from_org(&ts) {
                let display = if reveal.on_element(s, e) {
                    doc.slice(ts.range()).to_string()
                } else {
                    format!(" {} ", humanize_timestamp(&data, today))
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

fn object_segs_in(
    store: &DecoStore,
    doc: &Document,
    range_start: usize,
    range_end: usize,
    reveal: RevealCtx,
    _inner_text: &str,
    line_start: usize,
    _base_style: RunStyle,
    today: Date,
) -> Vec<Seg> {
    let mut out = Vec::new();
    for obj in store.objects_within(range_start, range_end) {
        let (s, e) = sz(obj.range());
        if s < range_start || e > range_end {
            continue;
        }
        let reveal_el = reveal.on_element(s, e);
        match obj {
            Object::Markup(m) => {
                let raw = doc.slice(m.range());
                let marker = m.kind().marker();
                let dlen = raw.chars().take_while(|c| *c == marker).count();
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
                let (ls2, le2) = (s, e);
                if reveal_el {
                    out.push(Seg::plain(
                        ls2,
                        le2,
                        doc.slice(link.range()),
                        RunStyle::LinkPathRaw,
                    ));
                } else if let Some(desc) = link.description() {
                    let (ds, de) = sz(desc.range());
                    out.push(Seg::hidden(ls2, ds));
                    out.push(Seg::plain(
                        ds,
                        de,
                        doc.slice(desc.range()),
                        RunStyle::LinkText,
                    ));
                    out.push(Seg::hidden(de, le2));
                } else {
                    out.push(Seg::plain(
                        ls2,
                        le2,
                        doc.slice(link.range()),
                        RunStyle::LinkText,
                    ));
                }
                let _ = line_start;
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
                        display: format!(" {} ", humanize_timestamp(&data, today)),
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
            _ => {}
        }
    }
    out
}

fn body_segs(store: &DecoStore, doc: &Document, ls: usize, le: usize, reveal: RevealCtx, today: Date) -> Vec<Seg> {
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
        if s < ls || e > le {
            continue;
        }
        let reveal_el = reveal.on_element(s, e);
        match obj {
            Object::Markup(m) => {
                let raw = doc.slice(m.range());
                let marker = m.kind().marker();
                let dlen = raw.chars().take_while(|c| *c == marker).count();
                let style = match m.kind() {
                    MarkupKind::Bold => RunStyle::Bold,
                    MarkupKind::Italic => RunStyle::Italic,
                    MarkupKind::Underline => RunStyle::Underline,
                    MarkupKind::StrikeThrough => RunStyle::Strike,
                    MarkupKind::Code | MarkupKind::Verbatim => RunStyle::Code,
                };
                if dlen == 0 || dlen * 2 >= raw.len() {
                    specials.push(Seg::plain(s, e, raw, style));
                } else {
                    if reveal_el {
                        specials.push(Seg::plain(s, s + dlen, &raw[..dlen], RunStyle::Faint));
                    } else {
                        specials.push(Seg::hidden(s, s + dlen));
                    }
                    specials.push(Seg::plain(
                        s + dlen,
                        e - dlen,
                        &raw[dlen..raw.len() - dlen],
                        style,
                    ));
                    if reveal_el {
                        specials.push(Seg::plain(
                            e - dlen,
                            e,
                            &raw[raw.len() - dlen..],
                            RunStyle::Faint,
                        ));
                    } else {
                        specials.push(Seg::hidden(e - dlen, e));
                    }
                }
            }
            Object::Link(link) => {
                if reveal_el {
                    specials.push(Seg::plain(
                        s,
                        e,
                        doc.slice(link.range()),
                        RunStyle::LinkPathRaw,
                    ));
                } else if let Some(desc) = link.description() {
                    let (ds, de) = sz(desc.range());
                    specials.push(Seg::hidden(s, ds));
                    specials.push(Seg::plain(
                        ds,
                        de,
                        doc.slice(desc.range()),
                        RunStyle::LinkText,
                    ));
                    specials.push(Seg::hidden(de, e));
                } else {
                    specials.push(Seg::plain(
                        s,
                        e,
                        doc.slice(link.range()),
                        RunStyle::LinkText,
                    ));
                }
            }
            Object::Timestamp(ts) => {
                if reveal_el {
                    specials.push(Seg::plain(
                        s,
                        e,
                        doc.slice(ts.range()),
                        RunStyle::TimestampChip,
                    ));
                } else if let Some(data) = TimestampData::from_org(ts) {
                    specials.push(Seg {
                        src_start: s,
                        src_end: e,
                        display: format!(" {} ", humanize_timestamp(&data, today)),
                        style: RunStyle::TimestampChip,
                        widget: None,
                    });
                }
            }
            Object::StatisticsCookie(_) => {
                specials.push(Seg {
                    src_start: s,
                    src_end: e,
                    display: doc.slice(obj.range()).to_string(),
                    style: RunStyle::CookieChip,
                    widget: None,
                });
            }
            _ => {}
        }
    }
    merge_line(ls, le, &mut specials, RunStyle::Body, text)
}

const SRC_KEYWORDS: &[&str] = &[
    "fn", "let", "pub", "impl", "struct", "enum", "trait", "use", "mod", "return", "if", "else",
    "for", "while", "loop", "match", "const", "static", "type", "where", "def", "class", "import",
    "from", "print", "function", "var", "var", "new", "int", "string", "bool", "true", "false",
    "null", "nil", "None", "True", "False",
];

/// Drawer body line: muted mono text with timestamp chips
/// (e.g. `:CREATED: [2026-12-16 Wed 01:03]` renders as a chip).
fn drawer_body_segs(
    store: &DecoStore,
    doc: &Document,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
    today: Date,
) -> Vec<Seg> {
    let mut segs = Vec::new();
    let mut cur = ls;
    for ts in store.timestamps_within(ls, le) {
        let (s, e) = sz(ts.range());
        if s < ls || e > le {
            continue;
        }
        if s > cur {
            segs.push(Seg::plain(cur, s, &doc.source()[cur..s], RunStyle::MonoMuted));
        }
        if reveal.on_element(s, e) {
            segs.push(Seg::plain(s, e, doc.slice(ts.range()), RunStyle::TimestampChip));
        } else if let Some(data) = TimestampData::from_org(&ts) {
            segs.push(Seg {
                src_start: s,
                src_end: e,
                display: format!(" {} ", humanize_timestamp(&data, today)),
                style: RunStyle::TimestampChip,
                widget: None,
            });
        } else {
            segs.push(Seg::plain(s, e, doc.slice(ts.range()), RunStyle::MonoMuted));
        }
        cur = e;
    }
    if cur < le {
        segs.push(Seg::plain(cur, le, &doc.source()[cur..le], RunStyle::MonoMuted));
    }
    if segs.is_empty() {
        segs.push(Seg::plain(ls, le, &doc.source()[ls..le], RunStyle::MonoMuted));
    }
    segs
}

fn src_body_segs(ls: usize, line_text: &str) -> Vec<Seg> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Buffer;

    #[test]
    fn heading_badges_and_reveal() {
        let cfg = CoreConfig::default();
        let src = "* TODO [#A] Ship it :work:\nbody /em/ [[file:x.org][desc]] text\n";
        let today = Date::new(2026, 12, 15).unwrap();
        let (dec, _doc) = build(src, &cfg, src.len(), (src.len(), src.len()), today, false);
        let h = &dec.lines[0];
        assert_eq!(
            h.block,
            BlockClass::Heading {
                level: 1,
                entry_start: 0
            }
        );
        // Stars always shown, even with the caret elsewhere.
        assert_eq!(h.segs[0].display, "*");
        let styles: Vec<RunStyle> = h.segs.iter().map(|s| s.style).collect();
        assert!(styles.contains(&RunStyle::TodoActive));
        assert!(styles.contains(&RunStyle::PriorityChip));
        assert!(styles.contains(&RunStyle::TagChip));
        let body = &dec.lines[1];
        let disp: String = body.segs.iter().map(|s| s.display.as_str()).collect();
        assert!(disp.contains("em"), "{disp}");
        assert!(disp.contains("desc"), "{disp}");
        assert!(!disp.contains("[[file"), "{disp}");
        let _ = Buffer::new_scratch(1);
    }

    #[test]
    fn tblfm_line_is_classified_for_recalc_button() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 15).unwrap();
        let src = "| Item | Total |\n|---+---|\n| a | |\n#+TBLFM: $2=$1*2\n#+TITLE: not a formula\n";
        let doc = orgcst::parse_with(src, &cfg.parse_config());
        let (dec, store) = build_with_doc(&doc, 0, (0, 0), today, false);
        let line_start = src.find("#+TBLFM:").unwrap();
        // The store maps the formula line to its table; the editor
        // paints the button from this (the line text itself carries
        // no extra segment, so nothing shifts or wraps differently).
        assert_eq!(store.tblfm_table_start(line_start), Some(0));
        let line = dec
            .lines
            .iter()
            .find(|l| l.src_start == line_start)
            .expect("tblfm line");
        assert_eq!(line.block, BlockClass::Keyword);
        let disp: String = line.segs.iter().map(|s| s.display.as_str()).collect();
        assert_eq!(disp, "#+TBLFM: $2=$1*2");
        assert!(line.segs.iter().all(|s| s.widget.is_none()), "{:?}", line.segs);
        // A keyword that is not a table formula is not mapped.
        let title_start = src.find("#+TITLE:").unwrap();
        assert_eq!(store.tblfm_table_start(title_start), None);
    }

    #[test]
    fn delimiter_only_markup_does_not_panic() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 15).unwrap();
        for src in ["***\n", "**\n", "a *** b\n", "****\n", "***bold\n"] {
            let (dec, _) = build(src, &cfg, src.len(), (src.len(), src.len()), today, false);
            assert!(!dec.lines.is_empty(), "{src:?}");
        }
    }

    #[test]
    fn per_element_reveal_keeps_styles() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 15).unwrap();
        let src = "* TODO [#A] Task :work:\nbody /em1/ and /em2/ end\n";

        // Caret inside /em1/: only that element reveals its delimiters,
        // inner text keeps the Italic style; /em2/ stays hidden.
        let at_em1 = src.find("em1").unwrap() + 1;
        let (dec, _) = build(src, &cfg, at_em1, (at_em1, at_em1), today, false);
        let body = &dec.lines[1];
        let disp: String = body.segs.iter().map(|s| s.display.as_str()).collect();
        assert!(disp.contains("/em1/"), "{disp}");
        assert!(!disp.contains("/em2/"), "{disp}");
        assert!(disp.contains("em2"), "{disp}");
        assert!(
            body.segs
                .iter()
                .any(|s| s.style == RunStyle::Italic && s.display == "em1"),
            "{:?}",
            body.segs
        );

        // Caret on the TODO keyword: raw text, badge style retained.
        let at_todo = src.find("TODO").unwrap() + 1;
        let (dec, _) = build(src, &cfg, at_todo, (at_todo, at_todo), today, false);
        let h = &dec.lines[0];
        let todo_seg = h
            .segs
            .iter()
            .find(|s| s.style == RunStyle::TodoActive)
            .expect("todo seg");
        assert_eq!(todo_seg.display, "TODO");
        // Stars reveal anywhere on the heading line.
        assert_eq!(h.segs[0].display, "*");

        // Caret in the title: todo stays a padded chip, stars revealed.
        let at_title = src.find("Task").unwrap();
        let (dec, _) = build(src, &cfg, at_title, (at_title, at_title), today, false);
        let h = &dec.lines[0];
        let todo_seg = h
            .segs
            .iter()
            .find(|s| s.style == RunStyle::TodoActive)
            .expect("todo seg");
        assert_eq!(todo_seg.display, " TODO ");
        assert_eq!(h.segs[0].display, "*");

        // Caret on a tag: raw :work: form with chip style.
        let at_tag = src.find("work").unwrap() + 1;
        let (dec, _) = build(src, &cfg, at_tag, (at_tag, at_tag), today, false);
        let h = &dec.lines[0];
        assert!(
            h.segs
                .iter()
                .any(|s| s.style == RunStyle::TagChip && s.display == ":work:"),
            "{:?}",
            h.segs
        );
    }
}
