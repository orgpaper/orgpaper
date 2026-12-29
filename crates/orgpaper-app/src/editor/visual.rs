use super::*;

/// Theme syntax color for a highlight role — shared by the src-body
/// runs and the transclude display lines.
fn syntax_role_color(role: SyntaxRole, t: &Theme) -> Hsla {
    let p = &t.syntax;
    match role {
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
    }
}

impl EditorView {
    // -- line building --------------------------------------------------------------

    pub(super) fn font_size_for(&self, line: &LineDeco) -> (f32, f32) {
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
            | BlockClass::TranscludeHeader
            | BlockClass::CommentBlock
            | BlockClass::ExportHeader
            | BlockClass::ExportBody
            | BlockClass::DynamicHeader
            | BlockClass::LatexBlock
            | BlockClass::FixedWidth
            | BlockClass::CommentLine
            | BlockClass::ClockLine => (13.5, 20.0),
            BlockClass::Keyword => (13.5, 20.0),
            // `#+TITLE:` lines size like a second-level heading.
            BlockClass::TitleKeyword => (21.0, 21.0 * 1.35),
            BlockClass::Planning { .. } => (15.0, 22.0),
            BlockClass::HorizontalRule => (13.0, 18.0),
            _ => (16.0, 24.0),
        }
    }

    pub(super) fn run_style(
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
            // The transclude directive line is monospace like the
            // src body it introduces (whole line, link included).
            || matches!(
                block,
                BlockClass::SrcBody | BlockClass::DrawerBody | BlockClass::TranscludeHeader
            );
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
            RunStyle::Syntax(role) => (syntax_role_color(role, t), Some(t.code_bg), None, false),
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
    pub(super) fn caret_style_for(&self, line: &LineDeco) -> Option<RunStyle> {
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
    pub(super) fn shape_key(&self, line: &LineDeco, content_w: f32) -> (u64, u64, u32) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.buffer.hash_range(line.src_start..line.src_end, &mut h);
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
    pub(super) fn shaped_height(&self, key: &(u64, u64, u32)) -> Option<f32> {
        self.shape_cache.get(key).map(|e| e.template.height)
    }

    pub(super) fn build_text_visual(
        &mut self,
        line_idx: usize,
        line: &LineDeco,
        window: &mut Window,
        content_w: f32,
    ) -> Rc<TextVisual> {
        let cache_key = self.shape_key(line, content_w);
        self.build_text_visual_key(line_idx, line, window, content_w, cache_key)
    }

    pub(super) fn build_text_visual_key(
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
            let plain = seg.display == self.buffer.slice_to_string(seg.src_start..seg.src_end);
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
            if pts > pls && pts <= self.buffer.len() {
                // Cross-line item text: measure only the final
                // line's segment (see cont_prefix_start).
                let pls = cont_prefix_start(&self.buffer.snapshot(), pls, pts);
                let slice = self.buffer.slice_to_string(pls..pts);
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
                    let src_line = self.buffer.slice_to_string(line.src_start..line.src_end);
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

    pub(super) fn image_line_info(&self, line: &LineDeco) -> Option<ImageLineInfo> {
        // Precomputed per text change in `compute_image_lines`
        // (was: walk every link for every line on every frame).
        self.image_lines.get(&line.src_start).cloned()
    }

    pub(super) fn table_cache_key(
        &self,
        table_start: usize,
        table_end: usize,
        content_w: f32,
    ) -> (usize, u64, u32) {
        use std::hash::Hasher;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.buffer.hash_range(table_start..table_end, &mut h);
        (table_start, h.finish(), content_w.to_bits())
    }

    pub(super) fn cached_table_height(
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
    pub(super) fn table_visual(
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
    pub(super) fn estimate_text_height(&self, line: &LineDeco, content_w: f32) -> f32 {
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
    pub(super) fn image_disp_size(
        &mut self,
        path: &std::path::Path,
        content_w: f32,
    ) -> Option<(f32, f32)> {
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

    pub(super) fn compute_table_visual(
        &self,
        table_start: usize,
        content_w: f32,
    ) -> Option<Rc<TableVisual>> {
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
            Some(doc) => table_markup_spans(doc, &self.buffer.snapshot()),
            None => Vec::new(),
        };
        let links: Vec<LinkSpan> = match self.document.as_ref() {
            Some(doc) => table_link_spans(doc, &self.buffer.snapshot()),
            None => Vec::new(),
        };
        // Column cookies from the first separator (rule) row.
        let mut cookies = vec![ColCookie::default(); cols];
        if let Some(rule) = grid.rows.iter().find(|r| r.rule) {
            let line = self.buffer.slice_to_string(rule.range.0..rule.range.1);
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
                        cell_visible_text(&self.buffer.snapshot(), range, cell, &markups, &links);
                    w = w.max(UnicodeWidthStr::width(visible.as_str()) as f32);
                }
            }
            desired[c] = (w * TABLE_CHAR_W + 16.0).max(48.0);
        }
        // Columns without a width cookie try to be equal: each
        // gets the same share of what the cookie columns leave
        // (scaled proportionally in the overflow case, where the
        // cookie columns themselves shrink). The allocation never
        // totals more than the page content width, so a narrow
        // window wraps the table instead of clipping it.
        let has_cookie: Vec<bool> = cookies.iter().map(|c| c.width.is_some()).collect();
        let col_widths = allocate_col_widths(&desired, &has_cookie, content_w);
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
                            let visible = cell_visible_text(
                                &self.buffer.snapshot(),
                                range,
                                cell,
                                &markups,
                                &links,
                            );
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

    pub(super) fn rect_for_src_range(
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
                                    let raw = shape_safe(&self.buffer.slice_to_string(*rs..*re));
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
                LayoutEntry::Transclude(_) => {}
            }
        }
        None
    }

    // -- transclude blocks -----------------------------------------------

    /// Shaped read-only content for transclude block `block_idx`,
    /// cached by (anchor, content hash): an unchanged target is not
    /// re-shaped per frame; a re-read target (new content hash) misses.
    /// Rows shape at a fixed size and never wrap, so the content width
    /// plays no part.
    pub(super) fn transclude_visual(
        &mut self,
        block_idx: usize,
        window: &mut Window,
    ) -> Option<Rc<TranscludeVisual>> {
        use std::hash::{Hash, Hasher};
        let dec = self.decorations.as_ref()?;
        let block = dec.transcludes.get(block_idx)?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        block.anchor.hash(&mut h);
        block.error.hash(&mut h);
        if let Some(lines) = &block.lines {
            for tl in lines {
                tl.number.hash(&mut h);
                tl.text.hash(&mut h);
                for (s, e, role) in &tl.hl {
                    (s, e, *role as u8).hash(&mut h);
                }
            }
        }
        let key = (block.anchor, h.finish());
        if let Some(hit) = self.transclude_visual_cache.get(&key) {
            return Some(hit.clone());
        }
        let line_height = TRANS_LINE_HEIGHT;
        // Unreadable target: its single display line (also in
        // `lines` for hit-testing/copy) shapes muted, with no
        // gutter number; readable blocks shape their lines.
        let rows: Vec<TransRow> = if let Some(error) = &block.error {
            {
                let text = error.clone();
                let run = TextRun {
                    len: text.len(),
                    font: mono_font(FontWeight::NORMAL),
                    color: self.theme.muted,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let shaped = window.text_system().shape_line(
                    SharedString::from(text.clone()),
                    px(13.5),
                    &[run],
                    None,
                );
                let width = f32::from(shaped.x_for_index(text.len()));
                vec![TransRow {
                    shaped: Some(Rc::new(shaped)),
                    width,
                    number: 0,
                }]
            }
        } else {
            block
                .lines
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .map(|tl| self.shape_trans_row(tl, window))
                .collect()
        };
        let height = rows.len() as f32 * line_height;
        let visual = Rc::new(TranscludeVisual {
            block_idx,
            anchor: block.anchor,
            anchor_end: block.anchor_end,
            rows,
            line_height,
            height,
        });
        if self.transclude_visual_cache.len() > 32 {
            self.transclude_visual_cache.clear();
        }
        self.transclude_visual_cache.insert(key, visual.clone());
        Some(visual)
    }

    /// Shape one transclude display line: monospace at the src-body
    /// size, runs from the highlight spans (tabs expanded like the
    /// text lines). An empty line shapes nothing (the row still
    /// occupies its height).
    fn shape_trans_row(&self, tl: &crate::transclude::TransLine, window: &mut Window) -> TransRow {
        let display: String = if tl.text.contains('\t') {
            tl.text.replace('\t', "    ")
        } else {
            tl.text.clone()
        };
        if display.is_empty() {
            return TransRow {
                shaped: None,
                width: 0.0,
                number: tl.number,
            };
        }
        let mut runs: Vec<TextRun> = Vec::new();
        let mut pos = 0usize;
        for &(s, e, role) in &tl.hl {
            let s = s.min(display.len());
            let e = e.min(display.len()).max(s);
            if s > pos {
                runs.push(TextRun {
                    len: s - pos,
                    font: mono_font(FontWeight::NORMAL),
                    color: self.theme.ink,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
            }
            if e > s {
                runs.push(TextRun {
                    len: e - s,
                    font: mono_font(FontWeight::NORMAL),
                    color: syntax_role_color(role, &self.theme),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
                pos = e;
            } else {
                pos = pos.max(e);
            }
        }
        if pos < display.len() {
            runs.push(TextRun {
                len: display.len() - pos,
                font: mono_font(FontWeight::NORMAL),
                color: self.theme.ink,
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
        let shaped = window.text_system().shape_line(
            SharedString::from(display.clone()),
            px(13.5),
            &runs,
            None,
        );
        let width = f32::from(shaped.x_for_index(display.len()));
        TransRow {
            shaped: Some(Rc::new(shaped)),
            width,
            number: tl.number,
        }
    }

    /// Off-screen placeholder for a transclude block: estimated height,
    /// no shaped rows (paint culls it; hit-testing only sees shaped
    /// entries).
    pub(super) fn placeholder_transclude_visual(
        &self,
        block_idx: usize,
        anchor: usize,
        anchor_end: usize,
        height: f32,
    ) -> Rc<TranscludeVisual> {
        Rc::new(TranscludeVisual {
            block_idx,
            anchor,
            anchor_end,
            rows: Vec::new(),
            line_height: TRANS_LINE_HEIGHT,
            height,
        })
    }
}
