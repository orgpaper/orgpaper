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

use std::collections::{BTreeMap, HashMap};

use crate::syntax::SyntaxRole;
use orgcst::{
    AstNode, BlockKind, CheckboxState, ClockPart, Document, FootnotePart, FootnoteShape, HasParts,
    Headline, InlineBabelCallPart, InlineSrcPart, Item, ItemPart, MarkupKind, Object, ScriptPart,
    Task,
};
use orgpaper_core::config::CoreConfig;
use orgpaper_core::date::Date;

use crate::datefmt::DateLocale;
use orgpaper_core::model::TimestampData;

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
    /// Per-language syntax-highlight role (src/example/export bodies and
    /// inline-src bodies), resolved by the syntect/two-face grammars in
    /// [`crate::syntax`]. The editor paints each role with the active
    /// theme's syntax palette.
    Syntax(SyntaxRole),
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
    /// Generic spaced chip (` name ` on chip_bg): macro/target/citation/
    /// inline-src language/babel callee/export backend/ordered number.
    MetaChip,
    /// Monospace muted meta text without a chip background (src header
    /// switches/params, keyword values, clock durations).
    MetaMono,
    /// Admonition label chips (`#+begin_note/warning/tip`).
    NoteChip,
    WarningChip,
    TipChip,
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
    Heading {
        level: u8,
        entry_start: usize,
    },
    Planning {
        entry_start: usize,
    },
    Keyword,
    SrcHeader,
    SrcBody,
    DrawerHeader,
    DrawerBody,
    Table {
        table_start: usize,
    },
    HorizontalRule,
    /// Interior (and begin/end) lines of a quote/special/verse block.
    GreaterBlock {
        start: usize,
    },
    /// Lines of a center block (painted centered, with the bar).
    CenterBlock {
        start: usize,
    },
    /// `#+BEGIN_COMMENT` block (all lines; header role per line).
    CommentBlock,
    /// `#+BEGIN_EXPORT` header lines (like SrcHeader).
    ExportHeader,
    /// Export block body lines (like SrcBody: solid code block).
    ExportBody,
    /// `#+BEGIN:` dynamic block begin/end lines (interior is Body).
    DynamicHeader,
    /// LaTeX environment lines (markers raw, body undecorated).
    LatexBlock,
    /// Fixed-width area lines (`: …`), incl. `#​+RESULTS:` output.
    FixedWidth,
    /// `# comment` lines.
    CommentLine,
    /// Footnote definition lines.
    FootnoteDef {
        def_start: usize,
    },
    /// A `CLOCK:` line outside a drawer (drawer clocks stay DrawerBody
    /// but get the same clock segments).
    ClockLine,
    Body,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineDeco {
    pub src_start: usize,
    /// Excluding the trailing newline.
    pub src_end: usize,
    pub block: BlockClass,
    pub segs: Vec<Seg>,
    /// Hanging-indent anchor: source offset where list item text
    /// starts on this line. Soft-wrapped sub-rows of this line align
    /// under that column (editor-side, from the shaped widths).
    pub hang_src: Option<usize>,
    /// Continuation line of a list item: (item first line start,
    /// item text start there). The editor shifts the whole line by
    /// the shaped width of the item prefix, and the line's own
    /// leading spaces are trimmed from its segments, so the text
    /// aligns strictly under the item text.
    pub cont_indent: Option<(usize, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GreaterRole {
    Begin,
    Body,
    End,
}

/// Per-line info for quote/center/special/verse block lines.
#[derive(Debug, Clone)]
pub struct GreaterLine {
    pub start: usize,
    pub end: usize,
    pub label: String,
    pub chip: RunStyle,
    pub role: GreaterRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FoldKind {
    Subtree,
    Drawer,
    SrcBlock,
    /// Quote/center/special/verse/comment/export/dynamic block body.
    GreaterBlock,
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

/// Human chip label for a timestamp, in the system locale's field
/// order and month names: `Dec 20 · today +1w -2d`, uk: `20 груд. ·
/// сьогодні …`. The raw source stamp is only shown unparsed.
pub fn humanize_timestamp(ts: &TimestampData, today: Date, locale: DateLocale) -> String {
    let Some(d) = ts.date_parsed() else {
        return ts.date.clone();
    };
    let mut s = locale.chip_date(d);
    // Time part, including a range end (`10:00–11:30` same-day, or
    // `10:00 – Dec 20 11:30` across days): the range end used to be
    // dropped, so a closed CLOCK range chip lost its second stamp.
    let mut timepart = String::new();
    if let Some(t) = &ts.time {
        timepart.push(' ');
        timepart.push_str(t);
        if let Some(et) = &ts.end_time {
            let same_day =
                ts.end_date.is_none() || ts.end_date.as_deref() == Some(ts.date.as_str());
            if same_day {
                timepart.push_str(&format!("–{et}"));
            } else if let Some(ed) = ts.end_date.as_deref().and_then(Date::parse) {
                timepart.push_str(&format!(" – {}", locale.chip_date(ed)));
                timepart.push_str(&format!(" {et}"));
            }
        }
    }
    let diff = d.diff_days(today);
    let rel = match diff {
        0 => "today",
        1 => "tomorrow",
        -1 => "yesterday",
        x if x < -1 => {
            return format!("{s} · {}d overdue{timepart}", -x);
        }
        x => return format!("{s} · in {x}d{timepart}"),
    };
    s.push_str(" · ");
    s.push_str(rel);
    s.push_str(&timepart);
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
    /// System-locale display format for timestamp chips (fixed at
    /// build time; segment rebuilds reuse the store).
    locale: DateLocale,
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
    keyword_by_line: HashMap<usize, orgcst::Keyword>,
    babel_by_line: HashMap<usize, orgcst::BabelCall>,
    /// `#+MACRO:` definitions by name: (arg names, body).
    macros: HashMap<String, (Vec<String>, String)>,
    /// Footnote label -> definition start; label -> first reference start.
    footnote_defs: HashMap<String, usize>,
    footnote_first_ref: HashMap<String, usize>,
    clocks: Vec<orgcst::Clock>,
    clock_line_starts: std::collections::HashSet<usize>,
    /// Radio-link occurrence ranges (prose matching a `<<<target>>>`).
    radio_occs: Vec<(usize, usize)>,
    greater_by_line: HashMap<usize, GreaterLine>,
    export_header_lines: HashMap<usize, ()>,
    export_body_lines: HashMap<usize, ()>,
    comment_header_lines: HashMap<usize, ()>,
    comment_body_lines: HashMap<usize, ()>,
    latex_header_lines: HashMap<usize, ()>,
    latex_body_lines: HashMap<usize, ()>,
    dynamic_header_lines: HashMap<usize, ()>,
    fixed_width_lines: std::collections::HashSet<usize>,
    comment_line_lines: std::collections::HashSet<usize>,
    footnote_def_lines: HashMap<usize, usize>, // line start -> def start
    /// Computed display labels for ordered items (`2.`, `b)` …).
    ordered_labels: HashMap<usize, String>,
    /// List item first line start -> source offset of item text.
    hang_by_line: HashMap<usize, usize>,
    /// List item continuation lines: line start -> (item first line
    /// start, item text start on that line).
    cont_by_line: HashMap<usize, (usize, usize)>,
    /// User-editable Org-language-name -> grammar-name alias table
    /// (from `AppConfig::syntax_aliases`), consulted when resolving a
    /// src/export/inline-src body's language.
    syntax_aliases: BTreeMap<String, String>,
    /// Per-line syntect-highlighted segments for src/example/export
    /// block bodies, keyed by line start. Built once per full build
    /// (highlighting is stateful and caret-independent); the per-line
    /// builders read from it instead of re-highlighting.
    syntax_by_line: HashMap<usize, Vec<Seg>>,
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

    /// Clocks whose range starts in `[start, end]`, in source order.
    fn clocks_within(&self, start: usize, end: usize) -> &[orgcst::Clock] {
        let lo = self.clocks.partition_point(|c| sz(c.range()).0 < start);
        let hi = self.clocks.partition_point(|c| sz(c.range()).0 < end);
        &self.clocks[lo..hi]
    }

    /// Timestamps whose range starts in `[start, end]`, in source order.
    fn timestamps_within(&self, start: usize, end: usize) -> &[orgcst::Timestamp] {
        let lo = self.timestamps.partition_point(|t| sz(t.range()).0 < start);
        let hi = self.timestamps.partition_point(|t| sz(t.range()).0 < end);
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
    let (dec, _store) = build_with_doc(
        &doc,
        caret,
        selection,
        today,
        DateLocale::EN_US,
        reveal_all,
        &BTreeMap::new(),
    );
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
    locale: DateLocale,
    reveal_all: bool,
    aliases: &BTreeMap<String, String>,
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
        (
            BlockClass::Keyword,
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

/// Strip leading spaces/tabs from the front segments of a list-item
/// continuation line: the editor re-adds the indent as a measured
/// x-offset (strict alignment under the item text in a proportional
/// font), so the source spaces must not also be painted.
fn trim_leading_space_segs(segs: &mut Vec<Seg>) {
    for seg in segs.iter_mut() {
        if seg.display.is_empty() {
            continue;
        }
        let trimmed = seg.display.trim_start_matches([' ', '\t']);
        let removed = seg.display.len() - trimmed.len();
        if removed == 0 {
            break;
        }
        seg.display = trimmed.to_string();
        seg.src_start += removed;
        if !seg.display.is_empty() {
            break;
        }
    }
    segs.retain(|s| !(s.display.is_empty() && s.src_start == s.src_end));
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

fn is_horizontal_rule(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 5 && t.chars().all(|c| c == '-')
}

fn super_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'a' => 'ᵃ',
        'b' => 'ᵇ',
        'c' => 'ᶜ',
        'd' => 'ᵈ',
        'e' => 'ᵉ',
        'f' => 'ᶠ',
        'g' => 'ᵍ',
        'h' => 'ʰ',
        'i' => 'ⁱ',
        'j' => 'ʲ',
        'k' => 'ᵏ',
        'l' => 'ˡ',
        'm' => 'ᵐ',
        'n' => 'ⁿ',
        'o' => 'ᵒ',
        'p' => 'ᵖ',
        'r' => 'ʳ',
        's' => 'ˢ',
        't' => 'ᵗ',
        'u' => 'ᵘ',
        'v' => 'ᵛ',
        'w' => 'ʷ',
        'x' => 'ˣ',
        'y' => 'ʸ',
        'z' => 'ᶻ',
        'A' => 'ᴬ',
        'B' => 'ᴮ',
        'D' => 'ᴰ',
        'E' => 'ᴱ',
        'G' => 'ᴳ',
        'H' => 'ᴴ',
        'I' => 'ᴵ',
        'J' => 'ᴶ',
        'K' => 'ᴷ',
        'L' => 'ᴸ',
        'M' => 'ᴹ',
        'N' => 'ᴺ',
        'O' => 'ᴼ',
        'P' => 'ᴾ',
        'R' => 'ᴿ',
        'T' => 'ᵀ',
        'U' => 'ᵁ',
        'V' => 'ⱽ',
        'W' => 'ᵂ',
        'β' => 'ᵝ',
        'γ' => 'ᵞ',
        'δ' => 'ᵟ',
        'θ' => 'ᶿ',
        'φ' => 'ᵠ',
        'χ' => 'ᵡ',
        _ => return None,
    })
}

fn sub_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        'a' => 'ₐ',
        'e' => 'ₑ',
        'h' => 'ₕ',
        'i' => 'ᵢ',
        'j' => 'ⱼ',
        'k' => 'ₖ',
        'l' => 'ₗ',
        'm' => 'ₘ',
        'n' => 'ₙ',
        'o' => 'ₒ',
        'p' => 'ₚ',
        'r' => 'ᵣ',
        's' => 'ₛ',
        't' => 'ₜ',
        'u' => 'ᵤ',
        'v' => 'ᵥ',
        'x' => 'ₓ',
        'β' => 'ᵦ',
        'γ' => 'ᵧ',
        _ => return None,
    })
}

fn map_script_text(text: &str, superscript: bool) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        out.push(if superscript {
            super_char(c)?
        } else {
            sub_char(c)?
        });
    }
    Some(out)
}

/// Replace `\name` entity spellings in a plain text slice with their
/// glyphs (used for script bodies, whose inner objects we do not
/// segment in v1). Longest known-name prefix wins, like the parser.
fn expand_entities_in_text(text: &str, doc: &Document) -> String {
    if !text.contains('\\') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < text.len() {
        if bytes[i] == b'\\' {
            let start = i + 1;
            let mut end = start;
            while end < text.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            let mut done = false;
            let mut l = end;
            while l > start {
                let name = &text[start..l];
                if let Some(def) = doc.config().entity_get(name) {
                    out.push_str(def.utf8());
                    i = l;
                    if text[i..].starts_with("{}") {
                        i += 2;
                    }
                    done = true;
                    break;
                }
                l -= 1;
            }
            if done {
                continue;
            }
            out.push('\\');
            i += 1;
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Substitute `$1`, `$2`… in a `#+MACRO:` body with call arguments
/// (missing arguments expand to empty, as in Emacs).
fn expand_macro_body(body: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$' {
            let mut num = String::new();
            while let Some(&d) = chars.peek() {
                if d.is_ascii_digit() {
                    num.push(chars.next().unwrap());
                } else {
                    break;
                }
            }
            if num.is_empty() {
                out.push('$');
            } else if let Ok(n) = num.parse::<usize>() {
                if n >= 1 {
                    if let Some(a) = args.get(n - 1) {
                        out.push_str(a);
                    }
                } else {
                    out.push('$');
                    out.push_str(&num);
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Strip one markup layer (`=30=` / `~x~` → `30` / `x`) when the whole
/// argument is wrapped; used for macro arguments shown as results.
fn strip_one_markup_layer(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 3 {
        let (f, l) = (b[0], b[b.len() - 1]);
        if f == l && matches!(f, b'=' | b'~') && !s[1..s.len() - 1].contains(f as char) {
            return &s[1..s.len() - 1];
        }
    }
    s
}

fn chip_seg(s: usize, e: usize, label: &str, style: RunStyle) -> Seg {
    Seg {
        src_start: s,
        src_end: e,
        display: format!(" {label} "),
        style,
        widget: None,
    }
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

fn planning_segs(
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
                    format!(" {} ", humanize_timestamp(&data, today, store.locale))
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

/// Segments for one Org object. `base` is the surrounding text style
/// (Body in body lines, Heading in titles); `line_end` clips objects
/// whose range runs past the line (line breaks include the newline).
/// Shared by heading titles and body lines — the two used to carry
/// copy-pasted match arms.
fn one_object_segs(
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
                    display: format!(" {} ", humanize_timestamp(&data, today, store.locale)),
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

fn script_segs(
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

fn object_segs_in(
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

/// `#+BEGIN_SRC python :var a=0` header line: marker muted, the
/// language token as a keyword, switches/params monospace muted —
/// all at the shared meta size (13.5), same as keyword lines.
fn header_line_segs(ls: usize, le: usize, text: &str, reveal: RevealCtx) -> Vec<Seg> {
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
/// `#+RESULTS:` line gets a chip for the keyword itself.
fn keyword_segs(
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
        segs.push(Seg::plain(
            ls + ci + 1,
            le,
            &text[ci + 1..],
            RunStyle::MetaMono,
        ));
    }
    segs
}

/// `#+call:name(args)` element line: callee name as a chip, rest meta.
/// Visual only — babel execution is a non-goal in v1. Like the other
/// chips, the name reveals raw when the caret is on the line (and in
/// source mode), so caret steps across it paint where they land.
fn babel_call_segs(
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
fn clock_specials(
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
                        display: format!(" {} ", humanize_timestamp(&data, today, store.locale)),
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

fn greater_segs(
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

fn footnote_def_segs(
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

fn body_segs(
    store: &DecoStore,
    doc: &Document,
    ls: usize,
    le: usize,
    reveal: RevealCtx,
    today: Date,
) -> Vec<Seg> {
    body_segs_with_base(store, doc, ls, le, reveal, today, RunStyle::Body)
}

fn body_segs_with_base(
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
fn drawer_body_segs(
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
                display: format!(" {} ", humanize_timestamp(&data, today, store.locale)),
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
fn highlight_block_body(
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
        let src =
            "| Item | Total |\n|---+---|\n| a | |\n#+TBLFM: $2=$1*2\n#+TITLE: not a formula\n";
        let doc = orgcst::parse_with(src, &cfg.parse_config());
        let (dec, store) = build_with_doc(
            &doc,
            0,
            (0, 0),
            today,
            DateLocale::EN_US,
            false,
            &BTreeMap::new(),
        );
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
        assert!(
            line.segs.iter().all(|s| s.widget.is_none()),
            "{:?}",
            line.segs
        );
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

    fn disp_of(line: &LineDeco) -> String {
        line.segs.iter().map(|s| s.display.as_str()).collect()
    }

    #[test]
    fn entity_script_footnote_display_and_jump_widgets() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src = "a \\alpha and x_{2} y^2 note[fn:1] end\n\n[fn:1] def text\n";
        let (dec, _) = build(src, &cfg, 0, (0, 0), today, false);
        let disp = disp_of(&dec.lines[0]);
        assert!(disp.contains('α'), "{disp}");
        assert!(disp.contains("x₂"), "{disp}");
        assert!(disp.contains("y²"), "{disp}");
        assert!(disp.contains("note¹"), "{disp}");
        assert!(!disp.contains("\\alpha"), "{disp}");
        assert!(!disp.contains("[fn:"), "{disp}");
        let def_start = src.find("[fn:1] def").unwrap();
        let ref_start = src.find("[fn:1] end").unwrap();
        assert!(
            dec.lines[0]
                .segs
                .iter()
                .any(|s| s.widget == Some(WidgetKind::FootnoteJump { target: def_start })),
            "{:?}",
            dec.lines[0].segs
        );
        let deff = &dec.lines[2];
        assert_eq!(deff.block, BlockClass::FootnoteDef { def_start });
        assert!(disp_of(deff).starts_with('¹'), "{}", disp_of(deff));
        assert!(
            deff.segs
                .iter()
                .any(|s| s.widget == Some(WidgetKind::FootnoteJump { target: ref_start })),
            "{:?}",
            deff.segs
        );
        // Back on the entity: raw source revealed.
        let at = src.find("alpha").unwrap() + 1;
        let (dec, _) = build(src, &cfg, at, (at, at), today, false);
        assert!(
            disp_of(&dec.lines[0]).contains("\\alpha"),
            "{}",
            disp_of(&dec.lines[0])
        );
    }

    #[test]
    fn line_break_marker_is_muted_not_a_real_break() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src = "first line\\\\\nsecond\n";
        let (dec, _) = build(src, &cfg, 0, (0, 0), today, false);
        assert!(
            dec.lines[0]
                .segs
                .iter()
                .any(|s| s.style == RunStyle::Faint && s.display == "\\\\"),
            "{:?}",
            dec.lines[0].segs
        );
    }

    #[test]
    fn macro_chip_plus_expansion_and_results_argument() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src = "#+MACRO: greet(name) Hello $1\nSay {{{greet(world)}}} now and {{{results(=30=)}}} end\n";
        let (dec, _) = build(src, &cfg, 0, (0, 0), today, false);
        let line = &dec.lines[1];
        let disp = disp_of(line);
        assert!(disp.contains("Hello world"), "{disp}");
        // Defined macros show only the expansion (no chip).
        assert!(
            line.segs
                .iter()
                .any(|s| s.style == RunStyle::Muted && s.display == "Hello world"),
            "{:?}",
            line.segs
        );
        assert!(!disp.contains("{{{greet}}}"), "{disp}");
        assert!(
            line.segs
                .iter()
                .any(|s| s.style == RunStyle::Code && s.display == " 30 "),
            "{:?}",
            line.segs
        );
    }

    #[test]
    fn inline_src_and_babel_chips() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src = "Use src_rust{println!(\"hi\")} to print and call_add(1, 2) here\n";
        let (dec, _) = build(src, &cfg, 0, (0, 0), today, false);
        let line = &dec.lines[0];
        let disp = disp_of(line);
        assert!(!disp.contains("src_rust{"), "{disp}");
        assert!(!disp.contains("call_add"), "{disp}");
        // The language word is hidden entirely; only the
        // highlighted body shows (raw source on reveal).
        assert!(!disp.contains("rust"), "{disp}");
        // The body is highlighted by the rust grammar: the string
        // literal carries a Syntax(String) role (the highlighter may
        // split it into quote + content tokens, so match on the
        // content rather than the exact `"hi"` span).
        assert!(
            line.segs.iter().any(|s| {
                matches!(s.style, RunStyle::Syntax(SyntaxRole::String)) && s.display.contains("hi")
            }),
            "{:?}",
            line.segs
        );
        assert!(disp.contains("println!"), "{disp}");
        assert!(
            line.segs
                .iter()
                .any(|s| s.style == RunStyle::Muted && s.display == "add"),
            "{:?}",
            line.segs
        );
        assert!(
            line.segs
                .iter()
                .any(|s| s.style == RunStyle::Code && s.display == " (1, 2) "),
            "{:?}",
            line.segs
        );
    }

    #[test]
    fn src_block_body_is_syntax_highlighted() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src = "#+begin_src rust\nfn main() {\n    let s = \"hi\"; // c\n}\n#+end_src\n";
        let (dec, _) = build(src, &cfg, 0, (0, 0), today, false);
        // Line 1 is a src body line.
        let body = &dec.lines[1];
        assert_eq!(body.block, BlockClass::SrcBody);
        // Line 2 carries the string and comment roles from the rust
        // grammar (stateful highlighting across the block).
        let line2 = &dec.lines[2];
        assert!(
            line2
                .segs
                .iter()
                .any(|s| matches!(s.style, RunStyle::Syntax(SyntaxRole::String))
                    && s.display.contains("hi")),
            "{:?}",
            line2.segs
        );
        assert!(
            line2
                .segs
                .iter()
                .any(|s| matches!(s.style, RunStyle::Syntax(SyntaxRole::Comment))),
            "{:?}",
            line2.segs
        );
        // The highlighted segments tile the line and reproduce its text
        // exactly, so caret mapping stays byte-accurate.
        let disp: String = line2.segs.iter().map(|s| s.display.as_str()).collect();
        assert_eq!(disp, "    let s = \"hi\"; // c");
    }

    #[test]
    fn src_block_unknown_language_falls_back_to_naive() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        // A language with no grammar (and no alias) keeps the naive
        // highlighter: `#` comment and a quoted string still get the
        // legacy Mono* styles.
        let src = "#+begin_src not-a-lang\nlet x = \"s\"; # note\n#+end_src\n";
        let (dec, _) = build(src, &cfg, 0, (0, 0), today, false);
        let line = &dec.lines[1];
        assert_eq!(line.block, BlockClass::SrcBody);
        assert!(
            line.segs.iter().any(|s| s.style == RunStyle::MonoComment),
            "{:?}",
            line.segs
        );
        assert!(
            line.segs.iter().any(|s| s.style == RunStyle::MonoString),
            "{:?}",
            line.segs
        );
    }

    #[test]
    fn greater_comment_fixed_and_clock_blocks() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 18).unwrap();
        let src = "#+begin_note\nThis is *note*.\n#+end_note\n\n#+begin_comment\nhidden\n#+end_comment\n\n# a comment\n\n: fixed line\n";
        // Caret after the block: begin line shows the label chip.
        let (dec, _) = build(src, &cfg, src.len(), (src.len(), src.len()), today, false);
        assert_eq!(dec.lines[0].block, BlockClass::GreaterBlock { start: 0 });
        assert!(
            dec.lines[0]
                .segs
                .iter()
                .any(|s| s.style == RunStyle::NoteChip && s.display == " Note "),
            "{:?}",
            dec.lines[0].segs
        );
        assert!(disp_of(&dec.lines[1]).contains("note"));
        assert_eq!(disp_of(&dec.lines[2]), "#+end_note");
        assert_eq!(dec.lines[4].block, BlockClass::CommentBlock);
        assert_eq!(dec.lines[5].block, BlockClass::CommentBlock);
        assert!(
            dec.lines[5]
                .segs
                .iter()
                .any(|s| s.style == RunStyle::MonoMuted && s.display == "hidden")
        );
        assert_eq!(dec.lines[8].block, BlockClass::CommentLine);
        assert!(
            dec.lines[8]
                .segs
                .iter()
                .any(|s| s.style == RunStyle::Muted && s.display == "# a comment")
        );
        assert_eq!(dec.lines[10].block, BlockClass::FixedWidth);
        assert!(
            dec.lines[10]
                .segs
                .iter()
                .any(|s| s.style == RunStyle::MonoMuted && s.display == ": fixed line")
        );
    }

    #[test]
    fn clock_in_logbook_gets_range_and_duration_chips() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 18).unwrap();
        let src = "* T\n:LOGBOOK:\nCLOCK: [2026-12-18 Fri 10:00]--[2026-12-18 Fri 11:30] =>  1:30\n:END:\n";
        let (dec, _) = build(src, &cfg, 0, (0, 0), today, false);
        let line = &dec.lines[2];
        assert_eq!(line.block, BlockClass::DrawerBody);
        assert!(
            line.segs
                .iter()
                .any(|s| s.style == RunStyle::TimestampChip && s.display.contains("11:30")),
            "{:?}",
            line.segs
        );
        assert!(
            line.segs
                .iter()
                .any(|s| s.style == RunStyle::MetaChip && s.display.contains("1:30")),
            "{:?}",
            line.segs
        );
    }

    #[test]
    fn results_keyword_chip_over_fixed_width_output() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src = "#+RESULTS: calculate-sum\n: 0\n";
        // Caret elsewhere: RESULTS is a chip; on the line it is raw.
        let (dec, _) = build(src, &cfg, src.len(), (src.len(), src.len()), today, false);
        assert_eq!(dec.lines[0].block, BlockClass::Keyword);
        assert!(
            dec.lines[0]
                .segs
                .iter()
                .any(|s| s.style == RunStyle::MetaChip && s.display == " RESULTS "),
            "{:?}",
            dec.lines[0].segs
        );
        assert_eq!(dec.lines[1].block, BlockClass::FixedWidth);
    }

    #[test]
    fn ordered_and_descriptive_list_display() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src = "1. first item\n2. second\n\n- term :: definition here\n";
        let (dec, _) = build(src, &cfg, src.len(), (src.len(), src.len()), today, false);
        assert!(
            dec.lines[0]
                .segs
                .iter()
                .any(|s| s.style == RunStyle::Body && s.display == "1."),
            "{:?}",
            dec.lines[0].segs
        );
        assert!(
            dec.lines[1]
                .segs
                .iter()
                .any(|s| s.style == RunStyle::Body && s.display == "2."),
            "{:?}",
            dec.lines[1].segs
        );
        let term_line = &dec.lines[3];
        assert!(
            term_line
                .segs
                .iter()
                .any(|s| s.style == RunStyle::Bold && s.display == "term"),
            "{:?}",
            term_line.segs
        );
        let disp = disp_of(term_line);
        assert!(disp.contains("definition here"), "{disp}");
        assert!(disp.contains(" ::"), "{disp}");
        assert_eq!(term_line.hang_src, Some(src.find("definition").unwrap()));
    }

    #[test]
    fn citation_target_and_export_snippet_chips() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src = "See [cite:@smith2020] and <<anchor>> plus @@html:<b>x</b>@@ end\n";
        let (dec, _) = build(src, &cfg, 0, (0, 0), today, false);
        let line = &dec.lines[0];
        let disp = disp_of(line);
        assert!(!disp.contains("[cite:"), "{disp}");
        for want in [" @smith2020 ", " <<anchor>> "] {
            assert!(
                line.segs
                    .iter()
                    .any(|s| s.style == RunStyle::MetaChip && s.display == want),
                "missing chip {want:?} in {:?}",
                line.segs
            );
        }
        // The whole export snippet is one continuous code span.
        assert!(
            line.segs
                .iter()
                .any(|s| s.style == RunStyle::Code && s.display == "@@html:<b>x</b>@@"),
            "{:?}",
            line.segs
        );
    }

    #[test]
    fn continuation_indent_shown_in_source_mode_but_trimmed_in_live() {
        // Regression: the trimmed leading spaces of a list-item
        // continuation were dropped in source mode too, where no
        // continuation offset re-adds them — the line painted
        // flush left while the caret column still counted the
        // spaces (col 3 before the first word).
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src =
            "- Save-conflict confirmation is answered by a\n  single keypress (revert reloads)\n";
        let (live, _) = build(src, &cfg, 0, (0, 0), today, false);
        assert_eq!(disp_of(&live.lines[1]), "single keypress (revert reloads)");
        assert!(live.lines[1].cont_indent.is_some());
        let (raw, _) = build(src, &cfg, 0, (0, 0), today, true);
        assert_eq!(disp_of(&raw.lines[1]), "  single keypress (revert reloads)");
        // One-space continuation (after backspacing one of the two
        // spaces in live mode) is still the item's line.
        let one = "- text\n text\n";
        let (dec, _) = build(one, &cfg, 0, (0, 0), today, false);
        assert!(dec.lines[1].cont_indent.is_some(), "{:?}", dec.lines[1]);
        assert_eq!(disp_of(&dec.lines[1]), "text");
    }

    #[test]
    fn horizontal_rule_and_babel_call_reveal_on_caret() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src = "intro\n-----\n#+call: add(1, 2)\n";
        // Caret elsewhere: rule hidden, babel name a chip.
        let (dec, _) = build(src, &cfg, 0, (0, 0), today, false);
        assert_eq!(disp_of(&dec.lines[1]), "");
        assert!(
            disp_of(&dec.lines[2]).contains(" add "),
            "{:?}",
            dec.lines[2].segs
        );
        // Caret on the rule: raw dashes show so steps are visible.
        let on_rule = src.find("-----").unwrap() + 2;
        let (dec, _) = build(src, &cfg, on_rule, (on_rule, on_rule), today, false);
        assert_eq!(disp_of(&dec.lines[1]), "-----");
        // Caret on the call line (and source mode): raw line.
        let on_call = src.find("add").unwrap() + 1;
        let (dec, _) = build(src, &cfg, on_call, (on_call, on_call), today, false);
        assert_eq!(disp_of(&dec.lines[2]), "#+call: add(1, 2)");
        let (raw, _) = build(src, &cfg, 0, (0, 0), today, true);
        assert_eq!(disp_of(&raw.lines[2]), "#+call: add(1, 2)");
        assert_eq!(disp_of(&raw.lines[1]), "-----");
    }

    #[test]
    fn tag_gap_reveals_when_caret_in_tag_group() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        // Org tag groups are contiguous (`:work::play:`); the
        // `::` between the names is the hidden gap segment.
        let src = "* Task :work::play:\n";
        let gap = src.find("::").unwrap() + 1;
        let (dec, _) = build(src, &cfg, gap, (gap, gap), today, false);
        let h = &dec.lines[0];
        assert!(
            h.segs
                .iter()
                .any(|s| s.src_start == gap - 1 && s.display == "::"),
            "gap seg not revealed: {:?}",
            h.segs
        );
    }

    #[test]
    fn timestamp_chip_follows_system_locale_order() {
        // Under a day-first (European) system locale the chip reads
        // `20 Dec`, not the American `Dec 20`; names stay English.
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src = "* Task\nSCHEDULED: <2026-12-20>\n";
        let doc = orgcst::parse_with(src, &cfg.parse_config());
        let uk = DateLocale::from_id("uk_UA.UTF-8");
        let (dec, _) = build_with_doc(
            &doc,
            src.len(),
            (src.len(), src.len()),
            today,
            uk,
            false,
            &BTreeMap::new(),
        );
        assert!(
            disp_of(&dec.lines[1]).contains("20 Dec · today"),
            "{:?}",
            dec.lines[1].segs
        );
        let (dec, _) = build_with_doc(
            &doc,
            src.len(),
            (src.len(), src.len()),
            today,
            DateLocale::EN_US,
            false,
            &BTreeMap::new(),
        );
        assert!(
            disp_of(&dec.lines[1]).contains("Dec 20 · today"),
            "{:?}",
            dec.lines[1].segs
        );
    }
}
