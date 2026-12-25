use super::*;

struct MbInputElement {
    view: Entity<MinibufferView>,
}

struct MbPrepaint {
    line: Option<ShapedLine>,
    cursor_x: Option<f32>,
    /// Selection range in line coordinates (x0, x1), when the
    /// anchor..head region is non-empty.
    selection: Option<(f32, f32)>,
    scroll_dx: f32,
}

impl Element for MbInputElement {
    type RequestLayoutState = ();
    type PrepaintState = MbPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = gpui::Length::Definite(gpui::DefiniteLength::Fraction(1.0));
        style.size.height = px(26.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _req: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> MbPrepaint {
        let view = self.view.read(cx);
        let text: SharedString = view.state.input.clone().into();
        let style = window.text_style();
        let (sel_a, sel_b) = (view.anchor.min(view.head), view.anchor.max(view.head));
        // Split the runs at the selection so the selected text
        // can take the on-accent colour: the selection quad is
        // painted in the accent colour, which must also stay
        // visible over the input row's own selection background
        // (theme.selection is the same colour the row uses when
        // the input row is the selected find-file row, so a
        // selection-coloured quad would vanish into it).
        let mut runs: Vec<TextRun> = Vec::new();
        let mut push_run = |from: usize, to: usize, color: gpui::Hsla| {
            if to > from {
                runs.push(TextRun {
                    len: to - from,
                    font: style.font(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
            }
        };
        if sel_a != sel_b {
            push_run(0, sel_a, view.theme.ink);
            push_run(sel_a, sel_b, view.theme.accent_contrast);
            push_run(sel_b, text.len(), view.theme.ink);
        } else {
            push_run(0, text.len(), view.theme.ink);
        }
        if runs.is_empty() {
            // Empty input: shape_line still needs a run.
            runs.push(TextRun {
                len: 0,
                font: style.font(),
                color: view.theme.ink,
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(text, font_size, &runs, None);
        let cursor_x = Some(f32::from(line.x_for_index(view.cursor())));
        let selection = (sel_a != sel_b).then(|| {
            (
                f32::from(line.x_for_index(sel_a)),
                f32::from(line.x_for_index(sel_b)),
            )
        });
        // Keep the caret visible: scroll long input horizontally.
        let avail = f32::from(bounds.right() - bounds.left());
        let scroll_dx = match cursor_x {
            Some(cx) if cx > avail - 24.0 => (cx - (avail - 48.0).max(0.0)).max(0.0),
            _ => 0.0,
        };
        MbPrepaint {
            line: Some(line),
            cursor_x,
            selection,
            scroll_dx,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _req: &mut (),
        prepaint: &mut MbPrepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.handle_input(
            &self.view.read(cx).focus_handle(cx),
            ElementInputHandler::new(bounds, self.view.clone()),
            cx,
        );
        let scroll_dx = prepaint.scroll_dx;
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            // Region-selection highlight behind the text, in the
            // accent colour (not theme.selection, which is the
            // input row's own selected background and would make
            // the region invisible over it).
            if let Some((x0, x1)) = prepaint.selection {
                let theme = self.view.read(cx).theme;
                window.paint_quad(gpui::fill(
                    Bounds::new(
                        point(bounds.left() + px(x0 - scroll_dx), bounds.top()),
                        size(px((x1 - x0).max(0.0)), px(26.0)),
                    ),
                    theme.accent,
                ));
            }
            if let Some(line) = &prepaint.line {
                let _ = line.paint(
                    point(bounds.origin.x - px(scroll_dx), bounds.origin.y),
                    px(26.0),
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
            if let Some(x) = prepaint.cursor_x {
                let theme = self.view.read(cx).theme;
                let focused = self.view.read(cx).focus_handle.is_focused(window);
                if focused {
                    window.paint_quad(gpui::fill(
                        Bounds::new(
                            point(bounds.left() + px(x - scroll_dx), bounds.top()),
                            size(px(2.0), px(24.0)),
                        ),
                        theme.accent,
                    ));
                }
            }
        });
        self.view.update(cx, |view, _cx| {
            if let Some(line) = prepaint.line.take() {
                view.last_line = Some(line);
            }
            view.last_bounds = Some(bounds);
            view.input_scroll_dx = scroll_dx;
        });
    }
}

/// Title with the keybinding in parentheses colored separately:
/// `find-file (` + accent keys + `)`. Only for command candidates
/// whose title follows the `name (keys)` shape.
fn title_spans(title: String, is_cmd: bool, t: Theme) -> gpui::Div {
    if is_cmd && title.ends_with(')') {
        if let Some(open) = title.rfind(" (") {
            let (before, rest) = title.split_at(open + 2); // includes " ("
            let keys = &rest[..rest.len() - 1]; // strip closing paren
            return div()
                .flex()
                .flex_row()
                .child(before.to_string())
                .child(div().text_color(t.accent).child(keys.to_string()))
                .child(")");
        }
    }
    div().child(title)
}

impl Render for MinibufferView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        if !self.state.is_open() {
            return div().into_any_element();
        }
        let total = self.state.filtered.len();
        let prompt = self.state.prompt.clone();
        let input_row_selected = self.state.input_selected;
        let win_start = self.state.win_start();
        // Selection/window movement (keys, wheel, drag) wakes the thumb.
        if self.sb_seen_win != (win_start, total) {
            self.sb_seen_win = (win_start, total);
            self.poke_sb(cx);
        }
        let candidates: Vec<_> = self
            .state
            .visible_window()
            .iter()
            .enumerate()
            .map(|(off, wi)| {
                let cand = &self.state.candidates[*wi];
                let pos = win_start + off;
                let is_sel = !self.state.input_selected && pos == self.state.selected;
                let is_cmd = matches!(cand.payload, Payload::Command(_));
                let kind = match &cand.payload {
                    Payload::DirPath(_) => 1u8,
                    Payload::FilePath(_) => 2u8,
                    _ => 0u8,
                };
                (
                    cand.title.clone(),
                    cand.annotation.clone(),
                    is_sel,
                    pos,
                    is_cmd,
                    kind,
                    cand.aux.clone(),
                )
            })
            .collect();
        // Third (aux) column appears when any visible row carries
        // one (a file's #+TITLE:), keeping columns aligned.
        let any_aux = candidates.iter().any(|c| !c.6.is_empty());
        // Position counter only makes sense for list modes
        // (find-file, palette, buffers...); confirm/text prompts
        // have no candidate position to show. It precedes the prompt
        // (Vertico-style: `*/9  Find file: <path>`), as its own flex
        // item; the row gap separates it from the prompt.
        let counter_label = if matches!(
            self.state.mode,
            MiniMode::FindFile
                | MiniMode::SaveAs
                | MiniMode::FindDir
                | MiniMode::Palette
                | MiniMode::Buffers
                | MiniMode::SearchEntries
                | MiniMode::Capture
                | MiniMode::SpellLanguages
        ) {
            if total == 0 {
                "*/0".to_string()
            } else if self.state.input_selected {
                format!("*/{total}")
            } else {
                format!("{}/{}", self.state.selected + 1, total)
            }
        } else {
            String::new()
        };
        // The prompt takes only its natural width and the input the
        // remaining space, so the typed text starts right after the
        // prompt — not at a proportional (e.g. 2fr:1fr) column.
        let mut input_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(crate::theme::space(2.0)))
            .px(px(crate::theme::space(2.0)))
            .rounded_sm()
            .bg(if input_row_selected {
                t.selection
            } else {
                t.panel_bg
            });
        if !counter_label.is_empty() {
            input_row = input_row.child(div().flex_none().text_color(t.muted).child(counter_label));
        }
        // Confirm prompts render their `(s)ave …` options as
        // buttons (modeline-button style: chip background, hover
        // selection, pointer) with the answer key bold lowercase
        // inside; date prompts show the timestamp resolved from
        // the input as a chip after it.
        let (prompt_label, confirm_opts) = if self.state.mode == MiniMode::Confirm {
            confirm_options_from_prompt(&prompt)
        } else {
            (prompt.trim_end().to_string(), Vec::new())
        };
        let date_chip = self
            .state
            .date_today
            .and_then(|today| date_chip_text(&self.state.input, today, self.state.date_base));
        let mut input_row = input_row.child(
            div()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .truncate()
                .text_color(t.muted)
                .child(prompt_label),
        );
        for (key, label) in confirm_opts {
            let entity2 = cx.entity();
            // Labels start with the (ASCII) key letter; the rest
            // renders in the regular weight next to the bold key.
            let rest = label[1..].to_string();
            let opt = div()
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .px(px(crate::theme::space(2.0)))
                .py(px(2.0))
                .rounded_sm()
                .bg(t.chip_bg)
                .text_color(t.ink)
                .cursor_pointer()
                .id(format!("confirm-opt-{key}"))
                .hover(|s| s.bg(t.selection))
                .on_mouse_down(MouseButton::Left, move |_ev, window, cx| {
                    let cb = entity2.read(cx).accept_callback.clone();
                    entity2.update(cx, |view, cx| {
                        view.state.input = key.to_string();
                        cx.notify();
                    });
                    if let Some(cb) = cb {
                        cb(window, cx);
                    }
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::BOLD)
                        .child(key.to_string()),
                )
                .child(div().flex_none().child(rest));
            input_row = input_row.child(opt);
        }
        let input_slot = if date_chip.is_some() {
            div()
                .flex_shrink(1.0)
                .min_w(px(140.0))
                .child(MbInputElement { view: cx.entity() })
        } else {
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(MbInputElement { view: cx.entity() })
        };
        input_row = input_row.child(input_slot);
        if let Some(chip_text) = date_chip {
            input_row = input_row.child(
                div()
                    .flex_none()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded_sm()
                    .bg(t.chip_bg)
                    .text_color(t.ink)
                    .child(format!("=> {chip_text}")),
            );
        }
        let input_row = input_row;

        let entity = cx.entity();
        let row_count = candidates.len();
        let bounds_cell = self.cand_bounds.clone();
        let mut cand_wrap = div()
            .relative()
            .flex()
            .flex_col()
            .on_children_prepainted(move |bounds, _w, _cx| {
                let n = row_count.min(bounds.len());
                if n > 0 {
                    let left = bounds[..n]
                        .iter()
                        .map(|b| b.left())
                        .min()
                        .unwrap_or(bounds[0].left());
                    let right = bounds[..n]
                        .iter()
                        .map(|b| b.right())
                        .max()
                        .unwrap_or(bounds[0].right());
                    *bounds_cell.borrow_mut() = Some(Bounds::new(
                        point(left, bounds[0].top()),
                        size(right - left, bounds[n - 1].bottom() - bounds[0].top()),
                    ));
                }
            })
            .children(
                candidates
                    .into_iter()
                    .map(|(title, ann, is_sel, _wi, is_cmd, kind, aux)| {
                        let entity2 = entity.clone();
                        let mut row = div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .px(px(crate::theme::space(2.0)))
                            .py(px(3.0))
                            .text_size(px(14.0))
                            .on_mouse_down(MouseButton::Left, move |_ev, window, cx| {
                                let is_spell =
                                    entity2.read(cx).state.mode == MiniMode::SpellLanguages;
                                let cb = entity2.read(cx).accept_callback.clone();
                                entity2.update(cx, |view, cx| {
                                    view.state.selected = _wi;
                                    view.state.input_selected = false;
                                    // SpellLanguages: clicking a row
                                    // completes the current segment
                                    // with it (same as Tab).
                                    if view.state.mode == MiniMode::SpellLanguages {
                                        view.spell_complete_selected();
                                    }
                                    cx.notify();
                                });
                                // GUI palette behavior: a click on a
                                // candidate accepts it (Enter-equivalent),
                                // except in the spell multi-select.
                                if !is_spell {
                                    if let Some(cb) = cb {
                                        cb(window, cx);
                                    }
                                }
                            });
                        if is_sel {
                            row = row.bg(t.selection).rounded_sm();
                        }
                        // File/dir glyphs (find-file): folder/document icons;
                        // a directory's trailing slash renders muted.
                        let icon = match kind {
                            1 => Some(mb_folder_icon(t)),
                            2 => Some(mb_document_icon(t)),
                            _ => None,
                        };
                        if let Some(icon) = icon {
                            row = row.child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .pr(px(crate::theme::space(1.5)))
                                    .child(icon),
                            );
                        }
                        let (title_main, title_slash) = if kind == 1 {
                            match title.strip_suffix('/') {
                                Some(stripped) => (stripped.to_string(), "/".to_string()),
                                None => (title.clone(), String::new()),
                            }
                        } else {
                            (title.clone(), String::new())
                        };
                        // Fixed-width title column: the annotation sits in a
                        // column right after it instead of the far edge, so
                        // the eye reads command → description in one pass.
                        row = row.child(
                            div()
                                .w(px(340.0))
                                .flex_none()
                                .min_w(px(0.0))
                                .truncate()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .child(title_spans(title_main, is_cmd, t))
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_color(t.faint)
                                                .child(title_slash),
                                        ),
                                ),
                        );
                        if any_aux {
                            row.child(
                                div()
                                    .flex_none()
                                    .w(px(110.0))
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_color(t.muted)
                                    .child(ann),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_color(t.muted)
                                    .child(aux),
                            )
                        } else {
                            row.child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_color(t.muted)
                                    .child(ann),
                            )
                        }
                    }),
            );
        // Overlay thumb over the candidate rows (absolute within the
        // wrapper, so its top/len are relative to the rows track).
        let now = std::time::Instant::now();
        if self.sb_vis.is_visible(now)
            && let Some((top, len, _, _)) = self.sb_geo()
        {
            let color = self.sb_vis.color(t.faint, now);
            cand_wrap = cand_wrap.child(
                crate::scrollbar::thumb_segment(top, len, color)
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_sb_down)),
            );
        }
        div()
            .flex()
            .flex_col()
            .relative()
            .key_context("Minibuffer")
            .track_focus(&self.focus_handle(cx))
            .cursor(gpui::CursorStyle::IBeam)
            .on_action(cx.listener(Self::on_backspace))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_backspace_word))
            .on_action(cx.listener(Self::on_delete_word))
            .on_action(cx.listener(Self::on_word_left))
            .on_action(cx.listener(Self::on_word_right))
            .on_action(cx.listener(Self::on_select_word_left))
            .on_action(cx.listener(Self::on_select_word_right))
            .on_action(cx.listener(Self::on_left))
            .on_action(cx.listener(Self::on_right))
            .on_action(cx.listener(Self::on_home))
            .on_action(cx.listener(Self::on_end))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_sb_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_sb_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .bg(t.panel_bg)
            .rounded_b(px(corner_radius(cx)))
            .border_t_1()
            .border_color(t.border)
            .px(px(crate::theme::space(3.0)))
            .py(px(crate::theme::space(1.5)))
            .child(input_row)
            .child(cand_wrap)
            .into_any_element()
    }
}

/// Folder glyph for find-file directory candidates (matches the
/// sidebar folder icon).
fn mb_folder_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(14.0))
        .h(px(12.0))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .w(px(6.0))
                .h(px(4.0))
                .border_1()
                .border_color(t.muted)
                .border_b_0()
                .rounded_t(px(2.0)),
        )
        .child(
            div()
                .absolute()
                .bottom(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .h(px(8.0))
                .border_1()
                .border_color(t.muted)
                .rounded(px(1.5)),
        )
}

/// Document glyph for find-file file candidates (matches the
/// sidebar document icon).
fn mb_document_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(11.0))
        .h(px(13.0))
        .border_1()
        .border_color(t.muted)
        .rounded(px(1.5))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .w(px(4.0))
                .h(px(4.0))
                .border_l_1()
                .border_b_1()
                .border_color(t.muted),
        )
        .child(
            div()
                .absolute()
                .left(px(2.0))
                .top(px(5.0))
                .w(px(6.0))
                .h(px(1.0))
                .bg(t.faint),
        )
        .child(
            div()
                .absolute()
                .left(px(2.0))
                .top(px(8.0))
                .w(px(6.0))
                .h(px(1.0))
                .bg(t.faint),
        )
}
