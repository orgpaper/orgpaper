use super::*;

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
            // Layout pass is complete: clear the LAYOUT invalidation flag.
            view.pending.remove(CacheFlags::layout());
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

pub(super) fn paint_layout(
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
    // An active virtual selection contributes its block's directive
    // boundary, so the physical lines between the two endpoints stay
    // highlighted while the block paints its own rows.
    let (sel_start, sel_end) = view.effective_selection_range();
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
                // Transclude blocks paint their rows' own target-file
                // numbers inside the entry arm.
                LayoutEntry::Transclude(_) => None,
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
            // Right-edge Open button on #+transclude: directive lines.
            if !view.source_mode
                && view
                    .decorations
                    .as_ref()
                    .is_some_and(|d| d.transclude_at(t.src_start).is_some())
            {
                paint_open_button(view, t, entry_origin, cache.content_w, window, cx);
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
                            hay_owned = view
                                .buffer
                                .slice_to_string(t.src_start..t.src_end)
                                .to_lowercase();
                            &hay_owned
                        } else {
                            &view.buffer.slice_to_string(t.src_start..t.src_end)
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
                        let eff = if view.buffer.byte_at(*gs) == Some(b'\n') {
                            (*gs + 1).min(view.buffer.len())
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
            LayoutEntry::Transclude(tv) => {
                paint_transclude(view, tv, entry_origin, cache, window, cx);
            }
        }
    }
    if focused {
        if let Some((rect, color)) = caret_rect {
            window.paint_quad(fill(rect, color));
        }
    }
}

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

pub(super) fn offset_from_utf16(text: &str, utf16: usize) -> usize {
    let mut units = 0usize;
    for (i, c) in text.char_indices() {
        if units >= utf16 {
            return i;
        }
        units += c.len_utf16();
    }
    text.len()
}

pub(super) fn offset_to_utf16(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())]
        .chars()
        .map(|c| c.len_utf16())
        .sum()
}

pub(super) fn range_to_utf16(text: &str, r: &(usize, usize)) -> std::ops::Range<usize> {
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
        let text = self.buffer.snapshot();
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
            range: range_to_utf16(&self.buffer.snapshot(), &(a, b)),
            reversed: self.buffer.anchor > self.buffer.head,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: std::ops::Range<usize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.buffer.snapshot();
        let a = offset_from_utf16(&text, range.start);
        let b = offset_from_utf16(&text, range.end);
        self.buffer.anchor = a;
        self.buffer.head = b;
        cx.notify();
    }

    fn text_length_utf16(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(offset_to_utf16(&self.buffer.snapshot(), self.buffer.len()))
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked_range
            .map(|r| range_to_utf16(&self.buffer.snapshot(), &r))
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
        // Typed/IME text never lands in a transclude block (the
        // content is display-only).
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        let (start, end) = match range {
            Some(r) => (
                offset_from_utf16(&self.buffer.snapshot(), r.start),
                offset_from_utf16(&self.buffer.snapshot(), r.end),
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
                let t = self.buffer.snapshot();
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
                let base = offset_to_utf16(&self.buffer.snapshot(), start);
                let a = offset_from_utf16(&self.buffer.snapshot(), base + sel.start);
                let b = offset_from_utf16(&self.buffer.snapshot(), base + sel.end);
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
        let text = self.buffer.snapshot();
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
        Some(offset_to_utf16(&self.buffer.snapshot(), off))
    }
}
