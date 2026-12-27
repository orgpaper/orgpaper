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

mod bindings;
pub use bindings::*;
mod commands;
pub use commands::*;
mod display;
pub use display::*;
mod normalize;
pub use normalize::*;

use std::collections::HashMap;

use orgpaper_core::model::Priority;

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
    /// `org-todo-set`: set the TODO state at point to a specific
    /// keyword (inspector chip). Parameterized: the keyword travels
    /// as a [`CmdArg`], the keymap trie cannot carry it.
    SetTodoState,
    /// `org-set-priority`: set the priority at point (inspector
    /// chip). Parameterized like [`Cmd::SetTodoState`].
    SetPriority,
    ClockToggle,
    ClockIn,
    ClockOut,
    ClockInLast,
    ClockCancel,
    ClockGoto,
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
    /// `org-ctrl-c-ctrl-c`: the contextual `C-c C-c` action at
    /// point (row in a table, the line on a `#+TBLFM:` line, the
    /// whole table with a prefix argument).
    OrgCtrlCCtrlC,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOutcome {
    Unhandled,
    Pending,
    Command(Cmd),
}

/// The value a parameterized command runs on. The keymap trie yields
/// bare [`Cmd`]s; parameterized commands (inspector chips) carry
/// their value here, paired with the command by `exec_command_arg`.
#[derive(Debug, Clone)]
pub enum CmdArg {
    /// TODO keyword to set (`Cmd::SetTodoState`).
    TodoState(String),
    /// Priority to set; `None` clears it (`Cmd::SetPriority`).
    Priority(Option<Priority>),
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

    /// Keymap for `profile`, plus the opt-in toggle sequences from
    /// config — the agenda/sidebar/inspector keys bind *only* when
    /// the user set them explicitly in `init.org` (`agenda_key` /
    /// `sidebar_key` / `inspector_key`). With no explicit setting
    /// there is no keybinding at all (the toggles remain available
    /// from the modeline and the command palette).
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
        // Clock in: C-c C-x C-i (Emacs org-clock-in).
        assert_eq!(km.feed(Chord::ctrl("c")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::ctrl("i")), KeyOutcome::Command(Cmd::ClockIn));
        // Clock out: C-c C-x C-o (Emacs org-clock-out).
        assert_eq!(km.feed(Chord::ctrl("c")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(
            km.feed(Chord::ctrl("o")),
            KeyOutcome::Command(Cmd::ClockOut)
        );
        // Clock in to last task: C-c C-x C-x.
        assert_eq!(km.feed(Chord::ctrl("c")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(
            km.feed(Chord::ctrl("x")),
            KeyOutcome::Command(Cmd::ClockInLast)
        );
        // Clock cancel: C-c C-x C-q.
        assert_eq!(km.feed(Chord::ctrl("c")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(
            km.feed(Chord::ctrl("q")),
            KeyOutcome::Command(Cmd::ClockCancel)
        );
        // Clock goto: C-c C-x C-j.
        assert_eq!(km.feed(Chord::ctrl("c")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(
            km.feed(Chord::ctrl("j")),
            KeyOutcome::Command(Cmd::ClockGoto)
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
        let mut km = Keymap::new_for_profile(KeymapProfile::Emacs, None, None, None);
        assert_eq!(km.feed(Chord::ctrl("c")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::new("s")), KeyOutcome::Unhandled);
        // Explicit sidebar key binds; the others stay unbound.
        let mut km =
            Keymap::new_for_profile(KeymapProfile::Emacs, None, parse_key_seq("C-c s"), None);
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
