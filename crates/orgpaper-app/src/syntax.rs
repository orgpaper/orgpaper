//! Syntax highlighting for src/example/export block bodies and inline
//! src bodies, using the Sublime Text grammars bundled with `two-face`
//! (via `syntect`).
//!
//! Highlighting is stateful — block comments, multi-line strings and
//! regions span lines — so a block body is highlighted as a whole and
//! split back into per-line segments. Each grammar is resolved from the
//! block's language token; a user-editable alias table
//! (`AppConfig::syntax_aliases`, from `syntax.toml`) maps Org
//! language names onto grammar names before giving up. When no grammar
//! resolves the caller falls back to the language-agnostic naive
//! highlighter in `decorations`.
//!
//! Colours are *not* taken from a display theme. A fixed canonical
//! syntect theme assigns every role a unique foreground colour; the
//! resolved colour is mapped back to a [`SyntaxRole`], which the editor
//! then paints with the current paper/graphite palette. That keeps the
//! highlighter theme-independent so switching themes never re-highlights.

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, OnceLock};

use two_face::re_exports::syntect::easy::HighlightLines;
use two_face::re_exports::syntect::highlighting::{
    Color, ScopeSelectors, StyleModifier, Theme, ThemeItem, ThemeSettings,
};
use two_face::re_exports::syntect::parsing::{SyntaxReference, SyntaxSet};

/// A syntect grammar role, decoupled from any display colour. The
/// editor maps each role to the active theme's palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyntaxRole {
    Comment,
    String,
    Keyword,
    Number,
    Type,
    Function,
    Variable,
    Constant,
    Support,
    /// Anything the canonical theme does not colour (punctuation,
    /// identifiers, unknown scopes): the theme's default ink.
    Default,
}

// Canonical role colours. Each is unique so a resolved `Style.foreground`
// maps back to exactly one role; they are never displayed directly.
const DEFAULT_RGB: (u8, u8, u8) = (0x9e, 0x9e, 0x9e);
const COMMENT_RGB: (u8, u8, u8) = (0x6a, 0x99, 0x55);
const STRING_RGB: (u8, u8, u8) = (0xce, 0x91, 0x7b);
const NUMBER_RGB: (u8, u8, u8) = (0xb5, 0xce, 0xa8);
const CONSTANT_RGB: (u8, u8, u8) = (0x79, 0xc6, 0x79);
const KEYWORD_RGB: (u8, u8, u8) = (0x56, 0x9c, 0xd6);
const TYPE_RGB: (u8, u8, u8) = (0x4e, 0xc9, 0xb0);
const FUNCTION_RGB: (u8, u8, u8) = (0xdc, 0xdc, 0xca);
const VARIABLE_RGB: (u8, u8, u8) = (0x9c, 0xdc, 0xfe);
const SUPPORT_RGB: (u8, u8, u8) = (0x56, 0xb6, 0xc2);

/// The grammar set, canonical theme and their colour→role table, built
/// once per process (the embedded syntax dump decompresses on first use).
struct Engine {
    syntax_set: SyntaxSet,
    theme: Theme,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

fn engine() -> &'static Engine {
    ENGINE.get_or_init(|| Engine {
        syntax_set: two_face::syntax::extra_no_newlines(),
        theme: canonical_theme(),
    })
}

fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color { r, g, b, a: 0xff }
}

/// The fixed classification theme: standard Sublime scope selectors,
/// each pointing at one role's unique colour. Scope matching follows
/// Sublime's rules (the deepest, most specific selector wins), so e.g.
/// `constant.numeric` beats `constant` and `storage.type` beats
/// `storage`.
fn canonical_theme() -> Theme {
    // (selector, role colour) in scope-selector order.
    const RULES: &[(&str, (u8, u8, u8))] = &[
        ("comment", COMMENT_RGB),
        ("string", STRING_RGB),
        ("constant.numeric", NUMBER_RGB),
        ("constant", CONSTANT_RGB),
        ("keyword", KEYWORD_RGB),
        ("storage.type", TYPE_RGB),
        ("storage.modifier", KEYWORD_RGB),
        ("storage", KEYWORD_RGB),
        ("entity.name.type", TYPE_RGB),
        ("entity.name.class", TYPE_RGB),
        ("support.type", TYPE_RGB),
        ("support.class", TYPE_RGB),
        ("entity.name.function", FUNCTION_RGB),
        ("support.function", FUNCTION_RGB),
        ("variable.function", FUNCTION_RGB),
        ("variable", VARIABLE_RGB),
        ("support", SUPPORT_RGB),
    ];
    let mut scopes = Vec::with_capacity(RULES.len());
    for (selector, colour) in RULES {
        // Selectors are simple single/dotted scope names; parsing only
        // fails on malformed input, which a constant cannot be.
        let scope: ScopeSelectors = selector
            .parse()
            .expect("canonical scope selector must parse");
        scopes.push(ThemeItem {
            scope,
            style: StyleModifier {
                foreground: Some(rgb(*colour)),
                background: None,
                font_style: None,
            },
        });
    }
    Theme {
        name: Some("orgpaper-canonical".to_string()),
        author: None,
        settings: ThemeSettings {
            foreground: Some(rgb(DEFAULT_RGB)),
            background: Some(rgb((0x1e, 0x1e, 0x1e))),
            ..ThemeSettings::default()
        },
        scopes,
    }
}

/// Map a resolved foreground colour back to its role.
fn role_for(colour: Color) -> SyntaxRole {
    match (colour.r, colour.g, colour.b) {
        COMMENT_RGB => SyntaxRole::Comment,
        STRING_RGB => SyntaxRole::String,
        NUMBER_RGB => SyntaxRole::Number,
        CONSTANT_RGB => SyntaxRole::Constant,
        KEYWORD_RGB => SyntaxRole::Keyword,
        TYPE_RGB => SyntaxRole::Type,
        FUNCTION_RGB => SyntaxRole::Function,
        VARIABLE_RGB => SyntaxRole::Variable,
        SUPPORT_RGB => SyntaxRole::Support,
        _ => SyntaxRole::Default,
    }
}

/// Resolve an Org language token to a grammar: direct token lookup
/// (extension, then case-insensitive name), then the user alias table,
/// then the alias target retried as a token. `None` means "no grammar"
/// and the caller falls back to the naive highlighter.
fn resolve_syntax<'a>(
    set: &'a SyntaxSet,
    lang: Option<&str>,
    aliases: &BTreeMap<String, String>,
) -> Option<&'a SyntaxReference> {
    let lang = lang?.trim();
    if lang.is_empty() {
        return None;
    }
    if let Some(s) = set.find_syntax_by_token(lang) {
        return Some(s);
    }
    let lower = lang.to_ascii_lowercase();
    let target = aliases.get(lang).or_else(|| aliases.get(&lower))?;
    set.find_syntax_by_token(target)
}

/// Memo cache for block highlighting, keyed by `(language, block text)`.
/// Highlighting is a pure function of those, so an unchanged block
/// reuses its previous result across rebuilds: typing inside one code
/// block re-highlights only that block, not every block in the buffer.
/// Bounded — cleared wholesale when it grows past the cap (crude, but
/// the cap is rarely hit and a miss only costs one re-highlight).
///
/// The key deliberately omits the alias table: aliases only affect
/// grammar *resolution*, and [`clear_cache`] is called whenever the
/// aliases change, so a stale entry cannot survive an edit to them.
const CACHE_CAP: usize = 512;

type Highlighted = Vec<Vec<(usize, usize, SyntaxRole)>>;

static CACHE: OnceLock<Mutex<HashMap<u64, Highlighted>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<u64, Highlighted>> {
    CACHE.get_or_init(Default::default)
}

fn cache_key(lang: Option<&str>, lines: &[&str]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    lang.hash(&mut h);
    // A separator keeps ("a", ["bc"]) and ("a", ["b"], ["c"]) distinct.
    0xff.hash(&mut h);
    for l in lines {
        l.hash(&mut h);
        0xff.hash(&mut h);
    }
    h.finish()
}

/// Drop every cached highlight. Called when the alias table changes so
/// a language whose resolution the aliases affect is recomputed.
pub fn clear_cache() {
    if let Ok(mut c) = cache().lock() {
        c.clear();
    }
}

/// Highlight a block body as a whole (stateful across lines) and split
/// the result back into per-line segments. Each inner `Vec` holds
/// `(rel_start, rel_end, role)` triples in line-relative byte offsets,
/// in source order, tiling the line exactly. Returns `None` when the
/// language resolves to no grammar or a line fails to parse, so the
/// caller can fall back to the naive highlighter.
///
/// `lines` are the body lines without their trailing newlines.
pub fn highlight_block(
    lang: Option<&str>,
    aliases: &BTreeMap<String, String>,
    lines: &[&str],
) -> Option<Highlighted> {
    let key = cache_key(lang, lines);
    if let Ok(c) = cache().lock()
        && let Some(hit) = c.get(&key)
    {
        return Some(hit.clone());
    }
    let out = compute_highlight(lang, aliases, lines)?;
    if let Ok(mut c) = cache().lock() {
        if c.len() >= CACHE_CAP {
            c.clear();
        }
        c.insert(key, out.clone());
    }
    Some(out)
}

fn compute_highlight(
    lang: Option<&str>,
    aliases: &BTreeMap<String, String>,
    lines: &[&str],
) -> Option<Highlighted> {
    let eng = engine();
    let syntax = resolve_syntax(&eng.syntax_set, lang, aliases)?;
    let mut hl = HighlightLines::new(syntax, &eng.theme);
    let mut out: Highlighted = Vec::with_capacity(lines.len());
    for line in lines {
        let regions = hl.highlight_line(line, &eng.syntax_set).ok()?;
        let mut toks: Vec<(usize, usize, SyntaxRole)> = Vec::with_capacity(regions.len());
        let mut pos = 0usize;
        for (style, text) in regions {
            // Regions tile the line exactly (syntect guarantees the
            // concatenation equals the input); advance defensively.
            let end = pos + text.len();
            if end > pos {
                toks.push((pos, end, role_for(style.foreground)));
                pos = end;
            }
        }
        // Guard against a trailing gap (should not happen): paint the
        // remainder as default so the line is fully covered.
        if pos < line.len() {
            toks.push((pos, line.len(), SyntaxRole::Default));
        }
        out.push(toks);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aliases() -> BTreeMap<String, String> {
        BTreeMap::new()
    }

    #[test]
    fn common_languages_resolve() {
        let eng = engine();
        let a = aliases();
        for lang in [
            "rust",
            "python",
            "javascript",
            "typescript",
            "go",
            "c",
            "cpp",
            "html",
            "css",
            "json",
            "yaml",
            "toml",
            "ruby",
            "perl",
            "sql",
            "elixir",
            "haskell",
            "lua",
            "nix",
            "sh",
            "bash",
            "java",
            "kotlin",
            "swift",
            "php",
            "r",
            "dockerfile",
        ] {
            assert!(
                resolve_syntax(&eng.syntax_set, Some(lang), &a).is_some(),
                "language {lang:?} did not resolve to a grammar"
            );
        }
    }

    #[test]
    fn unknown_language_is_none() {
        let eng = engine();
        let a = aliases();
        assert!(resolve_syntax(&eng.syntax_set, Some("not-a-real-lang"), &a).is_none());
        assert!(resolve_syntax(&eng.syntax_set, None, &a).is_none());
        assert!(resolve_syntax(&eng.syntax_set, Some("  "), &a).is_none());
    }

    /// The syntax_aliases table shipped in the generated
    /// syntax.toml: there is no code-side copy, the template file
    /// is the source.
    fn shipped_aliases() -> BTreeMap<String, String> {
        let dir =
            std::env::temp_dir().join(format!("orgpaper-syntax-aliases-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let loc = orgpaper_service::config::Locations {
            config_file: dir.join("config.toml"),
            init_file: dir.join("init.org"),
            index_db: dir.join("index.sqlite"),
            spell_personal_dir: dir.join("spell"),
            enchant_dir: dir.join("enchant"),
            welcome_file: dir.join("welcome.org"),
            pinned_file: dir.join("pinned.txt"),
        };
        let cfg = orgpaper_service::config::load_config(&loc).expect("generated settings load");
        let aliases = cfg.syntax_aliases;
        let _ = std::fs::remove_dir_all(&dir);
        aliases
    }

    #[test]
    fn default_alias_keys_need_the_alias() {
        // resolve_syntax consults the alias table only after a direct
        // grammar match fails, so a default entry whose key already
        // resolves as a grammar token would never apply. Keep the
        // shipped table to spellings that genuinely need a redirect.
        let eng = engine();
        for key in shipped_aliases().keys() {
            assert!(
                eng.syntax_set.find_syntax_by_token(key).is_none(),
                "default alias {key:?} already resolves as a grammar token; the entry never applies"
            );
        }
    }

    #[test]
    fn default_alias_targets_resolve() {
        // Every value in the shipped alias table must name a real
        // grammar, otherwise the default config would silently drop
        // those languages to the naive highlighter.
        let eng = engine();
        let empty = BTreeMap::new();
        for (key, target) in shipped_aliases() {
            assert!(
                resolve_syntax(&eng.syntax_set, Some(&target), &empty).is_some(),
                "default alias {key:?} -> {target:?} does not resolve to a grammar"
            );
        }
    }

    #[test]
    fn alias_table_redirects() {
        let eng = engine();
        let mut a = BTreeMap::new();
        a.insert("emacs-lisp".to_string(), "lisp".to_string());
        // "emacs-lisp" is not a grammar token on its own; the alias maps
        // it to one that is.
        assert!(resolve_syntax(&eng.syntax_set, Some("emacs-lisp"), &a).is_some());
        assert!(resolve_syntax(&eng.syntax_set, Some("emacs-lisp"), &aliases()).is_none());
    }

    #[test]
    fn cache_returns_consistent_results() {
        // The first call computes and memoizes, the second hits the
        // cache; both must agree (the cache stores line-relative tokens
        // verbatim, so a hit is identical to a fresh compute).
        let lines = ["fn a() {}", "let x = 1;"];
        let first = highlight_block(Some("rust"), &aliases(), &lines);
        let second = highlight_block(Some("rust"), &aliases(), &lines);
        assert!(first.is_some());
        assert_eq!(first, second);
    }

    #[test]
    fn rust_block_roles() {
        let lines = [
            "fn main() {",
            "    let s = \"hi\"; // comment",
            "    let n = 42;",
            "    println!(\"{s}{n}\");",
            "}",
        ];
        let out = highlight_block(Some("rust"), &aliases(), &lines).expect("rust grammar");
        // The string literal on line 1 is a string role.
        assert!(
            out[1].iter().any(|&(_, _, r)| r == SyntaxRole::String),
            "expected a string role in {out:?}"
        );
        // The trailing `// comment` on line 1 is a comment role.
        assert!(
            out[1].iter().any(|&(_, _, r)| r == SyntaxRole::Comment),
            "expected a comment role in {out:?}"
        );
        // The numeric literal on line 2 is a number role.
        assert!(
            out[2].iter().any(|&(_, _, r)| r == SyntaxRole::Number),
            "expected a number role in {out:?}"
        );
        // Line 0 (`fn main`) classifies at least one token beyond the
        // default (the exact role depends on the grammar's scopes).
        assert!(
            out[0].iter().any(|&(_, _, r)| r != SyntaxRole::Default),
            "expected a classified role in {out:?}"
        );
    }

    #[test]
    fn segments_tile_each_line() {
        let lines = ["let x = 1;", "/* block", "   comment */", "fn f() {}"];
        let out = highlight_block(Some("rust"), &aliases(), &lines).expect("rust grammar");
        for (line, toks) in lines.iter().zip(out.iter()) {
            let mut pos = 0;
            for &(s, e, _) in toks {
                assert_eq!(s, pos, "gap/overlap in {line:?}");
                pos = e;
            }
            assert_eq!(pos, line.len(), "line {line:?} not fully covered");
        }
    }

    #[test]
    fn multi_line_comment_state_carries() {
        // A /* ... */ block comment spanning lines: the second line must
        // still be a comment (stateful highlighting, not per-line).
        let lines = ["/* start", "still comment */", "let x = 1;"];
        let out = highlight_block(Some("rust"), &aliases(), &lines).expect("rust grammar");
        assert!(
            out[1].iter().any(|&(_, _, r)| r == SyntaxRole::Comment),
            "multi-line comment state lost: {out:?}"
        );
        assert!(
            out[2].iter().any(|&(_, _, r)| r == SyntaxRole::Keyword),
            "line after comment should highlight: {out:?}"
        );
    }
}
