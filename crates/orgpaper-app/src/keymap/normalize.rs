use super::*;
use gpui::Keystroke;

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

pub fn option_char_to_key(ch: &str) -> Option<&'static str> {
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
