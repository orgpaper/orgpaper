use super::*;

impl WorkspaceView {
    /// Record when a key prefix (C-x …) started and schedule the
    /// which-key popup repaint after the idle delay.
    pub(super) fn clear_which_state(&mut self) {
        self.which_since = None;
        self.which_gen += 1;
        self.which_page = 0;
        self.which_prefix.clear();
        self.which_wait = false;
    }

    /// Repaint once the which-key delay elapses (the global-trie
    /// path gets this from `note_pending_started`; agenda pending
    /// prefixes set `which_since` directly and need their own
    /// wakeup, or the table renders only on an unrelated repaint).
    pub(super) fn spawn_agenda_which_wakeup(&mut self, cx: &mut Context<Self>) {
        let generation = self.which_gen;
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(650))
                    .await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.which_gen == generation && ws.agenda.pending.is_some() {
                        cx.notify();
                    }
                });
            },
        )
        .detach();
    }

    /// which-key popup: after a short idle delay while a key prefix
    /// is pending, list the completions above the echo area.
    pub(super) fn render_which_key(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.minibuffer.read(cx).is_open() {
            return div().into_any_element();
        }
        let t = self.theme;
        // Agenda pending prefixes (`v`, `B`) are not global-trie
        // prefixes; render their tables here with the same delay.
        if self.agenda.pending.is_some() && self.keymap.pending_len() == 0 {
            let Some(since) = self.which_since else {
                return div().into_any_element();
            };
            if since.elapsed() < Duration::from_millis(650) {
                return div().into_any_element();
            }
            let (title, rows): (&str, Vec<(&str, &str)>) = match self.agenda.pending {
                Some(AgendaPending::ViewDispatch) => (
                    "View",
                    vec![
                        ("d", "org-agenda-day-view"),
                        ("w", "org-agenda-week-view"),
                        ("t", "org-agenda-fortnight-view"),
                        ("m", "org-agenda-month-view"),
                        ("y", "org-agenda-year-view"),
                        ("l", "org-agenda-log-mode"),
                        ("L", "log mode (all items)"),
                        ("R", "org-agenda-clockreport-mode"),
                        ("SPC", "org-agenda-reset-view"),
                        ("q", "abort"),
                    ],
                ),
                Some(AgendaPending::BulkAction) => (
                    "Bulk action",
                    vec![
                        ("t", "org-agenda-bulk-todo"),
                        ("$", "org-agenda-bulk-archive"),
                        ("r", "org-agenda-bulk-refile"),
                        ("s", "org-agenda-bulk-schedule"),
                        ("d", "org-agenda-bulk-deadline"),
                        ("q", "abort"),
                    ],
                ),
                None => return div().into_any_element(),
            };
            let mut panel = div()
                .absolute()
                .bottom(px(64.0))
                .left(px(12.0))
                .flex()
                .flex_col()
                .min_w(px(240.0))
                .max_w(px(420.0))
                .bg(t.panel_bg)
                .border_1()
                .border_color(t.border)
                .rounded_md()
                .p(px(space(2.0)));
            panel = panel.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.muted)
                    .px(px(space(2.0)))
                    .pb(px(space(1.0)))
                    .child(title.to_string()),
            );
            for (key, label) in rows {
                panel = panel.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(space(3.0)))
                        .px(px(space(2.0)))
                        .py(px(2.0))
                        .child(
                            div()
                                .w(px(44.0))
                                .flex_none()
                                .text_size(px(12.0))
                                .text_color(t.accent)
                                .child(key.to_string()),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.ink)
                                .child(label.to_string()),
                        ),
                );
            }
            return panel.into_any_element();
        }
        if self.keymap.pending_len() == 0 {
            // Bare prefix argument (`C-u …`, no trie prefix yet):
            // after the idle delay, show what the argument is and
            // how it continues, so the state is visible.
            if self.prefix_arg.is_some() {
                let Some(since) = self.which_since else {
                    return div().into_any_element();
                };
                if since.elapsed() < Duration::from_millis(650) {
                    return div().into_any_element();
                }
                let mut panel = div()
                    .absolute()
                    .bottom(px(64.0))
                    .left(px(12.0))
                    .flex()
                    .flex_col()
                    .min_w(px(240.0))
                    .max_w(px(420.0))
                    .bg(t.panel_bg)
                    .border_1()
                    .border_color(t.border)
                    .rounded_md()
                    .p(px(space(2.0)))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.accent)
                            .px(px(space(2.0)))
                            .pb(px(space(1.0)))
                            .child(self.prefix_arg_display().unwrap_or_default()),
                    );
                for (key, label) in [
                    ("C-u", "again — multiply by 4"),
                    ("0-9", "type a numeric argument"),
                    ("any key", "run command with the argument"),
                ] {
                    panel = panel.child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(space(3.0)))
                            .px(px(space(2.0)))
                            .py(px(2.0))
                            .child(
                                div()
                                    .w(px(64.0))
                                    .flex_none()
                                    .text_size(px(12.0))
                                    .text_color(t.muted)
                                    .child(key.to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.ink)
                                    .child(label.to_string()),
                            ),
                    );
                }
                return panel.into_any_element();
            }
            return div().into_any_element();
        }
        let Some(since) = self.which_since else {
            return div().into_any_element();
        };
        if since.elapsed() < Duration::from_millis(650) {
            return div().into_any_element();
        }
        let prefix = self.keymap.pending_chords();
        let profile = self.keymap.profile();
        // Trie bindings plus the contextual C-c sequences the
        // current caret context offers.
        let mut comps = self.keymap.completions(&prefix);
        comps.extend(self.contextual_completions(&prefix, cx));
        comps.sort_by_key(|(seq, _)| {
            seq.iter()
                .map(|c| chord_display_for(c, profile))
                .collect::<Vec<_>>()
                .join(" ")
        });
        if comps.is_empty() {
            return div().into_any_element();
        }
        // One row per distinct next chord: the key, plus the name
        // of the command it runs (for contextual sequences, the
        // command resolved for this caret context). Deeper
        // sequences show "+prefix" like Emacs which-key.
        let mut rows: Vec<(String, String)> = Vec::new();
        for (seq, cmd) in &comps {
            let next = &seq[prefix.len()];
            let key = chord_display_for(next, profile);
            if rows.iter().any(|(k, _)| *k == key) {
                continue;
            }
            let label = if seq.len() > prefix.len() + 1 {
                "+prefix".to_string()
            } else {
                crate::keymap::cmd_info(*cmd).0.to_string()
            };
            rows.push((key, label));
        }
        let total = rows.len();
        const PAGE_SIZE: usize = 12;
        let pages = total.div_ceil(PAGE_SIZE).max(1);
        let page = self.which_page.min(pages - 1);
        let page_rows: Vec<(String, String)> = rows
            .into_iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .collect();
        let mut seq_parts: Vec<String> = Vec::new();
        if let Some(arg) = self.prefix_arg_display() {
            seq_parts.push(arg);
        }
        seq_parts.extend(
            prefix
                .iter()
                .map(|c| chord_display_for(c, profile))
                .collect::<Vec<_>>(),
        );
        let seq_disp = seq_parts.join(" ");
        let mut panel = div()
            .absolute()
            .bottom(px(64.0))
            .left(px(12.0))
            .flex()
            .flex_col()
            .min_w(px(240.0))
            .max_w(px(420.0))
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .p(px(space(2.0)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(space(2.0)))
                    .text_size(px(12.0))
                    .pb(px(space(1.0)))
                    .child(div().text_color(t.accent).child(format!("{seq_disp} …")))
                    .child(if pages > 1 {
                        div()
                            .text_color(t.muted)
                            .child(format!("({}/{})", page + 1, pages))
                    } else {
                        div()
                    }),
            );
        for (key, label) in page_rows {
            panel = panel.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(space(3.0)))
                    .text_size(px(12.0))
                    .py(px(1.0))
                    .child(div().w(px(64.0)).flex_none().text_color(t.muted).child(key))
                    .child(div().text_color(t.ink).child(label)),
            );
        }
        if pages > 1 {
            panel = panel.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(space(2.0)))
                    .text_size(px(11.0))
                    .text_color(t.faint)
                    .pt(px(space(1.0)))
                    .child(div().child(if page + 1 < pages {
                        "C-h n next page".to_string()
                    } else {
                        "C-h p prev page".to_string()
                    }))
                    .child(div().child(format!("· {} total", total))),
            );
        }
        panel.into_any_element()
    }
    pub(super) fn note_pending_started(&mut self, cx: &mut Context<Self>) {
        let pending_now = self.keymap.pending_chords();
        if pending_now != self.which_prefix {
            self.which_prefix = pending_now;
            self.which_page = 0;
        }
        if self.which_since.is_none() {
            self.which_since = Some(Instant::now());
        }
        self.which_gen += 1;
        let generation = self.which_gen;
        let pending = self.keymap.pending_chords();
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(650))
                    .await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.which_gen == generation
                        && ws.keymap.pending_chords() == pending
                        && !pending.is_empty()
                    {
                        cx.notify();
                    }
                });
            },
        )
        .detach();
        cx.notify();
    }

    /// Display form of the active prefix argument for which-key
    /// titles: `C-u 4` for a universal argument, `C-u 42` for a
    /// typed numeric one.
    pub(super) fn prefix_arg_display(&self) -> Option<String> {
        self.prefix_arg.as_ref().map(|p| match p {
            PrefixArg::Universal(n) => format!("C-u {n}"),
            PrefixArg::Numeric(n) => format!("C-u {n}"),
        })
    }

    /// (Re)arm the which-key idle delay for a bare prefix
    /// argument (`C-u …` with no trie prefix pending). Every
    /// further `C-u`/digit re-arms it, so the hint panel appears
    /// only after a pause in typing the argument.
    pub(super) fn arm_prefix_which_delay(&mut self, cx: &mut Context<Self>) {
        self.which_since = Some(Instant::now());
        self.which_gen += 1;
        let generation = self.which_gen;
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(650))
                    .await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.which_gen == generation && ws.prefix_arg.is_some() {
                        cx.notify();
                    }
                });
            },
        )
        .detach();
        cx.notify();
    }
}
