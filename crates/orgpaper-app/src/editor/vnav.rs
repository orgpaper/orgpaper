//! Transclude blocks: mouse-only selection and copy, opening the
//! target (the directive's file link and the block's context menu),
//! and block painting. The block content is display-only (not
//! buffer text): the caret never enters a block — keyboard motion
//! (C-n/C-p) skips it to the next real line — while the mouse can
//! drag-select its lines and copy them. Writing after a directive
//! is plain editing of the directive's own line and the lines
//! around it; nothing here inserts text on the user's behalf.

use std::path::{Path, PathBuf};

use super::*;
use crate::transclude::{
    Endpoint, TranscludeBlock, VPos, assemble_selection, grapheme_byte, order_endpoints,
    vpos_to_endpoint,
};

impl EditorView {
    // -- state helpers ---------------------------------------------------

    /// Drop the virtual selection (the buffer caret is untouched — it
    /// never sits in a block).
    pub(super) fn clear_virtual(&mut self) {
        self.vcaret = None;
        self.vanchor = None;
        self.vselect = false;
    }

    /// The transclude block under a window point: (directive anchor,
    /// target path). The context menu keys its Open/Copy items off it.
    pub fn transclude_block_at(&self, pos: Point<Pixels>) -> Option<(usize, PathBuf)> {
        let (bi, _, _) = self.transclude_at(pos)?;
        let b = self.decorations.as_ref()?.transcludes.get(bi)?;
        Some((b.anchor, b.path.clone()))
    }

    /// The transclude directive link under a buffer offset: the
    /// `[[file:…]]` span of a directive line and its resolved target.
    /// Keyword values hold no CST objects, so the link never appears
    /// in `doc.links()`; hover and ctrl+click hit-test through here.
    pub fn transclude_link_at_offset(&self, off: usize) -> bool {
        // Half-open `[start, end)`: the offset just past `]]` is
        // already outside the link (e.g. on `:src`).
        self.decorations.as_ref().is_some_and(|dec| {
            dec.transcludes
                .iter()
                .any(|b| off >= b.link.0 && off < b.link.1)
        })
    }

    /// The resolved target of the `#+transclude:` directive link when
    /// the caret sits on its `[[file:…]]` span. The "no link at point"
    /// fallback for RET, ctrl+click and the OpenLink menu item.
    pub fn transclude_link_target_at_caret(&mut self) -> Option<PathBuf> {
        self.ensure_decorations();
        let caret = self.buffer.cursor();
        let dec = self.decorations.as_ref()?;
        let b = dec
            .transcludes
            .iter()
            .find(|b| caret >= b.link.0 && caret < b.link.1)?;
        Some(b.path.clone())
    }

    /// Open a transclude target: init.org opens it in a split to the
    /// right (the settings brochure is edited in place); an Org target
    /// replaces the current buffer like find-file does — the old buffer
    /// stays alive with its edits; anything else goes to the system's
    /// default handler.
    pub fn open_transclude_target(&mut self, path: &Path, cx: &mut Context<Self>) {
        let init = self.service.locations().init_file.clone();
        let is_init = self.buffer.path.as_deref().is_some_and(|p| {
            let cp = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            let ci = std::fs::canonicalize(&init).unwrap_or(init);
            cp == ci
        });
        if is_init {
            if let Some(target) = self.context_menu_target.clone() {
                let path = path.to_path_buf();
                cx.defer(move |cx| {
                    let _ = target.update(cx, |ws, cx| ws.open_in_split(&path, true, cx));
                });
            }
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("org"))
        {
            if let Some(target) = self.context_menu_target.clone() {
                let path = path.to_path_buf();
                cx.defer(move |cx| {
                    let _ = target.update(cx, |ws, cx| ws.open_file_replace(&path, None, cx));
                });
            }
        } else if let Err(e) = self.service.open_external(path) {
            self.echo_owned(e, cx);
        }
    }

    /// Copy a transclude block: the active selection when it touches
    /// this block, otherwise the whole block's content, one line
    /// per row. (A selection elsewhere never substitutes: right-
    /// clicking block B with a selection in block A copies all of B.)
    pub fn copy_transclude_block(&mut self, anchor: usize, cx: &mut Context<Self>) {
        let touches = self.vselect
            && self
                .decorations
                .as_ref()
                .and_then(|d| d.transcludes.iter().position(|b| b.anchor == anchor))
                .is_some_and(|bi| self.virtual_selection_span(bi).is_some());
        let text = if touches {
            self.virtual_selection_text().filter(|t| !t.is_empty())
        } else {
            None
        };
        let text = text.or_else(|| {
            self.decorations
                .as_ref()
                .and_then(|d| d.transclude_at(anchor))
                .and_then(|b| b.lines.as_ref())
                .map(|ls| {
                    ls.iter()
                        .map(|tl| tl.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
        });
        if let Some(text) = text {
            set_clipboard(cx, &text);
        }
    }

    /// Mark a virtual selection active: the real selection yields (the
    /// two never paint at once); the buffer caret stays where it is.
    pub(super) fn begin_virtual_selection(&mut self) {
        if self.buffer.anchor != self.buffer.head {
            let h = self.buffer.head;
            self.buffer.collapse(h);
        }
        self.vselect = true;
    }

    /// The selection range the real-text painters use while a virtual
    /// selection is active: the virtual endpoint contributes its
    /// block's directive-line end (the physical lines between the two
    /// endpoints belong to the selection), the real endpoint stays.
    /// Without a virtual selection: the buffer's own range.
    pub(super) fn effective_selection_range(&self) -> (usize, usize) {
        let default = self.buffer.selection_range();
        if !self.vselect {
            return default;
        }
        let boundary = |v: &VPos| {
            self.decorations
                .as_ref()
                .and_then(|d| d.transclude_at(v.anchor))
                .map(|b| b.anchor_end)
        };
        let a_v = self.vanchor.as_ref().and_then(boundary);
        let h_v = self.vcaret.as_ref().and_then(boundary);
        match (a_v, h_v) {
            (Some(av), None) => {
                let r = self.buffer.head;
                (av.min(r), av.max(r))
            }
            (None, Some(hv)) => {
                let r = self.buffer.anchor;
                (hv.min(r), hv.max(r))
            }
            // Both endpoints virtual: the physical lines between the
            // two directive boundaries belong to the selection (the
            // blocks paint their own rows). In one block the range
            // is empty and only the block rows paint.
            (Some(av), Some(hv)) => (av.min(hv), av.max(hv)),
            // Neither endpoint resolves virtual: the buffer's range.
            _ => default,
        }
    }

    // -- selection / copy ---------------------------------------------------

    /// The copied text for a selection touching transclude blocks
    /// (document order; virtual lines join with newlines), `None` when
    /// both endpoints are real or a stored position went stale.
    pub(super) fn virtual_selection_text(&self) -> Option<String> {
        // Only an active selection copies; a passive point (mousedown
        // without drag) copies nothing.
        if !self.vselect {
            return None;
        }
        let dec = self.decorations.as_ref()?;
        let a = match &self.vanchor {
            Some(v) => vpos_to_endpoint(&dec.transcludes, v)?,
            None => Endpoint::Real(self.buffer.anchor),
        };
        let h = match &self.vcaret {
            Some(v) => vpos_to_endpoint(&dec.transcludes, v)?,
            None => Endpoint::Real(self.buffer.head),
        };
        if a == h {
            return Some(String::new());
        }
        assemble_selection(a, h, &dec.transcludes, |s, e| {
            self.buffer.slice_to_string(s..e)
        })
    }

    /// The row range of transclude block `block_idx` the current
    /// selection covers, as `(from_line, from_col, to_line, to_col)`;
    /// `to_line == usize::MAX` means "through the block's last line".
    /// `None` when the selection does not touch the block.
    pub(super) fn virtual_selection_span(
        &self,
        block_idx: usize,
    ) -> Option<(usize, usize, usize, usize)> {
        // A passive point paints no selection: only an active one
        // (`vselect`) covers rows.
        if !self.vselect {
            return None;
        }
        let dec = self.decorations.as_ref()?;
        let a = match &self.vanchor {
            Some(v) => vpos_to_endpoint(&dec.transcludes, v)?,
            None => Endpoint::Real(self.buffer.anchor),
        };
        let h = match &self.vcaret {
            Some(v) => vpos_to_endpoint(&dec.transcludes, v)?,
            None => Endpoint::Real(self.buffer.head),
        };
        let (lo, hi) = order_endpoints(a, h, &dec.transcludes);
        let block = dec.transcludes.get(block_idx)?;
        // Classify this block against both endpoints in document
        // order (same keys as `order_endpoints`): strictly between
        // them it is fully covered, at an endpoint it is clipped to
        // that endpoint's (line, col), outside `None`. A virtual
        // position sits after its block's directive-line end, so a
        // real lo at/before `anchor_end` precedes the block's lines
        // and a real hi at/after `anchor_end + 1` follows them.
        let from = match lo {
            Endpoint::Virt {
                block: b,
                line,
                col,
            } if b == block_idx => (line, col),
            Endpoint::Virt { block: b, .. } if b < block_idx => (0, 0),
            Endpoint::Virt { .. } => return None,
            Endpoint::Real(o) if block.anchor_end >= o => (0, 0),
            Endpoint::Real(_) => return None,
        };
        let to = match hi {
            Endpoint::Virt {
                block: b,
                line,
                col,
            } if b == block_idx => (line, col),
            Endpoint::Virt { block: b, .. } if b > block_idx => (usize::MAX, usize::MAX),
            Endpoint::Virt { .. } => return None,
            Endpoint::Real(o) if block.anchor_end < o => (usize::MAX, usize::MAX),
            Endpoint::Real(_) => return None,
        };
        Some((from.0, from.1, to.0, to.1))
    }
}

// -- painting ----------------------------------------------------------------

/// Paint a transclude block's read-only rows: the code background,
/// the shaped lines, the rows' own target-file numbers in the gutter
/// and the selection overlay. The block paints no caret — the buffer
/// caret never sits here.
pub(super) fn paint_transclude(
    view: &EditorView,
    tv: &TranscludeVisual,
    entry_origin: Point<Pixels>,
    cache: &LayoutCache,
    window: &mut Window,
    cx: &mut App,
) {
    let theme = &view.theme;
    // One solid block background across the text column (like src bodies).
    window.paint_quad(fill(
        Bounds::new(entry_origin, size(px(cache.content_w), px(tv.height))),
        theme.code_bg,
    ));
    let block: Option<&TranscludeBlock> = view
        .decorations
        .as_ref()
        .and_then(|d| d.transcludes.get(tv.block_idx));
    let span = view.virtual_selection_span(tv.block_idx);
    let mut sel_color = theme.accent;
    sel_color.a = 0.45;
    // Display x for a virtual column of row `ri` (tabs expand).
    let x_at = |ri: usize, col: usize| -> f32 {
        let Some(row) = tv.rows.get(ri) else {
            return 0.0;
        };
        let Some(shaped) = &row.shaped else {
            return 0.0;
        };
        let text = block
            .and_then(|b| b.lines.as_ref())
            .and_then(|ls| ls.get(ri))
            .map(|tl| tl.text.as_str())
            .unwrap_or("");
        let dbyte = display_byte_for(text, col).min(crate::transclude::display_len(text));
        f32::from(shaped.x_for_index(dbyte))
    };
    for (ri, row) in tv.rows.iter().enumerate() {
        let oy = entry_origin.y + px(ri as f32 * tv.line_height);
        // The row's own number in the target file (the gutter column).
        // Italic and muted — visually distinct from the Org file's
        // upright faint numbers, so the two gutters never read as one.
        // The error line (number 0) gets no number.
        if cache.numbers_w > 0.0 && row.number > 0 {
            let num_str = row.number.to_string();
            let mut font = window.text_style().font();
            font.style = gpui::FontStyle::Italic;
            let run = TextRun {
                len: num_str.len(),
                font,
                color: theme.muted,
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
                point(gx, oy),
                px(tv.line_height),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
        // Selection overlay for this row.
        if let Some((fl, fc, tl, tc)) = span
            && ri >= fl
            && (ri <= tl || tl == usize::MAX)
        {
            let x0 = if ri == fl { x_at(ri, fc) } else { 0.0 };
            let x1 = if tl != usize::MAX && ri == tl {
                x_at(ri, tc)
            } else {
                row.width
            };
            if x1 > x0 {
                let q = Bounds::new(
                    point(entry_origin.x + px(x0), oy),
                    size(px(x1 - x0), px(tv.line_height)),
                );
                window.paint_quad(fill(q, sel_color));
            }
        }
        if let Some(shaped) = &row.shaped {
            let _ = shaped.paint(
                point(entry_origin.x, oy),
                px(tv.line_height),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        }
    }
}

/// Display byte offset for the grapheme column `col` of `text` (tabs
/// expand to four spaces in the display, like the shaped rows).
fn display_byte_for(text: &str, col: usize) -> usize {
    let raw = grapheme_byte(text, col);
    let mut d = 0usize;
    for (i, ch) in text.char_indices() {
        if i >= raw {
            break;
        }
        d += if ch == '\t' { 4 } else { ch.len_utf8() };
    }
    d
}

/// Grapheme column for a display byte offset (the inverse of
/// [`display_byte_for`]), for click mapping.
pub(super) fn col_for_display_byte(text: &str, dbyte: usize) -> usize {
    let mut d = 0usize;
    let mut g = 0usize;
    for (_, gr) in text.grapheme_indices(true) {
        if d >= dbyte {
            return g;
        }
        d += if gr == "\t" { 4 } else { gr.len() };
        g += 1;
    }
    g
}
