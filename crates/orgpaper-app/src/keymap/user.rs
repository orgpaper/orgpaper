//! User keybindings from `[[keybinding]]` config entries, layered on
//! top of the profile defaults.
//!
//! Model: a sequence maps to a command, and every binding remembers
//! its origin — `Default` (the profile) or `User` (config). The
//! origin tells "somebody else's default key" (replaceable under
//! `override`) apart from "somebody else's explicit choice" (never
//! replaceable).
//!
//! Each entry (command C, sequences S, override O) applies in two
//! phases, entries in file order:
//!
//! 1. Only with `override`: remove *all* current bindings of C,
//!    defaults and user ones alike. The entry becomes the
//!    authoritative definition of C's keys. An entry without a
//!    default for C is fine: the value is simply set.
//! 2. Per sequence s in S, whoever holds s now:
//!    - free: bind C to s (with or without override);
//!    - C itself (only without the phase-1 removal, or a duplicate
//!      inside one entry): warning without override, silently kept
//!      with it (a plain redefinition);
//!    - another command, default origin: error without override
//!      ("use override = true to replace"), replacement with it —
//!      the other command loses only s, its other keys stay;
//!    - another command, user origin: error even with override —
//!      override replaces profile defaults, not explicit user
//!      decisions.
//!
//! Validation is all-or-nothing: every entry is checked in one pass
//! and, if any error was collected, no user entry is applied at all
//! (the result is the profile defaults). Warnings (duplicate keys)
//! never block. Reserved chords ([`reserved_chords`]) are refused
//! per profile, even with override.

use orgpaper_service::config::KeybindingCfg;

use super::*;

/// Where a binding in the working set came from. The origin decides
/// what `override` may touch: profile defaults are replaceable,
/// explicit user bindings are not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingOrigin {
    /// From the profile default table (`bindings_for_profile`).
    Default,
    /// From a `[[keybinding]]` entry in `keybindings.toml`.
    User,
}

/// Validation results of one keymap build: every problem found in
/// the `[[keybinding]]` entries, each naming the entry (position in
/// the file and command). Errors block the whole user layer; the
/// callers echo them as a diagnostic. Warnings inform only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeybindingReport {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl KeybindingReport {
    /// True when no entry failed validation (warnings may exist).
    pub fn is_clean(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Chords no user configuration may bind, per profile. The emacs
/// profile reserves its prefix heads (`C-x`, `C-c`, `C-h`) —
/// sequences *under* them (`C-x f`, `C-c t`, ...) stay bindable,
/// they are the "C-x ..." commands — plus the standalone `C-g`
/// (abort) and `M-x` (palette). Every profile reserves the
/// editor's own standalone keys. The defaults keep holding these
/// chords; the reservation blocks user config only.
pub fn reserved_chords(profile: KeymapProfile) -> Vec<Chord> {
    let mut out = vec![
        Chord::new("escape"),
        Chord::new("enter"),
        Chord::new("backspace"),
    ];
    if profile.is_emacs() {
        out.push(Chord::ctrl("x"));
        out.push(Chord::ctrl("c"));
        out.push(Chord::ctrl("h"));
        out.push(Chord::ctrl("g"));
        out.push(Chord::alt("x"));
    }
    out
}

/// Function key name (`f1` .. `f24`): the one modifier-less key
/// shape the keystroke layer can deliver as a chord.
fn is_function_key(key: &str) -> bool {
    key.len() > 1 && key.starts_with('f') && key[1..].chars().all(|c| c.is_ascii_digit())
}

/// Why a parsed sequence cannot be a user binding, or `None` when
/// it is well-formed. Checked per entry, before anything applies.
fn chord_problem(seq: &[Chord]) -> Option<String> {
    const MODIFIER_KEYS: &[&str] = &["ctrl", "alt", "meta", "shift", "cmd", "super", "fn"];
    for c in seq {
        if MODIFIER_KEYS.contains(&c.key.as_str()) {
            return Some(format!(
                "the key {} is a bare modifier and cannot be part of a binding",
                chord_display(c)
            ));
        }
    }
    // The first chord decides reachability: a modifier-less first
    // key is typed into the editor as text and never reaches the
    // trie. Later chords ride a pending prefix and are fine bare.
    let first = &seq[0];
    if !first.ctrl && !first.alt && !first.cmd && !is_function_key(&first.key) {
        return Some(format!(
            "{} has no modifier; plain keys type into the editor and would never reach a command",
            chord_display(first)
        ));
    }
    None
}

/// Display form of a sequence for diagnostics (`C-x C-s`).
fn seq_display(seq: &[Chord]) -> String {
    seq.iter().map(chord_display).collect::<Vec<_>>().join(" ")
}

/// Layer the `[[keybinding]]` entries of the config over the
/// profile defaults. Returns the final binding list (for
/// [`Keymap::build`]) and the validation report. On any error the
/// list is the untouched profile defaults.
pub fn apply_user_keybindings(
    profile: KeymapProfile,
    entries: &[KeybindingCfg],
) -> (Vec<(Vec<Chord>, Cmd)>, KeybindingReport) {
    let mut set: Vec<(Vec<Chord>, Cmd, BindingOrigin)> = bindings_for_profile(profile)
        .into_iter()
        .map(|(seq, cmd)| (seq, cmd, BindingOrigin::Default))
        .collect();
    let mut report = KeybindingReport::default();
    let reserved = reserved_chords(profile);
    for (i, entry) in entries.iter().enumerate() {
        let at = format!("[[keybinding]] #{} ({})", i + 1, entry.command);
        // The command must be a registry name; parameterized
        // commands carry their argument (inspector chips) and the
        // trie cannot bind them.
        let Some(cmd) = cmd_by_name(&entry.command) else {
            report
                .errors
                .push(format!("{at}: unknown command \"{}\"", entry.command));
            continue;
        };
        if matches!(cmd, Cmd::SetTodoState | Cmd::SetPriority) {
            let (name, _) = cmd_info(cmd);
            report.errors.push(format!(
                "{at}: {name} takes an argument (inspector chips) and cannot be bound to a key"
            ));
            continue;
        }
        // Notation and per-chord validation; the first bad sequence
        // fails the entry (the others are not needed — the entry is
        // skipped either way).
        let mut seqs: Vec<Vec<Chord>> = Vec::new();
        let mut bad = false;
        for raw in entry.keys.as_slice() {
            match parse_key_seq(raw) {
                Some(seq) if !seq.is_empty() => {
                    if let Some(problem) = chord_problem(&seq) {
                        report.errors.push(format!("{at}: keys {raw:?}: {problem}"));
                        bad = true;
                        break;
                    }
                    // Reserved chords are refused even with
                    // override; a reserved chord as the first key
                    // of a longer sequence is fine (C-x f).
                    if seq.len() == 1 && reserved.contains(&seq[0]) {
                        report.errors.push(format!(
                            "{at}: keys {raw:?}: {} is reserved and cannot be bound, even with override",
                            seq_display(&seq)
                        ));
                        bad = true;
                        break;
                    }
                    seqs.push(seq);
                }
                _ => {
                    report
                        .errors
                        .push(format!("{at}: keys {raw:?}: cannot parse key sequence"));
                    bad = true;
                    break;
                }
            }
        }
        if bad {
            continue;
        }
        if seqs.is_empty() {
            report
                .errors
                .push(format!("{at}: keys has no key sequences"));
            continue;
        }
        // Phase 1 (override only): the entry becomes the
        // authoritative definition of the command's bindings.
        if entry.r#override {
            set.retain(|(_, c, _)| *c != cmd);
        }
        // Phase 2: per sequence, by who holds it now.
        for seq in seqs {
            let disp = seq_display(&seq);
            match set.iter().position(|(s, _, _)| *s == seq) {
                None => set.push((seq, cmd, BindingOrigin::User)),
                Some(pos) => {
                    let (holder, origin) = (set[pos].1, set[pos].2);
                    if holder == cmd {
                        // The command already had this key: a
                        // duplicate without override, a plain
                        // redefinition with it (phase 1 freed the
                        // key, or the same entry lists it twice).
                        if !entry.r#override {
                            report.warnings.push(format!(
                                "{at}: {disp} is already bound to {} (duplicate)",
                                entry.command
                            ));
                        }
                    } else if origin == BindingOrigin::Default {
                        if entry.r#override {
                            // Replacement: the other command
                            // loses only this key, its other keys
                            // stay. No warning — replacing profile
                            // defaults is what override means.
                            set.remove(pos);
                            set.push((seq, cmd, BindingOrigin::User));
                        } else {
                            let (name, _) = cmd_info(holder);
                            report.errors.push(format!(
                                "{at}: {disp} is bound by the default command {name}; use override = true to replace it"
                            ));
                        }
                    } else {
                        report.errors.push(format!(
                            "{at}: {disp} is bound by another command from your configuration; override replaces profile defaults only, so a user binding cannot be replaced"
                        ));
                    }
                }
            }
        }
    }
    // All-or-nothing: any error drops every user entry.
    if !report.errors.is_empty() {
        set.retain(|(_, _, origin)| *origin == BindingOrigin::Default);
    }
    let out = set.into_iter().map(|(seq, cmd, _)| (seq, cmd)).collect();
    (out, report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use orgpaper_service::config::{KeySeqCfg, KeybindingCfg};

    fn kb(command: &str, keys: &[&str], override_: bool) -> KeybindingCfg {
        KeybindingCfg {
            command: command.to_string(),
            keys: KeySeqCfg::Many(keys.iter().map(|k| k.to_string()).collect()),
            r#override: override_,
        }
    }

    fn apply(
        profile: KeymapProfile,
        entries: &[KeybindingCfg],
    ) -> (Vec<(Vec<Chord>, Cmd)>, KeybindingReport) {
        apply_user_keybindings(profile, entries)
    }

    /// The bindings as (display sequence, command name) pairs.
    fn shown(bindings: &[(Vec<Chord>, Cmd)]) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = bindings
            .iter()
            .map(|(seq, cmd)| {
                (
                    seq.iter()
                        .map(|c| chord_display(c))
                        .collect::<Vec<_>>()
                        .join(" "),
                    cmd_info(*cmd).0.to_string(),
                )
            })
            .collect();
        out.sort();
        out
    }

    fn keys_of(bindings: &[(Vec<Chord>, Cmd)], cmd: Cmd) -> Vec<String> {
        bindings
            .iter()
            .filter(|(_, c)| *c == cmd)
            .map(|(seq, _)| seq_display(seq))
            .collect()
    }

    // Spec example 1: plain addition. save-buffer keeps its
    // defaults (C-s, C-x C-s) and gains M-s; everything else is
    // untouched.
    #[test]
    fn addition_keeps_defaults_and_other_bindings() {
        let (bindings, report) = apply(KeymapProfile::Emacs, &[kb("save-buffer", &["M-s"], false)]);
        assert!(report.is_clean(), "{:?}", report.errors);
        let shown = shown(&bindings);
        for pair in [
            ("C-s".to_string(), "save-buffer".to_string()),
            ("C-x C-s".to_string(), "save-buffer".to_string()),
            ("M-s".to_string(), "save-buffer".to_string()),
            ("C-x C-f".to_string(), "find-file".to_string()),
        ] {
            assert!(shown.contains(&pair), "missing {pair:?}: {shown:?}");
        }
        assert_eq!(keys_of(&bindings, Cmd::Save), ["C-s", "C-x C-s", "M-s"]);
    }

    // Spec example 2: the authoritative override. Only M-s remains
    // for save-buffer; the defaults C-s and C-x C-s are gone.
    #[test]
    fn override_replaces_all_command_keys() {
        let (bindings, report) = apply(KeymapProfile::Emacs, &[kb("save-buffer", &["M-s"], true)]);
        assert!(report.is_clean(), "{:?}", report.errors);
        assert_eq!(keys_of(&bindings, Cmd::Save), ["M-s"]);
        // The freed defaults no longer save: C-s is unhandled, and
        // after C-x the sequence ends unhandled too (the trie
        // retries the lone C-s, which binds nothing).
        let mut km = Keymap::build(bindings, KeymapProfile::Emacs);
        assert_eq!(km.feed(Chord::ctrl("s")), KeyOutcome::Unhandled);
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::ctrl("s")), KeyOutcome::Unhandled);
    }

    // Spec example 3: a later override entry for the same command
    // replaces the keys an earlier entry added (phase 1).
    #[test]
    fn later_override_drops_earlier_user_keys_of_the_command() {
        let (bindings, report) = apply(
            KeymapProfile::Emacs,
            &[
                kb("save-buffer", &["M-s"], false),
                kb("save-buffer", &["C-s"], true),
            ],
        );
        assert!(report.is_clean(), "{:?}", report.errors);
        assert_eq!(keys_of(&bindings, Cmd::Save), ["C-s"]);
    }

    // Spec example 4: key theft. The override entry takes C-x C-s
    // from save-buffer (a default) only; save-buffer keeps its
    // other keys.
    #[test]
    fn override_steals_only_the_listed_key_from_another_command() {
        let (bindings, report) = apply(
            KeymapProfile::Emacs,
            &[
                kb("save-buffer", &["M-s"], false),
                kb("toggle-sidebar", &["C-x C-s"], true),
            ],
        );
        assert!(report.is_clean(), "{:?}", report.errors);
        assert_eq!(keys_of(&bindings, Cmd::Save), ["C-s", "M-s"]);
        assert_eq!(keys_of(&bindings, Cmd::SidebarToggle), ["C-x C-s"]);
    }

    // Spec example 5: a user binding is never replaced, even with
    // override (override replaces profile defaults only).
    #[test]
    fn user_binding_conflicts_are_errors_even_with_override() {
        let (bindings, report) = apply(
            KeymapProfile::Emacs,
            &[
                kb("save-buffer", &["M-s"], false),
                kb("toggle-sidebar", &["M-s"], true),
            ],
        );
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(
            report.errors[0].contains("user binding"),
            "{}",
            report.errors[0]
        );
        // All-or-nothing: the first entry is dropped too.
        assert!(!keys_of(&bindings, Cmd::Save).contains(&"M-s".to_string()));
        assert_eq!(keys_of(&bindings, Cmd::Save), ["C-s", "C-x C-s"]);
    }

    // Spec example 6: override without a default. A command with no
    // bindings just gets the value; no error.
    #[test]
    fn override_without_default_just_sets_the_value() {
        let (bindings, report) = apply(KeymapProfile::Emacs, &[kb("org-capture", &["M-s"], true)]);
        assert!(report.is_clean(), "{:?}", report.errors);
        assert_eq!(keys_of(&bindings, Cmd::Capture), ["M-s"]);
    }

    // Spec example 7: duplicate under override is a plain
    // redefinition — phase 1 freed the key, no warning.
    #[test]
    fn duplicate_under_override_has_no_warning() {
        let (bindings, report) = apply(
            KeymapProfile::Emacs,
            &[kb("save-buffer", &["C-x C-s"], true)],
        );
        assert!(report.is_clean(), "{:?}", report.errors);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert_eq!(keys_of(&bindings, Cmd::Save), ["C-x C-s"]);
    }

    // Spec example 8: duplicate without override warns; the binding
    // stays single and the other defaults remain.
    #[test]
    fn duplicate_without_override_warns() {
        let (bindings, report) = apply(
            KeymapProfile::Emacs,
            &[kb("save-buffer", &["C-x C-s"], false)],
        );
        assert!(report.is_clean(), "{:?}", report.errors);
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
        assert!(
            report.warnings[0].contains("duplicate"),
            "{}",
            report.warnings[0]
        );
        assert_eq!(keys_of(&bindings, Cmd::Save), ["C-s", "C-x C-s"]);
    }

    // Unknown commands are refused by name.
    #[test]
    fn unknown_command_is_an_error() {
        let (bindings, report) = apply(
            KeymapProfile::Emacs,
            &[kb("no-such-command", &["M-s"], false)],
        );
        assert_eq!(report.errors.len(), 1);
        assert!(
            report.errors[0].contains("unknown command"),
            "{}",
            report.errors[0]
        );
        assert!(report.errors[0].contains("no-such-command"));
        // Defaults only.
        assert_eq!(keys_of(&bindings, Cmd::Save), ["C-s", "C-x C-s"]);
    }

    // Palette-only commands (no Cmd variant) cannot be bound.
    #[test]
    fn palette_only_commands_are_not_bindable() {
        // rename-file and friends are not in the registry.
        let (_, report) = apply(KeymapProfile::Emacs, &[kb("rename-file", &["M-s"], false)]);
        assert!(!report.is_clean());
    }

    // Parameterized commands carry their argument (inspector
    // chips); the trie cannot bind them.
    #[test]
    fn parameterized_commands_are_refused() {
        let (_, report) = apply(
            KeymapProfile::Emacs,
            &[
                kb("org-todo-set", &["M-s"], false),
                kb("org-set-priority", &["M-p"], false),
            ],
        );
        assert_eq!(report.errors.len(), 2);
        assert!(report.errors[0].contains("org-todo-set"));
        assert!(report.errors[1].contains("org-set-priority"));
    }

    // A modifier-less sequence would be dead (the keys type into
    // the editor); function keys are the exception.
    #[test]
    fn modifier_less_chords_are_refused_but_function_keys_are_not() {
        let (_, report) = apply(
            KeymapProfile::Emacs,
            &[
                kb("save-buffer", &["f"], false),
                kb("undo", &["1"], false),
                kb("focus-mode", &["f11"], false),
            ],
        );
        assert_eq!(report.errors.len(), 2, "{:?}", report.errors);
        assert!(
            report.errors[0].contains("no modifier"),
            "{}",
            report.errors[0]
        );
        assert!(report.errors[1].contains("no modifier"));
    }

    // Bare modifiers cannot be bindings; combinations with them
    // can.
    #[test]
    fn bare_modifier_keys_are_refused() {
        let (_, report) = apply(KeymapProfile::Emacs, &[kb("undo", &["C-Ctrl"], false)]);
        assert_eq!(report.errors.len(), 1);
        assert!(
            report.errors[0].contains("bare modifier"),
            "{}",
            report.errors[0]
        );
    }

    // Notation errors and empty key lists.
    #[test]
    fn notation_errors_and_empty_keys() {
        let (_, report) = apply(
            KeymapProfile::Emacs,
            &[
                kb("save-buffer", &["C-"], false),
                kb("save-buffer", &[""], false),
                kb("save-buffer", &[], false),
            ],
        );
        assert_eq!(report.errors.len(), 3, "{:?}", report.errors);
        assert!(report.errors[0].contains("cannot parse"));
        assert!(report.errors[2].contains("no key sequences"));
    }

    // keys accepts the string form too.
    #[test]
    fn keys_accept_string_and_list() {
        let entries = vec![
            KeybindingCfg {
                command: "save-buffer".to_string(),
                keys: KeySeqCfg::One("M-s".to_string()),
                r#override: false,
            },
            kb("toggle-sidebar", &["C-c s"], false),
        ];
        let (bindings, report) = apply(KeymapProfile::Emacs, &entries);
        assert!(report.is_clean(), "{:?}", report.errors);
        assert_eq!(keys_of(&bindings, Cmd::Save), ["C-s", "C-x C-s", "M-s"]);
        assert_eq!(keys_of(&bindings, Cmd::SidebarToggle), ["C-c s"]);
    }

    // All-or-nothing: one bad entry drops every user entry, but the
    // errors of all entries are collected in one pass.
    #[test]
    fn one_error_drops_every_user_entry() {
        let (bindings, report) = apply(
            KeymapProfile::Emacs,
            &[
                kb("save-buffer", &["M-s"], false),
                kb("no-such-command", &["M-p"], false),
                kb("toggle-sidebar", &["C-c s"], false),
            ],
        );
        assert_eq!(report.errors.len(), 1);
        assert_eq!(keys_of(&bindings, Cmd::Save), ["C-s", "C-x C-s"]);
        assert!(keys_of(&bindings, Cmd::SidebarToggle).is_empty());
    }

    // Warnings do not block: a duplicate and a valid addition both
    // land.
    #[test]
    fn warnings_do_not_block() {
        let (bindings, report) = apply(
            KeymapProfile::Emacs,
            &[
                kb("save-buffer", &["C-s"], false),
                kb("toggle-sidebar", &["C-c s"], false),
            ],
        );
        assert!(report.is_clean());
        assert_eq!(report.warnings.len(), 1);
        assert_eq!(keys_of(&bindings, Cmd::Save), ["C-s", "C-x C-s"]);
        assert_eq!(keys_of(&bindings, Cmd::SidebarToggle), ["C-c s"]);
    }

    // A default key of another command is an error without
    // override, naming the holder and the fix.
    #[test]
    fn default_key_conflict_names_the_holder_without_override() {
        let (_, report) = apply(
            KeymapProfile::Emacs,
            &[kb("toggle-sidebar", &["C-x C-s"], false)],
        );
        assert_eq!(report.errors.len(), 1);
        assert!(
            report.errors[0].contains("save-buffer"),
            "{}",
            report.errors[0]
        );
        assert!(report.errors[0].contains("override = true"));
    }

    // The origin distinction: a default holder is replaced under
    // override, a user holder never is (covered by example 5);
    // here the replaced command keeps its other keys.
    #[test]
    fn replaced_command_keeps_its_other_keys() {
        let (bindings, report) = apply(
            KeymapProfile::Emacs,
            &[
                kb("undo", &["M-u"], false),
                kb("toggle-sidebar", &["C-/"], true),
            ],
        );
        assert!(report.is_clean(), "{:?}", report.errors);
        // undo lost C-/ only; C-x u, C-_ and the added M-u remain.
        assert_eq!(keys_of(&bindings, Cmd::Undo), ["C-x u", "C-_", "M-u"]);
        assert_eq!(keys_of(&bindings, Cmd::SidebarToggle), ["C-/"]);
    }

    // User bindings reach the trie: prefixes and completions (which
    // key and the palette read) include them.
    #[test]
    fn user_bindings_reach_prefixes_and_completions() {
        let (bindings, report) = apply(
            KeymapProfile::Emacs,
            &[kb("org-capture", &["C-x f"], false)],
        );
        assert!(report.is_clean(), "{:?}", report.errors);
        let mut km = Keymap::build(bindings, KeymapProfile::Emacs);
        assert_eq!(km.feed(Chord::ctrl("x")), KeyOutcome::Pending);
        assert_eq!(km.feed(Chord::new("f")), KeyOutcome::Command(Cmd::Capture));
        let comps = km.completions(&[Chord::ctrl("x")]);
        assert!(
            comps
                .iter()
                .any(|(seq, cmd)| seq_display(seq) == "C-x f" && *cmd == Cmd::Capture),
            "{comps:?}"
        );
        assert!(
            km.bindings_list()
                .iter()
                .any(|(seq, cmd)| seq_display(seq) == "C-x f" && *cmd == Cmd::Capture)
        );
    }

    // Reserved sequences are refused per profile, even with
    // override; sequences under a reserved prefix stay bindable.
    #[test]
    fn reserved_chords_are_refused_per_profile() {
        // Emacs: the prefix heads and the standalone commands.
        for keys in ["C-x", "C-c", "C-h", "C-g", "M-x"] {
            let (_, report) = apply(KeymapProfile::Emacs, &[kb("save-buffer", &[keys], true)]);
            assert!(!report.is_clean(), "{keys} must be reserved in emacs");
            assert!(
                report.errors[0].contains("reserved"),
                "{}",
                report.errors[0]
            );
        }
        // Sequences under the prefix heads are fine.
        let (bindings, report) = apply(
            KeymapProfile::Emacs,
            &[
                kb("org-capture", &["C-x f"], false),
                kb("undo", &["C-c u"], false),
            ],
        );
        assert!(report.is_clean(), "{:?}", report.errors);
        assert_eq!(keys_of(&bindings, Cmd::Capture), ["C-x f"]);
        // Every profile: the editor's standalone keys.
        for keys in ["escape", "enter", "backspace"] {
            let (_, report) = apply(KeymapProfile::Emacs, &[kb("save-buffer", &[keys], true)]);
            assert!(!report.is_clean(), "{keys} must be reserved");
        }
        // System profiles do not reserve the emacs prefix heads.
        let (bindings, report) = apply(
            KeymapProfile::SystemOther,
            &[
                kb("save-buffer", &["C-x"], false),
                kb("undo", &["C-c"], false),
                kb("focus-mode", &["M-x"], false),
            ],
        );
        assert!(report.is_clean(), "{:?}", report.errors);
        // C-x binds on top of the system default C-s.
        assert!(keys_of(&bindings, Cmd::Save).contains(&"C-x".to_string()));
        // But the editor's standalone keys stay reserved there too.
        let (_, report) = apply(
            KeymapProfile::SystemMac,
            &[kb("save-buffer", &["escape"], false)],
        );
        assert!(!report.is_clean());
    }
}
