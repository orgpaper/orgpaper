//! Minibuffer (Vertico-style): a single-line prompt at the bottom of the
//! frame with fuzzy-filtered candidates and marginalia annotations.
//!
//! The state machine ([`MiniState`]) is pure and unit-tested; the view
//! renders it and implements a single-line `EntityInputHandler`.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::{
    App, Bounds, Context, Element, ElementId, ElementInputHandler, Entity, EntityInputHandler,
    FocusHandle, Focusable, FontWeight, GlobalElementId, InspectorElementId, InteractiveElement,
    IntoElement, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Point, Render, ScrollDelta, ScrollEvent, ShapedLine, SharedString,
    Style, Styled, TextRun, UTF16Selection, Window, actions, div, point, px, size,
};
use unicode_segmentation::UnicodeSegmentation;

use orgpaper_core::date::Date;
use orgpaper_core::spell::LanguageId;

use crate::datefmt::{DateInput, parse_date_input, timestamp_chip};
use crate::theme::Theme;

actions!(
    minibuffer,
    [
        MbBackspace,
        MbDelete,
        MbBackspaceWord,
        MbDeleteWord,
        MbLeft,
        MbRight,
        MbWordLeft,
        MbWordRight,
        MbSelectWordLeft,
        MbSelectWordRight,
        MbHome,
        MbEnd,
    ]
);

/// Window corner radius for the bottom corners, published by the
/// workspace every frame (Linux DE convention; 0 when square,
/// maximized or fullscreen). The minibuffer is the bottom-most bar
/// while open, so its background rounds with the window.
#[derive(Clone, Copy)]
pub struct WindowCornerRadius(pub f32);

impl gpui::Global for WindowCornerRadius {}

/// Current published window corner radius (0 before first publish).
pub fn corner_radius(cx: &App) -> f32 {
    cx.try_global::<WindowCornerRadius>()
        .map(|g| g.0)
        .unwrap_or(0.0)
}

pub fn bind_minibuffer_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("backspace", MbBackspace, Some("Minibuffer")),
        KeyBinding::new("delete", MbDelete, Some("Minibuffer")),
        // Shift+Backspace/Delete are the ordinary keys.
        KeyBinding::new("shift-backspace", MbBackspace, Some("Minibuffer")),
        KeyBinding::new("shift-delete", MbDelete, Some("Minibuffer")),
        KeyBinding::new("ctrl-backspace", MbBackspaceWord, Some("Minibuffer")),
        KeyBinding::new("ctrl-delete", MbDeleteWord, Some("Minibuffer")),
        KeyBinding::new("left", MbLeft, Some("Minibuffer")),
        KeyBinding::new("right", MbRight, Some("Minibuffer")),
        KeyBinding::new("ctrl-left", MbWordLeft, Some("Minibuffer")),
        KeyBinding::new("ctrl-right", MbWordRight, Some("Minibuffer")),
        KeyBinding::new("ctrl-shift-left", MbSelectWordLeft, Some("Minibuffer")),
        KeyBinding::new("ctrl-shift-right", MbSelectWordRight, Some("Minibuffer")),
        KeyBinding::new("home", MbHome, Some("Minibuffer")),
        KeyBinding::new("end", MbEnd, Some("Minibuffer")),
    ]);
}

#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    Command(String),
    BufferId(usize),
    FilePath(PathBuf),
    DirPath(PathBuf),
    CaptureKey(String),
    SearchEntry(PathBuf, usize),
    TextInput,
    /// A dictionary chosen in the spell-language multi-select.
    SpellLanguage(LanguageId),
    /// A requested language with no dictionary (informational row).
    SpellUnavailable(LanguageId),
    /// Spell-language confirm step: keep the choice buffer-only.
    SpellBufferOnly,
    /// Spell-language confirm step: write `#+SPELL_LANGUAGES`.
    SpellSaveToFile,
    /// TODO keyword chosen for an agenda hit (`None` = no keyword).
    AgendaTodo(Option<String>),
    /// TODO keyword chosen for the dispatcher `T` view.
    AgendaTodoKeyword(String),
    /// Single tag chosen from the tag-filter picker.
    AgendaFilterTag(String),
    /// Heading chosen as a refile target (empty = end of file).
    RefileHeading(String),
}

#[derive(Debug, Clone)]
pub struct Candidate {
    pub title: String,
    pub annotation: String,
    pub payload: Payload,
}

impl Candidate {
    pub fn new(
        title: impl Into<String>,
        annotation: impl Into<String>,
        payload: Payload,
    ) -> Candidate {
        Candidate {
            title: title.into(),
            annotation: annotation.into(),
            payload,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MiniMode {
    Hidden,
    Palette,
    Buffers,
    FindFile,
    SaveAs,
    /// C-x d (`dired`): find-file completion and navigation, but
    /// RET always resolves to a directory shown in Files.
    FindDir,
    SearchEntries,
    Capture,
    Confirm,
    TextPrompt,
    /// Jinx-style `completing-read-multiple` for spell languages:
    /// the input holds chosen codes plus the segment being typed.
    SpellLanguages,
    /// "This buffer only / Save to file" after SpellLanguages.
    SpellLanguagesSave,
}

#[derive(Debug, Clone)]
pub struct MiniState {
    pub mode: MiniMode,
    pub prompt: String,
    pub input: String,
    pub candidates: Vec<Candidate>,
    pub filtered: Vec<usize>,
    pub selected: usize,
    /// The input row itself is the selection (find-file: the default
    /// at open and after Tab-ing into a directory). Moving down enters
    /// the list; moving up from the first candidate returns here.
    pub input_selected: bool,
    /// SpellLanguages only: codes committed so far (mirrors the
    /// comma-separated prefix of `input`, plus any requested codes
    /// that have no dictionary) and the buffer they apply to.
    pub spell_chosen: Vec<LanguageId>,
    pub spell_buffer_id: Option<usize>,
    /// Prescient-style frecency snapshot (key from
    /// `payload_frecency_key` -> (decayed count, last-used unix)),
    /// supplied by the workspace at open; drives candidate order.
    pub frecency: HashMap<String, (f64, i64)>,
    /// `Some(today)` for date prompts (schedule/deadline/goto):
    /// the row then shows a live timestamp chip resolved from the
    /// input (empty input previews `today`).
    pub date_today: Option<Date>,
    /// Date a Shift+arrow session in a date prompt started from;
    /// the chip shows the cumulative shift from it (omitted back
    /// at the start date). Set lazily by the first Shift+arrow.
    pub date_base: Option<Date>,
}

/// Split a confirm prompt like `Save? (s)ave all (d)iscard (c)ancel`
/// into its label (`Save?`) and clickable options
/// (`('s', "save all")`, …). Prompts that do not consist entirely of
/// single-letter `(x)label` options yield no options.
pub fn confirm_options_from_prompt(prompt: &str) -> (String, Vec<(char, String)>) {
    let bytes = prompt.as_bytes();
    let mut options: Vec<(char, String)> = Vec::new();
    let mut i = 0usize;
    let mut first_paren: Option<usize> = None;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            if first_paren.is_none() {
                first_paren = Some(i);
            }
            // Expect: '(' <key> ')' <label…> up to the next '('.
            if i + 2 >= bytes.len() || bytes[i + 2] != b')' || !bytes[i + 1].is_ascii_alphabetic() {
                return (prompt.trim_end().to_string(), Vec::new());
            }
            let key = bytes[i + 1] as char;
            let rest_start = i + 3;
            let mut end = rest_start;
            while end < bytes.len() && bytes[end] != b'(' {
                end += 1;
            }
            let rest = prompt[rest_start..end].trim();
            // Labels stay lowercase: the option key is drawn bold
            // (a bold capital would suggest Shift+key).
            let label = format!("{key}{rest}");
            options.push((key, label));
            i = end;
        } else {
            i += 1;
        }
    }
    match first_paren {
        Some(start) if options.len() >= 2 && start > 0 => {
            (prompt[..start].trim_end().to_string(), options)
        }
        _ => (prompt.trim_end().to_string(), Vec::new()),
    }
}

/// The live timestamp chip for a date prompt input (empty previews
/// `today`; unparseable input shows no chip). With a shift-session
/// `base`, the chip carries the cumulative shift (`+2d`/`-1d`)
/// unless the input is back at the base date.
pub fn date_chip_text(input: &str, today: Date, base: Option<Date>) -> Option<String> {
    match parse_date_input(input, today) {
        DateInput::Date(d) => {
            let chip = timestamp_chip(d);
            match base {
                Some(b) => {
                    let delta = d.to_days() - b.to_days();
                    if delta != 0 {
                        Some(format!("{chip} {delta:+}d"))
                    } else {
                        Some(chip)
                    }
                }
                None => Some(chip),
            }
        }
        DateInput::Clear => Some(timestamp_chip(today)),
        DateInput::Invalid => None,
    }
}

/// Frecency key for a candidate payload, shared by sorting here
/// and recording on accept in the workspace.
pub fn payload_frecency_key(payload: &Payload) -> Option<String> {
    match payload {
        Payload::Command(name) => Some(format!("cmd:{name}")),
        Payload::FilePath(p) => Some(format!("file:{}", p.display())),
        Payload::DirPath(p) => Some(format!("dir:{}", p.display())),
        _ => None,
    }
}

/// Fuzzy subsequence score: consecutive runs and word-start hits score
/// higher; case-insensitive. `None` = not a subsequence.
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let q: Vec<char> = query.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let mut score = 0i32;
    let mut ti = 0usize;
    let mut prev_hit_at: Option<usize> = None;
    for qc in &q {
        let mut found = None;
        while ti < t.len() {
            if t[ti].eq_ignore_ascii_case(qc) {
                found = Some(ti);
                break;
            }
            ti += 1;
        }
        let hit = found?;
        score += 1;
        if let Some(prev) = prev_hit_at {
            if hit == prev + 1 {
                score += 3;
            }
        }
        if hit == 0 || !t[hit - 1].is_alphanumeric() {
            score += 2;
        }
        prev_hit_at = Some(hit);
        ti = hit + 1;
    }
    // Prefer shorter texts slightly.
    score -= (t.len() / 16) as i32;
    Some(score)
}

impl MiniState {
    pub fn hidden() -> MiniState {
        MiniState {
            mode: MiniMode::Hidden,
            prompt: String::new(),
            input: String::new(),
            candidates: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            input_selected: false,
            spell_chosen: Vec::new(),
            spell_buffer_id: None,
            frecency: HashMap::new(),
            date_today: None,
            date_base: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.mode != MiniMode::Hidden
    }

    pub fn open(&mut self, mode: MiniMode, prompt: impl Into<String>, candidates: Vec<Candidate>) {
        self.mode = mode;
        self.prompt = prompt.into();
        self.spell_chosen.clear();
        self.spell_buffer_id = None;
        self.date_today = None;
        self.date_base = None;
        self.input.clear();
        self.candidates = candidates;
        self.selected = 0;
        self.input_selected = false;
        self.refilter();
    }

    /// Open with preset input (find-file starts at a directory path).
    pub fn open_with_input(
        &mut self,
        mode: MiniMode,
        prompt: impl Into<String>,
        input: String,
        candidates: Vec<Candidate>,
        input_selected: bool,
    ) {
        self.mode = mode;
        self.prompt = prompt.into();
        self.spell_chosen.clear();
        self.spell_buffer_id = None;
        self.date_today = None;
        self.date_base = None;
        self.input = input;
        self.candidates = candidates;
        self.selected = 0;
        self.input_selected = input_selected;
        self.refilter();
    }

    pub fn is_file_mode(&self) -> bool {
        matches!(
            self.mode,
            MiniMode::FindFile | MiniMode::SaveAs | MiniMode::FindDir
        )
    }

    /// Effective filter query: for file modes only the last path
    /// component filters the candidate names.
    fn filter_query(&self) -> &str {
        if self.is_file_mode() {
            match self.input.rfind('/') {
                Some(i) => &self.input[i + 1..],
                None => &self.input,
            }
        } else if self.mode == MiniMode::SpellLanguages {
            // Only the segment being typed filters: earlier
            // segments are the committed choices (`uk_UA, en`).
            match self.input.rfind(',') {
                Some(i) => self.input[i + 1..].trim_start(),
                None => &self.input,
            }
        } else {
            &self.input
        }
    }

    /// SpellLanguages segments before the last one (the committed
    /// codes in `uk_UA, en`), parsed.
    pub fn spell_committed(&self) -> Vec<LanguageId> {
        if self.mode != MiniMode::SpellLanguages {
            return Vec::new();
        }
        let mut parts: Vec<&str> = self.input.split(',').collect();
        parts.pop(); // the segment being typed
        parts
            .iter()
            .filter_map(|s| LanguageId::parse(s.trim()))
            .collect()
    }

    /// Replace the segment being typed with a completion.
    pub fn spell_replace_last_segment(&mut self, id: &LanguageId) {
        let prefix_end = self.input.rfind(',').map(|i| i + 1).unwrap_or(0);
        let mut text = self.input[..prefix_end].to_string();
        if !text.is_empty() && !text.ends_with(' ') {
            text.push(' ');
        }
        text.push_str(id.as_str());
        self.input = text;
        self.selected = 0;
        self.input_selected = false;
        self.refilter();
    }

    pub fn refilter(&mut self) {
        let query = self.filter_query().to_string();
        let committed = self.spell_committed();
        let is_spell = self.mode == MiniMode::SpellLanguages;
        let mut scored: Vec<(usize, i32)> = self
            .candidates
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                // SpellLanguages: languages already written as
                // complete segments leave the candidate list (an
                // emptied line therefore shows every language).
                if is_spell {
                    let cand_id = match &c.payload {
                        Payload::SpellLanguage(id) | Payload::SpellUnavailable(id) => {
                            Some(id.clone())
                        }
                        _ => None,
                    };
                    if let Some(cid) = cand_id
                        && committed
                            .iter()
                            .any(|t| t == &cid || (t.is_bare() && cid.language() == t.language()))
                    {
                        return None;
                    }
                }
                // The command palette matches the description
                // (annotation) as well as the command name, like
                // Emacs `M-x`; annotation-only hits rank slightly
                // below name hits. Other modes filter on titles
                // only (file annotations must not match filenames).
                let title_score = fuzzy_score(&query, &c.title);
                let ann_score = if self.mode == MiniMode::Palette {
                    fuzzy_score(&query, &c.annotation)
                } else {
                    None
                };
                let best = match (title_score, ann_score) {
                    (Some(t), Some(a)) => Some(t.max(a.saturating_sub(2))),
                    (Some(t), None) => Some(t),
                    (None, Some(a)) => Some(a.saturating_sub(2)),
                    (None, None) => None,
                };
                best.map(|s| (i, s))
            })
            .collect();
        // Prescient-style order among fuzzy matches: most-decayed-
        // count first, then most recently used, then fuzzy score,
        // then construction order. File modes keep directories
        // before files (the service listing groups them that way
        // and navigation expects it), frecency within each group.
        let hist: Vec<(f64, i64)> = self
            .candidates
            .iter()
            .map(|c| {
                payload_frecency_key(&c.payload)
                    .and_then(|k| self.frecency.get(&k).copied())
                    .unwrap_or((0.0, 0))
            })
            .collect();
        let by_frecency = |a: &(usize, i32), b: &(usize, i32), hist: &Vec<(f64, i64)>| {
            hist[b.0]
                .0
                .partial_cmp(&hist[a.0].0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| hist[b.0].1.cmp(&hist[a.0].1))
        };
        if self.is_file_mode() {
            let is_dir = |i: usize| matches!(self.candidates[i].payload, Payload::DirPath(_));
            scored.sort_by(|a, b| {
                is_dir(b.0)
                    .cmp(&is_dir(a.0))
                    .then_with(|| by_frecency(a, b, &hist))
                    .then_with(|| a.0.cmp(&b.0))
            });
        } else {
            scored.sort_by(|a, b| {
                by_frecency(a, b, &hist)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.0.cmp(&b.0))
            });
        }
        self.filtered = scored.into_iter().map(|(i, _)| i).collect();
        if self.selected >= self.filtered.len() {
            self.selected = 0;
        }
    }

    pub fn move_selection(&mut self, delta: i32) {
        if self.filtered.is_empty() {
            return;
        }
        let n = self.filtered.len() as i32;
        self.selected = (self.selected as i32 + delta).rem_euclid(n) as usize;
    }

    /// File-mode navigation without wrap-around: positions are
    /// [input row, candidate 0, candidate 1, …]. Up from the first
    /// candidate lands back on the input row; down from the input
    /// row enters the list at the first candidate.
    pub fn move_selection_file(&mut self, delta: i32) {
        if delta < 0 {
            if self.input_selected {
                return;
            }
            if self.selected == 0 {
                self.input_selected = true;
            } else {
                self.selected -= 1;
            }
        } else if delta > 0 {
            if self.input_selected {
                if !self.filtered.is_empty() {
                    self.input_selected = false;
                    self.selected = 0;
                }
            } else if self.selected + 1 < self.filtered.len() {
                self.selected += 1;
            }
        }
    }

    pub fn selected_candidate(&self) -> Option<&Candidate> {
        if self.input_selected {
            return None;
        }
        self.filtered
            .get(self.selected)
            .map(|i| &self.candidates[*i])
    }

    /// Accept the current selection (or the raw input for TextPrompt /
    /// file paths typed manually).
    pub fn accept(&self) -> Option<Payload> {
        if self.mode == MiniMode::TextPrompt {
            return Some(Payload::TextInput);
        }
        self.selected_candidate().map(|c| c.payload.clone())
    }

    /// First visible row of the 8-row window.
    pub fn win_start(&self) -> usize {
        let max = 8usize;
        if self.filtered.len() <= max {
            0
        } else {
            self.selected
                .saturating_sub(max / 2)
                .min(self.filtered.len() - max)
        }
    }

    /// Visible slice window around the selection (max 8 rows).
    pub fn visible_window(&self) -> Vec<usize> {
        let max = 8usize;
        if self.filtered.len() <= max {
            return self.filtered.clone();
        }
        let start = self.win_start();
        self.filtered[start..start + max].to_vec()
    }
}

// Single-line input view --------------------------------------------------------

pub struct MinibufferView {
    focus_handle: FocusHandle,
    /// Synchronous find-file candidate provider (re-lists the
    /// directory named by the input on every keystroke).
    find_provider: Option<std::sync::Arc<dyn Fn(&str) -> Vec<Candidate> + Send + Sync>>,
    search_provider: Option<std::sync::Arc<dyn Fn(&str) -> Vec<Candidate> + Send + Sync>>,
    /// Invoked on a candidate-row click (after selecting it): the
    /// workspace accepts the prompt, making the list clickable
    /// like a GUI palette. Set by the workspace at construction.
    accept_callback: Option<std::sync::Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>>,
    /// Latest frecency snapshot from the service; copied into the
    /// state at open so `refilter` (and live find-file re-listing)
    /// sort by it for the whole session of the prompt.
    frecency: HashMap<String, (f64, i64)>,
    input_scroll_dx: f32,
    pub state: MiniState,
    pub theme: Theme,
    anchor: usize,
    head: usize,
    /// Region selection is active (mark set at `anchor`): caret
    /// motion extends the anchor..head region instead of
    /// collapsing it. Set by C-Space, C-x h, Shift+motion and
    /// mouse selection; cleared when text is replaced or the
    /// caret is placed programmatically.
    selection_active: bool,
    /// A left-button drag that started on the input row is in
    /// progress; mouse motion extends the region.
    text_dragging: bool,
    marked: Option<(usize, usize)>,
    last_line: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    /// Overlay-scrollbar visibility state for the candidate list.
    sb_vis: crate::scrollbar::ScrollbarVis,
    sb_drag: Option<f32>,
    /// Fractional wheel rows accumulated from precise (trackpad) deltas.
    sb_wheel_acc: f32,
    /// (win_start, total) seen at the last render: a change wakes the thumb.
    sb_seen_win: (usize, usize),
    /// Painted bounds of the candidate rows column (last prepaint).
    cand_bounds: std::rc::Rc<std::cell::RefCell<Option<Bounds<Pixels>>>>,
}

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

    fn cursor(&self) -> usize {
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

    fn refresh_find_candidates(&mut self) {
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

    fn set_input(&mut self, text: String, caret: usize) {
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
    fn move_head(&mut self, new_head: usize) {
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

    fn replace(&mut self, start: usize, end: usize, s: &str) {
        let mut t = self.state.input.clone();
        t.replace_range(start..end, s);
        let caret = start + s.len();
        self.set_input(t, caret);
    }

    fn on_backspace(&mut self, _: &MbBackspace, window: &mut Window, cx: &mut Context<Self>) {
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

    fn on_delete(&mut self, _: &MbDelete, window: &mut Window, cx: &mut Context<Self>) {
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

    fn on_backspace_word(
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

    fn on_delete_word(&mut self, _: &MbDeleteWord, window: &mut Window, cx: &mut Context<Self>) {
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

    fn on_word_left(&mut self, _: &MbWordLeft, _w: &mut Window, cx: &mut Context<Self>) {
        let t = crate::editor::word_backward_pos(&self.state.input, self.head);
        self.move_head(t);
        cx.notify();
    }

    fn on_word_right(&mut self, _: &MbWordRight, _w: &mut Window, cx: &mut Context<Self>) {
        let t = crate::editor::word_forward_pos(&self.state.input, self.head);
        self.move_head(t);
        cx.notify();
    }

    fn on_select_word_left(
        &mut self,
        _: &MbSelectWordLeft,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_word_left();
        cx.notify();
    }

    fn on_select_word_right(
        &mut self,
        _: &MbSelectWordRight,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_word_right();
        cx.notify();
    }

    fn on_left(&mut self, _: &MbLeft, _w: &mut Window, cx: &mut Context<Self>) {
        let next = prev_boundary(&self.state.input, self.head);
        self.move_head(next);
        cx.notify();
    }

    fn on_right(&mut self, _: &MbRight, _w: &mut Window, cx: &mut Context<Self>) {
        let next = next_boundary(&self.state.input, self.head);
        self.move_head(next);
        cx.notify();
    }

    fn on_home(&mut self, _: &MbHome, _w: &mut Window, cx: &mut Context<Self>) {
        self.move_head(0);
        cx.notify();
    }

    fn on_end(&mut self, _: &MbEnd, _w: &mut Window, cx: &mut Context<Self>) {
        let end = self.state.input.len();
        self.move_head(end);
        cx.notify();
    }

    /// Byte index in the input under window x-coordinate `x`
    /// (accounts for horizontal input scrolling).
    fn index_at(&self, x: f32) -> Option<usize> {
        let line = self.last_line.as_ref()?;
        let bounds = self.last_bounds?;
        let local = x - f32::from(bounds.left()) + self.input_scroll_dx;
        Some(line.closest_index_for_x(px(local.max(0.0))))
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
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

    fn poke_sb(&mut self, cx: &mut Context<Self>) {
        if self.sb_vis.poke() {
            crate::scrollbar::schedule_fade(cx, move |v| &mut v.sb_vis);
        }
    }

    /// Thumb `(top, len, track_h, track_top)` in window px for the
    /// virtual 8-row window, from the last painted candidate bounds.
    fn sb_geo(&self) -> Option<(f32, f32, f32, f32)> {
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

    fn on_sb_down(&mut self, ev: &MouseDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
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

    fn on_sb_up(&mut self, _: &MouseUpEvent, _w: &mut Window, cx: &mut Context<Self>) {
        self.text_dragging = false;
        if self.sb_drag.is_some() {
            self.sb_drag = None;
            self.sb_vis.set_dragging(false);
            self.poke_sb(cx);
            cx.notify();
        }
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _w: &mut Window, cx: &mut Context<Self>) {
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

    fn on_scroll(&mut self, ev: &ScrollEvent, _w: &mut Window, cx: &mut Context<Self>) {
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

fn prev_boundary(s: &str, off: usize) -> usize {
    let upto = &s[..off.min(s.len())];
    upto.grapheme_indices(true)
        .last()
        .map(|(i, _)| i)
        .unwrap_or(0)
}

/// Collapse line breaks/tabs for paste into the single-line
/// input: CRLF becomes one space, lone CR/LF/TAB one space each.
fn sanitize_paste(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\n', '\r', '\t'], " ")
}

fn next_boundary(s: &str, off: usize) -> usize {
    let from = &s[off.min(s.len())..];
    from.grapheme_indices(true)
        .nth(1)
        .map(|(i, _)| off + i)
        .unwrap_or(s.len())
}

/// Byte range of the word (alphanumeric + `_` run) at `idx`, for
/// double-click selection. At a word boundary the word ending or
/// starting there wins; on a separator the empty range at `idx`.
fn word_bounds_at(s: &str, idx: usize) -> (usize, usize) {
    let idx = idx.min(s.len());
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let start = s[..idx]
        .char_indices()
        .rev()
        .take_while(|(_, c)| is_word(*c))
        .last()
        .map(|(i, _)| i)
        .unwrap_or(idx);
    let end = s[idx..]
        .char_indices()
        .find(|(_, c)| !is_word(*c))
        .map(|(i, _)| idx + i)
        .unwrap_or(s.len());
    (start, end)
}

impl Focusable for MinibufferView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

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
                )
            })
            .collect();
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
                    .map(|(title, ann, is_sel, _wi, is_cmd, kind)| {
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
                        row.child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_color(t.muted)
                                .child(ann),
                        )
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

fn off16(text: &str, utf16: usize) -> usize {
    let mut u = 0;
    for (i, c) in text.char_indices() {
        if u >= utf16 {
            return i;
        }
        u += c.len_utf16();
    }
    text.len()
}

fn to16(text: &str, off: usize) -> usize {
    text[..off.min(text.len())]
        .chars()
        .map(|c| c.len_utf16())
        .sum()
}

impl EntityInputHandler for MinibufferView {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        actual: &mut Option<std::ops::Range<usize>>,
        _w: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let t = self.state.input.clone();
        let a = off16(&t, range.start);
        let b = off16(&t, range.end);
        *actual = Some(to16(&t, a)..to16(&t, b));
        Some(t[a..b].to_string())
    }

    fn selected_text_range(
        &mut self,
        _i: bool,
        _w: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (a, b) = (self.anchor.min(self.head), self.anchor.max(self.head));
        Some(UTF16Selection {
            range: to16(&self.state.input, a)..to16(&self.state.input, b),
            reversed: self.anchor > self.head,
        })
    }

    fn marked_text_range(
        &self,
        _w: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked
            .map(|(a, b)| to16(&self.state.input, a)..to16(&self.state.input, b))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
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
        let (a, b) = match range {
            Some(r) => {
                let t = self.state.input.clone();
                (off16(&t, r.start), off16(&t, r.end))
            }
            None => self
                .marked
                .unwrap_or((self.anchor.min(self.head), self.anchor.max(self.head))),
        };
        self.replace(a, b, new_text);
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        new_text: &str,
        new_sel: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (a, b) = match range {
            Some(r) => {
                let t = self.state.input.clone();
                (off16(&t, r.start), off16(&t, r.end))
            }
            None => self
                .marked
                .unwrap_or((self.anchor.min(self.head), self.anchor.max(self.head))),
        };
        self.replace(a, b, new_text);
        if new_text.is_empty() {
            self.marked = None;
        } else {
            self.marked = Some((a, a + new_text.len()));
            if let Some(sel) = new_sel {
                let base = to16(&self.state.input, a);
                let t = self.state.input.clone();
                self.anchor = off16(&t, base + sel.start);
                self.head = off16(&t, base + sel.end);
            }
        }
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        bounds: Bounds<Pixels>,
        _w: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.last_line.as_ref()?;
        let t = self.state.input.clone();
        let a = off16(&t, range.start);
        let b = off16(&t, range.end);
        Some(Bounds::new(
            point(
                bounds.left() + line.x_for_index(a) - px(self.input_scroll_dx),
                bounds.top(),
            ),
            size(
                (line.x_for_index(b) - line.x_for_index(a)).max(px(1.0)),
                px(24.0),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _w: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_bounds?;
        let line = self.last_line.as_ref()?;
        let x = f32::from(point.x) - f32::from(bounds.left()) + self.input_scroll_dx;
        let idx = line.closest_index_for_x(px(x.max(0.0)));
        Some(to16(&self.state.input.clone(), idx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_bounds_cases() {
        // Middle and ends of a word.
        assert_eq!(word_bounds_at("find file here", 6), (5, 9));
        assert_eq!(word_bounds_at("find file here", 5), (5, 9));
        assert_eq!(word_bounds_at("find file here", 8), (5, 9));
        assert_eq!(word_bounds_at("find file here", 9), (5, 9));
        assert_eq!(word_bounds_at("find file here", 10), (10, 14));
        assert_eq!(word_bounds_at("find file here", 0), (0, 4));
        assert_eq!(word_bounds_at("find file here", 14), (10, 14));
        // Between separators: empty range at the offset.
        assert_eq!(word_bounds_at("a  b", 2), (2, 2));
        assert_eq!(word_bounds_at("", 0), (0, 0));
        // Underscore and digits are word characters; paths split on '/'.
        assert_eq!(word_bounds_at("~/org/my_file2.org", 9), (6, 14));
        assert_eq!(word_bounds_at("~/org/my_file2.org", 15), (15, 18));
    }

    #[test]
    fn sanitize_paste_cases() {
        assert_eq!(sanitize_paste("plain"), "plain");
        assert_eq!(sanitize_paste("a\r\nb\nc\rd\te"), "a b c d e");
        assert_eq!(sanitize_paste(""), "");
    }

    #[test]
    fn fuzzy_and_state() {
        assert!(fuzzy_score("of", "Open File").is_some());
        assert!(fuzzy_score("xyz", "Open File").is_none());
        let mut st = MiniState::hidden();
        st.open(
            MiniMode::Palette,
            "M-x ",
            vec![
                Candidate::new("Open file", "C-x C-f", Payload::Command("open-file".into())),
                Candidate::new("Quit", "", Payload::Command("quit".into())),
            ],
        );
        st.input = "op".into();
        st.refilter();
        assert_eq!(st.selected_candidate().unwrap().title, "Open file");
        st.move_selection(1);
        assert_eq!(st.selected_candidate().unwrap().title, "Open file"); // wraps (only 1)
        st.input.clear();
        st.refilter();
        st.move_selection(1);
        assert_eq!(st.selected_candidate().unwrap().title, "Quit");
        st.move_selection(1);
        assert_eq!(st.selected_candidate().unwrap().title, "Open file"); // wrap-around
    }

    #[test]
    fn palette_matches_annotation_description() {
        // Palette candidates carry the Emacs command name as the
        // title and its description as the annotation (both
        // profiles): typing the description must find the command.
        let mut st = MiniState::hidden();
        st.open(
            MiniMode::Palette,
            "> ",
            vec![
                Candidate::new(
                    "find-file (Ctrl+O)",
                    "Open file",
                    Payload::Command("find-file".into()),
                ),
                Candidate::new(
                    "save-buffer (Ctrl+S)",
                    "Save buffer",
                    Payload::Command("save-buffer".into()),
                ),
                Candidate::new(
                    "org-archive-subtree",
                    "Archive subtree",
                    Payload::Command("org-archive-subtree".into()),
                ),
            ],
        );
        st.input = "open file".into();
        st.refilter();
        assert_eq!(st.filtered.len(), 1);
        assert_eq!(st.selected_candidate().unwrap().title, "find-file (Ctrl+O)");
        // Name matching still works, and non-palette modes do not
        // match on annotations.
        st.input = "save-buf".into();
        st.refilter();
        assert_eq!(st.filtered.len(), 1);
        let mut files = MiniState::hidden();
        files.open(
            MiniMode::FindFile,
            "Find file: ",
            vec![Candidate::new(
                "notes.org",
                "Org file",
                Payload::FilePath(PathBuf::from("/tmp/notes.org")),
            )],
        );
        files.input = "org file".into();
        files.refilter();
        assert!(files.filtered.is_empty());
    }

    #[test]
    fn frecency_orders_candidates() {
        // Prescient-style: with no query the most-used command
        // leads (count desc, then last-used desc), not the
        // construction (alphabetical) order.
        let mut st = MiniState::hidden();
        st.frecency = HashMap::from([
            ("cmd:quit".to_string(), (5.0, 100)),
            ("cmd:open-file".to_string(), (2.0, 200)),
        ]);
        st.open(
            MiniMode::Palette,
            "M-x ",
            vec![
                Candidate::new("Open file", "", Payload::Command("open-file".into())),
                Candidate::new("Quit", "", Payload::Command("quit".into())),
                Candidate::new("Save buffer", "", Payload::Command("save-buffer".into())),
            ],
        );
        let titles: Vec<&str> = st
            .filtered
            .iter()
            .map(|&i| st.candidates[i].title.as_str())
            .collect();
        assert_eq!(titles, ["Quit", "Open file", "Save buffer"]);
        // File modes: directories stay before files; frecency
        // orders within each group.
        let mut st = MiniState::hidden();
        st.frecency = HashMap::from([
            ("file:/d/b.org".to_string(), (9.0, 10)),
            ("dir:/d/sub".to_string(), (1.0, 10)),
        ]);
        st.open(
            MiniMode::FindFile,
            "Find file: ",
            vec![
                Candidate::new(
                    "a.org",
                    "Org file",
                    Payload::FilePath(PathBuf::from("/d/a.org")),
                ),
                Candidate::new(
                    "b.org",
                    "Org file",
                    Payload::FilePath(PathBuf::from("/d/b.org")),
                ),
                Candidate::new(
                    "sub/",
                    "directory",
                    Payload::DirPath(PathBuf::from("/d/sub")),
                ),
                Candidate::new(
                    "zed/",
                    "directory",
                    Payload::DirPath(PathBuf::from("/d/zed")),
                ),
            ],
        );
        let titles: Vec<&str> = st
            .filtered
            .iter()
            .map(|&i| st.candidates[i].title.as_str())
            .collect();
        assert_eq!(titles, ["sub/", "zed/", "b.org", "a.org"]);
    }

    #[test]
    fn visible_window_uses_filtered_indices() {
        // Regression: filtering down to a non-first candidate must
        // show THAT candidate, not candidate 0.
        let mut st = MiniState::hidden();
        st.open(
            MiniMode::FindFile,
            "Find file: ",
            vec![
                Candidate::new("_old/", "directory", Payload::DirPath("/tmp/_old".into())),
                Candidate::new(
                    "agenda.org · Agenda",
                    "Org file",
                    Payload::FilePath("/tmp/agenda.org".into()),
                ),
                Candidate::new(
                    "inbox.org",
                    "Org file",
                    Payload::FilePath("/tmp/inbox.org".into()),
                ),
            ],
        );
        st.input = "agenda".into();
        st.refilter();
        assert_eq!(st.filtered.len(), 1);
        assert_eq!(st.visible_window(), vec![1]);
        assert_eq!(
            st.selected_candidate().unwrap().title,
            "agenda.org · Agenda"
        );
    }

    #[test]
    fn visible_window_ranks_beyond_eight_rows() {
        // Regression: with more than 8 matches the window must show
        // the ranked `filtered` slice, not raw candidate indices
        // (which look like the unranked construction order, e.g.
        // the alphabetical M-x palette).
        let mut st = MiniState::hidden();
        st.frecency = HashMap::from([("cmd:cmd-9".to_string(), (5.0, 100))]);
        let cands: Vec<Candidate> = (0..10)
            .map(|i| Candidate::new(format!("cmd-{i}"), "", Payload::Command(format!("cmd-{i}"))))
            .collect();
        st.open(MiniMode::Palette, "M-x ", cands);
        assert_eq!(st.filtered[0], 9); // most-used command leads
        assert_eq!(st.visible_window(), vec![9, 0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(st.selected_candidate().unwrap().title, "cmd-9");
        st.selected = 9;
        assert_eq!(st.visible_window(), vec![1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn spell_languages_filter_uses_last_segment() {
        let lid = |s: &str| LanguageId::parse(s).unwrap();
        let mut st = MiniState::hidden();
        st.open(
            MiniMode::SpellLanguages,
            "Languages: ",
            vec![
                Candidate::new("en_US", "Hunspell", Payload::SpellLanguage(lid("en_US"))),
                Candidate::new("en_GB", "Hunspell", Payload::SpellLanguage(lid("en_GB"))),
                Candidate::new("uk_UA", "Hunspell", Payload::SpellLanguage(lid("uk_UA"))),
            ],
        );
        // Committed prefix does not filter; the typed segment does.
        st.input = "uk_UA, en".into();
        st.refilter();
        let titles: Vec<&str> = st
            .filtered
            .iter()
            .map(|&i| st.candidates[i].title.as_str())
            .collect();
        assert!(titles.contains(&"en_US"), "{titles:?}");
        assert!(titles.contains(&"en_GB"), "{titles:?}");
        assert!(!titles.contains(&"uk_UA"), "{titles:?}");
        // Empty segment after a committed code hides only that code.
        st.input = "uk_UA, ".into();
        st.refilter();
        assert_eq!(st.filtered.len(), 2);
        // Fully emptied line shows every language again.
        st.input.clear();
        st.refilter();
        assert_eq!(st.filtered.len(), 3);
        // Bare committed code hides its concrete dictionary.
        st.input = "uk, en".into();
        st.refilter();
        let titles: Vec<&str> = st
            .filtered
            .iter()
            .map(|&i| st.candidates[i].title.as_str())
            .collect();
        assert!(!titles.contains(&"uk_UA"), "{titles:?}");
        // Completion replaces the last segment.
        st.input = "uk_UA, en".into();
        st.refilter();
        st.spell_replace_last_segment(&lid("en_US"));
        assert_eq!(st.input, "uk_UA, en_US");
        // Accept returns the highlighted language payload.
        st.input = "uk".into();
        st.refilter();
        assert_eq!(st.accept(), Some(Payload::SpellLanguage(lid("uk_UA"))));
    }

    #[test]
    fn confirm_options_parse_save_prompts() {
        let (label, opts) =
            confirm_options_from_prompt("Save modified buffers? (s)ave all (d)iscard (c)ancel");
        assert_eq!(label, "Save modified buffers?");
        assert_eq!(
            opts,
            vec![
                ('s', "save all".to_string()),
                ('d', "discard".to_string()),
                ('c', "cancel".to_string()),
            ]
        );
        let (label, opts) =
            confirm_options_from_prompt("Save modified buffer? (s)ave (d)iscard (c)ancel");
        assert_eq!(label, "Save modified buffer?");
        assert_eq!(opts.len(), 3);
        // Non-option parentheticals stay plain text.
        let (label, opts) = confirm_options_from_prompt("Create directory? (y or n) ");
        assert!(opts.is_empty(), "{opts:?}");
        assert_eq!(label, "Create directory? (y or n)");
    }

    #[test]
    fn date_chip_resolves_input() {
        let today = Date::new(2026, 12, 23).unwrap();
        assert_eq!(
            date_chip_text("", today, None).as_deref(),
            Some("<2026-12-23 Wed>")
        );
        assert_eq!(
            date_chip_text("2026-12-16", today, None).as_deref(),
            Some("<2026-12-16 Wed>")
        );
        assert_eq!(
            date_chip_text("+1w", today, None).as_deref(),
            Some("<2026-12-30 Wed>")
        );
        assert_eq!(date_chip_text("junk", today, None), None);
        // Shift-session base: cumulative shift shows, returning to
        // the base date drops the suffix again.
        assert_eq!(
            date_chip_text("2026-12-24", today, Some(today)).as_deref(),
            Some("<2026-12-24 Thu> +1d")
        );
        assert_eq!(
            date_chip_text("2026-12-22", today, Some(today)).as_deref(),
            Some("<2026-12-22 Tue> -1d")
        );
        assert_eq!(
            date_chip_text("2026-12-23", today, Some(today)).as_deref(),
            Some("<2026-12-23 Wed>")
        );
    }
}
