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
use std::path::Path;

use crate::syntax::SyntaxRole;
use crate::transclude::{TransReadCache, TranscludeBlock};
use orgcst::{
    AstNode, BlockKind, CheckboxState, ClockPart, Document, FootnotePart, FootnoteShape, HasParts,
    Headline, InlineBabelCallPart, InlineSrcPart, Item, ItemPart, MarkupKind, Object, ScriptPart,
    Task,
};
use orgpaper_core::config::CoreConfig;
use orgpaper_core::date::Date;

use crate::datefmt::DateLocale;
use orgpaper_core::model::TimestampData;

mod body;
use body::*;
mod build;
pub use build::*;
mod classify;
pub use classify::*;
mod lines;
use lines::*;
mod objects;
use objects::*;
mod text;
use text::*;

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
    /// The right-edge button on a `#+transclude:` directive line:
    /// opens the target — externally in ordinary buffers, in a split
    /// to the right when the buffer is `init.org` (the settings
    /// brochure, where editing the config in place is the point).
    TranscludeOpen { anchor: usize },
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
    /// `#+TITLE:` line: rendered at the second-level heading size,
    /// value in the heading style; the key stays muted meta text.
    TitleKeyword,
    /// `#+transclude:` directive line: an editable Org line whose
    /// target content renders below it as read-only display lines
    /// (the editor's `LayoutEntry::Transclude`).
    TranscludeHeader,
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
    /// A `#+transclude:` block: the key is the directive line; the
    /// range is empty (no physical lines hide — the layout drops the
    /// virtual display lines instead).
    Transclude,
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
    /// Resolved `#+transclude:` blocks (sorted by anchor): the
    /// directive lines plus their read-only target content.
    pub transcludes: Vec<TranscludeBlock>,
}

impl Decorations {
    /// The transclude block anchored at `anchor` (a directive line
    /// start), if any.
    pub fn transclude_at(&self, anchor: usize) -> Option<&TranscludeBlock> {
        self.transcludes.iter().find(|b| b.anchor == anchor)
    }
}

fn sz(r: orgcst::TextRange) -> (usize, usize) {
    (u32::from(r.start()) as usize, u32::from(r.end()) as usize)
}

/// Human chip label for a timestamp, in the system locale's field
/// order and month names: `Dec 20 · today +1w -2d`, uk: `20 груд. ·
/// сьогодні …`. The raw source stamp is only shown unparsed.
///
/// `relative` gates the `· overdue` / `· in Nd` / `· today` suffix:
/// it is urgency language, so callers enable it only for the
/// `SCHEDULED:`/`DEADLINE:` planning slots of an entry that is not
/// done. Everywhere else (CLOSED, body and LOGBOOK stamps, CLOCK
/// ranges, planning of a finished entry) the chip is a neutral
/// localized date and time.
pub fn humanize_timestamp(
    ts: &TimestampData,
    today: Date,
    locale: DateLocale,
    relative: bool,
) -> String {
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
    let mut suffix = String::new();
    if let Some(r) = &ts.repeater {
        suffix.push_str(&format!(" {}", r.format()));
    }
    if let Some(dl) = &ts.delay {
        suffix.push_str(&format!(" {}", dl.format()));
    }
    if !relative {
        return format!("{s}{timepart}{suffix}");
    }
    let diff = d.diff_days(today);
    let rel = match diff {
        0 => "today",
        1 => "tomorrow",
        -1 => "yesterday",
        x if x < -1 => {
            return format!("{s} · {}d overdue{timepart}{suffix}", -x);
        }
        x => return format!("{s} · in {x}d{timepart}{suffix}"),
    };
    s.push_str(" · ");
    s.push_str(rel);
    s.push_str(&timepart);
    s.push_str(&suffix);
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
    /// `#+transclude:` directive line starts (classified as
    /// `TranscludeHeader`).
    transclude_lines: std::collections::HashSet<usize>,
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
            None,
            &mut TransReadCache::default(),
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
    fn title_keyword_is_heading_sized_anywhere() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src = "#+title: Doc title\n#+AUTHOR: Someone\n\n* Head\n#+TITLE: Later\n";
        let (dec, _) = build(src, &cfg, src.len(), (src.len(), src.len()), today, false);
        assert_eq!(dec.lines[0].block, BlockClass::TitleKeyword);
        assert_eq!(dec.lines[1].block, BlockClass::Keyword);
        // The later TITLE (outside the preamble) is sized the same.
        assert_eq!(dec.lines[4].block, BlockClass::TitleKeyword);
        // Display text is the raw line; the value carries the
        // heading style, the key stays muted.
        let disp: String = dec.lines[0]
            .segs
            .iter()
            .map(|s| s.display.as_str())
            .collect();
        assert_eq!(disp, "#+title: Doc title");
        assert!(
            dec.lines[0]
                .segs
                .iter()
                .any(|s| s.style == RunStyle::Heading(2) && s.display == " Doc title"),
            "{:?}",
            dec.lines[0].segs
        );
        assert!(
            dec.lines[0]
                .segs
                .iter()
                .any(|s| s.style == RunStyle::Muted && s.display == "#+title:"),
            "{:?}",
            dec.lines[0].segs
        );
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
            None,
            &mut TransReadCache::default(),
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
            None,
            &mut TransReadCache::default(),
        );
        assert!(
            disp_of(&dec.lines[1]).contains("Dec 20 · today"),
            "{:?}",
            dec.lines[1].segs
        );
    }

    #[test]
    fn relative_suffix_only_for_open_planning_slots() {
        // `Nd overdue` is urgency for an open entry's SCHEDULED /
        // DEADLINE. A finished entry's planning dates, CLOSED, and
        // inactive body stamps (LOGBOOK state lines) stay neutral.
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 20).unwrap();
        let src = "\
* DONE Old\n\
SCHEDULED: <2026-12-10 Thu> DEADLINE: <2026-12-12 Sat> CLOSED: [2026-12-11 Fri 10:00]\n\
- State \"DONE\" from \"TODO\" [2026-12-11 Fri 09:00]\n\
* TODO Open\n\
SCHEDULED: <2026-12-10 Thu>\n";
        let doc = orgcst::parse_with(src, &cfg.parse_config());
        let (dec, _) = build_with_doc(
            &doc,
            src.len(),
            (src.len(), src.len()),
            today,
            DateLocale::EN_US,
            false,
            &BTreeMap::new(),
            None,
            &mut TransReadCache::default(),
        );
        let done_planning = disp_of(&dec.lines[1]);
        assert!(done_planning.contains("Dec 10"), "{done_planning}");
        assert!(done_planning.contains("Dec 12"), "{done_planning}");
        assert!(done_planning.contains("Dec 11"), "{done_planning}");
        assert!(!done_planning.contains("overdue"), "{done_planning}");
        assert!(!done_planning.contains("today"), "{done_planning}");
        let state_line = disp_of(&dec.lines[2]);
        assert!(state_line.contains("Dec 11"), "{state_line}");
        assert!(!state_line.contains("overdue"), "{state_line}");
        let open_planning = disp_of(&dec.lines[4]);
        assert!(open_planning.contains("10d overdue"), "{open_planning}");
    }

    fn temp_trans_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("orgpaper-trans-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn transclude_directive_is_classified_resolved_and_folded() {
        let dir = temp_trans_dir("classify");
        std::fs::write(
            dir.join("todo.toml"),
            "priority_default = \"B\"\n\n[[todo]]\n",
        )
        .unwrap();
        let src = format!(
            "Before\n#+transclude: [[file:{}]] :src toml\nAfter\n",
            dir.join("todo.toml").display()
        );
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 29).unwrap();
        let doc = orgcst::parse_with(&src, &cfg.parse_config());
        let (dec, store) = build_with_doc(
            &doc,
            0,
            (0, 0),
            today,
            DateLocale::EN_US,
            false,
            &BTreeMap::new(),
            None,
            &mut TransReadCache::default(),
        );
        // One resolved block with the file's own line numbers.
        assert_eq!(dec.transcludes.len(), 1);
        let b = &dec.transcludes[0];
        let lines = b.lines.as_ref().expect("readable target");
        let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, vec!["priority_default = \"B\"", "", "[[todo]]"]);
        let numbers: Vec<usize> = lines.iter().map(|l| l.number).collect();
        assert_eq!(numbers, vec![1, 2, 3]);
        assert!(b.error.is_none());
        // The directive line is its own class, in the store, and
        // carries an (empty-range) fold keyed by the line.
        let ls = src.find("#+transclude:").unwrap();
        let line = dec.lines.iter().find(|l| l.src_start == ls).unwrap();
        assert_eq!(line.block, BlockClass::TranscludeHeader);
        assert!(store.transclude_lines.contains(&ls));
        let fold = dec
            .folds
            .iter()
            .find(|f| f.key == ls)
            .expect("transclude fold");
        assert_eq!(fold.kind, FoldKind::Transclude);
        assert_eq!(fold.start, fold.end);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transclude_missing_target_is_an_error_block() {
        let dir = temp_trans_dir("missing");
        let src = format!(
            "#+transclude: [[file:{}]] :src toml\n",
            dir.join("nope.toml").display()
        );
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 29).unwrap();
        let doc = orgcst::parse_with(&src, &cfg.parse_config());
        let (dec, _) = build_with_doc(
            &doc,
            0,
            (0, 0),
            today,
            DateLocale::EN_US,
            false,
            &BTreeMap::new(),
            None,
            &mut TransReadCache::default(),
        );
        assert_eq!(dec.transcludes.len(), 1);
        let b = &dec.transcludes[0];
        let err = b.error.as_deref().unwrap();
        assert!(err.starts_with("cannot read "), "{err}");
        // The error is the block's single display line (number 0),
        // so hit-testing/selection/copy treat it like any line.
        let lines = b.lines.as_ref().unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].number, 0);
        assert_eq!(lines[0].text, err);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transclude_lines_range_keeps_file_numbers() {
        let dir = temp_trans_dir("range");
        std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        let src = format!(
            "#+transclude: [[file:{}]] :lines 2-3\n",
            dir.join("a.txt").display()
        );
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 29).unwrap();
        let doc = orgcst::parse_with(&src, &cfg.parse_config());
        let (dec, _) = build_with_doc(
            &doc,
            0,
            (0, 0),
            today,
            DateLocale::EN_US,
            false,
            &BTreeMap::new(),
            None,
            &mut TransReadCache::default(),
        );
        let lines = dec.transcludes[0].lines.as_ref().unwrap();
        let pairs: Vec<(usize, &str)> = lines.iter().map(|l| (l.number, l.text.as_str())).collect();
        assert_eq!(pairs, vec![(2, "two"), (3, "three")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transclude_relative_target_resolves_against_the_base_dir() {
        // The app scenario: a buffer file (inbox.org) with a relative
        // `[[file:./agenda.org]]` directive; `base` is the buffer's
        // directory.
        let dir = temp_trans_dir("relative");
        std::fs::write(dir.join("agenda.org"), "* Agenda\n** TODO thing\n").unwrap();
        let src = "#+transclude: [[file:./agenda.org]] :src org\n";
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 29).unwrap();
        let doc = orgcst::parse_with(src, &cfg.parse_config());
        let (dec, _) = build_with_doc(
            &doc,
            0,
            (0, 0),
            today,
            DateLocale::EN_US,
            false,
            &BTreeMap::new(),
            Some(&dir),
            &mut TransReadCache::default(),
        );
        assert_eq!(dec.transcludes.len(), 1, "{:?}", dec.transcludes);
        let b = &dec.transcludes[0];
        assert!(b.error.is_none(), "error: {:?}", b.error);
        let lines = b.lines.as_ref().expect("content");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "* Agenda");
        assert_eq!(lines[0].number, 1);
        // The link span is buffer-absolute: the hover/ctrl+click
        // hit region of the directive's file link.
        assert_eq!(&src[b.link.0..b.link.1], "[[file:./agenda.org]]");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transclude_inside_a_src_block_is_body_text() {
        // A directive-looking line inside a src block body stays
        // body text: no block, no fold, no special class.
        let src = "#+begin_src toml\n#+transclude: [[file:x.toml]]\n#+end_src\n";
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 29).unwrap();
        let doc = orgcst::parse_with(src, &cfg.parse_config());
        let (dec, _) = build_with_doc(
            &doc,
            0,
            (0, 0),
            today,
            DateLocale::EN_US,
            false,
            &BTreeMap::new(),
            None,
            &mut TransReadCache::default(),
        );
        assert!(dec.transcludes.is_empty());
        let ls = src.find("#+transclude:").unwrap();
        let line = dec.lines.iter().find(|l| l.src_start == ls).unwrap();
        assert_eq!(line.block, BlockClass::SrcBody);
    }

    #[test]
    fn transclude_directive_link_shows_desc_and_reveals_at_caret() {
        let cfg = CoreConfig::default();
        let today = Date::new(2026, 12, 29).unwrap();
        let disp_at = |src: &str, caret: usize| {
            let doc = orgcst::parse_with(src, &cfg.parse_config());
            let (dec, _) = build_with_doc(
                &doc,
                caret,
                (caret, caret),
                today,
                DateLocale::EN_US,
                false,
                &BTreeMap::new(),
                None,
                &mut TransReadCache::default(),
            );
            let ls = src.find("#+transclude:").unwrap();
            disp_of(dec.lines.iter().find(|l| l.src_start == ls).unwrap())
        };
        let with_desc = "#+transclude: [[file:./agenda.org][Agenda]] :src org\n";
        // Caret away from the line: the description is the link's
        // name (the brackets and path hide around it).
        assert_eq!(disp_at(with_desc, 0), "#+transclude: Agenda :src org");
        // Caret on the link: the raw bracket link reveals.
        let caret = with_desc.find("Agenda").unwrap() + 1;
        assert_eq!(
            disp_at(with_desc, caret),
            "#+transclude: [[file:./agenda.org][Agenda]] :src org"
        );
        // No description: the whole bracket link is the link's face,
        // at any caret position.
        let plain = "#+transclude: [[file:./agenda.org]] :src org\n";
        assert_eq!(
            disp_at(plain, 0),
            "#+transclude: [[file:./agenda.org]] :src org"
        );
    }
}
