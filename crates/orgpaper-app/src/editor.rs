//! The Typora-style editor view: a custom GPUI element laying out wrapped,
//! decorated logical lines, with widgets (checkbox/TODO/priority/table),
//! folding, inline images for standalone image links, and IME support via
//! `EntityInputHandler` (patterned on GPUI's own `input.rs` example).
//!
//! Layout facts from each paint are cached back into the entity
//! (`last_layout`), mouse handlers and IME callbacks read them next frame.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui::{
    App, AsyncApp, Bounds, ClipboardItem, Context, DragMoveEvent, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, ExternalPaths, FocusHandle, Focusable,
    FontWeight, GlobalElementId, Hsla, InspectorElementId, InteractiveElement, IntoElement,
    KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, Render, ScrollDelta, ScrollEvent, SharedString, Style, Styled, TextAlign, TextRun,
    UTF16Selection, UnderlineStyle, WeakEntity, Window, actions, div, fill, point, px, size,
};
use orgcst::{AstNode as OrgAstNode, Document, HasParts as _, MarkupKind, Object};
use orgpaper_core::config::CoreConfig;
use orgpaper_core::date::Date;
use orgpaper_core::spell::{LanguageId, Misspelling};
use orgpaper_service::OrgService;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::buffer::{Buffer, Group, next_grapheme_boundary, prev_grapheme_boundary};
use crate::decorations::{
    BlockClass, DecoStore, Decorations, FoldRange, LineDeco, RunStyle, Seg, WidgetKind,
    affected_line_indices, build_with_doc, rebuild_affected,
};
use crate::syntax::SyntaxRole;
use crate::theme::{Theme, font, mono_font};

actions!(
    editor,
    [
        EditorBackspace,
        EditorDelete,
        EditorBackspaceWord,
        EditorDeleteWord,
        EditorKillWholeLine,
        EditorLeft,
        EditorRight,
        EditorUp,
        EditorDown,
        EditorWordLeft,
        EditorWordRight,
        EditorSelectWordLeft,
        EditorSelectWordRight,
        EditorPrevParagraph,
        EditorNextParagraph,
        EditorSelectPrevParagraph,
        EditorSelectNextParagraph,
        EditorSelectLeft,
        EditorSelectRight,
        EditorSelectUp,
        EditorSelectDown,
        EditorHome,
        EditorEnd,
        EditorSelectAll,
        EditorPaste,
        EditorCut,
        EditorCopy,
        EditorUndo,
        EditorRedo,
        EditorPageUp,
        EditorPageDown,
        EditorNewline,
    ]
);

pub fn bind_editor_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", EditorBackspace, Some("Editor")),
        KeyBinding::new("delete", EditorDelete, Some("Editor")),
        // Shift+Backspace/Delete are the ordinary keys (no wider
        // match in GPUI otherwise: the chord falls through unbound).
        KeyBinding::new("shift-backspace", EditorBackspace, Some("Editor")),
        KeyBinding::new("shift-delete", EditorDelete, Some("Editor")),
        // Ctrl+Backspace/Delete delete by word (like M-Backspace/M-d);
        // Ctrl+Shift+Backspace/Delete clear the whole logical line,
        // leaving the empty line (and its newline) in place.
        KeyBinding::new("ctrl-backspace", EditorBackspaceWord, Some("Editor")),
        KeyBinding::new("ctrl-delete", EditorDeleteWord, Some("Editor")),
        KeyBinding::new("ctrl-shift-backspace", EditorKillWholeLine, Some("Editor")),
        KeyBinding::new("ctrl-shift-delete", EditorKillWholeLine, Some("Editor")),
        KeyBinding::new("left", EditorLeft, Some("Editor")),
        KeyBinding::new("right", EditorRight, Some("Editor")),
        KeyBinding::new("up", EditorUp, Some("Editor")),
        KeyBinding::new("down", EditorDown, Some("Editor")),
        // Word/paragraph motion (Shift extends the selection).
        KeyBinding::new("ctrl-left", EditorWordLeft, Some("Editor")),
        KeyBinding::new("ctrl-right", EditorWordRight, Some("Editor")),
        KeyBinding::new("ctrl-shift-left", EditorSelectWordLeft, Some("Editor")),
        KeyBinding::new("ctrl-shift-right", EditorSelectWordRight, Some("Editor")),
        KeyBinding::new("ctrl-up", EditorPrevParagraph, Some("Editor")),
        KeyBinding::new("ctrl-down", EditorNextParagraph, Some("Editor")),
        KeyBinding::new("ctrl-shift-up", EditorSelectPrevParagraph, Some("Editor")),
        KeyBinding::new("ctrl-shift-down", EditorSelectNextParagraph, Some("Editor")),
        KeyBinding::new("shift-left", EditorSelectLeft, Some("Editor")),
        KeyBinding::new("shift-right", EditorSelectRight, Some("Editor")),
        KeyBinding::new("shift-up", EditorSelectUp, Some("Editor")),
        KeyBinding::new("shift-down", EditorSelectDown, Some("Editor")),
        KeyBinding::new("home", EditorHome, Some("Editor")),
        KeyBinding::new("end", EditorEnd, Some("Editor")),
        // No Cmd/Ctrl-C/X/A/V bindings here: in the Emacs profile
        // C-a is beginning-of-line, C-v page-down, C-y yank, M-w
        // copy, C-w kill — all via the workspace interceptor. The
        // system profile's clipboard/select-all keys are handled
        // there too (see `handle_keystroke`), so switching profiles
        // in `keybindings.toml` needs no rebinding at startup. Word and
        // paragraph motion below rides Ctrl on every platform; the
        // macOS system profile's Option variants are intercepted
        // in the workspace before these actions can fire.
        KeyBinding::new("pageup", EditorPageUp, Some("Editor")),
        KeyBinding::new("pagedown", EditorPageDown, Some("Editor")),
        KeyBinding::new("enter", EditorNewline, Some("Editor")),
        // Shift+Enter is a plain newline (Emacs reserves S-RET for
        // table copy-down); list items are created with Alt+RET and
        // headings after the subtree with Ctrl+RET (workspace keys).
        KeyBinding::new("shift-enter", EditorNewline, Some("Editor")),
    ]);
}

const PAGE_PAD_X: f32 = 20.0;
const PAGE_PAD_TOP: f32 = 28.0;
const PAGE_MAX_WIDTH: f32 = 780.0;
/// Fold chevron glyph width in the gutter left of the text column.
/// The chevron column is always reserved, so toggling folds never
/// shifts text.
const CHEVRON_W: f32 = 8.0;
/// Equal gap between adjacent gutter columns — fold chevron,
/// line numbers, text — so the three read as one marginalia group
/// whether line numbers are shown or not.
const GUTTER_GAP: f32 = 8.0;

mod layout;
use layout::*;
mod paint;
mod paint_table;
use paint_table::*;
mod table_visual;
use table_visual::*;
pub use table_visual::{TableContext, TableNav};
mod text;
pub use text::*;

mod kill;
mod mouse;
mod nav;
mod objects;
mod spell;
mod tables;
mod view;
mod visual;
mod vnav;
use vnav::*;

/// Bitmask of caches that need rebuilding: LAYOUT, DECORATIONS, SYNTAX.
/// Each consumer clears its own flag when it refreshes, enabling partial
/// invalidation instead of forcing a cold reparse of the whole document.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct CacheFlags(u8);

const CACHE_LAYOUT: u8 = 1 << 0;
const CACHE_DECORATIONS: u8 = 1 << 1;
const CACHE_SYNTAX: u8 = 1 << 2;

impl CacheFlags {
    fn all() -> Self {
        Self(CACHE_LAYOUT | CACHE_DECORATIONS | CACHE_SYNTAX)
    }

    const fn layout() -> Self {
        Self(CACHE_LAYOUT)
    }
    const fn decorations() -> Self {
        Self(CACHE_DECORATIONS)
    }
    const fn syntax() -> Self {
        Self(CACHE_SYNTAX)
    }

    fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
    fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }
    fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
    fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl std::ops::BitOr for CacheFlags {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

pub struct EditorView {
    focus_handle: FocusHandle,
    pub buffer: Buffer,
    service: Arc<OrgService>,
    theme: Theme,
    /// Buffer revision at the last decorations build; compared
    /// against `buffer.rev()` instead of comparing full texts.
    last_rev: u64,
    /// Pending cache invalidations: LAYOUT | DECORATIONS | SYNTAX.
    /// Each consumer clears its own flag when it refreshes.
    pending: CacheFlags,
    decorations: Option<Rc<Decorations>>,
    document: Option<Rc<Document>>,
    /// Per-line builder context from the last full decorations
    /// build; kept so caret/selection moves can recompute only the
    /// reveal-affected lines (`rebuild_affected`).
    deco_store: Option<Rc<DecoStore>>,
    /// Standalone image-link lines (line start -> path) for the
    /// current text, recomputed on text change.
    image_lines: HashMap<usize, ImageLineInfo>,
    /// Loaded image display sizes by path (full-document layout
    /// heights without re-reading headers every frame).
    image_size_cache: HashMap<PathBuf, (f32, f32)>,
    /// Computed table visuals keyed by (table start, hash of the
    /// table's source slice, content width bits).
    table_visual_cache: HashMap<(usize, u64, u32), Rc<TableVisual>>,
    spell: Vec<Misspelling>,
    /// Raw spellcheck result for the last built revision: recomputed only when
    /// the buffer text changes, never on caret/selection moves
    /// (those only re-filter it into `spell` via `spell_visible`).
    spell_raw: Vec<Misspelling>,
    /// `spell_raw` is stale for the current text. Recomputed over
    /// the whole document once the typing quiet period expires
    /// (see `ensure_decorations`), not synchronously per keystroke.
    spell_stale: bool,
    /// The misspelling under the caret stays hidden until this
    /// deadline (typing quiet period after the last edit), so the
    /// word being typed is not underlined mid-input.
    spell_quiet_until: Instant,
    /// Force the next `ensure_decorations` to recompute spell
    /// ranges even if text/caret/selection are unchanged (set by
    /// the quiet-period timer when it expires).
    spell_force: bool,
    /// Whether this buffer checks spelling at all (per-buffer
    /// toggle in the modeline; the workspace owns the state and
    /// pushes it here via `set_spell`).
    spell_enabled: bool,
    /// Concrete active dictionary ids for this buffer.
    spell_languages: Vec<LanguageId>,
    shape_cache: HashMap<(u64, u64, u32), ShapeEntry>,
    last_caret: usize,
    last_sel: (usize, usize),
    last_click: Option<(Instant, usize, u8)>,
    /// Like [`Self::last_click`], for clicks on transclude block
    /// content (separate counter: block clicks key on the directive
    /// anchor plus display line; the anchor alone is also a real
    /// buffer offset).
    last_trans_click: Option<(Instant, (usize, usize), u8)>,
    goal_x: Option<f32>,
    /// Symbolic column (grapheme count from line start) for vertical
    /// motion; preserved across consecutive Up/Down like Emacs goal
    /// column, only reset by horizontal moves and edits.
    goal_column: Option<usize>,
    last_visible_caret: usize,
    pub context_menu_target: Option<WeakEntity<crate::workspace::WorkspaceView>>,
    pub scroll_y: f32,
    last_layout: Option<Rc<LayoutCache>>,
    /// Center the caret after the next paint (whose fresh layout
    /// replaces `last_layout`); used when the buffer just switched
    /// and the cached layout still describes the previous buffer.
    pending_center_caret: bool,
    selecting: bool,
    /// Active double/triple-click drag extension: (unit, start, end)
    /// of the originally selected unit while the button is held.
    click_drag: Option<(ClickDragUnit, usize, usize)>,
    marked_range: Option<(usize, usize)>,
    pub folds: HashSet<usize>,
    folds_seeded: bool,
    pub table_nav: Option<TableNav>,
    /// (table_start, zone) currently hovered for insert affordances.
    hover_table: Option<(usize, TableHover)>,
    /// Ctrl is held and the pointer is over a link/footnote/widget:
    /// render shows the pointing-hand cursor (browser-style
    /// ctrl+click affordance; plain click still places the caret).
    hover_pointer: bool,
    /// Pointer is over the scrollbar thumb: the cursor is a plain
    /// arrow there, not the text I-beam (same hover-state mechanism
    /// as `hover_pointer` for links).
    hover_sb: bool,
    /// Last pointer position seen, for recomputing the pointer
    /// cursor the moment Ctrl is pressed/released (no move needed).
    last_mouse_pos: Option<Point<Pixels>>,
    core_cfg: CoreConfig,
    /// User-editable Org-language-name -> grammar-name alias table for
    /// code highlighting (from `AppConfig::syntax_aliases`), pushed by
    /// the workspace on config load/reload.
    syntax_aliases: std::collections::BTreeMap<String, String>,
    pub source_mode: bool,
    last_deco_source: Option<bool>,
    /// Emacs mark mode (C-Space): movement extends the region from
    /// the anchor instead of collapsing the selection.
    mark_mode: bool,
    /// Last command was a kill (consecutive kills append in the ring).
    last_was_kill: bool,
    /// (start, end, ring index) of the last yank, for M-y cycling.
    yank_span: Option<(usize, usize, usize)>,
    /// Recent edit highlights (minad/goggles-style): (start, end,
    /// kind 0=insert 1=delete 2=replace, when). Only recorded for
    /// discrete commands (undo/yank/kill/delete/transpose), never
    /// for plain typing — `goggle_armed` gates the recording.
    goggles: Vec<(usize, usize, u8, Instant)>,
    goggle_armed: bool,
    /// I-search state for match highlighting: (query, current match).
    search_highlight: Option<(String, Option<(usize, usize)>)>,
    /// Show absolute line numbers in the left gutter.
    pub line_numbers: bool,
    /// Last external-drag position (on_drop carries no position).
    drag_pos: Option<Point<Pixels>>,
    /// Overlay-scrollbar visibility state.
    sb_vis: crate::scrollbar::ScrollbarVis,
    /// Thumb drag grab offset (px below the thumb top) while dragging.
    sb_drag: Option<f32>,
    /// scroll_y seen at the last render, to wake the thumb on
    /// programmatic scroll changes (caret reveal, PageUp/Down).
    sb_seen_scroll: f32,
    /// Selection endpoints inside transclude blocks (display-only
    /// content; the buffer caret never sits here, keyboard motion
    /// skips blocks). `vcaret` is the point end, `vanchor` the mark
    /// end — either may be real (the buffer's own anchor/head). Set by
    /// mouse drag / shift+click / select-clicks only.
    vcaret: Option<crate::transclude::VPos>,
    /// Virtual selection mark end (same shape as [`Self::vcaret`]).
    vanchor: Option<crate::transclude::VPos>,
    /// True while a virtual selection is active: the user dragged or
    /// shift/click-selected inside blocks. A passive mousedown point
    /// (no drag) sets the endpoints but not this — nothing is painted
    /// or copied until the selection is active.
    vselect: bool,
    /// Cached transclude target reads (stat stamp + content), keyed
    /// by path: an unchanged file is not re-read on every decorations
    /// rebuild; an external edit re-reads on the next check.
    trans_read_cache: crate::transclude::TransReadCache,
    /// Shaped transclude block visuals keyed by (anchor, content
    /// hash): an unchanged target is not re-shaped per frame; a
    /// re-read or theme change misses.
    transclude_visual_cache: HashMap<(usize, u64), Rc<TranscludeVisual>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_heading_in_line_cases() {
        // Plain line becomes a level-1 heading; caret shifts by 2.
        assert_eq!(toggle_heading_in_line("hello", 3), ("* hello".into(), 5));
        assert_eq!(toggle_heading_in_line("", 0), ("* ".into(), 2));
        // Headings of any level lose all stars + the one space.
        assert_eq!(toggle_heading_in_line("* hello", 4), ("hello".into(), 2));
        assert_eq!(toggle_heading_in_line("*** hello", 9), ("hello".into(), 5));
        // Caret inside the stripped prefix lands at the line start.
        assert_eq!(toggle_heading_in_line("** hello", 1), ("hello".into(), 0));
        // Emphasis runs are not headings.
        assert_eq!(
            toggle_heading_in_line("**bold**", 0),
            ("* **bold**".into(), 2)
        );
        // Round trip.
        let (l, c) = toggle_heading_in_line("Task one", 8);
        assert_eq!(toggle_heading_in_line(&l, c), ("Task one".into(), 8));
    }

    #[test]
    fn cookie_segment_requires_letter_and_digits_only() {
        // Real cookies.
        assert_eq!(parse_cookie_segment("<r>").align, Some(ColAlign::Right));
        assert_eq!(parse_cookie_segment("<l>").align, Some(ColAlign::Left));
        assert_eq!(parse_cookie_segment("<c>").align, Some(ColAlign::Center));
        assert_eq!(parse_cookie_segment("<15>").width, Some(15));
        let c = parse_cookie_segment("<r10>");
        assert_eq!(c.align, Some(ColAlign::Right));
        assert_eq!(c.width, Some(10));
        assert_eq!(parse_cookie_segment("--<20>--").width, Some(20));
        // Keybinding notation is not a cookie: `=C-x <right>=` used to
        // right-align the Emacs column of docs/keybindings.org.
        for tok in ["<right>", "<left>", "<center>", "<r10x>", "<10r>", "<>"] {
            let c = parse_cookie_segment(tok);
            assert_eq!(c.align, None, "{tok}");
            assert_eq!(c.width, None, "{tok}");
            assert_eq!(find_cookie_token(tok), None, "{tok}");
        }
        assert_eq!(find_cookie_token("=C-x <right>="), None);
        assert_eq!(find_cookie_token("x <r10> y"), Some("<r10>".to_string()));
        // No cookie segment is split out as a faint token.
        assert!(cookie_segments("=C-x <right>=").iter().all(|(_, tok)| !tok));
        assert!(
            cookie_segments("a <r10> b")
                .iter()
                .any(|(s, tok)| *tok && s == "<r10>")
        );
    }

    #[test]
    fn shape_safe_replaces_newlines_without_changing_length() {
        assert_eq!(shape_safe("a\nb\r\nc"), "a b  c");
        assert_eq!(shape_safe("plain"), "plain");
        // Byte length is preserved, so source offsets still map.
        let s = shape_safe("ї\nї");
        assert_eq!(s.len(), "ї\nї".len());
        assert_eq!(s, "ї ї");
    }

    #[test]
    fn kill_line_range_stops_at_cell_end() {
        // Inside a cell: kill to the cell end only, never the pipe,
        // the newline, or the next row (the paint_table crash).
        let text = "| foo bar | baz |\n| one | two |\n";
        assert_eq!(kill_line_range(text, 6, Some(9)), Some((6, 9)));
        assert_eq!(kill_line_range(text, 9, Some(9)), None);
        // Outside a cell: ordinary line kill.
        let plain = "hello world\nnext\n";
        assert_eq!(kill_line_range(plain, 5, None), Some((5, 11)));
        // At line end: kill the newline itself.
        assert_eq!(kill_line_range(plain, 11, None), Some((11, 12)));
        assert_eq!(kill_line_range("abc", 3, None), None);
        assert_eq!(kill_line_range("", 0, None), None);
    }

    #[test]
    fn goggle_worthy_counts_characters_not_bytes() {
        assert!(!goggle_worthy("ї", "")); // one 2-byte letter deleted
        assert!(!goggle_worthy("", "ї")); // one inserted
        assert!(!goggle_worthy("a", ""));
        assert!(!goggle_worthy("", ""));
        assert!(goggle_worthy("її", "")); // two letters deleted
        assert!(goggle_worthy("ab", "x")); // region replaced
        assert!(goggle_worthy("", "ab")); // multi-char yank/insert
    }

    #[test]
    fn spell_visible_suppresses_caret_word_only_while_quiet() {
        let m = |start: usize, end: usize, word: &str| Misspelling {
            start,
            end,
            word: word.to_string(),
        };
        let all = || vec![m(0, 4, "helo"), m(6, 11, "wrld")];
        // Quiet (just typed): caret inside/at end of "helo" hides only it.
        let vis = spell_visible(all(), 4, true);
        assert_eq!(vis.len(), 1);
        assert_eq!(vis[0].word, "wrld");
        // Caret just past the word (space typed) shows it right away.
        assert_eq!(spell_visible(all(), 5, true).len(), 2);
        // Not quiet (input finished): everything shows.
        assert_eq!(spell_visible(all(), 2, false).len(), 2);
    }

    #[test]
    fn remap_misspellings_shifts_through_edits() {
        let m = |start: usize, end: usize, word: &str| Misspelling {
            start,
            end,
            word: word.to_string(),
        };
        let words = |v: &[Misspelling]| {
            v.iter()
                .map(|m| (m.start, m.end))
                .collect::<Vec<(usize, usize)>>()
        };
        let all = || vec![m(0, 4, "helo"), m(6, 11, "wrld")];
        // One-edit chain from a former `(start, old_end, new_end)` tuple.
        let ch = |(s, oe, ne): (usize, usize, usize)| {
            vec![crate::undo::AppEditSet {
                edits: vec![crate::undo::AppEdit {
                    range: s..oe,
                    replacement: "x".repeat(ne - s),
                    replaced: String::new(),
                }],
            }]
        };
        // Insert 2 chars at 0 (typing before the first word): both shift.
        assert_eq!(
            words(&remap_misspellings(all(), &ch((0, 0, 2)))),
            vec![(2, 6), (8, 13)]
        );
        // Insert exactly at the second word's start: it shifts, first stays.
        assert_eq!(
            words(&remap_misspellings(all(), &ch((6, 6, 9)))),
            vec![(0, 4), (9, 14)]
        );
        // Insert exactly at the first word's end: no word moves or grows.
        assert_eq!(
            words(&remap_misspellings(all(), &ch((4, 4, 5)))),
            vec![(0, 4), (7, 12)]
        );
        // Insert inside the first word: overlapped range drops.
        assert_eq!(
            words(&remap_misspellings(all(), &ch((2, 2, 3)))),
            vec![(7, 12)]
        );
        // Delete 6 chars covering the first word and the gap: the
        // overlapped first word drops, the second shifts left.
        assert_eq!(
            words(&remap_misspellings(all(), &ch((0, 6, 0)))),
            vec![(0, 5)]
        );
        // Delete the second word itself: dropped, first stays.
        assert_eq!(
            words(&remap_misspellings(all(), &ch((6, 11, 6)))),
            vec![(0, 4)]
        );
        // Edit after both words: unchanged.
        assert_eq!(
            words(&remap_misspellings(all(), &ch((20, 25, 22)))),
            vec![(0, 4), (6, 11)]
        );
    }

    #[test]
    fn cont_prefix_start_drops_cross_line_prefix() {
        // Normal same-line item: "- " prefix measured whole.
        let text = "- hello\n  cont\n";
        assert_eq!(cont_prefix_start(text, 0, 2), 0);
        // Empty bullet line, text indented on the next line: only
        // the final line's segment (its own indent) is measured,
        // so the slice never contains '\n' (shape_line panics).
        let text2 = "- \n  hello\n";
        let start = cont_prefix_start(text2, 0, 5);
        assert_eq!(&text2[start..5], "  ");
        // Text at column 0 of a later line: empty prefix.
        let text3 = "-\nhello\n";
        let start3 = cont_prefix_start(text3, 0, 2);
        assert_eq!(&text3[start3..2], "");
        // Out-of-range inputs fall back to pls.
        assert_eq!(cont_prefix_start(text, 99, 200), 99);
    }

    #[test]
    fn spell_directive_edit_places_and_replaces() {
        let line = "#+SPELL_LANGUAGES: uk_UA en_US";
        let apply = |text: &str| -> String {
            let (s, e, r) = spell_directive_edit(text, line);
            format!("{}{}{}", &text[..s], r, &text[e..])
        };
        // After the last leading keyword line.
        assert_eq!(
            apply("#+TITLE: T\n#+LANGUAGE: uk\n\n* H\n"),
            "#+TITLE: T\n#+LANGUAGE: uk\n#+SPELL_LANGUAGES: uk_UA en_US\n\n* H\n"
        );
        // No keywords: very top.
        assert_eq!(
            apply("* H\nbody\n"),
            "#+SPELL_LANGUAGES: uk_UA en_US\n* H\nbody\n"
        );
        // Replaces an existing directive in place.
        assert_eq!(
            apply("#+SPELL_LANGUAGES: en\n\n* H\n"),
            "#+SPELL_LANGUAGES: uk_UA en_US\n\n* H\n"
        );
        // Duplicates collapse into the first.
        assert_eq!(
            apply("#+SPELL_LANGUAGES: en\n#+SPELL_LANGUAGES: de\n\n* H\n"),
            "#+SPELL_LANGUAGES: uk_UA en_US\n\n* H\n"
        );
        // Empty document.
        assert_eq!(apply(""), "#+SPELL_LANGUAGES: uk_UA en_US\n");
    }

    #[test]
    fn spell_runs_on_tab_expanded_cyrillic_are_char_boundary_aligned() {
        // Regression for crash_1.log: source "\t абгв x" is 12 bytes,
        // the tab expands to 4 spaces (15 display bytes). Proportional
        // mapping of a misspelling ending at source byte 10 gave
        // display byte 12 — inside 'в' (11..13) — and GPUI panicked
        // slicing the run. The exact lockstep map gives 13.
        let display = "\t абгв x";
        let expanded = expand_tabs(display);
        assert_eq!(expanded.len(), 15);
        assert_eq!(disp_offset_for_src(display, &expanded, 0), Some(0));
        assert_eq!(disp_offset_for_src(display, &expanded, 2), Some(5));
        assert_eq!(disp_offset_for_src(display, &expanded, 10), Some(13));
        assert_eq!(disp_offset_for_src(display, &expanded, 12), Some(15));
        // Mid-char source offsets are unreachable, never guessed.
        assert_eq!(disp_offset_for_src(display, &expanded, 3), None);
        for b in [0usize, 5, 13, 15] {
            assert!(expanded.is_char_boundary(b), "boundary {b}");
        }
        // The sanitizer snaps the old proportional lengths [5, 7, 3]
        // (cumulative 5, 12, 15) down to char boundaries: 12 -> 11.
        assert_eq!(sanitize_run_lens(&expanded, &[5, 7, 3]), vec![5, 6, 4]);
        assert_eq!(sanitize_run_lens(&expanded, &[15]), vec![15]);
        assert_eq!(sanitize_run_lens("", &[3]), Vec::<usize>::new());
        assert_eq!(sanitize_run_lens(&expanded, &[]), vec![15]);
    }

    #[test]
    fn word_range_spaces_and_punct_do_not_recurse() {
        assert_eq!(word_range_at("a  b", 2), (2, 2));
        assert_eq!(word_range_at("a = b", 2), (2, 2));
        assert_eq!(word_range_at("hello world", 7), (6, 11));
        assert_eq!(word_range_at("", 0), (0, 0));
    }

    #[test]
    fn list_item_parsing() {
        let t = "- apple\n";
        let info = list_item_at(t, t.len() - 1).unwrap();
        assert!(!info.content_empty);
        assert_eq!(info.next_item_prefix(), "\n- ");
        let t2 = "1. яблуко\n";
        let info2 = list_item_at(t2, t2.len() - 1).unwrap();
        assert_eq!(info2.next_item_prefix(), "\n2. ");
        assert_eq!(info2.text_col, 3);
        let t3 = "- [X] done\n";
        let info3 = list_item_at(t3, t3.len() - 1).unwrap();
        assert!(info3.checkbox);
        assert_eq!(info3.next_item_prefix(), "\n- [ ] ");
        let t4 = "- \n";
        let info4 = list_item_at(t4, 2).unwrap();
        assert!(info4.content_empty);
        assert!(list_item_at("plain text\n", 3).is_none());
    }

    #[test]
    fn paragraph_motion_positions() {
        let t = "one two\nstill one\n\nthree\n\n\nfour five\n";
        let three = t.find("three").unwrap();
        let four = t.find("four").unwrap();
        // Past the paragraph start: jump to it.
        assert_eq!(prev_paragraph_pos(t, t.find("still").unwrap()), 0);
        assert_eq!(prev_paragraph_pos(t, three + 2), three);
        // At a paragraph start: jump to the previous paragraph.
        assert_eq!(prev_paragraph_pos(t, three), 0);
        assert_eq!(prev_paragraph_pos(t, four), three);
        assert_eq!(prev_paragraph_pos(t, 0), 0);
        // Down: start of the next paragraph.
        assert_eq!(next_paragraph_pos(t, 0), three);
        assert_eq!(next_paragraph_pos(t, three), four);
        assert_eq!(next_paragraph_pos(t, four), t.len());
    }

    #[test]
    fn src_to_disp_is_exact() {
        // Regression: breakpoint float interpolation truncated
        // 4/17*17 to 3, painting the caret one char short.
        let plain = |src_start: usize, disp_to_src: Vec<usize>| TextVisual {
            line_idx: 0,
            rows: Vec::new(),
            line_height: 20.0,
            disp_to_src: Rc::new(disp_to_src),
            breakpoints: Rc::new(Vec::new()),
            src_start,
            src_end: src_start + 17,
            height: 20.0,
            block: BlockClass::Body,
            caret_style: None,
            base_x_offset: 0.0,
            cont_px: 0.0,
        };
        let identity: Vec<usize> = (100..=117).collect();
        let t = plain(100, identity);
        assert_eq!(src_to_disp(&t, 100), 0);
        assert_eq!(src_to_disp(&t, 104), 4);
        assert_eq!(src_to_disp(&t, 117), 17);
        // Transformed segment (17 source bytes, 16 display bytes):
        // per-char proportional points, inverted exactly.
        let mut prop: Vec<usize> = (0..=16).map(|d| 100 + d * 17 / 16).collect();
        *prop.last_mut().unwrap() = 117;
        let t = plain(100, prop);
        assert_eq!(src_to_disp(&t, 104), 4);
        assert_eq!(src_to_disp(&t, 117), 16);
    }

    #[test]
    fn list_parent_stops_at_heading() {
        // Continuation line still finds its item…
        let t = "- apple\n  continued\n";
        assert!(list_parent_item(t, t.len() - 1).is_some());
        // …but a heading below a list does not inherit the item above.
        let t2 = "- apple\n* Gamma\n";
        assert!(list_parent_item(t2, t2.len() - 1).is_none());
        let t3 = "- apple\ncontinued\n* Gamma\nx\n";
        assert!(list_parent_item(t3, t3.len() - 1).is_none());
        // A paragraph back at the normal level after a list is not
        // a continuation of the last item (no spurious indent on
        // the next RET), at any point on that paragraph line.
        let t4 = "- a\n- b\n\nA paragraph at the normal level\n";
        assert!(list_parent_item(t4, t4.len() - 1).is_none());
        let t5 = "- =\nNext line here\n";
        assert!(list_parent_item(t5, t5.find("Next").unwrap()).is_none());
        // …while a genuinely indented continuation still belongs.
        let t6 = "- apple\n  continued\n";
        assert!(list_parent_item(t6, t6.len() - 1).is_some());
    }

    fn apply_newline(t: &str, caret: usize) -> (String, usize) {
        let (s, e, r) = newline_replacement(t, caret, (caret, caret)).expect("list RET");
        (format!("{}{}{}", &t[..s], r, &t[e..]), s + r.len())
    }

    #[test]
    fn newline_ends_list_on_empty_continuation() {
        // The RET flow from the bug report: RET after the item text
        // opens an indented continuation; RET again on that empty
        // line ends the list (caret back at the base indent), for
        // every marker kind the parser recognizes.
        let cases: &[(&str, &str)] = &[
            ("1. Text", "   "),
            ("- Text", "  "),
            ("+ Text", "  "),
            ("1) Text", "   "),
            ("10. Text", "    "),
            ("a. Text", "   "),
            ("B) Text", "   "),
            ("- [ ] Text", "      "),
            ("2. [X] Text", "       "),
            ("1. [@3] Text", "        "),
        ];
        for &(item, cont) in cases {
            let t = item.to_string();
            let (t1, c1) = apply_newline(&t, t.len());
            assert_eq!(t1, format!("{item}\n{cont}"), "first RET: {item}");
            assert_eq!(c1, t1.len(), "first RET caret: {item}");
            let (t2, c2) = apply_newline(&t1, c1);
            assert_eq!(t2, format!("{item}\n\n"), "second RET ends list: {item}");
            assert_eq!(c2, t2.len(), "second RET caret at base indent: {item}");
        }
    }

    #[test]
    fn newline_continues_nonempty_item_and_continuation() {
        // RET with text on the line keeps opening text-column lines.
        let t = "- apple";
        let (t1, c1) = apply_newline(t, t.len());
        assert_eq!(t1, "- apple\n  ");
        let t2 = "- apple\n  continued";
        let (t3, c3) = apply_newline(t2, t2.len());
        assert_eq!(t3, "- apple\n  continued\n  ");
        assert_eq!(c3, t3.len());
        let _ = c1;
    }

    #[test]
    fn newline_on_empty_direct_item_drops_marker() {
        // Alt+RET-created empty item: RET removes the bullet.
        let t = "- \n";
        let (t1, c1) = apply_newline(t, 2);
        assert_eq!(t1, "\n\n");
        assert_eq!(c1, 1);
        let t = "1. \n";
        let (t2, _) = apply_newline(t, 3);
        assert_eq!(t2, "\n\n");
    }

    #[test]
    fn newline_empty_continuation_steps_out_one_level() {
        // Nested item: the first empty RET lands at the nested
        // item's indent; a second one at the outer base.
        let t = "- outer\n  - inner\n    ";
        let (t1, c1) = apply_newline(t, t.len());
        assert_eq!(t1, "- outer\n  - inner\n  \n  ");
        assert_eq!(c1, t1.len());
        let (t2, c2) = apply_newline(&t1, c1);
        assert_eq!(t2, "- outer\n  - inner\n  \n\n");
        assert_eq!(c2, t2.len());
    }

    #[test]
    fn list_item_parsing_covers_star_and_lettered_markers() {
        // Indented `*` is a bullet; in column 0 it is a heading.
        let t = "  * star\n";
        let info = list_item_at(t, t.len() - 1).unwrap();
        assert_eq!(info.next_item_prefix(), "\n  * ");
        assert_eq!(info.text_col, 4);
        assert!(list_item_at("* heading\n", 3).is_none());
        let t = "a. alpha\n";
        let info = list_item_at(t, t.len() - 1).unwrap();
        assert_eq!(info.next_item_prefix(), "\nb. ");
        let t = "Z) zulu\n";
        let info = list_item_at(t, t.len() - 1).unwrap();
        assert_eq!(info.next_item_prefix(), "\nA) ");
    }

    #[test]
    fn word_motion_positions() {
        let t = "foo bar_baz  qux";
        assert_eq!(word_forward_pos(t, 0), 3);
        assert_eq!(word_forward_pos(t, 3), 11); // past space, through bar_baz
        assert_eq!(word_forward_pos(t, 11), 16);
        assert_eq!(word_forward_pos(t, 16), 16);
        assert_eq!(word_backward_pos(t, 16), 13);
        assert_eq!(word_backward_pos(t, 11), 4);
        assert_eq!(word_backward_pos(t, 4), 0);
        assert_eq!(word_backward_pos(t, 0), 0);
        // Caret mid-word.
        assert_eq!(word_forward_pos(t, 5), 11);
        assert_eq!(word_backward_pos(t, 5), 4);
        // Ukrainian text (multi-byte).
        let u = "привіт світе";
        assert_eq!(&u[word_forward_pos(u, 0)..], " світе");
        assert_eq!(word_backward_pos(u, u.len()), 13);
    }

    #[test]
    fn image_header_dimensions() {
        let dir = std::env::temp_dir().join(format!("orgpaper-img-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // PNG 800x200
        let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
        png.extend_from_slice(&[0, 0, 0, 13]);
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&800u32.to_be_bytes());
        png.extend_from_slice(&200u32.to_be_bytes());
        let f = dir.join("a.png");
        std::fs::write(&f, &png).unwrap();
        assert_eq!(image_dimensions(&f), Some((800, 200)));
        // GIF 16x32
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&16u16.to_le_bytes());
        gif.extend_from_slice(&32u16.to_le_bytes());
        let f2 = dir.join("b.gif");
        std::fs::write(&f2, &gif).unwrap();
        assert_eq!(image_dimensions(&f2), Some((16, 32)));
        // Not an image
        let f3 = dir.join("c.png");
        std::fs::write(&f3, b"hello text not png").unwrap();
        assert_eq!(image_dimensions(&f3), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn heading_insert_after_subtree_positions() {
        let cfg = CoreConfig::default();
        // Caret in A's body: insert before B, at A's level, no leading \n
        // (subtree end already sits at a line start).
        let t = "* A\nbody\n* B\n";
        let (at, ins) = heading_insert_after_subtree(t, &cfg, t.find("body").unwrap());
        assert_eq!(&t[at..], "* B\n", "insert before next heading");
        assert_eq!(ins, "* \n");
        // No next heading and no trailing newline: append on a new line.
        let t2 = "* A\nbody";
        let (at2, ins2) = heading_insert_after_subtree(t2, &cfg, t2.find("body").unwrap());
        assert_eq!(at2, t2.len());
        assert_eq!(ins2, "\n* ");
        // Nested entry: same level as the caret's entry, after its subtree.
        let t3 = "** A\nbody\n*** child\nx\n* B\n";
        let (at3, ins3) = heading_insert_after_subtree(t3, &cfg, t3.find("child").unwrap());
        assert_eq!(&t3[at3..], "* B\n");
        assert_eq!(ins3, "*** \n");
        // Before the first heading: level 1 above it.
        let t4 = "intro\n* A\n";
        let (at4, ins4) = heading_insert_after_subtree(t4, &cfg, 2);
        assert_eq!(&t4[at4..], "* A\n");
        assert_eq!(ins4, "* \n");
    }

    #[test]
    fn wrap_keeps_punctuation_with_previous_word() {
        // A standalone punctuation token stays with the previous
        // word instead of starting the next visual line.
        let lines = wrap_cell_text("alpha beta — gamma delta", 12);
        assert_eq!(lines, vec!["alpha beta —", "gamma delta"]);
        let text = "alpha beta — gamma delta";
        for (s, e) in wrap_cell_ranges(text, 12) {
            let seg = &text[s..e];
            assert!(
                !seg.starts_with(|c: char| is_punct_char(c)),
                "line starts with punctuation: {seg:?}"
            );
        }
        // Hard-break: punctuation rides along on the current chunk
        // instead of starting the next one.
        let lines = wrap_cell_text("abcdefghij, rest", 10);
        assert_eq!(lines[0], "abcdefghij,");
        assert!(lines.iter().all(|l| !l.starts_with(',')));
    }

    #[test]
    fn cell_segments_strip_markup_markers() {
        let cfg = CoreConfig::default();
        let src = "| *bold* and /it/ <50> |\n|---+---|\n| a | b |\n";
        let doc = orgcst::parse_with(src, &cfg.parse_config());
        let markups = table_markup_spans(&doc, src);
        let links = table_link_spans(&doc, src);
        let cell = "*bold* and /it/ <50>";
        let rs = src.find(cell).unwrap();
        let (segs, tokens) =
            cell_styled_segments(src, Some((rs, rs + cell.len())), cell, &markups, &links);
        let visible: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(visible, "bold and it ", "markups={markups:?} segs={segs:?}");
        assert!(
            segs.iter()
                .any(|s| s.style == RunStyle::Bold && s.text == "bold"),
            "{segs:?}"
        );
        assert!(
            segs.iter()
                .any(|s| s.style == RunStyle::Italic && s.text == "it"),
            "{segs:?}"
        );
        assert_eq!(tokens, vec!["<50>".to_string()]);
        // Visible offsets map back to source (inside the markers).
        assert_eq!(cell_visible_to_src(&segs, 0), rs + 1);
        let it_src = src.find("/it/").unwrap() + 1;
        assert_eq!(cell_visible_to_src(&segs, 9), it_src);
        // And back: source offsets inside markers map to the
        // visible end of the preceding segment.
        assert_eq!(src_to_cell_visible(&segs, rs + 1), 0);
        assert_eq!(src_to_cell_visible(&segs, rs + 5), 4);
        assert_eq!(src_to_cell_visible(&segs, it_src), 9);
    }

    #[test]
    fn cell_segments_render_link_description_and_code() {
        let cfg = CoreConfig::default();
        let src = "| [[file:x.org][desc]] | ~code~ |\n|---+---|\n| a | b |\n";
        let doc = orgcst::parse_with(src, &cfg.parse_config());
        let markups = table_markup_spans(&doc, src);
        let links = table_link_spans(&doc, src);
        // Link cell: only the description shows, styled as link text.
        let cell = "[[file:x.org][desc]]";
        let rs = src.find(cell).unwrap();
        let (segs, _) =
            cell_styled_segments(src, Some((rs, rs + cell.len())), cell, &markups, &links);
        let visible: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(visible, "desc", "links={links:?} segs={segs:?}");
        assert!(
            segs.iter()
                .any(|s| s.style == RunStyle::LinkText && s.text == "desc"),
            "{segs:?}"
        );
        assert_eq!(cell_visible_to_src(&segs, 0), src.find("desc").unwrap());
        // Code cell: markers hidden, code style kept.
        let cell = "~code~";
        let rs = src.find(cell).unwrap();
        let (segs, _) =
            cell_styled_segments(src, Some((rs, rs + cell.len())), cell, &markups, &links);
        let visible: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(visible, "code", "segs={segs:?}");
        assert!(
            segs.iter()
                .any(|s| s.style == RunStyle::Code && s.text == "code"),
            "{segs:?}"
        );
    }

    #[test]
    fn neighbor_walks_reading_order() {
        // (addr_row, cols) with a rule row at 1.
        let rows = [(0, 2), (2, 2), (3, 3)];
        assert_eq!(neighbor_in_rows(&rows, 0, 0, true), Some((0, 1)));
        assert_eq!(neighbor_in_rows(&rows, 0, 1, true), Some((2, 0)));
        assert_eq!(neighbor_in_rows(&rows, 3, 2, true), None); // last cell
        assert_eq!(neighbor_in_rows(&rows, 2, 0, false), Some((0, 1)));
        assert_eq!(neighbor_in_rows(&rows, 3, 0, false), Some((2, 1)));
        assert_eq!(neighbor_in_rows(&rows, 0, 0, false), None); // first cell
        assert_eq!(neighbor_in_rows(&rows, 9, 0, true), None); // unknown row
    }

    #[test]
    fn vertical_target_moves_by_visual_line() {
        // Wrapped cell: "alpha beta" / "gamma delta" / "epsilon".
        let text = "alpha beta gamma delta epsilon";
        let ranges = wrap_cell_ranges(text, 12);
        assert_eq!(ranges, vec![(0, 10), (11, 22), (23, 30)]);
        // Down from line 1 keeps the intra-line offset.
        assert_eq!(vertical_visual_target(&ranges, 3, 1), Some(14));
        assert_eq!(vertical_visual_target(&ranges, 8, 1), Some(19));
        // Down from the last line leaves the cell.
        assert_eq!(vertical_visual_target(&ranges, 25, 1), None);
        // Up from line 2, and off the top.
        assert_eq!(vertical_visual_target(&ranges, 13, -1), Some(2));
        assert_eq!(vertical_visual_target(&ranges, 2, -1), None);
        // Caret in the whitespace gap belongs to the line above it.
        assert_eq!(visual_line_index(&ranges, 10), 0);
        assert_eq!(visual_line_index(&ranges, 16), 1);
    }

    #[test]
    fn column_for_x_picks_the_column_under_the_caret() {
        let col_x = [0.0, 120.0, 240.0];
        assert_eq!(column_for_x(&col_x, 0.0), 0);
        assert_eq!(column_for_x(&col_x, 119.9), 0);
        assert_eq!(column_for_x(&col_x, 120.0), 1);
        assert_eq!(column_for_x(&col_x, 200.0), 1);
        assert_eq!(column_for_x(&col_x, 999.0), 2);
        assert_eq!(column_for_x(&col_x, -1.0), 0); // left of the grid
        assert_eq!(column_for_x(&[], 10.0), 0);
    }

    #[test]
    fn row_for_y_local_survives_float_boundary() {
        // Regression: Down/C-n stuck at certain lines of wrapped
        // paragraphs. move_vertical adds one line_height and
        // converts back with `/lh`; for fractional lh that is
        // often `i+1 - epsilon`, and a bare floor stayed behind.
        for lh in [20.3f32, 21.264, 22.425, 20.71] {
            for i in 0..40usize {
                // Exactly on the boundary (modulo f32 error).
                let y = (i as f32 + 1.0) * lh - 1e-4;
                assert_eq!(row_for_y_local(y, lh, 100), i + 1, "lh={lh} i={i}");
                // Genuinely in the previous row (5% above it).
                let y = (i as f32 + 1.0) * lh - lh * 0.05;
                assert_eq!(row_for_y_local(y, lh, 100), i, "lh={lh} i={i}");
            }
        }
        assert_eq!(row_for_y_local(-5.0, 20.3, 10), 0);
        assert_eq!(row_for_y_local(1_000.0, 20.3, 4), 3);
        assert_eq!(row_for_y_local(10.0, 20.3, 0), 0);
    }

    #[test]
    fn wrap_ranges_exclude_trailing_space_gap() {
        // Regression: a typed trailing space in a narrow cell
        // falls in no wrap range ("word " at cap 4 -> [(0,4)]);
        // the caret after it belongs to that line (index 0) and
        // paint_table advances it by the gap's shaped width
        // instead of clamping it to the word's end.
        let ranges = wrap_cell_ranges("word ", 4);
        assert_eq!(ranges, vec![(0, 4)]);
        assert_eq!(visual_line_index(&ranges, 5), 0);
        assert_eq!(visual_line_index(&ranges, 4), 0);
    }

    #[test]
    fn allocate_col_widths_fits_available_width() {
        // The Dune table's desired widths (<1>, <20>, <4>, <5>, <10>
        // cookies + one flex column): at every window width the
        // allocation must fit the page instead of spilling past
        // its right edge (the 48px floors used to break this).
        let desired = [24.2, 180.0, 48.8, 57.0, 98.0, 254.0];
        let has_cookie = [true, true, true, true, true, false];
        for available in [780.0, 360.0, 200.0, 120.0] {
            let widths = allocate_col_widths(&desired, &has_cookie, available);
            let total: f32 = widths.iter().sum();
            assert!(
                total <= available + 1e-3,
                "avail {available}: total {total} widths {widths:?}"
            );
            assert!(
                widths.iter().all(|w| *w > 0.0),
                "avail {available}: {widths:?}"
            );
            for w in &widths {
                assert!(col_cap_chars_for_width(*w) >= 1, "cap for {w}");
            }
        }
        // Wide enough: cookie columns keep their cookie width
        // (the <20> title column at 180px).
        let widths = allocate_col_widths(&desired, &has_cookie, 780.0);
        assert!((widths[1] - 180.0).abs() < 1e-3, "{widths:?}");
        // No cookies: the space splits evenly and fills exactly.
        let widths = allocate_col_widths(&[100.0, 100.0], &[false, false], 300.0);
        assert!((widths[0] - 150.0).abs() < 1e-3, "{widths:?}");
        assert!((widths[1] - 150.0).abs() < 1e-3, "{widths:?}");
    }

    #[test]
    fn active_cell_range_skips_alignment_padding() {
        fn seg_of(t: &str, cell: usize) -> (usize, usize) {
            let pipes: Vec<usize> = t.match_indices('|').map(|(i, _)| i).collect();
            (pipes[cell] + 1, pipes[cell + 1])
        }
        // Aligned row as `org-table-align` leaves it. Empty cell:
        // content is the zero-width slot at the closing pipe.
        let t = "| a |       |\n";
        let seg = seg_of(t, 1);
        let content = (seg.1, seg.1);
        // Caret at the pipe (Tab/click into the empty cell):
        // nothing paints, caret at the display start.
        assert_eq!(
            active_cell_range(t, seg, content, seg.1, (seg.1, seg.1)),
            content
        );
        // Text typed at the pipe: content is now the word itself
        // (after the padding) and paints from its start — the
        // padding in front of it must not shift it right.
        let t2 = "| a |   foo|\n";
        let seg2 = seg_of(t2, 1);
        assert_eq!(active_cell_range(t2, seg2, (8, 11), 11, (11, 11)), (8, 11));
        assert_eq!(&t2[8..11], "foo");
        // A trailing space typed after the word extends the
        // display range to the caret (past the content end) so
        // the caret advance can be measured.
        let t3 = "| a |   foo |\n";
        let seg3 = seg_of(t3, 1);
        assert_eq!(active_cell_range(t3, seg3, (8, 11), 12, (12, 12)), (8, 12));
        // Non-empty cell: padding on both sides excluded.
        let t4 = "|   foo   |\n";
        assert_eq!(
            active_cell_range(t4, seg_of(t4, 0), (4, 7), 7, (7, 7)),
            (4, 7)
        );
    }

    #[test]
    fn cont_trim_caret_interpolates_across_indent() {
        // Regression: caret steps inside the trimmed leading
        // whitespace of a continuation line all painted at the
        // left margin, so one Left press teleported the caret to
        // the visual line start (and backspace deleted invisible
        // steps). Steps now interpolate across the synthetic
        // continuation shift, and clicks invert the same mapping.
        let t = TextVisual {
            line_idx: 0,
            rows: Vec::new(),
            line_height: 20.0,
            // Spaces-only continuation "  " at 100..102: no painted
            // segments, first painted src is the line end.
            disp_to_src: Rc::new(vec![102]),
            breakpoints: Rc::new(Vec::new()),
            src_start: 100,
            src_end: 102,
            height: 20.0,
            block: BlockClass::Body,
            caret_style: None,
            base_x_offset: 16.0,
            cont_px: 16.0,
        };
        assert_eq!(t.position_for_src(100).1, 0.0);
        assert_eq!(t.position_for_src(101).1, 8.0);
        assert_eq!(t.position_for_src(102).1, 16.0);
        assert_eq!(t.src_for_position(0.0, 0.0), 100);
        assert_eq!(t.src_for_position(8.0, 0.0), 101);
        assert_eq!(t.src_for_position(15.0, 0.0), 102);
        assert_eq!(t.src_for_position(16.0, 0.0), 102);
    }

    #[test]
    fn cont_px_scales_with_actual_leading_whitespace() {
        // Regression: the continuation shift was always the full
        // bullet width, so backspacing a leading space on a
        // continuation line ("  text" -> " text") left the text
        // visibly unmoved. The shift now scales with the line's
        // real indent: full alignment at the usual indent (what
        // RET/org-fill produce), one step left per deleted space.
        assert_eq!(scaled_cont_px(10.0, 2, 2), 10.0);
        assert_eq!(scaled_cont_px(10.0, 1, 2), 5.0);
        assert_eq!(scaled_cont_px(10.0, 0, 2), 0.0);
        assert_eq!(scaled_cont_px(10.0, 3, 2), 15.0);
        assert_eq!(scaled_cont_px(10.0, 2, 0), 10.0);
    }

    #[test]
    fn fold_toggles_only_from_its_header_line() {
        // TAB folding is line-scoped: the heading line toggles the
        // subtree, the #+begin_src line toggles the block, and
        // neither body (nor the #+end_src line) toggles anything.
        use crate::decorations::FoldKind;
        let line = |src_start: usize, src_end: usize| LineDeco {
            src_start,
            src_end,
            block: BlockClass::Body,
            segs: Vec::new(),
            hang_src: None,
            cont_indent: None,
        };
        let lines = vec![
            line(0, 7),   // * Task
            line(8, 13),  // body
            line(14, 26), // #+begin_src sh
            line(27, 33), // block body
            line(34, 42), // #+end_src
        ];
        let folds = vec![
            FoldRange {
                key: 0,
                kind: FoldKind::Subtree,
                start: 7,
                end: 50,
            },
            FoldRange {
                key: 14,
                kind: FoldKind::SrcBlock,
                start: 27,
                end: 42,
            },
        ];
        let at = |caret: usize| fold_key_on_caret_line(&folds, &lines, caret);
        assert_eq!(at(0), Some(0));
        assert_eq!(at(7), Some(0), "end of heading line still toggles");
        assert_eq!(at(10), None, "heading body no longer toggles");
        assert_eq!(at(26), Some(14), "end of begin line still toggles");
        assert_eq!(at(30), None, "block body no longer toggles");
        assert_eq!(at(38), None, "end line no longer toggles");
    }

    #[test]
    fn caret_snaps_out_of_folded_intervals() {
        // Regression: Right from a folded heading's end stepped
        // into the hidden body and the caret vanished (no entry
        // paints it, vertical motion dead-ended). Landings inside
        // a folded interval now snap forward past it / backward
        // to the header line end.
        use crate::decorations::FoldKind;
        let line = |src_start: usize, src_end: usize| LineDeco {
            src_start,
            src_end,
            block: BlockClass::Body,
            segs: Vec::new(),
            hang_src: None,
            cont_indent: None,
        };
        // * H\nbody\n#+begin_src\ncode\n#+end_src\ntail\n
        let lines = vec![
            line(0, 3),   // * H
            line(4, 8),   // body
            line(9, 20),  // #+begin_src
            line(21, 25), // code
            line(26, 34), // #+end_src
            line(35, 39), // tail
        ];
        let folds = vec![
            FoldRange {
                key: 0,
                kind: FoldKind::Subtree,
                start: 4,
                end: 35,
            },
            FoldRange {
                key: 9,
                kind: FoldKind::SrcBlock,
                start: 21,
                end: 34,
            },
        ];
        let active: HashSet<usize> = [0, 9].into_iter().collect();
        let iv = merged_fold_intervals(&folds, &active);
        // Nested src fold merges into the subtree interval.
        assert_eq!(iv, vec![(4, 35, 0)]);
        // Forward from inside the fold (e.g. Right at heading end
        // stepping to 4) lands on the first visible line after it.
        assert_eq!(snap_pos_forward(4, &iv, &lines), 35);
        assert_eq!(snap_pos_forward(22, &iv, &lines), 35);
        // Backward lands at the header line end (the chip boundary).
        assert_eq!(snap_pos_backward(22, &iv, &lines), 3);
        // Visible positions are untouched.
        assert_eq!(snap_pos_forward(35, &iv, &lines), 35);
        assert_eq!(snap_pos_backward(3, &iv, &lines), 3);
        // Unfolded src only: forward from the begin line end
        // crosses the block body to the line after #+end_src.
        let iv2 = merged_fold_intervals(&folds, &HashSet::from([9usize]));
        assert_eq!(iv2, vec![(21, 34, 9)]);
        assert_eq!(snap_pos_forward(21, &iv2, &lines), 35);
        assert_eq!(snap_pos_backward(21, &iv2, &lines), 20);
        // Trailing fold: forward snaps to the last visible line end
        // (the begin line, since body and end line are hidden).
        assert_eq!(snap_pos_forward(30, &iv2, &lines[..5]), 20);
    }

    fn filled_list(t: &str, caret: usize) -> (usize, usize, String) {
        let info = list_item_at(t, caret)
            .or_else(|| list_parent_item(t, caret))
            .expect("list info");
        list_paragraph_fill(t, caret, &info).expect("list fill")
    }

    #[test]
    fn fill_list_item_from_bullet_and_continuation() {
        let t = "- Fringe fold indicators are thin chevrons placed before line\n  numbers (or directly before text without them); =org-shifttab= was\n  removed again until it is designed properly.\n";
        for caret in [t.find("Fringe").unwrap(), t.find("numbers").unwrap()] {
            let (start, end, repl) = filled_list(t, caret);
            assert_eq!(start, 0);
            assert_eq!(end, t.len() - 1, "trailing newline excluded");
            let lines: Vec<&str> = repl.lines().collect();
            assert!(lines[0].starts_with("- Fringe"), "{repl}");
            for l in &lines[1..] {
                assert!(l.starts_with("  "), "continuation aligned: {l:?}");
                assert!(!l.starts_with("- "), "no stray bullet: {l:?}");
            }
            assert!(lines.iter().all(|l| l.chars().count() <= 72), "{repl}");
            // No word lost or invented (past the bullet token).
            let want: Vec<String> = fill_tokens(&t[2..end]);
            let got: Vec<String> = fill_tokens(&repl)[1..].to_vec();
            assert_eq!(got, want);
        }
    }

    #[test]
    fn fill_list_item_keeps_ordered_checkbox_prefix() {
        let t = "1. [ ] alpha beta gamma delta epsilon zeta eta theta iota kappa lambda\n       mu nu xi omicron pi rho sigma tau upsilon phi chi psi omega end\n";
        let (start, _end, repl) = filled_list(t, t.find("mu").unwrap());
        assert_eq!(start, 0);
        let lines: Vec<&str> = repl.lines().collect();
        assert!(lines[0].starts_with("1. [ ] alpha"), "{repl}");
        for l in &lines[1..] {
            assert!(l.starts_with("       "), "aligned at text col 7: {l:?}");
        }
        assert!(lines.iter().all(|l| l.chars().count() <= 72), "{repl}");
    }

    #[test]
    fn fill_list_item_stops_at_next_item_and_nested_item() {
        let t = "- alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu\n  nu xi omicron pi rho sigma tau upsilon phi chi psi omega final words\n- second item with several words to fill around the whole wide line ok\n";
        let (_s, end, repl) = filled_list(t, t.find("alpha").unwrap());
        assert!(!repl.contains("second"), "{repl}");
        assert_eq!(
            &t[end..],
            "\n- second item with several words to fill around the whole wide line ok\n"
        );

        let t2 = "- outer alpha beta gamma delta epsilon zeta eta theta iota kappa lambda\n  - nested item text with enough words to wrap onto another line here ok\n    more nested continuation words follow after the nested bullet line\n";
        let (_s, end2, repl2) = filled_list(t2, t2.find("outer").unwrap());
        assert!(!repl2.contains("nested"), "{repl2}");
        assert!(t2[end2..].starts_with("\n  - nested"), "{:?}", &t2[end2..]);
    }

    #[test]
    fn fill_list_later_paragraph_after_blank_line() {
        let t = "- item first paragraph words stay together here\n\n  second paragraph of the same item with enough words to wrap around\n";
        let caret = t.find("second").unwrap();
        let (start, _e, repl) = filled_list(t, caret);
        assert_eq!(start, t.find("  second").unwrap());
        assert!(repl.lines().all(|l| l.starts_with("  ")), "{repl}");
        assert!(!repl.contains("first"), "{repl}");
    }

    #[test]
    fn fill_tokens_keep_trailing_punctuation_attached() {
        // Regression: the comma after a link/timestamp became its
        // own token and fill rejoined it with a leading space
        // (`]] ,`).
        let toks = fill_tokens("see [[https://x.org][Keep a Changelog]], and <2026-01-01>, done");
        assert_eq!(
            toks,
            vec![
                "see",
                "[[https://x.org][Keep a Changelog]],",
                "and",
                "<2026-01-01>,",
                "done"
            ]
        );
    }
}
