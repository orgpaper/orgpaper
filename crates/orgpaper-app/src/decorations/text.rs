use super::*;

pub(super) fn super_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'a' => 'ᵃ',
        'b' => 'ᵇ',
        'c' => 'ᶜ',
        'd' => 'ᵈ',
        'e' => 'ᵉ',
        'f' => 'ᶠ',
        'g' => 'ᵍ',
        'h' => 'ʰ',
        'i' => 'ⁱ',
        'j' => 'ʲ',
        'k' => 'ᵏ',
        'l' => 'ˡ',
        'm' => 'ᵐ',
        'n' => 'ⁿ',
        'o' => 'ᵒ',
        'p' => 'ᵖ',
        'r' => 'ʳ',
        's' => 'ˢ',
        't' => 'ᵗ',
        'u' => 'ᵘ',
        'v' => 'ᵛ',
        'w' => 'ʷ',
        'x' => 'ˣ',
        'y' => 'ʸ',
        'z' => 'ᶻ',
        'A' => 'ᴬ',
        'B' => 'ᴮ',
        'D' => 'ᴰ',
        'E' => 'ᴱ',
        'G' => 'ᴳ',
        'H' => 'ᴴ',
        'I' => 'ᴵ',
        'J' => 'ᴶ',
        'K' => 'ᴷ',
        'L' => 'ᴸ',
        'M' => 'ᴹ',
        'N' => 'ᴺ',
        'O' => 'ᴼ',
        'P' => 'ᴾ',
        'R' => 'ᴿ',
        'T' => 'ᵀ',
        'U' => 'ᵁ',
        'V' => 'ⱽ',
        'W' => 'ᵂ',
        'β' => 'ᵝ',
        'γ' => 'ᵞ',
        'δ' => 'ᵟ',
        'θ' => 'ᶿ',
        'φ' => 'ᵠ',
        'χ' => 'ᵡ',
        _ => return None,
    })
}

pub(super) fn sub_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        'a' => 'ₐ',
        'e' => 'ₑ',
        'h' => 'ₕ',
        'i' => 'ᵢ',
        'j' => 'ⱼ',
        'k' => 'ₖ',
        'l' => 'ₗ',
        'm' => 'ₘ',
        'n' => 'ₙ',
        'o' => 'ₒ',
        'p' => 'ₚ',
        'r' => 'ᵣ',
        's' => 'ₛ',
        't' => 'ₜ',
        'u' => 'ᵤ',
        'v' => 'ᵥ',
        'x' => 'ₓ',
        'β' => 'ᵦ',
        'γ' => 'ᵧ',
        _ => return None,
    })
}

pub(super) fn map_script_text(text: &str, superscript: bool) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        out.push(if superscript {
            super_char(c)?
        } else {
            sub_char(c)?
        });
    }
    Some(out)
}

/// Replace `\name` entity spellings in a plain text slice with their
/// glyphs (used for script bodies, whose inner objects we do not
/// segment in v1). Longest known-name prefix wins, like the parser.
pub(super) fn expand_entities_in_text(text: &str, doc: &Document) -> String {
    if !text.contains('\\') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < text.len() {
        if bytes[i] == b'\\' {
            let start = i + 1;
            let mut end = start;
            while end < text.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            let mut done = false;
            let mut l = end;
            while l > start {
                let name = &text[start..l];
                if let Some(def) = doc.config().entity_get(name) {
                    out.push_str(def.utf8());
                    i = l;
                    if text[i..].starts_with("{}") {
                        i += 2;
                    }
                    done = true;
                    break;
                }
                l -= 1;
            }
            if done {
                continue;
            }
            out.push('\\');
            i += 1;
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Substitute `$1`, `$2`… in a `#+MACRO:` body with call arguments
/// (missing arguments expand to empty, as in Emacs).
pub(super) fn expand_macro_body(body: &str, args: &[String]) -> String {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$' {
            let mut num = String::new();
            while let Some(&d) = chars.peek() {
                if d.is_ascii_digit() {
                    num.push(chars.next().unwrap());
                } else {
                    break;
                }
            }
            if num.is_empty() {
                out.push('$');
            } else if let Ok(n) = num.parse::<usize>() {
                if n >= 1 {
                    if let Some(a) = args.get(n - 1) {
                        out.push_str(a);
                    }
                } else {
                    out.push('$');
                    out.push_str(&num);
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Strip one markup layer (`=30=` / `~x~` → `30` / `x`) when the whole
/// argument is wrapped; used for macro arguments shown as results.
pub(super) fn strip_one_markup_layer(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 3 {
        let (f, l) = (b[0], b[b.len() - 1]);
        if f == l && matches!(f, b'=' | b'~') && !s[1..s.len() - 1].contains(f as char) {
            return &s[1..s.len() - 1];
        }
    }
    s
}
