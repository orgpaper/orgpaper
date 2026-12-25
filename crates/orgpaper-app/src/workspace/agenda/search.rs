use super::*;

impl WorkspaceView {
    pub(crate) fn agenda_search_texts(&self) -> Vec<String> {
        self.agenda
            .flat_hits()
            .iter()
            .map(agenda_hit_search_text)
            .collect()
    }

    pub(crate) fn start_agenda_search(
        &mut self,
        backward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.agenda.search_active {
            self.agenda.search_origin = self.agenda.selected;
            self.agenda.search_query = String::new();
            self.agenda.search_failed = false;
            self.agenda.search_index = 0;
            self.agenda.search_total = 0;
        }
        self.agenda.search_backward = backward;
        self.agenda.search_active = true;
        if self.agenda.search_query.is_empty() && !self.agenda.search_last.is_empty() {
            self.agenda.search_query = self.agenda.search_last.clone();
            self.agenda_search_jump(false, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn finish_agenda_search(&mut self) {
        if !self.agenda.search_query.is_empty() {
            self.agenda.search_last = self.agenda.search_query.clone();
        }
        self.agenda.search_active = false;
        self.agenda.search_index = 0;
        self.agenda.search_total = 0;
    }

    pub(crate) fn agenda_search_jump(
        &mut self,
        repeat: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = if self.agenda.search_query.is_empty() {
            self.agenda.search_last.clone()
        } else {
            self.agenda.search_query.clone()
        };
        if query.is_empty() {
            return;
        }
        let matches = agenda_search_matches(&self.agenda_search_texts(), &query);
        self.agenda.search_total = matches.len();
        let found = agenda_search_find(
            &matches,
            self.agenda.search_backward,
            repeat,
            self.agenda.selected,
            self.agenda.search_origin,
        );
        match found {
            Some(pos) => {
                self.agenda.search_failed = false;
                self.agenda.search_index = matches
                    .iter()
                    .position(|m| *m == pos)
                    .map(|i| i + 1)
                    .unwrap_or(0);
                if pos != self.agenda.selected {
                    self.agenda.selected = pos;
                    self.agenda.ensure_frames = 2;
                    self.agenda.ensure_up_anchor = self.agenda.search_backward;
                    if self.agenda.follow
                        && let Some(hit) = self.agenda_selected_hit()
                    {
                        self.agenda_open_hit(&hit, AgendaOpenMode::Show, window, cx);
                        self.agenda.focused = true;
                    }
                }
            }
            None => {
                self.agenda.search_failed = true;
                self.agenda.search_index = 0;
            }
        }
        cx.notify();
    }

    /// Returns true when the keystroke was consumed by the panel
    /// search. C-g aborts back to the origin row; RET / Esc keep
    /// the row the search landed on; any other key ends the
    /// search and is processed normally.
    pub(crate) fn handle_agenda_search_key(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.agenda.search_active {
            return false;
        }
        if ks.modifiers.control && !ks.modifiers.alt && ks.key == "g" {
            let origin = self.agenda.search_origin;
            let up_anchor = origin < self.agenda.selected;
            self.finish_agenda_search();
            let n = self.agenda.selectable_count();
            if n > 0 {
                self.agenda.selected = origin.min(n - 1);
            }
            self.agenda.ensure_frames = 2;
            self.agenda.ensure_up_anchor = up_anchor;
            cx.notify();
            return true;
        }
        if ks.key == "escape" || ks.key == "enter" {
            self.finish_agenda_search();
            cx.notify();
            return true;
        }
        if ks.modifiers.control && !ks.modifiers.platform && ks.key == "s" {
            self.agenda.search_backward = false;
            self.agenda_search_jump(true, window, cx);
            return true;
        }
        if ks.modifiers.control && !ks.modifiers.platform && ks.key == "r" {
            self.agenda.search_backward = true;
            self.agenda_search_jump(true, window, cx);
            return true;
        }
        if ks.key == "backspace" {
            self.agenda.search_query.pop();
            self.agenda.selected = self.agenda.search_origin;
            if self.agenda.search_query.is_empty() {
                self.agenda.search_failed = false;
                self.agenda.search_index = 0;
                self.agenda.search_total = 0;
            } else {
                self.agenda_search_jump(false, window, cx);
            }
            cx.notify();
            return true;
        }
        if let Some(ch) = ks.key_char.as_deref()
            && ch.chars().count() == 1
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
        {
            self.agenda.search_query.push_str(ch);
            self.agenda.selected = self.agenda.search_origin;
            self.agenda_search_jump(false, window, cx);
            return true;
        }
        self.finish_agenda_search();
        false
    }
}

/// Searchable text of one agenda row: date, time, label, TODO
/// keyword, priority, title, tags, category and effort, so a
/// panel C-s search can find rows by any visible field.
pub(super) fn agenda_hit_search_text(hit: &AgendaHit) -> String {
    let mut s = format!("{} {} ", hit.date.format(), hit.date.weekday().short());
    if let Some(t) = &hit.time_label {
        s.push_str(t);
        s.push(' ');
    }
    s.push_str(&hit.label);
    s.push(' ');
    if let Some(kw) = &hit.todo {
        s.push_str(kw);
        s.push(' ');
    }
    if let Some(p) = &hit.priority_cookie {
        s.push_str(p);
        s.push(' ');
    }
    s.push_str(&hit.title);
    if !hit.tags.is_empty() {
        s.push(' ');
        s.push_str(&hit.tags.join(" "));
    }
    s.push(' ');
    s.push_str(&hit.category);
    if let Some(eff) = &hit.effort {
        s.push(' ');
        s.push_str(eff);
    }
    s
}

/// Row indices whose text contains `query` (case-insensitive).
pub(super) fn agenda_search_matches(texts: &[String], query: &str) -> Vec<usize> {
    let q = query.to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    texts
        .iter()
        .enumerate()
        .filter(|(_, t)| t.to_lowercase().contains(&q))
        .map(|(i, _)| i)
        .collect()
}

/// Next matching row: non-repeat searches from the origin row
/// (at-or-after forward, strictly-before backward), repeat
/// (C-s / C-r again) steps past the current row; both wrap.
pub(super) fn agenda_search_find(
    matches: &[usize],
    backward: bool,
    repeat: bool,
    current: usize,
    origin: usize,
) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    if backward {
        if repeat {
            if let Some(h) = matches.iter().rev().find(|m| **m < current) {
                return Some(*h);
            }
        } else if let Some(h) = matches.iter().rev().find(|m| **m < origin) {
            return Some(*h);
        }
        matches.last().copied()
    } else {
        if repeat {
            if let Some(h) = matches.iter().find(|m| **m > current) {
                return Some(*h);
            }
        } else if let Some(h) = matches.iter().find(|m| **m >= origin) {
            return Some(*h);
        }
        matches.first().copied()
    }
}
