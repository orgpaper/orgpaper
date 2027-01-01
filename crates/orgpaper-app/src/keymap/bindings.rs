use super::*;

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
        // Emacs clocking keys (Org Manual 8.4.1). org-clock-in-out
        // (the toggle) keeps its palette entry and inspector button
        // but has no keybinding; Emacs has none for a toggle.
        (vec![C::ctrl("c"), C::ctrl("x"), C::ctrl("i")], Cmd::ClockIn),
        (
            vec![C::ctrl("c"), C::ctrl("x"), C::ctrl("o")],
            Cmd::ClockOut,
        ),
        (
            vec![C::ctrl("c"), C::ctrl("x"), C::ctrl("x")],
            Cmd::ClockInLast,
        ),
        (
            vec![C::ctrl("c"), C::ctrl("x"), C::ctrl("q")],
            Cmd::ClockCancel,
        ),
        (
            vec![C::ctrl("c"), C::ctrl("x"), C::ctrl("j")],
            Cmd::ClockGoto,
        ),
        // org-set-effort: C-c C-x e (Org Manual, properties).
        (
            vec![C::ctrl("c"), C::ctrl("x"), C::new("e")],
            Cmd::OrgSetEffort,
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
        // The agenda/sidebar/inspector toggles have no profile
        // default: they are bound exclusively through [[keybinding]]
        // config entries (and stay reachable from the modeline and
        // the command palette without one).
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
