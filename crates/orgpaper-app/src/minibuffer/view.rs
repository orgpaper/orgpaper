use super::*;

impl MinibufferView {
    pub fn new(theme: Theme, cx: &mut Context<Self>) -> MinibufferView {
        MinibufferView {
            focus_handle: cx.focus_handle(),
            find_provider: None,
            search_provider: None,
            accept_callback: None,
            frecency: HashMap::new(),
            input_scroll_dx: 0.0,
            state: MiniState::hidden(),
            theme,
            anchor: 0,
            head: 0,
            selection_active: false,
            text_dragging: false,
            marked: None,
            last_line: None,
            last_bounds: None,
            sb_vis: crate::scrollbar::ScrollbarVis::default(),
            sb_drag: None,
            sb_wheel_acc: 0.0,
            sb_seen_win: (0, 0),
            cand_bounds: std::rc::Rc::new(std::cell::RefCell::new(None)),
        }
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    /// Refresh the frecency snapshot used by the next open (the
    /// workspace pulls it from the service before opening).
    pub fn set_frecency(&mut self, frecency: HashMap<String, (f64, i64)>) {
        self.frecency = frecency;
    }

    pub fn is_open(&self) -> bool {
        self.state.is_open()
    }

    pub fn open(
        &mut self,
        mode: MiniMode,
        prompt: impl Into<String>,
        candidates: Vec<Candidate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.frecency = self.frecency.clone();
        self.state.open(mode, prompt, candidates);
        self.anchor = 0;
        self.head = 0;
        self.selection_active = false;
        self.text_dragging = false;
        self.marked = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub fn open_with_input(
        &mut self,
        mode: MiniMode,
        prompt: impl Into<String>,
        input: String,
        candidates: Vec<Candidate>,
        input_selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.head = input.len();
        self.anchor = self.head;
        self.selection_active = false;
        self.text_dragging = false;
        self.state.frecency = self.frecency.clone();
        self.state
            .open_with_input(mode, prompt, input, candidates, input_selected);
        self.marked = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.state = MiniState::hidden();
        self.selection_active = false;
        self.text_dragging = false;
        cx.notify();
    }

    pub(super) fn cursor(&self) -> usize {
        self.head
    }

    pub fn set_find_provider(
        &mut self,
        provider: std::sync::Arc<dyn Fn(&str) -> Vec<Candidate> + Send + Sync>,
    ) {
        self.find_provider = Some(provider);
    }

    pub fn set_accept_callback(
        &mut self,
        cb: std::sync::Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>,
    ) {
        self.accept_callback = Some(cb);
    }

    /// Enable (or disable) the live date chip for the open prompt.
    pub fn set_date_today(&mut self, today: Option<Date>, cx: &mut Context<Self>) {
        self.state.date_today = today;
        self.state.date_base = None;
        cx.notify();
    }

    /// Shift+arrows inside a date prompt: move the parsed date by
    /// `delta` days (empty/unparseable input starts from `today`),
    /// rewritten as an ISO date so repeated presses accumulate.
    pub fn shift_date_input(&mut self, delta: i64, cx: &mut Context<Self>) {
        let Some(today) = self.state.date_today else {
            return;
        };
        let base = match parse_date_input(&self.state.input, today) {
            DateInput::Date(d) => d,
            _ => today,
        };
        // The first Shift+arrow of a session remembers the date
        // it started from; the chip shows the cumulative shift.
        if self.state.date_base.is_none() {
            self.state.date_base = Some(base);
        }
        let shifted = base.add_days(delta);
        self.state.input = format!(
            "{:04}-{:02}-{:02}",
            shifted.year, shifted.month, shifted.day
        );
        self.head = self.state.input.len();
        self.anchor = self.head;
        self.selection_active = false;
        self.marked = None;
        self.state.selected = 0;
        cx.notify();
    }

    pub fn set_search_provider(
        &mut self,
        provider: std::sync::Arc<dyn Fn(&str) -> Vec<Candidate> + Send + Sync>,
    ) {
        self.search_provider = Some(provider);
    }

    pub(super) fn refresh_find_candidates(&mut self) {
        if self.state.is_file_mode() {
            if let Some(provider) = &self.find_provider {
                let cands = provider(&self.state.input.clone());
                self.state.candidates = cands;
                self.state.refilter();
            }
        }
        if self.state.mode == MiniMode::SearchEntries {
            if let Some(provider) = &self.search_provider {
                let cands = provider(&self.state.input.clone());
                self.state.candidates = cands;
                // The provider already filtered (title search, or
                // body search for `b:` queries whose hits' titles
                // need not contain the query at all): every
                // candidate stays, in provider order. A generic
                // `refilter` here would fuzzy-match the full input
                // (`b:kubernetes`) against titles and drop the hits.
                let n = self.state.candidates.len();
                self.state.filtered = (0..n).collect();
                if self.state.selected >= n {
                    self.state.selected = 0;
                }
            }
        }
    }

    pub(super) fn set_input(&mut self, text: String, caret: usize) {
        // Manual editing ends any Shift+arrow date session.
        self.state.date_base = None;
        self.state.input = text;
        self.anchor = caret;
        self.head = caret;
        self.selection_active = false;
        self.state.selected = 0;
        // Typing selects the first available result (file modes).
        self.state.input_selected = false;
        self.state.refilter();
        self.refresh_find_candidates();
    }

    /// Place the caret (and anchor) at a byte offset.
    pub fn set_caret(&mut self, pos: usize) {
        let pos = pos.min(self.state.input.len());
        let pos = crate::buffer::clamp_boundary(&self.state.input.clone(), pos);
        self.anchor = pos;
        self.head = pos;
        self.selection_active = false;
    }

    /// C-Space (set-mark): anchor the region at the caret; caret
    /// motion from here extends the region (Emacs semantics).
    pub fn set_mark(&mut self) {
        self.anchor = self.head;
        self.selection_active = true;
    }

    /// C-x h: select the whole input text.
    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.head = self.state.input.len();
        self.selection_active = true;
    }

    /// Move the caret, collapsing the anchor onto it unless a
    /// region selection is active.
    pub(super) fn move_head(&mut self, new_head: usize) {
        self.head = new_head;
        if !self.selection_active {
            self.anchor = new_head;
        }
    }

    /// Shift+Left: move the caret one grapheme left, extending
    /// the region from the anchor.
    pub fn extend_left(&mut self) {
        self.selection_active = true;
        self.head = prev_boundary(&self.state.input, self.head);
    }

    /// Shift+Right: extend the region one grapheme right.
    pub fn extend_right(&mut self) {
        self.selection_active = true;
        self.head = next_boundary(&self.state.input, self.head);
    }

    /// C-a: caret to the start of the input (extends the region
    /// in mark mode, like the editor's cmd_home via move_head).
    pub fn go_to_start(&mut self) {
        self.move_head(0);
    }

    /// C-e: caret to the end of the input.
    pub fn go_to_end(&mut self) {
        let end = self.state.input.len();
        self.move_head(end);
    }

    /// C-b: caret one grapheme left.
    pub fn move_left(&mut self) {
        let prev = prev_boundary(&self.state.input, self.head);
        self.move_head(prev);
    }

    /// C-f: caret one grapheme right.
    pub fn move_right(&mut self) {
        let next = next_boundary(&self.state.input, self.head);
        self.move_head(next);
    }

    /// Shift+Home: extend the region to the start of the input.
    pub fn extend_home(&mut self) {
        self.selection_active = true;
        self.head = 0;
    }

    /// Shift+End: extend the region to the end of the input.
    pub fn extend_end(&mut self) {
        self.selection_active = true;
        self.head = self.state.input.len();
    }

    /// Ctrl+Shift+Left: extend the region to the previous word.
    pub fn extend_word_left(&mut self) {
        self.selection_active = true;
        self.head = crate::editor::word_backward_pos(&self.state.input, self.head);
    }

    /// Ctrl+Shift+Right: extend the region to the next word.
    pub fn extend_word_right(&mut self) {
        self.selection_active = true;
        self.head = crate::editor::word_forward_pos(&self.state.input, self.head);
    }

    /// Move the caret to the previous word (Option+Left in the
    /// macOS system profile; extends the region in mark mode).
    pub fn move_word_left(&mut self) {
        let t = crate::editor::word_backward_pos(&self.state.input, self.head);
        self.move_head(t);
    }

    /// Move the caret to the next word (Option+Right on macOS).
    pub fn move_word_right(&mut self) {
        let t = crate::editor::word_forward_pos(&self.state.input, self.head);
        self.move_head(t);
    }

    /// Delete from the caret to the previous word (or the active
    /// region), as Option+Backspace does in the system profile.
    pub fn delete_word_backward(&mut self, window: &mut Window) {
        let (a, b) = (self.anchor.min(self.head), self.anchor.max(self.head));
        if a != b {
            self.replace(a, b, "");
        } else {
            let t = crate::editor::word_backward_pos(&self.state.input, self.head);
            if t < self.head {
                let head = self.head;
                self.replace(t, head, "");
            }
        }
        window.notify_text_input_changed(&self.focus_handle);
    }

    /// Delete from the caret to the next word (Option+Delete).
    pub fn delete_word_forward(&mut self, window: &mut Window) {
        let (a, b) = (self.anchor.min(self.head), self.anchor.max(self.head));
        if a != b {
            self.replace(a, b, "");
        } else {
            let t = crate::editor::word_forward_pos(&self.state.input, self.head);
            if t > self.head {
                let head = self.head;
                self.replace(head, t, "");
            }
        }
        window.notify_text_input_changed(&self.focus_handle);
    }

    /// Current selection range (anchor..head, ordered).
    pub fn selection_range(&self) -> (usize, usize) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    /// Deactivate the region, collapsing the anchor onto the
    /// caret (editor `copy_region` semantics after M-w).
    pub fn collapse_selection(&mut self) {
        self.anchor = self.head;
        self.selection_active = false;
    }

    /// The selected input text, when the region is non-empty.
    pub fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection_range();
        (a < b).then(|| self.state.input[a..b].to_string())
    }

    /// Cut the selection: delete it and return the removed text
    /// (the caller puts it on the clipboard/kill ring).
    pub fn cut_selection(&mut self, window: &mut Window) -> Option<String> {
        let (a, b) = self.selection_range();
        if a == b {
            return None;
        }
        let killed = self.state.input[a..b].to_string();
        self.replace(a, b, "");
        window.notify_text_input_changed(&self.focus_handle);
        Some(killed)
    }

    /// Paste text at the caret, replacing the selection. The
    /// input is single-line, so line breaks and tabs in the
    /// pasted text collapse to spaces (a literal newline would
    /// also break line shaping).
    pub fn paste_text(&mut self, window: &mut Window, text: &str) {
        let clean = sanitize_paste(text);
        let (a, b) = self.selection_range();
        self.replace(a, b, &clean);
        window.notify_text_input_changed(&self.focus_handle);
    }

    /// Prefill the open prompt with `text`, caret at the end (the
    /// stuck-projects matcher, the agenda filter and the tags
    /// prompt start from a suggested value the user extends).
    pub fn prefill(&mut self, text: String) {
        self.set_input_text(text, false);
    }

    /// Replace the input text programmatically (Tab completion,
    /// C-w path-component kill, entering a directory).
    pub fn set_input_text(&mut self, text: String, select_input_row: bool) {
        let caret = text.len();
        self.state.input = text;
        self.anchor = caret;
        self.head = caret;
        self.selection_active = false;
        self.state.selected = 0;
        self.state.input_selected = select_input_row;
        self.state.refilter();
        self.refresh_find_candidates();
        self.state.input_selected = select_input_row;
    }

    /// SpellLanguages Tab/click completion: replace the segment
    /// being typed with the highlighted language code.
    pub fn spell_complete_selected(&mut self) -> bool {
        let Some(cand) = self.state.selected_candidate().cloned() else {
            return false;
        };
        let Payload::SpellLanguage(id) = cand.payload else {
            return false;
        };
        let mut st = self.state.clone();
        st.spell_replace_last_segment(&id);
        self.set_input_text(st.input, false);
        true
    }

    /// Swap in fresh candidates (directory re-listed) keeping input.
    pub fn refresh_candidates(&mut self, candidates: Vec<Candidate>) {
        self.state.candidates = candidates;
        if self.state.selected >= self.state.candidates.len() {
            self.state.selected = 0;
        }
        self.state.refilter();
    }

    pub(super) fn replace(&mut self, start: usize, end: usize, s: &str) {
        let mut t = self.state.input.clone();
        t.replace_range(start..end, s);
        let caret = start + s.len();
        self.set_input(t, caret);
    }

    pub(super) fn on_backspace(
        &mut self,
        _: &MbBackspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // SpellLanguages: Backspace on an empty segment (input ends
        // with ", ") removes the last committed language whole.
        if self.state.mode == MiniMode::SpellLanguages
            && self.anchor == self.head
            && self.head == self.state.input.len()
            && self.state.input.trim_end().ends_with(',')
        {
            let input = self
                .state
                .input
                .trim_end()
                .trim_end_matches(',')
                .trim_end()
                .to_string();
            let cut = match input.rfind(',') {
                Some(i) => {
                    let kept = &input[..i];
                    // Stay on a fresh empty segment so typing and
                    // Tab continue the list instead of appending to
                    // (or replacing) the last kept language.
                    format!("{kept}, ")
                }
                None => String::new(),
            };
            self.state.spell_chosen.pop();
            let caret = cut.len();
            self.set_input(cut, caret);
            window.notify_text_input_changed(&self.focus_handle);
            cx.notify();
            return;
        }
        let (a, b) = (self.anchor.min(self.head), self.anchor.max(self.head));
        if a == b {
            if self.head > 0 {
                let prev = prev_boundary(&self.state.input, self.head);
                self.replace(prev, self.head, "");
            }
        } else {
            self.replace(a, b, "");
        }
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    pub(super) fn on_delete(&mut self, _: &MbDelete, window: &mut Window, cx: &mut Context<Self>) {
        let (a, b) = (self.anchor.min(self.head), self.anchor.max(self.head));
        if a == b {
            let next = next_boundary(&self.state.input, self.head);
            if next != self.head {
                self.replace(self.head, next, "");
            }
        } else {
            self.replace(a, b, "");
        }
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    pub(super) fn on_backspace_word(
        &mut self,
        _: &MbBackspaceWord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (a, b) = (self.anchor.min(self.head), self.anchor.max(self.head));
        if a != b {
            self.replace(a, b, "");
        } else {
            let t = crate::editor::word_backward_pos(&self.state.input, self.head);
            if t < self.head {
                let head = self.head;
                self.replace(t, head, "");
            }
        }
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    pub(super) fn on_delete_word(
        &mut self,
        _: &MbDeleteWord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (a, b) = (self.anchor.min(self.head), self.anchor.max(self.head));
        if a != b {
            self.replace(a, b, "");
        } else {
            let t = crate::editor::word_forward_pos(&self.state.input, self.head);
            if t > self.head {
                let head = self.head;
                self.replace(head, t, "");
            }
        }
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    pub(super) fn on_word_left(&mut self, _: &MbWordLeft, _w: &mut Window, cx: &mut Context<Self>) {
        let t = crate::editor::word_backward_pos(&self.state.input, self.head);
        self.move_head(t);
        cx.notify();
    }

    pub(super) fn on_word_right(
        &mut self,
        _: &MbWordRight,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = crate::editor::word_forward_pos(&self.state.input, self.head);
        self.move_head(t);
        cx.notify();
    }

    pub(super) fn on_select_word_left(
        &mut self,
        _: &MbSelectWordLeft,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_word_left();
        cx.notify();
    }

    pub(super) fn on_select_word_right(
        &mut self,
        _: &MbSelectWordRight,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_word_right();
        cx.notify();
    }

    pub(super) fn on_left(&mut self, _: &MbLeft, _w: &mut Window, cx: &mut Context<Self>) {
        let next = prev_boundary(&self.state.input, self.head);
        self.move_head(next);
        cx.notify();
    }

    pub(super) fn on_right(&mut self, _: &MbRight, _w: &mut Window, cx: &mut Context<Self>) {
        let next = next_boundary(&self.state.input, self.head);
        self.move_head(next);
        cx.notify();
    }

    pub(super) fn on_home(&mut self, _: &MbHome, _w: &mut Window, cx: &mut Context<Self>) {
        self.move_head(0);
        cx.notify();
    }

    pub(super) fn on_end(&mut self, _: &MbEnd, _w: &mut Window, cx: &mut Context<Self>) {
        let end = self.state.input.len();
        self.move_head(end);
        cx.notify();
    }

    /// Byte index in the input under window x-coordinate `x`
    /// (accounts for horizontal input scrolling).
    pub(super) fn index_at(&self, x: f32) -> Option<usize> {
        let line = self.last_line.as_ref()?;
        let bounds = self.last_bounds?;
        let local = x - f32::from(bounds.left()) + self.input_scroll_dx;
        Some(line.closest_index_for_x(px(local.max(0.0))))
    }

    pub(super) fn on_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let Some(bounds) = self.last_bounds else {
            return;
        };
        let y = f32::from(ev.position.y);
        let in_input = y >= f32::from(bounds.top()) && y < f32::from(bounds.bottom());
        let Some(idx) = self.index_at(f32::from(ev.position.x)) else {
            return;
        };
        if in_input && ev.click_count >= 3 {
            // Triple-click: whole input.
            self.select_all();
        } else if in_input && ev.click_count == 2 {
            // Double-click: the word at the cursor.
            let (a, b) = word_bounds_at(&self.state.input, idx);
            self.anchor = a;
            self.head = b;
            self.selection_active = true;
        } else if in_input && ev.modifiers.shift {
            // Shift-click: extend the region from the anchor.
            self.selection_active = true;
            self.head = idx;
        } else {
            self.anchor = idx;
            self.head = idx;
            self.selection_active = false;
        }
        // Only a press that started on the input row itself may
        // become a drag; clicks on candidate rows (which bubble
        // here) just place the caret as before.
        self.text_dragging = in_input;
        cx.notify();
    }

    pub(super) fn poke_sb(&mut self, cx: &mut Context<Self>) {
        if self.sb_vis.poke() {
            crate::scrollbar::schedule_fade(cx, move |v| &mut v.sb_vis);
        }
    }

    /// Thumb `(top, len, track_h, track_top)` in window px for the
    /// virtual 8-row window, from the last painted candidate bounds.
    pub(super) fn sb_geo(&self) -> Option<(f32, f32, f32, f32)> {
        let total = self.state.filtered.len();
        if total <= 8 {
            return None;
        }
        let bounds = (*self.cand_bounds.borrow())?;
        let track_h = f32::from(bounds.bottom() - bounds.top());
        if track_h <= 0.0 {
            return None;
        }
        let content = track_h * total as f32 / 8.0;
        let scroll = track_h * self.state.win_start() as f32 / 8.0;
        let (top, len) = crate::scrollbar::thumb_geometry(
            track_h,
            content,
            scroll,
            crate::scrollbar::MIN_THUMB,
        )?;
        Some((top, len, track_h, f32::from(bounds.origin.y)))
    }

    pub(super) fn on_sb_down(
        &mut self,
        ev: &MouseDownEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((top, len, _, track_top)) = self.sb_geo() {
            let grab = f32::from(ev.position.y) - (track_top + top);
            if (-2.0..=len + 2.0).contains(&grab) {
                self.sb_drag = Some(grab);
                self.sb_vis.set_dragging(true);
                self.poke_sb(cx);
                cx.notify();
            }
        }
        cx.stop_propagation();
    }

    pub(super) fn on_sb_up(&mut self, _: &MouseUpEvent, _w: &mut Window, cx: &mut Context<Self>) {
        self.text_dragging = false;
        if self.sb_drag.is_some() {
            self.sb_drag = None;
            self.sb_vis.set_dragging(false);
            self.poke_sb(cx);
            cx.notify();
        }
    }

    pub(super) fn on_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(grab) = self.sb_drag {
            let total = self.state.filtered.len();
            if total > 8
                && let Some((_, len, track_h, track_top)) = self.sb_geo()
            {
                let content = track_h * total as f32 / 8.0;
                let new_top = (f32::from(ev.position.y) - track_top - grab)
                    .clamp(0.0, (track_h - len).max(0.0));
                let scroll = crate::scrollbar::scroll_from_thumb_top(
                    new_top,
                    track_h,
                    content,
                    crate::scrollbar::MIN_THUMB,
                );
                let win =
                    ((scroll / track_h * 8.0).round() as i64).clamp(0, (total - 8) as i64) as usize;
                let old_win = self.state.win_start();
                let in_win = self.state.selected.saturating_sub(old_win).min(7);
                self.state.selected = (win + in_win).min(total - 1);
                self.state.input_selected = false;
            }
            self.poke_sb(cx);
            cx.notify();
            return;
        }
        // Text drag: a press that started on the input row keeps
        // extending the region while the left button is held
        // (the anchor stays where the press landed).
        if self.text_dragging
            && ev.pressed_button == Some(MouseButton::Left)
            && let Some(idx) = self.index_at(f32::from(ev.position.x))
            && idx != self.head
        {
            self.head = idx;
            self.selection_active = true;
            cx.notify();
        }
        self.poke_sb(cx);
    }

    pub(super) fn on_scroll(&mut self, ev: &ScrollEvent, _w: &mut Window, cx: &mut Context<Self>) {
        self.poke_sb(cx);
        // Negative delta.y scrolls content down (GPUI convention), i.e.
        // the selection moves down the candidate list. One wheel event
        // moves exactly one row in the minibuffer, however large the
        // device's delta is.
        let step: i32 = match ev.delta {
            ScrollDelta::Lines(p) => {
                let y = f32::from(p.y);
                if y < 0.0 {
                    1
                } else if y > 0.0 {
                    -1
                } else {
                    0
                }
            }
            ScrollDelta::Pixels(p) => {
                self.sb_wheel_acc += -f32::from(p.y) / 20.0;
                let whole = self.sb_wheel_acc.trunc() as i32;
                if whole != 0 {
                    self.sb_wheel_acc = 0.0;
                    whole.clamp(-1, 1)
                } else {
                    0
                }
            }
        };
        if step != 0 && !self.state.filtered.is_empty() {
            if self.state.is_file_mode() {
                self.state.move_selection_file(step);
            } else {
                self.state.move_selection(step);
            }
            cx.notify();
        }
    }
}

impl Focusable for MinibufferView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
