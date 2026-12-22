//! Emacs keymap engine (v1 profile): normalized chords + a prefix trie.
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
//!    treated as Meta+X — only consulted by the interceptor before
//!    it can be inserted into the document.
//!
//! The Emacs profile does not claim Cmd (platform) keys at all —
//! C-x C-s is Save, Cmd+S belongs to a future "system" profile.
//! Linux/Wayland delivers clean keysyms, so path 1 covers it.

use std::collections::HashMap;

use gpui::Keystroke;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
}

impl Chord {
    pub fn new(key: &str) -> Chord {
        Chord {
            ctrl: false,
            alt: false,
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

    pub fn ctrl_shift(key: &str) -> Chord {
        Chord {
            ctrl: true,
            shift: true,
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
/// Returns `None` for pure modifier presses and unbound-shape keys the
/// profile does not want to claim (plain typing goes to IME instead).
pub fn normalize(ks: &Keystroke) -> Option<Chord> {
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
    if matches!(ks.key.as_str(), "shift" | "ctrl" | "alt" | "cmd" | "fn") {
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
    // typing still reaches the document.
    if !m.alt && !m.control && !m.platform {
        if let Some(kc) = &ks.key_char {
            if let Some(letter) = option_char_to_key(kc) {
                if kc != &key {
                    return Some(Chord::alt(letter));
                }
            }
        }
    }
    // The Emacs profile does not claim Cmd (platform) keys: Cmd+S is
    // not Save here (C-x C-s is); a future "system" profile can map
    // them in its own layer.
    let ctrl = m.control;
    let alt = m.alt;
    if !ctrl && !alt {
        return None;
    }
    let (key, shift) = canonical_key(&key, m.shift);
    Some(Chord {
        ctrl,
        alt,
        // Shift matters for letters too (M-o vs M-O); digits collapse
        // to their shifted symbols via canonical_key above.
        shift: shift
            && key.len() == 1
            && key
                .chars()
                .next()
                .map(|c| !c.is_ascii_digit())
                .unwrap_or(false),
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
    AgendaToggle,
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
        Cmd::AgendaToggle => ("org-agenda", "Toggle agenda view"),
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
        shift: shift
            && key.len() == 1
            && key
                .chars()
                .next()
                .map(|c| !c.is_ascii_digit())
                .unwrap_or(false),
        key,
    }
}

/// Whether a chord is the `*` key itself: the second chord of
/// `C-c *` (`org-ctrl-c-star`). The Ctrl belongs to the prefix
/// chord, so the `*` arrives bare (Shift+8) — a still-held Ctrl
/// is accepted too. `raw_chord` canonicalizes Shift+8 to `*`.
pub fn is_star_chord(c: &Chord) -> bool {
    !c.alt && c.key == "*"
}

/// Emacs-style display of a chord (`C-x`, `M-f`, `C-_`, `M-<`).
pub fn chord_display(c: &Chord) -> String {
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
        (vec![C::ctrl("c"), C::ctrl("r")], Cmd::Refile),
        (vec![C::ctrl("c"), C::ctrl("f")], Cmd::FocusToggle),
        (vec![C::ctrl("s")], Cmd::Save),
        (vec![C::ctrl("/")], Cmd::Undo),
        // C-_ is Ctrl+Shift+- (canonical key "_" with shift).
        (vec![C::ctrl_shift("_")], Cmd::Undo),
        (vec![C::ctrl_alt_shift("_")], Cmd::Redo),
        (vec![C::ctrl("?")], Cmd::Redo),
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
        (vec![C::ctrl("c"), C::new("a")], Cmd::AgendaToggle),
        (vec![C::ctrl("c"), C::new("s")], Cmd::SidebarToggle),
        (vec![C::ctrl("c"), C::new("i")], Cmd::InspectorToggle),
    ]
}

/// Parse a key-sequence string from config ("C-c a", "M-x", "C-x C-f")
/// into chords. Returns None on malformed/empty input.
pub fn parse_key_seq(s: &str) -> Option<Vec<Chord>> {
    if s.trim().is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for tok in s.split_whitespace() {
        let (mut ctrl, mut alt, mut shift) = (false, false, false);
        let mut rest = tok;
        loop {
            if let Some(r) = rest.strip_prefix("C-") {
                ctrl = true;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("M-") {
                alt = true;
                rest = r;
            } else if let Some(r) = rest.strip_prefix("S-") {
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
        let (key, shift) = canonical_key(&key, shift || had_upper);
        out.push(Chord {
            ctrl,
            alt,
            shift: shift
                && key.len() == 1
                && key
                    .chars()
                    .next()
                    .map(|c| !c.is_ascii_digit())
                    .unwrap_or(false),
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
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap::new()
    }
}

impl Keymap {
    pub fn new() -> Keymap {
        Keymap::build(emacs_bindings())
    }

    /// As above, plus sidebar/inspector/agenda toggle sequences from
    /// config — bound *only* when the user set them explicitly in
    /// `init.org` (`sidebar_key` / `inspector_key` / `agenda_key`).
    /// With no explicit setting there is no keybinding at all (the
    /// toggles remain available from the modeline and `M-x`).
    pub fn new_with_keys(
        agenda_seq: Option<Vec<Chord>>,
        sidebar_seq: Option<Vec<Chord>>,
        inspector_seq: Option<Vec<Chord>>,
    ) -> Keymap {
        let mut bindings: Vec<(Vec<Chord>, Cmd)> = emacs_bindings()
            .into_iter()
            .filter(|(_, cmd)| {
                !matches!(
                    cmd,
                    Cmd::AgendaToggle | Cmd::SidebarToggle | Cmd::InspectorToggle
                )
            })
            .collect();
        if let Some(seq) = agenda_seq {
            bindings.push((seq, Cmd::AgendaToggle));
        }
        if let Some(seq) = sidebar_seq {
            bindings.push((seq, Cmd::SidebarToggle));
        }
        if let Some(seq) = inspector_seq {
            bindings.push((seq, Cmd::InspectorToggle));
        }
        Keymap::build(bindings)
    }

    fn build(all: Vec<(Vec<Chord>, Cmd)>) -> Keymap {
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
        out.sort_by_key(|(seq, _)| seq.iter().map(chord_display).collect::<Vec<_>>().join(" "));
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
        out.sort_by_key(|(seq, _)| seq.iter().map(chord_display).collect::<Vec<_>>().join(" "));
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
        // Display forms.
        assert_eq!(chord_display(&Chord::ctrl_shift("_")), "C-_");
        assert_eq!(
            chord_display(&Chord {
                ctrl: false,
                alt: true,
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
    fn option_char_map() {
        assert_eq!(option_char_to_key("√"), Some("x"));
        assert_eq!(option_char_to_key("≈"), Some("x"));
        assert_eq!(option_char_to_key("ß"), Some("s"));
    }
}
