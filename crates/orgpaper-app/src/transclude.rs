//! `#+transclude:` directives: parse, resolve, read targets.
//!
//! A directive line is an ordinary (editable) Org line; the target
//! file's content renders below it as read-only display lines that
//! are never part of the buffer text (saving writes nothing but the
//! directive). The syntax follows org-transclusion's `#+transclude:`
//! keyword: a `file:` link plus `:lines`/`:src` properties. v1
//! supports exactly those two properties and plain `file:` links;
//! globs, id links, search options and the remaining org-transclusion
//! properties are deferred (DEFERRED.org).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use unicode_segmentation::UnicodeSegmentation;

use crate::syntax::SyntaxRole;

/// A parsed `#+transclude:` directive line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscludeDirective {
    /// The `file:` link path as written (tilde kept; resolved later).
    pub target: String,
    /// The whole `[[file:…]]`/`[[file=…]]` link span (description
    /// included), relative to the line start: the hover/ctrl+click
    /// hit region.
    pub link: (usize, usize),
    /// `:src <lang>` language token.
    pub lang: Option<String>,
    /// `:lines A-B` range: 1-based, both ends inclusive; open ends
    /// allowed (`A-` = to EOF, `-B` = from the start).
    pub range: Option<(Option<usize>, Option<usize>)>,
}

/// One display line of a transclude block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransLine {
    /// 1-based line number in the target file (what the gutter shows).
    pub number: usize,
    /// Line text without the trailing newline.
    pub text: String,
    /// Syntax-highlight spans `(byte start, byte end, role)` tiling
    /// `text`; empty when no grammar resolved (the line renders plain).
    pub hl: Vec<(usize, usize, SyntaxRole)>,
}

/// A resolved `#+transclude:` block: the directive line plus the
/// target content to render below it.
#[derive(Debug, Clone)]
pub struct TranscludeBlock {
    /// Directive line start (buffer byte offset).
    pub anchor: usize,
    /// Directive line end (excluding the newline).
    pub anchor_end: usize,
    /// The `[[file:…]]` link span (buffer byte offsets, description
    /// included): the hover/ctrl+click/RET hit region.
    pub link: (usize, usize),
    /// Resolved target path.
    pub path: PathBuf,
    /// The display lines (an unreadable target carries its single
    /// error line as the only entry).
    pub lines: Option<Vec<TransLine>>,
    /// `Some` when the target could not be read: the error line
    /// (also present as the sole display line).
    pub error: Option<String>,
}

/// A selection endpoint: a real buffer offset, or a position inside a
/// transclude block (block index in document order + line + grapheme
/// column within the line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    Real(usize),
    Virt {
        block: usize,
        line: usize,
        col: usize,
    },
}

/// A caret/anchor position inside a transclude block as the editor
/// stores it: keyed by the block's directive-line anchor (stable
/// across decoration rebuilds) rather than a block index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VPos {
    pub anchor: usize,
    pub line: usize,
    pub col: usize,
}

/// Resolve a stored [`VPos`] to an [`Endpoint`] against the current
/// block list; `None` when the directive line no longer exists.
pub fn vpos_to_endpoint(blocks: &[TranscludeBlock], v: &VPos) -> Option<Endpoint> {
    let block = blocks.iter().position(|b| b.anchor == v.anchor)?;
    Some(Endpoint::Virt {
        block,
        line: v.line,
        col: v.col,
    })
}

/// Cached target content, keyed by path. The stat stamp avoids
/// re-reading an unchanged file on every decorations rebuild (which
/// happens per keystroke); an external edit changes the stamp and
/// re-reads on the next check.
#[derive(Debug, Clone, Default)]
pub struct TransRead {
    pub stamp: (Option<SystemTime>, u64),
    /// Shared so re-reading a block on every decorations rebuild
    /// does not copy the whole target content.
    pub content: Option<std::sync::Arc<str>>,
}

pub type TransReadCache = HashMap<PathBuf, TransRead>;

/// Locate the `[[file:…]]`/`[[file=…]]` link inside a directive
/// line's remainder: `(start, end)` spanning the whole `[[…]]`
/// (description included), relative to `text`. `None` when the text
/// carries no file link (or an unterminated one). Shared by the
/// directive parser and the line styler so both agree on the span.
pub fn link_span(text: &str) -> Option<(usize, usize)> {
    let start = text.find("[[file:").or_else(|| text.find("[[file="))?;
    // Both schemes are seven bytes, so the link body starts at
    // `start + 7` either way.
    let body = start + 7;
    let end = text[body..].find("]]").map(|p| body + p + 2)?;
    Some((start, end))
}

/// The description inside a `[[file:…][desc]]` link: `(start, end)`
/// within the link's own text. `None` when the link carries no
/// (non-empty) description.
pub fn desc_span(link: &str) -> Option<(usize, usize)> {
    let start = link.find("][")? + 2;
    let end = link.len().checked_sub(2)?;
    (end > start).then_some((start, end))
}

/// Parse a `#+transclude:` line: the keyword (case-insensitive), a
/// `[[file:…]]` link (optional `[description]` dropped from the
/// target) and the `:lines`/`:src` properties. Other properties are
/// ignored. The whole link span (description included) is reported
/// relative to `line`. `None` when the line is not a transclude
/// directive or carries no usable `file:` link.
pub fn parse_directive(line: &str) -> Option<TranscludeDirective> {
    const KEY: &str = "#+transclude:";
    let t = line.trim_start();
    if !t.to_ascii_lowercase().starts_with(KEY) {
        return None;
    }
    // The link span stays relative to `line` (callers resolve it
    // against the line's buffer offset), so the trim and keyword
    // widths go back in.
    let prefix = (line.len() - t.len()) + KEY.len();
    let rest = &t[KEY.len()..];
    // `[[file:PATH]]` or `[[file=PATH]]`, optionally with a
    // `[description]`.
    let (link_start, link_end) = link_span(rest)?;
    let close = link_end - 2;
    let mut target = rest[link_start + 7..close].to_string();
    if let Some(desc_sep) = target.find("][") {
        target.truncate(desc_sep);
    }
    let target = target.trim().to_string();
    if target.is_empty() {
        return None;
    }
    let mut lang = None;
    let mut range = None;
    let mut toks = rest[link_end..].split_whitespace();
    while let Some(tok) = toks.next() {
        let (key, inline) = match tok.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (tok, None),
        };
        match key.to_ascii_lowercase().as_str() {
            ":src" => {
                let v = inline
                    .map(str::to_string)
                    .or_else(|| toks.next().map(str::to_string));
                if let Some(v) = v.filter(|v| !v.is_empty()) {
                    lang = Some(v);
                }
            }
            ":lines" => {
                let v = inline
                    .map(str::to_string)
                    .or_else(|| toks.next().map(str::to_string));
                if let Some(v) = v.as_deref() {
                    range = parse_range(v);
                }
            }
            _ => {}
        }
    }
    Some(TranscludeDirective {
        target,
        link: (prefix + link_start, prefix + link_end),
        lang,
        range,
    })
}

/// Parse a `:lines` value: `A-B`, `A-`, `-B` or a bare `A` (single
/// line). `None` for malformed values (the range is then ignored).
pub fn parse_range(v: &str) -> Option<(Option<usize>, Option<usize>)> {
    let v = v.trim();
    // An empty side is a valid open end; a non-empty side that does
    // not parse makes the whole value invalid (not an open end).
    let side = |s: &str| -> Option<Option<usize>> {
        if s.is_empty() {
            Some(None)
        } else {
            s.parse().ok().map(Some)
        }
    };
    if let Some((a, b)) = v.split_once('-') {
        let range = (side(a)?, side(b)?);
        match range {
            (Some(_), Some(_)) | (Some(_), None) | (None, Some(_)) => Some(range),
            _ => None,
        }
    } else {
        v.parse().ok().map(|n| (Some(n), Some(n)))
    }
}

/// Resolve a directive target: tilde-expanded; relative paths join
/// onto `base` (the buffer file's directory; `None` for scratch →
/// the working directory). The joined path is handed to the
/// filesystem as written: `.`/`..` components are resolved by the
/// OS, not collapsed lexically here, because a lexical pop across
/// a symlinked directory names a different file than the OS walk.
pub fn resolve_target(base: Option<&Path>, raw: &str) -> PathBuf {
    let expanded = orgpaper_service::config::expand_tilde_str(raw);
    if expanded.is_absolute() {
        expanded
    } else {
        let base = base
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        base.join(expanded)
    }
}

/// Language from the target's file extension, used when the directive
/// carries no `:src`. Unknown extensions (and `.org`, which v1 renders
/// plain) resolve to `None`.
pub fn lang_from_path(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?;
    let lang = match ext {
        "toml" => "toml",
        "rs" => "rust",
        "py" => "python",
        "js" => "javascript",
        "ts" => "typescript",
        "json" => "json",
        "yaml" | "yml" => "yaml",
        "sh" | "bash" | "zsh" => "bash",
        "c" | "h" => "c",
        "cpp" | "cc" | "hpp" => "cpp",
        "el" => "lisp",
        "sql" => "sql",
        "md" => "markdown",
        "rb" => "ruby",
        "go" => "go",
        "hs" => "haskell",
        "lua" => "lua",
        "nix" => "nix",
        "pl" => "perl",
        "php" => "php",
        "java" => "java",
        "kt" => "kotlin",
        "swift" => "swift",
        "css" => "css",
        "html" => "html",
        "xml" => "xml",
        "ini" | "cfg" => "ini",
        _ => return None,
    };
    Some(lang.to_string())
}

/// Split target content into numbered lines, applying the `:lines`
/// range (1-based, inclusive, open ends allowed). A trailing newline
/// does not add an empty final line.
pub fn slice_lines(
    content: &str,
    range: Option<(Option<usize>, Option<usize>)>,
) -> Vec<(usize, String)> {
    // Strip a CR left by CRLF line endings so it never reaches the
    // rendered lines or copied text.
    let mut all: Vec<(usize, String)> = content
        .split('\n')
        .enumerate()
        .map(|(i, l)| (i + 1, l.strip_suffix('\r').unwrap_or(l).to_string()))
        .collect();
    if content.ends_with('\n') {
        all.pop();
    }
    match range {
        None => all,
        Some((start, end)) => {
            let s = start.unwrap_or(1).max(1);
            let e = end.unwrap_or(usize::MAX);
            all.into_iter()
                .filter(|(n, _)| *n >= s && *n <= e)
                .collect()
        }
    }
}

/// Read a target through the cache: re-read only when the stat stamp
/// (mtime, length) changed since the last read.
pub fn read_target(path: &Path, cache: &mut TransReadCache) -> TransRead {
    let entry = cache.entry(path.to_path_buf()).or_default();
    let stamp = match std::fs::metadata(path) {
        Ok(m) => (m.modified().ok(), m.len()),
        Err(_) => (None, 0),
    };
    if entry.stamp != stamp {
        entry.stamp = stamp;
        // Lossy: the block is display-only, so a file with an
        // invalid UTF-8 byte still renders (its bad bytes become
        // replacement characters) instead of dropping the block.
        entry.content = std::fs::read(path)
            .ok()
            .map(|b| std::sync::Arc::<str>::from(String::from_utf8_lossy(&b).into_owned()));
    }
    entry.clone()
}

/// Build the block for one directive line: resolve the target, read
/// it through the cache, slice the `:lines` range and syntax-highlight
/// the result (`:src`, else the extension, else plain).
pub fn build_block(
    anchor: usize,
    anchor_end: usize,
    dir: &TranscludeDirective,
    base: Option<&Path>,
    cache: &mut TransReadCache,
    aliases: &BTreeMap<String, String>,
) -> TranscludeBlock {
    let path = resolve_target(base, &dir.target);
    let link = (anchor + dir.link.0, anchor + dir.link.1);
    let read = read_target(&path, cache);
    let Some(content) = read.content else {
        let error = format!("cannot read {}", path.display());
        // The error renders as one display line (number 0): carrying
        // it in `lines` keeps hit-testing, selection and copy
        // uniform with readable blocks; `error` still marks the
        // muted styling.
        return TranscludeBlock {
            anchor,
            anchor_end,
            link,
            path,
            lines: Some(vec![TransLine {
                number: 0,
                text: error.clone(),
                hl: Vec::new(),
            }]),
            error: Some(error),
        };
    };
    let numbered = slice_lines(&content, dir.range);
    let lang = dir.lang.clone().or_else(|| lang_from_path(&path));
    // Highlight the tab-expanded lines: the display expands tabs like
    // the editor's text lines (`\t` -> four spaces), so the highlight
    // offsets must match the expansion, not the raw text. The stored
    // `text` stays raw (copy fidelity).
    let display: Vec<String> = numbered.iter().map(|(_, l)| expand_tabs(l)).collect();
    let strs: Vec<&str> = display.iter().map(|s| s.as_str()).collect();
    let hl = lang
        .as_deref()
        .and_then(|l| crate::syntax::highlight_block(Some(l), aliases, &strs));
    let lines = numbered
        .into_iter()
        .enumerate()
        .map(|(i, (number, text))| TransLine {
            number,
            hl: hl
                .as_ref()
                .and_then(|h| h.get(i))
                .cloned()
                .unwrap_or_default(),
            text,
        })
        .collect();
    TranscludeBlock {
        anchor,
        anchor_end,
        link,
        path,
        lines: Some(lines),
        error: None,
    }
}

/// Display length of `text` after tab expansion (four spaces per tab).
pub fn display_len(text: &str) -> usize {
    text.len() + 3 * text.matches('\t').count()
}

/// Tab expansion for display (four spaces), matching the editor's
/// text-line expansion.
fn expand_tabs(s: &str) -> String {
    if s.contains('\t') {
        s.replace('\t', "    ")
    } else {
        s.to_string()
    }
}

/// Byte offset of the grapheme boundary `col` graphemes into `text`.
pub fn grapheme_byte(text: &str, col: usize) -> usize {
    text.grapheme_indices(true)
        .nth(col)
        .map(|(i, _)| i)
        .unwrap_or(text.len())
}

/// Grapheme count of `text[..byte]` (clamped to the text).
pub fn grapheme_count(text: &str, byte: usize) -> usize {
    text[..byte.min(text.len())].graphemes(true).count()
}

/// Order two selection endpoints in document order: a real offset
/// orders by itself; a virtual position sits between its block's
/// directive line end and the next line start (the newline between
/// them), so Real(anchor_end) < Virt and Virt < Real(anchor_end + 1).
pub fn order_endpoints(
    a: Endpoint,
    b: Endpoint,
    blocks: &[TranscludeBlock],
) -> (Endpoint, Endpoint) {
    let key = |e: Endpoint| -> (i64, i64, i64) {
        match e {
            Endpoint::Real(o) => (o as i64, i64::MIN, i64::MIN),
            Endpoint::Virt { block, line, col } => {
                let end = blocks.get(block).map(|b| b.anchor_end).unwrap_or(0);
                (end as i64, line as i64, col as i64)
            }
        }
    };
    let mut v = [a, b];
    v.sort_by_key(|e| key(*e));
    (v[0], v[1])
}

/// Assemble the copied text for a selection whose endpoints may sit
/// inside transclude blocks, in document order; virtual lines join
/// with newlines like the real lines they sit between. `blocks` are
/// the document's transclude blocks (sorted by anchor); `slice` reads
/// real buffer text. `None` when both endpoints are real (the caller
/// uses the plain buffer slice) or a virtual endpoint references a
/// missing block.
pub fn assemble_selection(
    anchor: Endpoint,
    head: Endpoint,
    blocks: &[TranscludeBlock],
    slice: impl Fn(usize, usize) -> String,
) -> Option<String> {
    if matches!(anchor, Endpoint::Real(_)) && matches!(head, Endpoint::Real(_)) {
        return None;
    }
    let (lo, hi) = order_endpoints(anchor, head, blocks);
    // Virtual line text from (block, line, col) to the line's end.
    let virt_from = |b: &TranscludeBlock, line: usize, col: usize| -> Vec<String> {
        b.lines
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .skip(line)
            .enumerate()
            .map(|(i, tl)| {
                if i == 0 {
                    tl.text[grapheme_byte(&tl.text, col)..].to_string()
                } else {
                    tl.text.clone()
                }
            })
            .collect()
    };
    // Virtual line text from the block's first line up to (line, col).
    let virt_to = |b: &TranscludeBlock, line: usize, col: usize| -> Vec<String> {
        b.lines
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .take(line + 1)
            .enumerate()
            .map(|(i, tl)| {
                if i == line {
                    tl.text[..grapheme_byte(&tl.text, col)].to_string()
                } else {
                    tl.text.clone()
                }
            })
            .collect()
    };
    let mut pieces: Vec<String> = Vec::new();
    fn push_real(pieces: &mut Vec<String>, real: String) {
        if !real.is_empty() {
            pieces.extend(real.split('\n').map(str::to_string));
        }
    }
    // Walk the document stream in order — real text up to a block's
    // directive-line end, the block's virtual lines, then the real
    // text after it — clipping the first/last touched blocks and
    // the real ends to the endpoints. Blocks strictly between the
    // endpoints contribute all their lines, so a selection spanning
    // several blocks copies every block it crosses.
    let (mut cursor, first_block, lo_virt) = match lo {
        Endpoint::Real(o) => (
            o,
            blocks
                .iter()
                .position(|b| b.anchor_end >= o)
                .unwrap_or(blocks.len()),
            None,
        ),
        Endpoint::Virt { block, line, col } => {
            (blocks.get(block)?.anchor_end + 1, block, Some((line, col)))
        }
    };
    let (last_block, hi_virt) = match hi {
        Endpoint::Real(o) => (
            blocks
                .iter()
                .position(|b| b.anchor_end >= o)
                .unwrap_or(blocks.len()),
            None,
        ),
        Endpoint::Virt { block, line, col } => (block + 1, Some((line, col))),
    };
    for bi in first_block..last_block {
        let b = blocks.get(bi)?;
        let is_first = bi == first_block;
        let is_last = bi + 1 == last_block;
        // Real text before this block's virtual lines (for the lo
        // block when the selection starts inside it, `cursor` sits
        // past the directive line and this emits nothing).
        if cursor < b.anchor_end {
            push_real(&mut pieces, slice(cursor, b.anchor_end));
        }
        let lines = b.lines.as_deref().unwrap_or(&[]);
        let full = |pieces: &mut Vec<String>| {
            pieces.extend(lines.iter().map(|tl| tl.text.clone()));
        };
        if is_first && is_last {
            match (lo_virt, hi_virt) {
                // One block: lines l1..l2 with both endpoints sliced
                // to their columns (l1 <= l2 by the sort).
                (Some((l1, c1)), Some((l2, c2))) => {
                    if l1 == l2 {
                        if let Some(tl) = lines.get(l1) {
                            let s = grapheme_byte(&tl.text, c1);
                            let e = grapheme_byte(&tl.text, c2).max(s);
                            pieces.push(tl.text[s..e].to_string());
                        }
                    } else {
                        if let Some(tl) = lines.get(l1) {
                            pieces.push(tl.text[grapheme_byte(&tl.text, c1)..].to_string());
                        }
                        for tl in lines.iter().skip(l1 + 1).take(l2 - l1 - 1) {
                            pieces.push(tl.text.clone());
                        }
                        if let Some(tl) = lines.get(l2) {
                            pieces.push(tl.text[..grapheme_byte(&tl.text, c2)].to_string());
                        }
                    }
                }
                (Some((l, c)), None) => pieces.extend(virt_from(b, l, c)),
                (None, Some((l, c))) => pieces.extend(virt_to(b, l, c)),
                (None, None) => full(&mut pieces),
            }
        } else if is_first {
            match lo_virt {
                Some((l, c)) => pieces.extend(virt_from(b, l, c)),
                None => full(&mut pieces),
            }
        } else if is_last {
            match hi_virt {
                Some((l, c)) => pieces.extend(virt_to(b, l, c)),
                None => full(&mut pieces),
            }
        } else {
            full(&mut pieces);
        }
        cursor = b.anchor_end + 1;
    }
    if let Endpoint::Real(o) = hi
        && cursor < o
    {
        push_real(&mut pieces, slice(cursor, o));
    }
    if pieces.is_empty() {
        return Some(String::new());
    }
    Some(pieces.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_directive() {
        let line = "#+transclude: [[file:./todo.toml]]";
        let d = parse_directive(line).unwrap();
        assert_eq!(d.target, "./todo.toml");
        assert_eq!(d.lang, None);
        assert_eq!(d.range, None);
        assert_eq!(&line[d.link.0..d.link.1], "[[file:./todo.toml]]");
    }

    #[test]
    fn parses_src_and_lines_and_description() {
        let line = "#+TRANSCLUDE: [[file:./main.rs][main]] :lines 5-30 :src rust";
        let d = parse_directive(line).unwrap();
        assert_eq!(d.target, "./main.rs");
        assert_eq!(d.lang.as_deref(), Some("rust"));
        assert_eq!(d.range, Some((Some(5), Some(30))));
        // The span covers the description too: the whole link is the
        // hit region.
        assert_eq!(&line[d.link.0..d.link.1], "[[file:./main.rs][main]]");
    }

    #[test]
    fn link_span_covers_both_schemes_and_indent() {
        // `[[file=…]]` variant.
        let line = "#+transclude: [[file=a.txt]] :lines=3";
        let d = parse_directive(line).unwrap();
        assert_eq!(&line[d.link.0..d.link.1], "[[file=a.txt]]");
        assert_eq!(desc_span(&line[d.link.0..d.link.1]), None);
        // An indented directive: the span stays line-relative.
        let line = "  #+transclude: [[file:a.txt]]";
        let d = parse_directive(line).unwrap();
        assert_eq!(&line[d.link.0..d.link.1], "[[file:a.txt]]");
    }

    #[test]
    fn desc_span_finds_the_description_only() {
        assert_eq!(desc_span("[[file:a.txt][my file]]"), Some((14, 21)));
        // No description, empty description: None.
        assert_eq!(desc_span("[[file:a.txt]]"), None);
        assert_eq!(desc_span("[[file:a.txt][]]"), None);
    }

    #[test]
    fn parses_open_ended_lines() {
        let d = parse_directive("#+transclude: [[file:a.txt]] :lines 7-").unwrap();
        assert_eq!(d.range, Some((Some(7), None)));
        let d = parse_directive("#+transclude: [[file:a.txt]] :lines -7").unwrap();
        assert_eq!(d.range, Some((None, Some(7))));
        let d = parse_directive("#+transclude: [[file=a.txt]] :lines=3").unwrap();
        assert_eq!(d.target, "a.txt");
        assert_eq!(d.range, Some((Some(3), Some(3))));
    }

    #[test]
    fn non_directive_lines_are_none() {
        assert_eq!(parse_directive("#+transclude: plain text"), None);
        assert_eq!(parse_directive("#+TITLE: x"), None);
        assert_eq!(parse_directive("body text"), None);
        assert_eq!(parse_directive("#+transclude: [[id:uuid]]"), None);
    }

    #[test]
    fn relative_targets_join_the_base_dir() {
        let base = Path::new("/home/u/.config/orgpaper");
        assert_eq!(
            resolve_target(Some(base), "./todo.toml"),
            Path::new("/home/u/.config/orgpaper/todo.toml")
        );
        assert_eq!(
            resolve_target(Some(base), "/abs/x.toml"),
            Path::new("/abs/x.toml")
        );
    }

    #[test]
    fn target_paths_join_without_lexical_normalization() {
        // `..` stays as written for the filesystem to resolve (a
        // lexical pop across a symlinked directory would name a
        // different file); `.` components compare equal either way.
        let base = Path::new("/home/u/org");
        assert_eq!(
            resolve_target(Some(base), "./agenda.org"),
            Path::new("/home/u/org/agenda.org")
        );
        assert_eq!(
            resolve_target(Some(base), "../org/agenda.org"),
            PathBuf::from("/home/u/org/../org/agenda.org")
        );
        assert_eq!(
            resolve_target(Some(base), "sub/./x.toml"),
            Path::new("/home/u/org/sub/x.toml")
        );
    }

    #[test]
    fn parse_range_rejects_non_numeric_sides() {
        // A malformed side invalidates the whole range instead of
        // silently becoming an open end.
        assert_eq!(parse_range("5-invalid"), None);
        assert_eq!(parse_range("invalid-5"), None);
        assert_eq!(parse_range("a-b"), None);
        assert_eq!(parse_range("-"), None);
        assert_eq!(parse_range(""), None);
        let d = parse_directive("#+transclude: [[file:a.txt]] :lines 5-invalid").unwrap();
        assert_eq!(d.range, None);
    }

    #[test]
    fn extension_infers_language() {
        assert_eq!(lang_from_path(Path::new("a.toml")).as_deref(), Some("toml"));
        assert_eq!(lang_from_path(Path::new("a.rs")).as_deref(), Some("rust"));
        assert_eq!(lang_from_path(Path::new("a.org")), None);
        assert_eq!(lang_from_path(Path::new("a")), None);
    }

    #[test]
    fn slice_lines_numbers_and_range() {
        let all = slice_lines("a\nb\nc\n", None);
        assert_eq!(
            all,
            vec![
                (1, "a".to_string()),
                (2, "b".to_string()),
                (3, "c".to_string())
            ]
        );
        let ranged = slice_lines("a\nb\nc\nd\n", Some((Some(2), Some(3))));
        assert_eq!(ranged, vec![(2, "b".to_string()), (3, "c".to_string())]);
        let open = slice_lines("a\nb\nc\n", Some((Some(3), None)));
        assert_eq!(open, vec![(3, "c".to_string())]);
        // CRLF content: no `\r` reaches the display lines.
        let crlf = slice_lines("a\r\nb\r\nc", None);
        assert_eq!(
            crlf,
            vec![
                (1, "a".to_string()),
                (2, "b".to_string()),
                (3, "c".to_string())
            ]
        );
    }

    #[test]
    fn grapheme_helpers() {
        assert_eq!(grapheme_byte("привіт", 2), 4);
        assert_eq!(grapheme_count("привіт", 4), 2);
        assert_eq!(grapheme_byte("abc", 99), 3);
    }

    fn block(anchor: usize, anchor_end: usize, lines: &[&str]) -> TranscludeBlock {
        TranscludeBlock {
            anchor,
            anchor_end,
            link: (anchor, anchor_end),
            path: PathBuf::from("x.toml"),
            lines: Some(
                lines
                    .iter()
                    .enumerate()
                    .map(|(i, l)| TransLine {
                        number: i + 1,
                        text: l.to_string(),
                        hl: Vec::new(),
                    })
                    .collect(),
            ),
            error: None,
        }
    }

    #[test]
    fn assemble_real_to_virtual() {
        let blocks = vec![block(10, 20, &["l1", "l2", "l3"])];
        let out = assemble_selection(
            Endpoint::Real(5),
            Endpoint::Virt {
                block: 0,
                line: 1,
                col: 2,
            },
            &blocks,
            |a, b| format!("{a}..{b}"),
        )
        .unwrap();
        assert_eq!(out, "5..20\nl1\nl2");
    }

    #[test]
    fn assemble_real_at_directive_end_has_no_leading_newline() {
        let blocks = vec![block(10, 20, &["l1"])];
        let out = assemble_selection(
            Endpoint::Real(20),
            Endpoint::Virt {
                block: 0,
                line: 0,
                col: 1,
            },
            &blocks,
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(out, "l");
    }

    #[test]
    fn assemble_virtual_to_real() {
        let blocks = vec![block(10, 20, &["l1", "l2"])];
        let out = assemble_selection(
            Endpoint::Virt {
                block: 0,
                line: 0,
                col: 1,
            },
            Endpoint::Real(50),
            &blocks,
            |a, b| format!("{a}..{b}"),
        )
        .unwrap();
        assert_eq!(out, "1\nl2\n21..50");
    }

    #[test]
    fn assemble_same_block_columns() {
        let blocks = vec![block(10, 20, &["abcd", "efgh"])];
        let out = assemble_selection(
            Endpoint::Virt {
                block: 0,
                line: 0,
                col: 1,
            },
            Endpoint::Virt {
                block: 0,
                line: 1,
                col: 2,
            },
            &blocks,
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(out, "bcd\nef");
    }

    #[test]
    fn assemble_cross_block_includes_between_lines() {
        let blocks = vec![block(0, 5, &["a1"]), block(10, 15, &["b1"])];
        let out = assemble_selection(
            Endpoint::Virt {
                block: 0,
                line: 0,
                col: 0,
            },
            Endpoint::Virt {
                block: 1,
                line: 0,
                col: 1,
            },
            &blocks,
            |a, b| format!("{a}..{b}"),
        )
        .unwrap();
        assert_eq!(out, "a1\n6..15\nb");
    }

    fn three_blocks() -> Vec<TranscludeBlock> {
        vec![
            block(0, 5, &["a1", "a2"]),
            block(30, 35, &["b1"]),
            block(60, 65, &["c1", "c2"]),
        ]
    }

    #[test]
    fn assemble_across_three_blocks_includes_the_middle_block() {
        let blocks = three_blocks();
        let lo = Endpoint::Virt {
            block: 0,
            line: 0,
            col: 0,
        };
        let hi = Endpoint::Virt {
            block: 2,
            line: 1,
            col: 1,
        };
        let expected = "a1\na2\n6..35\nb1\n36..65\nc1\nc";
        for (a, h) in [(lo, hi), (hi, lo)] {
            let out = assemble_selection(a, h, &blocks, |s, e| format!("{s}..{e}")).unwrap();
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn assemble_real_to_virtual_crosses_intermediate_blocks() {
        let blocks = three_blocks();
        let out = assemble_selection(
            Endpoint::Real(0),
            Endpoint::Virt {
                block: 2,
                line: 0,
                col: 1,
            },
            &blocks,
            |s, e| format!("{s}..{e}"),
        )
        .unwrap();
        assert_eq!(out, "0..5\na1\na2\n6..35\nb1\n36..65\nc");
    }

    #[test]
    fn assemble_virtual_to_real_crosses_intermediate_blocks() {
        let blocks = three_blocks();
        let out = assemble_selection(
            Endpoint::Virt {
                block: 0,
                line: 1,
                col: 1,
            },
            Endpoint::Real(100),
            &blocks,
            |s, e| format!("{s}..{e}"),
        )
        .unwrap();
        assert_eq!(out, "2\n6..35\nb1\n36..65\nc1\nc2\n66..100");
    }

    #[test]
    fn assemble_both_real_is_none() {
        let blocks = vec![block(0, 5, &["a1"])];
        assert_eq!(
            assemble_selection(Endpoint::Real(1), Endpoint::Real(9), &blocks, |_, _| {
                unreachable!()
            }),
            None
        );
    }
}
