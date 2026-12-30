use super::*;

impl WorkspaceView {
    /// Persistent panel header: (main text, quiet meta segments).
    /// Span views show the date range as the main text with the
    /// ISO week and any `f`/`b` shift as meta segments
    /// (`December 28, 2026 - January 3, 2027`, `W53`, `+7d`);
    /// other views show their first section title.
    pub(crate) fn agenda_header_segments(&self, locale: &DateLocale) -> (String, Vec<String>) {
        let shift_days = self.agenda.date.to_days() - self.agenda.origin.to_days();
        let mut mode_meta: Vec<String> = Vec::new();
        match self.agenda.show_log {
            Some(LogScope::ClosedClock) => mode_meta.push("Log".to_string()),
            Some(LogScope::All) => mode_meta.push("LogAll".to_string()),
            None => {}
        }
        if self.agenda.clock_report_on {
            mode_meta.push("Clock".to_string());
        }
        if let Some(section) = self
            .agenda
            .sections
            .iter()
            .find(|s| s.span.is_some() && s.grouped_by_day)
        {
            let (start, days) = section.span.unwrap_or((self.agenda.date, 1));
            let end = start.add_days(days.saturating_sub(1) as i64);
            let main = if days <= 1 {
                locale.long_date(start)
            } else {
                format!("{} - {}", locale.long_date(start), locale.long_date(end))
            };
            let mut meta: Vec<String> = Vec::new();
            if days > 1 {
                meta.push(format!("W{}", iso_week_number(start)));
            }
            if shift_days != 0 {
                meta.push(format!("{shift_days:+}d"));
            }
            if matches!(
                self.agenda.spec_key,
                AgendaSpecKey::Builtin(AgendaTab::Combined)
            ) {
                meta.push("+ TODOs".to_string());
            }
            meta.extend(mode_meta);
            return (main, meta);
        }
        let main = self
            .agenda
            .sections
            .iter()
            .filter_map(|s| s.title.clone())
            .next()
            .unwrap_or_else(|| match &self.agenda.spec_key {
                AgendaSpecKey::Builtin(AgendaTab::Agenda) => "Agenda".to_string(),
                AgendaSpecKey::Builtin(AgendaTab::Todos) => "All TODOs".to_string(),
                AgendaSpecKey::Builtin(AgendaTab::Combined) => "Agenda + TODOs".to_string(),
                AgendaSpecKey::Custom(k) => k.clone(),
                AgendaSpecKey::Tags { raw, .. } => format!("Headlines matching {raw}"),
                AgendaSpecKey::Search { raw, .. } => format!("Search: {raw}"),
                AgendaSpecKey::TodoSelect { keyword } => {
                    format!("TODOs of type: {keyword}")
                }
                AgendaSpecKey::Stuck { .. } => "Stuck projects".to_string(),
            });
        (main, mode_meta)
    }

    pub(crate) fn render_agenda(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let locale = DateLocale::from_id(&self.service.locale_id());
        let this = cx.entity();
        // Persistent header naming the current view (range and
        // shift for span views, the section title otherwise);
        // view switching lives in the dispatcher (modeline
        // right-click / `M-x org-agenda`), not in tab buttons.
        let mut tabs = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(space(1.0)))
            .px(px(space(2.0)))
            .py(px(space(1.5)));
        // Title voice matches the day rows below (same inherited
        // size, semibold ink); week/shift meta stays quiet faint.
        let (header_main, header_meta) = self.agenda_header_segments(&locale);
        tabs = tabs.child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(space(2.0)))
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .child(
                    div()
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink)
                        .child(header_main),
                ),
        );
        for meta in header_meta {
            tabs = tabs.child(
                div()
                    .flex_none()
                    .text_size(px(12.0))
                    .text_color(t.faint)
                    .child(meta),
            );
        }
        tabs = tabs.child(div().flex_1());
        if self.agenda.follow {
            tabs = tabs.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.accent)
                    .child("Follow"),
            );
        }
        if let Some(arg) = self.prefix_arg.as_ref().map(|p| match p {
            PrefixArg::Universal(n) => format!("C-u ×{n}"),
            PrefixArg::Numeric(n) => format!("arg {n}"),
        }) {
            tabs = tabs.child(div().text_size(px(12.0)).text_color(t.accent).child(arg));
        }
        if let Some(raw) = &self.agenda.filter_raw {
            let raw = raw.clone();
            let this2 = cx.entity();
            tabs = tabs.child(
                div()
                    .px(px(space(2.0)))
                    .py(px(2.0))
                    .rounded_sm()
                    .bg(t.selection)
                    .text_size(px(13.0))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.agenda.matcher = None;
                                ws.agenda.filter_raw = None;
                                ws.agenda.ensure_frames = 2;
                                ws.refresh_agenda_hits();
                                cx.notify();
                            });
                        },
                    )
                    .child(format!("Filter {raw} ×")),
            );
        }
        if let Some(cat) = &self.agenda.category_filter {
            let cat = cat.clone();
            let this2 = cx.entity();
            tabs = tabs.child(
                div()
                    .px(px(space(2.0)))
                    .py(px(2.0))
                    .rounded_sm()
                    .bg(t.selection)
                    .text_size(px(13.0))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.agenda.category_filter = None;
                                ws.agenda.ensure_frames = 2;
                                ws.refresh_agenda_hits();
                                cx.notify();
                            });
                        },
                    )
                    .child(format!("Category {cat} ×")),
            );
        }

        let mut list = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .id("agenda-list")
            .track_scroll(&self.agenda_scroll)
            .overflow_y_scroll()
            .on_mouse_move({
                let this_p = this.clone();
                move |_ev: &MouseMoveEvent, _w: &mut Window, cx: &mut App| {
                    this_p.update(cx, |ws, cx| ws.poke_sb(SbKind::Agenda, cx));
                }
            })
            .px(px(space(2.0)))
            .pb(px(space(3.0)));
        let mut sel_idx = 0usize;
        let mut child_ix = 0usize;
        let mut scroll_target: Option<usize> = None;
        let today = self.service.today();
        // Clock elapsed is measured against the wall clock at
        // render time, never a cached tick value (the poll tick
        // repaints while a clock runs, so it counts up live).
        let clock_now = now_minutes(&self.service.now());

        // One entry row (columns: category | time | label | todo |
        // priority | title | tags | date-chip on the selected row).
        // The two-argument form anchors the ensure-visible scroll
        // on an earlier child (the day header above the day's
        // first row), so moving up to that row keeps its header on
        // screen instead of aligning the row to the very top.
        macro_rules! entry_row {
            ($hit:expr) => {
                entry_row!(@inner $hit, None)
            };
            ($hit:expr, $anchor:expr) => {
                entry_row!(@inner $hit, Some($anchor))
            };
            (@inner $hit:expr, $scroll_anchor:expr) => {{
                let hit: &AgendaHit = $hit;
                let selected = sel_idx == self.agenda.selected;
                let this2 = this.clone();
                let row_idx = sel_idx;
                if selected && scroll_target.is_none() {
                    let anchor: Option<usize> = $scroll_anchor;
                    scroll_target = Some(super::agenda_scroll_target(
                        child_ix,
                        anchor,
                        self.agenda.ensure_up_anchor,
                    ));
                }
                child_ix += 1;
                let marked = self.agenda.marks.contains(&AgendaMark::from(hit));
                let hit_c = hit.clone();
                sel_idx += 1;
                let label_color = match hit.kind {
                    AgendaKind::Deadline => t.error,
                    AgendaKind::Scheduled => t.accent,
                    _ => t.muted,
                };
                let row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(space(2.0)))
                    .px(px(space(2.0)))
                    .py(px(3.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if selected { t.selection } else { t.bg })
                    .child(div().w(px(10.0)).flex_none().text_size(px(12.0)).text_color(t.accent).child(if marked { ">" } else { "" }))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.agenda.focused = true;
                                ws.agenda.selected = row_idx;
                                ws.agenda.pending = None;
                                ws.clear_which_state();
                                if ev.click_count >= 2 {
                                    ws.agenda_open_selected(true, window, cx);
                                } else {
                                    cx.notify();
                                }
                            });
                        },
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        {
                            let this3 = this.clone();
                            move |ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                            let hit_c2 = hit_c.clone();
                            let pos = ev.position;
                            this3.update(cx, |ws, cx| {
                                ws.agenda.focused = true;
                                ws.agenda.selected = row_idx;
                                ws.open_agenda_context_menu(pos, hit_c2, cx);
                                cx.notify();
                            });
                            }
                        },
                    )
                    .child(
                        div()
                            .w(px(84.0))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .text_size(px(12.0))
                            .text_color(if hit.is_done { t.faint } else { t.muted })
                            .child(
                                div()
                                    .truncate()
                                    .child(format!("{}:", hit.category)),
                            ),
                    )
                    .child(
                        div()
                            .w(px(76.0))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .text_size(px(12.0))
                            .text_color(t.muted)
                            .child(hit.time_label.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .w(px(84.0))
                            .flex_none()
                            .text_size(px(12.0))
                            .text_color(label_color)
                            .child(hit.label.clone()),
                    );
                let row = if let Some(kw) = &hit.todo {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(px(12.0))
                            .text_color(if hit.is_done { t.todo_done } else { t.accent })
                            .child(kw.clone()),
                    )
                } else {
                    row
                };
                let row = if let Some(p) = &hit.priority_cookie {
                    row.child(
                        div()
                            .flex_none()
                            .px(px(3.0))
                            .rounded_sm()
                            .text_size(px(11.0))
                            .bg(t.accent)
                            .text_color(t.accent_contrast)
                            .child(p.clone()),
                    )
                } else {
                    row
                };
                let mut row = row.child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(if hit.is_done { t.faint } else { t.ink })
                        .child(hit.title.clone()),
                );
                if !hit.tags.is_empty() {
                    row = row.child(
                        div()
                            .flex_none()
                            .text_size(px(12.0))
                            .text_color(t.muted)
                            .child(format!(
                                ":{}:",
                                hit.tags
                                    .iter()
                                    .map(|tg| tg.trim_start_matches('@'))
                                    .collect::<Vec<_>>()
                                    .join("::")
                            )),
                    );
                }
                if let Some(eff) = &hit.effort {
                    row = row.child(
                        div()
                            .flex_none()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded_sm()
                            .text_size(px(11.0))
                            .bg(t.chip_bg)
                            .text_color(t.muted)
                            .child(format!("{eff}")),
                    );
                }
                // Running clock: accent clock face and elapsed
                // time, so a clocked row reads at a glance.
                if let Some(started) = hit.clock_started_minutes {
                    let elapsed = format_clock_elapsed(clock_now - started);
                    row = row.child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(space(1.0)))
                            .text_size(px(12.0))
                            .text_color(t.accent)
                            .child(clock_icon(t.accent))
                            .child(
                                div()
                                    .font_family(crate::theme::MONO_FONT)
                                    .child(elapsed),
                            ),
                    );
                }
                row
            }};
        }

        for (si, section) in self.agenda.sections.clone().into_iter().enumerate() {
            if si > 0 {
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(space(2.0)))
                        .px(px(space(2.0)))
                        .py(px(space(2.0)))
                        .child(div().flex_1().h(px(1.0)).bg(t.border))
                        .child(div().text_color(t.faint).child("\u{2550}".repeat(24)))
                        .child(div().flex_1().h(px(1.0)).bg(t.border)),
                );
                child_ix += 1;
            }
            if let Some(title) = &section.title {
                list = list.child(
                    div()
                        .px(px(space(2.0)))
                        .pt(px(space(2.0)))
                        .pb(px(space(1.0)))
                        .text_size(px(12.0))
                        .text_color(t.muted)
                        .child(title.clone()),
                );
                child_ix += 1;
            }
            if section.grouped_by_day {
                let (span_start, span_days) = section.span.unwrap_or((self.agenda.date, 1));
                let wk = iso_week_number(span_start);
                for off in 0..span_days {
                    let day = span_start.add_days(off as i64);
                    let header_ix = child_ix;
                    list = list.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .gap(px(space(3.0)))
                            .px(px(space(2.0)))
                            .pt(px(space(2.0)))
                            .child(
                                div()
                                    .w(px(112.0))
                                    .flex_none()
                                    .truncate()
                                    .text_color(t.ink)
                                    .child(day.weekday().long().to_string()),
                            )
                            .child(div().text_color(t.muted).child(locale.long_date(day)))
                            .child(if off == 0 {
                                div().text_color(t.faint).child(format!("W{wk}"))
                            } else {
                                div()
                            })
                            .child(div().text_color(t.faint).child(if day == today {
                                "(today)"
                            } else if day.to_days() == today.to_days() - 1 {
                                "(yesterday)"
                            } else if day.to_days() == today.to_days() + 1 {
                                "(tomorrow)"
                            } else {
                                ""
                            })),
                    );
                    child_ix += 1;
                    let day_hits: Vec<AgendaHit> = section
                        .hits
                        .iter()
                        .filter(|h| h.date == day)
                        .cloned()
                        .collect();
                    for (hi, hit) in day_hits.iter().enumerate() {
                        // The day's first row anchors ensure-visible
                        // scrolling on the day header, so moving up
                        // to it keeps "Monday, December 21" visible.
                        if hi == 0 {
                            list = list.child(entry_row!(hit, header_ix));
                        } else {
                            list = list.child(entry_row!(hit));
                        }
                    }
                }
            } else {
                // Flat sections keep their global order.
                for hit in section.hits.clone() {
                    list = list.child(entry_row!(&hit));
                }
            }
        }
        // Clock report (`v R`): an org-clocktable-shaped block
        // after the sections — heading levels indented, subtree
        // minutes rolled up, rows open their entry on click.
        if self.agenda.clock_report_on {
            list = list.child(
                div()
                    .pt(px(space(2.0)))
                    .px(px(space(2.0)))
                    .py(px(space(1.0)))
                    .text_size(px(12.0))
                    .text_color(t.muted)
                    .child("Clock report"),
            );
            child_ix += 1;
            for row in self.agenda.clock_report_rows.clone() {
                let this2 = this.clone();
                let row_c = row.clone();
                child_ix += 1;
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_baseline()
                        .gap(px(space(2.0)))
                        .px(px(space(2.0)))
                        .py(px(2.0))
                        .rounded_sm()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                this2.update(cx, |ws, cx| {
                                    ws.open_clock_report_row(&row_c, window, cx);
                                });
                            },
                        )
                        .child(
                            div()
                                .w(px(84.0))
                                .flex_none()
                                .text_size(px(12.0))
                                .text_color(t.accent)
                                .font_family(crate::theme::MONO_FONT)
                                .child(format_clock_elapsed(row.minutes)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_size(px(13.0))
                                .text_color(t.ink)
                                .child(format!(
                                    "{}{}",
                                    "  ".repeat(row.level.saturating_sub(1)),
                                    row.title
                                )),
                        ),
                );
            }
        }
        if sel_idx == 0 {
            list = list.child(
                div()
                    .p(px(space(3.0)))
                    .text_color(t.muted)
                    .child("Nothing here"),
            );
        }

        // Keep the selected row scrolled into view after a
        // programmatic selection change — but only then (re-asserting
        // on every render would fight mouse-wheel scrolling). The
        // target child index was recorded while building the list
        // above, so no second walk over the hit lists is needed.
        if self.agenda.ensure_frames > 0 {
            self.agenda.ensure_frames -= 1;
            if self.agenda.ensure_frames == 0 {
                self.agenda.ensure_up_anchor = false;
            }
            if let Some(ix) = scroll_target {
                let total = self.agenda.selectable_count();
                if total > 0 && self.agenda.selected + 1 >= total {
                    // Last row: align the content bottom so the
                    // final item is fully visible, not one row
                    // short of the viewport edge.
                    self.agenda_scroll.scroll_to_bottom();
                } else {
                    self.agenda_scroll.scroll_to_item(ix);
                }
            }
        }

        let list_wrap = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .relative()
            .child(list);
        let list_wrap = self.wrap_scroll(SbKind::Agenda, list_wrap, cx);

        let this_focus = this.clone();
        div()
            .flex()
            .flex_col()
            .h(px(self.agenda.height))
            .bg(t.panel_bg)
            .border_t_1()
            .border_color(t.border)
            .on_mouse_down(
                MouseButton::Left,
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this_focus.update(cx, |ws, cx| {
                        ws.agenda.focused = true;
                        cx.notify();
                    });
                },
            )
            .child({
                // Splitter strip INSIDE the panel (like the Sidebar
                // strip): faint pill at rest, accent pill on hover;
                // click closes, drag resizes.
                let this_strip = this.clone();
                div()
                    .h(px(12.0))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .cursor_ns_resize()
                    .group("agenda-strip")
                    .hover(|s| s.bg(t.selection))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this_strip.update(cx, |ws, cx| {
                                ws.drag = Some(DragKind::Agenda);
                                ws.drag_start = Some(ev.position);
                                ws.drag_moved = false;
                                cx.notify();
                            });
                        },
                    )
                    .child(
                        div()
                            .w(px(28.0))
                            .h(px(2.0))
                            .rounded_full()
                            .bg(t.faint)
                            .group_hover("agenda-strip", |s| s.bg(t.accent).w(px(48.0)).h(px(4.0))),
                    )
            })
            .child(tabs)
            .child(list_wrap)
            .into_any_element()
    }

    /// Floating agenda dispatcher popup: one row per view (built-in
    /// and custom), single-key dispatch via
    /// `handle_agenda_dispatcher_key`, click/hover via mouse.
    /// Clicking outside the panel dismisses it.
    pub(crate) fn render_agenda_dispatcher(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if !self.agenda_dispatcher_open {
            return div().into_any_element();
        }
        let t = self.theme;
        let entries = self.agenda_dispatcher_entries();
        let selected = self
            .agenda_dispatcher_selected
            .min(entries.len().saturating_sub(1));
        let this = cx.entity();
        let mut panel = div()
            .flex()
            .flex_col()
            .min_w(px(300.0))
            .max_w(px(460.0))
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .p(px(space(2.0)))
            .on_mouse_down(
                MouseButton::Left,
                |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                    cx.stop_propagation();
                },
            );
        panel = panel.child(
            div()
                .text_size(px(12.0))
                .text_color(t.muted)
                .px(px(space(2.0)))
                .pb(px(space(1.0)))
                .child(if self.pending_agenda_append {
                    "Append agenda view — press a key:"
                } else {
                    "Agenda dispatcher — press a key:"
                }),
        );
        for (idx, (key, title, ann)) in entries.into_iter().enumerate() {
            let ent_click = this.clone();
            let ent_hover = this.clone();
            let key_click = key.clone();
            let mut row = div()
                .id(format!("agenda-dispatch-{idx}"))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(space(3.0)))
                .px(px(space(2.0)))
                .py(px(2.0))
                .rounded_sm()
                .cursor_pointer()
                .on_mouse_move(
                    move |_ev: &MouseMoveEvent, _window: &mut Window, cx: &mut App| {
                        ent_hover.update(cx, |ws, cx| {
                            if ws.agenda_dispatcher_selected != idx {
                                ws.agenda_dispatcher_selected = idx;
                                cx.notify();
                            }
                        });
                    },
                )
                .on_mouse_down(
                    MouseButton::Left,
                    move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        ent_click.update(cx, |ws, cx| {
                            ws.agenda_dispatcher_choose(&key_click, window, cx);
                        });
                        cx.stop_propagation();
                    },
                )
                .child(
                    div()
                        .w(px(28.0))
                        .flex_none()
                        .text_size(px(13.0))
                        .text_color(t.accent)
                        .child(key),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.0))
                        .text_color(t.ink)
                        .child(title),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.0))
                        .text_color(t.faint)
                        .child(ann),
                );
            if idx == selected {
                row = row.bg(t.selection);
            }
            panel = panel.child(row);
        }
        let ent_wrap = this.clone();
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                move |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                    ent_wrap.update(cx, |ws, cx| {
                        ws.agenda_dispatcher_open = false;
                        cx.notify();
                    });
                    cx.stop_propagation();
                },
            )
            .child(panel)
            .into_any_element()
    }
}
