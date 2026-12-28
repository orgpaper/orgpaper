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

mod element;
mod input;
mod state;
mod view;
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
    /// Secondary text matched and shown as a third column when
    /// present (a file's `#+TITLE:` in find-file/buffers/search).
    /// Filename (title) matches rank above aux-only matches.
    pub aux: String,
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
            aux: String::new(),
            payload,
        }
    }

    pub fn with_aux(mut self, aux: impl Into<String>) -> Candidate {
        self.aux = aux.into();
        self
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
/// (`("s", "ave all")`, … — the key renders bold, the rest plain
/// next to it). Keys may be multi-character (`C-h` help). Prompts
/// that do not consist entirely of `(key)rest` options yield none.
pub fn confirm_options_from_prompt(prompt: &str) -> (String, Vec<(String, String)>) {
    let bytes = prompt.as_bytes();
    let mut options: Vec<(String, String)> = Vec::new();
    let mut i = 0usize;
    let mut first_paren: Option<usize> = None;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            if first_paren.is_none() {
                first_paren = Some(i);
            }
            // Expect: '(' <key> ')' <rest…> up to the next '('.
            let Some(close_rel) = prompt[i + 1..].find(')') else {
                return (prompt.trim_end().to_string(), Vec::new());
            };
            let close = i + 1 + close_rel;
            let key = prompt[i + 1..close].trim();
            let key_ok = !key.is_empty()
                && key.len() <= 3
                && key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '?');
            if !key_ok {
                return (prompt.trim_end().to_string(), Vec::new());
            }
            let rest_start = close + 1;
            let mut end = rest_start;
            while end < bytes.len() && bytes[end] != b'(' {
                end += 1;
            }
            let rest = prompt[rest_start..end].trim();
            options.push((key.to_string(), rest.to_string()));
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
    fn tokenized_query_and_aux_tier() {
        // Space separates tokens instead of demanding a literal
        // space in the name: "W " and "w come" both reach
        // WELCOME.org; a filename hit outranks an aux
        // (# +TITLE:) hit even against frecency.
        let mut st = MiniState::hidden();
        st.frecency = HashMap::from([("file:/d/a.org".to_string(), (9.0, 10))]);
        st.open(
            MiniMode::FindFile,
            "Find file: ",
            vec![
                Candidate::new(
                    "a.org",
                    "Org file",
                    Payload::FilePath(PathBuf::from("/d/a.org")),
                )
                .with_aux("Zebra trips"),
                Candidate::new(
                    "WELCOME.org",
                    "Org file",
                    Payload::FilePath(PathBuf::from("/d/WELCOME.org")),
                )
                .with_aux("Welcome home"),
                Candidate::new(
                    "zebra.org",
                    "Org file",
                    Payload::FilePath(PathBuf::from("/d/zebra.org")),
                ),
            ],
        );
        let titles = |st: &MiniState| -> Vec<String> {
            st.filtered
                .iter()
                .map(|&i| st.candidates[i].title.clone())
                .collect()
        };
        st.input = "~/org/W ".into();
        st.refilter();
        assert!(
            titles(&st).contains(&"WELCOME.org".to_string()),
            "{:?}",
            titles(&st)
        );
        st.input = "~/org/w come".into();
        st.refilter();
        assert_eq!(titles(&st), ["WELCOME.org"]);
        st.input = "~/org/zeb".into();
        st.refilter();
        // Filename match (zebra.org) before aux match (a.org),
        // despite a.org's higher frecency.
        assert_eq!(titles(&st), ["zebra.org", "a.org"]);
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
                ("s".to_string(), "ave all".to_string()),
                ("d".to_string(), "iscard".to_string()),
                ("c".to_string(), "ancel".to_string()),
            ]
        );
        // Multi-character keys parse too, and the changed-on-disk
        // prompt renders its help option as a plain (h)elp chip.
        let (label, opts) = confirm_options_from_prompt(
            "tasks.org changed on disk; really edit the buffer? (y)es (n)o (r)evert (C-h)help",
        );
        assert_eq!(label, "tasks.org changed on disk; really edit the buffer?");
        assert_eq!(
            opts.last().map(|(k, r)| (k.as_str(), r.as_str())),
            Some(("C-h", "help"))
        );
        let (_, opts) = confirm_options_from_prompt(
            "tasks.org changed on disk; really edit the buffer? (y)es (n)o (r)evert (h)elp",
        );
        assert_eq!(
            opts,
            vec![
                ("y".to_string(), "es".to_string()),
                ("n".to_string(), "o".to_string()),
                ("r".to_string(), "evert".to_string()),
                ("h".to_string(), "elp".to_string()),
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
