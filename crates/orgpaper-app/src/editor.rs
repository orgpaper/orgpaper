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
        // in `init.org` needs no rebinding at startup. Word and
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

/// Hoverable table zones: outer edges (insert row/column) and the
/// header separator segments (cycle column cookie).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TableHover {
    Left,
    Right,
    Top,
    Bottom,
    /// A rule (separator) row in the source, by grid index: clicking
    /// toggles it away.
    RuleBand(usize),
    /// Boundary after grid row `ri` with no rule row: clicking
    /// inserts a rule row there.
    RowBoundary(usize),
}

/// Tracking for the cell the caret is currently editing in the
/// table widget. There is no separate "selected cell" mode: the
/// caret always lives in cell text (Word-like), and a whole-cell
/// selection (e.g. after Tab) is an ordinary text selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableNav {
    pub table_start: usize,
    pub row: usize, // all-rows index
    pub col: usize,
}

/// Where the caret sits relative to a table: inside a cell's
/// content, on a grid-row line outside cell content (a pipe or a
/// rule row), or on one of the table's `#+TBLFM:` lines. Drives the
/// contextual table commands (C-c C-c / C-c *) and the table
/// context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableContext {
    Cell {
        table_start: usize,
        addr_row: usize,
        col: usize,
    },
    GridRow {
        table_start: usize,
        addr_row: usize,
    },
    FormulaLine {
        table_start: usize,
        line_start: usize,
    },
}

impl TableContext {
    pub fn table_start(&self) -> usize {
        match self {
            TableContext::Cell { table_start, .. }
            | TableContext::GridRow { table_start, .. }
            | TableContext::FormulaLine { table_start, .. } => *table_start,
        }
    }

    /// All-rows index of the caret's row, for cell/grid contexts.
    pub fn addr_row(&self) -> Option<usize> {
        match self {
            TableContext::Cell { addr_row, .. } | TableContext::GridRow { addr_row, .. } => {
                Some(*addr_row)
            }
            TableContext::FormulaLine { .. } => None,
        }
    }
}

/// Unit a double/triple-click selection extends by while the
/// mouse button stays held and drags (Word-like): word, logical
/// line, or table cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClickDragUnit {
    Word,
    Line,
    Cell,
}

#[derive(Clone)]
struct VisualRow {
    disp_start: usize,
    disp_end: usize,
    line: Rc<gpui::ShapedLine>,
    width: f32,
    /// Extra x shift for this sub-row relative to the text column:
    /// block indent (greater blocks/footnote defs), hanging indent
    /// (wrapped list-item continuations align under the item text),
    /// or centering (center blocks). Baked at build time from the
    /// shaped widths, so caret/click/paint all share it.
    x_offset: f32,
}

#[derive(Clone)]
struct TextVisual {
    line_idx: usize,
    rows: Vec<Rc<VisualRow>>,
    line_height: f32,
    /// display byte -> source byte (len = display.len()+1)
    disp_to_src: Rc<Vec<usize>>,
    /// (src, disp) breakpoints at segment boundaries
    breakpoints: Rc<Vec<(usize, usize)>>,
    src_start: usize,
    src_end: usize,
    /// Total visual height including soft-wrapped sublines
    /// (`WrappedLine::size`), unlike `wrapped.len()`.
    height: f32,
    block: BlockClass,
    caret_style: Option<RunStyle>,
    /// First-row x offset (block indent + list continuation shift),
    /// used for the caret on empty lines whose trimmed segments
    /// produce no rows at all.
    base_x_offset: f32,
    /// List-continuation shift component of `base_x_offset` (0 when
    /// the line is not a continuation). A caret inside the trimmed
    /// leading whitespace paints proportionally inside this shift
    /// — see `position_for_src`.
    cont_px: f32,
}

impl TextVisual {
    /// (row_idx, x, y_local) for a display byte index.
    fn position_for_disp(&self, disp: usize) -> (usize, f32, f32) {
        if self.rows.is_empty() {
            return (0, self.base_x_offset, 0.0);
        }
        for (i, row) in self.rows.iter().enumerate() {
            if disp < row.disp_end {
                let x = f32::from(row.line.x_for_index(disp - row.disp_start));
                return (i, x + row.x_offset, i as f32 * self.line_height);
            }
            if disp == row.disp_end {
                // Boundary: prefer the next row's start unless this is
                // the last row or a trimmed-space gap follows.
                let next_start = self.rows.get(i + 1).map(|r| r.disp_start);
                if next_start == Some(disp) {
                    continue;
                }
                return (i, row.width + row.x_offset, i as f32 * self.line_height);
            }
            if let Some(next) = self.rows.get(i + 1) {
                if disp < next.disp_start {
                    // In a trimmed-space gap between visual rows.
                    return (i, row.width + row.x_offset, i as f32 * self.line_height);
                }
            }
        }
        let last = self.rows.len() - 1;
        (
            last,
            self.rows[last].width + self.rows[last].x_offset,
            last as f32 * self.line_height,
        )
    }

    /// Visual `(row_idx, x, y_local)` for a source byte offset.
    /// Offsets inside the trimmed leading whitespace of a
    /// continuation line (before the first painted segment)
    /// interpolate across the continuation shift: the line start
    /// paints at the left margin (Home/Ctrl-A still visibly
    /// reaches it), the first painted offset at the text column,
    /// and each step in between halfway along the indent — so
    /// Left/backspace across the hidden spaces moves the caret
    /// (and shrinks a selection) one visible step at a time
    /// instead of teleporting to the margin on the first step.
    fn position_for_src(&self, src: usize) -> (usize, f32, f32) {
        let disp = src_to_disp(self, src);
        let (row, x, y) = self.position_for_disp(disp);
        let first_src = self.disp_to_src.first().copied().unwrap_or(self.src_start);
        if src < first_src && self.cont_px > 0.0 {
            let span = first_src.saturating_sub(self.src_start) as f32;
            let frac = if span > 0.0 {
                (src.saturating_sub(self.src_start) as f32 / span).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let margin = (x - self.cont_px).max(0.0);
            return (row, margin + frac * self.cont_px, y);
        }
        (row, x, y)
    }

    /// X on visual row `row_idx` for a source offset (see
    /// `position_for_src`): the interpolated position inside the
    /// trimmed continuation prefix, the disp-mapped position
    /// everywhere else. Paint loops that overlay a source range
    /// (selection, search, IME) go through here so a range
    /// starting inside the trimmed whitespace highlights the
    /// corresponding slice of the indent padding too.
    fn x_for_src_on_row(&self, row_idx: usize, src: usize) -> f32 {
        let Some(row) = self.rows.get(row_idx) else {
            return self.position_for_src(src).1;
        };
        if row_idx == 0 && self.cont_px > 0.0 {
            let first_src = self.disp_to_src.first().copied().unwrap_or(self.src_start);
            if src < first_src {
                return self.position_for_src(src).1;
            }
        }
        let disp = src_to_disp(self, src);
        let local = disp
            .saturating_sub(row.disp_start)
            .min(row.disp_end - row.disp_start);
        f32::from(row.line.x_for_index(local)) + row.x_offset
    }

    /// Source byte offset for a click/vertical-motion point, the
    /// exact inverse of `position_for_src`: points inside the
    /// continuation indent padding land on the nearest caret step
    /// in the trimmed whitespace (the padding is synthetic, so
    /// the mapping is proportional to the trimmed length — the
    /// trimmed prefix is spaces/tabs, one byte per step).
    fn src_for_position(&self, x: f32, y_local: f32) -> usize {
        if self.cont_px > 0.0 {
            let first_src = self.disp_to_src.first().copied().unwrap_or(self.src_start);
            let trimmed = first_src.saturating_sub(self.src_start);
            if trimmed > 0 {
                let on_first_row = if self.rows.is_empty() {
                    true
                } else {
                    let row_idx = ((y_local / self.line_height).floor() as i64)
                        .clamp(0, self.rows.len() as i64 - 1)
                        as usize;
                    row_idx == 0
                };
                if on_first_row {
                    let text_x = self
                        .rows
                        .first()
                        .map(|r| r.x_offset)
                        .unwrap_or(self.base_x_offset);
                    let margin = text_x - self.cont_px;
                    if x >= margin && x < text_x {
                        let frac = ((x - margin) / self.cont_px).clamp(0.0, 1.0);
                        let off = (frac * trimmed as f32).round() as usize;
                        return self.src_start + off.min(trimmed);
                    }
                }
            }
        }
        let disp = self.disp_for_position(x, y_local);
        self.disp_to_src[disp.min(self.disp_to_src.len().saturating_sub(1))]
    }

    /// Display byte index for a point in logical-line coordinates.
    fn disp_for_position(&self, x: f32, y_local: f32) -> usize {
        if self.rows.is_empty() {
            return 0;
        }
        let row_idx = ((y_local / self.line_height).floor() as i64)
            .clamp(0, self.rows.len() as i64 - 1) as usize;
        let row = &self.rows[row_idx];
        let local = row
            .line
            .closest_index_for_x(px((x - row.x_offset).max(0.0)));
        row.disp_start + local.min(row.disp_end - row.disp_start)
    }
}

/// A shaped line template plus its last instantiation at concrete
/// absolute offsets. The cache key is offset-relative (see
/// `shape_key`), so an edit above a line shifts its offsets without
/// invalidating the shaped glyphs: the template is re-pinned to the
/// new offsets by `adjust_visual` instead of reshaping.
struct ShapeEntry {
    template: Rc<TextVisual>,
    pinned: Rc<TextVisual>,
}

/// Block class with absolute offsets made line-relative, for
/// offset-independent shape-cache keys.
fn block_rel_key(block: BlockClass, line_start: usize) -> (u8, u8, i64) {
    match block {
        BlockClass::Heading { level, .. } => (0, level, 0),
        BlockClass::Planning { entry_start } => (1, 0, entry_start as i64 - line_start as i64),
        BlockClass::Table { table_start } => (2, 0, table_start as i64 - line_start as i64),
        BlockClass::Keyword => (3, 0, 0),
        BlockClass::SrcHeader => (4, 0, 0),
        BlockClass::SrcBody => (5, 0, 0),
        BlockClass::DrawerHeader => (6, 0, 0),
        BlockClass::DrawerBody => (7, 0, 0),
        BlockClass::HorizontalRule => (8, 0, 0),
        BlockClass::Body => (9, 0, 0),
        BlockClass::GreaterBlock { start } => (10, 0, start as i64 - line_start as i64),
        BlockClass::CenterBlock { start } => (11, 0, start as i64 - line_start as i64),
        BlockClass::CommentBlock => (12, 0, 0),
        BlockClass::ExportHeader => (13, 0, 0),
        BlockClass::ExportBody => (20, 0, 0),
        BlockClass::DynamicHeader => (14, 0, 0),
        BlockClass::LatexBlock => (15, 0, 0),
        BlockClass::FixedWidth => (16, 0, 0),
        BlockClass::CommentLine => (17, 0, 0),
        BlockClass::FootnoteDef { def_start } => (18, 0, def_start as i64 - line_start as i64),
        BlockClass::ClockLine => (19, 0, 0),
    }
}

/// The follow-link modifier: Ctrl (Cmd on macOS), as in browsers.
fn follow_modifiers(m: &gpui::Modifiers) -> bool {
    m.control || m.platform
}

/// Left inset for block-indented lines (greater blocks, footnote
/// definitions): the bar paints at the text column edge, text starts
/// this far right. On the 4px grid.
fn indent_for_block(block: BlockClass) -> f32 {
    match block {
        // Center blocks get no indent and no bar: the text is
        // centered in the full column instead.
        BlockClass::GreaterBlock { .. } | BlockClass::FootnoteDef { .. } => 12.0,
        _ => 0.0,
    }
}

/// Re-pin a shaped template to a line at (possibly) shifted absolute
/// offsets: glyph rows are display-relative and shared; only the
/// source mapping tables and the caret style are rebased.
fn adjust_visual(
    template: &TextVisual,
    line_idx: usize,
    line: &LineDeco,
    caret_style: Option<RunStyle>,
) -> Rc<TextVisual> {
    let delta = line.src_start as i64 - template.src_start as i64;
    let disp_to_src = if delta == 0 {
        template.disp_to_src.clone()
    } else {
        Rc::new(
            template
                .disp_to_src
                .iter()
                .map(|v| (*v as i64 + delta) as usize)
                .collect(),
        )
    };
    let breakpoints = if delta == 0 {
        template.breakpoints.clone()
    } else {
        Rc::new(
            template
                .breakpoints
                .iter()
                .map(|(s, d)| ((*s as i64 + delta) as usize, *d))
                .collect(),
        )
    };
    Rc::new(TextVisual {
        line_idx,
        rows: template.rows.clone(),
        line_height: template.line_height,
        disp_to_src,
        breakpoints,
        src_start: line.src_start,
        src_end: line.src_end,
        height: template.height,
        block: line.block,
        caret_style,
        base_x_offset: template.base_x_offset,
        cont_px: template.cont_px,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColAlign {
    Left,
    Center,
    Right,
}

/// Column cookie from the header separator row (`<l>`, `<15>`,
/// `<r10>`, …): GUI width cap in chars + forced alignment.
#[derive(Debug, Clone, Copy, Default)]
struct ColCookie {
    width: Option<usize>,
    align: Option<ColAlign>,
}

#[derive(Clone)]
struct TableVisual {
    table_start: usize,
    grid: Rc<orgpaper_core::table::TableGrid>,
    /// Per all-rows-index raw content ranges per cell (None for rules).
    cell_ranges: Vec<Option<Vec<(usize, usize)>>>,
    col_widths: Vec<f32>,
    col_x: Vec<f32>, // relative to content x
    /// Effective alignment per column (cookie or numeric auto).
    aligns: Vec<ColAlign>,
    /// Row heights in grid-row order (rules 12, data >= 30, taller
    /// when a cell wraps to its column cap).
    row_heights: Vec<f32>,
    /// Markup objects in the document (for styled cell rendering);
    /// collected once in `table_visual` instead of per paint/click.
    markups: Vec<MarkupSpan>,
    /// Link objects in the document (description rendered in cells).
    links: Vec<LinkSpan>,
    /// Header row (first data row when a rule follows it), if any.
    header_addr: Option<usize>,
}

/// Approx px per display char at the table font size; used for
/// desired widths and for deriving per-column wrap caps from the
/// allocated widths.
const TABLE_CHAR_W: f32 = 8.2;

/// Wrap cap in display chars for an allocated column width
/// (16px = cell padding on both sides).
fn col_cap_chars_for_width(cw: f32) -> usize {
    (((cw - 16.0) / TABLE_CHAR_W) + 0.01).floor().max(1.0) as usize
}

impl TableVisual {
    /// Wrap cap in display chars for column `ci`, from its
    /// allocated width. Columns without a width cookie wrap here
    /// too when the table overflows the available width and they
    /// were scaled down; a cookie column's cap is its cookie
    /// width unless scaling shrank it further.
    fn col_cap_chars(&self, ci: usize) -> usize {
        let cw = self.col_widths.get(ci).copied().unwrap_or(48.0);
        col_cap_chars_for_width(cw)
    }

    /// Source content range of one cell, if present.
    fn cell_range(&self, addr_row: usize, ci: usize) -> Option<(usize, usize)> {
        self.cell_ranges
            .get(addr_row)
            .and_then(|v| v.as_ref())
            .and_then(|ranges| ranges.get(ci))
            .copied()
    }
}

/// Parse one separator segment into a cookie (`<l>`, `<15>`, `<c10>`…).
fn parse_cookie_segment(seg: &str) -> ColCookie {
    let mut out = ColCookie::default();
    let s = seg.trim().trim_matches('-');
    let inner = s.trim();
    let Some(inner) = inner.strip_prefix('<').and_then(|t| t.strip_suffix('>')) else {
        return out;
    };
    let mut chars = inner.chars().peekable();
    if let Some(&c) = chars.peek() {
        match c {
            'l' | 'L' => {
                out.align = Some(ColAlign::Left);
                chars.next();
            }
            'c' | 'C' => {
                out.align = Some(ColAlign::Center);
                chars.next();
            }
            'r' | 'R' => {
                out.align = Some(ColAlign::Right);
                chars.next();
            }
            _ => {}
        }
    }
    let mut digits = String::new();
    while let Some(&c) = chars.peek() {
        if !c.is_ascii_digit() {
            break;
        }
        digits.push(c);
        chars.next();
    }
    // A cookie is an optional alignment letter followed by digits
    // only. Anything else (`<right>`, `<left>`, `<r10x>`) is plain
    // text, not a cookie: `=C-x <right>=` in a keybinding table must
    // not right-align its column.
    if chars.peek().is_some() {
        return ColCookie::default();
    }
    if !digits.is_empty() {
        out.width = digits.parse().ok();
    }
    out
}

/// Word-wrap `text` to at most `max_chars` display columns per line
/// (cookie `<N>` semantics in the GUI; source text is untouched).
/// Built on `wrap_cell_ranges` so display lines and caret ranges
/// share one algorithm (punctuation merging, hard-breaks); each
/// range's internal whitespace collapses to single spaces.
fn wrap_cell_text(text: &str, max_chars: usize) -> Vec<String> {
    if max_chars == 0 {
        return vec![text.to_string()];
    }
    wrap_cell_ranges(text, max_chars)
        .iter()
        .map(|&(s, e)| text[s..e].split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

/// First valid cookie token (`<l15>` etc.) inside a cell text.
fn find_cookie_token(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(lt) = rest.find('<') {
        let after = &rest[lt..];
        if let Some(gt) = after.find('>') {
            let tok = &after[..=gt];
            let c = parse_cookie_segment(tok);
            if c.align.is_some() || c.width.is_some() {
                return Some(tok.to_string());
            }
            rest = &after[gt + 1..];
        } else {
            break;
        }
    }
    None
}

/// Split cell text into plain and cookie-token segments (tokens
/// render faint but visible).
fn cookie_segments(text: &str) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut rest = text;
    while let Some(lt) = rest.find('<') {
        let after = &rest[lt..];
        let valid = after
            .find('>')
            .map(|gt| {
                let tok = &after[..=gt];
                let c = parse_cookie_segment(tok);
                c.align.is_some() || c.width.is_some()
            })
            .unwrap_or(false);
        if valid {
            let gt = after.find('>').unwrap();
            if lt > 0 {
                out.push((rest[..lt].to_string(), false));
            }
            out.push((after[..=gt].to_string(), true));
            rest = &after[gt + 1..];
            continue;
        }
        // Not a cookie: emit through the '<' and continue.
        out.push((rest[..=lt].to_string(), false));
        rest = &after[1..];
    }
    if !rest.is_empty() {
        out.push((rest.to_string(), false));
    }
    if out.is_empty() {
        out.push((String::new(), false));
    }
    out
}

/// Punctuation that should not start a wrapped line: a token made
/// only of these (an em dash, a comma, ...) stays attached to the
/// previous word instead of being carried to the next line.
fn is_punct_char(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
            c,
            '—' | '–'
                | '«'
                | '»'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '„'
                | '‹'
                | '›'
                | '…'
                | '•'
                | '·'
        )
}

fn is_punct_token(word: &str) -> bool {
    !word.is_empty() && word.chars().all(is_punct_char)
}

/// One markup object in the document: full range (markers
/// included) and inner range, as absolute source offsets.
#[derive(Clone, Copy, Debug)]
struct MarkupSpan {
    full_start: usize,
    inner_start: usize,
    inner_end: usize,
    full_end: usize,
    style: RunStyle,
}

/// Markup objects in the document. Used to render emphasis inside
/// table cells (tables are not segmented by decorations).
fn table_markup_spans(doc: &Document, full_text: &str) -> Vec<MarkupSpan> {
    let mut out = Vec::new();
    for obj in doc.objects() {
        let Object::Markup(m) = obj else { continue };
        let r = m.range();
        let (s, e) = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
        let Some(raw) = full_text.get(s..e) else {
            continue;
        };
        let marker = m.kind().marker();
        let dlen = raw
            .chars()
            .take_while(|c| *c == marker)
            .map(|c| c.len_utf8())
            .sum::<usize>();
        if dlen == 0 || dlen * 2 >= raw.len() {
            continue;
        }
        let style = match m.kind() {
            MarkupKind::Bold => RunStyle::Bold,
            MarkupKind::Italic => RunStyle::Italic,
            MarkupKind::Underline => RunStyle::Underline,
            MarkupKind::StrikeThrough => RunStyle::Strike,
            MarkupKind::Code | MarkupKind::Verbatim => RunStyle::Code,
        };
        out.push(MarkupSpan {
            full_start: s,
            inner_start: s + dlen,
            inner_end: e - dlen,
            full_end: e,
            style,
        });
    }
    out.sort_by_key(|m| m.full_start);
    out
}

/// One link object in the document: full range plus its
/// description range when it has one (`[[target][desc]]`).
#[derive(Clone, Copy, Debug)]
struct LinkSpan {
    full_start: usize,
    desc: Option<(usize, usize)>,
    full_end: usize,
}

/// Link objects in the document. Used to render link descriptions
/// in table cells (tables are not segmented by decorations).
fn table_link_spans(doc: &Document, _full_text: &str) -> Vec<LinkSpan> {
    let mut out = Vec::new();
    for obj in doc.objects() {
        let Object::Link(l) = obj else { continue };
        let r = l.range();
        let desc = l.description().map(|d| {
            let dr = d.range();
            (u32::from(dr.start()) as usize, u32::from(dr.end()) as usize)
        });
        out.push(LinkSpan {
            full_start: u32::from(r.start()) as usize,
            desc,
            full_end: u32::from(r.end()) as usize,
        });
    }
    out.sort_by_key(|l| l.full_start);
    out
}

/// One styled piece of a table cell's visible text (markup markers
/// and cookie tokens already removed), with its source range for
/// click/caret mapping.
#[derive(Clone, Debug)]
struct CellSeg {
    text: String,
    style: RunStyle,
    src_start: usize,
}

/// Cell text made safe for GPUI's `shape_line`, which panics on
/// newlines. A malformed table (a row whose closing pipe was
/// killed, a yanked multi-line string) can put a newline inside a
/// cell's source range; replacing '\n'/'\r' with a space keeps the
/// byte length, so source-to-display offset mapping still holds.
fn shape_safe(text: &str) -> String {
    text.chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect()
}

/// Visible styled segments of one cell plus its cookie tokens
/// (painted faint separately, as before). Falls back to a single
/// plain segment when the grid text cannot be mapped back to the
/// source range (e.g. `\vert{}` unescaping changed the bytes).
fn cell_styled_segments(
    full_text: &str,
    range: Option<(usize, usize)>,
    cell_text: &str,
    markups: &[MarkupSpan],
    links: &[LinkSpan],
) -> (Vec<CellSeg>, Vec<String>) {
    let cell_text_owned = shape_safe(cell_text);
    let cell_text = cell_text_owned.as_str();
    let plain = |src_start: usize| {
        (
            vec![CellSeg {
                text: cell_text.to_string(),
                style: RunStyle::Body,
                src_start,
            }],
            Vec::new(),
        )
    };
    let Some((rs, re)) = range.filter(|&(rs, re)| {
        rs <= re
            && re <= full_text.len()
            && full_text.is_char_boundary(rs)
            && full_text.is_char_boundary(re)
    }) else {
        return plain(0);
    };
    let slice = &full_text[rs..re];
    let base = rs + (slice.len() - slice.trim_start().len());
    if slice.contains("\\vert{}") || slice.trim() != cell_text {
        return plain(base);
    }
    let base_end = base + cell_text.len();
    // Unified styled items: markup spans (inner = marker-free
    // text) and links (inner = description, or the whole raw link
    // when it has none). Overlapping items (e.g. markup inside a
    // link description) lose to the earlier-starting one below.
    #[derive(Clone, Copy)]
    struct CellItem {
        full_start: usize,
        inner_start: usize,
        inner_end: usize,
        full_end: usize,
        style: RunStyle,
    }
    let mut items: Vec<CellItem> = markups
        .iter()
        .map(|m| CellItem {
            full_start: m.full_start,
            inner_start: m.inner_start,
            inner_end: m.inner_end,
            full_end: m.full_end,
            style: m.style,
        })
        .collect();
    items.extend(links.iter().map(|l| {
        let (is_, ie) = l.desc.unwrap_or((l.full_start, l.full_end));
        CellItem {
            full_start: l.full_start,
            inner_start: is_,
            inner_end: ie,
            full_end: l.full_end,
            style: RunStyle::LinkText,
        }
    }));
    items.sort_by_key(|im| im.full_start);
    let mut raw_segs: Vec<CellSeg> = Vec::new();
    let mut cursor = 0usize;
    for span in &items {
        let (s, is_, ie, e) = (
            span.full_start,
            span.inner_start,
            span.inner_end,
            span.full_end,
        );
        if s < base || e > base_end {
            continue;
        }
        let (ds, de) = (is_ - base, ie - base);
        if ds < cursor || de <= ds {
            continue;
        }
        if s - base > cursor {
            raw_segs.push(CellSeg {
                text: cell_text[cursor..s - base].to_string(),
                style: RunStyle::Body,
                src_start: base + cursor,
            });
        }
        raw_segs.push(CellSeg {
            text: cell_text[ds..de].to_string(),
            style: span.style,
            src_start: is_,
        });
        cursor = e - base;
    }
    if cursor < cell_text.len() {
        raw_segs.push(CellSeg {
            text: cell_text[cursor..].to_string(),
            style: RunStyle::Body,
            src_start: base + cursor,
        });
    }
    if raw_segs.is_empty() {
        return plain(base);
    }
    // Strip cookie tokens out of the segments (collected apart).
    let mut segs = Vec::new();
    let mut tokens = Vec::new();
    for seg in raw_segs {
        let mut off = 0usize;
        for (part, tok) in cookie_segments(&seg.text) {
            let plen = part.len();
            if tok {
                tokens.push(part);
            } else if plen > 0 {
                segs.push(CellSeg {
                    text: part,
                    style: seg.style,
                    src_start: seg.src_start + off,
                });
            }
            off += plen;
        }
    }
    (segs, tokens)
}

/// TextRun for one styled piece of a table cell (same looks as
/// the corresponding body markup styles).
fn cell_run(text: &str, style: RunStyle, theme: &Theme, source_mode: bool) -> TextRun {
    // Source mode renders everything monospace (like body text):
    // bold weight drops out, italic slant stays.
    if source_mode {
        let mut f = mono_font(FontWeight::NORMAL);
        if matches!(style, RunStyle::Italic) {
            f.style = gpui::FontStyle::Italic;
        }
        let (bg, underline, strike) = match style {
            RunStyle::Underline => (
                None,
                Some(UnderlineStyle {
                    color: None,
                    thickness: px(1.0),
                    wavy: false,
                }),
                false,
            ),
            RunStyle::Strike => (None, None, true),
            RunStyle::Code => (Some(theme.code_bg), None, false),
            _ => (None, None, false),
        };
        return TextRun {
            len: text.len(),
            font: f,
            color: theme.ink,
            background_color: bg,
            underline,
            strikethrough: if strike {
                Some(gpui::StrikethroughStyle {
                    color: None,
                    thickness: px(1.0),
                })
            } else {
                None
            },
        };
    }
    let (font, color, bg, underline, strike) = match style {
        RunStyle::Bold => (
            font(crate::theme::DOC_FONT, FontWeight::BOLD),
            theme.ink,
            None,
            None,
            false,
        ),
        RunStyle::Italic => {
            let mut f = font(crate::theme::DOC_FONT, FontWeight::NORMAL);
            f.style = gpui::FontStyle::Italic;
            (f, theme.ink, None, None, false)
        }
        RunStyle::Underline => (
            font(crate::theme::DOC_FONT, FontWeight::NORMAL),
            theme.ink,
            None,
            Some(UnderlineStyle {
                color: None,
                thickness: px(1.0),
                wavy: false,
            }),
            false,
        ),
        RunStyle::Strike => (
            font(crate::theme::DOC_FONT, FontWeight::NORMAL),
            theme.ink,
            None,
            None,
            true,
        ),
        RunStyle::Code => (
            mono_font(FontWeight::NORMAL),
            theme.ink,
            Some(theme.code_bg),
            None,
            false,
        ),
        RunStyle::LinkText => (
            font(crate::theme::DOC_FONT, FontWeight::NORMAL),
            theme.accent,
            None,
            Some(UnderlineStyle {
                color: Some(theme.accent),
                thickness: px(1.0),
                wavy: false,
            }),
            false,
        ),
        _ => (
            font(crate::theme::DOC_FONT, FontWeight::NORMAL),
            theme.ink,
            None,
            None,
            false,
        ),
    };
    TextRun {
        len: text.len(),
        font,
        color,
        background_color: bg,
        underline,
        strikethrough: if strike {
            Some(gpui::StrikethroughStyle {
                color: None,
                thickness: px(1.0),
            })
        } else {
            None
        },
    }
}

/// Concatenated visible text of a cell (styled segments only).
fn cell_visible_text(
    full_text: &str,
    range: Option<(usize, usize)>,
    cell_text: &str,
    markups: &[MarkupSpan],
    links: &[LinkSpan],
) -> String {
    let (segs, _) = cell_styled_segments(full_text, range, cell_text, markups, links);
    segs.iter().map(|s| s.text.as_str()).collect()
}

/// Runs for `visible[ls..le]`, clipped from the styled segments
/// (shared by painting and click mapping so they cannot drift).
fn cell_line_runs(
    visible: &str,
    segs: &[CellSeg],
    ls: usize,
    le: usize,
    theme: &Theme,
    source_mode: bool,
) -> Vec<TextRun> {
    let mut runs = Vec::new();
    let mut acc = 0usize;
    for seg in segs {
        let seg_end = acc + seg.text.len();
        let cs = acc.max(ls);
        let ce = seg_end.min(le);
        if ce > cs {
            runs.push(cell_run(&visible[cs..ce], seg.style, theme, source_mode));
        }
        acc = seg_end;
    }
    runs
}

/// Inverse of `cell_visible_to_src`: visible offset for a source
/// offset inside the cell. A source offset landing in a hidden
/// marker gap between segments maps to the end of the preceding
/// segment's visible text.
fn src_to_cell_visible(segs: &[CellSeg], src_off: usize) -> usize {
    let mut acc = 0usize;
    for seg in segs {
        let seg_end_src = seg.src_start + seg.text.len();
        if src_off <= seg_end_src {
            return acc + src_off.saturating_sub(seg.src_start).min(seg.text.len());
        }
        acc += seg.text.len();
    }
    acc
}

/// Visual line index containing visible offset `voff` (offsets in
/// the whitespace gap after a line belong to that line).
fn visual_line_index(ranges: &[(usize, usize)], voff: usize) -> usize {
    ranges.iter().rposition(|(s, _)| voff >= *s).unwrap_or(0)
}

/// Up/Down target visible offset within a (possibly wrapped)
/// cell: move one visual line, preserving the intra-line offset.
/// `None` when already on the first/last visual line (the caller
/// then moves to the cell above/below, preserving the whole-cell
/// visible offset clamped to its length).
fn vertical_visual_target(ranges: &[(usize, usize)], voff: usize, dir: i32) -> Option<usize> {
    let li = visual_line_index(ranges, voff);
    let (ls, le) = ranges[li];
    let intra = voff.saturating_sub(ls).min(le - ls);
    if dir > 0 {
        let (ns, ne) = *ranges.get(li + 1)?;
        Some(ns + intra.min(ne - ns))
    } else {
        if li == 0 {
            return None;
        }
        let (ps, pe) = ranges[li - 1];
        Some(ps + intra.min(pe - ps))
    }
}

/// Previous/next data cell in table reading order over
/// `(addr_row, cell_count)` rows (pure core of `table_neighbor`).
fn neighbor_in_rows(
    rows: &[(usize, usize)],
    row: usize,
    col: usize,
    forward: bool,
) -> Option<(usize, usize)> {
    let idx = rows.iter().position(|(r, _)| *r == row)?;
    if forward {
        if col + 1 < rows[idx].1 {
            Some((row, col + 1))
        } else {
            rows.get(idx + 1).map(|(r, _)| (*r, 0))
        }
    } else if col > 0 {
        Some((row, col - 1))
    } else if idx > 0 {
        let (pr, pc) = rows[idx - 1];
        Some((pr, pc.saturating_sub(1)))
    } else {
        None
    }
}

/// Pure core of `toggle_heading_at_caret`: given one line (no
/// newline) and the caret's byte offset in it, return the toggled
/// line and the caret's new offset in it. A heading (`*`s + space)
/// loses its stars; anything else gains a `* ` prefix. `*s` without
/// a following space (emphasis runs like `**bold`) are not headings.
fn toggle_heading_in_line(line: &str, caret_off: usize) -> (String, usize) {
    let stars = line.chars().take_while(|&c| c == '*').count();
    if stars > 0 && line[stars..].starts_with(' ') {
        let rest = line[stars + 1..].to_string();
        let off = caret_off.saturating_sub(stars + 1).min(rest.len());
        (rest, off)
    } else {
        (format!("* {line}"), caret_off + 2)
    }
}

/// Pure core of `kill_line`: the range C-k kills at `caret`.
/// `cell_end` is the content end of the table cell at the caret,
/// when inside one; the kill then stops there (nothing at the cell
/// end). Outside a cell it kills to the end of the line, or the
/// newline itself at line end.
fn kill_line_range(text: &str, caret: usize, cell_end: Option<usize>) -> Option<(usize, usize)> {
    if let Some(end) = cell_end {
        return (caret < end).then_some((caret, end));
    }
    let rest = text.get(caret..)?;
    let line_end = rest.find('\n').map(|i| caret + i).unwrap_or(text.len());
    if caret < line_end {
        Some((caret, line_end))
    } else if line_end < text.len() {
        Some((caret, line_end + 1))
    } else {
        None
    }
}

/// Map a byte offset in a cell's concatenated visible text back to
/// a source offset.
fn cell_visible_to_src(segs: &[CellSeg], off: usize) -> usize {
    let mut acc = 0usize;
    for (i, seg) in segs.iter().enumerate() {
        let end = acc + seg.text.len();
        if off < end || i + 1 == segs.len() {
            return seg.src_start + off.saturating_sub(acc).min(seg.text.len());
        }
        acc = end;
    }
    0
}

/// Like `wrap_cell_text` but keeps byte ranges of each visual line
/// (for caret/selection mapping in the active cell).
fn wrap_cell_ranges(text: &str, max_chars: usize) -> Vec<(usize, usize)> {
    if max_chars == 0 {
        return vec![(0, text.len())];
    }
    let mut words: Vec<(usize, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            if let Some(st) = start.take() {
                words.push((st, i));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(st) = start {
        words.push((st, text.len()));
    }
    if words.is_empty() {
        return vec![(0, text.len())];
    }
    // Merge standalone punctuation tokens into the previous word
    // (see wrap_cell_text): a line must not start with punctuation.
    let mut units: Vec<(usize, usize)> = Vec::new();
    for &(ws, we) in &words {
        if is_punct_token(&text[ws..we]) {
            if let Some(prev) = units.last_mut() {
                prev.1 = we;
                continue;
            }
        }
        units.push((ws, we));
    }
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut cur: Option<(usize, usize, usize)> = None; // start, end, width
    for (ws, we) in units {
        let word = &text[ws..we];
        let ww = UnicodeWidthStr::width(word);
        if ww > max_chars {
            if let Some((cs, ce, _)) = cur.take() {
                lines.push((cs, ce));
            }
            // Hard-break by display columns, but never right
            // before a punctuation mark (it rides along).
            let mut chunk_start = ws;
            let mut w = 0usize;
            for (off, ch) in word.char_indices() {
                let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
                if w + cw > max_chars && off > 0 && !is_punct_char(ch) {
                    lines.push((chunk_start, ws + off));
                    chunk_start = ws + off;
                    w = 0;
                }
                w += cw;
            }
            cur = Some((chunk_start, we, w));
            continue;
        }
        match cur {
            None => cur = Some((ws, we, ww)),
            Some((cs, _, cw)) if cw + 1 + ww <= max_chars => {
                cur = Some((cs, we, cw + 1 + ww));
            }
            Some((cs, ce, _)) => {
                lines.push((cs, ce));
                cur = Some((ws, we, ww));
            }
        }
    }
    if let Some((cs, ce, _)) = cur {
        lines.push((cs, ce));
    }
    if lines.is_empty() {
        lines.push((0, text.len()));
    }
    lines
}

/// A standalone image-link line: resolved path plus the caption to
/// show under the image (link description, else affiliated
/// `#+CAPTION:`). Missing files keep their path so the layout can
/// paint a placeholder instead of raw link text.
#[derive(Clone)]
struct ImageLineInfo {
    path: PathBuf,
    caption: Option<String>,
}

enum LayoutEntry {
    Text(TextVisual),
    Table(TableVisual),
    Image {
        src_line_start: usize,
        src_line_end: usize,
        bounds_h: f32,
        disp_w: f32,
        disp_h: f32,
        path: PathBuf,
        caption: Option<String>,
        missing: bool,
    },
}

impl LayoutEntry {
    fn src_range(&self) -> (usize, usize) {
        match self {
            LayoutEntry::Text(t) => (t.src_start, t.src_end),
            LayoutEntry::Table(tv) => {
                let first = tv
                    .grid
                    .rows
                    .first()
                    .map(|r| r.range.0)
                    .unwrap_or(tv.table_start);
                let last = tv
                    .grid
                    .rows
                    .last()
                    .map(|r| r.range.1)
                    .unwrap_or(tv.table_start);
                (first, last)
            }
            LayoutEntry::Image {
                src_line_start,
                src_line_end,
                ..
            } => (*src_line_start, *src_line_end),
        }
    }

    fn height(&self, line_height_default: f32) -> f32 {
        match self {
            LayoutEntry::Text(t) => t.height,
            LayoutEntry::Table(tv) => tv.row_heights.iter().sum::<f32>() + 8.0,
            LayoutEntry::Image { bounds_h, .. } => *bounds_h,
        }
        .max(line_height_default * 0.0)
        .max(0.0)
    }
}

struct HitWidget {
    // content coordinates: x relative to content column, y relative to content top
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    kind: WidgetKind,
}

struct FoldHit {
    /// Content coordinates (x relative to the text column, so the
    /// fringe sits at negative x).
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    key: usize,
}

struct CellHit {
    table_start: usize,
    addr_row: usize,
    col: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    cell_src_start: usize,
    cell_src_end: usize,
}

struct LayoutCache {
    bounds: Bounds<Pixels>,
    content_x: f32,
    content_w: f32,
    /// Width reserved left of the text column for the gutter:
    /// `[chevron][gap]` plus, when line numbers are on, the numbers
    /// column. The chevron glyph's left edge sits at `-gutter_w`.
    gutter_w: f32,
    /// Line-number column width inside `gutter_w` (0 when off):
    /// the widest number's glyphs plus the gap to the text column.
    /// The remainder of the gutter is the chevron column that sits
    /// BEFORE the numbers.
    numbers_w: f32,
    entries: Vec<LayoutEntry>,
    y_tops: Vec<f32>,
    widgets: Vec<HitWidget>,
    cells: Vec<CellHit>,
    fold_hits: Vec<FoldHit>,
    /// Full content height in px (for the overlay scrollbar geometry).
    total_height: f32,
}

pub struct EditorView {
    focus_handle: FocusHandle,
    pub buffer: Buffer,
    service: Arc<OrgService>,
    theme: Theme,
    last_text: String,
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
    /// Raw spellcheck result for `last_text`: recomputed only when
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
    goal_x: Option<f32>,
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
}

/// The fold whose header/begin line contains `caret`, if any.
/// Every fold's `key` is its header line's start (heading line,
/// block `#+begin_…` line, drawer opener), so TAB toggles only
/// from that one line — not from the body the fold hides.
fn fold_key_on_caret_line(folds: &[FoldRange], lines: &[LineDeco], caret: usize) -> Option<usize> {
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
fn merged_fold_intervals(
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
fn fold_hidden(intervals: &[(usize, usize, usize)], src_start: usize) -> bool {
    let i = intervals.partition_point(|&(s, _, _)| s <= src_start);
    i > 0 && src_start < intervals[i - 1].1
}

/// Snap a forward-motion landing out of a folded interval: the
/// first visible line at/after the interval end, or the end of
/// the last visible line when the fold runs to the buffer end.
/// Identity when `pos` is already visible. This keeps Right,
/// word/paragraph-forward and End from stranding the caret
/// inside folded (unpainted) text.
fn snap_pos_forward(pos: usize, intervals: &[(usize, usize, usize)], lines: &[LineDeco]) -> usize {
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
fn snap_pos_backward(pos: usize, intervals: &[(usize, usize, usize)], lines: &[LineDeco]) -> usize {
    let Some(&(_, _, key)) = intervals.iter().find(|&&(s, e, _)| pos >= s && pos < e) else {
        return pos;
    };
    lines
        .iter()
        .find(|l| l.src_start == key)
        .map(|l| l.src_end)
        .unwrap_or(key)
}

impl EditorView {
    pub fn new(
        buffer: Buffer,
        service: Arc<OrgService>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> EditorView {
        EditorView {
            focus_handle: cx.focus_handle(),
            buffer,
            service,
            theme,
            last_text: String::new(),
            decorations: None,
            document: None,
            deco_store: None,
            image_lines: HashMap::new(),
            image_size_cache: HashMap::new(),
            table_visual_cache: HashMap::new(),
            spell: Vec::new(),
            spell_raw: Vec::new(),
            spell_stale: true,
            // Already expired at birth: a freshly opened buffer
            // flags its misspellings immediately.
            spell_quiet_until: Instant::now() - SPELL_QUIET,
            spell_force: false,
            spell_enabled: true,
            spell_languages: Vec::new(),
            shape_cache: HashMap::new(),
            scroll_y: 0.0,
            last_layout: None,
            pending_center_caret: false,
            selecting: false,
            click_drag: None,
            marked_range: None,
            folds: HashSet::new(),
            folds_seeded: false,
            table_nav: None,
            hover_table: None,
            hover_pointer: false,
            hover_sb: false,
            last_mouse_pos: None,
            core_cfg: CoreConfig::default(),
            syntax_aliases: std::collections::BTreeMap::new(),
            source_mode: false,
            last_deco_source: None,
            mark_mode: false,
            last_was_kill: false,
            yank_span: None,
            goggles: Vec::new(),
            goggle_armed: false,
            line_numbers: false,
            drag_pos: None,
            sb_vis: crate::scrollbar::ScrollbarVis::default(),
            sb_drag: None,
            sb_seen_scroll: 0.0,
            search_highlight: None,
            last_caret: usize::MAX,
            last_sel: (usize::MAX, usize::MAX),
            last_click: None,
            goal_x: None,
            last_visible_caret: usize::MAX,
            context_menu_target: None,
        }
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
        self.shape_cache.clear();
    }

    pub fn set_source_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        self.source_mode = on;
        if on {
            // Source mode edits like a plain text file: no table
            // widget state (and no align-on-exit) survives the
            // switch, and caret movement there follows the plain
            // text rules (see the `source_mode` guards on the
            // table cursor handlers below).
            self.table_nav = None;
            self.hover_table = None;
        }
        self.shape_cache.clear();
        cx.notify();
    }

    /// Insert a literal tab at the caret (source-mode Tab: plain
    /// text editing, no cell navigation / org-cycle).
    pub fn insert_tab_at_caret(&mut self, cx: &mut Context<Self>) {
        self.buffer.insert_at_cursor("\t", Group::Coalesce);
        self.after_text_change(cx);
    }

    pub fn do_undo(&mut self, cx: &mut Context<Self>) {
        if self.buffer.undo() {
            self.arm_goggle();
            self.after_text_change(cx);
        }
    }

    pub fn do_redo(&mut self, cx: &mut Context<Self>) {
        if self.buffer.redo() {
            self.arm_goggle();
            self.after_text_change(cx);
        }
    }

    pub fn set_core_config(&mut self, cfg: CoreConfig) {
        self.core_cfg = cfg;
        // Re-seed folds under the new settings (fold_drawers etc.).
        self.folds_seeded = false;
        self.last_text = String::from("\u{0}invalidate");
        self.shape_cache.clear();
    }

    /// Replace the syntax-highlight alias table and invalidate shaped
    /// lines so the next rebuild re-highlights with the new aliases.
    pub fn set_syntax_aliases(&mut self, aliases: std::collections::BTreeMap<String, String>) {
        if self.syntax_aliases != aliases {
            self.syntax_aliases = aliases;
            // The highlight memo is keyed by (language, text) and omits
            // the aliases; drop it so a language whose resolution the
            // new aliases change is recomputed.
            crate::syntax::clear_cache();
            self.last_text = String::from("\u{0}invalidate");
            self.shape_cache.clear();
        }
    }

    fn today(&self) -> Date {
        self.service.today()
    }

    fn ensure_decorations(&mut self) {
        let (sel_now_start, sel_now_end) = self.buffer.selection_range();
        if self.buffer.text == self.last_text
            && self.decorations.is_some()
            && self.last_deco_source == Some(self.source_mode)
            && self.last_caret == self.buffer.cursor()
            && self.last_sel == (sel_now_start, sel_now_end)
            && !self.spell_force
        {
            return;
        }
        let old_caret = self.last_caret;
        let old_sel = self.last_sel;
        let text_changed = self.last_text != self.buffer.text;
        let source_changed = self.last_deco_source != Some(self.source_mode);
        self.last_caret = self.buffer.cursor();
        self.last_sel = (sel_now_start, sel_now_end);
        self.last_deco_source = Some(self.source_mode);
        // Fold keys are byte offsets: remap them through the edit
        // since the last render, or every edit above a fold would
        // silently drop it (retain() below compares against the new
        // offsets). The same changed range drives the incremental
        // reparse in `incremental_document`.
        let edit_range = if text_changed && !self.last_text.starts_with('\u{0}') {
            changed_range(&self.last_text, &self.buffer.text)
        } else {
            None
        };
        if let Some((s, oe, ne)) = edit_range {
            let delta = ne as i64 - oe as i64;
            self.folds = self
                .folds
                .iter()
                .map(|&k| {
                    if k < s {
                        k
                    } else if k >= oe {
                        (k as i64 + delta).max(0) as usize
                    } else {
                        s
                    }
                })
                .collect();
            // Spell ranges are byte offsets into the old text too:
            // shift them through the edit (or drop overlapped ones)
            // so underlines track their words during the quiet
            // period, instead of lagging until the recheck.
            self.spell_raw = remap_misspellings(std::mem::take(&mut self.spell_raw), (s, oe, ne));
        }
        if text_changed {
            self.last_text = self.buffer.text.clone();
            self.spell_stale = true;
        }
        let caret = self.buffer.cursor();
        let sel = self.buffer.selection_range();
        let today = self.today();
        let locale = crate::datefmt::DateLocale::from_id(&self.service.locale_id());

        // Fast path: text and source mode unchanged. The document
        // and fold ranges are unchanged too; only the per-element
        // reveal state can differ, and only on lines the old or new
        // caret/selection touches. Recompute just those lines'
        // segments against the stored `DecoStore` — no reparse, no
        // full rebuild.
        let mut built: Option<(Decorations, Rc<Document>, Rc<crate::decorations::DecoStore>)> =
            None;
        if !text_changed && !source_changed {
            if let (Some(doc_rc), Some(dec_prev), Some(store_rc)) = (
                self.document.clone(),
                self.decorations.clone(),
                self.deco_store.clone(),
            ) {
                if doc_rc.source() == self.buffer.text.as_str() {
                    let affected =
                        affected_line_indices(&dec_prev.lines, old_caret, old_sel, caret, sel);
                    let mut lines = dec_prev.lines.clone();
                    rebuild_affected(
                        &store_rc,
                        &doc_rc,
                        &mut lines,
                        &affected,
                        caret,
                        sel,
                        today,
                        self.source_mode,
                    );
                    built = Some((
                        Decorations {
                            lines,
                            folds: dec_prev.folds.clone(),
                        },
                        doc_rc,
                        store_rc,
                    ));
                }
            }
        }
        let (dec, doc_rc, store_rc) = match built {
            Some(b) => b,
            None => {
                let doc_rc = self.incremental_document(edit_range);
                let (dec, store) = build_with_doc(
                    &doc_rc,
                    caret,
                    sel,
                    today,
                    locale,
                    self.source_mode,
                    &self.syntax_aliases,
                );
                (dec, doc_rc, Rc::new(store))
            }
        };
        if !self.folds_seeded {
            // `#+STARTUP: overview|folded` folds every heading;
            // `content|showall|showeverything` opens everything
            // (and suppresses the drawer default below). Other
            // STARTUP values are ignored (documented gap).
            let startup = doc_rc
                .keywords()
                .filter(|kw| kw.key_eq("startup"))
                .filter_map(|kw| {
                    doc_rc
                        .slice(kw.value().content_range())
                        .split_whitespace()
                        .next()
                        .map(|s| s.trim().to_ascii_lowercase())
                })
                .last();
            let startup_open_all = matches!(
                startup.as_deref(),
                Some("content" | "showall" | "showeverything")
            );
            if matches!(startup.as_deref(), Some("overview" | "folded")) {
                for task in doc_rc.tasks() {
                    if let Some(outline) = task.as_outline() {
                        let hs =
                            u32::from(orgcst::AstNode::range(&outline.heading()).start()) as usize;
                        self.folds.insert(hs);
                    }
                }
            }
            // Drawers start folded (PROPERTIES included) unless the
            // fold_drawers setting is off or STARTUP opens all.
            if self.core_cfg.fold_drawers && !startup_open_all {
                for f in &dec.folds {
                    if f.kind == crate::decorations::FoldKind::Drawer {
                        self.folds.insert(f.key);
                    }
                }
            }
            // `:VISIBILITY: folded/children` on an entry folds it (or
            // its children) initially; headings otherwise start open.
            for task in doc_rc.tasks() {
                let Some(outline) = task.as_outline() else {
                    continue;
                };
                let hs = u32::from(orgcst::AstNode::range(&outline.heading()).start()) as usize;
                let vis = task.property_drawer().and_then(|pd| {
                    pd.properties()
                        .find(|p| p.key_eq("VISIBILITY"))
                        .and_then(|p| p.value())
                        .map(|v| v.trim().to_lowercase())
                });
                match vis.as_deref() {
                    Some("folded") => {
                        self.folds.insert(hs);
                    }
                    Some("children") => {
                        for child in outline.children() {
                            let cs = u32::from(orgcst::AstNode::range(&child.heading()).start())
                                as usize;
                            self.folds.insert(cs);
                        }
                    }
                    _ => {}
                }
            }
            self.folds_seeded = true;
        }
        // Drop fold keys that no longer exist.
        let known: HashSet<usize> = dec.folds.iter().map(|f| f.key).collect();
        self.folds.retain(|k| known.contains(k));
        let quiet = Instant::now() < self.spell_quiet_until;
        if !self.spell_enabled {
            self.spell_raw = Vec::new();
            self.spell_stale = false;
        } else if self.spell_stale && !quiet {
            // Whole-document check over the just-parsed document:
            // coverage is always the full text. This only defers the
            // re-run until typing pauses (the SPELL_QUIET timer sets
            // spell_force, which lands here with the quiet period
            // expired) instead of rechecking every keystroke.
            self.spell_raw = self.service.spellcheck_document(
                &self.buffer.text,
                &doc_rc,
                &self.spell_languages.clone(),
            );
            self.spell_stale = false;
        }
        self.spell = if self.spell_enabled {
            spell_visible(self.spell_raw.clone(), caret, quiet)
        } else {
            Vec::new()
        };
        self.spell_force = false;
        if text_changed {
            self.image_lines = self.compute_image_lines(&doc_rc, &dec);
        }
        self.decorations = Some(Rc::new(dec));
        self.document = Some(doc_rc);
        self.deco_store = Some(store_rc);
        self.clear_stale_table_nav();
        // shape_cache entries are keyed by line/segment hash and width,
        // so unchanged lines keep hitting after a rebuild.
    }

    /// Document for the current text: reuse the previous one when the
    /// text is unchanged, apply the single changed range to it (orgcst
    /// reuses the untouched green tree) when it changed by one edit,
    /// and cold-parse otherwise (first build, config invalidation
    /// sentinel, or any mismatch — the applied source must equal the
    /// buffer text exactly or the result is discarded).
    fn incremental_document(&self, edit_range: Option<(usize, usize, usize)>) -> Rc<Document> {
        let text = self.buffer.text.as_str();
        if let Some(prev) = &self.document {
            if prev.source() == text {
                return prev.clone();
            }
            if let Some((s, oe, ne)) = edit_range {
                if let (Ok(s32), Ok(oe32)) = (
                    orgcst::TextSize::try_from(s),
                    orgcst::TextSize::try_from(oe),
                ) {
                    let range = orgcst::TextRange::new(s32, oe32);
                    if let Ok(edits) =
                        orgcst::EditSet::single(prev.source(), range, text[s..ne].to_string())
                    {
                        let applied = prev.apply(&edits);
                        if applied.source() == text {
                            return Rc::new(applied);
                        }
                    }
                }
            }
        }
        Rc::new(orgcst::parse_with(text, &self.core_cfg.parse_config()))
    }

    /// Standalone image-link lines for the current document: line
    /// start -> image info, computed once per text change instead
    /// of walking every link for every line on every frame. Only the
    /// whole-line case previews (mid-paragraph and in-table images
    /// stay link text in v1). A description becomes the caption;
    /// otherwise an affiliated `#+CAPTION:` supplies it. Missing
    /// files are included so layout paints a placeholder.
    fn compute_image_lines(
        &self,
        doc: &Document,
        dec: &Decorations,
    ) -> HashMap<usize, ImageLineInfo> {
        let mut out = HashMap::new();
        let source = self
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        for link in doc.links() {
            let r = link.range();
            let (s, e) = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
            // The line containing the link start (lines are sorted).
            let li = dec.lines.partition_point(|l| l.src_start <= s);
            if li == 0 {
                continue;
            }
            let line = &dec.lines[li - 1];
            if s < line.src_start || e > line.src_end {
                continue;
            }
            let line_text = &self.buffer.text[line.src_start..line.src_end];
            if line_text.trim() != &self.buffer.text[s..e] {
                continue;
            }
            let c = link.classified();
            match &c.target {
                orgcst::LinkTarget::File { path, .. }
                    if orgpaper_core::link::is_image_path(path) => {}
                _ => continue,
            }
            let path = match orgpaper_core::link::resolve(&source, &c) {
                orgpaper_core::link::Resolution::File { path, .. } => path,
                _ => continue,
            };
            // The link description becomes the caption shown below
            // the image. An affiliated #+CAPTION: keeps its own
            // visible keyword line above the image and does not
            // duplicate into this caption.
            let caption = link
                .description()
                .map(|d| doc.slice(d.range()).to_string())
                .filter(|t| !t.is_empty());
            out.insert(line.src_start, ImageLineInfo { path, caption });
        }
        out
    }

    /// The table widget highlight follows `table_nav`, so a nav record
    /// must not outlive the caret leaving its table (arrows/clicks out
    /// of the widget would otherwise keep the old cell lit).
    fn clear_stale_table_nav(&mut self) {
        if self.source_mode {
            self.table_nav = None;
            return;
        }
        let Some(nav) = self.table_nav.clone() else {
            return;
        };
        let Some(doc) = self.document.clone() else {
            self.table_nav = None;
            return;
        };
        let caret = self.buffer.cursor();
        let text = &self.buffer.text;
        let mut inside = false;
        for table in doc.tables() {
            let first = table
                .rows()
                .next()
                .map(|r| u32::from(orgcst::AstNode::range(&r).start()) as usize)
                .unwrap_or(usize::MAX);
            if first != nav.table_start {
                continue;
            }
            let last_start = table
                .rows()
                .last()
                .map(|r| u32::from(orgcst::AstNode::range(&r).start()) as usize)
                .unwrap_or(first);
            let last_end = text[last_start..]
                .find('\n')
                .map(|i| last_start + i)
                .unwrap_or(text.len());
            inside = caret >= first && caret <= last_end;
            break;
        }
        if !inside {
            self.table_nav = None;
        }
    }

    /// Show a message in the workspace echo area (deferred: we may
    /// be inside this editor's own update).
    fn echo(&self, msg: &'static str, cx: &mut Context<Self>) {
        if let Some(target) = self.context_menu_target.clone() {
            cx.defer(move |cx| {
                let _ = target.update(cx, |ws, cx| ws.echo_message(msg, cx));
            });
        }
    }

    /// Like [`Self::echo`] for owned messages (formula warnings).
    fn echo_owned(&self, msg: String, cx: &mut Context<Self>) {
        if let Some(target) = self.context_menu_target.clone() {
            cx.defer(move |cx| {
                let _ = target.update(cx, |ws, cx| ws.echo_message(&msg, cx));
            });
        }
    }

    /// Arm a goggles highlight for the next text change (discrete
    /// commands only: undo, yank, kill, delete, transpose).
    fn arm_goggle(&mut self) {
        self.goggle_armed = true;
    }

    pub fn set_line_numbers(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.line_numbers != on {
            self.line_numbers = on;
            cx.notify();
        }
    }

    /// 1-based absolute line number containing `src_start`.
    fn line_number_at(&self, src_start: usize) -> Option<usize> {
        let dec = self.decorations.as_ref()?;
        let n = dec.lines.partition_point(|l| l.src_start <= src_start);
        if n == 0 { None } else { Some(n) }
    }

    /// Current pane size in px (from the last layout), for split
    /// size limits in the workspace.
    pub fn pane_size(&self) -> Option<(f32, f32)> {
        self.last_layout.as_ref().map(|c| {
            (
                f32::from(c.bounds.right() - c.bounds.left()),
                f32::from(c.bounds.bottom() - c.bounds.top()),
            )
        })
    }

    /// (Re)start the typing quiet period: the word under the caret
    /// stays unflagged until `SPELL_QUIET` after the last edit.
    /// Each keystroke spawns a timer; only the last one's expiry
    /// finds the deadline actually reached (earlier expiries just
    /// force a recompute that still filters, harmlessly).
    fn arm_spell_quiet(&mut self, cx: &mut Context<Self>) {
        self.spell_quiet_until = Instant::now() + SPELL_QUIET;
        cx.spawn(
            async move |this: WeakEntity<EditorView>, cx: &mut AsyncApp| {
                cx.background_executor().timer(SPELL_QUIET).await;
                let _ = this.update(cx, |v, cx| {
                    v.spell_force = true;
                    cx.notify();
                });
            },
        )
        .detach();
    }

    fn after_text_change(&mut self, cx: &mut Context<Self>) {
        self.arm_spell_quiet(cx);
        if self.goggle_armed {
            self.goggle_armed = false;
            self.record_goggle(cx);
        }
        self.goal_x = None;
        // Same-buffer splits: mirror the text into other windows
        // showing this buffer (workspace syncs the peer panes).
        // Deferred like the context-menu callback: we are inside
        // this editor's own update.
        if let Some(target) = self.context_menu_target.clone() {
            let id = self.buffer.id;
            let text = self.buffer.text.clone();
            cx.defer(move |cx| {
                let _ = target.update(cx, |ws, cx| ws.sync_buffer_text(id, text, cx));
            });
        }
        // Shape cache is keyed by line content hash, so edited lines
        // miss and rebuild while untouched lines keep hitting.
        cx.notify();
    }

    /// Adopt text edited in a peer pane of the same buffer.
    pub fn sync_text_from_peer(&mut self, text: String, cx: &mut Context<Self>) {
        if self.buffer.text == text {
            return;
        }
        self.buffer.sync_text(text);
        self.table_nav = None;
        self.yank_span = None;
        cx.notify();
    }

    pub fn sync_saved_from_peer(&mut self, hash: u64) {
        self.buffer.mark_saved(hash);
    }

    /// Record the just-made edit for goggles highlighting (diff of
    /// the pre-edit text in `last_text` against the buffer), and
    /// schedule a repaint after the highlight lifetime expires.
    fn record_goggle(&mut self, cx: &mut Context<Self>) {
        let old = self.last_text.clone();
        if old.starts_with('\u{0}') {
            return; // invalidation sentinel from set_core_config
        }
        let Some((s, oe, ne)) = changed_range(&old, &self.buffer.text) else {
            return;
        };
        // Single-character edits (plain backspace/typing corrections)
        // don't flash: only multi-char changes (kills, regions,
        // yanks, transposes, coalesced undos) highlight. Counted
        // in characters, not bytes — deleting one Cyrillic letter
        // (2 bytes) is still a single-character edit.
        if !goggle_worthy(&old[s..oe], &self.buffer.text[s..ne]) {
            return;
        }
        let kind = if oe == s {
            0
        } else if ne == s {
            1
        } else {
            2
        };
        self.goggles.push((s, ne, kind, Instant::now()));
        if self.goggles.len() > 24 {
            let excess = self.goggles.len() - 24;
            self.goggles.drain(0..excess);
        }
        cx.spawn(
            async move |this: WeakEntity<EditorView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(210))
                    .await;
                let _ = this.update(cx, |_, cx| cx.notify());
            },
        )
        .detach();
    }

    pub fn spell_error_count(&self) -> usize {
        self.spell.len()
    }

    /// Push the buffer's spell state (enabled + active languages)
    /// from the workspace. No-op when nothing changed.
    pub fn set_spell(&mut self, enabled: bool, langs: Vec<LanguageId>) {
        if self.spell_enabled == enabled && self.spell_languages == langs {
            return;
        }
        self.spell_enabled = enabled;
        self.spell_languages = langs;
        self.spell_stale = true;
        self.spell_force = true;
        if !enabled {
            self.spell_raw = Vec::new();
            self.spell = Vec::new();
        }
    }

    /// Force an immediate spell recheck on the next render
    /// (language change, dictionary edit, revert…).
    pub fn force_spell_recheck(&mut self) {
        self.spell_stale = true;
        self.spell_force = true;
        self.spell_quiet_until = Instant::now() - SPELL_QUIET;
    }

    /// File-level language settings of this buffer's current text,
    /// from the last parsed document when available.
    pub fn spell_file_settings(&self) -> orgpaper_core::spell::FileLanguageSettings {
        match &self.document {
            Some(doc) if doc.source() == self.buffer.text.as_str() => {
                orgpaper_core::spell::file_language_settings(doc)
            }
            _ => orgpaper_core::spell::file_language_settings_from_text(&self.buffer.text),
        }
    }

    /// The misspelling at the caret (raw list, so it also answers
    /// during the quiet period for the context menu).
    pub fn misspelling_at_caret(&self) -> Option<Misspelling> {
        let caret = self.buffer.cursor();
        self.spell_raw
            .iter()
            .find(|m| m.start <= caret && caret <= m.end)
            .cloned()
    }

    /// Replace a misspelling with a chosen correction and recheck.
    pub fn replace_misspelling(
        &mut self,
        m: &Misspelling,
        replacement: &str,
        cx: &mut Context<Self>,
    ) {
        let start = m.start.min(self.buffer.text.len());
        let end = m.end.min(self.buffer.text.len()).max(start);
        self.buffer
            .replace_range(start, end, replacement, Group::New);
        self.force_spell_recheck();
        self.after_text_change(cx);
    }

    /// Write `#+SPELL_LANGUAGES: <langs>` into the buffer's header
    /// cluster (replacing the first existing directive and dropping
    /// duplicates; inserting after the last leading `#+KEY:` line,
    /// else at the top). One undoable edit; caret/selection are
    /// mapped through it. The file is not saved here — the next
    /// save both persists and re-resolves from the directive.
    pub fn set_spell_languages_directive(
        &mut self,
        langs: &[LanguageId],
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if langs.is_empty() {
            return Err("no languages to save".into());
        }
        let line = format!(
            "#+SPELL_LANGUAGES: {}",
            langs
                .iter()
                .map(|l| l.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        );
        let text = self.buffer.text.clone();
        let (start, end, replacement) = spell_directive_edit(&text, &line);
        if text[start..end] == replacement {
            return Ok(());
        }
        let old_anchor = self.buffer.anchor;
        let old_head = self.buffer.head;
        let delta = replacement.len() as i64 - (end - start) as i64;
        let map = |off: usize| -> usize {
            if off >= end {
                (off as i64 + delta).max(0) as usize
            } else if off > start {
                start + replacement.len()
            } else {
                off
            }
        };
        let new_anchor = map(old_anchor);
        let new_head = map(old_head);
        self.buffer
            .replace_range(start, end, &replacement, Group::New);
        self.buffer.anchor = crate::buffer::clamp_boundary(&self.buffer.text, new_anchor);
        self.buffer.head = crate::buffer::clamp_boundary(&self.buffer.text, new_head);
        self.force_spell_recheck();
        self.after_text_change(cx);
        Ok(())
    }

    pub fn set_search_highlight(
        &mut self,
        highlight: Option<(String, Option<(usize, usize)>)>,
        cx: &mut Context<Self>,
    ) {
        self.search_highlight = highlight;
        cx.notify();
    }

    // -- save -----------------------------------------------------------------

    pub fn save(&mut self) -> Result<Option<u64>, String> {
        let Some(path) = self.buffer.path.clone() else {
            return Ok(None);
        };
        let hash = self
            .service
            .write_file(&path, &self.buffer.text.clone(), self.buffer.saved_hash)
            .map_err(|e| e.to_string())?;
        self.buffer.mark_saved(hash);
        Ok(Some(hash))
    }

    /// Save ignoring the visited-hash check (user confirmed
    /// overwriting a file that changed on disk — see workspace).
    /// Emacs-lock and IO errors still refuse the write.
    pub fn save_force(&mut self) -> Result<Option<u64>, String> {
        let Some(path) = self.buffer.path.clone() else {
            return Ok(None);
        };
        let hash = self
            .service
            .write_file(&path, &self.buffer.text.clone(), None)
            .map_err(|e| e.to_string())?;
        self.buffer.mark_saved(hash);
        Ok(Some(hash))
    }

    // -- structural actions -----------------------------------------------------

    fn apply_edited(&mut self, edited: orgpaper_core::ops::Edited, cx: &mut Context<Self>) {
        self.buffer.apply_edited(&edited, Group::New);
        self.after_text_change(cx);
    }

    pub fn cycle_todo_at_caret(&mut self, cx: &mut Context<Self>) {
        let Some(start) = self.entry_start_at(self.buffer.cursor()) else {
            return;
        };
        match orgpaper_core::ops::cycle_todo(
            &self.buffer.text,
            self.buffer
                .path
                .as_deref()
                .unwrap_or(std::path::Path::new("scratch.org")),
            &self.core_cfg,
            start,
            self.service.now(),
        ) {
            Ok(e) => self.apply_edited(e, cx),
            Err(_) => {}
        }
    }

    pub fn clock_toggle_at_caret(&mut self, cx: &mut Context<Self>) {
        let Some(start) = self.entry_start_at(self.buffer.cursor()) else {
            return;
        };
        let now = self.service.now();
        let res = orgpaper_core::ops::clock_out(&self.buffer.text, &self.core_cfg, start, now)
            .and_then(|e| {
                if e.text != self.buffer.text {
                    Ok(e)
                } else {
                    orgpaper_core::ops::clock_in(&self.buffer.text, &self.core_cfg, start, now)
                }
            });
        if let Ok(e) = res {
            self.apply_edited(e, cx);
        }
    }

    /// Entry start when the caret is on a heading line itself.
    pub fn heading_line_at_caret(&mut self) -> Option<usize> {
        self.ensure_decorations();
        let dec = self.decorations.as_ref()?;
        let caret = self.buffer.cursor();
        dec.lines.iter().find_map(|l| match l.block {
            BlockClass::Heading { entry_start, .. }
                if caret >= l.src_start && caret <= l.src_end =>
            {
                Some(entry_start)
            }
            _ => None,
        })
    }

    pub fn cycle_todo_dir(&mut self, backward: bool, cx: &mut Context<Self>) {
        if !backward {
            self.cycle_todo_at_caret(cx);
            return;
        }
        let Some(start) = self.entry_start_at(self.buffer.cursor()) else {
            return;
        };
        let path = self
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("scratch.org"));
        let entries = orgpaper_core::model::parse_entries(&self.buffer.text, &path, &self.core_cfg);
        let Some(entry) = entries.iter().find(|e| e.start == start) else {
            return;
        };
        let seqs = CoreConfig::sequences_from_orgcst(
            self.document
                .as_ref()
                .map(|d| d.config().todo_sequences())
                .unwrap_or(&[]),
        );
        let all: Vec<String> = match &entry.todo {
            Some(kw) => match CoreConfig::sequence_of(&seqs, kw) {
                Some((_, seq)) => seq.all_keywords(),
                None => return,
            },
            None => match seqs.first() {
                Some(seq) => seq.all_keywords(),
                None => return,
            },
        };
        let prev: Option<String> = match &entry.todo {
            None => all.last().cloned(),
            Some(kw) => {
                let idx = all.iter().position(|k| k == kw).unwrap_or(0);
                if idx == 0 {
                    None
                } else {
                    Some(all[idx - 1].clone())
                }
            }
        };
        match orgpaper_core::ops::set_todo(
            &self.buffer.text,
            &path,
            &self.core_cfg,
            start,
            prev.as_deref(),
            self.service.now(),
        ) {
            Ok(e) => self.apply_edited(e, cx),
            Err(_) => {}
        }
    }

    /// Shift+Up/Down on a heading: cycle priority through the
    /// document's `#+PRIORITIES:` range (down = next, up = previous).
    pub fn cycle_priority(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(start) = self.entry_start_at(self.buffer.cursor()) else {
            return;
        };
        let path = self
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("scratch.org"));
        match orgpaper_core::ops::cycle_priority(
            &self.buffer.text,
            &path,
            &self.core_cfg,
            start,
            down,
        ) {
            Ok(e) => self.apply_edited(e, cx),
            Err(_) => {}
        }
    }

    pub fn entry_start_at(&mut self, offset: usize) -> Option<usize> {
        self.ensure_decorations();
        let dec = self.decorations.as_ref()?;
        let mut current: Option<usize> = None;
        for line in &dec.lines {
            if let BlockClass::Heading { entry_start, .. } = line.block {
                if entry_start <= offset {
                    current = Some(entry_start);
                }
            }
        }
        current
    }

    fn widget_action(&mut self, widget: &WidgetKind, shift: bool, cx: &mut Context<Self>) {
        // The `#+TBLFM:` button: same single recalculation path as the
        // keyboard/context-menu/M-x entry points, with its outcome
        // reported in the workspace echo area.
        if let WidgetKind::TableRecalc {
            table_start,
            line_start,
        } = widget
        {
            match self.recalc_table(
                *table_start,
                orgpaper_core::table::RecalcScope::FormulaLine(*line_start),
                cx,
            ) {
                Ok(out) => {
                    if !out.had_formulas {
                        self.echo("No formulas in this table", cx);
                    } else if !out.warnings.is_empty() {
                        let msg = out.warnings.join("; ");
                        self.echo_owned(msg, cx);
                    }
                }
                Err(e) => self.echo_owned(e, cx),
            }
            return;
        }
        if let WidgetKind::FootnoteJump { target } = widget {
            let t = (*target).min(self.buffer.text.len());
            let t = crate::buffer::clamp_boundary(&self.buffer.text, t);
            self.buffer.collapse(t);
            cx.notify();
            return;
        }
        let path = self
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        let now = self.service.now();
        let run = |text: &str, cfg: &CoreConfig| -> Option<orgpaper_core::ops::Edited> {
            match widget {
                WidgetKind::Checkbox { item_start } => {
                    // GUI click is binary: [ ] <-> [X] on the clicked
                    // item itself (parents may still become [-]);
                    // Shift+click toggles the partial state instead:
                    // [ ]/[X] -> [-] <-> [ ].
                    if shift {
                        orgpaper_core::ops::toggle_checkbox_partial(text, cfg, *item_start).ok()
                    } else {
                        orgpaper_core::ops::toggle_checkbox_binary(text, cfg, *item_start).ok()
                    }
                }
                WidgetKind::TodoBadge { entry_start } => {
                    orgpaper_core::ops::cycle_todo(text, &path, cfg, *entry_start, now).ok()
                }
                WidgetKind::Priority { entry_start } => {
                    // Same document-aware cycle as Shift+Up/Down,
                    // forward direction (wraps none -> highest).
                    orgpaper_core::ops::cycle_priority(text, &path, cfg, *entry_start, true).ok()
                }
                // Handled above, before this closure is built.
                WidgetKind::TableRecalc { .. } | WidgetKind::FootnoteJump { .. } => None,
            }
        };
        if let Some(e) = run(&self.buffer.text.clone(), &self.core_cfg) {
            self.arm_goggle();
            self.apply_edited(e, cx);
        }
    }

    pub fn toggle_fold_at_caret(&mut self, cx: &mut Context<Self>) -> bool {
        self.ensure_decorations();
        let Some(dec) = self.decorations.clone() else {
            return false;
        };
        let caret = self.buffer.cursor();
        match fold_key_on_caret_line(&dec.folds, &dec.lines, caret) {
            Some(key) => {
                self.toggle_fold_key(key, cx);
                true
            }
            None => false,
        }
    }

    /// Toggle one fold by key (fringe click, org-cycle).
    pub fn toggle_fold_key(&mut self, key: usize, cx: &mut Context<Self>) {
        if self.folds.contains(&key) {
            self.folds.remove(&key);
        } else {
            self.folds.insert(key);
            // Folding over the caret (chevron click with the caret
            // in the body) would strand it in hidden text: park it
            // at the header line's end, the visible chip boundary.
            self.ensure_decorations();
            if let Some(dec) = self.decorations.clone() {
                if let Some(f) = dec.folds.iter().find(|f| f.key == key) {
                    let caret = self.buffer.cursor();
                    if caret >= f.start && caret < f.end {
                        let at = dec
                            .lines
                            .iter()
                            .find(|l| l.src_start == key)
                            .map(|l| l.src_end)
                            .unwrap_or(key);
                        self.buffer.collapse(at);
                    }
                }
            }
        }
        self.shape_cache.clear();
        cx.notify();
    }

    /// Keep a forward-motion landing visible: snap out of any
    /// folded interval it falls into (see `snap_pos_forward`).
    fn snap_forward(&self, pos: usize) -> usize {
        let Some(dec) = &self.decorations else {
            return pos;
        };
        let intervals = merged_fold_intervals(&dec.folds, &self.folds);
        if intervals.is_empty() {
            return pos;
        }
        snap_pos_forward(pos, &intervals, &dec.lines)
    }

    /// Backward counterpart of `snap_forward` (header-line end).
    fn snap_backward(&self, pos: usize) -> usize {
        let Some(dec) = &self.decorations else {
            return pos;
        };
        let intervals = merged_fold_intervals(&dec.folds, &self.folds);
        if intervals.is_empty() {
            return pos;
        }
        snap_pos_backward(pos, &intervals, &dec.lines)
    }

    /// org-cycle: TAB toggles a fold only when the caret is on the
    /// fold's own header line — a heading line for subtrees, the
    /// `#+begin_…` line for blocks, the drawer opener for drawers.
    /// In a body (heading text, block body, drawer body) TAB does
    /// nothing here and is left free for other uses. Returns
    /// whether a fold toggled.
    pub fn org_cycle(&mut self, cx: &mut Context<Self>) -> bool {
        self.toggle_fold_at_caret(cx)
    }

    /// org-toggle-heading: the caret's line becomes a heading
    /// (`* ` prefix), or an existing heading loses its stars and
    /// becomes plain text. Single line only (a region toggle is not
    /// implemented). The caret keeps its column where possible.
    pub fn toggle_heading_at_caret(&mut self, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        let text = &self.buffer.text;
        let line_start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let line_end = text[caret..]
            .find('\n')
            .map(|i| caret + i)
            .unwrap_or(text.len());
        let line = text[line_start..line_end].to_string();
        let (new_line, caret_off) = toggle_heading_in_line(&line, caret - line_start);
        self.buffer
            .replace_range(line_start, line_end, &new_line, Group::New);
        self.buffer.collapse(line_start + caret_off);
        self.after_text_change(cx);
    }

    /// Org link range + raw target at the caret, if any.
    /// Returns (start, end, target-as-written before any description).
    /// The target comes from the link node's own `raw_link()`, so
    /// angle links lose their `<>` and bracket escapes are honored —
    /// slicing the raw text here used to misclassify `<https://…>`
    /// as a fuzzy heading.
    pub fn link_at_caret(&mut self) -> Option<(usize, usize, String)> {
        let caret = self.buffer.cursor();
        self.link_at_offset(caret)
    }

    /// Like [`Self::link_at_caret`] but for an arbitrary offset
    /// (ctrl+click hit-testing).
    pub fn link_at_offset(&mut self, offset: usize) -> Option<(usize, usize, String)> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        for link in doc.links() {
            let r = link.range();
            let (s, e) = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
            if offset >= s && offset <= e && e <= self.buffer.text.len() {
                return Some((s, e, link.raw_link()));
            }
        }
        None
    }

    /// Full link context at the caret: shape-aware classification,
    /// description text, and the document's `#+LINK:` abbreviations —
    /// everything follow-time resolution and capture need.
    pub fn link_context_at_caret(&mut self) -> Option<LinkContext> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        let caret = self.buffer.cursor();
        for link in doc.links() {
            let r = link.range();
            let (s, e) = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
            if caret >= s && caret <= e {
                let description = link.description().map(|d| doc.slice(d.range()).to_string());
                return Some(LinkContext {
                    start: s,
                    end: e,
                    raw_target: link.raw_link(),
                    description,
                    classified: link.classified(),
                    abbrevs: doc
                        .link_abbrevs()
                        .map(|a| (a.key().to_string(), a.template().to_string()))
                        .collect(),
                });
            }
        }
        None
    }

    /// Footnote jump target at the caret: a named reference jumps to
    /// its definition; on a definition label, to its first reference.
    pub fn footnote_target_at_caret(&mut self) -> Option<usize> {
        let caret = self.buffer.cursor();
        self.footnote_target_at_offset(caret)
    }

    pub fn footnote_target_at_offset(&mut self, offset: usize) -> Option<usize> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        for r in doc.footnote_references() {
            if r.shape() != orgcst::FootnoteShape::Named {
                continue;
            }
            let rr = r.range();
            let (s, e) = (u32::from(rr.start()) as usize, u32::from(rr.end()) as usize);
            if offset >= s && offset <= e {
                let label = r.label().map(|lr| doc.slice(lr).to_string())?;
                let foot = doc.footnote(&label);
                let def = foot.definition()?;
                let dr = def.range();
                return Some(u32::from(dr.start()) as usize);
            }
        }
        for d in doc.footnote_definitions() {
            // Only the [fn:label] header itself jumps back — RET
            // anywhere else in the definition body keeps editing.
            let Some(lr) = d.part_range(orgcst::FootnotePart::Label) else {
                continue;
            };
            let (s, e) = (u32::from(lr.start()) as usize, u32::from(lr.end()) as usize);
            if offset >= s && offset <= e {
                let label = d
                    .part_content_range(orgcst::FootnotePart::Label)
                    .map(|lr| doc.slice(lr).to_string())?;
                let foot = doc.footnote(&label);
                let first = foot.references().first()?;
                let rr = first.range();
                return Some(u32::from(rr.start()) as usize);
            }
        }
        None
    }

    /// Radio-link jump target at the caret: on an occurrence, its
    /// `<<<target>>>` definition; on the definition, its first
    /// occurrence. This is what Emacs `org-open-at-point` does.
    pub fn radio_target_at_caret(&mut self) -> Option<usize> {
        let caret = self.buffer.cursor();
        self.radio_target_at_offset(caret)
    }

    pub fn radio_target_at_offset(&mut self, offset: usize) -> Option<usize> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        for occ in doc.radio_links() {
            let r = occ.range();
            let (s, e) = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
            if offset >= s && offset <= e {
                let dr = occ.target().range();
                return Some(u32::from(dr.start()) as usize);
            }
        }
        for def in doc.radio_targets() {
            let dr = def.range();
            let (s, e) = (u32::from(dr.start()) as usize, u32::from(dr.end()) as usize);
            if offset >= s && offset <= e {
                return doc
                    .radio_links()
                    .iter()
                    .find(|o| o.target().key_range() == def.key_range())
                    .map(|o| u32::from(o.range().start()) as usize);
            }
        }
        None
    }

    fn entry_at_caret_entry(&self) -> Option<orgpaper_core::model::Entry> {
        let path = self
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("scratch.org"));
        let entries = orgpaper_core::model::parse_entries(&self.buffer.text, &path, &self.core_cfg);
        let caret = self.buffer.cursor();
        entries
            .into_iter()
            .rev()
            .find(|e| e.start <= caret && caret < e.subtree_end.max(e.start + 1))
            .or_else(|| {
                // Caret exactly at subtree_end (last line without newline).
                let path2 = self
                    .buffer
                    .path
                    .clone()
                    .unwrap_or_else(|| std::path::PathBuf::from("scratch.org"));
                orgpaper_core::model::parse_entries(&self.buffer.text, &path2, &self.core_cfg)
                    .into_iter()
                    .rev()
                    .find(|e| e.start <= caret)
            })
    }

    /// Insert an empty heading above the heading at the caret.
    pub fn insert_heading_above(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.entry_at_caret_entry() else {
            return;
        };
        // Only when the caret is on the heading line itself.
        let caret = self.buffer.cursor();
        if caret > entry.heading_end {
            return;
        }
        let stars = "*".repeat(entry.level.max(1));
        let insert = format!("{stars} \n");
        self.buffer
            .replace_range(entry.start, entry.start, &insert, Group::New);
        self.buffer.collapse(entry.start + stars.len() + 1);
        self.after_text_change(cx);
    }

    /// Insert a subheading right after the heading line at the caret.
    pub fn insert_subheading_at_caret(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.entry_at_caret_entry() else {
            return;
        };
        let caret = self.buffer.cursor();
        if caret > entry.heading_end {
            return;
        }
        let stars = "*".repeat(entry.level + 1);
        let at = entry.heading_end.min(self.buffer.text.len());
        let insert = format!("\n{stars} ");
        self.buffer.replace_range(at, at, &insert, Group::New);
        self.buffer.collapse(at + 1 + stars.len() + 1);
        self.after_text_change(cx);
    }

    fn apply_subtree_text(
        &mut self,
        entry_start: usize,
        entry_end: usize,
        new_sub: String,
        cx: &mut Context<Self>,
    ) {
        let mut full = String::with_capacity(
            self.buffer.text.len() + new_sub.len().saturating_sub(entry_end - entry_start),
        );
        full.push_str(&self.buffer.text[..entry_start]);
        full.push_str(&new_sub);
        full.push_str(&self.buffer.text[entry_end..]);
        let edited = orgpaper_core::ops::Edited::from_texts(&self.buffer.text.clone(), full);
        self.apply_edited(edited, cx);
    }

    /// org-promote-subtree (delta=-1) / org-demote-subtree (+1):
    /// relevels the whole subtree at point, like Emacs.
    pub fn promote_demote_subtree(&mut self, delta: i32, cx: &mut Context<Self>) {
        let Some(entry) = self.entry_at_caret_entry() else {
            return;
        };
        let new_level = entry.level as i32 + delta;
        if new_level < 1 {
            return;
        }
        let subtree = self.buffer.text[entry.start..entry.subtree_end].to_string();
        match orgpaper_core::ops::relevel_text(&subtree, &self.core_cfg, new_level as usize) {
            Ok(new_sub) => {
                let (s, e) = (entry.start, entry.subtree_end);
                self.apply_subtree_text(s, e, new_sub, cx);
            }
            Err(_) => {}
        }
    }

    /// org-move-subtree-up / -down: swap with the previous/next
    /// sibling heading of the same level (whole subtrees move).
    pub fn move_subtree(&mut self, down: bool, cx: &mut Context<Self>) {
        let path = self
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("scratch.org"));
        let entries = orgpaper_core::model::parse_entries(&self.buffer.text, &path, &self.core_cfg);
        let caret = self.buffer.cursor();
        let Some(idx) = entries
            .iter()
            .position(|e| e.start <= caret && caret < e.subtree_end.max(e.start + 1))
            .or_else(|| entries.iter().rposition(|e| e.start <= caret))
        else {
            return;
        };
        let entry = &entries[idx];
        let level = entry.level;
        let other_idx = if down {
            entries[idx + 1..]
                .iter()
                .position(|e| e.level == level)
                .map(|i| idx + 1 + i)
        } else {
            entries[..idx].iter().rposition(|e| e.level == level)
        };
        let Some(other_idx) = other_idx else {
            return; // first/last sibling: Emacs errors; we stay put.
        };
        let (a, b) = if down {
            (entries[idx].clone(), entries[other_idx].clone())
        } else {
            (entries[other_idx].clone(), entries[idx].clone())
        };
        // a = earlier sibling, b = later sibling; swap spans.
        let text = &self.buffer.text;
        let mut full = String::new();
        full.push_str(&text[..a.start]);
        full.push_str(&text[b.start..b.subtree_end]);
        full.push_str(&text[a.subtree_end..b.start]);
        full.push_str(&text[a.start..a.subtree_end]);
        full.push_str(&text[b.subtree_end..]);
        let edited = orgpaper_core::ops::Edited::from_texts(text, full);
        // Keep the caret inside the moved subtree (shift by span delta).
        let caret = self.buffer.cursor();
        let (s, e) = (entry.start, entry.subtree_end);
        let new_caret = if down {
            let other = &entries[other_idx];
            caret + (other.subtree_end - other.start)
        } else {
            let other = &entries[other_idx];
            caret.saturating_sub(other.subtree_end - other.start)
        };
        let _ = (s, e);
        self.apply_edited(edited, cx);
        self.buffer.collapse(new_caret.min(self.buffer.text.len()));
        self.shape_cache.clear();
        cx.notify();
    }

    /// org-footnote-new (simple form): insert `[fn:1]` at point and
    /// its definition at the end of the buffer, caret in the definition.
    pub fn insert_footnote(&mut self, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        self.buffer
            .replace_range(caret, caret, "[fn:1] ", Group::New);
        let mut tail = String::new();
        if !self.buffer.text.ends_with('\n') {
            tail.push('\n');
        }
        tail.push_str("\n[fn:1] ");
        let at = self.buffer.text.len();
        self.buffer.replace_range(at, at, &tail, Group::New);
        self.buffer.collapse(self.buffer.text.len());
        self.after_text_change(cx);
    }

    // -- movement ---------------------------------------------------------------

    fn move_left(&mut self, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.yank_span = None;
        self.ensure_decorations();
        if self.buffer.anchor != self.buffer.head {
            let (s, _) = self.buffer.selection_range();
            let s = self.snap_backward(s);
            self.buffer.collapse(s);
        } else {
            let prev = prev_grapheme_boundary(&self.buffer.text, self.buffer.head);
            let prev = self.snap_backward(prev);
            self.buffer.collapse(prev);
        }
        cx.notify();
    }

    fn move_right(&mut self, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.yank_span = None;
        self.ensure_decorations();
        if self.buffer.anchor != self.buffer.head {
            let (_, e) = self.buffer.selection_range();
            let e = self.snap_forward(e);
            self.buffer.collapse(e);
        } else {
            let next = next_grapheme_boundary(&self.buffer.text, self.buffer.head);
            // Step out of a folded range instead of into its hidden
            // text: from the header end Right lands on the first
            // visible line after the fold.
            let next = self.snap_forward(next);
            self.buffer.collapse(next);
        }
        cx.notify();
    }

    fn select_left(&mut self, cx: &mut Context<Self>) {
        self.ensure_decorations();
        let prev = prev_grapheme_boundary(&self.buffer.text, self.buffer.head);
        self.buffer.head = self.snap_backward(prev);
        cx.notify();
    }

    fn select_right(&mut self, cx: &mut Context<Self>) {
        self.ensure_decorations();
        let next = next_grapheme_boundary(&self.buffer.text, self.buffer.head);
        self.buffer.head = self.snap_forward(next);
        cx.notify();
    }

    /// Visual `(x, y)` of the caret inside a table widget: the cell
    /// containing it (or the nearest cell boundary for pipe offsets),
    /// in content coordinates.
    fn table_visual_pos(
        &self,
        cache: &LayoutCache,
        table_start: usize,
        caret: usize,
        window: &mut Window,
    ) -> Option<(f32, f32)> {
        let cell = cache
            .cells
            .iter()
            .filter(|c| c.table_start == table_start)
            .min_by_key(|c| {
                if caret >= c.cell_src_start && caret <= c.cell_src_end {
                    0
                } else if caret < c.cell_src_start {
                    c.cell_src_start - caret
                } else {
                    caret - c.cell_src_end
                }
            })?;
        let raw = &self.buffer.text[cell.cell_src_start..cell.cell_src_end];
        let run = TextRun {
            len: raw.len(),
            font: font(crate::theme::DOC_FONT, FontWeight::NORMAL),
            color: self.theme.ink,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window.text_system().shape_line(
            SharedString::from(raw.to_string()),
            px(14.5),
            &[run],
            None,
        );
        let local = caret.clamp(cell.cell_src_start, cell.cell_src_end) - cell.cell_src_start;
        let x = cell.x + 8.0 + f32::from(shaped.x_for_index(local.min(raw.len())));
        Some((x, cell.y + 7.0))
    }

    fn move_vertical(
        &mut self,
        dir: i32,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.yank_span = None;
        self.ensure_decorations();
        let caret = self.buffer.cursor();
        let Some(cache) = self.last_layout.clone() else {
            return;
        };
        // Current visual position (content coordinates).
        let mut cur_pos: Option<(f32, f32, f32)> = None; // (x, y, line_height)
        // Last visible entry entirely before the caret: the seed
        // for recovering when the caret sits inside folded text
        // (no entry contains it, so Up/Down used to dead-end).
        let mut prev_pos: Option<(f32, f32, f32)> = None;
        for (ei, entry) in cache.entries.iter().enumerate() {
            let top = cache.y_tops[ei];
            match entry {
                LayoutEntry::Text(t) if caret >= t.src_start && caret <= t.src_end => {
                    let (_row, x, y_local) = t.position_for_src(caret);
                    let (x, y) = (x, top + y_local);
                    cur_pos = Some((x, y, t.line_height));
                    break;
                }
                LayoutEntry::Text(t2) => {
                    if t2.src_end < caret {
                        let (_row, x, y_local) = t2.position_for_src(t2.src_end);
                        prev_pos = Some((x, top + y_local, t2.line_height));
                    }
                    continue;
                }
                LayoutEntry::Table(tv) => {
                    let (s0, mut e0) = entry.src_range();
                    // Exclude the trailing newline after the last row:
                    // the line below the table is not inside it.
                    if e0 > s0 && self.buffer.text.as_bytes().get(e0 - 1) == Some(&b'\n') {
                        e0 -= 1;
                    }
                    if caret >= s0 && caret <= e0 {
                        cur_pos = self
                            .table_visual_pos(&cache, tv.table_start, caret, window)
                            .map(|(x, y)| (x, y, 30.0))
                            .or(Some((0.0, top + 14.0, 28.0)));
                        break;
                    } else if caret > e0 {
                        prev_pos = Some((0.0, top + 14.0, 28.0));
                    }
                }
                LayoutEntry::Image { .. } => {
                    let (s0, e0) = entry.src_range();
                    if caret >= s0 && caret <= e0 {
                        cur_pos = Some((0.0, top + 14.0, 28.0));
                        break;
                    } else if caret > e0 {
                        prev_pos = Some((0.0, top + 14.0, 28.0));
                    }
                }
            }
        }
        // Caret inside folded text matches no entry: seed from the
        // nearest preceding visible entry so vertical motion
        // still moves (down lands past the fold, up above it).
        let Some((cur_x, y, step)) = cur_pos.or(prev_pos) else {
            return;
        };
        let x = self.goal_x.unwrap_or(cur_x);
        self.goal_x = Some(x);
        let target_y = y + dir as f32 * step;
        // Hard clamps: above the first line -> buffer start; below the
        // last line -> buffer end.
        let first_top = cache.y_tops.first().copied().unwrap_or(0.0);
        let last_bottom = cache
            .entries
            .last()
            .map(|e| cache.y_tops.last().copied().unwrap_or(0.0) + e.height(28.0))
            .unwrap_or(0.0);
        if target_y < first_top {
            let off = 0usize;
            if extend {
                self.buffer.set_head(off);
            } else {
                self.buffer.collapse(off);
            }
            cx.notify();
            return;
        }
        if target_y >= last_bottom {
            // End of the last *visible* entry, snapped out of any
            // trailing fold (raw buffer end may be folded away).
            let last_end = cache.entries.last().map(|e| e.src_range().1).unwrap_or(0);
            let off = self.snap_forward(crate::buffer::clamp_boundary(&self.buffer.text, last_end));
            if extend {
                self.buffer.set_head(off);
            } else {
                self.buffer.collapse(off);
            }
            cx.notify();
            return;
        }
        // Find target entry by y (clamped to first/last).
        let mut target_entry = cache.entries.len().saturating_sub(1);
        for (ei, entry) in cache.entries.iter().enumerate() {
            let top = cache.y_tops[ei];
            if target_y >= top && target_y < top + entry.height(28.0) {
                target_entry = ei;
                break;
            }
            if top > target_y {
                target_entry = ei.saturating_sub(1);
                break;
            }
        }
        let top = cache.y_tops.get(target_entry).copied().unwrap_or(0.0);
        let mut entered_nav: Option<TableNav> = None;
        let new_offset = match cache.entries.get(target_entry) {
            Some(LayoutEntry::Text(t)) => t.src_for_position(x, (target_y - top).max(0.0)),
            Some(LayoutEntry::Table(tv)) => {
                // Land in the cell nearest the goal point (entering the
                // widget from the line above/below), preserving the
                // intra-cell offset when possible.
                let mut chosen: Option<(usize, usize, f32, f32, f32, (usize, usize))> = None;
                let mut best = f32::MAX;
                for c in cache
                    .cells
                    .iter()
                    .filter(|c| c.table_start == tv.table_start)
                {
                    let dy = if target_y < c.y {
                        c.y - target_y
                    } else if target_y >= c.y + c.h {
                        target_y - (c.y + c.h)
                    } else {
                        0.0
                    };
                    let dx = if x < c.x {
                        c.x - x
                    } else if x >= c.x + c.w {
                        x - (c.x + c.w)
                    } else {
                        0.0
                    };
                    let score = dy * 1000.0 + dx;
                    if score < best {
                        best = score;
                        chosen = Some((
                            c.addr_row,
                            c.col,
                            c.x,
                            c.y,
                            c.w,
                            (c.cell_src_start, c.cell_src_end),
                        ));
                    }
                }
                match chosen {
                    Some((row, col, cx0, _cy0, _cw, (crs, cre))) => {
                        let raw = &self.buffer.text[crs..cre];
                        let run = TextRun {
                            len: raw.len(),
                            font: font(crate::theme::DOC_FONT, FontWeight::NORMAL),
                            color: self.theme.ink,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped = window.text_system().shape_line(
                            SharedString::from(raw.to_string()),
                            px(14.5),
                            &[run],
                            None,
                        );
                        let local_x = (x - cx0 - 8.0).max(0.0);
                        let local = shaped.closest_index_for_x(px(local_x)).min(cre - crs);
                        entered_nav = Some(TableNav {
                            table_start: tv.table_start,
                            row,
                            col,
                        });
                        crs + local
                    }
                    None => tv.grid.rows.first().map(|r| r.range.0).unwrap_or(caret),
                }
            }
            Some(entry) => entry.src_range().0,
            None => caret,
        };
        if extend {
            self.buffer.set_head(new_offset);
        } else {
            self.buffer.collapse(new_offset);
            if let Some(nav) = entered_nav {
                if !self.source_mode {
                    self.table_nav = Some(nav);
                }
            }
        }
        cx.notify();
    }

    fn scroll_by_lines(&mut self, lines: i32, cx: &mut Context<Self>) {
        self.scroll_y = (self.scroll_y + lines as f32 * 40.0).max(0.0);
        cx.notify();
    }

    // -- actions ----------------------------------------------------------------

    /// Backspace at the very start of a cell's text: cross into the
    /// previous cell (like Left) instead of eating the raw spaces/
    /// pipe before it. At the first cell there is nothing to delete
    /// (the keypress is consumed as a no-op). Live mode only, and
    /// only with no active selection (a selection deletes normally).
    fn backspace_at_cell_start(&mut self, cx: &mut Context<Self>) -> bool {
        if self.source_mode || self.buffer.anchor != self.buffer.head {
            return false;
        }
        let Some((ts, row, col, (rs, _re))) = self.table_cell_at_caret() else {
            return false;
        };
        if self.buffer.cursor() != rs {
            return false;
        }
        if let Some((prow, pcol)) = self.table_neighbor(ts, row, col, false) {
            if let Some((_, pre)) = self.table_cell_raw(ts, prow, pcol) {
                self.buffer.collapse(pre);
                self.table_nav = Some(TableNav {
                    table_start: ts,
                    row: prow,
                    col: pcol,
                });
                cx.notify();
            }
        }
        true
    }

    /// Delete at the very end of a cell's text: cross into the next
    /// cell (like Right) instead of eating the raw pipe after it.
    fn delete_at_cell_end(&mut self, cx: &mut Context<Self>) -> bool {
        if self.source_mode || self.buffer.anchor != self.buffer.head {
            return false;
        }
        let Some((ts, row, col, (_rs, re))) = self.table_cell_at_caret() else {
            return false;
        };
        if self.buffer.cursor() != re {
            return false;
        }
        if let Some((nrow, ncol)) = self.table_neighbor(ts, row, col, true) {
            if let Some((nrs, _)) = self.table_cell_raw(ts, nrow, ncol) {
                self.buffer.collapse(nrs);
                self.table_nav = Some(TableNav {
                    table_start: ts,
                    row: nrow,
                    col: ncol,
                });
                cx.notify();
            }
        }
        true
    }

    fn on_backspace(&mut self, _: &EditorBackspace, _w: &mut Window, cx: &mut Context<Self>) {
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        if self.backspace_at_cell_start(cx) {
            return;
        }
        self.arm_goggle();
        self.buffer.backspace();
        self.after_text_change(cx);
    }

    fn on_delete(&mut self, _: &EditorDelete, _w: &mut Window, cx: &mut Context<Self>) {
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        if self.delete_at_cell_end(cx) {
            return;
        }
        self.arm_goggle();
        self.buffer.delete_forward();
        self.after_text_change(cx);
    }

    /// Ctrl+Backspace: delete the word before the caret (the
    /// selection, when there is one). Kill-ring semantics match
    /// M-Backspace (`kill_word`).
    fn on_backspace_word(
        &mut self,
        _: &EditorBackspaceWord,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.yank_span = None;
        self.mark_mode = false;
        if self.buffer.anchor != self.buffer.head && self.buffer.delete_selection(Group::New) {
            self.last_was_kill = false;
            self.after_text_change(cx);
            return;
        }
        self.kill_word(false, cx);
    }

    /// Ctrl+Delete: delete the word after the caret.
    fn on_delete_word(&mut self, _: &EditorDeleteWord, _w: &mut Window, cx: &mut Context<Self>) {
        self.yank_span = None;
        self.mark_mode = false;
        if self.buffer.anchor != self.buffer.head && self.buffer.delete_selection(Group::New) {
            self.last_was_kill = false;
            self.after_text_change(cx);
            return;
        }
        self.kill_word(true, cx);
    }

    /// Ctrl+Shift+Backspace/Delete: clear the whole logical line,
    /// leaving an empty line behind (the newline itself stays, so
    /// the following line is untouched) with the caret on it. In a
    /// live table cell only the cell content is cleared.
    fn on_kill_whole_line(
        &mut self,
        _: &EditorKillWholeLine,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.yank_span = None;
        if !self.source_mode
            && let Some((rs, re)) = self.table_cell_at_caret().map(|(_, _, _, range)| range)
            && rs < re
        {
            self.kill_range(rs, re, cx);
            return;
        }
        let caret = self.buffer.cursor();
        let line_start = self.buffer.text[..caret]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let line_end = self.buffer.text[caret..]
            .find('\n')
            .map(|i| caret + i)
            .unwrap_or(self.buffer.text.len());
        if line_start < line_end {
            self.kill_range(line_start, line_end, cx);
        } else {
            self.buffer.collapse(line_start);
            self.mark_mode = false;
            cx.notify();
        }
    }

    fn on_word_left(&mut self, _: &EditorWordLeft, _w: &mut Window, cx: &mut Context<Self>) {
        self.move_word_extend(false, false, cx);
    }

    fn on_word_right(&mut self, _: &EditorWordRight, _w: &mut Window, cx: &mut Context<Self>) {
        self.move_word_extend(true, false, cx);
    }

    fn on_select_word_left(
        &mut self,
        _: &EditorSelectWordLeft,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_extend(false, true, cx);
    }

    fn on_select_word_right(
        &mut self,
        _: &EditorSelectWordRight,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_word_extend(true, true, cx);
    }

    fn on_prev_paragraph(
        &mut self,
        _: &EditorPrevParagraph,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_paragraph(false, false, cx);
    }

    fn on_next_paragraph(
        &mut self,
        _: &EditorNextParagraph,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_paragraph(true, false, cx);
    }

    fn on_select_prev_paragraph(
        &mut self,
        _: &EditorSelectPrevParagraph,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_paragraph(false, true, cx);
    }

    fn on_select_next_paragraph(
        &mut self,
        _: &EditorSelectNextParagraph,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_paragraph(true, true, cx);
    }

    fn on_left(&mut self, _: &EditorLeft, _w: &mut Window, cx: &mut Context<Self>) {
        if self.mark_mode {
            self.yank_span = None;
            self.select_left(cx);
            return;
        }
        // An active selection (e.g. cell content selected by Tab)
        // collapses to its start first, like plain text.
        if self.buffer.anchor != self.buffer.head {
            self.move_left(cx);
            return;
        }
        // At the very start of a cell's text, Left crosses into the
        // previous cell (Word/Excel behavior); at the first cell
        // it leaves the widget to the end of the previous line.
        // (Source mode: plain text movement, no cell crossing.)
        let cell_at = if self.source_mode {
            None
        } else {
            self.table_cell_at_caret()
        };
        if let Some((ts, row, col, (rs, _re))) = cell_at {
            if self.buffer.cursor() == rs {
                if let Some((prow, pcol)) = self.table_neighbor(ts, row, col, false) {
                    if let Some((_, pre)) = self.table_cell_raw(ts, prow, pcol) {
                        self.buffer.collapse(pre);
                        self.table_nav = Some(TableNav {
                            table_start: ts,
                            row: prow,
                            col: pcol,
                        });
                        cx.notify();
                        return;
                    }
                }
                let off = if ts > 0 && self.buffer.text.as_bytes().get(ts - 1) == Some(&b'\n') {
                    ts - 1
                } else {
                    ts
                };
                self.table_nav = None;
                self.buffer.collapse(off);
                cx.notify();
                return;
            }
        }
        if self.enter_table_step(false, cx) {
            return;
        }
        self.move_left(cx);
    }

    fn on_right(&mut self, _: &EditorRight, _w: &mut Window, cx: &mut Context<Self>) {
        if self.mark_mode {
            self.yank_span = None;
            self.select_right(cx);
            return;
        }
        // An active selection collapses to its end first (plain
        // text semantics), instead of crossing out of the cell.
        if self.buffer.anchor != self.buffer.head {
            self.move_right(cx);
            return;
        }
        let cell_at = if self.source_mode {
            None
        } else {
            self.table_cell_at_caret()
        };
        if let Some((ts, row, col, (_rs, re))) = cell_at {
            if self.buffer.cursor() == re {
                if let Some((nrow, ncol)) = self.table_neighbor(ts, row, col, true) {
                    if let Some((nrs, _)) = self.table_cell_raw(ts, nrow, ncol) {
                        self.buffer.collapse(nrs);
                        self.table_nav = Some(TableNav {
                            table_start: ts,
                            row: nrow,
                            col: ncol,
                        });
                        cx.notify();
                        return;
                    }
                }
                // At the last cell's end: leave to the next line start.
                let off = self.buffer.text[re..]
                    .find('\n')
                    .map(|i| re + i + 1)
                    .unwrap_or(self.buffer.text.len());
                self.table_nav = None;
                self.buffer.collapse(off);
                cx.notify();
                return;
            }
        }
        if self.enter_table_step(true, cx) {
            return;
        }
        self.move_right(cx);
    }

    fn on_up(&mut self, _: &EditorUp, w: &mut Window, cx: &mut Context<Self>) {
        if self.mark_mode {
            self.yank_span = None;
            self.move_vertical(-1, true, w, cx);
            return;
        }
        if self.buffer.anchor == self.buffer.head && self.table_vertical(-1, cx) {
            return;
        }
        if self.buffer.cursor() == 0 {
            self.echo("Beginning of buffer", cx);
            cx.notify();
            return;
        }
        self.move_vertical(-1, false, w, cx);
    }

    /// If the table is the last thing in the buffer (no following
    /// line), append an empty line below it and put the caret there.
    /// Returns `false` when a following line already exists.
    fn create_line_below_table(&mut self, table_start: usize, cx: &mut Context<Self>) -> bool {
        let Some((_, last_end)) = self.table_bounds(table_start) else {
            return false;
        };
        if last_end != self.buffer.text.len() {
            return false;
        }
        self.buffer
            .replace_range(last_end, last_end, "\n", Group::New);
        self.buffer.collapse(last_end + 1);
        self.table_nav = None;
        self.after_text_change(cx);
        true
    }

    /// Symmetric to `create_line_below_table`: when the table is the
    /// first thing in the buffer (no line above it), insert an
    /// empty line above it and put the caret there, so Up can
    /// always leave the table upwards without source mode.
    /// Returns `false` when a line above already exists.
    fn create_line_above_table(&mut self, table_start: usize, cx: &mut Context<Self>) -> bool {
        if table_start != 0 {
            return false;
        }
        self.buffer.replace_range(0, 0, "\n", Group::New);
        self.buffer.collapse(0);
        self.table_nav = None;
        self.after_text_change(cx);
        true
    }

    /// Hover zone of a table at a mouse position (content coords):
    /// outer left/right/bottom edges and header separator segments.
    fn table_hover_at(&self, pos: Point<Pixels>) -> Option<(usize, TableHover)> {
        let cache = self.last_layout.as_ref()?;
        let rel_x = f32::from(pos.x - cache.bounds.left()) - cache.content_x;
        let rel_y = f32::from(pos.y - cache.bounds.top()) + self.scroll_y;
        for (ei, entry) in cache.entries.iter().enumerate() {
            let LayoutEntry::Table(tv) = entry else {
                continue;
            };
            let top = cache.y_tops[ei];
            let w: f32 = tv.col_widths.iter().sum();
            let paint_h: f32 = tv.row_heights.iter().sum();
            let bottom = top + paint_h;
            if rel_y < top - 2.0 || rel_y > bottom + 2.0 || rel_x < -10.0 || rel_x > w + 10.0 {
                continue;
            }
            // Horizontal lines first: rule bands hover whole-width;
            // boundaries between data rows hover on the separator.
            let mut acc = top;
            for (ri, row) in tv.grid.rows.iter().enumerate() {
                let rh = tv.row_heights.get(ri).copied().unwrap_or(30.0);
                if row.rule && rel_y >= acc && rel_y < acc + rh {
                    return Some((tv.table_start, TableHover::RuleBand(ri)));
                }
                acc += rh;
                let next_is_rule = tv.grid.rows.get(ri + 1).map(|r| r.rule).unwrap_or(false);
                if !row.rule
                    && ri + 1 < tv.grid.rows.len()
                    && !next_is_rule
                    && (rel_y - acc).abs() <= 3.0
                {
                    return Some((tv.table_start, TableHover::RowBoundary(ri)));
                }
            }
            if rel_x < 8.0 {
                return Some((tv.table_start, TableHover::Left));
            }
            if rel_x > w - 8.0 {
                return Some((tv.table_start, TableHover::Right));
            }
            if rel_y < top + 8.0 {
                return Some((tv.table_start, TableHover::Top));
            }
            if rel_y > bottom - 6.0 {
                return Some((tv.table_start, TableHover::Bottom));
            }
        }
        None
    }

    /// Click below a table that ends the buffer: create the line
    /// after the table (when missing) and place the caret there.
    fn table_below_click(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let Some(cache) = self.last_layout.clone() else {
            return false;
        };
        let rel_x = f32::from(pos.x - cache.bounds.left()) - cache.content_x;
        let rel_y = f32::from(pos.y - cache.bounds.top()) + self.scroll_y;
        let Some((ei, entry)) = cache.entries.iter().enumerate().last() else {
            return false;
        };
        let LayoutEntry::Table(tv) = entry else {
            return false;
        };
        let bottom = cache.y_tops[ei] + tv.row_heights.iter().sum::<f32>();
        let w: f32 = tv.col_widths.iter().sum();
        if rel_y > bottom + 2.0 && rel_y < bottom + 56.0 && rel_x >= -12.0 && rel_x <= w + 12.0 {
            let ts = tv.table_start;
            return self.create_line_below_table(ts, cx);
        }
        false
    }

    fn apply_table_text(&mut self, new_text: String, cx: &mut Context<Self>) {
        let edited = orgpaper_core::ops::Edited::from_texts(&self.buffer.text.clone(), new_text);
        self.apply_edited(edited, cx);
    }

    fn table_edge_action(&mut self, ts: usize, hover: TableHover, cx: &mut Context<Self>) {
        let text = self.buffer.text.clone();
        let cfg = self.core_cfg.clone();
        let res = match hover {
            TableHover::Left => orgpaper_core::table::insert_column(&text, &cfg, ts, 0),
            TableHover::Right => {
                let cols = self.table_grid(ts).map(|g| g.cols).unwrap_or(0);
                orgpaper_core::table::insert_column(&text, &cfg, ts, cols)
            }
            TableHover::Bottom => {
                let (cols, last_row) = match self.table_grid(ts) {
                    Some(g) => (
                        g.cols,
                        g.rows.iter().filter(|r| !r.rule).last().map(|r| r.addr_row),
                    ),
                    None => (0, None),
                };
                orgpaper_core::table::insert_row(
                    &text,
                    &cfg,
                    ts,
                    last_row,
                    vec![String::new(); cols],
                )
            }
            TableHover::Top => {
                // New row above the title (header) row.
                let cols = self.table_grid(ts).map(|g| g.cols).unwrap_or(0);
                orgpaper_core::table::insert_row(&text, &cfg, ts, None, vec![String::new(); cols])
            }
            TableHover::RuleBand(ri) => {
                // Clicking a rule line removes it (GUI keeps a thin
                // separator there).
                let addr = self
                    .table_grid(ts)
                    .and_then(|g| g.rows.get(ri).map(|r| r.addr_row));
                match addr {
                    Some(a) => orgpaper_core::table::delete_row(&text, &cfg, ts, a),
                    None => return,
                }
            }
            TableHover::RowBoundary(ri) => {
                // Clicking a thin boundary inserts a rule row there.
                let addr = self
                    .table_grid(ts)
                    .and_then(|g| g.rows.get(ri).map(|r| r.addr_row));
                match addr {
                    Some(a) => orgpaper_core::table::insert_rule_row(&text, &cfg, ts, a),
                    None => return,
                }
            }
        };
        match res {
            // No align pass: the source stays compact (the widget
            // renders aligned widths regardless of raw padding).
            Ok(edited) => self.apply_table_text(edited.text, cx),
            Err(_) => {}
        }
    }

    /// Styled visible segments + text of one cell (markup markers
    /// and cookie tokens removed, as painted).
    fn styled_cell(
        &self,
        ts: usize,
        row: usize,
        col: usize,
        range: (usize, usize),
    ) -> Option<(Vec<CellSeg>, String)> {
        let (rs, re) = range;
        let cell_text = self
            .table_grid(ts)
            .and_then(|g| {
                g.rows
                    .iter()
                    .find(|r| r.addr_row == row)
                    .and_then(|r| r.cells.get(col).cloned())
            })
            .unwrap_or_else(|| self.buffer.text[rs..re].trim().to_string());
        let markups = match self.document.as_deref() {
            Some(doc) => table_markup_spans(doc, &self.buffer.text),
            None => Vec::new(),
        };
        let links = match self.document.as_deref() {
            Some(doc) => table_link_spans(doc, &self.buffer.text),
            None => Vec::new(),
        };
        let (segs, _) =
            cell_styled_segments(&self.buffer.text, Some(range), &cell_text, &markups, &links);
        let visible: String = segs.iter().map(|s| s.text.as_str()).collect();
        Some((segs, visible))
    }

    /// Wrap cap (in display chars) of one column from the last
    /// painted layout; `usize::MAX` (single line) before any paint.
    fn table_col_cap(&self, ts: usize, col: usize) -> usize {
        if let Some(cache) = self.last_layout.as_ref() {
            for entry in &cache.entries {
                if let LayoutEntry::Table(tv) = entry {
                    if tv.table_start == ts {
                        return tv.col_cap_chars(col);
                    }
                }
            }
        }
        usize::MAX
    }

    /// Up/Down inside a table cell (Word-like): move by visual
    /// lines within a wrapped cell first; at the cell's top/bottom
    /// visual line move to the cell above/below in the same column
    /// (preserving the whole-cell visible offset, clamped). At the
    /// table edge, leave to the line above/below — creating that
    /// line first when the table touches the buffer edge — so the
    /// table can always be exited by keyboard, no source mode
    /// needed.
    fn table_vertical(&mut self, dir: i32, cx: &mut Context<Self>) -> bool {
        if self.source_mode {
            return false;
        }
        let Some((ts, row, col, (rs, re))) = self.table_cell_at_caret() else {
            return false;
        };
        let rows = self.table_data_rows(ts);
        let Some(idx) = rows.iter().position(|(r, _)| *r == row) else {
            return false;
        };
        let Some((segs, visible)) = self.styled_cell(ts, row, col, (rs, re)) else {
            return false;
        };
        let caret = self.buffer.cursor();
        let voff = src_to_cell_visible(&segs, caret).min(visible.len());
        let ranges = wrap_cell_ranges(&visible, self.table_col_cap(ts, col));
        if let Some(target_voff) = vertical_visual_target(&ranges, voff, dir) {
            let off = cell_visible_to_src(&segs, target_voff).clamp(rs, re);
            self.buffer.collapse(off);
            self.table_nav = Some(TableNav {
                table_start: ts,
                row,
                col,
            });
            cx.notify();
            return true;
        }
        let target_idx = idx as i32 + dir;
        if target_idx < 0 {
            // First row: leave upwards to the line above the table.
            if self.create_line_above_table(ts, cx) {
                return true;
            }
            let text = self.buffer.text.clone();
            let prev_end = if ts > 0 && text.as_bytes()[ts - 1] == b'\n' {
                ts - 1
            } else {
                ts
            };
            let prev_start = text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let raw_off = prev_start + voff.min(prev_end - prev_start);
            let off = crate::buffer::clamp_boundary(&text, raw_off);
            self.table_nav = None;
            self.buffer.collapse(off);
            cx.notify();
            return true;
        }
        if target_idx as usize >= rows.len() {
            // Last row: leave downwards (creating the line below at
            // EOF when the table ends the buffer).
            if self.create_line_below_table(ts, cx) {
                return true;
            }
            let Some((_, last_end)) = self.table_bounds(ts) else {
                return false;
            };
            let text = self.buffer.text.clone();
            let line_start = if last_end < text.len() && text.as_bytes()[last_end] == b'\n' {
                last_end + 1
            } else {
                last_end
            };
            let line_end = text[line_start..]
                .find('\n')
                .map(|i| line_start + i)
                .unwrap_or(text.len());
            let raw_off = line_start + voff.min(line_end - line_start);
            let off = crate::buffer::clamp_boundary(&text, raw_off);
            self.table_nav = None;
            self.buffer.collapse(off);
            cx.notify();
            return true;
        }
        let (trow, _) = rows[target_idx as usize];
        let Some((trs, tre)) = self.table_cell_raw(ts, trow, col) else {
            return false;
        };
        let Some((tsegs, tvisible)) = self.styled_cell(ts, trow, col, (trs, tre)) else {
            return false;
        };
        let target_voff = voff.min(tvisible.len());
        let off = cell_visible_to_src(&tsegs, target_voff).clamp(trs, tre);
        self.buffer.collapse(off);
        self.table_nav = Some(TableNav {
            table_start: ts,
            row: trow,
            col,
        });
        cx.notify();
        true
    }

    fn on_down(&mut self, _: &EditorDown, w: &mut Window, cx: &mut Context<Self>) {
        if self.mark_mode {
            self.yank_span = None;
            self.move_vertical(1, true, w, cx);
            return;
        }
        if self.buffer.anchor == self.buffer.head && self.table_vertical(1, cx) {
            return;
        }
        if self.buffer.cursor() >= self.buffer.text.len() {
            self.echo("End of buffer", cx);
            cx.notify();
            return;
        }
        self.move_vertical(1, false, w, cx);
    }

    fn on_select_left(&mut self, _: &EditorSelectLeft, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_left(cx);
    }

    fn on_select_right(&mut self, _: &EditorSelectRight, _w: &mut Window, cx: &mut Context<Self>) {
        self.select_right(cx);
    }

    fn on_select_up(&mut self, _: &EditorSelectUp, w: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(-1, true, w, cx);
    }

    fn on_select_down(&mut self, _: &EditorSelectDown, w: &mut Window, cx: &mut Context<Self>) {
        self.move_vertical(1, true, w, cx);
    }

    /// Home/End inside a live table cell (Word-like): start/end of
    /// the current visual line of the wrapped cell; pressing again
    /// when already there goes to the cell's start/end. Returns
    /// the target source offset, or `None` outside a cell/source
    /// mode (physical-line behavior applies there).
    fn table_home_end_target(&mut self, home: bool) -> Option<usize> {
        if self.source_mode {
            return None;
        }
        let (ts, row, col, (rs, re)) = self.table_cell_at_caret()?;
        let (segs, visible) = self.styled_cell(ts, row, col, (rs, re))?;
        let voff = src_to_cell_visible(&segs, self.buffer.cursor()).min(visible.len());
        let ranges = wrap_cell_ranges(&visible, self.table_col_cap(ts, col));
        let li = visual_line_index(&ranges, voff);
        let (ls, le) = ranges[li];
        let target_voff = if home {
            if voff == ls && li > 0 { 0 } else { ls }
        } else if voff == le && li + 1 < ranges.len() {
            visible.len()
        } else {
            le
        };
        Some(cell_visible_to_src(&segs, target_voff).clamp(rs, re))
    }

    fn on_home(&mut self, _: &EditorHome, _w: &mut Window, cx: &mut Context<Self>) {
        let col_start = match self.table_home_end_target(true) {
            Some(off) => off,
            None => self.buffer.text[..self.buffer.head]
                .rfind('\n')
                .map(|i| i + 1)
                .unwrap_or(0),
        };
        if self.mark_mode {
            self.buffer.set_head(col_start);
        } else {
            self.buffer.collapse(col_start);
        }
        self.yank_span = None;
        cx.notify();
    }

    fn on_end(&mut self, _: &EditorEnd, _w: &mut Window, cx: &mut Context<Self>) {
        let end = match self.table_home_end_target(false) {
            Some(off) => off,
            None => self.buffer.text[self.buffer.head..]
                .find('\n')
                .map(|i| self.buffer.head + i)
                .unwrap_or(self.buffer.text.len()),
        };
        if self.mark_mode {
            self.buffer.set_head(end);
        } else {
            self.buffer.collapse(end);
        }
        self.yank_span = None;
        cx.notify();
    }

    fn on_select_all(&mut self, _: &EditorSelectAll, _w: &mut Window, cx: &mut Context<Self>) {
        self.buffer.anchor = 0;
        self.buffer.head = self.buffer.text.len();
        cx.notify();
    }

    // -- Emacs command surface (called from the workspace interceptor) -------

    pub fn cmd_left(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_left(&EditorLeft, w, cx);
    }
    pub fn cmd_right(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_right(&EditorRight, w, cx);
    }
    pub fn cmd_up(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_up(&EditorUp, w, cx);
    }
    pub fn cmd_down(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_down(&EditorDown, w, cx);
    }
    pub fn cmd_home(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_home(&EditorHome, w, cx);
    }
    pub fn cmd_end(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_end(&EditorEnd, w, cx);
    }
    pub fn cmd_delete_forward(&mut self, cx: &mut Context<Self>) {
        self.buffer.delete_forward();
        self.mark_mode = false;
        self.last_was_kill = false;
        self.yank_span = None;
        self.after_text_change(cx);
    }
    /// M-</M->: jump to buffer start/end (extending the region in mark mode).
    pub fn move_to_buffer_start(&mut self, cx: &mut Context<Self>) {
        if self.mark_mode {
            self.buffer.set_head(0);
        } else {
            self.buffer.collapse(0);
        }
        self.yank_span = None;
        cx.notify();
    }
    pub fn move_to_buffer_end(&mut self, cx: &mut Context<Self>) {
        self.ensure_decorations();
        let end = self.snap_forward(self.buffer.text.len());
        if self.mark_mode {
            self.buffer.set_head(end);
        } else {
            self.buffer.collapse(end);
        }
        self.yank_span = None;
        cx.notify();
    }

    pub fn cmd_page_down(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_page_down(&EditorPageDown, w, cx);
    }
    pub fn cmd_page_up(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.on_page_up(&EditorPageUp, w, cx);
    }

    pub fn mark_active(&self) -> bool {
        self.mark_mode
    }

    /// C-Space: set the mark at the caret; movement extends the region.
    pub fn set_mark(&mut self, cx: &mut Context<Self>) {
        self.buffer.anchor = self.buffer.cursor();
        self.mark_mode = true;
        self.yank_span = None;
        cx.notify();
    }

    /// Clear mark mode, collapsing the selection to the caret.
    pub fn clear_mark(&mut self, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        self.mark_mode = false;
        self.buffer.collapse(caret);
        cx.notify();
    }

    pub fn select_all_cmd(&mut self, cx: &mut Context<Self>) {
        self.mark_mode = false;
        self.buffer.anchor = 0;
        self.buffer.head = self.buffer.text.len();
        cx.notify();
    }

    /// C-x C-x: exchange point and mark.
    pub fn exchange_mark(&mut self, cx: &mut Context<Self>) {
        std::mem::swap(&mut self.buffer.anchor, &mut self.buffer.head);
        self.mark_mode = true;
        cx.notify();
    }

    /// Set a search selection (anchor at one end, point at the other).
    /// Unfold every folded range covering `offset` (search jumps
    /// and link follows must land on a visible line, not inside a
    /// folded subtree/drawer/block).
    pub fn reveal_offset(&mut self, offset: usize) {
        self.ensure_decorations();
        let Some(dec) = self.decorations.clone() else {
            return;
        };
        let mut changed = false;
        for f in &dec.folds {
            if offset >= f.start && offset < f.end && self.folds.remove(&f.key) {
                changed = true;
            }
        }
        if changed {
            self.shape_cache.clear();
        }
    }

    pub fn set_search_selection(&mut self, a: usize, b: usize, point_at_end: bool) {
        self.reveal_offset(a);
        let (anchor, head) = if point_at_end { (a, b) } else { (b, a) };
        self.buffer.set_selection(anchor, head);
        self.mark_mode = false;
        self.yank_span = None;
    }

    pub fn move_word(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.move_word_extend(forward, false, cx);
    }

    /// Word motion (M-f/M-b, Ctrl+Left/Right); `extend` (Ctrl+Shift)
    /// keeps the anchor and moves the head, like mark mode.
    pub fn move_word_extend(&mut self, forward: bool, extend: bool, cx: &mut Context<Self>) {
        self.ensure_decorations();
        let caret = self.buffer.cursor();
        let target = if forward {
            let t = word_forward_pos(&self.buffer.text, caret);
            self.snap_forward(t)
        } else {
            let t = word_backward_pos(&self.buffer.text, caret);
            self.snap_backward(t)
        };
        if extend || self.mark_mode {
            self.buffer.set_head(target);
        } else {
            self.buffer.collapse(target);
        }
        self.last_was_kill = false;
        self.yank_span = None;
        cx.notify();
    }

    /// Paragraph motion (Ctrl+Up/Down): to the start of the previous
    /// paragraph (or of the current paragraph when already past its
    /// start), resp. to the start of the next paragraph. Paragraphs
    /// are separated by blank lines. `extend` keeps the anchor.
    pub fn move_paragraph(&mut self, forward: bool, extend: bool, cx: &mut Context<Self>) {
        // Inside a live table cell, vertical widget motion wins
        // (same column, adjacent row) over raw paragraph jumps.
        if !extend
            && !self.mark_mode
            && self.buffer.anchor == self.buffer.head
            && self.table_vertical(if forward { 1 } else { -1 }, cx)
        {
            return;
        }
        self.ensure_decorations();
        let caret = self.buffer.cursor();
        let target = if forward {
            let t = next_paragraph_pos(&self.buffer.text, caret);
            self.snap_forward(t)
        } else {
            let t = prev_paragraph_pos(&self.buffer.text, caret);
            self.snap_backward(t)
        };
        if extend || self.mark_mode {
            self.buffer.set_head(target);
        } else {
            self.buffer.collapse(target);
        }
        self.table_nav = None;
        self.last_was_kill = false;
        self.yank_span = None;
        cx.notify();
    }

    /// Ask for the caret to be centered after the next paint
    /// (the paint's fresh layout is what `center_caret` needs).
    pub fn center_caret_deferred(&mut self, cx: &mut Context<Self>) {
        self.pending_center_caret = true;
        cx.notify();
    }

    /// C-l: center the caret line in the viewport.
    pub fn center_caret(&mut self, cx: &mut Context<Self>) {
        let Some(cache) = self.last_layout.clone() else {
            return;
        };
        let bh = f32::from(cache.bounds.bottom() - cache.bounds.top());
        let caret = self.buffer.cursor();
        let mut caret_y: Option<f32> = None;
        for (ei, entry) in cache.entries.iter().enumerate() {
            let top = cache.y_tops[ei];
            match entry {
                LayoutEntry::Text(t) if caret >= t.src_start && caret <= t.src_end => {
                    let disp = src_to_disp(t, caret);
                    caret_y = Some(top + t.position_for_disp(disp).2);
                    break;
                }
                LayoutEntry::Table(tv) => {
                    let mut acc = top;
                    for row in &tv.grid.rows {
                        let rh = if row.rule { 12.0 } else { 30.0 };
                        if caret >= row.range.0 && caret <= row.range.1 {
                            caret_y = Some(acc);
                            break;
                        }
                        acc += rh;
                    }
                    if caret_y.is_some() {
                        break;
                    }
                }
                _ => continue,
            }
        }
        if let Some(cy) = caret_y {
            self.scroll_y = (cy - bh / 2.0).max(0.0);
        }
        cx.notify();
    }

    fn kill_range(&mut self, start: usize, end: usize, cx: &mut Context<Self>) {
        if end <= start {
            return;
        }
        let killed = self.buffer.text[start..end].to_string();
        let append = self.last_was_kill;
        self.arm_goggle();
        self.buffer.replace_range(start, end, "", Group::New);
        ring_push(killed.clone(), append);
        set_clipboard(cx, &killed);
        self.last_was_kill = true;
        self.yank_span = None;
        self.mark_mode = false;
        self.after_text_change(cx);
    }

    /// C-k: kill to end of line (or the newline itself at line end).
    /// Inside a table cell it kills only to the end of the cell
    /// content, never past the closing pipe or the newline into the
    /// next row (which merged two rows into one malformed line and
    /// crashed `paint_table`).
    pub fn kill_line(&mut self, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        let cell_end = self.table_cell_at_caret().map(|(_, _, _, (_, end))| end);
        if let Some((start, end)) = kill_line_range(&self.buffer.text, caret, cell_end) {
            self.kill_range(start, end, cx);
        }
    }

    pub fn kill_word(&mut self, forward: bool, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        if forward {
            let end = word_forward_pos(&self.buffer.text, caret);
            self.kill_range(caret, end, cx);
        } else {
            let start = word_backward_pos(&self.buffer.text, caret);
            self.kill_range(start, caret, cx);
        }
    }

    /// C-w: kill the current region.
    pub fn kill_region(&mut self, cx: &mut Context<Self>) {
        let (a, b) = self.buffer.selection_range();
        if a < b {
            self.kill_range(a, b, cx);
        }
    }

    /// M-w: copy the current region to the kill ring (and clipboard),
    /// then deactivate the mark (selection collapses to point).
    pub fn copy_region(&mut self, cx: &mut Context<Self>) {
        let (a, b) = self.buffer.selection_range();
        if a < b {
            let text = self.buffer.text[a..b].to_string();
            ring_push(text.clone(), false);
            set_clipboard(cx, &text);
            self.last_was_kill = false;
            self.yank_span = None;
            self.mark_mode = false;
            let head = self.buffer.cursor();
            self.buffer.collapse(head);
            cx.notify();
        }
    }

    /// Kill-ring head snapshot for capture `%c`/`%^C` defaults
    /// (syncs an external clipboard first, like `yank`).
    pub fn kill_ring_head(&mut self, cx: &mut Context<Self>) -> Option<String> {
        sync_external_clipboard(cx);
        ring_snapshot().into_iter().next()
    }

    /// C-y: yank the most recent kill-ring entry.
    pub fn yank(&mut self, cx: &mut Context<Self>) {
        sync_external_clipboard(cx);
        let Some(text) = ring_snapshot().into_iter().next() else {
            return;
        };
        let (a, _) = self.buffer.selection_range();
        let len = text.len();
        self.arm_goggle();
        self.buffer.insert_at_cursor(&text, Group::New);
        self.yank_span = Some((a, a + len, 0));
        self.mark_mode = false;
        self.last_was_kill = false;
        self.after_text_change(cx);
    }

    /// M-y: replace the just-yanked text with the next older ring entry.
    pub fn yank_pop(&mut self, cx: &mut Context<Self>) {
        let Some((s, e, idx)) = self.yank_span else {
            return;
        };
        let entries = ring_snapshot();
        if entries.len() <= 1 {
            return;
        }
        let nidx = (idx + 1) % entries.len();
        let text = entries[nidx].clone();
        let len = text.len();
        self.arm_goggle();
        self.buffer.replace_range(s, e, &text, Group::New);
        self.yank_span = Some((s, s + len, nidx));
        self.after_text_change(cx);
    }

    /// C-t: transpose the characters before/after point.
    pub fn transpose_chars(&mut self, cx: &mut Context<Self>) {
        // Emacs transpose-chars never crosses a newline: at end of
        // line it swaps the last two characters of the line; at the
        // start of a line it swaps the first two characters.
        let caret = self.buffer.cursor();
        let text = &self.buffer.text;
        if text.is_empty() {
            return;
        }
        let line_start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let line_end = text[caret..]
            .find('\n')
            .map(|i| caret + i)
            .unwrap_or(text.len());
        let (a, b, c) = if caret >= line_end {
            // End of line: swap the last two graphemes of the line.
            if caret == line_start {
                return;
            }
            let p1 = prev_grapheme_boundary(text, caret);
            if p1 <= line_start {
                return;
            }
            let p2 = prev_grapheme_boundary(text, p1);
            if p2 < line_start {
                return;
            }
            (p2, p1, caret)
        } else if caret <= line_start {
            // Start of line: swap the first two graphemes.
            let n1 = next_grapheme_boundary(text, caret);
            if n1 >= line_end {
                return;
            }
            let n2 = next_grapheme_boundary(text, n1);
            (caret, n1, n2)
        } else {
            // Middle of line: swap grapheme before and after point.
            let p1 = prev_grapheme_boundary(text, caret);
            let n1 = next_grapheme_boundary(text, caret);
            if n1 > line_end {
                return;
            }
            (p1, caret, n1)
        };
        if a >= b || b >= c {
            return;
        }
        let left = text[a..b].to_string();
        let right = text[b..c].to_string();
        self.arm_goggle();
        self.buffer
            .replace_range(a, c, &format!("{right}{left}"), Group::New);
        self.buffer.collapse(c);
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        self.after_text_change(cx);
    }

    /// M-t: transpose the words before/after point.
    pub fn transpose_words(&mut self, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        let text = self.buffer.text.clone();
        // Emacs: with no word after point (end of line/buffer), the
        // last two words of the line/buffer are transposed.
        let Some((ws, we)) = word_range_after(&text, caret).or_else(|| {
            let last = word_range_before(&text, text.len())?;
            let prev = word_range_before(&text, last.0)?;
            Some((last.0, last.1)).map(|w| {
                let _ = prev;
                w
            })
        }) else {
            return;
        };
        let Some((bs, be)) = word_range_before(&text, ws) else {
            return;
        };
        if bs >= we {
            return;
        }
        let before = text[bs..be].to_string();
        let middle = text[be..ws].to_string();
        let after = text[ws..we].to_string();
        let replacement = format!("{after}{middle}{before}");
        self.arm_goggle();
        self.buffer.replace_range(bs, we, &replacement, Group::New);
        self.buffer.collapse(we);
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        self.after_text_change(cx);
    }

    /// M-q: fill the current paragraph to ~72 columns. A list item
    /// fills as one paragraph: the bullet line keeps its exact
    /// marker prefix and continuation lines align under the item
    /// text. Headings/tables/src blocks stay untouched.
    pub fn fill_paragraph(&mut self, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        let text = self.buffer.text.clone();
        let (line_start, line_end) = line_range_at(&text, caret);
        // Never rewrap inside a src/example block.
        {
            let mut in_src = false;
            for line in text[..line_start].lines() {
                let t = line.trim_start().to_lowercase();
                if t.starts_with("#+begin_src") || t.starts_with("#+begin_example") {
                    in_src = true;
                } else if t.starts_with("#+end_src") || t.starts_with("#+end_example") {
                    in_src = false;
                }
            }
            if in_src {
                return;
            }
        }
        // List item (bullet line or its continuation): fill the
        // item paragraph the caret is in, if any.
        if let Some(info) = list_item_at(&text, caret).or_else(|| list_parent_item(&text, caret)) {
            let Some((start, end, replacement)) = list_paragraph_fill(&text, caret, &info) else {
                return;
            };
            let new_caret = caret.min(start + replacement.len());
            self.buffer
                .replace_range(start, end, &replacement, Group::New);
            self.buffer.collapse(new_caret);
            self.last_was_kill = false;
            self.yank_span = None;
            self.mark_mode = false;
            self.after_text_change(cx);
            return;
        }
        if !fillable_line(&text[line_start..line_end]) {
            return;
        }
        let (mut start, mut end) = (line_start, line_end);
        // Expand over sibling fillable lines.
        loop {
            if start == 0 {
                break;
            }
            let prev_end = start - 1;
            let prev_start = text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
            if !fillable_line(&text[prev_start..prev_end]) {
                break;
            }
            start = prev_start;
        }
        loop {
            if end >= text.len() {
                break;
            }
            let next_start = end + 1;
            let next_end = text[next_start..]
                .find('\n')
                .map(|i| next_start + i)
                .unwrap_or(text.len());
            if !fillable_line(&text[next_start..next_end]) {
                break;
            }
            end = next_end;
        }
        let para = &text[start..end];
        let indent_len = para.len() - para.trim_start_matches([' ', '\t']).len();
        let indent = &para[..indent_len];
        let words = fill_tokens(para);
        if words.len() < 2 {
            return;
        }
        let replacement = fill_wrapped(&words, indent, indent, 72);
        let new_caret = caret.min(start + replacement.len());
        self.buffer
            .replace_range(start, end, &replacement, Group::New);
        self.buffer.collapse(new_caret);
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        self.after_text_change(cx);
    }

    fn on_paste(&mut self, _: &EditorPaste, _w: &mut Window, cx: &mut Context<Self>) {
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        if let Some(item) = cx.read_from_clipboard() {
            if let Some(s) = item.text() {
                self.buffer.insert_at_cursor(&s, Group::New);
                self.after_text_change(cx);
            }
        }
    }

    fn on_copy(&mut self, _: &EditorCopy, _w: &mut Window, cx: &mut Context<Self>) {
        let (a, b) = self.buffer.selection_range();
        if a < b {
            let copied = self.buffer.text[a..b].to_string();
            set_clipboard(cx, &copied);
        }
    }

    fn on_cut(&mut self, _: &EditorCut, w: &mut Window, cx: &mut Context<Self>) {
        self.on_copy(&EditorCopy, w, cx);
        if self.buffer.delete_selection(Group::New) {
            self.arm_goggle();
            self.after_text_change(cx);
        }
    }

    fn on_undo(&mut self, _: &EditorUndo, _w: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.undo() {
            self.arm_goggle();
            self.after_text_change(cx);
        }
    }

    fn on_redo(&mut self, _: &EditorRedo, _w: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.redo() {
            self.arm_goggle();
            self.after_text_change(cx);
        }
    }

    fn on_page_up(&mut self, _: &EditorPageUp, w: &mut Window, cx: &mut Context<Self>) {
        // Emacs C-v/M-v: scroll a page AND move point with it.
        self.scroll_by_lines(-10, cx);
        for _ in 0..10 {
            self.move_vertical(-1, false, w, cx);
        }
    }

    fn on_newline(&mut self, _: &EditorNewline, _w: &mut Window, cx: &mut Context<Self>) {
        self.newline_impl(cx);
    }

    /// Plain RET in a list continues the item on an indented line (Org
    /// `org-return` paragraph continuation). On an empty item, RET ends
    /// the list (bullet removed). Starting the next item is Alt+RET
    /// ([`Self::insert_next_list_item`]); Shift+RET is a plain newline.
    fn newline_impl(&mut self, cx: &mut Context<Self>) {
        // RET on a footnote reference jumps to its definition (and
        // on a definition label back to the first reference), like
        // clicking it. Everywhere else RET keeps its editing meaning.
        if let Some(t) = self.footnote_target_at_caret() {
            let t = crate::buffer::clamp_boundary(&self.buffer.text, t.min(self.buffer.text.len()));
            self.buffer.collapse(t);
            cx.notify();
            return;
        }
        let caret = self.buffer.cursor();
        let text = self.buffer.text.clone();
        let direct = list_item_at(&text, caret);
        let info = direct.clone().or_else(|| list_parent_item(&text, caret));
        let Some(info) = info else {
            self.buffer.insert_at_cursor("\n", Group::New);
            self.after_text_change(cx);
            return;
        };
        if direct.is_none() || !info.content_empty {
            // RET on an item line (or its continuation): continue the
            // item text at its text column on the next line.
            let insert = format!("\n{}", " ".repeat(info.text_col));
            self.buffer.insert_at_cursor(&insert, Group::New);
        } else {
            // End the list: drop the bullet, newline at base indent.
            let bullet_start = info.line_start + info.indent.len();
            self.buffer
                .replace_range(bullet_start, caret, "", Group::New);
            self.buffer
                .insert_at_cursor(&format!("\n{}", info.indent), Group::New);
        }
        self.after_text_change(cx);
    }

    /// Alt+RET (`org-meta-return` on a list item): start the next item
    /// at the caret, using the enclosing item when the caret is on a
    /// continuation line. Returns `false` outside lists.
    pub fn insert_next_list_item(&mut self, cx: &mut Context<Self>) -> bool {
        let caret = self.buffer.cursor();
        let text = self.buffer.text.clone();
        let Some(info) = list_item_at(&text, caret).or_else(|| list_parent_item(&text, caret))
        else {
            return false;
        };
        let insert = info.next_item_prefix();
        self.table_nav = None;
        self.buffer.insert_at_cursor(&insert, Group::New);
        self.after_text_change(cx);
        true
    }

    /// Ctrl+RET (`org-insert-heading-respect-content`): insert a new
    /// heading with the current entry's level at the end of its
    /// subtree — after the whole body, before the next heading (or at
    /// the end of the buffer when there is none).
    pub fn insert_heading_after_subtree(&mut self, cx: &mut Context<Self>) {
        self.ensure_decorations();
        let caret = self.buffer.cursor();
        let (insert_at, insert) =
            heading_insert_after_subtree(&self.buffer.text, &self.core_cfg, caret);
        self.table_nav = None;
        self.buffer
            .replace_range(insert_at, insert_at, &insert, Group::New);
        // Caret after `*…* `, before the trailing newline (if any).
        let caret_at = insert_at + insert.len() - usize::from(insert.ends_with('\n'));
        self.buffer.collapse(caret_at);
        self.after_text_change(cx);
    }

    fn on_page_down(&mut self, _: &EditorPageDown, w: &mut Window, cx: &mut Context<Self>) {
        self.scroll_by_lines(10, cx);
        for _ in 0..10 {
            self.move_vertical(1, false, w, cx);
        }
    }

    // -- table navigation ---------------------------------------------------------

    pub fn table_grid_pub(
        &self,
        table_start: usize,
    ) -> Option<Rc<orgpaper_core::table::TableGrid>> {
        self.table_grid(table_start)
    }

    fn table_grid(&self, table_start: usize) -> Option<Rc<orgpaper_core::table::TableGrid>> {
        let doc = self.document.as_ref()?;
        let table = doc.tables().find(|t| {
            t.rows()
                .next()
                .map(|r| u32::from(r.range().start()) as usize == table_start)
                .unwrap_or(false)
        })?;
        Some(Rc::new(orgpaper_core::table::grid_of(doc, &table)))
    }

    pub fn sync_table_nav_from_caret(&mut self) {
        if self.source_mode {
            self.table_nav = None;
            return;
        }
        if self.table_nav.is_some() {
            return;
        }
        let Some((table_start, _row)) = self.table_at_caret() else {
            return;
        };
        let caret = self.buffer.cursor();
        let col = self
            .document
            .as_ref()
            .and_then(|doc| {
                doc.tables().find(|t| {
                    t.rows()
                        .next()
                        .map(|r| {
                            u32::from(orgcst::AstNode::range(&r).start()) as usize == table_start
                        })
                        .unwrap_or(false)
                })
            })
            .and_then(|t| t.cell_at(orgcst::TextSize::from(caret as u32)))
            .map(|c| c.address().col())
            .unwrap_or(0);
        let row = self.table_at_caret().map(|(_, r)| r).unwrap_or(0);
        self.table_nav = Some(TableNav {
            table_start,
            row,
            col,
        });
    }

    /// The cell the caret is editing: from the caret position if
    /// it is inside cell content, else from the tracking record
    /// (caret on a pipe/space segment of the tracked cell).
    fn current_table_cell(&mut self) -> Option<(usize, usize, usize, (usize, usize))> {
        if let Some(cell) = self.table_cell_at_caret() {
            return Some(cell);
        }
        let nav = self.table_nav.clone()?;
        let range = self.table_cell_raw(nav.table_start, nav.row, nav.col)?;
        Some((nav.table_start, nav.row, nav.col, range))
    }

    /// Select a cell's whole content (Tab entry, Word-like) and
    /// start tracking it. Typing/backspace/paste then replace the
    /// selection through the ordinary buffer paths.
    fn select_cell_content(&mut self, ts: usize, row: usize, col: usize, range: (usize, usize)) {
        self.buffer.anchor = range.0;
        self.buffer.head = range.1;
        self.table_nav = Some(TableNav {
            table_start: ts,
            row,
            col,
        });
    }

    /// Place the caret at visible offset `voff` (clamped) in a cell.
    fn place_caret_in_cell(
        &mut self,
        ts: usize,
        row: usize,
        col: usize,
        range: (usize, usize),
        voff: usize,
    ) -> bool {
        let Some((segs, visible)) = self.styled_cell(ts, row, col, range) else {
            return false;
        };
        let off = cell_visible_to_src(&segs, voff.min(visible.len())).clamp(range.0, range.1);
        self.buffer.collapse(off);
        self.table_nav = Some(TableNav {
            table_start: ts,
            row,
            col,
        });
        true
    }

    /// Visible offset of the caret within its current cell.
    fn caret_visible_offset(
        &mut self,
        ts: usize,
        row: usize,
        col: usize,
        range: (usize, usize),
    ) -> usize {
        match self.styled_cell(ts, row, col, range) {
            Some((segs, visible)) => {
                src_to_cell_visible(&segs, self.buffer.cursor()).min(visible.len())
            }
            None => 0,
        }
    }

    /// Collapse a whole-cell selection (as made by Tab) to the
    /// cell start. Returns `true` when there was one to collapse.
    fn deselect_cell_content(&mut self) -> bool {
        let Some((_ts, _row, _col, (rs, re))) = self.current_table_cell() else {
            return false;
        };
        if rs == re {
            return false;
        }
        let (a, b) = self.buffer.selection_range();
        if a == rs && b == re {
            self.buffer.collapse(rs);
            true
        } else {
            false
        }
    }

    /// Esc inside a live table: drop a whole-cell selection (from
    /// Tab) back to a caret at the cell start. No align pass, no
    /// text change. Returns `false` when there is nothing
    /// table-specific to consume, so the caller falls through to
    /// the ordinary Esc handling (mark, menus).
    pub fn escape_table_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if self.source_mode {
            return false;
        }
        let Some((ts, row, col, _range)) = self.current_table_cell() else {
            return false;
        };
        if self.deselect_cell_content() {
            self.table_nav = Some(TableNav {
                table_start: ts,
                row,
                col,
            });
            cx.notify();
            true
        } else {
            false
        }
    }

    /// Insert a new empty row below the last data row; returns the
    /// new row's addr_row. (No align pass afterwards.)
    fn append_table_row(&mut self, ts: usize, cx: &mut Context<Self>) -> Option<usize> {
        let grid = self.table_grid(ts)?;
        let last_row = grid
            .rows
            .iter()
            .filter(|r| !r.rule)
            .last()
            .map(|r| r.addr_row)?;
        let empty: Vec<String> = vec![String::new(); grid.cols];
        let edited = orgpaper_core::table::insert_row(
            &self.buffer.text,
            &self.core_cfg,
            ts,
            Some(last_row),
            empty,
        )
        .ok()?;
        self.apply_edited(edited, cx);
        // The document is stale until rebuilt: without this the
        // "new last row" below still comes from the pre-insert
        // grid, and the caller places the caret in the old last
        // row instead of the freshly appended one.
        self.ensure_decorations();
        self.table_data_rows(ts).last().map(|(r, _)| *r)
    }

    /// TAB: move to the next cell and select its content. In the
    /// last cell, append a new row and select its first cell
    /// (Word/Excel behavior).
    pub fn table_tab(&mut self, cx: &mut Context<Self>) {
        if self.source_mode {
            return;
        }
        self.sync_table_nav_from_caret();
        let Some((ts, row, col, _range)) = self.current_table_cell() else {
            return;
        };
        if let Some((nrow, ncol)) = self.table_neighbor(ts, row, col, true) {
            if let Some(nrange) = self.table_cell_raw(ts, nrow, ncol) {
                self.select_cell_content(ts, nrow, ncol, nrange);
                cx.notify();
            }
            return;
        }
        if let Some(new_row) = self.append_table_row(ts, cx) {
            if let Some(nrange) = self.table_cell_raw(ts, new_row, 0) {
                self.select_cell_content(ts, new_row, 0, nrange);
                cx.notify();
            }
        }
    }

    /// Shift+TAB: previous cell with its content selected.
    pub fn table_tab_prev(&mut self, cx: &mut Context<Self>) {
        if self.source_mode {
            return;
        }
        self.sync_table_nav_from_caret();
        let Some((ts, row, col, _range)) = self.current_table_cell() else {
            return;
        };
        if let Some((prow, pcol)) = self.table_neighbor(ts, row, col, false) {
            if let Some(prange) = self.table_cell_raw(ts, prow, pcol) {
                self.select_cell_content(ts, prow, pcol, prange);
                cx.notify();
            }
        }
    }

    /// RET: move to the same column in the next row at the same
    /// intra-cell offset (creating a new row below the last one).
    /// From a whole-cell selection (after Tab) the offset is 0.
    pub fn table_ret(&mut self, cx: &mut Context<Self>) {
        if self.source_mode {
            return;
        }
        self.sync_table_nav_from_caret();
        let Some((ts, row, col, range)) = self.current_table_cell() else {
            return;
        };
        let (rs, re) = range;
        let whole_cell_selected = rs != re && self.buffer.selection_range() == (rs, re);
        let voff = if whole_cell_selected {
            0
        } else {
            self.caret_visible_offset(ts, row, col, range)
        };
        let rows = self.table_data_rows(ts);
        let Some(idx) = rows.iter().position(|(r, _)| *r == row) else {
            return;
        };
        let target_row = if idx + 1 < rows.len() {
            rows[idx + 1].0
        } else {
            match self.append_table_row(ts, cx) {
                Some(r) => r,
                None => return,
            }
        };
        if let Some(trange) = self.table_cell_raw(ts, target_row, col) {
            if self.place_caret_in_cell(ts, target_row, col, trange, voff) {
                cx.notify();
            }
        }
    }

    /// Leave table tracking without touching the text (no align
    /// pass): collapse a whole-cell selection if present and drop
    /// the tracking record. Used by C-g/Abort and by clicks
    /// outside the widget.
    pub fn table_exit(&mut self, cx: &mut Context<Self>) {
        if !self.source_mode {
            let _ = self.deselect_cell_content();
        }
        self.table_nav = None;
        cx.notify();
    }

    // -- mouse ----------------------------------------------------------------------

    fn offset_for_point(&self, pos: Point<Pixels>, window: &mut Window) -> Option<usize> {
        let cache = self.last_layout.as_ref()?;
        let cx_rel = f32::from(pos.x) - f32::from(cache.bounds.left()) - cache.content_x;
        let cy = f32::from(pos.y) - f32::from(cache.bounds.top()) + self.scroll_y;
        // Above the first line: buffer start (not end!).
        if let Some(first_top) = cache.y_tops.first() {
            if cy < *first_top {
                return Some(0);
            }
        }
        // Find entry by y.
        for (ei, entry) in cache.entries.iter().enumerate() {
            let top = cache.y_tops[ei];
            let h = entry.height(28.0);
            if cy >= top && cy < top + h {
                return match entry {
                    LayoutEntry::Text(t) => {
                        let y_in_line = cy - top;
                        Some(crate::buffer::clamp_boundary(
                            &self.buffer.text,
                            t.src_for_position(cx_rel, y_in_line),
                        ))
                    }
                    LayoutEntry::Table(tv) => {
                        let col = tv
                            .col_x
                            .iter()
                            .rposition(|x| cx_rel >= *x)
                            .unwrap_or(0)
                            .min(tv.col_widths.len().saturating_sub(1));
                        let grid_row_y = cy - top;
                        // The header row paints left-aligned
                        // regardless of the column alignment.
                        let header_addr = tv.header_addr;
                        let mut acc = 0.0f32;
                        for (ri, row) in tv.grid.rows.iter().enumerate() {
                            let rh = tv.row_heights.get(ri).copied().unwrap_or(if row.rule {
                                12.0
                            } else {
                                30.0
                            });
                            if grid_row_y >= acc && grid_row_y < acc + rh {
                                if row.rule {
                                    // Click on a rule row: land in the
                                    // nearest data cell, never on a pipe.
                                    let target =
                                        tv.grid.rows.iter().skip(ri + 1).find(|r| !r.rule).or_else(
                                            || tv.grid.rows.iter().take(ri).rev().find(|r| !r.rule),
                                        );
                                    if let Some(trow) = target {
                                        if let Some(ranges) = tv
                                            .cell_ranges
                                            .get(trow.addr_row)
                                            .and_then(|v| v.as_ref())
                                        {
                                            if let Some((rs, _)) =
                                                ranges.get(col.min(ranges.len().saturating_sub(1)))
                                            {
                                                return Some(crate::buffer::clamp_boundary(
                                                    &self.buffer.text,
                                                    *rs,
                                                ));
                                            }
                                        }
                                    }
                                    return Some(row.range.0);
                                }
                                let raw_range = tv
                                    .cell_ranges
                                    .get(row.addr_row)
                                    .and_then(|v| v.as_ref())
                                    .and_then(|ranges| {
                                        ranges.get(col.min(ranges.len().saturating_sub(1)))
                                    })
                                    .copied();
                                if let Some((rs, re)) = raw_range {
                                    // Clicking the currently active
                                    // cell: it paints its RAW text
                                    // (markers visible), so map the
                                    // click through the raw range
                                    // exactly like the paint does —
                                    // mapping through the marker-free
                                    // visible text would shift the
                                    // caret by the marker widths.
                                    {
                                        let text = &self.buffer.text;
                                        let s0 = text[..rs].rfind('|').map(|i| i + 1).unwrap_or(rs);
                                        let e0 = text[re..].find('|').map(|i| re + i).unwrap_or(re);
                                        let caret_now = self.buffer.cursor();
                                        if caret_now >= s0 && caret_now <= e0 {
                                            let mut ds = s0;
                                            if ds < e0 && text.as_bytes()[ds] == b' ' {
                                                ds += 1;
                                            }
                                            let mut de = e0;
                                            if de > ds && text.as_bytes()[de - 1] == b' ' {
                                                de -= 1;
                                            }
                                            if ds > de {
                                                ds = de;
                                            }
                                            let raw_owned = shape_safe(&text[ds..de]);
                                            let cap = tv.col_cap_chars(col);
                                            let local_x = (cx_rel - tv.col_x[col] - 8.0).max(0.0);
                                            if UnicodeWidthStr::width(raw_owned.as_str()) > cap {
                                                let ranges = wrap_cell_ranges(&raw_owned, cap);
                                                let y_in_row = grid_row_y - acc;
                                                let li = (((y_in_row - 7.0) / 19.0).floor() as i64)
                                                    .clamp(0, ranges.len().saturating_sub(1) as i64)
                                                    as usize;
                                                let (ls, le) = ranges[li];
                                                let shaped = window.text_system().shape_line(
                                                    SharedString::from(
                                                        raw_owned[ls..le].to_string(),
                                                    ),
                                                    px(14.5),
                                                    &[TextRun {
                                                        len: le - ls,
                                                        font: font(
                                                            crate::theme::DOC_FONT,
                                                            FontWeight::NORMAL,
                                                        ),
                                                        color: self.theme.ink,
                                                        background_color: None,
                                                        underline: None,
                                                        strikethrough: None,
                                                    }],
                                                    None,
                                                );
                                                let local = shaped
                                                    .closest_index_for_x(px(local_x))
                                                    .min(le - ls);
                                                return Some(crate::buffer::clamp_boundary(
                                                    &self.buffer.text,
                                                    ds + ls + local,
                                                ));
                                            }
                                            let shaped = window.text_system().shape_line(
                                                SharedString::from(raw_owned.clone()),
                                                px(14.5),
                                                &[TextRun {
                                                    len: raw_owned.len(),
                                                    font: font(
                                                        crate::theme::DOC_FONT,
                                                        FontWeight::NORMAL,
                                                    ),
                                                    color: self.theme.ink,
                                                    background_color: None,
                                                    underline: None,
                                                    strikethrough: None,
                                                }],
                                                None,
                                            );
                                            let local = shaped
                                                .closest_index_for_x(px(local_x))
                                                .min(de - ds);
                                            return Some(crate::buffer::clamp_boundary(
                                                &self.buffer.text,
                                                ds + local,
                                            ));
                                        }
                                    }
                                    // Map through the visible text
                                    // (markup markers hidden, as
                                    // painted) and the visual line
                                    // under the click.
                                    let cell_text =
                                        row.cells.get(col).cloned().unwrap_or_else(|| {
                                            self.buffer.text[rs..re].to_string()
                                        });
                                    let (segs, _) = cell_styled_segments(
                                        &self.buffer.text,
                                        Some((rs, re)),
                                        &cell_text,
                                        &tv.markups,
                                        &tv.links,
                                    );
                                    let visible: String =
                                        segs.iter().map(|s| s.text.as_str()).collect();
                                    let cap = tv.col_cap_chars(col);
                                    let ranges = wrap_cell_ranges(&visible, cap);
                                    let li = if UnicodeWidthStr::width(visible.as_str()) > cap {
                                        let y_in_row = grid_row_y - acc;
                                        (((y_in_row - 7.0) / 19.0).floor() as i64)
                                            .clamp(0, ranges.len().saturating_sub(1) as i64)
                                            as usize
                                    } else {
                                        0
                                    };
                                    let (ls, le) = ranges[li];
                                    let runs = cell_line_runs(
                                        &visible,
                                        &segs,
                                        ls,
                                        le,
                                        &self.theme,
                                        self.source_mode,
                                    );
                                    let shaped = window.text_system().shape_line(
                                        SharedString::from(visible[ls..le].to_string()),
                                        px(14.5),
                                        &runs,
                                        None,
                                    );
                                    let tw = f32::from(shaped.width());
                                    let cw = tv.col_widths.get(col).copied().unwrap_or(48.0);
                                    let align = if Some(row.addr_row) == header_addr {
                                        ColAlign::Left
                                    } else {
                                        tv.aligns.get(col).copied().unwrap_or(ColAlign::Left)
                                    };
                                    // The active cell paints raw text
                                    // from the left padding; inactive
                                    // cells follow column alignment.
                                    let caret = self.buffer.cursor();
                                    let tx_rel = if caret >= rs && caret <= re {
                                        8.0
                                    } else {
                                        match align {
                                            ColAlign::Right => cw - 8.0 - tw,
                                            ColAlign::Center => ((cw - tw) / 2.0).max(8.0),
                                            ColAlign::Left => 8.0,
                                        }
                                    };
                                    let local_x = (cx_rel - tv.col_x[col] - tx_rel).max(0.0);
                                    let local = shaped.closest_index_for_x(px(local_x));
                                    let src =
                                        cell_visible_to_src(&segs, ls + local).min(re).max(rs);
                                    return Some(crate::buffer::clamp_boundary(
                                        &self.buffer.text,
                                        src,
                                    ));
                                }
                                return Some(row.range.0);
                            }
                            acc += rh;
                        }
                        // Below the last row: end of the last data cell.
                        tv.grid
                            .rows
                            .iter()
                            .rev()
                            .find(|r| !r.rule)
                            .and_then(|r| {
                                tv.cell_ranges
                                    .get(r.addr_row)
                                    .and_then(|v| v.as_ref())
                                    .and_then(|ranges| ranges.last())
                            })
                            .map(|(_, re)| crate::buffer::clamp_boundary(&self.buffer.text, *re))
                            .or_else(|| Some(tv.grid.rows.first().map(|r| r.range.0).unwrap_or(0)))
                    }
                    LayoutEntry::Image { src_line_start, .. } => Some(*src_line_start),
                };
            }
        }
        // Below the end: end of buffer (snapped out of a trailing
        // fold whose last lines have no entries).
        Some(self.snap_forward(self.buffer.text.len()))
    }

    fn fold_at(&self, pos: Point<Pixels>) -> Option<usize> {
        let cache = self.last_layout.as_ref()?;
        let cx_rel = f32::from(pos.x) - f32::from(cache.bounds.left()) - cache.content_x;
        let cy = f32::from(pos.y) - f32::from(cache.bounds.top()) + self.scroll_y;
        for f in &cache.fold_hits {
            if cx_rel >= f.x && cx_rel < f.x + f.w && cy >= f.y && cy < f.y + f.h {
                return Some(f.key);
            }
        }
        None
    }

    fn widget_at(&self, pos: Point<Pixels>) -> Option<WidgetKind> {
        let cache = self.last_layout.as_ref()?;
        let cx_rel = f32::from(pos.x) - f32::from(cache.bounds.left()) - cache.content_x;
        let cy = f32::from(pos.y) - f32::from(cache.bounds.top()) + self.scroll_y;
        for w in &cache.widgets {
            if cx_rel >= w.x && cx_rel < w.x + w.w && cy >= w.y && cy < w.y + w.h {
                return Some(w.kind.clone());
            }
        }
        None
    }

    fn cell_at(&self, pos: Point<Pixels>) -> Option<CellHit> {
        let cache = self.last_layout.as_ref()?;
        let cx_rel = f32::from(pos.x) - f32::from(cache.bounds.left()) - cache.content_x;
        let cy = f32::from(pos.y) - f32::from(cache.bounds.top()) + self.scroll_y;
        for c in &cache.cells {
            if cx_rel >= c.x && cx_rel < c.x + c.w && cy >= c.y && cy < c.y + c.h {
                return Some(CellHit {
                    table_start: c.table_start,
                    addr_row: c.addr_row,
                    col: c.col,
                    x: c.x,
                    y: c.y,
                    w: c.w,
                    h: c.h,
                    cell_src_start: c.cell_src_start,
                    cell_src_end: c.cell_src_end,
                });
            }
        }
        None
    }

    /// Count consecutive clicks at the same offset (450ms window,
    /// capped at 3) and remember this click for the next one.
    fn register_click(&mut self, off: usize) -> u8 {
        let now = Instant::now();
        let clicks = match self.last_click {
            Some((t, last_off, count))
                if now.duration_since(t) < Duration::from_millis(450) && last_off == off =>
            {
                (count + 1).min(3)
            }
            _ => 1,
        };
        self.last_click = Some((now, off, clicks));
        clicks
    }

    /// Source range of the click-drag unit (word / logical line /
    /// table cell) containing `off`. For `Cell`, falls back to the
    /// logical line when the offset is not inside any cell.
    fn click_unit_range(&self, unit: ClickDragUnit, off: usize) -> (usize, usize) {
        match unit {
            ClickDragUnit::Word => word_range_at(&self.buffer.text, off),
            ClickDragUnit::Line => line_range_at(&self.buffer.text, off),
            ClickDragUnit::Cell => {
                if let Some(cache) = self.last_layout.as_ref() {
                    // Cells are disjoint and roughly ordered; pick
                    // the one containing the offset.
                    for c in &cache.cells {
                        if off >= c.cell_src_start && off <= c.cell_src_end {
                            return (c.cell_src_start, c.cell_src_end);
                        }
                    }
                }
                line_range_at(&self.buffer.text, off)
            }
        }
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.sb_drag.is_some() {
            cx.stop_propagation();
            return;
        }
        self.hover_pointer = false;
        window.focus(&self.focus_handle, cx);
        window.request_virtual_keyboard();
        if !ev.modifiers.shift {
            self.mark_mode = false;
        }
        if let Some(key) = self.fold_at(ev.position) {
            self.toggle_fold_key(key, cx);
            return;
        }
        // Widget clicks (checkbox toggle, TODO/priority cycling,
        // TBLFM recalc, footnote jump) are WYSIWYG-only: in raw
        // (source) mode a click lands in the raw text like any
        // other line, so e.g. clicking "[ ]" places the caret
        // between the brackets instead of toggling the checkbox.
        // Mirrors the source-mode guards on the link/table mouse
        // paths below and on `clickable_at` (hover).
        let widget_hit = if self.source_mode {
            None
        } else {
            self.widget_at(ev.position)
        };
        if let Some(widget) = widget_hit {
            self.widget_action(&widget, ev.modifiers.shift, cx);
            return;
        }
        // Ctrl+click follows links (browser-style): plain click
        // still just places the caret and reveals the raw path.
        // Footnote widgets above already jump on any click. Caret
        // is collapsed onto the link first, then the workspace
        // opens it deferred (we are inside our own update).
        if follow_modifiers(&ev.modifiers) && !self.source_mode {
            if let Some(off) = self.offset_for_point(ev.position, window) {
                if self.link_at_offset(off).is_some() || self.radio_target_at_offset(off).is_some()
                {
                    self.buffer.collapse(off);
                    if let Some(target) = self.context_menu_target.clone() {
                        // Window-scoped defer keeps the Window, so
                        // the workspace can focus the editor after a
                        // jump (caret must be visible, not just set).
                        window.defer(cx, move |window, cx| {
                            let _ = target.update(cx, |ws, cx| {
                                ws.open_link_at_caret(window, cx);
                            });
                        });
                    }
                    cx.notify();
                    return;
                }
            }
        }
        // Table outer-edge / separator hover zones act on click.
        // (None of the table widget mouse paths run in source mode:
        // clicks there land in the raw text, like any other line.)
        let hover_hit = if self.source_mode {
            None
        } else {
            self.table_hover_at(ev.position)
        };
        if let Some((ts, hover)) = hover_hit {
            self.table_edge_action(ts, hover, cx);
            return;
        }
        let cell_hit = if self.source_mode {
            None
        } else {
            self.cell_at(ev.position)
        };
        if let Some(cell) = cell_hit {
            // Click in a cell (Word-like): single click places the
            // caret, double click selects the word, triple click
            // selects the cell content; holding and dragging then
            // extends by that unit (also out of the cell). Shift+
            // click extends from the existing anchor.
            self.table_nav = Some(TableNav {
                table_start: cell.table_start,
                row: cell.addr_row,
                col: cell.col,
            });
            if let Some(off) = self.offset_for_point(ev.position, window) {
                if ev.modifiers.shift {
                    self.buffer.head = off;
                    self.click_drag = None;
                } else {
                    match self.register_click(off) {
                        2 => {
                            let (ws, we) = word_range_at(&self.buffer.text, off);
                            self.buffer.anchor = ws;
                            self.buffer.head = we;
                            self.click_drag = Some((ClickDragUnit::Word, ws, we));
                        }
                        3 => {
                            let (cs, ce) = (cell.cell_src_start, cell.cell_src_end);
                            self.buffer.anchor = cs;
                            self.buffer.head = ce;
                            self.click_drag = Some((ClickDragUnit::Cell, cs, ce));
                        }
                        _ => {
                            self.buffer.collapse(off);
                            self.click_drag = None;
                        }
                    }
                }
                self.selecting = true;
            }
            cx.notify();
            return;
        }
        // Clicking just below a table that ends the buffer creates
        // the line after the table and puts the caret there.
        if !self.source_mode && self.table_below_click(ev.position, cx) {
            return;
        }
        if !self.source_mode && self.table_nav.is_some() {
            self.table_exit(cx);
        }
        self.table_nav = None;
        let Some(off) = self.offset_for_point(ev.position, window) else {
            return;
        };
        if !ev.modifiers.shift {
            match self.register_click(off) {
                2 => {
                    let (ws, we) = word_range_at(&self.buffer.text, off);
                    self.buffer.anchor = ws;
                    self.buffer.head = we;
                    self.click_drag = Some((ClickDragUnit::Word, ws, we));
                    self.selecting = true;
                    cx.notify();
                    return;
                }
                3 => {
                    let (ls, le) = line_range_at(&self.buffer.text, off);
                    self.buffer.anchor = ls;
                    self.buffer.head = le;
                    self.click_drag = Some((ClickDragUnit::Line, ls, le));
                    self.selecting = true;
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }
        if ev.modifiers.shift {
            self.buffer.head = off;
        } else {
            self.buffer.collapse(off);
        }
        self.click_drag = None;
        self.selecting = true;
        cx.notify();
    }

    fn clickable_at(&mut self, pos: Point<Pixels>, window: &mut Window) -> bool {
        !self.source_mode
            && (self.widget_at(pos).is_some()
                || self.offset_for_point(pos, window).is_some_and(|off| {
                    self.link_at_offset(off).is_some()
                        || self.radio_target_at_offset(off).is_some()
                        || self.footnote_target_at_offset(off).is_some()
                }))
    }

    /// Is `pos` over the visible scrollbar thumb (right-edge strip)?
    fn sb_hover_at(&self, pos: Point<Pixels>) -> bool {
        if self.sb_drag.is_some() {
            return true;
        }
        let Some(cache) = self.last_layout.as_ref() else {
            return false;
        };
        if !self.sb_vis.is_visible(Instant::now()) {
            return false;
        }
        let Some((top, len, _, _, track_top)) = self.sb_geo() else {
            return false;
        };
        let x = f32::from(pos.x);
        let y = f32::from(pos.y);
        let right = f32::from(cache.bounds.right());
        x >= right - crate::scrollbar::HIT_W
            && x <= right
            && y >= track_top + top
            && y <= track_top + top + len
    }

    fn refresh_hover_pointer(&mut self, follow: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ptr = follow
            && self
                .last_mouse_pos
                .is_some_and(|pos| self.clickable_at(pos, window));
        if ptr != self.hover_pointer {
            self.hover_pointer = ptr;
            cx.notify();
        }
    }

    /// Ctrl/Cmd press or release without moving the mouse must flip
    /// the cursor immediately (GPUI modifiers-changed event, the
    /// same mechanism the Shift-alternate context menu uses).
    fn on_modifiers_changed(
        &mut self,
        ev: &gpui::ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_hover_pointer(follow_modifiers(&ev.modifiers), window, cx);
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.last_mouse_pos = Some(ev.position);
        if let Some(grab) = self.sb_drag {
            if let Some((_, len, vp, total, track_top)) = self.sb_geo() {
                let new_top =
                    (f32::from(ev.position.y) - track_top - grab).clamp(0.0, (vp - len).max(0.0));
                self.scroll_y = crate::scrollbar::scroll_from_thumb_top(
                    new_top,
                    vp,
                    total,
                    crate::scrollbar::MIN_THUMB,
                );
            }
            self.poke_sb(cx);
            cx.notify();
            return;
        }
        let hov = self.sb_hover_at(ev.position);
        if hov != self.hover_sb {
            self.hover_sb = hov;
            cx.notify();
        }
        self.poke_sb(cx);
        if !self.selecting {
            // Track table edge hover (insert affordances).
            let hover = self.table_hover_at(ev.position);
            if hover != self.hover_table {
                self.hover_table = hover;
                cx.notify();
            }
            // Pointing-hand cursor while Ctrl is held over a
            // clickable (link / footnote / widget).
            self.refresh_hover_pointer(follow_modifiers(&ev.modifiers), window, cx);
            return;
        }
        if let Some(off) = self.offset_for_point(ev.position, window) {
            if let Some((unit, a0, a1)) = self.click_drag {
                // Double/triple-click held down: extend the
                // selection by whole units (words/lines/cells)
                // from the originally selected unit.
                let (us, ue) = self.click_unit_range(unit, off);
                if off < a0 {
                    self.buffer.anchor = a1;
                    self.buffer.head = us;
                } else {
                    self.buffer.anchor = a0;
                    self.buffer.head = ue;
                }
            } else {
                self.buffer.head = off;
            }
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if self.sb_drag.is_some() {
            self.sb_drag = None;
            self.sb_vis.set_dragging(false);
            self.poke_sb(cx);
            cx.notify();
            return;
        }
        self.selecting = false;
        self.click_drag = None;
        cx.notify();
    }

    fn on_external_drag_move(
        &mut self,
        ev: &DragMoveEvent<ExternalPaths>,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = self.drag_pos.is_none();
        self.drag_pos = Some(ev.event.position);
        if first {
            // Leaving the Files sidebar area: clear its drop
            // highlight/hint (deferred like the context menu).
            if let Some(target) = self.context_menu_target.clone() {
                cx.defer(move |cx| {
                    let _ = target.update(cx, |ws, cx| ws.clear_drag_state(cx));
                });
            }
        }
    }

    fn on_external_drop(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = self.context_menu_target.clone() {
            cx.defer(move |cx| {
                let _ = target.update(cx, |ws, cx| ws.clear_drag_state(cx));
            });
        }
        let pos = self
            .drag_pos
            .take()
            .unwrap_or_else(|| window.mouse_position());
        self.insert_dropped_links(paths.paths(), pos, window, cx);
    }

    /// Insert Org links for externally dropped files at `pos`.
    /// Directories are ignored; an existing selection is NOT
    /// replaced (the caret collapses to the drop point first).
    pub fn insert_dropped_links(
        &mut self,
        paths: &[PathBuf],
        pos: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let files: Vec<&PathBuf> = paths.iter().filter(|p| !p.is_dir()).collect();
        if files.is_empty() {
            return;
        }
        let Some(off) = self.offset_for_point(pos, window) else {
            return;
        };
        self.buffer.collapse(off);
        let source = self.buffer.path.clone();
        let links: Vec<String> = files
            .iter()
            .map(|f| crate::nav::org_link_for_file(source.as_deref(), f))
            .collect();
        let text = links.join("\n");
        self.buffer.replace_range(off, off, &text, Group::New);
        self.buffer.collapse(off + text.len());
        self.after_text_change(cx);
    }

    fn on_mouse_down_right(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shift = ev.modifiers.shift;
        window.focus(&self.focus_handle, cx);
        if let Some(off) = self.offset_for_point(ev.position, window) {
            let (a, b) = self.buffer.selection_range();
            if !(a <= off && off <= b && a != b) {
                self.buffer.collapse(off);
            }
        }
        if let Some(target) = self.context_menu_target.clone() {
            let buffer_id = self.buffer.id;
            let pos = ev.position;
            // Deferred: we are inside this editor's own update (listener);
            // GPUI panics on read/update of another entity that reads us
            // back reentrantly. Run after the current effect cycle.
            let parent_bounds = window.bounds();
            cx.defer(move |cx| {
                let _ = target.update(cx, |ws, cx| {
                    ws.open_editor_context_menu(pos, buffer_id, shift, parent_bounds, cx);
                });
            });
        }
        cx.notify();
    }

    pub fn copy_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_copy(&EditorCopy, window, cx);
    }

    pub fn cut_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_cut(&EditorCut, window, cx);
    }

    pub fn paste_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_paste(&EditorPaste, window, cx);
    }

    pub fn apply_core_edited(
        &mut self,
        edited: orgpaper_core::ops::Edited,
        cx: &mut Context<Self>,
    ) {
        self.apply_edited(edited, cx);
    }

    /// The single recalculation path every entry point shares (the
    /// `#+TBLFM:` button, C-c C-c / C-c *, the context menu, M-x):
    /// run the core formula engine over the table at `table_start`
    /// in `scope` and apply the result — unless the scope held no
    /// formulas, in which case the text is left untouched (the
    /// outcome's `edited` would differ only by alignment).
    pub fn recalc_table(
        &mut self,
        table_start: usize,
        scope: orgpaper_core::table::RecalcScope,
        cx: &mut Context<Self>,
    ) -> Result<orgpaper_core::table::RecalcOutcome, String> {
        let text = self.buffer.text.clone();
        let out =
            orgpaper_core::table::recalc_with_scope(&text, &self.core_cfg, table_start, scope)
                .map_err(|e| e.to_string())?;
        if out.had_formulas {
            let edited = orgpaper_core::ops::Edited::from_texts(&text, out.edited.text.clone());
            self.apply_core_edited(edited, cx);
        }
        Ok(out)
    }

    /// `(table_start, row_index)` of the table around the caret, if any.
    /// (table_start, addr_row, col, raw_range) of the cell containing
    /// the caret, if any.
    pub fn table_cell_at_caret(&mut self) -> Option<(usize, usize, usize, (usize, usize))> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        let caret = self.buffer.cursor();
        for table in doc.tables() {
            let Some(cell) = table.cell_at(orgcst::TextSize::from(caret as u32)) else {
                continue;
            };
            let r = cell.content_range();
            let raw = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
            if caret < raw.0 || caret > raw.1 {
                continue;
            }
            // orgcst clamps cell_at at EOF to the last cell; require
            // the caret to be on that cell's source line so the line
            // below the table isn't mistaken for inside it.
            let addr = cell.address();
            if let Some(row) = table.rows().nth(addr.row()) {
                let row_start = u32::from(row.range().start()) as usize;
                let line_end = self.buffer.text[row_start..]
                    .find('\n')
                    .map(|i| row_start + i)
                    .unwrap_or(self.buffer.text.len());
                if caret < row_start || caret > line_end {
                    continue;
                }
            }
            let start = table
                .rows()
                .next()
                .map(|row| u32::from(row.range().start()) as usize)
                .unwrap_or(0);
            return Some((start, addr.row(), addr.col(), raw));
        }
        None
    }

    fn table_data_rows(&self, table_start: usize) -> Vec<(usize, usize)> {
        match self.table_grid(table_start) {
            Some(grid) => grid
                .rows
                .iter()
                .filter(|r| !r.rule)
                .map(|r| (r.addr_row, r.cells.len()))
                .collect(),
            None => Vec::new(),
        }
    }

    fn table_cell_raw(
        &mut self,
        table_start: usize,
        addr_row: usize,
        col: usize,
    ) -> Option<(usize, usize)> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        let table = doc.tables().find(|t| {
            t.rows()
                .next()
                .map(|r| u32::from(r.range().start()) as usize == table_start)
                .unwrap_or(false)
        })?;
        let cell = table.rows().nth(addr_row)?.cells().nth(col)?;
        let r = cell.content_range();
        Some((u32::from(r.start()) as usize, u32::from(r.end()) as usize))
    }

    /// Every data cell of a table as `(addr_row, col, raw_range)`.
    /// `addr_row` counts rule rows too (the grid's all-rows index).
    fn table_all_cells(&mut self, table_start: usize) -> Vec<(usize, usize, (usize, usize))> {
        self.ensure_decorations();
        let Some(doc) = self.document.clone() else {
            return Vec::new();
        };
        let Some(table) = doc.tables().find(|t| {
            t.rows()
                .next()
                .map(|r| u32::from(r.range().start()) as usize == table_start)
                .unwrap_or(false)
        }) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (addr_row, row) in table.rows().enumerate() {
            if row.is_rule() {
                continue;
            }
            for (col, cell) in row.cells().enumerate() {
                let r = cell.content_range();
                out.push((
                    addr_row,
                    col,
                    (u32::from(r.start()) as usize, u32::from(r.end()) as usize),
                ));
            }
        }
        out
    }

    /// `(first_row_start, last_row_end_excl_newline)` for a table.
    fn table_bounds(&mut self, table_start: usize) -> Option<(usize, usize)> {
        self.ensure_decorations();
        let doc = self.document.clone()?;
        let table = doc.tables().find(|t| {
            t.rows()
                .next()
                .map(|r| u32::from(orgcst::AstNode::range(&r).start()) as usize == table_start)
                .unwrap_or(false)
        })?;
        let last_start = table
            .rows()
            .last()
            .map(|r| u32::from(orgcst::AstNode::range(&r).start()) as usize)?;
        let text = &self.buffer.text;
        let last_end = text[last_start..]
            .find('\n')
            .map(|i| last_start + i)
            .unwrap_or(text.len());
        Some((table_start, last_end))
    }

    fn set_table_edit_caret(
        &mut self,
        table_start: usize,
        row: usize,
        col: usize,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        self.buffer.collapse(crate::buffer::clamp_boundary(
            &self.buffer.text.clone(),
            offset,
        ));
        self.table_nav = Some(TableNav {
            table_start,
            row,
            col,
        });
        cx.notify();
    }

    /// Horizontal arrow handling at table edges (preview widget only):
    /// stepping left/right from just outside the widget — or from a
    /// raw pipe/space offset inside it — lands in the nearest cell
    /// instead of traversing invisible punctuation. Returns `true`
    /// when the keystroke was consumed.
    fn enter_table_step(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        if self.source_mode {
            return false;
        }
        self.ensure_decorations();
        let caret = self.buffer.cursor();
        let text = self.buffer.text.clone();
        let doc = match self.document.clone() {
            Some(d) => d,
            None => return false,
        };
        // Candidate tables: caret inside the table's line span, or on
        // the line directly above (forward) / below (backward).
        for table in doc.tables() {
            let Some(first_row) = table.rows().next() else {
                continue;
            };
            let tstart = u32::from(orgcst::AstNode::range(&first_row).start()) as usize;
            let Some(last_row) = table.rows().last() else {
                continue;
            };
            let last_start = u32::from(orgcst::AstNode::range(&last_row).start()) as usize;
            let last_end = text[last_start..]
                .find('\n')
                .map(|i| last_start + i)
                .unwrap_or(text.len());
            let inside = caret >= tstart && caret <= last_end;
            let above = forward
                && caret + 1 < text.len()
                && text.as_bytes().get(caret) == Some(&b'\n')
                && tstart == caret + 1;
            let below = !forward
                && caret > 0
                && text.as_bytes().get(caret - 1) == Some(&b'\n')
                && last_end + 1 == caret;
            if !inside && !above && !below {
                continue;
            }
            let cells = self.table_all_cells(tstart);
            if cells.is_empty() {
                return false;
            }
            // Already inside a cell: let the normal handler run.
            // (This must come before the searches below: in the
            // last cell there is no cell starting at/after the
            // caret, and in the first cell none ending at/before
            // it — neither must read as "past the cell".)
            if cells
                .iter()
                .any(|(_, _, (rs, re))| caret >= *rs && caret <= *re)
            {
                return false;
            }
            if forward {
                // First cell boundary at or after the caret.
                if let Some((row, col, (rs, _))) =
                    cells.iter().find(|(_, _, (rs, _))| *rs >= caret).copied()
                {
                    self.set_table_edit_caret(tstart, row, col, rs, cx);
                    return true;
                }
                if inside {
                    // Past the last cell: exit to the next line start.
                    let off = text[caret..]
                        .find('\n')
                        .map(|i| caret + i + 1)
                        .unwrap_or(text.len());
                    self.table_nav = None;
                    self.buffer.collapse(off);
                    cx.notify();
                    return true;
                }
                return false;
            } else {
                if let Some((row, col, (_, re))) = cells
                    .iter()
                    .rev()
                    .find(|(_, _, (_, re))| *re <= caret)
                    .copied()
                {
                    self.set_table_edit_caret(tstart, row, col, re, cx);
                    return true;
                }
                if inside {
                    // Before the first cell: exit to the previous line end.
                    let off = if tstart > 0 && text.as_bytes()[tstart - 1] == b'\n' {
                        tstart - 1
                    } else {
                        tstart
                    };
                    self.table_nav = None;
                    self.buffer.collapse(off);
                    cx.notify();
                    return true;
                }
                return false;
            }
        }
        false
    }

    /// Previous/next (addr_row, col) in table reading order.
    fn table_neighbor(
        &self,
        table_start: usize,
        row: usize,
        col: usize,
        forward: bool,
    ) -> Option<(usize, usize)> {
        let rows = self.table_data_rows(table_start);
        neighbor_in_rows(&rows, row, col, forward)
    }

    pub fn table_at_caret(&mut self) -> Option<(usize, usize)> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        let caret = self.buffer.cursor();
        for table in doc.tables() {
            let ts = {
                let r = table.range();
                u32::from(r.start()) as usize
            };
            // In-table means on an actual grid-row line: the orgcst
            // table range also spans trailing blank lines, and a
            // caret there is NOT in the table (RET must make a plain
            // newline, not a table row).
            let start = table
                .rows()
                .next()
                .map(|r| u32::from(r.range().start()) as usize)
                .unwrap_or(ts);
            let mut row_idx = 0usize;
            for row in table.rows() {
                let r = row.range();
                let row_start = u32::from(r.start()) as usize;
                let line_end = self.buffer.text[row_start..]
                    .find('\n')
                    .map(|i| row_start + i)
                    .unwrap_or(self.buffer.text.len());
                if caret >= row_start && caret <= line_end {
                    return Some((start, row_idx));
                }
                row_idx += 1;
            }
        }
        None
    }

    /// `(table_start, line_start)` when the caret is on one of a
    /// table's `#+TBLFM:` lines (the lines directly after the grid).
    pub fn tblfm_at_caret(&mut self) -> Option<(usize, usize)> {
        self.ensure_decorations();
        let doc = self.document.as_ref()?;
        let caret = self.buffer.cursor();
        for table in doc.tables() {
            let tstart = table
                .rows()
                .next()
                .map(|r| u32::from(orgcst::AstNode::range(&r).start()) as usize)
                .unwrap_or(u32::from(table.range().start()) as usize);
            for kw in table.formulas() {
                let r = orgcst::AstNode::range(&kw);
                let (s, e) = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
                if caret >= s && caret <= e {
                    return Some((tstart, s));
                }
            }
        }
        None
    }

    /// The caret's table context, if any (see [`TableContext`]).
    pub fn table_context_at_caret(&mut self) -> Option<TableContext> {
        if let Some((table_start, line_start)) = self.tblfm_at_caret() {
            return Some(TableContext::FormulaLine {
                table_start,
                line_start,
            });
        }
        if let Some((table_start, addr_row, col, _)) = self.table_cell_at_caret() {
            return Some(TableContext::Cell {
                table_start,
                addr_row,
                col,
            });
        }
        self.table_at_caret()
            .map(|(table_start, addr_row)| TableContext::GridRow {
                table_start,
                addr_row,
            })
    }

    fn poke_sb(&mut self, cx: &mut Context<Self>) {
        if self.sb_vis.poke() {
            crate::scrollbar::schedule_fade(cx, move |v| &mut v.sb_vis);
        }
    }

    /// Thumb `(top, len, viewport, total, track_top)` in window px from
    /// the last laid-out frame, for the overlay scrollbar.
    fn sb_geo(&self) -> Option<(f32, f32, f32, f32, f32)> {
        let cache = self.last_layout.as_ref()?;
        let viewport = f32::from(cache.bounds.bottom() - cache.bounds.top());
        let (top, len) = crate::scrollbar::thumb_geometry(
            viewport,
            cache.total_height,
            self.scroll_y,
            crate::scrollbar::MIN_THUMB,
        )?;
        Some((
            top,
            len,
            viewport,
            cache.total_height,
            f32::from(cache.bounds.origin.y),
        ))
    }

    fn on_sb_down(&mut self, ev: &MouseDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if let Some((top, len, _, _, track_top)) = self.sb_geo() {
            let grab = f32::from(ev.position.y) - (track_top + top);
            if (-2.0..=len + 2.0).contains(&grab) {
                self.sb_drag = Some(grab);
                self.sb_vis.set_dragging(true);
                self.poke_sb(cx);
                cx.notify();
            }
        }
        cx.stop_propagation();
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, _w: &mut Window, cx: &mut Context<Self>) {
        // Precise deltas (trackpad) follow the platform's natural
        // scrolling convention via the platform sign (macOS reads
        // the system preference; Linux/libinput is already
        // positive-down). Wheel lines (mouse) are normalized by
        // the platform wheel sign: traditional direction on Linux
        // (GPUI's Linux axis sign is opposite to macOS's), and on
        // macOS left as GPUI delivers them.
        let dy = match ev.delta {
            ScrollDelta::Pixels(p) => f32::from(p.y) * self.service.scroll_delta_sign(),
            ScrollDelta::Lines(p) => f32::from(p.y) * 40.0 * self.service.scroll_wheel_sign(),
        };
        self.scroll_y = (self.scroll_y + dy).max(0.0);
        self.poke_sb(cx);
        cx.notify();
    }

    // -- line building --------------------------------------------------------------

    fn font_size_for(&self, line: &LineDeco) -> (f32, f32) {
        // Greater-block marker lines (label chip or raw begin/end)
        // use the meta size, like comment-block header lines; the
        // body keeps the text size.
        if matches!(
            line.block,
            BlockClass::GreaterBlock { .. } | BlockClass::CenterBlock { .. }
        ) && line.segs.first().is_some_and(|s| {
            matches!(
                s.style,
                RunStyle::MetaMono
                    | RunStyle::MetaChip
                    | RunStyle::NoteChip
                    | RunStyle::WarningChip
                    | RunStyle::TipChip
            )
        }) {
            return (13.5, 20.0);
        }
        match line.block {
            BlockClass::Heading { level, .. } => {
                let s = match level {
                    1 => 26.0,
                    2 => 21.0,
                    3 => 18.0,
                    4 => 16.5,
                    _ => 16.0,
                };
                (s, s * 1.35)
            }
            BlockClass::SrcBody
            | BlockClass::DrawerBody
            | BlockClass::DrawerHeader
            | BlockClass::SrcHeader
            | BlockClass::CommentBlock
            | BlockClass::ExportHeader
            | BlockClass::ExportBody
            | BlockClass::DynamicHeader
            | BlockClass::LatexBlock
            | BlockClass::FixedWidth
            | BlockClass::CommentLine
            | BlockClass::ClockLine => (13.5, 20.0),
            BlockClass::Keyword => (13.5, 20.0),
            BlockClass::Planning { .. } => (15.0, 22.0),
            BlockClass::HorizontalRule => (13.0, 18.0),
            _ => (16.0, 24.0),
        }
    }

    fn run_style(
        &self,
        style: RunStyle,
        block: BlockClass,
    ) -> (gpui::Font, Hsla, Option<Hsla>, Option<UnderlineStyle>, bool) {
        let t = &self.theme;
        // Source mode renders everything in the monospace font.
        let mono = self.source_mode
            || matches!(
                style,
                RunStyle::Mono
                    | RunStyle::MonoMuted
                    | RunStyle::MonoString
                    | RunStyle::MonoComment
                    | RunStyle::MonoNumber
                    | RunStyle::MonoKeyword
                    | RunStyle::MetaChip
                    | RunStyle::MetaMono
                    | RunStyle::Code
                    | RunStyle::Syntax(_)
            )
            || matches!(block, BlockClass::SrcBody | BlockClass::DrawerBody);
        let base_font = if mono {
            mono_font(FontWeight::NORMAL)
        } else {
            match style {
                RunStyle::Heading(_) | RunStyle::Bold => {
                    font(crate::theme::DOC_FONT, FontWeight::BOLD)
                }
                _ => font(crate::theme::DOC_FONT, FontWeight::NORMAL),
            }
        };
        let italic = matches!(style, RunStyle::Italic);
        let mut f = base_font;
        if italic {
            f.style = gpui::FontStyle::Italic;
        }
        let (color, bg, underline, strike) = match style {
            RunStyle::Body | RunStyle::Heading(_) => (t.ink, None, None, false),
            RunStyle::Bold => (t.ink, None, None, false),
            RunStyle::Italic => (t.ink, None, None, false),
            RunStyle::Underline => (
                t.ink,
                None,
                Some(UnderlineStyle {
                    color: None,
                    thickness: px(1.0),
                    wavy: false,
                }),
                false,
            ),
            RunStyle::Strike => (t.ink, None, None, true),
            RunStyle::Muted | RunStyle::SrcHeader => (t.muted, None, None, false),
            RunStyle::Faint => (t.faint, None, None, false),
            RunStyle::Mono => (t.ink, Some(t.code_bg), None, false),
            RunStyle::MonoMuted => (t.muted, Some(t.code_bg), None, false),
            RunStyle::MonoString => (t.accent, Some(t.code_bg), None, false),
            RunStyle::MonoComment => (t.faint, Some(t.code_bg), None, false),
            RunStyle::MonoNumber => (t.accent, Some(t.code_bg), None, false),
            RunStyle::MonoKeyword => (t.todo_active, Some(t.code_bg), None, false),
            RunStyle::Syntax(role) => {
                let p = &t.syntax;
                let color = match role {
                    SyntaxRole::Comment => p.comment,
                    SyntaxRole::String => p.string,
                    SyntaxRole::Keyword => p.keyword,
                    SyntaxRole::Number => p.number,
                    SyntaxRole::Type => p.type_,
                    SyntaxRole::Function => p.function,
                    SyntaxRole::Variable => p.variable,
                    SyntaxRole::Constant => p.constant,
                    SyntaxRole::Support => p.support,
                    SyntaxRole::Default => t.ink,
                };
                (color, Some(t.code_bg), None, false)
            }
            RunStyle::Code => (t.ink, Some(t.code_bg), None, false),
            RunStyle::TodoActive => (t.accent_contrast, Some(t.accent), None, false),
            RunStyle::TodoDone => (t.accent_contrast, Some(t.todo_done), None, false),
            RunStyle::PriorityChip | RunStyle::PlanningChip | RunStyle::TimestampChip => {
                (t.accent, Some(t.chip_bg), None, false)
            }
            RunStyle::TagChip | RunStyle::CookieChip => (t.ink, Some(t.chip_bg), None, false),
            RunStyle::LinkText => (
                t.accent,
                None,
                Some(UnderlineStyle {
                    color: Some(t.accent),
                    thickness: px(1.0),
                    wavy: false,
                }),
                false,
            ),
            RunStyle::LinkPathRaw => (t.muted, None, None, false),
            RunStyle::Checkbox => (t.accent, Some(t.chip_bg), None, false),
            RunStyle::MetaChip => (t.muted, Some(t.chip_bg), None, false),
            RunStyle::MetaMono => (t.muted, None, None, false),
            RunStyle::NoteChip => (t.accent, Some(t.chip_bg), None, false),
            RunStyle::WarningChip => (t.error, Some(t.chip_bg), None, false),
            RunStyle::TipChip => (t.tip, Some(t.chip_bg), None, false),
        };
        (f, color, bg, underline, strike)
    }

    /// Style of the segment holding the caret, when the caret is on
    /// this line (drives the caret color baked into the visual).
    fn caret_style_for(&self, line: &LineDeco) -> Option<RunStyle> {
        let caret = self.buffer.cursor();
        if caret >= line.src_start && caret <= line.src_end {
            line.segs
                .iter()
                .find(|seg| caret >= seg.src_start && caret <= seg.src_end)
                .map(|seg| seg.style)
        } else {
            None
        }
    }

    /// Offset-relative cache key for a line's shaped visual: content
    /// hash plus a hash of segment displays/styles/widgets at
    /// line-relative ranges, block class (offsets relative), source
    /// mode and line-relative spell ranges. Absolute offsets, line
    /// index and caret position are deliberately excluded — see
    /// `ShapeEntry` (an edit above a line must not invalidate its
    /// shaped glyphs, only re-pin them to the shifted offsets).
    fn shape_key(&self, line: &LineDeco, content_w: f32) -> (u64, u64, u32) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.buffer.text[line.src_start..line.src_end].hash(&mut h);
        let text_hash = h.finish();
        // The segment hash must capture the *per-element* reveal
        // state, not just "caret somewhere on this line": moving
        // the caret from the title onto the TODO keyword (or a tag)
        // changes the segment display strings, so stale chip
        // visuals are not reused.
        let mut sh = std::collections::hash_map::DefaultHasher::new();
        block_rel_key(line.block, line.src_start).hash(&mut sh);
        for seg in &line.segs {
            (seg.src_start - line.src_start).hash(&mut sh);
            (seg.src_end - line.src_start).hash(&mut sh);
            seg.display.hash(&mut sh);
            seg.style.hash(&mut sh);
            seg.widget.hash(&mut sh);
        }
        self.source_mode.hash(&mut sh);
        for m in &self.spell {
            if m.start >= line.src_start && m.end <= line.src_end {
                (m.start - line.src_start).hash(&mut sh);
                (m.end - line.src_start).hash(&mut sh);
            }
        }
        (text_hash, sh.finish(), content_w.to_bits())
    }

    /// Height of a previously shaped line with this key, if any —
    /// lets viewport layout size off-screen lines without shaping.
    fn shaped_height(&self, key: &(u64, u64, u32)) -> Option<f32> {
        self.shape_cache.get(key).map(|e| e.template.height)
    }

    fn build_text_visual(
        &mut self,
        line_idx: usize,
        line: &LineDeco,
        window: &mut Window,
        content_w: f32,
    ) -> Rc<TextVisual> {
        let cache_key = self.shape_key(line, content_w);
        self.build_text_visual_key(line_idx, line, window, content_w, cache_key)
    }

    fn build_text_visual_key(
        &mut self,
        line_idx: usize,
        line: &LineDeco,
        window: &mut Window,
        content_w: f32,
        cache_key: (u64, u64, u32),
    ) -> Rc<TextVisual> {
        // Cache hit: reuse the pinned instantiation when offsets,
        // index, block and caret style all match; otherwise re-pin
        // the template to this line's offsets (cheap: shared glyph
        // rows, rebased source tables) instead of reshaping. This
        // is what keeps typing from reshaping every line below the
        // edit, whose absolute offsets all shift by the edit delta.
        let caret_style_cur = self.caret_style_for(line);
        if let Some(entry) = self.shape_cache.get(&cache_key) {
            let template = entry.template.clone();
            let pinned = entry.pinned.clone();
            if pinned.src_start == line.src_start
                && pinned.line_idx == line_idx
                && pinned.caret_style == caret_style_cur
                && pinned.block == line.block
            {
                return pinned;
            }
            let adjusted = adjust_visual(&template, line_idx, line, caret_style_cur);
            if let Some(entry) = self.shape_cache.get_mut(&cache_key) {
                entry.pinned = adjusted.clone();
            }
            return adjusted;
        }
        let (font_size, line_height) = self.font_size_for(line);
        // Build display text + runs + mapping from segments.
        let mut display = String::new();
        let mut runs: Vec<TextRun> = Vec::new();
        let mut disp_points: Vec<(usize, usize)> = Vec::new();
        let mut breakpoints: Vec<(usize, usize)> = Vec::new();
        let spell_ranges: Vec<(usize, usize)> = self
            .spell
            .iter()
            .filter(|m| m.start >= line.src_start && m.end <= line.src_end)
            .map(|m| (m.start, m.end))
            .collect();
        for seg in &line.segs {
            breakpoints.push((seg.src_start, display.len()));
            let expanded = expand_tabs(&seg.display);
            let seg_disp_start = display.len();
            // Per-display-BYTE source mapping points (char starts);
            // expanded to a byte-indexed table after the loop. Indexing
            // by char ordinal instead shifts the caret right on
            // multi-byte (e.g. Ukrainian) text.
            // Plain segments (display == source slice) map exactly by
            // lockstep; transformed segments (chips, humanized
            // timestamps) have no char correspondence and keep the
            // proportional approximation — their endpoints still come
            // from breakpoints, and spell runs never split them (see
            // the spell branch below).
            let plain = seg.display == self.buffer.text[seg.src_start..seg.src_end];
            if plain {
                let mut dp = seg_disp_start;
                let mut sp = seg.src_start;
                for ch in seg.display.chars() {
                    if ch == '\t' {
                        // The four expansion spaces all belong to the tab.
                        for k in 0..4 {
                            disp_points.push((dp + k, sp));
                        }
                        dp += 4;
                    } else {
                        disp_points.push((dp, sp));
                        dp += ch.len_utf8();
                    }
                    sp += ch.len_utf8();
                }
            } else {
                for (di, _ch) in expanded.char_indices() {
                    let frac = if expanded.len() == 0 {
                        0
                    } else {
                        di * (seg.src_end - seg.src_start) / expanded.len().max(1)
                    };
                    disp_points.push((seg_disp_start + di, seg.src_start + frac));
                }
            }
            display.push_str(&expanded);
            if expanded.is_empty() {
                // Zero-length runs disturb GPUI shaping (phantom offset
                // at line start); hidden segments contribute no glyphs.
                continue;
            }
            // Runs (split at spell ranges for plain body/code segments).
            let (font, color, bg, underline, strike) = self.run_style(seg.style, line.block);
            let spell_parts = spell_splits(seg, &spell_ranges);
            if spell_parts.is_empty() {
                runs.push(TextRun {
                    len: expanded.len(),
                    font: font.clone(),
                    color,
                    background_color: bg,
                    underline,
                    strikethrough: if strike {
                        Some(gpui::StrikethroughStyle {
                            color: None,
                            thickness: px(1.0),
                        })
                    } else {
                        None
                    },
                });
            } else {
                // Byte-accurate version: spell ranges are source ranges;
                // map proportionally through this segment.
                let seg_src_len = (seg.src_end - seg.src_start).max(1);
                let mut points: Vec<(usize, bool)> = vec![(seg.src_start, false)];
                for (s, e) in &spell_ranges {
                    let (s, e) = (*s.max(&seg.src_start), *e.min(&seg.src_end));
                    if e > s && s >= seg.src_start && e <= seg.src_end {
                        points.push((s, true));
                        points.push((e, false));
                    }
                }
                points.push((seg.src_end, false));
                points.sort();
                points.dedup();
                for w in points.windows(2) {
                    let (a_src, on) = w[0];
                    let (b_src, _) = w[1];
                    if b_src <= a_src {
                        continue;
                    }
                    // Source byte offset -> display byte offset within
                    // this segment. Plain segments map exactly
                    // (tabs!); transformed ones fall back to
                    // proportional + boundary clamp. Proportional
                    // alone can land mid-char and panics GPUI shaping
                    // (crash_1.log) — never emit that.
                    let map_rel = |src_off: usize| -> usize {
                        if plain {
                            if let Some(d) = disp_offset_for_src(&seg.display, &expanded, src_off) {
                                return d;
                            }
                        }
                        crate::buffer::clamp_boundary(
                            &expanded,
                            src_off * expanded.len() / seg_src_len,
                        )
                    };
                    let a_rel = map_rel(a_src - seg.src_start);
                    let b_rel = map_rel(b_src - seg.src_start);
                    if b_rel <= a_rel {
                        continue;
                    }
                    let a_disp = seg_disp_start + a_rel;
                    let b_disp = seg_disp_start + b_rel;
                    runs.push(TextRun {
                        len: b_disp.saturating_sub(a_disp),
                        font: font.clone(),
                        color,
                        background_color: bg,
                        underline: if on {
                            Some(UnderlineStyle {
                                color: Some(self.theme.error),
                                thickness: px(1.0),
                                wavy: true,
                            })
                        } else {
                            underline
                        },
                        strikethrough: if strike {
                            Some(gpui::StrikethroughStyle {
                                color: None,
                                thickness: px(1.0),
                            })
                        } else {
                            None
                        },
                    });
                }
            }
        }
        breakpoints.push((line.src_end, display.len()));
        disp_points.push((display.len(), line.src_end));
        let mut disp_to_src: Vec<usize> = vec![line.src_start; display.len() + 1];
        {
            let mut pi = 0usize;
            for d in 0..=display.len() {
                while pi + 1 < disp_points.len() && disp_points[pi + 1].0 <= d {
                    pi += 1;
                }
                if let Some(&(_, src)) = disp_points.get(pi) {
                    disp_to_src[d] = src;
                }
            }
            if let Some(&(_, last_src)) = disp_points.last() {
                disp_to_src[display.len()] = last_src;
            }
        }
        // Defense in depth: GPUI slices `display` at cumulative run
        // ends and panics on a mid-char boundary (crash_1.log). Snap
        // every boundary to a char boundary and drop empty pieces.
        {
            let lens: Vec<usize> = runs.iter().map(|r| r.len).collect();
            let fixed = sanitize_run_lens(&display, &lens);
            if fixed != lens {
                let mut it = fixed.into_iter();
                let mut kept: Vec<TextRun> = Vec::with_capacity(runs.len());
                for mut r in runs {
                    if let Some(l) = it.next() {
                        r.len = l;
                        kept.push(r);
                    }
                }
                runs = kept;
            }
            debug_assert!(
                runs.iter().map(|r| r.len).sum::<usize>() == display.len() || display.is_empty()
            );
        }
        // Marked (IME) range underline is applied by splitting runs after
        // the fact is complex; the marked text is painted with underline
        // via a quad in paint instead (see EditorElement::paint).
        // Block indent/centering are live-mode presentation only:
        // source mode lays every line out at the left margin.
        let indent_px = if self.source_mode {
            0.0
        } else {
            indent_for_block(line.block)
        };
        let centered = matches!(line.block, BlockClass::CenterBlock { .. }) && !self.source_mode;
        // List-item continuation: shift the whole line by the shaped
        // width of the parent item's prefix (`1. `, `- [ ] `, …) so
        // its text aligns strictly under the item text — scaled by
        // this line's actual leading whitespace (see
        // `scaled_cont_px`), so deleting a space shifts the text.
        // Lines whose leading whitespace is painted as-is (not
        // trimmed: src bodies etc.) get no synthetic shift on top.
        let cont_px = if self.source_mode {
            0.0
        } else if let Some((pls, pts)) = line.cont_indent {
            if pts > pls && pts <= self.buffer.text.len() {
                // Cross-line item text: measure only the final
                // line's segment (see cont_prefix_start).
                let pls = cont_prefix_start(&self.buffer.text, pls, pts);
                let slice = self.buffer.text[pls..pts].to_string();
                let (font, _, _, _, _) = self.run_style(RunStyle::Body, BlockClass::Body);
                let run = TextRun {
                    len: slice.len(),
                    font,
                    color: gpui::black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = window.text_system().shape_line(
                    SharedString::from(slice.clone()),
                    px(font_size),
                    &[run],
                    None,
                );
                let full_px = f32::from(shaped.x_for_index(slice.len()));
                let first_src = disp_to_src.first().copied().unwrap_or(line.src_start);
                if first_src <= line.src_start {
                    0.0
                } else {
                    let src_line = &self.buffer.text[line.src_start..line.src_end];
                    let trimmed_chars = src_line
                        .chars()
                        .take_while(|c| *c == ' ' || *c == '\t')
                        .count();
                    scaled_cont_px(full_px, trimmed_chars, slice.chars().count())
                }
            } else {
                0.0
            }
        } else {
            0.0
        };
        // Hanging-indent anchor (list item text column): the same
        // exact inverse mapping caret painting uses (see src_to_disp).
        let hang_disp: Option<usize> = line.hang_src.map(|hs| {
            if disp_to_src.len() <= 1 {
                0
            } else {
                disp_to_src
                    .partition_point(|&s| s < hs)
                    .min(disp_to_src.len() - 1)
            }
        });
        let rows: Vec<Rc<VisualRow>> = if display.is_empty() {
            Vec::new()
        } else {
            let full = window.text_system().shape_line(
                SharedString::from(display.clone()),
                px(font_size),
                &runs,
                None,
            );
            // Own soft-wrap over glyph x positions: explicit fragments
            // make caret/selection/click math exact (GPUI WrappedLine
            // position semantics fought us at every wrap boundary).
            let len = display.len();
            let x_at = |b: usize| f32::from(full.x_for_index(b));
            let total_w = x_at(len);
            let hang_x = hang_disp.map(|hd| x_at(hd.min(len)).min(total_w));
            let effective_w = (content_w - indent_px - cont_px - hang_x.unwrap_or(0.0)).max(1.0);
            let mut specs: Vec<(usize, usize)> = Vec::new();
            let mut row_start = 0usize;
            while row_start < len {
                if total_w - x_at(row_start) <= effective_w {
                    specs.push((row_start, len));
                    break;
                }
                let mut best: Option<usize> = None;
                let mut hard: Option<usize> = None;
                let mut prev_was_space = false;
                for (bi, ch) in display[row_start..].char_indices() {
                    let abs = row_start + bi + ch.len_utf8();
                    if x_at(abs) - x_at(row_start) <= effective_w {
                        hard = Some(abs);
                        if (ch == ' ' || ch == '-') && !prev_was_space {
                            best = Some(abs);
                        }
                        prev_was_space = ch == ' ';
                    } else {
                        break;
                    }
                }
                let brk = best.or(hard).unwrap_or_else(|| {
                    let n = display[row_start..]
                        .chars()
                        .next()
                        .map(|c| c.len_utf8())
                        .unwrap_or(1);
                    row_start + n
                });
                specs.push((row_start, brk));
                row_start = brk;
                while row_start < len && display.as_bytes()[row_start] == b' ' {
                    row_start += 1;
                }
                if row_start >= len {
                    break;
                }
            }
            if specs.is_empty() {
                specs.push((0, len));
            }
            let mut rows: Vec<Rc<VisualRow>> = Vec::new();
            let mut rest: Option<gpui::ShapedLine> = Some(full);
            let mut consumed = 0usize;
            for (ri, (rs, re)) in specs.into_iter().enumerate() {
                let Some(mut cur) = rest.take() else { break };
                if rs > consumed {
                    let (_discard, r) = cur.split_at(rs - consumed);
                    consumed = rs;
                    cur = r;
                }
                let (frag, r) = cur.split_at(re - consumed);
                let width = f32::from(frag.width());
                let mut x_offset = indent_px + cont_px;
                if ri > 0 {
                    x_offset += hang_x.unwrap_or(0.0);
                }
                if centered {
                    x_offset += ((content_w - x_offset - width).max(0.0)) / 2.0;
                }
                rows.push(Rc::new(VisualRow {
                    disp_start: rs,
                    disp_end: re,
                    line: Rc::new(frag),
                    width,
                    x_offset,
                }));
                consumed = re;
                rest = Some(r);
            }
            rows
        };
        let caret_style = {
            let caret = self.buffer.cursor();
            line.segs
                .iter()
                .find(|seg| caret >= seg.src_start && caret <= seg.src_end)
                .map(|seg| seg.style)
        };
        let height = if rows.is_empty() {
            line_height
        } else {
            rows.len() as f32 * line_height
        };
        let visual = Rc::new(TextVisual {
            line_idx,
            rows,
            line_height,
            disp_to_src: Rc::new(disp_to_src),
            breakpoints: Rc::new(breakpoints),
            src_start: line.src_start,
            src_end: line.src_end,
            height,
            block: line.block,
            caret_style,
            base_x_offset: indent_px + cont_px,
            cont_px,
        });
        self.shape_cache.insert(
            cache_key,
            ShapeEntry {
                template: visual.clone(),
                pinned: visual.clone(),
            },
        );
        visual
    }

    fn image_line_info(&self, line: &LineDeco) -> Option<ImageLineInfo> {
        // Precomputed per text change in `compute_image_lines`
        // (was: walk every link for every line on every frame).
        self.image_lines.get(&line.src_start).cloned()
    }

    fn table_cache_key(
        &self,
        table_start: usize,
        table_end: usize,
        content_w: f32,
    ) -> (usize, u64, u32) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.buffer.text[table_start..table_end].hash(&mut h);
        (table_start, h.finish(), content_w.to_bits())
    }

    fn cached_table_height(
        &self,
        table_start: usize,
        table_end: usize,
        content_w: f32,
    ) -> Option<f32> {
        let key = self.table_cache_key(table_start, table_end, content_w);
        self.table_visual_cache
            .get(&key)
            .map(|tv| tv.row_heights.iter().sum::<f32>() + 8.0)
    }

    /// Table visual with caching: recomputed only when the table's
    /// own source slice or the column width changes (was: full
    /// doc-objects walks per table on every frame).
    fn table_visual(
        &mut self,
        table_start: usize,
        table_end: usize,
        content_w: f32,
    ) -> Option<Rc<TableVisual>> {
        let key = self.table_cache_key(table_start, table_end, content_w);
        if let Some(tv) = self.table_visual_cache.get(&key) {
            return Some(tv.clone());
        }
        let tv = self.compute_table_visual(table_start, content_w)?;
        if self.table_visual_cache.len() > 32 {
            self.table_visual_cache.clear();
        }
        self.table_visual_cache.insert(key, tv.clone());
        Some(tv)
    }

    /// Estimated height for a never-shaped line: wrapped-row count
    /// from visible display length at the line's font size. Only
    /// used for off-screen lines; replaced by the real height once
    /// the line is scrolled into the shaped range.
    fn estimate_text_height(&self, line: &LineDeco, content_w: f32) -> f32 {
        let (font_size, line_height) = self.font_size_for(line);
        let chars: usize = line
            .segs
            .iter()
            .map(|s| {
                s.display
                    .chars()
                    .map(|c| if c == '\t' { 4 } else { 1 })
                    .sum::<usize>()
            })
            .sum();
        if chars == 0 {
            return line_height;
        }
        let cpl = (content_w / (font_size * 0.52)).max(1.0);
        line_height * ((chars as f32 / cpl).ceil().max(1.0))
    }

    /// Display size for an image path, from cached intrinsic
    /// dimensions (the header is read once, not per frame).
    fn image_disp_size(&mut self, path: &std::path::Path, content_w: f32) -> Option<(f32, f32)> {
        if let Some(&(iw, ih)) = self.image_size_cache.get(path) {
            return Some(image_disp(iw, ih, content_w));
        }
        let (iw, ih) = image_dimensions(path)?;
        if iw == 0 || ih == 0 {
            return None;
        }
        let (iw, ih) = (iw as f32, ih as f32);
        self.image_size_cache.insert(path.to_path_buf(), (iw, ih));
        Some(image_disp(iw, ih, content_w))
    }

    fn compute_table_visual(&self, table_start: usize, content_w: f32) -> Option<Rc<TableVisual>> {
        let grid = self.table_grid(table_start)?;
        let cols = grid.cols.max(1);
        // Per all-rows-index raw content ranges per cell (None for
        // rules) + markup spans, for styled cell rendering and for
        // measuring visible (marker-free) cell widths below.
        let cell_ranges: Vec<Option<Vec<(usize, usize)>>> = {
            let doc = self.document.as_ref()?;
            let table = doc.tables().find(|t| {
                t.rows()
                    .next()
                    .map(|r| u32::from(orgcst::AstNode::range(&r).start()) as usize == table_start)
                    .unwrap_or(false)
            })?;
            table
                .rows()
                .map(|row| {
                    if row.is_rule() {
                        None
                    } else {
                        Some(
                            row.cells()
                                .map(|c| {
                                    let r = c.content_range();
                                    (u32::from(r.start()) as usize, u32::from(r.end()) as usize)
                                })
                                .collect(),
                        )
                    }
                })
                .collect()
        };
        let markups: Vec<MarkupSpan> = match self.document.as_ref() {
            Some(doc) => table_markup_spans(doc, &self.buffer.text),
            None => Vec::new(),
        };
        let links: Vec<LinkSpan> = match self.document.as_ref() {
            Some(doc) => table_link_spans(doc, &self.buffer.text),
            None => Vec::new(),
        };
        // Column cookies from the first separator (rule) row.
        let mut cookies = vec![ColCookie::default(); cols];
        if let Some(rule) = grid.rows.iter().find(|r| r.rule) {
            let line = &self.buffer.text[rule.range.0..rule.range.1];
            let body = line.trim().trim_start_matches('|').trim_end_matches('|');
            for (ci, seg) in body.split('+').enumerate() {
                if ci < cols {
                    cookies[ci] = parse_cookie_segment(seg);
                }
            }
        }
        // Cookies may live in any cell (top cookie row, header cell,
        // …): fill columns the separator didn't specify, first wins.
        for row in &grid.rows {
            if row.rule {
                continue;
            }
            for (ci, cell) in row.cells.iter().enumerate() {
                if ci < cols && cookies[ci].align.is_none() && cookies[ci].width.is_none() {
                    if let Some(tok) = find_cookie_token(cell) {
                        cookies[ci] = parse_cookie_segment(&tok);
                    }
                }
            }
        }
        // Effective alignment: cookie wins; otherwise numeric-majority
        // columns right-align (org-table-align rule). The header row
        // (first data row when a rule follows) doesn't vote.
        let header_addr = grid
            .rows
            .iter()
            .position(|r| !r.rule)
            .filter(|&i| grid.rows.get(i + 1).map(|r| r.rule).unwrap_or(false))
            .map(|i| grid.rows[i].addr_row);
        let mut aligns = Vec::with_capacity(cols);
        for c in 0..cols {
            if let Some(a) = cookies[c].align {
                aligns.push(a);
                continue;
            }
            let mut numeric = 0usize;
            let mut nonempty = 0usize;
            for row in &grid.rows {
                if row.rule || Some(row.addr_row) == header_addr {
                    continue;
                }
                if let Some(v) = row.cells.get(c) {
                    let t = v.trim().trim_end_matches('%');
                    if !t.is_empty() {
                        nonempty += 1;
                        if t.replace(',', "").parse::<f64>().is_ok() {
                            numeric += 1;
                        }
                    }
                }
            }
            aligns.push(if nonempty > 0 && numeric * 2 >= nonempty {
                ColAlign::Right
            } else {
                ColAlign::Left
            });
        }
        // Desired widths in px: a width cookie fixes its column at
        // N chars (the vertical line lands there); other columns
        // wish for their widest cell and share the leftover space.
        let mut desired = vec![48.0f32; cols];
        for c in 0..cols {
            if let Some(n) = cookies[c].width {
                desired[c] = (n as f32) * TABLE_CHAR_W + 16.0;
                continue;
            }
            let mut w = 8.0f32;
            for row in &grid.rows {
                if let Some(cell) = row.cells.get(c) {
                    let range = cell_ranges
                        .get(row.addr_row)
                        .and_then(|v| v.as_ref())
                        .and_then(|r| r.get(c))
                        .copied();
                    let visible =
                        cell_visible_text(&self.buffer.text, range, cell, &markups, &links);
                    w = w.max(UnicodeWidthStr::width(visible.as_str()) as f32);
                }
            }
            desired[c] = (w * TABLE_CHAR_W + 16.0).max(48.0);
        }
        let available = content_w.max(cols as f32 * 48.0);
        let total_desired: f32 = desired.iter().sum();
        let cookie_sum: f32 = (0..cols)
            .filter(|&c| cookies[c].width.is_some())
            .map(|c| desired[c])
            .sum();
        // Columns without a width cookie try to be equal: each
        // gets the same share of what the cookie columns leave
        // (scaled proportionally in the overflow case, where the
        // cookie columns themselves shrink).
        let overflow = total_desired > available;
        let flex_count = (0..cols).filter(|&c| cookies[c].width.is_none()).count();
        let cookie_taken = if overflow && total_desired > 0.0 {
            cookie_sum * available / total_desired
        } else {
            cookie_sum
        };
        let flex_share = if flex_count > 0 {
            ((available - cookie_taken) / flex_count as f32).max(48.0)
        } else {
            0.0
        };
        let mut col_widths = Vec::with_capacity(cols);
        for c in 0..cols {
            let cw = if cookies[c].width.is_some() {
                if overflow {
                    desired[c] * available / total_desired
                } else {
                    desired[c]
                }
            } else {
                flex_share
            };
            col_widths.push(cw.max(48.0));
        }
        let mut col_x = Vec::with_capacity(cols);
        let mut acc = 0.0f32;
        for cw in &col_widths {
            col_x.push(acc);
            acc += cw;
        }
        // Row heights: cells whose text exceeds their column's
        // wrap cap (cookie width, or the scaled-down allocated
        // width when the table overflows) wrap and grow the row.
        let caps: Vec<usize> = col_widths
            .iter()
            .map(|cw| col_cap_chars_for_width(*cw))
            .collect();
        let row_heights: Vec<f32> = grid
            .rows
            .iter()
            .map(|row| {
                if row.rule {
                    12.0
                } else {
                    let mut lines = 1usize;
                    for (ci, cell) in row.cells.iter().enumerate() {
                        if let Some(&cap) = caps.get(ci) {
                            let range = cell_ranges
                                .get(row.addr_row)
                                .and_then(|v| v.as_ref())
                                .and_then(|r| r.get(ci))
                                .copied();
                            let visible =
                                cell_visible_text(&self.buffer.text, range, cell, &markups, &links);
                            lines = lines.max(wrap_cell_text(&visible, cap).len());
                        }
                    }
                    (lines as f32 * 19.0 + 11.0).max(30.0)
                }
            })
            .collect();
        Some(Rc::new(TableVisual {
            table_start,
            grid,
            cell_ranges,
            col_widths,
            col_x,
            aligns,
            row_heights,
            markups,
            links,
            header_addr,
        }))
    }
}

fn expand_tabs(s: &str) -> String {
    if s.contains('\t') {
        s.replace('\t', "    ")
    } else {
        s.to_string()
    }
}

/// Exact byte offset in `expanded` (= `expand_tabs(display)`) for the
/// byte offset `off` into `display`. Valid only when `off` is a char
/// boundary of `display`: a tab advances 4 bytes in the expansion,
/// every other char its own UTF-8 length. Returns None when `off` is
/// not reachable (mid-char). This replaces proportional rescaling,
/// which lands inside multi-byte chars whenever a tab (or any other
/// length-changing step) makes the two lengths differ — the crash in
/// crash_1.log (`в` at display bytes 11..13, mapped end 12).
fn disp_offset_for_src(display: &str, expanded: &str, off: usize) -> Option<usize> {
    let mut src_pos = 0usize;
    let mut disp_pos = 0usize;
    for ch in display.chars() {
        if src_pos == off {
            return Some(disp_pos);
        }
        src_pos += ch.len_utf8();
        disp_pos += if ch == '\t' { 4 } else { ch.len_utf8() };
    }
    if src_pos == off && disp_pos == expanded.len() {
        return Some(disp_pos);
    }
    None
}

/// Start of the measurable prefix for a continuation line's
/// indent: `cont_indent` is (item_line_start, text_start), but when
/// the item's text begins on a later line (empty bullet line) that
/// range spans newlines — and GPUI's `shape_line` panics on
/// newlines (crash-2026-12-21). Measure only the final line's
/// segment (the text start's own indent) instead.
fn cont_prefix_start(text: &str, pls: usize, pts: usize) -> usize {
    match text.get(pls..pts).and_then(|s| s.rfind('\n')) {
        Some(i) => pls + i + 1,
        None => pls,
    }
}

/// Continuation shift for a line whose actual leading whitespace
/// is `trimmed_chars` characters: the full item-prefix width
/// (`full_px`, for `ref_chars` prefix characters) scaled by the
/// fraction present. The usual case (`trimmed == ref`, what
/// org-fill and RET produce) keeps the text strictly under the
/// item text; deleting one leading space visibly shifts the
/// line left by one step instead of leaving the synthetic
/// indent unchanged. A zero reference (empty measurable prefix)
/// falls back to the full width.
fn scaled_cont_px(full_px: f32, trimmed_chars: usize, ref_chars: usize) -> f32 {
    if ref_chars == 0 {
        full_px
    } else {
        full_px * trimmed_chars as f32 / ref_chars as f32
    }
}

/// Run lengths for `display` with every cumulative boundary snapped
/// down to a char boundary (and zero-length pieces dropped). The
/// final boundary always lands on `display.len()` so the lengths sum
/// to the shaped text. Defense in depth before `shape_line`: GPUI
/// slices the text at cumulative run ends and panics on mid-char cuts.
fn sanitize_run_lens(display: &str, lens: &[usize]) -> Vec<usize> {
    if display.is_empty() {
        return Vec::new();
    }
    let mut bounds: Vec<usize> = Vec::with_capacity(lens.len());
    let mut cum = 0usize;
    for &l in lens {
        cum = (cum + l).min(display.len());
        bounds.push(if cum < display.len() {
            crate::buffer::clamp_boundary(display, cum)
        } else {
            cum
        });
    }
    match bounds.last_mut() {
        Some(last) => *last = display.len(),
        None => return vec![display.len()],
    }
    let mut out = Vec::with_capacity(bounds.len());
    let mut prev = 0usize;
    for b in bounds {
        if b > prev {
            out.push(b - prev);
            prev = b;
        }
    }
    if out.is_empty() {
        out.push(display.len());
    }
    out
}

/// How long after the last edit the word under the caret stays
/// unflagged, so a word is only underlined once its input looks
/// finished (pause, space, or caret moved away).
const SPELL_QUIET: Duration = Duration::from_millis(600);

/// Misspellings to display: while the typing quiet period runs,
/// the one containing the caret (start..=end — caret at the word
/// end means its last letter was just typed) is hidden.
fn spell_visible(spell: Vec<Misspelling>, caret: usize, quiet: bool) -> Vec<Misspelling> {
    if !quiet {
        return spell;
    }
    spell
        .into_iter()
        .filter(|m| !(m.start <= caret && caret <= m.end))
        .collect()
}

/// Shift misspelling ranges (byte offsets into the pre-edit text)
/// through one edit `(start, old_end, new_end)`: ranges ending at or
/// before the edit stay, ranges starting at or after the old edit
/// end shift by the length delta, and ranges overlapping the edit
/// are dropped (the post-quiet recheck re-adds them if still wrong).
/// An insertion exactly at a word's start shifts the word (typing
/// before it); one exactly at its end leaves it unchanged.
fn remap_misspellings(spell: Vec<Misspelling>, edit: (usize, usize, usize)) -> Vec<Misspelling> {
    let (s, oe, ne) = edit;
    let delta = ne as i64 - oe as i64;
    spell
        .into_iter()
        .filter_map(|mut m| {
            if m.end <= s {
                Some(m)
            } else if m.start >= oe {
                m.start = (m.start as i64 + delta).max(0) as usize;
                m.end = ((m.end as i64 + delta).max(m.start as i64)) as usize;
                Some(m)
            } else {
                None
            }
        })
        .collect()
}

/// Byte edit `(start, end, replacement)` that puts `line` into the
/// header cluster of `text`: replaces the first `#+SPELL_LANGUAGES:`
/// before the first heading (dropping duplicates via a whole-text
/// rewrite), or inserts after the last leading `#+KEY:` line, or at
/// offset 0 when there is none.
fn spell_directive_edit(text: &str, line: &str) -> (usize, usize, String) {
    // (start, end-without-newline, next-start) per line.
    let mut lines: Vec<(usize, usize, usize)> = Vec::new();
    let mut off = 0usize;
    for piece in text.split_inclusive('\n') {
        let content_end = off + piece.len() - usize::from(piece.ends_with('\n'));
        lines.push((off, content_end, off + piece.len()));
        off += piece.len();
    }
    if text.is_empty() {
        lines.push((0, 0, 0));
    }
    let is_heading = |s: &str| s.starts_with("* ") || s.starts_with("*\t") || s.trim_end() == "*";
    let preamble_end = lines
        .iter()
        .find(|&&(s, e, _)| is_heading(&text[s..e]))
        .map(|&(s, _, _)| s)
        .unwrap_or(text.len());
    let spell_key = |s: &str| -> bool {
        let t = s.trim_start();
        let Some(rest) = t.strip_prefix("#+") else {
            return false;
        };
        match rest.split_once(':') {
            Some((k, _)) => k.trim().eq_ignore_ascii_case("SPELL_LANGUAGES"),
            None => false,
        }
    };
    let mut spell_lines: Vec<usize> = Vec::new();
    for (i, &(s, e, _)) in lines.iter().enumerate() {
        if e <= preamble_end && spell_key(&text[s..e]) {
            spell_lines.push(i);
        }
    }
    if spell_lines.len() == 1 {
        let (s, e, _) = lines[spell_lines[0]];
        return (s, e, line.to_string());
    }
    if spell_lines.len() > 1 {
        // Rare: rewrite the preamble, first directive replaced,
        // the rest dropped.
        let mut out = String::new();
        for (i, &(s, e, next)) in lines.iter().enumerate() {
            if spell_lines.contains(&i) {
                if i == spell_lines[0] {
                    out.push_str(line);
                    if next > e {
                        out.push('\n');
                    }
                }
                continue;
            }
            out.push_str(&text[s..next]);
        }
        return (0, text.len(), out);
    }
    // Insert after the last leading keyword line in the preamble.
    let mut insert_at = 0usize;
    for &(s, e, next) in &lines {
        if e > preamble_end {
            break;
        }
        let t = text[s..e].trim_start();
        if t.starts_with("#+") && t.contains(':') {
            insert_at = next;
        }
    }
    if insert_at == 0 {
        (0, 0, format!("{line}\n"))
    } else if text[..insert_at].ends_with('\n') {
        (insert_at, insert_at, format!("{line}\n"))
    } else {
        (insert_at, insert_at, format!("\n{line}\n"))
    }
}

fn spell_splits(seg: &Seg, ranges: &[(usize, usize)]) -> Vec<(usize, usize, bool)> {
    // Overlapping source ranges for this segment, clamped to it.
    // Non-empty means the caller must take the byte-accurate
    // run-splitting path (which paints misspellings with a wavy
    // underline); the per-piece flags are informational there.
    ranges
        .iter()
        .filter(|&&(s, e)| e > seg.src_start && s < seg.src_end)
        .map(|&(s, e)| (s.max(seg.src_start), e.min(seg.src_end), true))
        .collect()
}

fn src_to_disp(t: &TextVisual, offset: usize) -> usize {
    // Exact inverse of the disp->src table built at shape time
    // (per-char for plain segments, per-char proportional for
    // transformed ones — the same mapping click handling uses, so
    // caret, selection and clicks always agree). The previous
    // breakpoint interpolation computed
    // `(offset - s0) as f64 / (s1 - s0) * (d1 - d0)` and truncated
    // to `usize`: whenever the float product lands just below an
    // integer (e.g. 4/17*17 = 3.999…), the caret painted one
    // character short of its true position.
    let table = &t.disp_to_src;
    if table.len() <= 1 {
        return 0;
    }
    let offset = offset.max(t.src_start);
    table.partition_point(|&s| s < offset).min(table.len() - 1)
}

/// Everything follow-time link resolution needs about the link at
/// the caret, taken from the live parse (unsaved `#+LINK:` lines in
/// the buffer count, unlike a fresh read of the file).
pub struct LinkContext {
    pub start: usize,
    pub end: usize,
    /// Target as written in `raw_link()` form: bracket escapes
    /// resolved, angle brackets stripped, description excluded.
    pub raw_target: String,
    pub description: Option<String>,
    pub classified: orgcst::ClassifiedLink,
    /// `(key, template)` pairs from the document's `#+LINK:` lines.
    pub abbrevs: Vec<(String, String)>,
}

/// Parsed plain-list item on the caret's line (Org `org-return` input).
#[derive(Debug, Clone)]
pub struct ListInfo {
    pub line_start: usize,
    pub indent: String,
    /// Byte column (within the line) where item text starts.
    pub text_col: usize,
    pub checkbox: bool,
    pub content_empty: bool,
    numbered: Option<(u64, String)>,
    bullet: Option<char>,
}

impl ListInfo {
    fn next_item_prefix(&self) -> String {
        let marker = match (&self.numbered, self.bullet) {
            (Some((n, term)), _) => format!("{}{} ", n + 1, term),
            (_, Some(b)) => format!("{b} "),
            _ => String::new(),
        };
        let checkbox = if self.checkbox { "[ ] " } else { "" };
        format!("\n{}{}{}", self.indent, marker, checkbox)
    }
}

/// Compute the insertion for Ctrl+RET: a same-level heading at the end
/// of the caret entry's subtree. Returns `(byte offset, text to insert)`
/// with the caret landing right after the inserted `*…* `.
pub fn heading_insert_after_subtree(text: &str, cfg: &CoreConfig, caret: usize) -> (usize, String) {
    let caret = caret.min(text.len());
    let path = std::path::Path::new("scratch.org");
    let entries = orgpaper_core::model::parse_entries(text, path, cfg);
    let mut current: Option<&orgpaper_core::model::Entry> = None;
    for e in &entries {
        if e.start <= caret {
            current = Some(e);
        }
    }
    let (insert_at, level) = match current {
        Some(e) => (e.subtree_end.min(text.len()), e.level),
        None => match entries.first() {
            // Before the first heading: insert above it at level 1.
            Some(first) => (first.start, 1),
            None => {
                let ls = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
                (ls, 1)
            }
        },
    };
    let stars = "*".repeat(level.max(1));
    let mut insert = String::new();
    if insert_at > 0 && !text[..insert_at].ends_with('\n') {
        insert.push('\n');
    }
    insert.push_str(&stars);
    insert.push(' ');
    // When content follows on the same logical line (the next
    // heading), terminate the new heading line; the caller places
    // the caret before this trailing newline.
    if insert_at < text.len() {
        insert.push('\n');
    }
    (insert_at, insert)
}

fn is_heading_line(line: &str) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    trimmed.starts_with('*')
        && trimmed
            .trim_start_matches('*')
            .chars()
            .next()
            .map(|c| c == ' ' || c == '\t')
            .unwrap_or(true)
}

/// Scan upwards for the list item owning a continuation line.
pub fn list_parent_item(text: &str, caret: usize) -> Option<ListInfo> {
    let caret = caret.min(text.len());
    // The caret's own line being a heading cannot be a continuation.
    {
        let ls = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let le = text[caret..]
            .find('\n')
            .map(|i| caret + i)
            .unwrap_or(text.len());
        if is_heading_line(&text[ls..le]) {
            return None;
        }
    }
    let mut line_end = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
    // Start from the previous line.
    if line_end == 0 {
        return None;
    }
    let cur_indent = {
        let cur_line_start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let cur_line = &text[cur_line_start..];
        cur_line.len() - cur_line.trim_start_matches([' ', '\t']).len()
    };
    for _ in 0..200 {
        if line_end == 0 {
            return None;
        }
        let prev_end = line_end - 1; // the '\n'
        let prev_start = text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let prev_line = &text[prev_start..prev_end];
        if prev_line.trim().is_empty() {
            // Blank lines can sit inside an item; keep scanning a bit.
            line_end = prev_start;
            continue;
        }
        // A heading starts a new entry: the item above it does not
        // own this line (Alt+RET in a heading must not insert an item
        // from the previous entry's list).
        if is_heading_line(prev_line) {
            return None;
        }
        if let Some(info) = list_item_at(text, prev_start) {
            // The caret's line owns this item only when it is
            // indented past the item's marker (a real continuation).
            // At or left of the marker level the user has returned
            // to the normal paragraph level after the list: RET
            // there is a plain newline, not an indented
            // continuation. Keep scanning upward so an outer item
            // (nested lists) can still own the line.
            if cur_indent > info.indent.len() {
                return Some(info);
            }
            line_end = prev_start;
            continue;
        }
        let indent = prev_line.len() - prev_line.trim_start_matches([' ', '\t']).len();
        if indent < cur_indent {
            return None;
        }
        line_end = prev_start;
    }
    None
}

pub fn list_item_at(text: &str, caret: usize) -> Option<ListInfo> {
    let caret = caret.min(text.len());
    let line_start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = text[caret..]
        .find('\n')
        .map(|i| caret + i)
        .unwrap_or(text.len());
    let line = &text[line_start..line_end];
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    let indent = &line[..i];
    let rest = &line[i..];
    let (marker_len, numbered, bullet) = if let Some(r) = rest.strip_prefix("- ") {
        let _ = r;
        (2usize, None, Some('-'))
    } else if rest.starts_with("+ ") {
        (2usize, None, Some('+'))
    } else {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        let after_d = &rest[digits.len()..];
        if let Some(term) = after_d.strip_prefix(". ").map(|_| ".") {
            let n: u64 = digits.parse().ok()?;
            (digits.len() + 2, Some((n, term.to_string())), None)
        } else if after_d.starts_with(") ") {
            let n: u64 = digits.parse().ok()?;
            (digits.len() + 2, Some((n, ")".to_string())), None)
        } else {
            return None;
        }
    };
    let after_marker = &rest[marker_len..];
    let (checkbox, content) = if let Some(c) = after_marker.strip_prefix("[ ] ") {
        (true, c)
    } else if let Some(c) = after_marker.strip_prefix("[X] ") {
        (true, c)
    } else if let Some(c) = after_marker.strip_prefix("[-] ") {
        (true, c)
    } else {
        (false, after_marker)
    };
    Some(ListInfo {
        line_start,
        indent: indent.to_string(),
        text_col: i + marker_len + if checkbox { 4 } else { 0 },
        checkbox,
        content_empty: content.trim().is_empty(),
        numbered,
        bullet,
    })
}

/// Diff range between two texts: (start, old_end, new_end) of the
/// first differing region, snapped to char boundaries of `new`.
fn changed_range(old: &str, new: &str) -> Option<(usize, usize, usize)> {
    let minlen = old.len().min(new.len());
    let mut p = 0usize;
    while p < minlen && old.as_bytes()[p] == new.as_bytes()[p] {
        p += 1;
    }
    while p > 0 && !new.is_char_boundary(p) {
        p -= 1;
    }
    let mut suf = 0usize;
    while suf < minlen - p
        && old.as_bytes()[old.len() - 1 - suf] == new.as_bytes()[new.len() - 1 - suf]
    {
        suf += 1;
    }
    while suf > 0 && !new.is_char_boundary(new.len() - suf) {
        suf -= 1;
    }
    let oe = old.len() - suf;
    let ne = new.len() - suf;
    if p == oe && p == ne {
        None
    } else {
        Some((p, oe, ne))
    }
}

/// Whether a changed region is big enough to goggle-highlight:
/// more than one character total across the old and new segments
/// (deleting a single multi-byte letter does not count).
fn goggle_worthy(old_seg: &str, new_seg: &str) -> bool {
    old_seg.chars().count() + new_seg.chars().count() > 1
}

/// Word boundaries around `offset` (alphanumeric + underscore, with
/// internal apostrophes kept: `don't` is one word).
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Byte offset just past the next word (M-f target): skip non-word
/// chars, then the word itself.
pub fn word_forward_pos(text: &str, pos: usize) -> usize {
    let pos = pos.min(text.len());
    let mut it = text[pos..].char_indices().peekable();
    while let Some(&(_, c)) = it.peek() {
        if is_word_char(c) {
            break;
        }
        it.next();
    }
    while let Some(&(_, c)) = it.peek() {
        if !is_word_char(c) {
            break;
        }
        it.next();
    }
    match it.peek() {
        Some(&(i, _)) => pos + i,
        None => text.len(),
    }
}

/// Byte offset of the start of the previous word (M-b target): skip
/// non-word chars backward, then the word itself.
pub fn word_backward_pos(text: &str, pos: usize) -> usize {
    let pos = pos.min(text.len());
    let mut idx = pos;
    // Skip non-word chars backward.
    while idx > 0 {
        let prev = text[..idx].chars().next_back().unwrap();
        if is_word_char(prev) {
            break;
        }
        idx -= prev.len_utf8();
    }
    // Skip the word backward.
    while idx > 0 {
        let prev = text[..idx].chars().next_back().unwrap();
        if !is_word_char(prev) {
            break;
        }
        idx -= prev.len_utf8();
    }
    idx
}

/// `(line_start, line_end)` of the logical line containing `pos`
/// (`line_end` excludes the newline).
fn logical_line_bounds(text: &str, pos: usize) -> (usize, usize) {
    let pos = pos.min(text.len());
    let start = text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let end = text[pos..]
        .find('\n')
        .map(|i| pos + i)
        .unwrap_or(text.len());
    (start, end)
}

fn line_is_blank(text: &str, start: usize, end: usize) -> bool {
    text[start..end].trim().is_empty()
}

/// Start of the blank-line-delimited paragraph containing `pos`.
fn paragraph_start_before(text: &str, pos: usize) -> usize {
    let (mut start, _) = logical_line_bounds(text, pos);
    while start > 0 {
        let prev_end = start - 1; // index of the '\n'
        let prev_start = text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
        if line_is_blank(text, prev_start, prev_end) {
            break;
        }
        start = prev_start;
    }
    start
}

/// Ctrl+Up target: paragraph start when past it, else the start of
/// the previous paragraph (0 when there is none).
pub fn prev_paragraph_pos(text: &str, caret: usize) -> usize {
    let caret = caret.min(text.len());
    let cur_start = paragraph_start_before(text, caret);
    if caret > cur_start {
        return cur_start;
    }
    let mut pos = cur_start;
    while pos > 0 {
        let prev_end = pos - 1;
        let prev_start = text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
        if !line_is_blank(text, prev_start, prev_end) {
            return paragraph_start_before(text, prev_start);
        }
        pos = prev_start;
    }
    0
}

/// Ctrl+Down target: start of the next paragraph (buffer end when
/// there is none).
pub fn next_paragraph_pos(text: &str, caret: usize) -> usize {
    let caret = caret.min(text.len());
    let (_, mut end) = logical_line_bounds(text, caret);
    // Walk to the end of the current paragraph.
    loop {
        if end >= text.len() {
            return text.len();
        }
        let next_start = end + 1;
        let next_end = text[next_start..]
            .find('\n')
            .map(|i| next_start + i)
            .unwrap_or(text.len());
        if line_is_blank(text, next_start, next_end) {
            break;
        }
        end = next_end;
    }
    // Skip blank lines to the next paragraph's first line.
    let mut start = end + 1;
    loop {
        if start >= text.len() {
            return text.len();
        }
        let le = text[start..]
            .find('\n')
            .map(|i| start + i)
            .unwrap_or(text.len());
        if !line_is_blank(text, start, le) {
            return start;
        }
        start = le + 1;
    }
}

/// Word range ending at or before `pos` (for transpose-words).
fn word_range_before(text: &str, pos: usize) -> Option<(usize, usize)> {
    let mut idx = pos.min(text.len());
    while idx > 0 {
        let prev = text[..idx].chars().next_back()?;
        if is_word_char(prev) {
            break;
        }
        idx -= prev.len_utf8();
    }
    let end = idx;
    if end == 0 {
        return None;
    }
    let start = word_backward_pos(text, end);
    if start >= end {
        None
    } else {
        Some((start, end))
    }
}

/// Word range starting at or after `pos` (for transpose-words).
fn word_range_after(text: &str, pos: usize) -> Option<(usize, usize)> {
    let start = word_forward_pos(text, pos);
    // word_forward_pos lands past the word; recompute its start by
    // scanning back from there.
    let s = word_backward_pos(text, start);
    if s >= start { None } else { Some((s, start)) }
}

/// Whether a plain-text line may take part in a filled paragraph:
/// not blank, not a heading/keyword/table/drawer line, and not a
/// list item line of its own.
fn fillable_line(line: &str) -> bool {
    let t = line.trim_start();
    if t.is_empty() {
        return false;
    }
    if t.starts_with('*') || t.starts_with('#') || t.starts_with('|') {
        return false;
    }
    if t.starts_with("- ") || t.starts_with("+ ") {
        return false;
    }
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty()
        && (t[digits.len()..].starts_with(". ") || t[digits.len()..].starts_with(") "))
    {
        return false;
    }
    if t.starts_with(':') || (t.len() >= 3 && t.chars().all(|c| c == '-')) {
        return false;
    }
    true
}

/// Wrap `words` to `width` columns: the first line carries
/// `first_prefix`, wrapped lines `cont_prefix` (equal for plain
/// paragraphs; the bullet prefix vs. text-column spaces for a
/// list item). A word longer than the width gets its own line.
fn fill_wrapped(words: &[String], first_prefix: &str, cont_prefix: &str, width: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::from(first_prefix);
    let mut fresh = true;
    for w in words {
        if fresh {
            cur.push_str(w);
            fresh = false;
        } else if cur.chars().count() + 1 + w.chars().count() > width {
            lines.push(cur);
            cur = format!("{cont_prefix}{w}");
        } else {
            cur.push(' ');
            cur.push_str(w);
        }
    }
    if !words.is_empty() {
        lines.push(cur);
    }
    lines.join("\n")
}

/// M-q on a list item: the filled replacement for the paragraph in
/// `info`'s item containing `caret`, as `(start, end, replacement)`
/// in `text` — `None` when the paragraph has fewer than two words.
/// The paragraph is the bullet line plus the continuation lines
/// aligned at the item text column (or at the caret line's own
/// indent) around the caret: blank lines, headings, other items
/// and deeper-indented (nested) lines bound it. When the caret's
/// paragraph does not include the bullet line (a later paragraph
/// of the item, after a blank line), every line gets the
/// text-column indent.
fn list_paragraph_fill(
    text: &str,
    caret: usize,
    info: &ListInfo,
) -> Option<(usize, usize, String)> {
    let (caret_ls, caret_le) = line_range_at(text, caret);
    let caret_line = &text[caret_ls..caret_le];
    let caret_indent = caret_line.len() - caret_line.trim_start_matches([' ', '\t']).len();
    let continues = |ls: usize, le: usize| -> bool {
        let line = &text[ls..le];
        let ind = line.len() - line.trim_start_matches([' ', '\t']).len();
        ind > info.indent.len()
            && (ind == info.text_col || ind == caret_indent)
            && fillable_line(line)
            && !is_heading_line(line)
            && list_item_at(text, ls).is_none()
    };
    let mut start = caret_ls;
    let mut first_is_bullet = caret_ls == info.line_start;
    while start > 0 {
        let prev_end = start - 1;
        let prev_start = text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
        if prev_start == info.line_start {
            start = prev_start;
            first_is_bullet = true;
            break;
        }
        if !continues(prev_start, prev_end) {
            break;
        }
        start = prev_start;
    }
    let mut end = caret_le;
    while end < text.len() {
        let next_start = end + 1;
        let next_end = text[next_start..]
            .find('\n')
            .map(|i| next_start + i)
            .unwrap_or(text.len());
        if !continues(next_start, next_end) {
            break;
        }
        end = next_end;
    }
    let cont_prefix = " ".repeat(info.text_col);
    let (fill_from, first_prefix) = if first_is_bullet {
        let text_start = info.line_start + info.text_col;
        (text_start, text[info.line_start..text_start].to_string())
    } else {
        (start, cont_prefix.clone())
    };
    let words = fill_tokens(&text[fill_from..end]);
    if words.len() < 2 {
        return None;
    }
    let replacement = fill_wrapped(&words, &first_prefix, &cont_prefix, 72);
    Some((start, end, replacement))
}

/// Fill tokens: whitespace-separated words, except Org links
/// (`[[...]]`, description may contain spaces) and timestamps
/// (`<...>`, `[...]`) stay whole so fill never breaks inside them.
fn fill_tokens(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    let bytes = text.as_bytes();
    while i < text.len() {
        while i < text.len() && (bytes[i] == b' ' || bytes[i] == b'\t' || bytes[i] == b'\n') {
            i += 1;
        }
        if i >= text.len() {
            break;
        }
        let rest = &text[i..];
        let special_end = if rest.starts_with("[[") {
            Some(rest.find("]]").map(|j| i + j + 2).unwrap_or(text.len()))
        } else if rest.starts_with('<') {
            Some(rest.find('>').map(|j| i + j + 1).unwrap_or(text.len()))
        } else if rest.starts_with('[')
            && rest[1..]
                .chars()
                .next()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false)
        {
            Some(rest.find(']').map(|j| i + j + 1).unwrap_or(text.len()))
        } else {
            None
        };
        let end = match special_end {
            Some(mut e) => {
                // Trailing punctuation attached to the closing
                // bracket (`[[…]],`, `<…>.`) is part of the same
                // whitespace-delimited token: extend to the next
                // whitespace instead of rejoining it with a space.
                while e < text.len() {
                    match text[e..].chars().next() {
                        Some(c) if !c.is_whitespace() => e += c.len_utf8(),
                        _ => break,
                    }
                }
                e
            }
            None => match rest.find(|c: char| c.is_whitespace()) {
                Some(j) => i + j,
                None => text.len(),
            },
        };
        out.push(text[i..end].to_string());
        i = end;
    }
    out
}

/// Global Emacs kill ring (most recent first), shared across buffers.
fn kill_ring() -> &'static Mutex<VecDeque<String>> {
    static RING: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    RING.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// Last text WE wrote to the system clipboard; external changes are
/// synced into the kill ring on yank (Emacs clipboard integration).
fn clipboard_snapshot() -> &'static Mutex<Option<String>> {
    static SNAP: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    SNAP.get_or_init(|| Mutex::new(None))
}

fn set_clipboard(cx: &mut App, text: &str) {
    if let Ok(mut snap) = clipboard_snapshot().lock() {
        *snap = Some(text.to_string());
    }
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
}

/// If the system clipboard holds text we didn't put there, push it
/// onto the kill ring so C-y yanks it (paste from other apps).
fn sync_external_clipboard(cx: &mut App) {
    let Some(item) = cx.read_from_clipboard() else {
        return;
    };
    let Some(text) = item.text() else { return };
    if text.is_empty() {
        return;
    }
    let ours = clipboard_snapshot()
        .lock()
        .map(|s| s.clone())
        .unwrap_or(None);
    if ours.as_deref() == Some(text.as_str()) {
        return;
    }
    if let Ok(mut snap) = clipboard_snapshot().lock() {
        *snap = Some(text.clone());
    }
    ring_push(text, false);
}

/// Copy text to the kill ring and the system clipboard (shared
/// with the minibuffer's copy/cut/yank keys).
pub(crate) fn copy_to_kill_ring(cx: &mut App, text: &str) {
    ring_push(text.to_string(), false);
    set_clipboard(cx, text);
}

/// Kill-ring head for yank, after syncing an external clipboard
/// into the ring (shared with the minibuffer's C-y).
pub(crate) fn yank_head(cx: &mut App) -> Option<String> {
    sync_external_clipboard(cx);
    ring_snapshot().into_iter().next()
}

fn ring_push(text: String, append: bool) {
    if text.is_empty() {
        return;
    }
    let mut ring = kill_ring().lock().unwrap_or_else(|p| p.into_inner());
    if append {
        if let Some(front) = ring.front_mut() {
            front.push_str(&text);
            return;
        }
    }
    ring.push_front(text);
    while ring.len() > 60 {
        ring.pop_back();
    }
}

fn ring_snapshot() -> Vec<String> {
    kill_ring()
        .lock()
        .map(|r| r.iter().cloned().collect())
        .unwrap_or_default()
}

pub fn word_range_at(text: &str, offset: usize) -> (usize, usize) {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let idx = chars
        .iter()
        .position(|(i, _)| *i >= offset)
        .unwrap_or(chars.len());
    let mut start = offset.min(text.len());
    let mut end = start;
    let mut i = idx;
    while i > 0 {
        let (pos, c) = chars[i - 1];
        if is_word(c) || (c == '\'' && i >= 2 && is_word(chars[i - 2].1)) {
            start = pos;
            i -= 1;
        } else {
            break;
        }
    }
    let mut j = idx;
    while j < chars.len() {
        let (pos, c) = chars[j];
        if is_word(c) || (c == '\'' && j + 1 < chars.len() && is_word(chars[j + 1].1) && j > idx) {
            end = pos + c.len_utf8();
            j += 1;
        } else {
            break;
        }
    }
    // Clicking just past a word (on its trailing boundary) selects it;
    // but never recurse when the neighbour is not a word char (that
    // would loop on spaces/punctuation — stack overflow in src blocks).
    if start == end {
        let next_is_word = text[end..]
            .chars()
            .next()
            .map(|c| is_word(c))
            .unwrap_or(false);
        if next_is_word && end < text.len() {
            return word_range_at(text, end);
        }
        let prev_is_word = start > 0
            && text[..start]
                .chars()
                .next_back()
                .map(|c| is_word(c))
                .unwrap_or(false);
        if prev_is_word && start > 0 {
            return word_range_at(text, start - 1);
        }
    }
    (start, end)
}

/// Logical line range (excluding the newline) containing `offset`.
pub fn line_range_at(text: &str, offset: usize) -> (usize, usize) {
    let start = text[..offset.min(text.len())]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let end = text[offset.min(text.len())..]
        .find('\n')
        .map(|i| offset + i)
        .unwrap_or(text.len());
    (start, end)
}

impl Focusable for EditorView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

// ---------------------------------------------------------------------------
// Custom element
// ---------------------------------------------------------------------------

struct EditorElement {
    view: Entity<EditorView>,
}

struct EditorPrepaint {
    cache: Rc<LayoutCache>,
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = EditorPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = gpui::Length::Definite(gpui::DefiniteLength::Fraction(1.0));
        style.flex_grow = 1.0;
        style.flex_basis = gpui::Length::Definite(gpui::DefiniteLength::Absolute(
            gpui::AbsoluteLength::Pixels(px(0.0)),
        ));
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _req: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> EditorPrepaint {
        let (cache, scroll) = self.view.update(cx, |view, ecx| {
            view.ensure_decorations();
            let scroll = view.scroll_y;
            let cache = build_layout(view, bounds, window, ecx);
            (cache, scroll)
        });
        let _ = scroll;
        EditorPrepaint { cache }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _req: &mut (),
        prepaint: &mut EditorPrepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.view.update(cx, |view, cx| {
            window.handle_input(
                &view.focus_handle.clone(),
                ElementInputHandler::new(bounds, self.view.clone()),
                cx,
            );
            window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                paint_layout(view, &prepaint.cache, bounds, window, cx)
            });
            view.last_layout = Some(prepaint.cache.clone());
            if view.pending_center_caret {
                view.pending_center_caret = false;
                view.center_caret(cx);
            }
        });
    }
}

fn build_layout(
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
                });
                idx = end_idx;
                continue;
            }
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
fn placeholder_text_visual(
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
fn placeholder_table_visual(table_start: usize, lines: &[LineDeco]) -> TableVisual {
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

fn collect_widgets(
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
fn recalc_button_rect(
    visual: &TextVisual,
    content_w: f32,
    window: &mut Window,
) -> Option<(f32, f32, f32, f32)> {
    let run = TextRun {
        len: RECALC_LABEL.len(),
        font: font(crate::theme::DOC_FONT, FontWeight::NORMAL),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped =
        window
            .text_system()
            .shape_line(SharedString::from(RECALC_LABEL), px(13.5), &[run], None);
    let bw = f32::from(shaped.width()) + 16.0;
    let first_row_w = visual.rows.first().map(|r| r.width).unwrap_or(0.0);
    if first_row_w + 8.0 + bw > content_w {
        return None;
    }
    let bh = visual.line_height;
    Some((content_w - bw, 0.0, bw, bh))
}

/// Paint the right-edge Recalculate button for a formula line
/// (quiet chip surface, ink label — the same colors as text chips).
fn paint_recalc_button(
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
    let theme = &view.theme;
    let bx = origin.x + px(x);
    let by = origin.y + px(y);
    window.paint_quad(fill(
        Bounds::new(point(bx, by), size(px(w), px(h))),
        theme.chip_bg,
    ));
    let run = TextRun {
        len: RECALC_LABEL.len(),
        font: font(crate::theme::DOC_FONT, FontWeight::NORMAL),
        color: theme.ink,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped =
        window
            .text_system()
            .shape_line(SharedString::from(RECALC_LABEL), px(13.5), &[run], None);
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

fn image_disp(iw: f32, ih: f32, content_w: f32) -> (f32, f32) {
    let max_w = content_w.min(720.0).max(1.0);
    let max_h = 520.0f32;
    let scale = (max_w / iw).min(max_h / ih).min(2.0);
    (iw * scale, ih * scale)
}

/// Decode (width, height) from an image file header.
fn image_dimensions(path: &std::path::Path) -> Option<(u32, u32)> {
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

fn dec_has_fold(view: &EditorView, src_start: usize) -> bool {
    view.decorations
        .as_ref()
        .map(|dec| dec.folds.iter().any(|f| f.key == src_start))
        .unwrap_or(false)
}

fn paint_layout(
    view: &mut EditorView,
    cache: &LayoutCache,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let origin = bounds.origin;
    let scroll = view.scroll_y;
    let viewport_h = f32::from(bounds.bottom() - bounds.top());
    let caret = view.buffer.cursor();
    let (sel_start, sel_end) = view.buffer.selection_range();
    let focused = view.focus_handle.is_focused(window);
    let theme = &view.theme;
    // Single caret rect per frame: entries only *propose* a rect;
    // paint_layout paints it once at the end. (The previous per-entry
    // painting had a guard flag that was never set, so boundary
    // offsets could paint twice.)
    let mut caret_rect: Option<(Bounds<Pixels>, Hsla)> = None;
    // Lines that head a folded range (subtree/drawer/src block) get a
    // "…" chip at their end.
    let folded_lines: std::collections::HashSet<usize> = view
        .decorations
        .as_ref()
        .map(|dec| {
            // Lines are sorted by src_start: binary-search each fold
            // key instead of a linear position() scan per fold.
            dec.folds
                .iter()
                .filter(|f| view.folds.contains(&f.key))
                .filter_map(|f| {
                    let i = dec.lines.partition_point(|l| l.src_start <= f.key);
                    (i > 0 && dec.lines[i - 1].src_start == f.key).then_some(i - 1)
                })
                .collect()
        })
        .unwrap_or_default();

    for (ei, entry) in cache.entries.iter().enumerate() {
        let top = cache.y_tops[ei] - scroll;
        let h = entry.height(24.0);
        if top + h < 0.0 || top > viewport_h {
            continue;
        }
        let entry_origin = point(origin.x + px(cache.content_x), origin.y + px(top));
        // Line-number gutter (absolute numbers; caret line accented).
        if cache.numbers_w > 0.0 {
            let num = match entry {
                LayoutEntry::Text(t) => Some(t.line_idx + 1),
                other => view.line_number_at(other.src_range().0),
            };
            if let Some(num) = num {
                let is_caret_line = view.buffer.line_col().0 == num;
                let color = if is_caret_line {
                    theme.accent
                } else {
                    theme.faint
                };
                let num_str = num.to_string();
                let style = window.text_style();
                let run = TextRun {
                    len: num_str.len(),
                    font: style.font(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = window.text_system().shape_line(
                    SharedString::from(num_str.clone()),
                    px(12.0),
                    &[run],
                    None,
                );
                let nw = f32::from(shaped.x_for_index(num_str.len()));
                let gx = entry_origin.x - px(nw) - px(GUTTER_GAP);
                let _ = shaped.paint(
                    point(gx, entry_origin.y),
                    px(h.min(30.0)),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }
        // Fold/unfold indicator: a thin chevron icon in the gutter's
        // chevron column (before line numbers), one equal gap away
        // from the numbers column — or from the text when numbers
        // are off.
        if let LayoutEntry::Text(t) = entry {
            if dec_has_fold(view, t.src_start) {
                let folded = view.folds.contains(&t.src_start);
                let cxp = entry_origin.x - px(cache.gutter_w) + px(CHEVRON_W / 2.0);
                let cyp = entry_origin.y + px(t.line_height / 2.0);
                let mut pb = gpui::PathBuilder::stroke(px(1.3));
                if folded {
                    pb.move_to(point(cxp - px(2.5), cyp - px(4.0)));
                    pb.line_to(point(cxp + px(2.5), cyp));
                    pb.line_to(point(cxp - px(2.5), cyp + px(4.0)));
                } else {
                    pb.move_to(point(cxp - px(4.0), cyp - px(2.5)));
                    pb.line_to(point(cxp, cyp + px(2.5)));
                    pb.line_to(point(cxp + px(4.0), cyp - px(2.5)));
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, if folded { theme.muted } else { theme.faint });
                }
            }
        }
        // Folded-range indicator chip at the end of the header line.
        if let LayoutEntry::Text(t) = entry {
            if folded_lines.contains(&t.line_idx) {
                if let Some(last_row) = t.rows.last() {
                    let chip_w = 22.0f32;
                    let chip_h = 16.0f32;
                    let cxpos = entry_origin.x + px(last_row.x_offset + last_row.width + 8.0);
                    let cypos = entry_origin.y
                        + px((t.rows.len().saturating_sub(1)) as f32 * t.line_height
                            + (t.line_height - chip_h) / 2.0);
                    window.paint_quad(fill(
                        Bounds::new(point(cxpos, cypos), size(px(chip_w), px(chip_h))),
                        theme.chip_bg,
                    ));
                    let estyle = window.text_style();
                    let run = TextRun {
                        len: "…".len(),
                        font: font(crate::theme::DOC_FONT, FontWeight::NORMAL),
                        color: theme.muted,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let shaped = window.text_system().shape_line(
                        SharedString::from("…"),
                        px(13.0),
                        &[run],
                        None,
                    );
                    let tw = f32::from(shaped.x_for_index("…".len()));
                    let _ = shaped.paint(
                        point(cxpos + px((chip_w - tw) / 2.0), cypos),
                        px(chip_h),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                    let _ = estyle;
                }
            }
        }
        // Right-edge Recalculate button on #+TBLFM: lines (same rect
        // as the registered hit widget; absent in source mode).
        if let LayoutEntry::Text(t) = entry {
            if !view.source_mode
                && view
                    .deco_store
                    .as_ref()
                    .is_some_and(|s| s.tblfm_table_start(t.src_start).is_some())
            {
                paint_recalc_button(view, t, entry_origin, cache.content_w, window, cx);
            }
        }
        match entry {
            LayoutEntry::Text(t) => {
                // Src bodies get one solid block background across the
                // whole text column (not per-glyph strips).
                if matches!(
                    t.block,
                    BlockClass::SrcBody | BlockClass::FixedWidth | BlockClass::ExportBody
                ) {
                    window.paint_quad(fill(
                        Bounds::new(entry_origin, size(px(cache.content_w), px(t.height))),
                        theme.code_bg,
                    ));
                }
                // Horizontal rule: a neat line in the faint (star) color.
                // (In source mode the raw `-----` text is shown instead,
                // as it is whenever the caret reveals the line — then
                // the shaped dashes replace the quad so the caret
                // steps across visible glyphs.)
                if matches!(t.block, BlockClass::HorizontalRule)
                    && !view.source_mode
                    && t.rows.is_empty()
                {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(
                                entry_origin.x,
                                entry_origin.y + px(t.line_height / 2.0 - 0.5),
                            ),
                            size(px(cache.content_w), px(1.0)),
                        ),
                        theme.faint,
                    ));
                }
                // Greater blocks (quote/center/special/verse) get a
                // quiet left bar; the text itself is indented by the
                // row x-offsets baked at build time.
                if matches!(t.block, BlockClass::GreaterBlock { .. }) && !view.source_mode {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(entry_origin.x + px(2.0), entry_origin.y),
                            size(px(2.0), px(t.height)),
                        ),
                        theme.border,
                    ));
                }
                // Run backgrounds first, so the selection overlay below
                // stays visible even over chips/code spans.
                for (wi, row) in t.rows.iter().enumerate() {
                    let oy = entry_origin.y + px(wi as f32 * t.line_height);
                    let _ = row.line.paint_background(
                        point(entry_origin.x + px(row.x_offset), oy),
                        px(t.line_height),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
                // Selection background per visual row (exact disp-range
                // intersection — correct across soft wraps).
                if sel_end > sel_start && t.src_end >= sel_start && t.src_start <= sel_end {
                    let sel_a = sel_start.max(t.src_start);
                    let sel_b = sel_end.min(t.src_end);
                    let da_all = src_to_disp(t, sel_a);
                    let db_all = src_to_disp(t, sel_b);
                    // A selection starting inside the trimmed
                    // continuation whitespace highlights its slice
                    // of the indent padding on the first row, even
                    // though it has no display range there.
                    let first_src = t.disp_to_src.first().copied().unwrap_or(t.src_start);
                    let in_trim = t.cont_px > 0.0 && sel_a < first_src;
                    let mut sel_color = theme.accent;
                    sel_color.a = 0.45;
                    for (wi, row) in t.rows.iter().enumerate() {
                        let a = da_all.max(row.disp_start);
                        let b = db_all.min(row.disp_end);
                        if b > a || (wi == 0 && in_trim) {
                            let (x0, x1) = if wi == 0 && t.cont_px > 0.0 {
                                (t.x_for_src_on_row(wi, sel_a), t.x_for_src_on_row(wi, sel_b))
                            } else {
                                (
                                    f32::from(row.line.x_for_index(a - row.disp_start))
                                        + row.x_offset,
                                    f32::from(row.line.x_for_index(b - row.disp_start))
                                        + row.x_offset,
                                )
                            };
                            if x1 > x0 {
                                let q = Bounds::new(
                                    point(
                                        entry_origin.x + px(x0),
                                        entry_origin.y + px(wi as f32 * t.line_height),
                                    ),
                                    size(px(x1 - x0), px(t.line_height)),
                                );
                                window.paint_quad(fill(q, sel_color));
                            }
                        }
                    }
                }
                // I-search: highlight every match in this entry
                // (current match is covered by the selection overlay).
                if let Some((query, current)) = &view.search_highlight {
                    if !query.is_empty() {
                        let insensitive = query.chars().all(|c| !c.is_uppercase());
                        let hay_owned;
                        let needle_owned;
                        let hay: &str = if insensitive {
                            hay_owned = view.buffer.text[t.src_start..t.src_end].to_lowercase();
                            &hay_owned
                        } else {
                            &view.buffer.text[t.src_start..t.src_end]
                        };
                        let needle: &str = if insensitive {
                            needle_owned = query.to_lowercase();
                            &needle_owned
                        } else {
                            query.as_str()
                        };
                        let mut color = theme.accent;
                        color.a = 0.18;
                        let mut from = 0usize;
                        while let Some(i) = hay[from..].find(needle) {
                            let ms = t.src_start + from + i;
                            let me = ms + needle.len();
                            from += i + needle.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
                            if Some((ms, me)) == *current {
                                continue;
                            }
                            let da = src_to_disp(t, ms);
                            let db = src_to_disp(t, me);
                            let first_src = t.disp_to_src.first().copied().unwrap_or(t.src_start);
                            let in_trim = t.cont_px > 0.0 && ms < first_src;
                            for (wi, row) in t.rows.iter().enumerate() {
                                let a = da.max(row.disp_start);
                                let b = db.min(row.disp_end);
                                if b > a || (wi == 0 && in_trim) {
                                    let (x0, x1) = if wi == 0 && t.cont_px > 0.0 {
                                        (t.x_for_src_on_row(wi, ms), t.x_for_src_on_row(wi, me))
                                    } else {
                                        (
                                            f32::from(row.line.x_for_index(a - row.disp_start))
                                                + row.x_offset,
                                            f32::from(row.line.x_for_index(b - row.disp_start))
                                                + row.x_offset,
                                        )
                                    };
                                    if x1 > x0 {
                                        window.paint_quad(fill(
                                            Bounds::new(
                                                point(
                                                    entry_origin.x + px(x0),
                                                    entry_origin.y + px(wi as f32 * t.line_height),
                                                ),
                                                size(px(x1 - x0), px(t.line_height)),
                                            ),
                                            color,
                                        ));
                                    }
                                }
                            }
                            if from > hay.len() {
                                break;
                            }
                        }
                    }
                }
                // Goggles: fading highlights of recent edits.
                view.goggles
                    .retain(|(_, _, _, t0)| t0.elapsed() < Duration::from_millis(180));
                for (gs, ge, kind, t0) in view.goggles.iter() {
                    // A deletion point sitting on a newline is shown
                    // at the start of the NEXT line (the line that now
                    // begins where the deleted text used to join).
                    let (gs, ge) = if *kind == 1 && gs == ge {
                        let text = &view.buffer.text;
                        let eff = if text.as_bytes().get(*gs) == Some(&b'\n') {
                            (*gs + 1).min(text.len())
                        } else {
                            *gs
                        };
                        (eff, eff)
                    } else {
                        (*gs, *ge)
                    };
                    let (gs, ge) = (&gs, &ge);
                    if *ge < t.src_start || *gs > t.src_end {
                        continue;
                    }
                    let age = t0.elapsed().as_millis() as f32 / 180.0;
                    if age >= 1.0 {
                        continue;
                    }
                    let mut color = match kind {
                        0 => theme.todo_done,
                        1 => theme.error,
                        _ => theme.accent,
                    };
                    color.a = (if *kind == 1 { 0.5 } else { 0.35 }) * (1.0 - age);
                    let (da, db) = if ge > gs {
                        (
                            src_to_disp(t, (*gs).max(t.src_start)),
                            src_to_disp(t, (*ge).min(t.src_end)),
                        )
                    } else {
                        let d = src_to_disp(t, (*gs).clamp(t.src_start, t.src_end));
                        (d, d)
                    };
                    for (wi, row) in t.rows.iter().enumerate() {
                        let a = da.max(row.disp_start);
                        let b = db.min(row.disp_end);
                        if b > a || (a == b && a >= row.disp_start && a <= row.disp_end) {
                            let x0 = f32::from(row.line.x_for_index(a - row.disp_start));
                            let x1 = if b > a {
                                f32::from(row.line.x_for_index(b - row.disp_start))
                            } else {
                                // Empty (deletion) point: paint the
                                // 1-2 graphemes BEFORE the caret (the
                                // text that used to precede it), so the
                                // flash is visible in the same frame.
                                x0
                            };
                            let (x0, x1) = if b > a {
                                (x0, x1)
                            } else {
                                let idx = a - row.disp_start;
                                if idx == 0 {
                                    (x0, x0 + 3.0)
                                } else {
                                    let start_idx = idx.saturating_sub(2);
                                    (
                                        f32::from(row.line.x_for_index(start_idx)),
                                        f32::from(row.line.x_for_index(idx)),
                                    )
                                }
                            };
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(
                                        entry_origin.x + px(x0 + row.x_offset),
                                        entry_origin.y + px(wi as f32 * t.line_height),
                                    ),
                                    size(px((x1 - x0).max(0.0)), px(t.line_height)),
                                ),
                                color,
                            ));
                        }
                    }
                }
                for (wi, row) in t.rows.iter().enumerate() {
                    let oy = entry_origin.y + px(wi as f32 * t.line_height);
                    let _ = row.line.paint(
                        point(entry_origin.x + px(row.x_offset), oy),
                        px(t.line_height),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
                let caret_color = match t.caret_style {
                    Some(RunStyle::TodoActive) | Some(RunStyle::TodoDone) => theme.accent_contrast,
                    Some(
                        RunStyle::PriorityChip
                        | RunStyle::PlanningChip
                        | RunStyle::TimestampChip
                        | RunStyle::TagChip
                        | RunStyle::CookieChip
                        | RunStyle::Checkbox
                        | RunStyle::Code
                        | RunStyle::Mono
                        | RunStyle::MonoMuted
                        | RunStyle::MonoString
                        | RunStyle::MonoComment
                        | RunStyle::MonoNumber
                        | RunStyle::MetaChip
                        | RunStyle::MetaMono
                        | RunStyle::NoteChip
                        | RunStyle::WarningChip
                        | RunStyle::TipChip
                        | RunStyle::MonoKeyword
                        | RunStyle::Syntax(_),
                    ) => theme.ink,
                    _ => theme.accent,
                };
                // Caret candidate (painted once after the loop).
                if focused && caret_rect.is_none() && caret >= t.src_start && caret <= t.src_end {
                    let (_row, x, y_local) = t.position_for_src(caret);
                    let quad = Bounds::new(
                        point(entry_origin.x + px(x), entry_origin.y + px(y_local)),
                        size(px(2.0), px(t.line_height)),
                    );
                    caret_rect = Some((quad, caret_color));
                }
                // IME marked range underline (per visual row).
                if let Some((ms0, me0)) = view.marked_range {
                    if me0 > t.src_start && ms0 < t.src_end {
                        let ms = ms0.max(t.src_start);
                        let me = me0.min(t.src_end);
                        let da = src_to_disp(t, ms);
                        let db = src_to_disp(t, me);
                        let first_src = t.disp_to_src.first().copied().unwrap_or(t.src_start);
                        let in_trim = t.cont_px > 0.0 && ms < first_src;
                        for (wi, row) in t.rows.iter().enumerate() {
                            let a = da.max(row.disp_start);
                            let b = db.min(row.disp_end);
                            if b > a || (wi == 0 && in_trim) {
                                let (x0, x1) = if wi == 0 && t.cont_px > 0.0 {
                                    (t.x_for_src_on_row(wi, ms), t.x_for_src_on_row(wi, me))
                                } else {
                                    (
                                        f32::from(row.line.x_for_index(a - row.disp_start))
                                            + row.x_offset,
                                        f32::from(row.line.x_for_index(b - row.disp_start))
                                            + row.x_offset,
                                    )
                                };
                                if x1 > x0 {
                                    window.paint_underline(
                                        point(
                                            entry_origin.x + px(x0),
                                            entry_origin.y
                                                + px(
                                                    wi as f32 * t.line_height + t.line_height - 2.0
                                                ),
                                        ),
                                        px(x1 - x0),
                                        &UnderlineStyle {
                                            color: Some(theme.ink),
                                            thickness: px(1.0),
                                            wavy: false,
                                        },
                                    );
                                }
                            }
                        }
                    }
                }
            }
            LayoutEntry::Table(tv) => {
                if caret_rect.is_none() {
                    caret_rect = paint_table(view, tv, entry_origin, cache, window, cx);
                } else {
                    paint_table(view, tv, entry_origin, cache, window, cx);
                }
            }
            LayoutEntry::Image {
                path,
                disp_w,
                disp_h,
                src_line_start,
                src_line_end,
                caption,
                missing,
                ..
            } => {
                if focused
                    && caret_rect.is_none()
                    && caret >= *src_line_start
                    && caret <= *src_line_end
                {
                    caret_rect = Some((
                        Bounds::new(entry_origin, size(px(2.0), px(16.0))),
                        theme.accent,
                    ));
                }
                // Aspect-preserving paint at the layout size. A
                // missing/unloadable file gets a grey placeholder box
                // naming the file (never raw link text, never nothing).
                // A description caption sits *below* the image
                // (inside the same clickable entry). An affiliated
                // #+CAPTION: has its own visible line above and does
                // not double here.
                let img_origin = entry_origin;
                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                let mut placeholder: Option<String> = None;
                if *missing {
                    placeholder = Some(format!("{file_name} - image not found"));
                } else {
                    let resource = gpui::Resource::Path(Arc::from(path.as_path()));
                    if let Some(Ok(image)) =
                        window.use_asset::<gpui::ImgResourceLoader>(&resource, cx)
                    {
                        let rect = Bounds::new(img_origin, size(px(*disp_w), px(*disp_h)));
                        let _ = window.paint_image(
                            rect,
                            rect,
                            gpui::Corners::default(),
                            image,
                            0,
                            false,
                        );
                    } else {
                        placeholder = Some(format!("{file_name} - could not load image"));
                    }
                }
                if let Some(label) = placeholder {
                    let rect = Bounds::new(img_origin, size(px(*disp_w), px(*disp_h)));
                    window.paint_quad(fill(rect, theme.table_alt));
                    let run = TextRun {
                        len: label.len(),
                        font: font(crate::theme::DOC_FONT, FontWeight::NORMAL),
                        color: theme.muted,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let shaped = window.text_system().shape_line(
                        SharedString::from(label),
                        px(13.0),
                        &[run],
                        None,
                    );
                    let _ = shaped.paint(
                        point(img_origin.x + px(8.0), img_origin.y + px(8.0)),
                        px(16.0),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
                if let Some(cap) = caption {
                    if !cap.is_empty() {
                        let run = TextRun {
                            len: cap.len(),
                            font: font(crate::theme::DOC_FONT, FontWeight::NORMAL),
                            color: theme.muted,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped = window.text_system().shape_line(
                            SharedString::from(cap.clone()),
                            px(13.0),
                            &[run],
                            None,
                        );
                        let _ = shaped.paint(
                            point(entry_origin.x, entry_origin.y + px(*disp_h + 4.0)),
                            px(16.0),
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
            }
        }
    }
    if focused {
        if let Some((rect, color)) = caret_rect {
            window.paint_quad(fill(rect, color));
        }
    }
}

fn paint_table(
    view: &EditorView,
    tv: &TableVisual,
    origin: Point<Pixels>,
    _cache: &LayoutCache,
    window: &mut Window,
    cx: &mut App,
) -> Option<(Bounds<Pixels>, Hsla)> {
    let theme = &view.theme;
    // One highlight source: `table_nav` when present, otherwise the
    // cell holding the text caret. (Previously both painted, so Tab
    // lit the old caret cell *and* the new nav cell.)
    let caret = view.buffer.cursor();
    let nav_here = view
        .table_nav
        .as_ref()
        .filter(|n| n.table_start == tv.table_start);
    let first_start = tv
        .grid
        .rows
        .first()
        .map(|r| r.range.0)
        .unwrap_or(tv.table_start);
    let last_end = tv
        .grid
        .rows
        .last()
        .map(|r| r.range.1)
        .unwrap_or(tv.table_start);
    // Row ranges may include the trailing newline; exclude it so a
    // caret on the line below isn't claimed by the table fallback.
    let last_end = if last_end > first_start
        && view.buffer.text.as_bytes().get(last_end - 1) == Some(&b'\n')
    {
        last_end - 1
    } else {
        last_end
    };
    let caret_in_table_range = caret >= first_start && caret <= last_end;
    // Selection spanning beyond a single cell highlights the whole
    // table (selecting/deleting/copying a table is the useful unit).
    let (sel_a, sel_b) = view.buffer.selection_range();
    let mut within_single_cell = false;
    for ranges in tv.cell_ranges.iter().flatten() {
        for (rs, re) in ranges {
            if sel_a >= *rs && sel_b <= *re {
                within_single_cell = true;
            }
        }
    }
    let whole_table_selected =
        sel_b > sel_a && sel_a < last_end && sel_b > first_start && !within_single_cell;
    let mut caret_rect: Option<Bounds<Pixels>> = None;
    let mut caret_in_any_cell = false;
    let mut fallback: Option<(usize, Bounds<Pixels>)> = None;
    let mut y = origin.y;
    let hover_here = view
        .hover_table
        .filter(|(ts, _)| *ts == tv.table_start)
        .map(|(_, h)| h);
    let header_addr = tv.header_addr;
    for (ri, row) in tv.grid.rows.iter().enumerate() {
        let rh = tv.row_heights.get(ri).copied().unwrap_or(30.0);
        if row.rule {
            // Header separator: slightly thicker line under the header.
            let total_w: f32 = tv.col_widths.iter().sum();
            if whole_table_selected {
                window.paint_quad(fill(
                    Bounds::new(point(origin.x, y), size(px(total_w), px(rh))),
                    theme.selection,
                ));
            }
            let q = Bounds::new(point(origin.x, y + px(5.0)), size(px(total_w), px(2.0)));
            window.paint_quad(fill(q, theme.border));
            if hover_here == Some(TableHover::RuleBand(ri)) {
                let total_w2: f32 = tv.col_widths.iter().sum();
                let mut hl = theme.accent;
                hl.a = 0.4;
                window.paint_quad(fill(
                    Bounds::new(point(origin.x, y), size(px(total_w2), px(rh))),
                    hl,
                ));
            }
            y += px(rh);
            continue;
        }
        let is_header = Some(row.addr_row) == header_addr;
        // Row background.
        let total_w: f32 = tv.col_widths.iter().sum();
        window.paint_quad(fill(
            Bounds::new(point(origin.x, y), size(px(total_w), px(rh))),
            if whole_table_selected {
                theme.selection
            } else if row.addr_row % 2 == 0 {
                theme.bg
            } else {
                theme.table_alt
            },
        ));
        for (ci, cell) in row.cells.iter().enumerate() {
            let cw = tv.col_widths.get(ci).copied().unwrap_or(48.0);
            let cx0 = tv.col_x.get(ci).copied().unwrap_or(0.0);
            let raw_range = tv.cell_range(row.addr_row, ci);
            // Active = caret within the full pipe-to-pipe segment
            // (typed trailing spaces stay in the segment even though
            // the trimmed content range excludes them).
            let seg_range = raw_range.map(|(rs, re)| {
                let text = &view.buffer.text;
                let s0 = text[..rs].rfind('|').map(|i| i + 1).unwrap_or(rs);
                let e0 = text[re..].find('|').map(|i| re + i).unwrap_or(re);
                (s0, e0)
            });
            let is_active = matches!(seg_range, Some((s0, e0)) if caret >= s0 && caret <= e0);
            let selected = match nav_here {
                Some(n) => n.row == row.addr_row && n.col == ci,
                None => is_active,
            };
            if selected {
                window.paint_quad(fill(
                    Bounds::new(point(origin.x + px(cx0), y), size(px(cw), px(rh))),
                    theme.selection,
                ));
            }
            // For the active cell, paint the pipe-to-pipe segment
            // minus one padding space per side, so spaces typed at
            // the edges are visible where the caret lands.
            let raw_range = if is_active {
                seg_range.map(|(s0, e0)| {
                    let text = &view.buffer.text;
                    let mut ds = s0;
                    let mut de = e0;
                    if ds < de && text.as_bytes()[ds] == b' ' {
                        ds += 1;
                    }
                    if de > ds && text.as_bytes()[de - 1] == b' ' {
                        de -= 1;
                    }
                    if ds > de {
                        ds = de;
                    }
                    // Whitespace-only (empty aligned) cell: display
                    // nothing instead of every padding space, so
                    // the caret sits at the cell start — painting
                    // the spaces pushed it past the cell border
                    // into the neighbouring column.
                    if text[ds..de].trim().is_empty() {
                        de = ds;
                    }
                    (ds, de)
                })
            } else {
                raw_range
            };
            // Inactive cells show the full text; cookie tokens are
            // painted faint (visible but unobtrusive). The active
            // cell shows raw text in ink (editing).
            let display_text: String = shape_safe(&if is_active {
                raw_range
                    .map(|(rs, re)| view.buffer.text[rs..re].to_string())
                    .unwrap_or_else(|| cell.clone())
            } else {
                cell.clone()
            });
            let fnt = font(crate::theme::DOC_FONT, gpui::FontWeight::NORMAL);
            let runs: Vec<TextRun> = if is_active {
                vec![TextRun {
                    len: display_text.len(),
                    font: fnt.clone(),
                    color: theme.ink,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }]
            } else {
                cookie_segments(&display_text)
                    .iter()
                    .map(|(seg, tok)| TextRun {
                        len: seg.len(),
                        font: fnt.clone(),
                        color: if *tok { theme.faint } else { theme.ink },
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    })
                    .collect()
            };
            let line = window.text_system().shape_line(
                SharedString::from(display_text.clone()),
                px(14.5),
                &runs,
                None,
            );
            // Active cell wider than its column cap (cookie width,
            // or the scaled-down allocated width): wrap the raw
            // text the same way (caret/selection mapped through
            // line ranges).
            if is_active {
                let nw = tv.col_cap_chars(ci);
                let wraps = raw_range
                    .is_some_and(|(rs, re)| UnicodeWidthStr::width(&view.buffer.text[rs..re]) > nw);
                if wraps {
                    if let Some((rs, re)) = raw_range {
                        caret_in_any_cell = true;
                        let raw = &view.buffer.text[rs..re];
                        let ranges = wrap_cell_ranges(raw, nw);
                        let (sa, sb) = view.buffer.selection_range();
                        for (li, (ls, le)) in ranges.iter().enumerate() {
                            let seg_text = shape_safe(&raw[*ls..*le]);
                            let srun = TextRun {
                                len: seg_text.len(),
                                font: fnt.clone(),
                                color: theme.ink,
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let seg_line = window.text_system().shape_line(
                                SharedString::from(seg_text),
                                px(14.5),
                                &[srun],
                                None,
                            );
                            let ly = y + px(7.0 + li as f32 * 19.0);
                            if selected {
                                let ia = sa.max(rs + ls);
                                let ib = sb.min(rs + le);
                                if ib > ia {
                                    let mut sel_color = theme.accent;
                                    sel_color.a = 0.45;
                                    let x0 = f32::from(seg_line.x_for_index(ia - rs - ls));
                                    let x1 = f32::from(seg_line.x_for_index(ib - rs - ls));
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            point(origin.x + px(cx0 + 8.0 + x0), ly),
                                            size(px((x1 - x0).max(0.0)), px(19.0)),
                                        ),
                                        sel_color,
                                    ));
                                }
                            }
                            let _ = seg_line.paint(
                                point(origin.x + px(cx0 + 8.0), ly),
                                px(16.0),
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                            if caret_rect.is_none() {
                                // The caret at (or in the trimmed
                                // whitespace gap just past) a visual
                                // line's end belongs to that line:
                                // paint it at the line's end width
                                // instead of dropping it between
                                // lines (invisible caret).
                                let local = caret.saturating_sub(rs);
                                if visual_line_index(&ranges, local) == li {
                                    let cxpos = f32::from(
                                        seg_line.x_for_index(local.min(*le).saturating_sub(*ls)),
                                    );
                                    caret_rect = Some(Bounds::new(
                                        point(origin.x + px(cx0 + 8.0 + cxpos), ly),
                                        size(px(2.0), px(16.0)),
                                    ));
                                }
                            }
                        }
                    }
                    if ci + 1 < row.cells.len() {
                        window.paint_quad(fill(
                            Bounds::new(point(origin.x + px(cx0 + cw), y), size(px(1.0), px(rh))),
                            theme.border,
                        ));
                    }
                    continue;
                }
            }
            if is_active {
                caret_in_any_cell = true;
                // Text selection overlay only in the highlighted cell.
                if selected {
                    if let Some((rs, re)) = raw_range {
                        let (sa, sb) = view.buffer.selection_range();
                        let ia = sa.max(rs);
                        let ib = sb.min(re);
                        if ib > ia {
                            let mut sel_color = theme.accent;
                            sel_color.a = 0.45;
                            let x0 = f32::from(line.x_for_index(ia - rs));
                            let x1 = f32::from(line.x_for_index(ib - rs));
                            window.paint_quad(fill(
                                Bounds::new(
                                    point(origin.x + px(cx0 + 8.0 + x0), y),
                                    size(px((x1 - x0).max(0.0)), px(rh)),
                                ),
                                sel_color,
                            ));
                        }
                    }
                }
                // Caret rect (painted by paint_layout).
                if caret_rect.is_none() {
                    if let Some((rs, re)) = raw_range {
                        let local = caret.saturating_sub(rs).min(re - rs);
                        let cxpos = f32::from(line.x_for_index(local));
                        caret_rect = Some(Bounds::new(
                            point(origin.x + px(cx0 + 8.0 + cxpos), y + px(7.0)),
                            size(px(2.0), px(16.0)),
                        ));
                    }
                }
            } else if caret_in_table_range {
                // Caret on raw pipes/spaces between cells: remember
                // the nearest cell boundary so the caret stays visible
                // instead of vanishing inside the widget.
                if let Some((rs, re)) = raw_range {
                    let boundary = if caret < rs { rs } else { re };
                    let dist = caret.abs_diff(boundary);
                    // Wrapped cell: the end boundary sits at the end
                    // of the last visual line, not past the cell.
                    let (bx, by) = if boundary == rs {
                        (cx0 + 8.0, 7.0)
                    } else {
                        let cap = tv.col_cap_chars(ci);
                        let visible = cell_visible_text(
                            &view.buffer.text,
                            raw_range,
                            &display_text,
                            &tv.markups,
                            &tv.links,
                        );
                        if UnicodeWidthStr::width(visible.as_str()) > cap {
                            let wrapped = wrap_cell_text(&visible, cap);
                            let last = shape_safe(&wrapped.last().cloned().unwrap_or_default());
                            let lrun = TextRun {
                                len: last.len(),
                                font: fnt.clone(),
                                color: theme.ink,
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let last_line = window.text_system().shape_line(
                                SharedString::from(last),
                                px(14.5),
                                &[lrun],
                                None,
                            );
                            let tw = f32::from(last_line.width());
                            let align = if is_header {
                                ColAlign::Left
                            } else {
                                tv.aligns.get(ci).copied().unwrap_or(ColAlign::Left)
                            };
                            let tx = match align {
                                ColAlign::Right => cx0 + cw - 8.0 - tw,
                                ColAlign::Center => cx0 + ((cw - tw) / 2.0).max(8.0),
                                ColAlign::Left => cx0 + 8.0,
                            };
                            (
                                tx + tw,
                                7.0 + (wrapped.len().saturating_sub(1)) as f32 * 19.0,
                            )
                        } else {
                            (cx0 + 8.0 + f32::from(line.width()), 7.0)
                        }
                    };
                    let rect = Bounds::new(
                        point(origin.x + px(bx), y + px(by)),
                        size(px(2.0), px(16.0)),
                    );
                    if fallback.as_ref().map(|(d, _)| dist < *d).unwrap_or(true) {
                        fallback = Some((dist, rect));
                    }
                }
            }
            // Text placement: the active cell shows raw text flowing
            // from the left padding (caret math depends on it);
            // inactive cells follow column alignment and wrap when
            // the visible text exceeds the column's wrap cap.
            // Header cells stay left-aligned (like org-table-align);
            // the numeric auto rule applies to data cells.
            let align = if is_header {
                ColAlign::Left
            } else {
                tv.aligns.get(ci).copied().unwrap_or(ColAlign::Left)
            };
            let align_x = |tw: f32| -> f32 {
                match align {
                    ColAlign::Right => cx0 + cw - 8.0 - tw,
                    ColAlign::Center => cx0 + ((cw - tw) / 2.0).max(8.0),
                    ColAlign::Left => cx0 + 8.0,
                }
            };
            let cap = tv.col_cap_chars(ci);
            if is_active {
                let tx = cx0 + 8.0;
                let _ = line.paint(
                    point(origin.x + px(tx), y + px(7.0)),
                    px(16.0),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            } else {
                // Inactive: styled segments (markup markers hidden,
                // emphasis styled like in body text), wrapped to
                // the column cap; cookie tokens ride faintly after
                // the last line.
                let (segs, tokens) = cell_styled_segments(
                    &view.buffer.text,
                    raw_range,
                    &display_text,
                    &tv.markups,
                    &tv.links,
                );
                let visible: String = segs.iter().map(|s| s.text.as_str()).collect();
                let ranges = wrap_cell_ranges(&visible, cap);
                let mut last_end_x = cx0 + 8.0;
                let nlines = ranges.len();
                for (li, &(ls, le)) in ranges.iter().enumerate() {
                    let runs = cell_line_runs(&visible, &segs, ls, le, theme, view.source_mode);
                    let wl_line = window.text_system().shape_line(
                        SharedString::from(visible[ls..le].to_string()),
                        px(14.5),
                        &runs,
                        None,
                    );
                    let tw = f32::from(wl_line.width());
                    let tx = align_x(tw);
                    if li + 1 == nlines {
                        last_end_x = tx + tw;
                    }
                    let _ = wl_line.paint(
                        point(origin.x + px(tx), y + px(7.0 + li as f32 * 19.0)),
                        px(16.0),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
                // Faint cookie tokens after the last line (aligned
                // into the cell when there is no visible text).
                let last_y = y + px(7.0 + (nlines.saturating_sub(1)) as f32 * 19.0);
                let mut token_lines: Vec<(gpui::ShapedLine, f32)> = Vec::new();
                let mut token_total = 0.0f32;
                for tok_text in &tokens {
                    let trun = TextRun {
                        len: tok_text.len(),
                        font: fnt.clone(),
                        color: theme.faint,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let tline = window.text_system().shape_line(
                        SharedString::from(tok_text.clone()),
                        px(14.5),
                        &[trun],
                        None,
                    );
                    let tw = f32::from(tline.width());
                    token_total += tw + 4.0;
                    token_lines.push((tline, tw));
                }
                let mut tx = if visible.is_empty() {
                    align_x(token_total.max(0.0))
                } else {
                    last_end_x + 4.0
                };
                for (tline, tw) in token_lines {
                    let _ = tline.paint(
                        point(origin.x + px(tx), last_y),
                        px(16.0),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                    tx += tw + 4.0;
                }
            }
            // Cell right border (skipped for the last column: the
            // outer frame draws that edge, else it doubles thick).
            if ci + 1 < row.cells.len() {
                window.paint_quad(fill(
                    Bounds::new(point(origin.x + px(cx0 + cw), y), size(px(1.0), px(rh))),
                    theme.border,
                ));
            }
        }
        // Thin separator under this row (rules draw their own line).
        let next_is_rule = tv.grid.rows.get(ri + 1).map(|r| r.rule).unwrap_or(false);
        if ri + 1 < tv.grid.rows.len() && !next_is_rule {
            let total_w: f32 = tv.col_widths.iter().sum();
            let (sep_color, sep_h) = if hover_here == Some(TableHover::RowBoundary(ri)) {
                let mut c = theme.accent;
                c.a = 0.6;
                (c, 2.0)
            } else {
                (theme.border, 1.0)
            };
            window.paint_quad(fill(
                Bounds::new(
                    point(origin.x, y + px(rh - sep_h)),
                    size(px(total_w), px(sep_h)),
                ),
                sep_color,
            ));
        }
        y += px(rh);
    }
    // Outer frame: thin lines on all four sides, like the frame
    // dividers between windows.
    let total_w: f32 = tv.col_widths.iter().sum();
    let total_h = f32::from(y - origin.y);
    window.paint_quad(fill(
        Bounds::new(point(origin.x, origin.y), size(px(total_w), px(1.0))),
        theme.border,
    ));
    window.paint_quad(fill(
        Bounds::new(point(origin.x, y - px(1.0)), size(px(total_w), px(1.0))),
        theme.border,
    ));
    window.paint_quad(fill(
        Bounds::new(point(origin.x, origin.y), size(px(1.0), px(total_h))),
        theme.border,
    ));
    window.paint_quad(fill(
        Bounds::new(
            point(origin.x + px(total_w - 1.0), origin.y),
            size(px(1.0), px(total_h)),
        ),
        theme.border,
    ));
    // Hover affordance on the outer edges (not the top): accent bar
    // + a "+" at the middle — click inserts a column/row there.
    if let Some(hover) = hover_here {
        let mut bar = theme.accent;
        bar.a = 0.55;
        let (bx, by, bw, bh) = match hover {
            TableHover::Left => (origin.x, origin.y, px(3.0), px(total_h)),
            TableHover::Right => (origin.x + px(total_w - 3.0), origin.y, px(3.0), px(total_h)),
            TableHover::Top => (origin.x, origin.y, px(total_w), px(3.0)),
            TableHover::Bottom => (origin.x, y - px(3.0), px(total_w), px(3.0)),
            TableHover::RuleBand(_) | TableHover::RowBoundary(_) => {
                (origin.x, origin.y, px(0.0), px(0.0))
            }
        };
        if bw > px(0.0) {
            window.paint_quad(fill(Bounds::new(point(bx, by), size(bw, bh)), bar));
            let prun = TextRun {
                len: 1,
                font: font(crate::theme::DOC_FONT, gpui::FontWeight::BOLD),
                color: theme.accent,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let plus =
                window
                    .text_system()
                    .shape_line(SharedString::from("+"), px(16.0), &[prun], None);
            let pw = f32::from(plus.width());
            let (pxx, pyy) = match hover {
                TableHover::Bottom => (origin.x + px((total_w - pw) / 2.0), y - px(26.0)),
                TableHover::Top => (origin.x + px((total_w - pw) / 2.0), origin.y + px(4.0)),
                _ => (
                    bx + px((f32::from(bw) - pw) / 2.0) - px(1.0),
                    origin.y + px((total_h - 16.0) / 2.0),
                ),
            };
            let _ = plus.paint(point(pxx, pyy), px(16.0), TextAlign::Left, None, window, cx);
        }
    }
    if let Some(rect) = caret_rect {
        return Some((rect, theme.accent));
    }
    if !caret_in_any_cell {
        if let Some((_, rect)) = fallback {
            return Some((rect, theme.accent));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Render + input handler
// ---------------------------------------------------------------------------

impl Render for EditorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The thumb can appear (wheel, caret reveal) while the pointer
        // sits still over the strip: recompute its hover here so the
        // cursor matches without waiting for the next mouse move.
        if let Some(pos) = self.last_mouse_pos {
            self.hover_sb = self.sb_hover_at(pos);
        }
        let mut root = div()
            .flex()
            .flex_col()
            .relative()
            .key_context("Editor")
            .track_focus(&self.focus_handle(cx))
            .cursor(if self.hover_sb {
                gpui::CursorStyle::Arrow
            } else if self.hover_pointer {
                gpui::CursorStyle::PointingHand
            } else {
                gpui::CursorStyle::IBeam
            })
            .size_full()
            .on_action(cx.listener(Self::on_backspace))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_backspace_word))
            .on_action(cx.listener(Self::on_delete_word))
            .on_action(cx.listener(Self::on_kill_whole_line))
            .on_action(cx.listener(Self::on_word_left))
            .on_action(cx.listener(Self::on_word_right))
            .on_action(cx.listener(Self::on_select_word_left))
            .on_action(cx.listener(Self::on_select_word_right))
            .on_action(cx.listener(Self::on_prev_paragraph))
            .on_action(cx.listener(Self::on_next_paragraph))
            .on_action(cx.listener(Self::on_select_prev_paragraph))
            .on_action(cx.listener(Self::on_select_next_paragraph))
            .on_action(cx.listener(Self::on_left))
            .on_action(cx.listener(Self::on_right))
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_select_left))
            .on_action(cx.listener(Self::on_select_right))
            .on_action(cx.listener(Self::on_select_up))
            .on_action(cx.listener(Self::on_select_down))
            .on_action(cx.listener(Self::on_home))
            .on_action(cx.listener(Self::on_end))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_cut))
            .on_action(cx.listener(Self::on_undo))
            .on_action(cx.listener(Self::on_redo))
            .on_action(cx.listener(Self::on_page_up))
            .on_action(cx.listener(Self::on_newline))
            .on_action(cx.listener(Self::on_page_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down_right))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .on_drag_move(cx.listener(Self::on_external_drag_move))
            .on_drop(cx.listener(Self::on_external_drop))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll));
        root = root.child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .child(EditorElement { view: cx.entity() }),
        );
        // A scroll_y change since the last frame (caret reveal, PageUp/
        // Down, programmatic) wakes the thumb without mouse movement.
        if self.scroll_y != self.sb_seen_scroll {
            self.sb_seen_scroll = self.scroll_y;
            self.poke_sb(cx);
        }
        let now = Instant::now();
        if self.sb_vis.is_visible(now)
            && let Some((top, len, _, _, _)) = self.sb_geo()
        {
            let color = self.sb_vis.color(self.theme.faint, now);
            root = root.child(
                crate::scrollbar::thumb_segment(top, len, color)
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_sb_down)),
            );
        }
        root
    }
}

fn offset_from_utf16(text: &str, utf16: usize) -> usize {
    let mut units = 0usize;
    for (i, c) in text.char_indices() {
        if units >= utf16 {
            return i;
        }
        units += c.len_utf16();
    }
    text.len()
}

fn offset_to_utf16(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())]
        .chars()
        .map(|c| c.len_utf16())
        .sum()
}

fn range_to_utf16(text: &str, r: &(usize, usize)) -> std::ops::Range<usize> {
    offset_to_utf16(text, r.0)..offset_to_utf16(text, r.1)
}

impl EntityInputHandler for EditorView {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        actual_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let text = self.buffer.text.clone();
        let start = offset_from_utf16(&text, range.start);
        let end = offset_from_utf16(&text, range.end);
        *actual_range = Some(range_to_utf16(&text, &(start, end)));
        Some(text[start..end].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (a, b) = self.buffer.selection_range();
        Some(UTF16Selection {
            range: range_to_utf16(&self.buffer.text, &(a, b)),
            reversed: self.buffer.anchor > self.buffer.head,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: std::ops::Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.buffer.text.clone();
        let a = offset_from_utf16(&text, range.start);
        let b = offset_from_utf16(&text, range.end);
        self.buffer.anchor = a;
        self.buffer.head = b;
        cx.notify();
    }

    fn text_length_utf16(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(offset_to_utf16(&self.buffer.text, self.buffer.text.len()))
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked_range
            .map(|r| range_to_utf16(&self.buffer.text, &r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        let (start, end) = match range {
            Some(r) => (
                offset_from_utf16(&self.buffer.text.clone(), r.start),
                offset_from_utf16(&self.buffer.text.clone(), r.end),
            ),
            None => self
                .marked_range
                .unwrap_or_else(|| self.buffer.selection_range()),
        };
        let group = if new_text.chars().count() == 1 && end - start <= 1 {
            Group::Coalesce
        } else {
            Group::New
        };
        self.buffer.replace_range(start, end, new_text, group);
        self.marked_range = None;
        // Keep table_nav: typing inside a cell must not drop the
        // widget tracking (Tab/RET rely on it; leaving the table
        // clears it via clear_stale_table_nav).
        window.notify_text_input_changed(&self.focus_handle);
        self.after_text_change(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        new_text: &str,
        new_selected: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        let (start, end) = match range {
            Some(r) => {
                let t = self.buffer.text.clone();
                (offset_from_utf16(&t, r.start), offset_from_utf16(&t, r.end))
            }
            None => self
                .marked_range
                .unwrap_or_else(|| self.buffer.selection_range()),
        };
        self.buffer
            .replace_range(start, end, new_text, Group::Coalesce);
        if new_text.is_empty() {
            self.marked_range = None;
        } else {
            self.marked_range = Some((start, start + new_text.len()));
            if let Some(sel) = new_selected {
                let base = offset_to_utf16(&self.buffer.text.clone(), start);
                let a = offset_from_utf16(&self.buffer.text.clone(), base + sel.start);
                let b = offset_from_utf16(&self.buffer.text.clone(), base + sel.end);
                self.buffer.anchor = a;
                self.buffer.head = b;
            }
        }
        window.notify_text_input_changed(&self.focus_handle);
        self.after_text_change(cx);
    }

    fn bounds_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let text = self.buffer.text.clone();
        let start = offset_from_utf16(&text, range.start);
        let end = offset_from_utf16(&text, range.end);
        // Fresh layout: platform IME queries arrive synchronously
        // during key handling, before the next prepaint — answering
        // from last frame's cache anchors the IME candidate UI (and
        // its caret underline) at stale positions ("doubled caret"
        // while typing).
        self.refresh_layout_for_ime(window, _cx);
        self.rect_for_src_range(start, end, window).map(|mut b| {
            b.origin.x += bounds.left();
            b.origin.y += bounds.top();
            b
        })
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.refresh_layout_for_ime(window, _cx);
        let off = self.offset_for_point(point, window)?;
        Some(offset_to_utf16(&self.buffer.text.clone(), off))
    }
}

impl EditorView {
    /// Rebuild the layout synchronously so IME/platform queries never
    /// see a stale (previous-frame) layout.
    fn refresh_layout_for_ime(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Rc<LayoutCache>> {
        self.ensure_decorations();
        let bounds = self.last_layout.as_ref()?.bounds;
        let cache = build_layout(self, bounds, window, cx);
        self.last_layout = Some(cache.clone());
        Some(cache)
    }

    fn rect_for_src_range(
        &self,
        start: usize,
        end: usize,
        window: &mut Window,
    ) -> Option<Bounds<Pixels>> {
        let cache = self.last_layout.as_ref()?;
        for (ei, entry) in cache.entries.iter().enumerate() {
            let top = cache.y_tops[ei] - self.scroll_y;
            match entry {
                LayoutEntry::Text(t) => {
                    if end < t.src_start || start > t.src_end {
                        continue;
                    }
                    let (ra, xa, ya) = t.position_for_src(start.max(t.src_start));
                    let (rb, xb, _) = t.position_for_src(end.min(t.src_end));
                    let _ = (ra, rb);
                    return Some(Bounds::new(
                        point(px(cache.content_x + xa), px(top + ya)),
                        size(px((xb - xa).max(1.0)), px(t.line_height)),
                    ));
                }
                LayoutEntry::Table(tv) => {
                    let first = tv.grid.rows.first().map(|r| r.range.0).unwrap_or(0);
                    let last = tv.grid.rows.last().map(|r| r.range.1).unwrap_or(0);
                    if end < first || start > last {
                        continue;
                    }
                    let mut acc = 0.0f32;
                    for row in &tv.grid.rows {
                        let rh = if row.rule { 12.0 } else { 30.0 };
                        if !row.rule {
                            if let Some(ranges) =
                                tv.cell_ranges.get(row.addr_row).and_then(|v| v.as_ref())
                            {
                                for (ci, (rs, re)) in ranges.iter().enumerate() {
                                    if start > *re || end < *rs {
                                        continue;
                                    }
                                    let raw = shape_safe(&self.buffer.text[*rs..*re]);
                                    let run = TextRun {
                                        len: raw.len(),
                                        font: font(crate::theme::DOC_FONT, FontWeight::NORMAL),
                                        color: self.theme.ink,
                                        background_color: None,
                                        underline: None,
                                        strikethrough: None,
                                    };
                                    let shaped = window.text_system().shape_line(
                                        SharedString::from(raw.to_string()),
                                        px(14.5),
                                        &[run],
                                        None,
                                    );
                                    let a = (start.max(*rs) - *rs).min(raw.len());
                                    let b = (end.min(*re) - *rs).min(raw.len());
                                    let x0 = f32::from(shaped.x_for_index(a));
                                    let x1 = f32::from(shaped.x_for_index(b));
                                    let col_x = tv.col_x.get(ci).copied().unwrap_or(0.0);
                                    return Some(Bounds::new(
                                        point(
                                            px(cache.content_x + col_x + 8.0 + x0),
                                            px(top + acc + 7.0),
                                        ),
                                        size(px((x1 - x0).max(1.0)), px(16.0)),
                                    ));
                                }
                            }
                        }
                        acc += rh;
                    }
                    return Some(Bounds::new(
                        point(px(cache.content_x), px(top)),
                        size(px(1.0), px(16.0)),
                    ));
                }
                LayoutEntry::Image {
                    src_line_start,
                    src_line_end,
                    ..
                } => {
                    if start >= *src_line_start && start <= *src_line_end {
                        return Some(Bounds::new(
                            point(px(cache.content_x), px(top)),
                            size(px(1.0), px(16.0)),
                        ));
                    }
                }
            }
        }
        None
    }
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
        // Insert 2 chars at 0 (typing before the first word): both shift.
        assert_eq!(
            words(&remap_misspellings(all(), (0, 0, 2))),
            vec![(2, 6), (8, 13)]
        );
        // Insert exactly at the second word's start: it shifts, first stays.
        assert_eq!(
            words(&remap_misspellings(all(), (6, 6, 9))),
            vec![(0, 4), (9, 14)]
        );
        // Insert exactly at the first word's end: no word moves or grows.
        assert_eq!(
            words(&remap_misspellings(all(), (4, 4, 5))),
            vec![(0, 4), (7, 12)]
        );
        // Insert inside the first word: overlapped range drops.
        assert_eq!(words(&remap_misspellings(all(), (2, 2, 3))), vec![(7, 12)]);
        // Delete 6 chars covering the first word and the gap: the
        // overlapped first word drops, the second shifts left.
        assert_eq!(words(&remap_misspellings(all(), (0, 6, 0))), vec![(0, 5)]);
        // Delete the second word itself: dropped, first stays.
        assert_eq!(words(&remap_misspellings(all(), (6, 11, 6))), vec![(0, 4)]);
        // Edit after both words: unchanged.
        assert_eq!(
            words(&remap_misspellings(all(), (20, 25, 22))),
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
