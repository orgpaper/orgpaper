use super::*;
/// Which overlay-scrollbar surface of the workspace a thumb/drag targets.
/// Sidebar/inspector deliberately have no thumb.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SbKind {
    Agenda,
    EditorMenu,
}

impl SbKind {
    pub(super) fn idx(self) -> usize {
        match self {
            SbKind::Agenda => 0,
            SbKind::EditorMenu => 1,
        }
    }
}

impl WorkspaceView {
    pub fn echo_message(&mut self, msg: &str, cx: &mut Context<Self>) {
        self.set_status(msg.to_string(), cx);
    }

    pub(super) fn set_status(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.set_status_tone(msg, false, cx);
    }

    /// Echo-area message in the error tone (dictionary problems,
    /// failed saves of language choices).
    pub(super) fn set_status_error(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.set_status_tone(msg, true, cx);
    }

    pub(super) fn set_status_tone(
        &mut self,
        msg: impl Into<String>,
        error: bool,
        cx: &mut Context<Self>,
    ) {
        self.status_error = error;
        self.status_chip = None;
        self.status_detail = None;
        self.status = Some(msg.into());
        self.status_gen += 1;
        let generation = self.status_gen;
        self.status_since = Some(Instant::now());
        // Auto-dismiss: readable for ~6.5s, then fade out over ~2s
        // (periodic notify ticks drive the opacity in render), then
        // clear. A newer status supersedes via the generation check.
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(6500))
                    .await;
                for _ in 0..16 {
                    let alive = this
                        .update(cx, |ws, cx| {
                            if ws.status_gen == generation && ws.status.is_some() {
                                cx.notify();
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if !alive {
                        return;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(125))
                        .await;
                }
                let _ = this.update(cx, |ws, cx| {
                    if ws.status_gen == generation {
                        ws.status = None;
                        ws.status_chip = None;
                        ws.status_detail = None;
                        ws.status_since = None;
                        cx.notify();
                    }
                });
            },
        )
        .detach();
        cx.notify();
    }

    /// Echo the keybinding validation report of a keymap build:
    /// errors block the change (the keymap keeps its previous
    /// bindings) and carry the full multi-line diagnostic as the
    /// message tooltip, like the TOML parse failures; warnings only
    /// inform.
    pub(super) fn echo_keybinding_report(
        &mut self,
        report: &KeybindingReport,
        cx: &mut Context<Self>,
    ) {
        if !report.errors.is_empty() {
            let n = report.errors.len();
            let detail = report.errors.join("\n");
            self.set_status_error_with_detail(
                format!(
                    "Settings error: {n} keybinding {}; no user keybinding applied",
                    if n == 1 { "error" } else { "errors" }
                ),
                detail,
                cx,
            );
        } else if !report.warnings.is_empty() {
            self.set_status(report.warnings.join("; "), cx);
        }
    }

    /// Echo-area error whose one-line summary is shown in the echo
    /// area and whose full text rides along as the message tooltip
    /// (settings parse failures: summary fits one line, the TOML
    /// snippet stays readable on hover).
    pub(super) fn set_status_error_with_detail(
        &mut self,
        summary: impl Into<String>,
        detail: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.set_status_tone(summary, true, cx);
        self.status_detail = Some(detail.into());
    }

    /// Status message with a chip at the right of the echo area.
    pub(super) fn set_status_with_chip(
        &mut self,
        msg: impl Into<String>,
        chip: String,
        cx: &mut Context<Self>,
    ) {
        self.set_status_tone(msg, false, cx);
        self.status_chip = Some(chip);
    }

    pub(super) fn sb_vis(&mut self, kind: SbKind) -> &mut ScrollbarVis {
        match kind {
            SbKind::Agenda => &mut self.agenda_sb,
            SbKind::EditorMenu => &mut self.editor_menu_sb,
        }
    }

    pub(super) fn sb_vis_ref(&self, kind: SbKind) -> &ScrollbarVis {
        match kind {
            SbKind::Agenda => &self.agenda_sb,
            SbKind::EditorMenu => &self.editor_menu_sb,
        }
    }

    pub(super) fn sb_handle(&self, kind: SbKind) -> &ScrollHandle {
        match kind {
            SbKind::Agenda => &self.agenda_scroll,
            SbKind::EditorMenu => &self.editor_menu_scroll,
        }
    }

    pub(super) fn sb_handle_mut(&mut self, kind: SbKind) -> &mut ScrollHandle {
        match kind {
            SbKind::Agenda => &mut self.agenda_scroll,
            SbKind::EditorMenu => &mut self.editor_menu_scroll,
        }
    }

    pub(super) fn poke_sb(&mut self, kind: SbKind, cx: &mut Context<Self>) {
        if self.sb_vis(kind).poke() {
            crate::scrollbar::schedule_fade(cx, move |ws| ws.sb_vis(kind));
        }
    }

    pub(super) fn sb_thumb_down(
        &mut self,
        kind: SbKind,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(geo) = crate::scrollbar::from_handle(self.sb_handle(kind)) else {
            return;
        };
        let grab = f32::from(pos.y) - (geo.track_top + geo.top);
        self.sb_drag = Some((kind, grab));
        self.sb_vis(kind).set_dragging(true);
        if kind == SbKind::Agenda {
            self.agenda.focused = true;
        }
        self.poke_sb(kind, cx);
        cx.notify();
    }

    pub(super) fn sb_drag_move(
        &mut self,
        kind: SbKind,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some((drag_kind, grab)) = self.sb_drag else {
            return;
        };
        if drag_kind != kind {
            return;
        }
        let scroll = crate::scrollbar::drag_to_scroll(self.sb_handle(kind), f32::from(pos.y), grab);
        let handle = self.sb_handle_mut(kind);
        let off = handle.offset();
        handle.set_offset(gpui::point(off.x, px(-scroll)));
        self.poke_sb(kind, cx);
        cx.notify();
    }

    pub(super) fn sb_drag_end(&mut self, kind: SbKind, cx: &mut Context<Self>) {
        if matches!(self.sb_drag, Some((k, _)) if k == kind) {
            self.sb_drag = None;
            self.sb_vis(kind).set_dragging(false);
            self.poke_sb(kind, cx);
            cx.notify();
        }
    }

    /// Wrap a scroll surface in a relative container carrying its overlay
    /// thumb (when visible) plus the thumb-drag mouse handlers. A scroll
    /// offset change since the last frame (wheel with a stationary
    /// pointer, keyboard) wakes the thumb even without mouse movement.
    pub(super) fn wrap_scroll(
        &mut self,
        kind: SbKind,
        wrap: gpui::Div,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let off_y = f32::from(self.sb_handle(kind).offset().y);
        let seen = &mut self.sb_seen_y[kind.idx()];
        if *seen != off_y {
            *seen = off_y;
            self.poke_sb(kind, cx);
        }

        let this = cx.entity();
        let this_mv = this.clone();
        let this_up = this.clone();
        let this_out = this.clone();
        let mut wrap = wrap
            .on_mouse_move(move |ev: &MouseMoveEvent, _w: &mut Window, cx: &mut App| {
                let pos = ev.position;
                this_mv.update(cx, |ws, cx| ws.sb_drag_move(kind, pos, cx));
            })
            .on_mouse_up(
                MouseButton::Left,
                move |_ev: &MouseUpEvent, _w: &mut Window, cx: &mut App| {
                    this_up.update(cx, |ws, cx| ws.sb_drag_end(kind, cx));
                },
            )
            .on_mouse_up_out(
                MouseButton::Left,
                move |_ev: &MouseUpEvent, _w: &mut Window, cx: &mut App| {
                    this_out.update(cx, |ws, cx| ws.sb_drag_end(kind, cx));
                },
            );
        let now = Instant::now();
        if self.sb_vis_ref(kind).is_visible(now)
            && let Some(geo) = crate::scrollbar::from_handle(self.sb_handle(kind))
        {
            let color = self.sb_vis_ref(kind).color(self.theme.faint, now);
            let this_down = this.clone();
            wrap = wrap.child(
                crate::scrollbar::thumb_segment(geo.top, geo.len, color).on_mouse_down(
                    MouseButton::Left,
                    move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        let pos = ev.position;
                        this_down.update(cx, |ws, cx| ws.sb_thumb_down(kind, pos, cx));
                        cx.stop_propagation();
                    },
                ),
            );
        }
        wrap
    }

    /// Echo area (below the modeline): transient messages, the
    /// pending key sequence, and I-search status. Priority:
    /// I-search > pending prefix > status message.
    pub(super) fn render_echo_area(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        // The minibuffer IS the expanded echo area: when it is open
        // it replaces this one-line zone below the modeline.
        if self.minibuffer.read(cx).is_open() {
            return div().into_any_element();
        }
        let t = self.theme;
        let this = cx.entity();
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(space(2.0)))
            .h(px(26.0))
            .px(px(space(3.0)))
            .bg(t.sidebar_bg)
            .rounded_b(px(crate::minibuffer::corner_radius(cx)))
            .border_t_1()
            .border_color(t.border)
            .text_size(px(12.0));
        if self.agenda.search_active {
            let dir = if self.agenda.search_backward {
                "I-search backward"
            } else {
                "I-search forward"
            };
            let query = if self.agenda.search_query.is_empty() {
                self.agenda.search_last.clone()
            } else {
                self.agenda.search_query.clone()
            };
            row = row
                .child(div().text_color(t.faint).child(format!(
                    "{}/{}",
                    self.agenda.search_index, self.agenda.search_total
                )))
                .child(div().text_color(t.muted).child(format!("{dir}:")))
                .child(div().text_color(t.accent).child(query));
            if self.agenda.search_failed {
                row = row.child(div().text_color(t.error).child("(failed)"));
            }
        } else if self.search_active {
            let dir = if self.search_backward {
                "I-search backward"
            } else {
                "I-search forward"
            };
            let query = if self.search_query.is_empty() {
                self.last_search.clone()
            } else {
                self.search_query.clone()
            };
            row = row
                .child(
                    div()
                        .text_color(t.faint)
                        .child(format!("{}/{}", self.search_index, self.search_total)),
                )
                .child(div().text_color(t.muted).child(format!("{dir}:")))
                .child(div().text_color(t.accent).child(query));
            if self.search_failed {
                row = row.child(div().text_color(t.error).child("(failed)"));
            }
        } else if self.keymap.pending_len() > 0 {
            let profile = self.keymap.profile();
            let mut seq = self
                .keymap
                .pending_chords()
                .iter()
                .map(|c| chord_display_for(c, profile))
                .collect::<Vec<_>>()
                .join(" ");
            if self.which_wait {
                seq.push_str(" C-h");
            }
            row = row
                .child(div().text_color(t.accent).child(seq))
                .child(div().text_color(t.faint).child("…"));
        } else if let Some(msg) = &self.status {
            let base = || {
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_color(if self.status_error { t.error } else { t.muted })
                    .child(msg.clone())
            };
            // A summarized status (settings parse error) keeps its
            // full multi-line text on hover.
            let msg_div = match &self.status_detail {
                Some(detail) => base()
                    .id("echo-message")
                    .tooltip(tip(detail, t))
                    .into_any_element(),
                None => base().into_any_element(),
            };
            row = row.child(msg_div);
            if let Some(chip) = &self.status_chip {
                row = row.child(
                    div()
                        .flex_none()
                        .px(px(space(1.5)))
                        .py(px(1.0))
                        .rounded_sm()
                        .bg(t.chip_bg)
                        .text_color(t.ink)
                        .child(chip.clone()),
                );
            }
            row = row.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(space(1.0)))
                    .child(
                        div()
                            .px(px(space(1.0)))
                            .cursor_pointer()
                            .text_color(t.faint)
                            .hover(|s| s.text_color(t.ink))
                            .id("echo-dismiss")
                            .tooltip(tip("Dismiss", t))
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                    this.update(cx, |ws, cx| {
                                        ws.status_gen += 1;
                                        ws.status = None;
                                        ws.status_chip = None;
                                        ws.status_error = false;
                                        ws.status_detail = None;
                                        ws.status_since = None;
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                },
                            )
                            .child("×"),
                    ),
            );
            return row.into_any_element();
        }
        // Right-aligned faint indicators (mark / repeat mode).
        let mut right = div()
            .flex()
            .flex_row()
            .gap(px(space(2.0)))
            .text_size(px(11.0));
        let ed = self.focused_editor();
        if ed.read(cx).mark_active() {
            right = right.child(div().text_color(t.faint).child("Mark"));
        }
        if self.repeat_mode {
            right = right.child(div().text_color(t.faint).child("Repeat"));
        }
        row.child(div().flex_1()).child(right).into_any_element()
    }

    /// Small status messages ("Saved", config paths, errors) as a
    /// quiet centered pill floating above the modeline, so the bar
    /// itself stays layout-stable (agenda counters are centered).
    pub(super) fn render_modeline(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let ed = self.focused_editor();
        let (name, dirty, line, col) = {
            let b = &ed.read(cx).buffer;
            let (l, c) = b.line_col();
            (b.display_name(), b.is_dirty(), l, c)
        };
        let this = cx.entity();
        let btn = |label: String,
                   tip_text: &str,
                   enabled: bool,
                   this: Entity<WorkspaceView>,
                   f: fn(&mut WorkspaceView, &mut Window, &mut Context<Self>)| {
            div()
                .px(px(space(2.0)))
                .py(px(2.0))
                .rounded_sm()
                .text_size(px(12.0))
                .cursor_pointer()
                .id(label.clone())
                .tooltip(tip(tip_text, t))
                .text_color(if enabled { t.ink } else { t.faint })
                .hover(|s| s.bg(t.chip_bg))
                .on_mouse_down(
                    MouseButton::Left,
                    move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        this.update(cx, |ws, cx| f(ws, window, cx));
                    },
                )
                .child(label)
        };
        let mut bar = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(30.0))
            .bg(t.sidebar_bg)
            .border_t_1()
            .border_color(t.border)
            .px(px(space(2.0)))
            .gap(px(space(1.0)))
            .text_size(px(12.0));
        // Agenda button first in the bar (label only; the today /
        // overdue counters are centered text further right).
        // Left-click shows/hides the panel as it was left;
        // right-click opens the dispatcher.
        {
            let this_agenda = this.clone();
            let this_dispatch = this.clone();
            bar = bar.child(
                div()
                    .px(px(space(2.0)))
                    .py(px(2.0))
                    .rounded_sm()
                    .cursor_pointer()
                    // The id is load-bearing: without it GPUI never
                    // notifies on hover transitions, so the hover
                    // style only shows up at the next unrelated
                    // repaint (looks like there is no hover at all).
                    .id("agenda-btn")
                    // At rest with the panel closed the button has
                    // the bar background, exactly like Capture;
                    // the selection tint only marks the open panel.
                    .bg(if self.agenda.open {
                        t.selection
                    } else {
                        t.sidebar_bg
                    })
                    .hover(|s| s.bg(t.selection))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this_agenda.update(cx, |ws, cx| {
                                if ws.agenda.open {
                                    ws.agenda.open = false;
                                    ws.agenda.focused = false;
                                    ws.close_agenda_menu();
                                    ws.focus_editor_view(window, cx);
                                } else {
                                    ws.agenda_show(cx);
                                }
                                cx.notify();
                            });
                        },
                    )
                    .on_mouse_down(MouseButton::Right, {
                        let this3 = this_dispatch;
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this3.update(cx, |ws, cx| {
                                ws.open_agenda_dispatcher(false, window, cx);
                                cx.notify();
                            });
                        }
                    })
                    .tooltip(tip(
                        "Agenda — left-click: show/hide panel; right-click: choose view",
                        t,
                    ))
                    .child("Agenda"),
            );
        }
        bar = bar.child(btn(
            "Capture".into(),
            "Capture",
            true,
            this.clone(),
            |ws, window, cx| {
                ws.open_capture_picker(window, cx);
            },
        ));
        // Focused file (icon like the Files tree, muted extension)
        // with the dirty dot, then caret position.
        {
            let (stem, ext) = split_name_ext(&name);
            bar = bar
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(space(1.0)))
                        .ml(px(space(2.0)))
                        .min_w(px(0.0))
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .child(document_icon(t)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .min_w(px(0.0))
                                .truncate()
                                .child(div().truncate().child(stem))
                                .child(div().flex_none().text_color(t.faint).child(ext)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.0))
                                .text_color(t.faint)
                                .child(if dirty { "●" } else { "" }),
                        ),
                )
                .child(
                    div()
                        .text_color(t.muted)
                        .child(format!("Ln {line}, Col {col}")),
                );
            // Running clock chip immediately after the caret
            // position: clock icon with the oldest running clock's
            // truncated title and elapsed time (against the wall
            // clock now; the poll tick repaints while a clock
            // runs), with every running clock in the tooltip.
            // Indexed CLOCK lines, so it survives reload and shows
            // clocks from files that are not open.
            if !self.running_clocks.is_empty() {
                let now_min = now_minutes(&self.service.now());
                let first = &self.running_clocks[0];
                let elapsed = format_clock_elapsed(now_min - first.started_minutes);
                let mut title: String = first.title.chars().take(27).collect();
                if first.title.chars().count() > 27 {
                    title.push('…');
                }
                let mut tip_lines = vec!["Running clock".to_string()];
                for c in &self.running_clocks {
                    tip_lines.push(format!(
                        "{} — {}",
                        c.title,
                        format_clock_elapsed(now_min - c.started_minutes)
                    ));
                }
                let tip_text = tip_lines.join("\n");
                let extra = self.running_clocks.len().saturating_sub(1);
                bar = bar.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(space(1.0)))
                        .ml(px(space(2.0)))
                        .px(px(space(2.0)))
                        .py(px(2.0))
                        .rounded_sm()
                        .bg(t.chip_bg)
                        .id("running-clock-chip")
                        .tooltip(tip(&tip_text, t))
                        .child(clock_icon(t.accent))
                        .child(
                            div()
                                .max_w(px(180.0))
                                .truncate()
                                .text_color(t.ink)
                                .child(title),
                        )
                        .child(
                            div()
                                .font_family(crate::theme::MONO_FONT)
                                .text_color(t.accent)
                                .child(elapsed),
                        )
                        .child(if extra > 0 {
                            div().text_color(t.muted).child(format!("+{extra}"))
                        } else {
                            div()
                        }),
                );
            }
        }
        bar = bar.child(div().flex_1());
        // Agenda counters, centered as plain text (the Agenda
        // button itself is first in the bar now).
        bar = bar.child(div().flex_none().text_color(t.muted).child(format!(
            "{} today \u{00b7} {} overdue",
            self.today_count, self.overdue_count
        )));
        bar = bar.child(div().flex_1());
        // Spell button: check glyph + mono language codes of the
        // focused buffer. Left-click toggles (or opens the language
        // chooser when no dictionary is available); right-click
        // opens its menu. Quiet in all states — unavailable is not
        // an error and gets no red, no slash, no exclamation.
        let spell_st = self.ensure_spell_state(&ed, cx);
        let spell_errors = if spell_st.enabled {
            ed.read(cx).spell_error_count()
        } else {
            0
        };
        let spell_available = spell_st.available();
        let spell_on = spell_st.enabled && spell_available;
        let display_langs: Vec<LanguageId> = if spell_available {
            spell_st.resolved.active.clone()
        } else {
            spell_st.resolved.requested.clone()
        };
        let mut langs_label = display_langs
            .iter()
            .take(2)
            .map(|l| l.as_str().to_string())
            .collect::<Vec<_>>()
            .join(" · ");
        let spell_extra = display_langs.len().saturating_sub(2);
        if spell_extra > 0 {
            langs_label.push_str(&format!(" · +{spell_extra}"));
        }
        let spell_tip = if !spell_available {
            let mut lines = vec!["Spell checking unavailable".to_string()];
            if spell_st.resolved.requested.is_empty()
                && spell_st.resolved.missing.is_empty()
                && spell_st.resolved.ambiguous.is_empty()
            {
                lines.push("No dictionaries configured.".to_string());
            }
            for m in &spell_st.resolved.missing {
                lines.push(format!("{m} — no dictionary found"));
            }
            for a in &spell_st.resolved.ambiguous {
                lines.push(format!("{a} — multiple dictionaries, pick one above"));
            }
            lines.push("Right-click to configure.".to_string());
            lines.join("\n")
        } else {
            let mut lines = vec![if spell_st.enabled {
                "Spellcheck on".to_string()
            } else {
                "Spellcheck off".to_string()
            }];
            let requested = if spell_st.resolved.requested.is_empty() {
                "none configured".to_string()
            } else {
                spell_st
                    .resolved
                    .requested
                    .iter()
                    .map(|l| l.as_str().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            lines.push(format!(
                "Languages: {requested} · {}",
                spell_st.resolved.source.label()
            ));
            for m in &spell_st.resolved.missing {
                lines.push(format!("{m} — no dictionary found"));
            }
            for a in &spell_st.resolved.ambiguous {
                lines.push(format!("{a} — multiple dictionaries, pick one above"));
            }
            if spell_errors == 1 {
                lines.push("1 misspelling".to_string());
            } else if spell_errors > 1 {
                lines.push(format!("{spell_errors} misspellings"));
            }
            lines.push(if spell_st.enabled {
                "Left-click to turn off · right-click for options".to_string()
            } else {
                "Left-click to turn on · right-click for options".to_string()
            });
            lines.join("\n")
        };
        let spell_color = if spell_on { t.muted } else { t.faint };
        let this_spell = this.clone();
        let this_spell_r = this.clone();
        let spell_btn = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(space(2.0)))
            .px(px(space(2.0)))
            .py(px(2.0))
            .rounded_sm()
            .cursor_pointer()
            .id("spell-btn")
            .tooltip(tip(&spell_tip, t))
            .hover(|s| s.bg(t.chip_bg))
            .on_mouse_down(
                MouseButton::Left,
                move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                    this_spell.update(cx, |ws, cx| ws.toggle_spellcheck(window, cx));
                    cx.stop_propagation();
                },
            )
            .on_mouse_down(
                MouseButton::Right,
                move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                    let pos = ev.position;
                    let bounds = window.bounds();
                    this_spell_r.update(cx, |ws, cx| ws.open_modeline_spell_menu(pos, bounds, cx));
                    cx.stop_propagation();
                },
            )
            .child(spell_icon(spell_color))
            .child(if spell_available {
                div()
                    .font_family(crate::theme::MONO_FONT)
                    .text_color(spell_color)
                    .child(langs_label)
            } else {
                div().text_color(spell_color).child("Spell")
            })
            .child(if spell_on && spell_errors > 0 {
                div().text_color(t.error).child(format!("· {spell_errors}"))
            } else {
                div()
            });
        bar = bar
            .child(div())
            // Org/|live| ↔ Org/|raw|: file type + source toggle in one.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .cursor_pointer()
                    .id("org-mode-toggle")
                    .tooltip(tip(
                        if self.source_mode {
                            "Raw source — click for live preview (</>)"
                        } else {
                            "Live preview — click for raw source (</>)"
                        },
                        t,
                    ))
                    .on_mouse_down(MouseButton::Left, {
                        let this_mode = this.clone();
                        move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this_mode.update(cx, |ws, cx| ws.toggle_source_mode(cx));
                        }
                    })
                    .child(div().text_color(t.muted).child("Org/"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .rounded_sm()
                            // Id so hover transitions notify (and
                            // repaint) immediately; without it the
                            // hover lagged until the next repaint,
                            // e.g. the tooltip timer.
                            .id("org-mode-pill")
                            .bg(if self.source_mode {
                                t.selection
                            } else {
                                t.sidebar_bg
                            })
                            .hover(|s| s.bg(t.chip_bg))
                            .child(div().w(px(1.0)).h(px(10.0)).bg(t.faint))
                            .child(
                                div()
                                    .px(px(3.0))
                                    .text_color(if self.source_mode { t.ink } else { t.accent })
                                    .child(if self.source_mode { "raw" } else { "live" }),
                            )
                            .child(div().w(px(1.0)).h(px(10.0)).bg(t.faint)),
                    ),
            )
            .child(spell_btn)
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(space(2.0)))
                    .py(px(2.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .id("line-numbers-btn")
                    .tooltip(tip("Toggle line numbers (global-line-number-mode)", t))
                    .bg(if self.line_numbers_global {
                        t.selection
                    } else {
                        t.sidebar_bg
                    })
                    .hover(|s| s.bg(t.chip_bg))
                    .on_mouse_down(MouseButton::Left, {
                        let this_ln = this.clone();
                        move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this_ln.update(cx, |ws, cx| {
                                ws.line_numbers_global = !ws.line_numbers_global;
                                ws.apply_line_numbers(cx);
                                cx.notify();
                            });
                        }
                    })
                    .child(line_numbers_icon(t, self.line_numbers_global)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(space(2.0)))
                    .py(px(2.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .id("settings-btn")
                    .tooltip(tip("Open settings (init.org)", t))
                    .hover(|s| s.bg(t.chip_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this.update(cx, |ws, cx| {
                                let init = ws.service.locations().init_file.clone();
                                ws.open_file_replace(&init, None, cx);
                                ws.focus_editor_view(window, cx);
                            });
                        },
                    )
                    .child(sliders_icon(t)),
            );
        bar.into_any_element()
    }
}
