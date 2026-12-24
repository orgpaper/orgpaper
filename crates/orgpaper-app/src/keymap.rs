//! Keymap engine: normalized chords + a prefix trie, for the
//! `emacs` and `system` profiles (`keymap_profile` in `init.org`).
//! `system` resolves per platform: macOS uses Cmd as the primary
//! modifier, every other platform uses Ctrl.
//!
//! GPUI delivers `Keystroke { modifiers, key, key_char }`. On macOS,
//! Option+letter arrives as `alt=true`, `key` = the unmodified layout
//! character, and `key_char` = the composed character (`ß`, `√`, …).
//! Normalization is the single place that knows this, and it works
//! for every hotkey at once:
//! 1. ASCII `key` names are trusted as-is (US layout: Option+F ->
//!    key "f", Option+Shift+, -> key "<" with shift dropped — the
//!    shifted symbol implies shift in the resulting chord);
//! 2. non-ASCII `key` names (UA layout reports Cyrillic) consult
//!    the Option-char table ([`OPTION_CHAR_TO_KEY`]) via `key_char`;
//! 3. a bare `√`/`≈` character arriving as text input (IME-committed),
//!    treated as Meta+X — Emacs profile only, consulted by the
//!    interceptor before it can be inserted into the document.
//!
//! The Emacs profile does not claim Cmd (platform) keys at all —
//! C-x C-s is Save there, and Cmd+S belongs to the system profile.
//! Linux/Wayland delivers clean keysyms, so path 1 covers it.

use std::collections::HashMap;

use gpui::Keystroke;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    /// GPUI `platform` modifier: Cmd on macOS, Super elsewhere.
    /// Only the system (macOS) profile claims it.
    pub cmd: bool,
    pub shift: bool,
    pub key: String,
}

impl Chord {
    pub fn new(key: &str) -> Chord {
        Chord {
            ctrl: false,
            alt: false,
            cmd: false,
            shift: false,
            key: key.to_string(),
        }
    }

    pub fn ctrl(key: &str) -> Chord {
        Chord {
            ctrl: true,
            ..Chord::new(key)
        }
    }

    pub fn alt(key: &str) -> Chord {
        Chord {
            alt: true,
            ..Chord::new(key)
        }
    }

    pub fn cmd(key: &str) -> Chord {
        Chord {
            cmd: true,
            ..Chord::new(key)
        }
    }

    pub fn ctrl_shift(key: &str) -> Chord {
        Chord {
            ctrl: true,
            shift: true,
            ..Chord::new(key)
        }
    }

    pub fn cmd_shift(key: &str) -> Chord {
        Chord {
            cmd: true,
            shift: true,
            ..Chord::new(key)
        }
    }

    pub fn cmd_alt(key: &str) -> Chord {
        Chord {
            cmd: true,
            alt: true,
            ..Chord::new(key)
        }
    }

    pub fn ctrl_alt(key: &str) -> Chord {
        Chord {
            ctrl: true,
            alt: true,
            ..Chord::new(key)
        }
    }

    pub fn ctrl_alt_shift(key: &str) -> Chord {
        Chord {
            ctrl: true,
            alt: true,
            shift: true,
            ..Chord::new(key)
        }
    }

    pub fn shift(key: &str) -> Chord {
        Chord {
            shift: true,
            ..Chord::new(key)
        }
    }
}

/// Whether the shift flag is meaningful for a canonical key: digits
/// collapse to their shifted symbols (which imply shift), every
/// other key — letters, symbols, named keys like `tab` — keeps it.
fn shift_matters(key: &str) -> bool {
    key.chars()
        .next()
        .map(|c| !c.is_ascii_digit())
        .unwrap_or(false)
}

/// Keybinding profile selected by `keymap_profile` in `init.org`.
/// `system` is split at build time: the macOS build claims Cmd
/// (`platform`) chords, every other build claims Ctrl chords and
/// never touches Super (which the window manager owns there).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeymapProfile {
    Emacs,
    SystemMac,
    SystemOther,
}

impl KeymapProfile {
    pub fn from_config(value: &str) -> KeymapProfile {
        match value.trim().to_ascii_lowercase().as_str() {
            "system" => {
                if cfg!(target_os = "macos") {
                    KeymapProfile::SystemMac
                } else {
                    KeymapProfile::SystemOther
                }
            }
            // Unknown values fall back to the Emacs profile rather
            // than leaving the app without any bindings.
            _ => KeymapProfile::Emacs,
        }
    }

    pub fn is_emacs(&self) -> bool {
        matches!(self, KeymapProfile::Emacs)
    }

    pub fn is_system(&self) -> bool {
        !self.is_emacs()
    }

    pub fn is_system_mac(&self) -> bool {
        matches!(self, KeymapProfile::SystemMac)
    }

    /// Prompt shown in the command palette for this profile.
    pub fn palette_prompt(&self) -> &'static str {
        if self.is_emacs() { "M-x " } else { "> " }
    }
}

/// Option-composed character → letter (macOS). US layout entries plus the
/// UA-layout `≈` for x. Imperfect by necessity (no keycode in GPUI
/// keystrokes); letters not listed fall back to path 1 above.
pub const OPTION_CHAR_TO_KEY: &[(&str, &str)] = &[
    ("å", "a"),
    ("∫", "b"),
    ("ç", "c"),
    ("∂", "d"),
    ("©", "e"),
    ("ƒ", "f"),
    ("´", "g"),
    ("ˆ", "h"),
    ("∆", "j"),
    ("˚", "k"),
    ("¬", "l"),
    ("µ", "m"),
    ("≤", "n"),
    ("ø", "o"),
    ("π", "p"),
    ("œ", "q"),
    ("®", "r"),
    ("ß", "s"),
    ("†", "t"),
    ("ü", "u"),
    ("√", "x"),
    ("≈", "x"),
    ("¥", "y"),
    ("¸", "y"),
    ("÷", "/"),
];

fn option_char_to_key(ch: &str) -> Option<&'static str> {
    OPTION_CHAR_TO_KEY
        .iter()
        .find(|(c, _)| *c == ch)
        .map(|(_, k)| *k)
}

/// Canonical `(key, shift)` for a physical key: US-layout shifted
/// symbol pairs collapse to the shifted symbol with shift implied
/// (`-`+shift, `_`, and bare `_` all become `("_", true)`), so
/// C-_ (Ctrl+Shift+-), M-<, C-x ^ etc. compare equal regardless of
/// whether GPUI reports the shifted or unshifted char/flag.
pub fn canonical_key(key: &str, shift: bool) -> (String, bool) {
    const SHIFT_PAIRS: &[(&str, &str)] = &[
        ("-", "_"),
        ("=", "+"),
        ("[", "{"),
        ("]", "}"),
        ("\\", "|"),
        (";", ":"),
        ("'", "\""),
        (",", "<"),
        (".", ">"),
        ("/", "?"),
        ("`", "~"),
        ("1", "!"),
        ("2", "@"),
        ("3", "#"),
        ("4", "$"),
        ("5", "%"),
        ("6", "^"),
        ("7", "&"),
        ("8", "*"),
        ("9", "("),
        ("0", ")"),
    ];
    if key.len() != 1 {
        return (key.to_string(), shift);
    }
    if let Some((_, shifted)) = SHIFT_PAIRS.iter().find(|(u, _)| *u == key) {
        if shift {
            return (shifted.to_string(), true);
        }
        return (key.to_string(), false);
    }
    if SHIFT_PAIRS.iter().any(|(_, s)| *s == key) {
        return (key.to_string(), true);
    }
    (key.to_string(), shift)
}

/// Normalize a GPUI keystroke into an Emacs-profile chord.
#[allow(dead_code)]
pub fn normalize(ks: &Keystroke) -> Option<Chord> {
    normalize_for(ks, KeymapProfile::Emacs)
}

/// Normalize a GPUI keystroke into a chord for `profile`.
/// Returns `None` for pure modifier presses and unbound-shape keys the
/// profile does not want to claim (plain typing goes to IME instead).
pub fn normalize_for(ks: &Keystroke, profile: KeymapProfile) -> Option<Chord> {
    let m = &ks.modifiers;
    if ks.key.len() == 1
        && ks
            .key
            .chars()
            .next()
            .map(|c| c.is_control())
            .unwrap_or(false)
    {
        return None;
    }
    if matches!(
        ks.key.as_str(),
        "shift" | "ctrl" | "alt" | "cmd" | "fn" | "super" | "meta"
    ) {
        return None;
    }
    let mut key = ks.key.to_lowercase();
    // macOS Option handling, centralized: GPUI reports the logical
    // (unmodified) key name for ASCII keys even under Option
    // (Option+F -> key "f", Option+Shift+, -> key "<"), so ASCII key
    // names are trusted as-is. Only for non-ASCII key names (UA
    // layout reports e.g. "ч" for the physical X key) is the
    // Option-composed character the only signal — consult the table.
    if m.alt && !key.is_ascii() {
        if let Some(kc) = &ks.key_char {
            if let Some(letter) = option_char_to_key(kc) {
                key = letter.to_string();
            }
        }
    }
    // Bare Option-char (IME committed, modifier flag lost): treat a
    // composed Option character as Meta+letter (e.g. Option+Y on a
    // UA layout arriving as ¥ text with key "н"). Unbound Meta
    // letters fall through the trie unhandled, so intentional symbol
    // typing still reaches the document. Emacs profile only: in the
    // system profile Option is a word-motion modifier and composed
    // characters are ordinary text input.
    if profile.is_emacs() && !m.alt && !m.control && !m.platform {
        if let Some(kc) = &ks.key_char {
            if let Some(letter) = option_char_to_key(kc) {
                if kc != &key {
                    return Some(Chord::alt(letter));
                }
            }
        }
    }
    // Modifier claiming is per profile. The Emacs profile does not
    // claim Cmd (platform) keys: Cmd+S is not Save there (C-x C-s
    // is). The macOS system profile claims Cmd (and keeps Ctrl/Alt
    // for chords like Ctrl+Tab); other platforms claim Ctrl/Alt but
    // never Super, which belongs to the window manager.
    let (ctrl, alt, cmd) = match profile {
        KeymapProfile::Emacs => (m.control, m.alt, false),
        KeymapProfile::SystemMac => (m.control, m.alt, m.platform),
        KeymapProfile::SystemOther => (m.control, m.alt, false),
    };
    if !ctrl && !alt && !cmd {
        // F11 toggles focus mode in the non-macOS system profile
        // (it has no modifier chord there to ride on).
        if profile == KeymapProfile::SystemOther && key == "f11" {
            return Some(Chord::new("f11"));
        }
        return None;
    }
    let (key, shift) = canonical_key(&key, m.shift);
    Some(Chord {
        ctrl,
        alt,
        cmd,
        // Shift matters for letters too (M-o vs M-O), and for named
        // keys (Ctrl+Shift+Tab); digits collapse to their shifted
        // symbols via canonical_key above.
        shift: shift && shift_matters(&key),
        key,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    OpenFile,
    /// Emacs `dired` (C-x d): like find-file, but the result is
    /// always a directory shown in Files (external root).
    OpenDirectory,
    SwitchBuffer,
    KillBuffer,
    Quit,
    CommandPalette,
    CycleTodo,
    ClockToggle,
    InspectorScheduled,
    InspectorDeadline,
    /// `M-x org-agenda`: open the agenda dispatcher picker (choose a
    /// view); selecting a view opens/focuses the panel. Panel-local
    /// commands below dispatch through the same `exec_agenda_command`
    /// path as the panel keys and context menu when the panel is
    /// open, and are reachable from M-x in both profiles.
    AgendaDispatch,
    AgendaQuit,
    AgendaRedo,
    AgendaTodo,
    AgendaClockIn,
    AgendaClockOut,
    AgendaClockCancel,
    AgendaSearchForward,
    AgendaSearchBackward,
    AgendaLater,
    AgendaEarlier,
    AgendaGotoToday,
    AgendaGotoDate,
    AgendaDayView,
    AgendaWeekView,
    AgendaFortnightView,
    AgendaMonthView,
    AgendaYearView,
    AgendaResetView,
    AgendaViewDispatch,
    AgendaFilter,
    AgendaFilterByTag,
    AgendaFilterByRegexp,
    AgendaFilterByEffort,
    AgendaFilterByCategory,
    AgendaFilterByTopHeadline,
    AgendaFilterRemoveAll,
    AgendaRefile,
    AgendaKill,
    AgendaArchive,
    AgendaSchedule,
    AgendaDeadline,
    AgendaDatePrompt,
    AgendaPriorityUp,
    AgendaPriorityDown,
    AgendaSetPriority,
    AgendaSetTags,
    AgendaSetEffort,
    AgendaAddNote,
    AgendaShowEntry,
    AgendaRecenter,
    AgendaSaveAll,
    AgendaFollowMode,
    AgendaAppendView,
    AgendaDeleteOtherWindows,
    AgendaList,
    TodoList,
    TodoListSelect,
    TagsView,
    TagsTodoView,
    SearchView,
    SearchTodoView,
    StuckProjects,
    OrgIdNew,
    OrgIdGetCreate,
    OrgIdCopy,
    OrgIdGoto,
    SidebarToggle,
    InspectorToggle,
    Save,
    SaveAs,
    Undo,
    Redo,
    Abort,
    FocusToggle,
    NextBuffer,
    PrevBuffer,
    Capture,
    Refile,
    Archive,
    SelectAll,
    ExchangeMark,
    DeleteOtherWindows,
    DeleteWindow,
    OtherWindow,
    PrevWindow,
    SplitWindowBelow,
    SplitWindowRight,
    EnlargeWindow,
    ShrinkWindow,
    EnlargeWindowHorizontally,
    ShrinkWindowHorizontally,
    BalanceWindows,
    LineNumberMode,
    GlobalLineNumberMode,
    /// `M-x org-paper-show-init-example`: open a generated example
    /// settings buffer in a split (no keybinding, M-x only).
    ShowInitExample,
    /// The actions the contextual C-c sequences run, by caret
    /// context (C-c * recalculates the row in a table, toggles the
    /// heading on a plain line; C-c C-c / C-c * on a formula line
    /// apply that line). Deliberately not global bindings (the
    /// workspace intercepts them before the trie); these variants
    /// exist so which-key can name the command each sequence will
    /// actually run here. Dispatching them runs the same actions.
    TableRecalculate,
    CalcCurrentTblfm,
    ToggleHeading,
}

/// Emacs command name + short description (for M-x and which-key).
pub fn cmd_info(cmd: Cmd) -> (&'static str, &'static str) {
    match cmd {
        Cmd::OpenFile => ("find-file", "Open file"),
        Cmd::OpenDirectory => ("dired", "Open directory in Files"),
        Cmd::SwitchBuffer => ("switch-to-buffer", "Switch to buffer"),
        Cmd::KillBuffer => ("kill-buffer", "Kill buffer"),
        Cmd::Quit => ("kill-emacs", "Save buffers and exit"),
        Cmd::CommandPalette => ("execute-extended-command", "Execute command by name"),
        Cmd::CycleTodo => ("org-todo", "Cycle TODO state"),
        Cmd::ClockToggle => ("org-clock-in-out", "Clock in/out"),
        Cmd::InspectorScheduled => ("org-schedule", "Set SCHEDULED date"),
        Cmd::InspectorDeadline => ("org-deadline", "Set DEADLINE date"),
        Cmd::AgendaDispatch => ("org-agenda", "Open agenda dispatcher"),
        Cmd::AgendaQuit => ("org-agenda-quit", "Quit agenda panel"),
        Cmd::AgendaRedo => ("org-agenda-redo", "Rebuild agenda view"),
        Cmd::AgendaTodo => ("org-agenda-todo", "Change TODO state in agenda"),
        Cmd::AgendaClockIn => ("org-agenda-clock-in", "Clock in on agenda item"),
        Cmd::AgendaClockOut => ("org-agenda-clock-out", "Clock out in agenda"),
        Cmd::AgendaClockCancel => ("org-agenda-clock-cancel", "Cancel running clock"),
        Cmd::AgendaSearchForward => ("org-agenda-search-forward", "Search agenda forward"),
        Cmd::AgendaSearchBackward => ("org-agenda-search-backward", "Search agenda backward"),
        Cmd::AgendaLater => ("org-agenda-later", "Agenda span forward"),
        Cmd::AgendaEarlier => ("org-agenda-earlier", "Agenda span backward"),
        Cmd::AgendaGotoToday => ("org-agenda-goto-today", "Go to today in agenda"),
        Cmd::AgendaGotoDate => ("org-agenda-goto-date", "Go to date in agenda"),
        Cmd::AgendaDayView => ("org-agenda-day-view", "Day view"),
        Cmd::AgendaWeekView => ("org-agenda-week-view", "Week view"),
        Cmd::AgendaFortnightView => ("org-agenda-fortnight-view", "Fortnight view"),
        Cmd::AgendaMonthView => ("org-agenda-month-view", "Month view"),
        Cmd::AgendaYearView => ("org-agenda-year-view", "Year view"),
        Cmd::AgendaResetView => ("org-agenda-reset-view", "Reset agenda view span"),
        Cmd::AgendaViewDispatch => (
            "org-agenda-view-mode-dispatch",
            "Call one of the view mode commands",
        ),
        Cmd::AgendaFilter => ("org-agenda-filter", "Filter agenda items"),
        Cmd::AgendaFilterByTag => ("org-agenda-filter-by-tag", "Filter agenda by tag"),
        Cmd::AgendaFilterByRegexp => ("org-agenda-filter-by-regexp", "Filter agenda by regexp"),
        Cmd::AgendaFilterByEffort => ("org-agenda-filter-by-effort", "Filter agenda by effort"),
        Cmd::AgendaFilterByCategory => {
            ("org-agenda-filter-by-category", "Filter agenda by category")
        }
        Cmd::AgendaFilterByTopHeadline => (
            "org-agenda-filter-by-top-headline",
            "Filter agenda by top headline",
        ),
        Cmd::AgendaFilterRemoveAll => ("org-agenda-filter-remove-all", "Remove all agenda filters"),
        Cmd::AgendaRefile => ("org-agenda-refile", "Refile agenda item"),
        Cmd::AgendaKill => ("org-agenda-kill", "Kill agenda item subtree"),
        Cmd::AgendaArchive => ("org-agenda-archive", "Archive agenda item"),
        Cmd::AgendaSchedule => ("org-agenda-schedule", "Schedule agenda item"),
        Cmd::AgendaDeadline => ("org-agenda-deadline", "Set deadline on agenda item"),
        Cmd::AgendaDatePrompt => ("org-agenda-date-prompt", "Change timestamp of agenda item"),
        Cmd::AgendaPriorityUp => ("org-agenda-priority-up", "Raise priority in agenda"),
        Cmd::AgendaPriorityDown => ("org-agenda-priority-down", "Lower priority in agenda"),
        Cmd::AgendaSetPriority => ("org-agenda-priority", "Set priority in agenda"),
        Cmd::AgendaSetTags => ("org-agenda-set-tags", "Set tags in agenda"),
        Cmd::AgendaSetEffort => ("org-agenda-set-effort", "Set effort in agenda"),
        Cmd::AgendaAddNote => ("org-agenda-add-note", "Add note in agenda"),
        Cmd::AgendaShowEntry => ("org-agenda-show-and-scroll-up", "Show agenda entry"),
        Cmd::AgendaRecenter => ("org-agenda-recenter", "Show and recenter agenda entry"),
        Cmd::AgendaSaveAll => ("org-save-all-org-buffers", "Save all Org buffers"),
        Cmd::AgendaFollowMode => ("org-agenda-follow-mode", "Toggle agenda follow mode"),
        Cmd::AgendaAppendView => ("org-agenda-append-view", "Append agenda view"),
        Cmd::AgendaDeleteOtherWindows => (
            "org-agenda-delete-other-windows",
            "Delete other windows from agenda",
        ),
        Cmd::AgendaList => ("org-agenda-list", "Agenda view"),
        Cmd::TodoList => ("org-todo-list", "Global TODO list"),
        Cmd::TodoListSelect => ("org-todo-list-select", "TODO list by keyword"),
        Cmd::TagsView => ("org-tags-view", "Headlines matching tags"),
        Cmd::TagsTodoView => ("org-tags-todo-view", "TODO headlines matching tags"),
        Cmd::SearchView => ("org-search-view", "Search entries"),
        Cmd::SearchTodoView => ("org-search-todo-view", "Search TODO entries"),
        Cmd::StuckProjects => ("org-agenda-list-stuck-projects", "Stuck projects"),
        Cmd::OrgIdNew => ("org-id-new", "Create ID for entry"),
        Cmd::OrgIdGetCreate => ("org-id-get-create", "Create or return entry ID"),
        Cmd::OrgIdCopy => ("org-id-copy", "Copy entry ID to clipboard"),
        Cmd::OrgIdGoto => ("org-id-goto", "Go to entry by ID"),
        Cmd::SidebarToggle => ("toggle-sidebar", "Toggle sidebar"),
        Cmd::InspectorToggle => ("toggle-inspector", "Toggle inspector"),
        Cmd::Save => ("save-buffer", "Save buffer"),
        Cmd::SaveAs => ("write-file", "Save to file"),
        Cmd::Undo => ("undo", "Undo"),
        Cmd::Redo => ("undo-redo", "Redo"),
        Cmd::Abort => ("keyboard-quit", "Cancel / quit"),
        Cmd::FocusToggle => ("focus-mode", "Toggle focus mode"),
        Cmd::NextBuffer => ("next-buffer", "Switch to next buffer"),
        Cmd::PrevBuffer => ("previous-buffer", "Switch to previous buffer"),
        Cmd::Capture => ("org-capture", "Capture"),
        Cmd::Refile => ("org-refile", "Refile entry"),
        Cmd::Archive => ("org-archive-subtree", "Archive subtree"),
        Cmd::SelectAll => ("mark-whole-buffer", "Select whole buffer"),
        Cmd::ExchangeMark => ("exchange-point-and-mark", "Exchange point and mark"),
        Cmd::DeleteOtherWindows => ("delete-other-windows", "Enlarge focused window"),
        Cmd::DeleteWindow => ("delete-window", "Delete focused window"),
        Cmd::OtherWindow => ("other-window", "Focus other window"),
        Cmd::PrevWindow => ("previous-window", "Focus previous window"),
        Cmd::SplitWindowBelow => ("split-window-below", "Split window below"),
        Cmd::SplitWindowRight => ("split-window-right", "Split window right"),
        Cmd::EnlargeWindow => ("enlarge-window", "Enlarge window height"),
        Cmd::ShrinkWindow => ("shrink-window", "Shrink window height"),
        Cmd::EnlargeWindowHorizontally => ("enlarge-window-horizontally", "Enlarge window width"),
        Cmd::ShrinkWindowHorizontally => ("shrink-window-horizontally", "Shrink window width"),
        Cmd::BalanceWindows => ("balance-windows", "Balance window sizes"),
        Cmd::LineNumberMode => ("line-number-mode", "Toggle line numbers in current window"),
        Cmd::GlobalLineNumberMode => (
            "global-line-number-mode",
            "Toggle line numbers in all windows",
        ),
        Cmd::ShowInitExample => (
            "org-paper-show-init-example",
            "Show example settings (init.org) in a split",
        ),
        Cmd::TableRecalculate => ("org-table-recalculate", "Recalculate current row"),
        Cmd::CalcCurrentTblfm => ("org-table-calc-current-TBLFM", "Apply this #+TBLFM line"),
        Cmd::ToggleHeading => ("org-toggle-heading", "Toggle heading at point"),
    }
}

/// Build a chord from a raw keystroke without requiring modifiers
/// (pending-sequence second chords and repeat-mode last keys):
/// plain letters/digits, shifted symbols, and non-ASCII key names
/// all produce their canonical form.
pub fn raw_chord(ks: &gpui::Keystroke) -> Chord {
    let m = &ks.modifiers;
    let had_upper = ks
        .key
        .chars()
        .next()
        .map(|c| c.is_uppercase())
        .unwrap_or(false);
    let lower = ks.key.to_lowercase();
    // Non-ASCII key names (UA layout): consult the Option table via
    // key_char when Alt is held, mirroring normalize().
    let key_name = if m.alt && !lower.is_ascii() {
        ks.key_char
            .as_deref()
            .and_then(option_char_to_key)
            .map(|s| s.to_string())
            .unwrap_or(lower)
    } else {
        lower
    };
    let shift_in = m.shift || had_upper;
    let (key, shift) = canonical_key(&key_name, shift_in);
    Chord {
        ctrl: m.control,
        alt: m.alt,
        cmd: m.platform,
        shift: shift && shift_matters(&key),
        key,
    }
}

/// Whether a chord is the `*` key itself: the second chord of
/// `C-c *` (`org-ctrl-c-star`). The Ctrl belongs to the prefix
/// chord, so the `*` arrives bare (Shift+8) — a still-held Ctrl
/// is accepted too. `raw_chord` canonicalizes Shift+8 to `*`.
pub fn is_star_chord(c: &Chord) -> bool {
    !c.alt && !c.cmd && c.key == "*"
}

/// Display name for a canonical key in system-profile notation:
/// named keys are capitalized, single letters are uppercased.
fn display_key(key: &str) -> String {
    match key {
        "tab" => return "Tab".to_string(),
        "enter" | "return" => return "Enter".to_string(),
        "escape" => return "Esc".to_string(),
        "backspace" => return "Backspace".to_string(),
        "delete" => return "Delete".to_string(),
        "space" => return "Space".to_string(),
        "up" => return "Up".to_string(),
        "down" => return "Down".to_string(),
        "left" => return "Left".to_string(),
        "right" => return "Right".to_string(),
        "home" => return "Home".to_string(),
        "end" => return "End".to_string(),
        "pageup" => return "PageUp".to_string(),
        "pagedown" => return "PageDown".to_string(),
        _ => {}
    }
    if key.len() > 1 && key.starts_with('f') && key[1..].chars().all(|c| c.is_ascii_digit()) {
        return key.to_uppercase();
    }
    if key.len() == 1
        && key
            .chars()
            .next()
            .map(|c| c.is_ascii_alphabetic())
            .unwrap_or(false)
    {
        return key.to_uppercase();
    }
    key.to_string()
}

/// Whether shift is already implied by a shifted symbol key.
fn shifted_symbol(key: &str) -> bool {
    key.len() == 1
        && "<>?:{}|+_~!@#$%^&*()\"'`"
            .chars()
            .any(|ch| ch.to_string() == key)
}

/// Chord display for `profile`: Emacs notation (`C-x`, `M-f`,
/// `C-_`, `M-<`), macOS symbols (`⌘S`, `⇧⌘P`, `⌥←`-style with
/// named keys spelled out), or `Ctrl+Shift+P`-style elsewhere.
/// A chord carrying Cmd always renders in macOS notation.
pub fn chord_display_for(c: &Chord, profile: KeymapProfile) -> String {
    if profile == KeymapProfile::SystemMac || c.cmd {
        let mut s = String::new();
        if c.ctrl {
            s.push('⌃');
        }
        if c.alt {
            s.push('⌥');
        }
        if c.shift && !shifted_symbol(&c.key) {
            s.push('⇧');
        }
        if c.cmd {
            s.push('⌘');
        }
        s.push_str(&display_key(&c.key));
        return s;
    }
    if profile == KeymapProfile::SystemOther {
        let mut parts: Vec<&str> = Vec::new();
        if c.ctrl {
            parts.push("Ctrl");
        }
        if c.alt {
            parts.push("Alt");
        }
        if c.shift && !shifted_symbol(&c.key) {
            parts.push("Shift");
        }
        let key = display_key(&c.key);
        if parts.is_empty() {
            return key;
        }
        return format!("{}+{key}", parts.join("+"));
    }
    chord_display_emacs(c)
}

/// Emacs-style display of a chord (`C-x`, `M-f`, `C-_`, `M-<`).
#[allow(dead_code)]
pub fn chord_display(c: &Chord) -> String {
    chord_display_for(c, KeymapProfile::Emacs)
}

fn chord_display_emacs(c: &Chord) -> String {
    let mut s = String::new();
    if c.ctrl {
        s.push_str("C-");
    }
    if c.alt {
        s.push_str("M-");
    }
    // Shift is implied by shifted symbols (C-_, M-<) and by letter
    // case (M-O); only spell it out for other keys.
    let shifted_symbol = c.key.len() == 1
        && "<>?:{}|+_~!@#$%^&*()\"'`"
            .chars()
            .any(|ch| ch.to_string() == c.key);
    if c.shift && !shifted_symbol {
        let is_letter = c.key.len() == 1
            && c.key
                .chars()
                .next()
                .map(|ch| ch.is_ascii_lowercase())
                .unwrap_or(false);
        if is_letter {
            s.push_str(&c.key.to_uppercase());
            return s;
        }
        s.push_str("S-");
    }
    s.push_str(&c.key);
    s
}

pub fn emacs_bindings() -> Vec<(Vec<Chord>, Cmd)> {
    use Chord as C;
    vec![
        (vec![C::ctrl("x"), C::ctrl("f")], Cmd::OpenFile),
        (vec![C::ctrl("x"), C::new("d")], Cmd::OpenDirectory),
        (vec![C::ctrl("x"), C::new("b")], Cmd::SwitchBuffer),
        (vec![C::ctrl("x"), C::new("k")], Cmd::KillBuffer),
        (vec![C::ctrl("x"), C::ctrl("c")], Cmd::Quit),
        (vec![C::ctrl("x"), C::new("u")], Cmd::Undo),
        (vec![C::alt("x")], Cmd::CommandPalette),
        (vec![C::ctrl("c"), C::ctrl("t")], Cmd::CycleTodo),
        (vec![C::ctrl("c"), C::ctrl("s")], Cmd::InspectorScheduled),
        (vec![C::ctrl("c"), C::ctrl("d")], Cmd::InspectorDeadline),
        (
            vec![C::ctrl("c"), C::ctrl("x"), C::ctrl("i")],
            Cmd::ClockToggle,
        ),
        // No global C-c C-c: that chord is the contextual
        // org-ctrl-c-ctrl-c, intercepted in the workspace before
        // the trie (its meaning depends on the caret). Capture
        // keeps its UI button and M-x org-capture, no keybinding.
        (vec![C::ctrl("c"), C::ctrl("w")], Cmd::Refile),
        (vec![C::ctrl("c"), C::ctrl("f")], Cmd::FocusToggle),
        (vec![C::ctrl("s")], Cmd::Save),
        (vec![C::ctrl("/")], Cmd::Undo),
        // C-_ is Ctrl+Shift+- (canonical key "_" with shift).
        (vec![C::ctrl_shift("_")], Cmd::Undo),
        (vec![C::ctrl_alt_shift("_")], Cmd::Redo),
        // C-? is Ctrl+Shift+/ (canonical key "?" with shift).
        (vec![C::ctrl_shift("?")], Cmd::Redo),
        (vec![C::ctrl("g")], Cmd::Abort),
        // Emacs: C-x <right>/<left> cycle buffers (bound with the
        // window commands below).
        (vec![C::ctrl("x"), C::ctrl("s")], Cmd::Save),
        (vec![C::ctrl("x"), C::ctrl("w")], Cmd::SaveAs),
        (vec![C::ctrl("x"), C::new("h")], Cmd::SelectAll),
        (vec![C::ctrl("x"), C::ctrl("x")], Cmd::ExchangeMark),
        (vec![C::ctrl("x"), C::new("1")], Cmd::DeleteOtherWindows),
        (vec![C::ctrl("x"), C::new("0")], Cmd::DeleteWindow),
        (vec![C::ctrl("x"), C::new("o")], Cmd::OtherWindow),
        (vec![C::ctrl("x"), C::shift("o")], Cmd::PrevWindow),
        (vec![C::alt("o")], Cmd::OtherWindow),
        (
            vec![Chord {
                ctrl: false,
                alt: true,
                cmd: false,
                shift: true,
                key: "o".to_string(),
            }],
            Cmd::PrevWindow,
        ),
        (vec![C::ctrl("x"), C::new("2")], Cmd::SplitWindowBelow),
        (vec![C::ctrl("x"), C::new("3")], Cmd::SplitWindowRight),
        (vec![C::ctrl("x"), C::new("up")], Cmd::EnlargeWindow),
        (vec![C::ctrl("x"), C::new("down")], Cmd::ShrinkWindow),
        (vec![C::ctrl("x"), C::new("right")], Cmd::NextBuffer),
        (vec![C::ctrl("x"), C::new("left")], Cmd::PrevBuffer),
        (vec![C::ctrl("x"), C::shift("^")], Cmd::EnlargeWindow),
        (vec![C::ctrl("x"), C::new("-")], Cmd::ShrinkWindow),
        // Emacs window.el: "}" enlarges, "{" shrinks (counter-intuitive
        // but canonical); "v" is an additional shrink key.
        (
            vec![C::ctrl("x"), C::shift("}")],
            Cmd::EnlargeWindowHorizontally,
        ),
        (
            vec![C::ctrl("x"), C::shift("{")],
            Cmd::ShrinkWindowHorizontally,
        ),
        (vec![C::ctrl("x"), C::new("v")], Cmd::ShrinkWindow),
        (vec![C::ctrl("x"), C::shift("+")], Cmd::BalanceWindows),
        // Agenda/sidebar/inspector keys for Keymap::new(); the
        // workspace builds via new_with_keys, which binds these
        // only when explicitly set in config.
        (vec![C::ctrl("c"), C::new("a")], Cmd::AgendaDispatch),
        (vec![C::ctrl("c"), C::new("s")], Cmd::SidebarToggle),
        (vec![C::ctrl("c"), C::new("i")], Cmd::InspectorToggle),
    ]
}

/// Bindings for the `system` profile on one platform family.
/// `P` is Cmd on macOS and Ctrl elsewhere; window/buffer cycling
/// keeps Ctrl+Tab on both. Commands without a system chord (cycle
/// TODO via Shift+arrows on a heading, schedule/deadline/clock/
/// refile/archive, window resize, ...) deliberately have no entry:
/// they stay reachable from the command palette and the UI. The
/// full table lives in `docs/keybindings.org`.
pub fn system_bindings(profile: KeymapProfile) -> Vec<(Vec<Chord>, Cmd)> {
    use Chord as C;
    let mac = profile.is_system_mac();
    // Primary-modifier chord constructors for this platform.
    let p = |key: &str| {
        if mac { C::cmd(key) } else { C::ctrl(key) }
    };
    let p_shift = |key: &str| {
        if mac {
            C::cmd_shift(key)
        } else {
            C::ctrl_shift(key)
        }
    };
    let p_alt = |key: &str| {
        if mac {
            C::cmd_alt(key)
        } else {
            C::ctrl_alt(key)
        }
    };
    let mut out: Vec<(Vec<Chord>, Cmd)> = vec![
        (vec![p("o")], Cmd::OpenFile),
        (vec![p_shift("o")], Cmd::OpenDirectory),
        (vec![p("p")], Cmd::SwitchBuffer),
        (vec![p_shift("p")], Cmd::CommandPalette),
        (vec![p("s")], Cmd::Save),
        (vec![p_shift("s")], Cmd::SaveAs),
        (vec![p("q")], Cmd::Quit),
        (vec![p("z")], Cmd::Undo),
        (vec![p_shift("z")], Cmd::Redo),
        // Select-all also rides the editor clipboard handling in
        // the workspace (primary+A); binding it here makes the
        // palette show the key and covers non-editor surfaces.
        (vec![p("a")], Cmd::SelectAll),
        (vec![p("w")], Cmd::DeleteWindow),
        (vec![C::ctrl("tab")], Cmd::NextBuffer),
        (
            vec![Chord {
                ctrl: true,
                alt: false,
                cmd: false,
                shift: true,
                key: "tab".to_string(),
            }],
            Cmd::PrevBuffer,
        ),
        (vec![p_alt("right")], Cmd::OtherWindow),
        (vec![p_alt("left")], Cmd::PrevWindow),
        (vec![p("\\")], Cmd::SplitWindowRight),
        // Canonical form only: canonical_key collapses every report
        // of Shift+Backslash (`|` with shift dropped on Linux,
        // `\`+shift elsewhere) to `|` with shift.
        (vec![p_shift("|")], Cmd::SplitWindowBelow),
    ];
    if !mac {
        // F11 toggles focus mode outside macOS (no chord on macOS).
        out.push((vec![C::new("f11")], Cmd::FocusToggle));
        // Ctrl+Y is the traditional redo on Linux/Windows.
        out.push((vec![C::ctrl("y")], Cmd::Redo));
    }
    out
}

/// All trie bindings for a profile.
pub fn bindings_for_profile(profile: KeymapProfile) -> Vec<(Vec<Chord>, Cmd)> {
    match profile {
        KeymapProfile::Emacs => emacs_bindings(),
        other => system_bindings(other),
    }
}

/// Parse a key-sequence string from config into chords. Emacs
/// notation ("C-c a", "M-x", "C-x C-f") and system notation
/// ("Cmd-S", "Ctrl-Shift-P", "Primary-Q") are both accepted;
/// `Primary-` resolves to Cmd on macOS and Ctrl elsewhere.
/// Returns None on malformed/empty input.
pub fn parse_key_seq(s: &str) -> Option<Vec<Chord>> {
    if s.trim().is_empty() {
        return None;
    }
    fn strip_ci<'a>(rest: &'a str, prefix: &str) -> Option<&'a str> {
        if rest.len() >= prefix.len() && rest[..prefix.len()].eq_ignore_ascii_case(prefix) {
            Some(&rest[prefix.len()..])
        } else {
            None
        }
    }
    let mut out = Vec::new();
    for tok in s.split_whitespace() {
        let (mut ctrl, mut alt, mut cmd, mut shift) = (false, false, false, false);
        // Long-form prefixes (`Cmd-`, `Ctrl-`, ...) spell the key
        // name in upper case (`Cmd-S`); that is not a shifted key.
        // Short Emacs forms keep the convention (`M-O` is shifted).
        let mut long_form = false;
        let mut rest = tok;
        loop {
            if let Some(r) = strip_ci(rest, "Primary-") {
                if cfg!(target_os = "macos") {
                    cmd = true;
                } else {
                    ctrl = true;
                }
                long_form = true;
                rest = r;
            } else if let Some(r) = strip_ci(rest, "Cmd-").or_else(|| strip_ci(rest, "Super-")) {
                cmd = true;
                long_form = true;
                rest = r;
            } else if let Some(r) = strip_ci(rest, "Ctrl-") {
                ctrl = true;
                long_form = true;
                rest = r;
            } else if let Some(r) = strip_ci(rest, "C-") {
                ctrl = true;
                rest = r;
            } else if let Some(r) = strip_ci(rest, "Alt-") {
                alt = true;
                long_form = true;
                rest = r;
            } else if let Some(r) = strip_ci(rest, "M-") {
                alt = true;
                rest = r;
            } else if let Some(r) = strip_ci(rest, "Shift-") {
                shift = true;
                long_form = true;
                rest = r;
            } else if let Some(r) = strip_ci(rest, "S-") {
                shift = true;
                rest = r;
            } else {
                break;
            }
        }
        if rest.is_empty() {
            return None;
        }
        let had_upper = rest
            .chars()
            .next()
            .map(|c| c.is_uppercase())
            .unwrap_or(false);
        let key_l = rest.to_lowercase();
        let key = if key_l == "spc" || key_l == "space" {
            "space".to_string()
        } else {
            key_l
        };
        let (key, shift) = canonical_key(&key, shift || (had_upper && !long_form));
        out.push(Chord {
            ctrl,
            alt,
            cmd,
            shift: shift && shift_matters(&key),
            key,
        });
    }
    Some(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOutcome {
    Unhandled,
    Pending,
    Command(Cmd),
}

pub struct Keymap {
    bindings: HashMap<Vec<Chord>, Cmd>,
    prefixes: HashMap<Vec<Chord>, ()>,
    pending: Vec<Chord>,
    profile: KeymapProfile,
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap::new()
    }
}

impl Keymap {
    pub fn new() -> Keymap {
        Keymap::build(emacs_bindings(), KeymapProfile::Emacs)
    }

    pub fn profile(&self) -> KeymapProfile {
        self.profile
    }

    /// Emacs profile plus sidebar/inspector/agenda toggle sequences
    /// from config — bound *only* when the user set them explicitly
    /// in `init.org` (`sidebar_key` / `inspector_key` /
    /// `agenda_key`). With no explicit setting there is no
    /// keybinding at all (the toggles remain available from the
    /// modeline and the command palette).
    pub fn new_with_keys(
        agenda_seq: Option<Vec<Chord>>,
        sidebar_seq: Option<Vec<Chord>>,
        inspector_seq: Option<Vec<Chord>>,
    ) -> Keymap {
        Keymap::new_for_profile(KeymapProfile::Emacs, agenda_seq, sidebar_seq, inspector_seq)
    }

    /// Keymap for `profile`, plus the opt-in toggle sequences (same
    /// rule as [`Keymap::new_with_keys`]).
    pub fn new_for_profile(
        profile: KeymapProfile,
        agenda_seq: Option<Vec<Chord>>,
        sidebar_seq: Option<Vec<Chord>>,
        inspector_seq: Option<Vec<Chord>>,
    ) -> Keymap {
        let mut bindings: Vec<(Vec<Chord>, Cmd)> = bindings_for_profile(profile)
            .into_iter()
            .filter(|(_, cmd)| {
                !matches!(
                    cmd,
                    Cmd::AgendaDispatch | Cmd::SidebarToggle | Cmd::InspectorToggle
                )
            })
            .collect();
        if let Some(seq) = agenda_seq {
            bindings.push((seq, Cmd::AgendaDispatch));
        }
        if let Some(seq) = sidebar_seq {
            bindings.push((seq, Cmd::SidebarToggle));
        }
        if let Some(seq) = inspector_seq {
            bindings.push((seq, Cmd::InspectorToggle));
        }
        Keymap::build(bindings, profile)
    }

    fn build(all: Vec<(Vec<Chord>, Cmd)>, profile: KeymapProfile) -> Keymap {
        let mut bindings = HashMap::new();
        let mut prefixes = HashMap::new();
        for (seq, cmd) in all {
            for i in 1..seq.len() {
                prefixes.insert(seq[..i].to_vec(), ());
            }
            bindings.insert(seq, cmd);
        }
        Keymap {
            bindings,
            prefixes,
            pending: Vec::new(),
            profile,
        }
    }

    pub fn reset(&mut self) {
        self.pending.clear();
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn bindings_list(&self) -> Vec<(Vec<Chord>, Cmd)> {
        let mut out: Vec<(Vec<Chord>, Cmd)> = self
            .bindings
            .iter()
            .map(|(seq, cmd)| (seq.clone(), *cmd))
            .collect();
        let profile = self.profile;
        out.sort_by_key(|(seq, _)| {
            seq.iter()
                .map(|c| chord_display_for(c, profile))
                .collect::<Vec<_>>()
                .join(" ")
        });
        out
    }

    pub fn pending_chords(&self) -> Vec<Chord> {
        self.pending.clone()
    }

    /// Bindings whose sequence starts with `prefix` (for which-key).
    /// Contextual sequences (C-c C-c / C-c *) are not trie bindings;
    /// the workspace layer adds them from the caret context.
    pub fn completions(&self, prefix: &[Chord]) -> Vec<(Vec<Chord>, Cmd)> {
        let mut out: Vec<(Vec<Chord>, Cmd)> = Vec::new();
        for (seq, cmd) in self.bindings.iter() {
            if seq.len() > prefix.len() && seq[..prefix.len()] == *prefix {
                out.push((seq.clone(), *cmd));
            }
        }
        let profile = self.profile;
        out.sort_by_key(|(seq, _)| {
            seq.iter()
                .map(|c| chord_display_for(c, profile))
                .collect::<Vec<_>>()
                .join(" ")
        });
        out
    }

    pub fn feed(&mut self, chord: Chord) -> KeyOutcome {
        self.pending.push(chord.clone());
        if let Some(cmd) = self.bindings.get(&self.pending) {
            let cmd = *cmd;
            self.pending.clear();
            return KeyOutcome::Command(cmd);
        }
        if self.prefixes.contains_key(&self.pending) {
            return KeyOutcome::Pending;
        }
        // Undefined sequence: reset and retry with just this chord.
        self.pending.clear();
        self.pending.push(chord);
        if let Some(cmd) = self.bindings.get(&self.pending) {
            let cmd = *cmd;
            self.pending.clear();
            return KeyOutcome::Command(cmd);
        }
        if self.prefixes.contains_key(&self.pending) {
            return KeyOutcome::Pending;
        }
        self.pending.clear();
        KeyOutcome::Unhandled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trie_sequences() {
        let mut km = Keymap::new();
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(
            km.feed(Chord::ctrl("f")),
            KeyOutcome::Command(Cmd::OpenFile)
        );
        // C-x d is dired (open directory), a sibling of find-file.
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(
            km.feed(Chord::new("d")),
            KeyOutcome::Command(Cmd::OpenDirectory)
        );
        assert_eq!(cmd_info(Cmd::OpenDirectory).0, "dired");
        // C-? (Ctrl+Shift+/) redoes, in canonical shifted form.
        assert_eq!(
            km.feed(Chord::ctrl_shift("?")),
            KeyOutcome::Command(Cmd::Redo)
        );
        assert_eq!(
            km.feed(Chord::alt("x")),
            KeyOutcome::Command(Cmd::CommandPalette)
        );
        assert_eq!(km.feed(Chord::ctrl("c")), KeyOutcome::Pending);
        assert_eq!(
            km.feed(Chord::ctrl("t")),
            KeyOutcome::Command(Cmd::CycleTodo)
        );
        // Clock: C-c C-x C-i
        assert_eq!(km.feed(Chord::ctrl("c")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(
            km.feed(Chord::ctrl("i")),
            KeyOutcome::Command(Cmd::ClockToggle)
        );
        // Unknown chord unhandled.
        assert_eq!(km.feed(Chord::ctrl("z")), KeyOutcome::Unhandled);
    }

    #[test]
    fn buffer_cycling_on_c_x_arrows_not_n_p() {
        // Emacs binds next/previous-buffer to C-x <right>/<left>;
        // C-x n/p must not cycle buffers.
        let mut km = Keymap::new();
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(
            km.feed(Chord::new("right")),
            KeyOutcome::Command(Cmd::NextBuffer)
        );
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(
            km.feed(Chord::new("left")),
            KeyOutcome::Command(Cmd::PrevBuffer)
        );
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::new("n")), KeyOutcome::Unhandled);
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::new("p")), KeyOutcome::Unhandled);
    }

    #[test]
    fn toggle_keys_bound_only_when_explicit() {
        // No explicit config: C-c a/s/i must not toggle anything.
        let mut km = Keymap::new_with_keys(None, None, None);
        assert_eq!(km.feed(Chord::ctrl("c")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::new("s")), KeyOutcome::Unhandled);
        // Explicit sidebar key binds; the others stay unbound.
        let mut km = Keymap::new_with_keys(None, parse_key_seq("C-c s"), None);
        assert_eq!(km.feed(Chord::ctrl("c")), KeyOutcome::Pending);
        assert_eq!(
            km.feed(Chord::new("s")),
            KeyOutcome::Command(Cmd::SidebarToggle)
        );
        assert_eq!(km.feed(Chord::ctrl("c")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::new("a")), KeyOutcome::Unhandled);
    }

    #[test]
    fn completions_exclude_contextual_c_c_sequences() {
        // C-c C-c / C-c * are contextual intercepts, not trie
        // bindings: the keymap's own completions (and feed) must
        // not produce them; the workspace adds them per context.
        let km = Keymap::new();
        let comps = km.completions(&[Chord::ctrl("c")]);
        assert!(comps.iter().all(|(_, c)| !matches!(
            c,
            Cmd::TableRecalculate | Cmd::CalcCurrentTblfm | Cmd::ToggleHeading
        )));
        // The star chord still displays as bare `*`.
        assert_eq!(
            chord_display(&Chord {
                ctrl: false,
                alt: false,
                cmd: false,
                shift: true,
                key: "*".into(),
            }),
            "*"
        );
        assert_eq!(chord_display(&Chord::ctrl("c")), "C-c");
    }

    #[test]
    fn canonical_shift_pairs() {
        // Ctrl+Shift+- (C-_), bare _, and Ctrl+_ all canonicalize alike.
        assert_eq!(canonical_key("-", true), ("_".to_string(), true));
        assert_eq!(canonical_key("_", false), ("_".to_string(), true));
        assert_eq!(canonical_key("=", true), ("+".to_string(), true));
        assert_eq!(canonical_key("-", false), ("-".to_string(), false));
        assert_eq!(canonical_key("6", true), ("^".to_string(), true));
        // Shift+Backslash is the same pair on every report: `|` with
        // shift dropped (GPUI/Linux) and `\` with shift all mean the
        // shifted symbol; bare `\` stays unshifted.
        assert_eq!(canonical_key("\\", true), ("|".to_string(), true));
        assert_eq!(canonical_key("|", false), ("|".to_string(), true));
        assert_eq!(canonical_key("\\", false), ("\\".to_string(), false));
        // Display forms.
        assert_eq!(chord_display(&Chord::ctrl_shift("_")), "C-_");
        assert_eq!(
            chord_display(&Chord {
                ctrl: false,
                alt: true,
                cmd: false,
                shift: true,
                key: "o".into()
            }),
            "M-O"
        );
        assert_eq!(chord_display(&Chord::ctrl("x")), "C-x");
    }

    #[test]
    fn raw_chord_ctrl_star() {
        use gpui::{Keystroke, Modifiers};
        // C-c * (org-ctrl-c-star): the second chord is the bare `*`
        // key (Shift+8, prefix Ctrl already released), as `*` or as
        // `8` depending on what GPUI reports. A still-held Ctrl
        // matches too.
        let star = Keystroke {
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
            key: "*".to_string(),
            key_char: None,
        };
        let raw = raw_chord(&star);
        assert_eq!(
            raw,
            Chord {
                ctrl: false,
                alt: false,
                cmd: false,
                shift: true,
                key: "*".into(),
            }
        );
        assert!(is_star_chord(&raw));
        let eight = Keystroke {
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
            key: "8".to_string(),
            key_char: Some("*".into()),
        };
        assert!(is_star_chord(&raw_chord(&eight)));
        let ctrl_eight = Keystroke {
            modifiers: Modifiers {
                control: true,
                shift: true,
                ..Default::default()
            },
            key: "8".to_string(),
            key_char: None,
        };
        let raw = raw_chord(&ctrl_eight);
        assert_eq!(raw.key, "*");
        assert!(is_star_chord(&raw));
        // A bare `8` (no Shift) after C-c is not the star chord.
        assert!(!is_star_chord(&raw_chord(&Keystroke {
            modifiers: Modifiers::default(),
            key: "8".to_string(),
            key_char: None,
        })));
    }

    #[test]
    fn normalize_option_and_shift() {
        use gpui::{Keystroke, Modifiers};
        let ua_y = Keystroke {
            modifiers: Modifiers::default(),
            key: "н".to_string(),
            key_char: Some("¥".to_string()),
        };
        assert_eq!(normalize(&ua_y), Some(Chord::alt("y")));
        // Ctrl+Shift+- arrives as key "-" with shift, or "_" without.
        let c_underscore = Keystroke {
            modifiers: Modifiers {
                control: true,
                shift: true,
                ..Default::default()
            },
            key: "-".to_string(),
            key_char: None,
        };
        assert_eq!(normalize(&c_underscore), Some(Chord::ctrl_shift("_")));
        let c_minus = Keystroke {
            modifiers: Modifiers {
                control: true,
                ..Default::default()
            },
            key: "-".to_string(),
            key_char: None,
        };
        assert_eq!(normalize(&c_minus), Some(Chord::ctrl("-")));
        // M-O keeps shift; M-o does not.
        let m_shift_o = Keystroke {
            modifiers: Modifiers {
                alt: true,
                shift: true,
                ..Default::default()
            },
            key: "O".to_string(),
            key_char: None,
        };
        let m_o = normalize(&m_shift_o).unwrap();
        assert!(m_o.alt && m_o.shift && m_o.key == "o");
        // Cmd keys are not claimed by the Emacs profile.
        let cmd_s = Keystroke {
            modifiers: Modifiers {
                platform: true,
                ..Default::default()
            },
            key: "s".to_string(),
            key_char: None,
        };
        assert_eq!(normalize(&cmd_s), None);
    }

    #[test]
    fn system_profiles_bindings_and_display() {
        // macOS: Cmd is primary, Ctrl+Tab still cycles buffers,
        // focus mode has no chord.
        let mut mac = Keymap::new_for_profile(KeymapProfile::SystemMac, None, None, None);
        assert_eq!(mac.feed(Chord::cmd("s")), KeyOutcome::Command(Cmd::Save));
        assert_eq!(
            mac.feed(Chord::cmd_shift("p")),
            KeyOutcome::Command(Cmd::CommandPalette)
        );
        assert_eq!(
            mac.feed(Chord::cmd("w")),
            KeyOutcome::Command(Cmd::DeleteWindow)
        );
        assert_eq!(
            mac.feed(Chord::ctrl("tab")),
            KeyOutcome::Command(Cmd::NextBuffer)
        );
        assert_eq!(
            mac.feed(Chord {
                ctrl: true,
                alt: false,
                cmd: false,
                shift: true,
                key: "tab".into(),
            }),
            KeyOutcome::Command(Cmd::PrevBuffer)
        );
        assert_eq!(
            mac.feed(Chord::cmd_alt("right")),
            KeyOutcome::Command(Cmd::OtherWindow)
        );
        assert!(
            !system_bindings(KeymapProfile::SystemMac)
                .iter()
                .any(|(_, c)| *c == Cmd::FocusToggle),
            "macOS system profile has no focus-mode chord (F11 is other platforms)"
        );
        // Other platforms: Ctrl is primary, F11 toggles focus mode,
        // Ctrl+Y redoes, and Super is never claimed.
        let mut other = Keymap::new_for_profile(KeymapProfile::SystemOther, None, None, None);
        assert_eq!(other.feed(Chord::ctrl("s")), KeyOutcome::Command(Cmd::Save));
        assert_eq!(
            other.feed(Chord::new("f11")),
            KeyOutcome::Command(Cmd::FocusToggle)
        );
        assert_eq!(other.feed(Chord::ctrl("y")), KeyOutcome::Command(Cmd::Redo));
        // Display forms.
        assert_eq!(
            chord_display_for(&Chord::cmd("s"), KeymapProfile::SystemMac),
            "⌘S"
        );
        assert_eq!(
            chord_display_for(&Chord::cmd_shift("p"), KeymapProfile::SystemMac),
            "⇧⌘P"
        );
        assert_eq!(
            chord_display_for(&Chord::ctrl_shift("p"), KeymapProfile::SystemOther),
            "Ctrl+Shift+P"
        );
        assert_eq!(
            chord_display_for(&Chord::ctrl("tab"), KeymapProfile::SystemOther),
            "Ctrl+Tab"
        );
        assert!(KeymapProfile::from_config("system").is_system());
        assert_eq!(KeymapProfile::from_config("bogus"), KeymapProfile::Emacs);
    }

    #[test]
    fn system_normalize_and_parse() {
        use gpui::{Keystroke, Modifiers};
        let cmd_s = Keystroke {
            modifiers: Modifiers {
                platform: true,
                ..Default::default()
            },
            key: "s".to_string(),
            key_char: None,
        };
        assert_eq!(
            normalize_for(&cmd_s, KeymapProfile::SystemMac),
            Some(Chord::cmd("s"))
        );
        // The Emacs profile still does not claim Cmd.
        assert_eq!(normalize_for(&cmd_s, KeymapProfile::Emacs), None);
        // Bare Option-char translation is Emacs-only: in the system
        // profile the same keystroke is plain text (no chord).
        let ua_y = Keystroke {
            modifiers: Modifiers::default(),
            key: "н".to_string(),
            key_char: Some("¥".to_string()),
        };
        assert_eq!(normalize_for(&ua_y, KeymapProfile::SystemMac), None);
        // Ctrl+Shift+Tab keeps its shift (named key).
        let ctrl_shift_tab = Keystroke {
            modifiers: Modifiers {
                control: true,
                shift: true,
                ..Default::default()
            },
            key: "tab".to_string(),
            key_char: None,
        };
        let chord = normalize_for(&ctrl_shift_tab, KeymapProfile::SystemOther).unwrap();
        assert!(chord.ctrl && chord.shift && chord.key == "tab");
        // Config parsing: system notation and Primary-.
        assert_eq!(parse_key_seq("Cmd-S"), Some(vec![Chord::cmd("s")]));
        assert_eq!(
            parse_key_seq("Ctrl-Shift-P"),
            Some(vec![Chord::ctrl_shift("p")])
        );
        let primary = parse_key_seq("Primary-Q").unwrap();
        assert_eq!(primary.len(), 1);
        assert!(primary[0].cmd || primary[0].ctrl);
        assert_eq!(primary[0].key, "q");
    }

    #[test]
    fn system_split_window_backslash_chords() {
        use gpui::{Keystroke, Modifiers};
        // GPUI on Linux drops shift for single-char symbol keys, so
        // Ctrl+Shift+Backslash arrives as `|` with no shift flag.
        let linux_shifted = Keystroke {
            modifiers: Modifiers {
                control: true,
                ..Default::default()
            },
            key: "|".to_string(),
            key_char: Some("|".to_string()),
        };
        assert_eq!(
            normalize_for(&linux_shifted, KeymapProfile::SystemOther),
            Some(Chord::ctrl_shift("|"))
        );
        // Other reports keep shift and name the unshifted key.
        let shifted_backslash = Keystroke {
            modifiers: Modifiers {
                control: true,
                shift: true,
                ..Default::default()
            },
            key: "\\".to_string(),
            key_char: Some("|".to_string()),
        };
        assert_eq!(
            normalize_for(&shifted_backslash, KeymapProfile::SystemOther),
            Some(Chord::ctrl_shift("|"))
        );
        let mac_shifted = Keystroke {
            modifiers: Modifiers {
                platform: true,
                shift: true,
                ..Default::default()
            },
            key: "\\".to_string(),
            key_char: Some("|".to_string()),
        };
        assert_eq!(
            normalize_for(&mac_shifted, KeymapProfile::SystemMac),
            Some(Chord::cmd_shift("|"))
        );
        // Bare Ctrl+Backslash stays unshifted (split right).
        let plain_backslash = Keystroke {
            modifiers: Modifiers {
                control: true,
                ..Default::default()
            },
            key: "\\".to_string(),
            key_char: Some("\\".to_string()),
        };
        assert_eq!(
            normalize_for(&plain_backslash, KeymapProfile::SystemOther),
            Some(Chord::ctrl("\\"))
        );
        // The normalized chords drive split-below / split-right.
        let mut other = Keymap::new_for_profile(KeymapProfile::SystemOther, None, None, None);
        assert_eq!(
            other.feed(Chord::ctrl_shift("|")),
            KeyOutcome::Command(Cmd::SplitWindowBelow)
        );
        assert_eq!(
            other.feed(Chord::ctrl("\\")),
            KeyOutcome::Command(Cmd::SplitWindowRight)
        );
        let mut mac = Keymap::new_for_profile(KeymapProfile::SystemMac, None, None, None);
        assert_eq!(
            mac.feed(Chord::cmd_shift("|")),
            KeyOutcome::Command(Cmd::SplitWindowBelow)
        );
        assert_eq!(
            mac.feed(Chord::cmd("\\")),
            KeyOutcome::Command(Cmd::SplitWindowRight)
        );
    }

    #[test]
    fn option_char_map() {
        assert_eq!(option_char_to_key("√"), Some("x"));
        assert_eq!(option_char_to_key("≈"), Some("x"));
        assert_eq!(option_char_to_key("ß"), Some("s"));
    }
}
