use super::*;

/// Hoverable table zones: outer edges (insert row/column) and the
/// header separator segments (cycle column cookie).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TableHover {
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
pub(super) enum ClickDragUnit {
    Word,
    Line,
    Cell,
}

#[derive(Clone)]
pub(super) struct VisualRow {
    pub(super) disp_start: usize,
    pub(super) disp_end: usize,
    pub(super) line: Rc<gpui::ShapedLine>,
    pub(super) width: f32,
    /// Extra x shift for this sub-row relative to the text column:
    /// block indent (greater blocks/footnote defs), hanging indent
    /// (wrapped list-item continuations align under the item text),
    /// or centering (center blocks). Baked at build time from the
    /// shaped widths, so caret/click/paint all share it.
    pub(super) x_offset: f32,
}

#[derive(Clone)]
pub(super) struct TextVisual {
    pub(super) line_idx: usize,
    pub(super) rows: Vec<Rc<VisualRow>>,
    pub(super) line_height: f32,
    /// display byte -> source byte (len = display.len()+1)
    pub(super) disp_to_src: Rc<Vec<usize>>,
    /// (src, disp) breakpoints at segment boundaries
    pub(super) breakpoints: Rc<Vec<(usize, usize)>>,
    pub(super) src_start: usize,
    pub(super) src_end: usize,
    /// Total visual height including soft-wrapped sublines
    /// (`WrappedLine::size`), unlike `wrapped.len()`.
    pub(super) height: f32,
    pub(super) block: BlockClass,
    pub(super) caret_style: Option<RunStyle>,
    /// First-row x offset (block indent + list continuation shift),
    /// used for the caret on empty lines whose trimmed segments
    /// produce no rows at all.
    pub(super) base_x_offset: f32,
    /// List-continuation shift component of `base_x_offset` (0 when
    /// the line is not a continuation). A caret inside the trimmed
    /// leading whitespace paints proportionally inside this shift
    /// — see `position_for_src`.
    pub(super) cont_px: f32,
}

impl TextVisual {
    /// (row_idx, x, y_local) for a display byte index.
    pub(super) fn position_for_disp(&self, disp: usize) -> (usize, f32, f32) {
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
    pub(super) fn position_for_src(&self, src: usize) -> (usize, f32, f32) {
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
    pub(super) fn x_for_src_on_row(&self, row_idx: usize, src: usize) -> f32 {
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
    pub(super) fn src_for_position(&self, x: f32, y_local: f32) -> usize {
        if self.cont_px > 0.0 {
            let first_src = self.disp_to_src.first().copied().unwrap_or(self.src_start);
            let trimmed = first_src.saturating_sub(self.src_start);
            if trimmed > 0 {
                let on_first_row = if self.rows.is_empty() {
                    true
                } else {
                    row_for_y_local(y_local, self.line_height, self.rows.len()) == 0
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
    pub(super) fn disp_for_position(&self, x: f32, y_local: f32) -> usize {
        if self.rows.is_empty() {
            return 0;
        }
        let row_idx = row_for_y_local(y_local, self.line_height, self.rows.len());
        let row = &self.rows[row_idx];
        let local = row
            .line
            .closest_index_for_x(px((x - row.x_offset).max(0.0)));
        row.disp_start + local.min(row.disp_end - row.disp_start)
    }
}

/// Visual row containing `y_local` (line-local coordinates).
/// The epsilon matters: vertical motion computes the target as
/// `current_y + line_height` and converts back by dividing,
/// which for fractional line heights lands a hair below the next
/// integer (`15 * lh / lh == 14.999999` in f32) — a bare floor
/// then resolves to the *same* row and Down/C-n sticks forever
/// at that line. 1e-3 of a row (~0.02px) is far above the float
/// error and far below any real click offset.
pub(super) fn row_for_y_local(y_local: f32, line_height: f32, n_rows: usize) -> usize {
    if n_rows == 0 || line_height <= 0.0 {
        return 0;
    }
    ((y_local / line_height + 0.001).floor() as i64).clamp(0, n_rows as i64 - 1) as usize
}

/// A shaped line template plus its last instantiation at concrete
/// absolute offsets. The cache key is offset-relative (see
/// `shape_key`), so an edit above a line shifts its offsets without
/// invalidating the shaped glyphs: the template is re-pinned to the
/// new offsets by `adjust_visual` instead of reshaping.
pub(super) struct ShapeEntry {
    pub(super) template: Rc<TextVisual>,
    pub(super) pinned: Rc<TextVisual>,
}

/// Block class with absolute offsets made line-relative, for
/// offset-independent shape-cache keys.
pub(super) fn block_rel_key(block: BlockClass, line_start: usize) -> (u8, u8, i64) {
    match block {
        BlockClass::Heading { level, .. } => (0, level, 0),
        BlockClass::Planning { entry_start } => (1, 0, entry_start as i64 - line_start as i64),
        BlockClass::Table { table_start } => (2, 0, table_start as i64 - line_start as i64),
        BlockClass::Keyword => (3, 0, 0),
        BlockClass::TitleKeyword => (21, 0, 0),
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
        BlockClass::TranscludeHeader => (22, 0, 0),
    }
}

/// The follow-link modifier: Ctrl (Cmd on macOS), as in browsers.
pub(super) fn follow_modifiers(m: &gpui::Modifiers) -> bool {
    m.control || m.platform
}

/// Left inset for block-indented lines (greater blocks, footnote
/// definitions): the bar paints at the text column edge, text starts
/// this far right. On the 4px grid.
pub(super) fn indent_for_block(block: BlockClass) -> f32 {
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
pub(super) fn adjust_visual(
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
pub(super) enum ColAlign {
    Left,
    Center,
    Right,
}

/// Column cookie from the header separator row (`<l>`, `<15>`,
/// `<r10>`, …): GUI width cap in chars + forced alignment.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ColCookie {
    pub(super) width: Option<usize>,
    pub(super) align: Option<ColAlign>,
}

#[derive(Clone)]
pub(super) struct TableVisual {
    pub(super) table_start: usize,
    pub(super) grid: Rc<orgpaper_core::table::TableGrid>,
    /// Per all-rows-index raw content ranges per cell (None for rules).
    pub(super) cell_ranges: Vec<Option<Vec<(usize, usize)>>>,
    pub(super) col_widths: Vec<f32>,
    pub(super) col_x: Vec<f32>, // relative to content x
    /// Effective alignment per column (cookie or numeric auto).
    pub(super) aligns: Vec<ColAlign>,
    /// Row heights in grid-row order (rules 12, data >= 30, taller
    /// when a cell wraps to its column cap).
    pub(super) row_heights: Vec<f32>,
    /// Markup objects in the document (for styled cell rendering);
    /// collected once in `table_visual` instead of per paint/click.
    pub(super) markups: Vec<MarkupSpan>,
    /// Link objects in the document (description rendered in cells).
    pub(super) links: Vec<LinkSpan>,
    /// Header row (first data row when a rule follows it), if any.
    pub(super) header_addr: Option<usize>,
}

/// Approx px per display char at the table font size; used for
/// desired widths and for deriving per-column wrap caps from the
/// allocated widths.
pub(super) const TABLE_CHAR_W: f32 = 8.2;

/// Wrap cap in display chars for an allocated column width
/// (16px = cell padding on both sides).
pub(super) fn col_cap_chars_for_width(cw: f32) -> usize {
    (((cw - 16.0) / TABLE_CHAR_W) + 0.01).floor().max(1.0) as usize
}

/// Allocate column widths from the desired widths: width-cookie
/// columns keep their cookie width, the rest share what is left
/// equally. The result never totals more than `available` (the
/// page content width): when the desired widths overflow it,
/// cookie columns shrink proportionally and flex columns split
/// the remainder; a final proportional pass absorbs any residue
/// from the 48px floor applied to tiny cookie columns, so a
/// narrow window wraps/skews the table instead of clipping its
/// right edge off-screen.
pub(super) fn allocate_col_widths(
    desired: &[f32],
    has_cookie: &[bool],
    available: f32,
) -> Vec<f32> {
    let available = available.max(1.0);
    let total_desired: f32 = desired.iter().sum();
    let flex_count = has_cookie.iter().filter(|c| !**c).count();
    let mut widths: Vec<f32> = Vec::with_capacity(desired.len());
    if total_desired > available {
        let scale = available / total_desired;
        let cookie_taken: f32 = desired
            .iter()
            .zip(has_cookie)
            .filter(|(_, c)| **c)
            .map(|(d, _)| d * scale)
            .sum();
        let flex_share = if flex_count > 0 {
            ((available - cookie_taken) / flex_count as f32).max(0.0)
        } else {
            0.0
        };
        for (d, cookie) in desired.iter().zip(has_cookie) {
            widths.push(if *cookie { d * scale } else { flex_share });
        }
    } else {
        let cookie_taken: f32 = desired
            .iter()
            .zip(has_cookie)
            .filter(|(_, c)| **c)
            .map(|(d, _)| d.max(48.0))
            .sum();
        let flex_share = if flex_count > 0 {
            ((available - cookie_taken) / flex_count as f32).max(0.0)
        } else {
            0.0
        };
        for (d, cookie) in desired.iter().zip(has_cookie) {
            widths.push(if *cookie { d.max(48.0) } else { flex_share });
        }
    }
    let total: f32 = widths.iter().sum();
    if total > available && total > 0.0 {
        let scale = available / total;
        for w in &mut widths {
            *w *= scale;
        }
    }
    widths
}

impl TableVisual {
    /// Wrap cap in display chars for column `ci`, from its
    /// allocated width. Columns without a width cookie wrap here
    /// too when the table overflows the available width and they
    /// were scaled down; a cookie column's cap is its cookie
    /// width unless scaling shrank it further.
    pub(super) fn col_cap_chars(&self, ci: usize) -> usize {
        let cw = self.col_widths.get(ci).copied().unwrap_or(48.0);
        col_cap_chars_for_width(cw)
    }

    /// Source content range of one cell, if present.
    pub(super) fn cell_range(&self, addr_row: usize, ci: usize) -> Option<(usize, usize)> {
        self.cell_ranges
            .get(addr_row)
            .and_then(|v| v.as_ref())
            .and_then(|ranges| ranges.get(ci))
            .copied()
    }
}

/// Display range of the active (being edited) cell: the trimmed
/// content range `content` (orgcst excludes the alignment padding
/// around the text), extended to cover the caret and the selection
/// when they sit in that padding — a typed trailing space lies
/// past `content.end`, spaces typed at the cell start lie before
/// `content.start`. Alignment padding itself is never displayed,
/// so text typed into an aligned empty cell (whose insertion
/// point is at the closing pipe, after the padding) paints at the
/// cell's left edge instead of after the padding. A
/// whitespace-only range collapses to a point: nothing paints and
/// the caret sits at the display start.
pub(super) fn active_cell_range(
    text: &str,
    seg: (usize, usize),
    content: (usize, usize),
    caret: usize,
    sel: (usize, usize),
) -> (usize, usize) {
    let (s0, e0) = seg;
    let cs = content.0.clamp(s0, e0);
    let ce = content.1.clamp(s0, e0);
    let in_seg = |off: usize| (s0..=e0).contains(&off);
    let mut ds = cs;
    let mut de = ce;
    if in_seg(caret) {
        ds = ds.min(caret);
        de = de.max(caret);
    }
    for off in [sel.0, sel.1] {
        if in_seg(off) {
            ds = ds.min(off);
            de = de.max(off);
        }
    }
    if de < ds {
        de = ds;
    }
    if text[ds..de].trim().is_empty() {
        de = ds;
    }
    (ds, de)
}

/// Parse one separator segment into a cookie (`<l>`, `<15>`, `<c10>`…).
pub(super) fn parse_cookie_segment(seg: &str) -> ColCookie {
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
pub(super) fn wrap_cell_text(text: &str, max_chars: usize) -> Vec<String> {
    if max_chars == 0 {
        return vec![text.to_string()];
    }
    wrap_cell_ranges(text, max_chars)
        .iter()
        .map(|&(s, e)| text[s..e].split_whitespace().collect::<Vec<_>>().join(" "))
        .collect()
}

/// First valid cookie token (`<l15>` etc.) inside a cell text.
pub(super) fn find_cookie_token(text: &str) -> Option<String> {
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
pub(super) fn cookie_segments(text: &str) -> Vec<(String, bool)> {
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
pub(super) fn is_punct_char(c: char) -> bool {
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

pub(super) fn is_punct_token(word: &str) -> bool {
    !word.is_empty() && word.chars().all(is_punct_char)
}

/// One markup object in the document: full range (markers
/// included) and inner range, as absolute source offsets.
#[derive(Clone, Copy, Debug)]
pub(super) struct MarkupSpan {
    pub(super) full_start: usize,
    pub(super) inner_start: usize,
    pub(super) inner_end: usize,
    pub(super) full_end: usize,
    pub(super) style: RunStyle,
}

/// Markup objects in the document. Used to render emphasis inside
/// table cells (tables are not segmented by decorations).
pub(super) fn table_markup_spans(doc: &Document, full_text: &str) -> Vec<MarkupSpan> {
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
pub(super) struct LinkSpan {
    pub(super) full_start: usize,
    pub(super) desc: Option<(usize, usize)>,
    pub(super) full_end: usize,
}

/// Link objects in the document. Used to render link descriptions
/// in table cells (tables are not segmented by decorations).
pub(super) fn table_link_spans(doc: &Document, _full_text: &str) -> Vec<LinkSpan> {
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
pub(super) struct CellSeg {
    pub(super) text: String,
    pub(super) style: RunStyle,
    pub(super) src_start: usize,
}

/// Cell text made safe for GPUI's `shape_line`, which panics on
/// newlines. A malformed table (a row whose closing pipe was
/// killed, a yanked multi-line string) can put a newline inside a
/// cell's source range; replacing '\n'/'\r' with a space keeps the
/// byte length, so source-to-display offset mapping still holds.
pub(super) fn shape_safe(text: &str) -> String {
    text.chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect()
}

/// Visible styled segments of one cell plus its cookie tokens
/// (painted faint separately, as before). Falls back to a single
/// plain segment when the grid text cannot be mapped back to the
/// source range (e.g. `\vert{}` unescaping changed the bytes).
pub(super) fn cell_styled_segments(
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
pub(super) fn cell_run(text: &str, style: RunStyle, theme: &Theme, source_mode: bool) -> TextRun {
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
pub(super) fn cell_visible_text(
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
pub(super) fn cell_line_runs(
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
pub(super) fn src_to_cell_visible(segs: &[CellSeg], src_off: usize) -> usize {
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
pub(super) fn visual_line_index(ranges: &[(usize, usize)], voff: usize) -> usize {
    ranges.iter().rposition(|(s, _)| voff >= *s).unwrap_or(0)
}

/// Up/Down target visible offset within a (possibly wrapped)
/// cell: move one visual line, preserving the intra-line offset.
/// `None` when already on the first/last visual line (the caller
/// then moves to the cell above/below, preserving the whole-cell
/// visible offset clamped to its length).
pub(super) fn vertical_visual_target(
    ranges: &[(usize, usize)],
    voff: usize,
    dir: i32,
) -> Option<usize> {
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
pub(super) fn neighbor_in_rows(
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

/// Column whose span contains content-relative `x`: the last column
/// starting at or before `x` (0 when `x` is left of every column).
/// Pure core of entering a table vertically from an adjacent line,
/// where the caret's x on that line picks the entry column.
pub(super) fn column_for_x(col_x: &[f32], x: f32) -> usize {
    let mut col = 0usize;
    for (i, &cx) in col_x.iter().enumerate() {
        if x >= cx {
            col = i;
        } else {
            break;
        }
    }
    col
}

/// Pure core of `toggle_heading_at_caret`: given one line (no
/// newline) and the caret's byte offset in it, return the toggled
/// line and the caret's new offset in it. A heading (`*`s + space)
/// loses its stars; anything else gains a `* ` prefix. `*s` without
/// a following space (emphasis runs like `**bold`) are not headings.
pub(super) fn toggle_heading_in_line(line: &str, caret_off: usize) -> (String, usize) {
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
pub(super) fn kill_line_range(
    text: &str,
    caret: usize,
    cell_end: Option<usize>,
) -> Option<(usize, usize)> {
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
pub(super) fn cell_visible_to_src(segs: &[CellSeg], off: usize) -> usize {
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
pub(super) fn wrap_cell_ranges(text: &str, max_chars: usize) -> Vec<(usize, usize)> {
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
pub(super) struct ImageLineInfo {
    pub(super) path: PathBuf,
    pub(super) caption: Option<String>,
}

/// Display line height (pixels) of transclude block rows — shared by
/// the layout estimate and the shaped visual.
pub(super) const TRANS_LINE_HEIGHT: f32 = 20.0;

/// One shaped display line of a transclude block. The gutter shows
/// the line's own number in the target file (not the Org file's);
/// `number == 0` marks the error line of an unreadable target (no
/// number painted).
pub(super) struct TransRow {
    /// `None` for an empty line (nothing to shape or paint).
    pub(super) shaped: Option<Rc<gpui::ShapedLine>>,
    pub(super) width: f32,
    pub(super) number: usize,
}

/// The read-only content of a `#+transclude:` block: shaped display
/// lines inserted after the directive line's entry. The content is
/// not buffer text — editing, search and saving never see it.
pub(super) struct TranscludeVisual {
    /// Index into `Decorations::transcludes`.
    pub(super) block_idx: usize,
    /// Directive line range (the block's anchor).
    pub(super) anchor: usize,
    pub(super) anchor_end: usize,
    pub(super) rows: Vec<TransRow>,
    pub(super) line_height: f32,
    pub(super) height: f32,
}

pub(super) enum LayoutEntry {
    Text(TextVisual),
    Table(TableVisual),
    Transclude(Rc<TranscludeVisual>),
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
    pub(super) fn src_range(&self) -> (usize, usize) {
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
            LayoutEntry::Transclude(tv) => (tv.anchor, tv.anchor_end),
            LayoutEntry::Image {
                src_line_start,
                src_line_end,
                ..
            } => (*src_line_start, *src_line_end),
        }
    }

    pub(super) fn height(&self, line_height_default: f32) -> f32 {
        match self {
            LayoutEntry::Text(t) => t.height,
            LayoutEntry::Table(tv) => tv.row_heights.iter().sum::<f32>() + 8.0,
            LayoutEntry::Transclude(tv) => tv.height,
            LayoutEntry::Image { bounds_h, .. } => *bounds_h,
        }
        .max(line_height_default * 0.0)
        .max(0.0)
    }
}

pub(super) struct HitWidget {
    // content coordinates: x relative to content column, y relative to content top
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
    pub(super) kind: WidgetKind,
}

pub(super) struct FoldHit {
    /// Content coordinates (x relative to the text column, so the
    /// fringe sits at negative x).
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
    pub(super) key: usize,
}

pub(super) struct CellHit {
    pub(super) table_start: usize,
    pub(super) addr_row: usize,
    pub(super) col: usize,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) w: f32,
    pub(super) h: f32,
    pub(super) cell_src_start: usize,
    pub(super) cell_src_end: usize,
}

pub(super) struct LayoutCache {
    pub(super) bounds: Bounds<Pixels>,
    pub(super) content_x: f32,
    pub(super) content_w: f32,
    /// Width reserved left of the text column for the gutter:
    /// `[chevron][gap]` plus, when line numbers are on, the numbers
    /// column. The chevron glyph's left edge sits at `-gutter_w`.
    pub(super) gutter_w: f32,
    /// Line-number column width inside `gutter_w` (0 when off):
    /// the widest number's glyphs plus the gap to the text column.
    /// The remainder of the gutter is the chevron column that sits
    /// BEFORE the numbers.
    pub(super) numbers_w: f32,
    pub(super) entries: Vec<LayoutEntry>,
    pub(super) y_tops: Vec<f32>,
    pub(super) widgets: Vec<HitWidget>,
    pub(super) cells: Vec<CellHit>,
    pub(super) fold_hits: Vec<FoldHit>,
    /// Full content height in px (for the overlay scrollbar geometry).
    pub(super) total_height: f32,
}
