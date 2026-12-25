use super::*;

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
