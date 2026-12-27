use super::*;

impl WorkspaceView {
    pub(super) fn render_inspector(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let ed = self.focused_editor();
        let (text, path) = {
            let b = &ed.read(cx).buffer;
            (
                b.text.clone(),
                b.path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("scratch.org")),
            )
        };
        let caret = ed.read(cx).buffer.cursor();
        let entries =
            orgpaper_core::model::parse_entries(&text, &path, &self.service.core_config());
        let Some(entry) = entries.iter().rfind(|e| e.start <= caret).cloned() else {
            return div()
                .p(px(space(3.0)))
                .text_color(t.muted)
                .child("No entry at point")
                .into_any_element();
        };
        let this = cx.entity();
        let mut col = div()
            .flex()
            .flex_col()
            .w(px(self.inspector_width))
            .h_full()
            .bg(t.panel_bg)
            .p(px(space(3.0)))
            .gap(px(space(2.0)))
            .id("inspector-scroll")
            .track_scroll(&self.inspector_scroll)
            .overflow_y_scroll()
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.muted)
                    .child("INSPECTOR"),
            )
            .child(div().text_size(px(16.0)).child(entry.title.clone()));

        // TODO chips
        let seqs = CoreConfig::sequences_from_orgcst(
            orgcst::parse_with(&text, &self.service.core_config().parse_config())
                .config()
                .todo_sequences(),
        );
        let seq = entry
            .todo
            .as_deref()
            .and_then(|kw| CoreConfig::sequence_of(&seqs, kw).map(|(_, s)| s.clone()))
            .or_else(|| seqs.first().cloned());
        if let Some(seq) = seq {
            let this2 = this.clone();
            let mut row = div().flex().flex_row().gap(px(space(1.0))).flex_wrap();
            for kw in seq.all_keywords() {
                let active = entry.todo.as_deref() == Some(kw.as_str());
                let done_kw = seq.done.contains(&kw);
                let this3 = this2.clone();
                let kw_c = kw.clone();
                let start = entry.start;
                let path_c = path.clone();
                row = row.child(
                    div()
                        .px(px(space(2.0)))
                        .py(px(2.0))
                        .rounded_sm()
                        .text_size(px(12.0))
                        .cursor_pointer()
                        .bg(if active {
                            if done_kw { t.todo_done } else { t.accent }
                        } else {
                            t.chip_bg
                        })
                        .text_color(if active { t.accent_contrast } else { t.ink })
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this3.update(cx, |ws, cx| {
                                    let ed = ws.focused_editor();
                                    let text_now = ed.read(cx).buffer.text.clone();
                                    if let Ok(e) = orgpaper_core::ops::set_todo(
                                        &text_now,
                                        &path_c,
                                        &ws.service.core_config(),
                                        start,
                                        Some(&kw_c),
                                        ws.service.now(),
                                    ) {
                                        ed.update(cx, |e2, ecx| {
                                            e2.buffer.apply_edited(&e, crate::buffer::Group::New);
                                            ecx.notify();
                                        });
                                        ws.refresh_stats(cx);
                                    }
                                });
                            },
                        )
                        .child(kw),
                );
            }
            col = col.child(row);
        }

        // Priority
        {
            let this2 = this.clone();
            let start = entry.start;
            let mut row = div()
                .flex()
                .flex_row()
                .gap(px(space(1.0)))
                .items_center()
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.muted)
                        .child("Priority"),
                );
            // Document-aware range (`#+PRIORITIES:`), else A..C.
            let (values, _default) =
                orgpaper_core::ops::priority_range_values(&text, &self.service.core_config());
            let mut options: Vec<(String, Option<Priority>)> =
                values.iter().map(|v| (v.label(), Some(*v))).collect();
            options.push(("—".to_string(), None));
            if options.len() > 6 {
                // Wide ranges (e.g. numeric 1..9) do not fit as
                // inline chips: one button showing the current
                // value, expanding to a vertical list on click.
                let cur = entry
                    .priority
                    .map(|p| p.label())
                    .unwrap_or_else(|| "—".to_string());
                let this3 = this2.clone();
                row = row.child(
                    div()
                        .px(px(space(2.0)))
                        .py(px(2.0))
                        .rounded_sm()
                        .text_size(px(12.0))
                        .cursor_pointer()
                        .bg(t.chip_bg)
                        .text_color(t.ink)
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this3.update(cx, |ws, cx| {
                                    ws.inspector_priority_open = !ws.inspector_priority_open;
                                    cx.notify();
                                });
                            },
                        )
                        .child(format!("{cur} ▾")),
                );
                col = col.child(row);
                if self.inspector_priority_open {
                    let mut list = div()
                        .flex()
                        .flex_col()
                        .gap(px(space(1.0)))
                        .mt(px(space(1.0)));
                    for (label, val) in options {
                        let active = entry.priority == val;
                        let this3 = this2.clone();
                        list = list.child(
                            div()
                                .px(px(space(2.0)))
                                .py(px(2.0))
                                .rounded_sm()
                                .text_size(px(12.0))
                                .cursor_pointer()
                                .bg(if active { t.accent } else { t.chip_bg })
                                .text_color(if active { t.accent_contrast } else { t.ink })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                        this3.update(cx, |ws, cx| {
                                            let ed = ws.focused_editor();
                                            let text_now = ed.read(cx).buffer.text.clone();
                                            if let Ok(e) = orgpaper_core::ops::set_priority(
                                                text_now.as_str(),
                                                &ws.service.core_config(),
                                                start,
                                                val,
                                            ) {
                                                ed.update(cx, |e2, ecx| {
                                                    e2.buffer.apply_edited(
                                                        &e,
                                                        crate::buffer::Group::New,
                                                    );
                                                    ecx.notify();
                                                });
                                            }
                                            ws.inspector_priority_open = false;
                                            cx.notify();
                                        });
                                    },
                                )
                                .child(label),
                        );
                    }
                    col = col.child(list);
                }
            } else {
                for (label, val) in options {
                    let active = entry.priority == val;
                    let this3 = this2.clone();
                    row = row.child(
                        div()
                            .px(px(space(2.0)))
                            .py(px(2.0))
                            .rounded_sm()
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .bg(if active { t.accent } else { t.chip_bg })
                            .text_color(if active { t.accent_contrast } else { t.ink })
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                    this3.update(cx, |ws, cx| {
                                        let ed = ws.focused_editor();
                                        let text_now = ed.read(cx).buffer.text.clone();
                                        if let Ok(e) = orgpaper_core::ops::set_priority(
                                            text_now.as_str(),
                                            &ws.service.core_config(),
                                            start,
                                            val,
                                        ) {
                                            ed.update(cx, |e2, ecx| {
                                                e2.buffer
                                                    .apply_edited(&e, crate::buffer::Group::New);
                                                ecx.notify();
                                            });
                                        }
                                    });
                                },
                            )
                            .child(label.to_string()),
                    );
                }
                col = col.child(row);
            }
        }

        // Planning rows
        for (label, ts, which) in [
            ("Scheduled", &entry.scheduled, WhichPlanning::Scheduled),
            ("Deadline", &entry.deadline, WhichPlanning::Deadline),
        ] {
            let this2 = this.clone();
            let display = ts
                .as_ref()
                .map(|t| format!("{} {}", t.date, t.time.clone().unwrap_or_default()))
                .unwrap_or_else(|| "not set".to_string());
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .child(div().text_size(px(12.0)).text_color(t.muted).child(label.to_string()))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(space(1.0)))
                            .child(div().text_size(px(13.0)).child(display))
                            .child({
                                let this3 = this2.clone();
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.accent)
                                    .cursor_pointer()
                                    .on_mouse_down(MouseButton::Left, move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                        this3.update(cx, |ws, cx| {
                                            ws.exec_command(
                                                match which {
                                                    WhichPlanning::Scheduled => Cmd::InspectorScheduled,
                                                    WhichPlanning::Deadline => Cmd::InspectorDeadline,
                                                },
                                                window,
                                                cx,
                                            );
                                        });
                                    })
                                    .child("edit")
                            }),
                    ),
            );
        }

        // Tags (own)
        if !entry.tags_own.is_empty() {
            col = col.child(div().text_size(px(12.0)).text_color(t.muted).child("Tags"));
            let mut row = div().flex().flex_row().gap(px(space(1.0))).flex_wrap();
            for tag in &entry.tags_own {
                row = row.child(
                    div()
                        .px(px(space(2.0)))
                        .py(px(1.0))
                        .rounded_sm()
                        .bg(t.chip_bg)
                        .text_size(px(12.0))
                        .child(tag.clone()),
                );
            }
            col = col.child(row);
        }

        // Properties
        if !entry.properties.is_empty() {
            col = col.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.muted)
                    .child("Properties"),
            );
            for (k, v) in &entry.properties {
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(space(2.0)))
                        .text_size(px(12.0))
                        .child(div().text_color(t.muted).child(k.clone()))
                        .child(div().child(v.clone())),
                );
            }
        }

        // Actions
        let this2 = this.clone();
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap(px(space(1.0)))
                .child(sidebar_button("Clock in/out", t, {
                    let this3 = this2.clone();
                    move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        this3.update(cx, |ws, cx| ws.exec_command(Cmd::ClockToggle, window, cx));
                    }
                }))
                .child(sidebar_button("Archive entry", t, {
                    let this3 = this.clone();
                    move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        this3.update(cx, |ws, cx| ws.do_archive(cx));
                    }
                }))
                .child(sidebar_button("Refile entry", t, {
                    let this3 = this.clone();
                    move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        this3.update(cx, |ws, cx| ws.do_refile_start(window, cx));
                    }
                })),
        );

        col.into_any_element()
    }
}
