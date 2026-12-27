use super::*;

pub(super) fn expand_tabs(s: &str) -> String {
    if s.contains('\t') {
        s.replace('\t', "    ")
    } else {
        s.to_string()
    }
}

/// Exact byte offset in `expanded` (= `expand_tabs(display)`) for the
/// byte offset `off` into `display`. Valid only when `off` is a char
/// boundary of `display`: a tab advances 4 bytes in the expansion,
/// every other char its own UTF-8 length. Returns None when `off` is
/// not reachable (mid-char). This replaces proportional rescaling,
/// which lands inside multi-byte chars whenever a tab (or any other
/// length-changing step) makes the two lengths differ — the crash in
/// crash_1.log (`в` at display bytes 11..13, mapped end 12).
pub(super) fn disp_offset_for_src(display: &str, expanded: &str, off: usize) -> Option<usize> {
    let mut src_pos = 0usize;
    let mut disp_pos = 0usize;
    for ch in display.chars() {
        if src_pos == off {
            return Some(disp_pos);
        }
        src_pos += ch.len_utf8();
        disp_pos += if ch == '\t' { 4 } else { ch.len_utf8() };
    }
    if src_pos == off && disp_pos == expanded.len() {
        return Some(disp_pos);
    }
    None
}

/// Start of the measurable prefix for a continuation line's
/// indent: `cont_indent` is (item_line_start, text_start), but when
/// the item's text begins on a later line (empty bullet line) that
/// range spans newlines — and GPUI's `shape_line` panics on
/// newlines (crash-2026-12-21). Measure only the final line's
/// segment (the text start's own indent) instead.
pub(super) fn cont_prefix_start(text: &str, pls: usize, pts: usize) -> usize {
    match text.get(pls..pts).and_then(|s| s.rfind('\n')) {
        Some(i) => pls + i + 1,
        None => pls,
    }
}

/// Continuation shift for a line whose actual leading whitespace
/// is `trimmed_chars` characters: the full item-prefix width
/// (`full_px`, for `ref_chars` prefix characters) scaled by the
/// fraction present. The usual case (`trimmed == ref`, what
/// org-fill and RET produce) keeps the text strictly under the
/// item text; deleting one leading space visibly shifts the
/// line left by one step instead of leaving the synthetic
/// indent unchanged. A zero reference (empty measurable prefix)
/// falls back to the full width.
pub(super) fn scaled_cont_px(full_px: f32, trimmed_chars: usize, ref_chars: usize) -> f32 {
    if ref_chars == 0 {
        full_px
    } else {
        full_px * trimmed_chars as f32 / ref_chars as f32
    }
}

/// Run lengths for `display` with every cumulative boundary snapped
/// down to a char boundary (and zero-length pieces dropped). The
/// final boundary always lands on `display.len()` so the lengths sum
/// to the shaped text. Defense in depth before `shape_line`: GPUI
/// slices the text at cumulative run ends and panics on mid-char cuts.
pub(super) fn sanitize_run_lens(display: &str, lens: &[usize]) -> Vec<usize> {
    if display.is_empty() {
        return Vec::new();
    }
    let mut bounds: Vec<usize> = Vec::with_capacity(lens.len());
    let mut cum = 0usize;
    for &l in lens {
        cum = (cum + l).min(display.len());
        bounds.push(if cum < display.len() {
            crate::buffer::clamp_boundary(display, cum)
        } else {
            cum
        });
    }
    match bounds.last_mut() {
        Some(last) => *last = display.len(),
        None => return vec![display.len()],
    }
    let mut out = Vec::with_capacity(bounds.len());
    let mut prev = 0usize;
    for b in bounds {
        if b > prev {
            out.push(b - prev);
            prev = b;
        }
    }
    if out.is_empty() {
        out.push(display.len());
    }
    out
}

/// How long after the last edit the word under the caret stays
/// unflagged, so a word is only underlined once its input looks
/// finished (pause, space, or caret moved away).
pub(super) const SPELL_QUIET: Duration = Duration::from_millis(600);

/// Misspellings to display: while the typing quiet period runs,
/// the one containing the caret (start..=end — caret at the word
/// end means its last letter was just typed) is hidden.
pub(super) fn spell_visible(
    spell: Vec<Misspelling>,
    caret: usize,
    quiet: bool,
) -> Vec<Misspelling> {
    if !quiet {
        return spell;
    }
    spell
        .into_iter()
        .filter(|m| !(m.start <= caret && caret <= m.end))
        .collect()
}

/// Shift misspelling ranges (byte offsets into the pre-edit text)
/// through one edit `(start, old_end, new_end)`: ranges ending at or
/// before the edit stay, ranges starting at or after the old edit
/// end shift by the length delta, and ranges overlapping the edit
/// are dropped (the post-quiet recheck re-adds them if still wrong).
/// An insertion exactly at a word's start shifts the word (typing
/// before it); one exactly at its end leaves it unchanged.
pub(super) fn remap_misspellings(
    spell: Vec<Misspelling>,
    edit: (usize, usize, usize),
) -> Vec<Misspelling> {
    let (s, oe, ne) = edit;
    let delta = ne as i64 - oe as i64;
    spell
        .into_iter()
        .filter_map(|mut m| {
            if m.end <= s {
                Some(m)
            } else if m.start >= oe {
                m.start = (m.start as i64 + delta).max(0) as usize;
                m.end = ((m.end as i64 + delta).max(m.start as i64)) as usize;
                Some(m)
            } else {
                None
            }
        })
        .collect()
}

/// Byte edit `(start, end, replacement)` that puts `line` into the
/// header cluster of `text`: replaces the first `#+SPELL_LANGUAGES:`
/// before the first heading (dropping duplicates via a whole-text
/// rewrite), or inserts after the last leading `#+KEY:` line, or at
/// offset 0 when there is none.
pub(super) fn spell_directive_edit(text: &str, line: &str) -> (usize, usize, String) {
    // (start, end-without-newline, next-start) per line.
    let mut lines: Vec<(usize, usize, usize)> = Vec::new();
    let mut off = 0usize;
    for piece in text.split_inclusive('\n') {
        let content_end = off + piece.len() - usize::from(piece.ends_with('\n'));
        lines.push((off, content_end, off + piece.len()));
        off += piece.len();
    }
    if text.is_empty() {
        lines.push((0, 0, 0));
    }
    let is_heading = |s: &str| s.starts_with("* ") || s.starts_with("*\t") || s.trim_end() == "*";
    let preamble_end = lines
        .iter()
        .find(|&&(s, e, _)| is_heading(&text[s..e]))
        .map(|&(s, _, _)| s)
        .unwrap_or(text.len());
    let spell_key = |s: &str| -> bool {
        let t = s.trim_start();
        let Some(rest) = t.strip_prefix("#+") else {
            return false;
        };
        match rest.split_once(':') {
            Some((k, _)) => k.trim().eq_ignore_ascii_case("SPELL_LANGUAGES"),
            None => false,
        }
    };
    let mut spell_lines: Vec<usize> = Vec::new();
    for (i, &(s, e, _)) in lines.iter().enumerate() {
        if e <= preamble_end && spell_key(&text[s..e]) {
            spell_lines.push(i);
        }
    }
    if spell_lines.len() == 1 {
        let (s, e, _) = lines[spell_lines[0]];
        return (s, e, line.to_string());
    }
    if spell_lines.len() > 1 {
        // Rare: rewrite the preamble, first directive replaced,
        // the rest dropped.
        let mut out = String::new();
        for (i, &(s, e, next)) in lines.iter().enumerate() {
            if spell_lines.contains(&i) {
                if i == spell_lines[0] {
                    out.push_str(line);
                    if next > e {
                        out.push('\n');
                    }
                }
                continue;
            }
            out.push_str(&text[s..next]);
        }
        return (0, text.len(), out);
    }
    // Insert after the last leading keyword line in the preamble.
    let mut insert_at = 0usize;
    for &(s, e, next) in &lines {
        if e > preamble_end {
            break;
        }
        let t = text[s..e].trim_start();
        if t.starts_with("#+") && t.contains(':') {
            insert_at = next;
        }
    }
    if insert_at == 0 {
        (0, 0, format!("{line}\n"))
    } else if text[..insert_at].ends_with('\n') {
        (insert_at, insert_at, format!("{line}\n"))
    } else {
        (insert_at, insert_at, format!("\n{line}\n"))
    }
}

pub(super) fn spell_splits(seg: &Seg, ranges: &[(usize, usize)]) -> Vec<(usize, usize, bool)> {
    // Overlapping source ranges for this segment, clamped to it.
    // Non-empty means the caller must take the byte-accurate
    // run-splitting path (which paints misspellings with a wavy
    // underline); the per-piece flags are informational there.
    ranges
        .iter()
        .filter(|&&(s, e)| e > seg.src_start && s < seg.src_end)
        .map(|&(s, e)| (s.max(seg.src_start), e.min(seg.src_end), true))
        .collect()
}

pub(super) fn src_to_disp(t: &TextVisual, offset: usize) -> usize {
    // Exact inverse of the disp->src table built at shape time
    // (per-char for plain segments, per-char proportional for
    // transformed ones — the same mapping click handling uses, so
    // caret, selection and clicks always agree). The previous
    // breakpoint interpolation computed
    // `(offset - s0) as f64 / (s1 - s0) * (d1 - d0)` and truncated
    // to `usize`: whenever the float product lands just below an
    // integer (e.g. 4/17*17 = 3.999…), the caret painted one
    // character short of its true position.
    let table = &t.disp_to_src;
    if table.len() <= 1 {
        return 0;
    }
    let offset = offset.max(t.src_start);
    table.partition_point(|&s| s < offset).min(table.len() - 1)
}

/// Everything follow-time link resolution needs about the link at
/// the caret, taken from the live parse (unsaved `#+LINK:` lines in
/// the buffer count, unlike a fresh read of the file).
pub struct LinkContext {
    pub start: usize,
    pub end: usize,
    /// Target as written in `raw_link()` form: bracket escapes
    /// resolved, angle brackets stripped, description excluded.
    pub raw_target: String,
    pub description: Option<String>,
    pub classified: orgcst::ClassifiedLink,
    /// `(key, template)` pairs from the document's `#+LINK:` lines.
    pub abbrevs: Vec<(String, String)>,
}

/// Ordered-list counter of a [`ListInfo`]: arabic (`1.`, `2)`) or
/// lettered (`a.`, `B)`), with its terminator (`.` or `)`). The
/// letter form increments within its case range, wrapping `z`/`Z`
/// back to `a`/`A`.
#[derive(Debug, Clone, Copy)]
pub(super) enum ListCounter {
    Num(u64, char),
    Letter(char, char),
}

impl ListCounter {
    fn next_marker(&self) -> String {
        match *self {
            ListCounter::Num(n, term) => format!("{}{} ", n + 1, term),
            ListCounter::Letter(c, term) => {
                let next = match c {
                    'a'..='y' | 'A'..='Y' => (c as u8 + 1) as char,
                    'z' => 'a',
                    'Z' => 'A',
                    _ => c,
                };
                format!("{next}{term} ")
            }
        }
    }
}

/// Parsed plain-list item on the caret's line (Org `org-return` input).
#[derive(Debug, Clone)]
pub struct ListInfo {
    pub line_start: usize,
    pub indent: String,
    /// Byte column (within the line) where item text starts.
    pub text_col: usize,
    pub checkbox: bool,
    pub content_empty: bool,
    pub(super) numbered: Option<ListCounter>,
    pub(super) bullet: Option<char>,
}

impl ListInfo {
    pub(super) fn next_item_prefix(&self) -> String {
        let marker = match (&self.numbered, self.bullet) {
            (Some(counter), _) => counter.next_marker(),
            (_, Some(b)) => format!("{b} "),
            _ => String::new(),
        };
        let checkbox = if self.checkbox { "[ ] " } else { "" };
        format!("\n{}{}{}", self.indent, marker, checkbox)
    }
}

/// Compute the insertion for Ctrl+RET: a same-level heading at the end
/// of the caret entry's subtree. Returns `(byte offset, text to insert)`
/// with the caret landing right after the inserted `*…* `.
pub fn heading_insert_after_subtree(text: &str, cfg: &CoreConfig, caret: usize) -> (usize, String) {
    let caret = caret.min(text.len());
    let path = std::path::Path::new("scratch.org");
    let entries = orgpaper_core::model::parse_entries(text, path, cfg);
    let mut current: Option<&orgpaper_core::model::Entry> = None;
    for e in &entries {
        if e.start <= caret {
            current = Some(e);
        }
    }
    let (insert_at, level) = match current {
        Some(e) => (e.subtree_end.min(text.len()), e.level),
        None => match entries.first() {
            // Before the first heading: insert above it at level 1.
            Some(first) => (first.start, 1),
            None => {
                let ls = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
                (ls, 1)
            }
        },
    };
    let stars = "*".repeat(level.max(1));
    let mut insert = String::new();
    if insert_at > 0 && !text[..insert_at].ends_with('\n') {
        insert.push('\n');
    }
    insert.push_str(&stars);
    insert.push(' ');
    // When content follows on the same logical line (the next
    // heading), terminate the new heading line; the caller places
    // the caret before this trailing newline.
    if insert_at < text.len() {
        insert.push('\n');
    }
    (insert_at, insert)
}

/// The replacement text for swapping two adjacent sibling subtrees:
/// `a` is the earlier span, `b` the later one, and the result replaces
/// `text[a.0..b.1]` with the later subtree followed by the earlier one
/// (the gap slice between them stays in place between the two). A
/// newline is inserted at a seam that would otherwise glue two lines
/// together: the later subtree can end without one at EOF while the
/// gap is empty because the earlier subtree's range already includes
/// its trailing newline.
pub(super) fn swapped_sibling_span(text: &str, a: (usize, usize), b: (usize, usize)) -> String {
    let later = &text[b.0..b.1];
    let middle = &text[a.1..b.0];
    let earlier = &text[a.0..a.1];
    let mut out = String::with_capacity(b.1 - a.0 + 2);
    out.push_str(later);
    if !later.is_empty() && !later.ends_with('\n') && !middle.starts_with('\n') {
        out.push('\n');
    }
    out.push_str(middle);
    out.push_str(earlier);
    if !earlier.is_empty() && !earlier.ends_with('\n') {
        let suffix = &text[b.1..];
        if !suffix.is_empty() && !suffix.starts_with('\n') {
            out.push('\n');
        }
    }
    out
}

pub(super) fn is_heading_line(line: &str) -> bool {
    // Org headings start in column 0; an indented `* ` is a list
    // bullet, not a heading.
    line.starts_with('*')
        && line
            .trim_start_matches('*')
            .chars()
            .next()
            .map(|c| c == ' ' || c == '\t')
            .unwrap_or(true)
}

/// Scan upwards for the list item owning a continuation line.
pub fn list_parent_item(text: &str, caret: usize) -> Option<ListInfo> {
    let caret = caret.min(text.len());
    // The caret's own line being a heading cannot be a continuation.
    {
        let ls = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let le = text[caret..]
            .find('\n')
            .map(|i| caret + i)
            .unwrap_or(text.len());
        if is_heading_line(&text[ls..le]) {
            return None;
        }
    }
    let mut line_end = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
    // Start from the previous line.
    if line_end == 0 {
        return None;
    }
    let cur_indent = {
        let cur_line_start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let cur_line = &text[cur_line_start..];
        cur_line.len() - cur_line.trim_start_matches([' ', '\t']).len()
    };
    for _ in 0..200 {
        if line_end == 0 {
            return None;
        }
        let prev_end = line_end - 1; // the '\n'
        let prev_start = text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let prev_line = &text[prev_start..prev_end];
        if prev_line.trim().is_empty() {
            // Blank lines can sit inside an item; keep scanning a bit.
            line_end = prev_start;
            continue;
        }
        // A heading starts a new entry: the item above it does not
        // own this line (Alt+RET in a heading must not insert an item
        // from the previous entry's list).
        if is_heading_line(prev_line) {
            return None;
        }
        if let Some(info) = list_item_at(text, prev_start) {
            // The caret's line owns this item only when it is
            // indented past the item's marker (a real continuation).
            // At or left of the marker level the user has returned
            // to the normal paragraph level after the list: RET
            // there is a plain newline, not an indented
            // continuation. Keep scanning upward so an outer item
            // (nested lists) can still own the line.
            if cur_indent > info.indent.len() {
                return Some(info);
            }
            line_end = prev_start;
            continue;
        }
        let indent = prev_line.len() - prev_line.trim_start_matches([' ', '\t']).len();
        if indent < cur_indent {
            return None;
        }
        line_end = prev_start;
    }
    None
}

pub fn list_item_at(text: &str, caret: usize) -> Option<ListInfo> {
    let caret = caret.min(text.len());
    let line_start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = text[caret..]
        .find('\n')
        .map(|i| caret + i)
        .unwrap_or(text.len());
    let line = &text[line_start..line_end];
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    let indent = &line[..i];
    let rest = &line[i..];
    let (marker_len, numbered, bullet) = if rest.starts_with("- ") {
        (2usize, None, Some('-'))
    } else if rest.starts_with("+ ") {
        (2usize, None, Some('+'))
    } else if rest.starts_with("* ") && i > 0 {
        // `*` is a bullet only when indented; in column 0 it is a
        // heading (see `is_heading_line`).
        (2usize, None, Some('*'))
    } else {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let counter: String = if !digits.is_empty() {
            digits
        } else {
            match rest.chars().next() {
                Some(c) if c.is_ascii_alphabetic() => c.to_string(),
                _ => return None,
            }
        };
        let after_c = &rest[counter.len()..];
        let term = if after_c.starts_with(". ") {
            '.'
        } else if after_c.starts_with(") ") {
            ')'
        } else {
            return None;
        };
        let counter = if let Ok(n) = counter.parse::<u64>() {
            ListCounter::Num(n, term)
        } else {
            ListCounter::Letter(counter.chars().next()?, term)
        };
        (counter_len(counter) + 2, Some(counter), None)
    };
    fn counter_len(c: ListCounter) -> usize {
        match c {
            ListCounter::Num(n, _) => n.to_string().len(),
            ListCounter::Letter(_, _) => 1,
        }
    }
    let after_marker = &rest[marker_len..];
    // Counter cookie (`[@3] ` / `[@a] `) right after the marker: it
    // occupies text column like a checkbox, but is not one.
    let (cookie_len, after_cookie) = match after_marker.strip_prefix("[@") {
        Some(r) => match r.find("] ") {
            Some(j) if j > 0 && r[..j].chars().all(|c| c.is_ascii_alphanumeric()) => {
                (j + 4, &after_marker[j + 4..])
            }
            _ => (0, after_marker),
        },
        None => (0, after_marker),
    };
    let (checkbox, content) = if let Some(c) = after_cookie.strip_prefix("[ ] ") {
        (true, c)
    } else if let Some(c) = after_cookie.strip_prefix("[X] ") {
        (true, c)
    } else if let Some(c) = after_cookie.strip_prefix("[-] ") {
        (true, c)
    } else {
        (false, after_cookie)
    };
    Some(ListInfo {
        line_start,
        indent: indent.to_string(),
        text_col: i + marker_len + cookie_len + if checkbox { 4 } else { 0 },
        checkbox,
        content_empty: content.trim().is_empty(),
        numbered,
        bullet,
    })
}

/// Plain RET inside a list as a single `(start, end, replacement)`
/// edit (the caret lands after the replacement): a non-empty item
/// or continuation continues at the item's text column; an empty
/// direct item ends the list by dropping its marker; an empty
/// continuation line (the line RET itself created under the item
/// text) also ends that list level — the whitespace-only line drops
/// back to the item's base indent and RET opens a fresh line there,
/// so a second empty RET steps out one more level. `None` outside
/// lists (plain newline). `sel` is the selection being replaced,
/// clamped into the line being edited.
pub(super) fn newline_replacement(
    text: &str,
    caret: usize,
    sel: (usize, usize),
) -> Option<(usize, usize, String)> {
    let caret = caret.min(text.len());
    let (sel_a, sel_b) = (
        sel.0.min(text.len()).min(sel.1.min(text.len())),
        sel.1.min(text.len()).max(sel.0.min(text.len())),
    );
    let direct = list_item_at(text, caret);
    let info = direct.clone().or_else(|| list_parent_item(text, caret))?;
    let cont = format!("\n{}", " ".repeat(info.text_col));
    if let Some(d) = direct {
        if d.content_empty && caret >= d.line_start + d.text_col {
            // End the list: drop the marker (and anything typed
            // after it on this line), newline at base indent.
            let bullet_start = d.line_start + d.indent.len();
            return Some((bullet_start, caret.max(sel_b), format!("\n{}", d.indent)));
        }
        return Some((sel_a, sel_b, cont));
    }
    // Continuation line of `info`.
    let line_start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = text[caret..]
        .find('\n')
        .map(|i| caret + i)
        .unwrap_or(text.len());
    if text[line_start..line_end].trim().is_empty() && caret >= line_start + info.indent.len() {
        // Empty continuation: end this list level (no marker on
        // this line to drop — the line itself dedents).
        return Some((
            line_start,
            line_end.max(sel_b),
            format!("{}\n{}", info.indent, info.indent),
        ));
    }
    Some((sel_a, sel_b, cont))
}

/// Diff range between two texts: (start, old_end, new_end) of the
/// first differing region, snapped to char boundaries of `new`.
pub(super) fn changed_range(old: &str, new: &str) -> Option<(usize, usize, usize)> {
    let minlen = old.len().min(new.len());
    let mut p = 0usize;
    while p < minlen && old.as_bytes()[p] == new.as_bytes()[p] {
        p += 1;
    }
    while p > 0 && !new.is_char_boundary(p) {
        p -= 1;
    }
    let mut suf = 0usize;
    while suf < minlen - p
        && old.as_bytes()[old.len() - 1 - suf] == new.as_bytes()[new.len() - 1 - suf]
    {
        suf += 1;
    }
    while suf > 0 && !new.is_char_boundary(new.len() - suf) {
        suf -= 1;
    }
    let oe = old.len() - suf;
    let ne = new.len() - suf;
    if p == oe && p == ne {
        None
    } else {
        Some((p, oe, ne))
    }
}

/// Whether a changed region is big enough to goggle-highlight:
/// more than one character total across the old and new segments
/// (deleting a single multi-byte letter does not count).
pub(super) fn goggle_worthy(old_seg: &str, new_seg: &str) -> bool {
    old_seg.chars().count() + new_seg.chars().count() > 1
}

/// Word boundaries around `offset` (alphanumeric + underscore, with
/// internal apostrophes kept: `don't` is one word).
pub(super) fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Byte offset just past the next word (M-f target): skip non-word
/// chars, then the word itself.
pub fn word_forward_pos(text: &str, pos: usize) -> usize {
    let pos = pos.min(text.len());
    let mut it = text[pos..].char_indices().peekable();
    while let Some(&(_, c)) = it.peek() {
        if is_word_char(c) {
            break;
        }
        it.next();
    }
    while let Some(&(_, c)) = it.peek() {
        if !is_word_char(c) {
            break;
        }
        it.next();
    }
    match it.peek() {
        Some(&(i, _)) => pos + i,
        None => text.len(),
    }
}

/// Byte offset of the start of the previous word (M-b target): skip
/// non-word chars backward, then the word itself.
pub fn word_backward_pos(text: &str, pos: usize) -> usize {
    let pos = pos.min(text.len());
    let mut idx = pos;
    // Skip non-word chars backward.
    while idx > 0 {
        let prev = text[..idx].chars().next_back().unwrap();
        if is_word_char(prev) {
            break;
        }
        idx -= prev.len_utf8();
    }
    // Skip the word backward.
    while idx > 0 {
        let prev = text[..idx].chars().next_back().unwrap();
        if !is_word_char(prev) {
            break;
        }
        idx -= prev.len_utf8();
    }
    idx
}

/// `(line_start, line_end)` of the logical line containing `pos`
/// (`line_end` excludes the newline).
pub(super) fn logical_line_bounds(text: &str, pos: usize) -> (usize, usize) {
    let pos = pos.min(text.len());
    let start = text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let end = text[pos..]
        .find('\n')
        .map(|i| pos + i)
        .unwrap_or(text.len());
    (start, end)
}

pub(super) fn line_is_blank(text: &str, start: usize, end: usize) -> bool {
    text[start..end].trim().is_empty()
}

/// Start of the blank-line-delimited paragraph containing `pos`.
pub(super) fn paragraph_start_before(text: &str, pos: usize) -> usize {
    let (mut start, _) = logical_line_bounds(text, pos);
    while start > 0 {
        let prev_end = start - 1; // index of the '\n'
        let prev_start = text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
        if line_is_blank(text, prev_start, prev_end) {
            break;
        }
        start = prev_start;
    }
    start
}

/// Ctrl+Up target: paragraph start when past it, else the start of
/// the previous paragraph (0 when there is none).
pub fn prev_paragraph_pos(text: &str, caret: usize) -> usize {
    let caret = caret.min(text.len());
    let cur_start = paragraph_start_before(text, caret);
    if caret > cur_start {
        return cur_start;
    }
    let mut pos = cur_start;
    while pos > 0 {
        let prev_end = pos - 1;
        let prev_start = text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
        if !line_is_blank(text, prev_start, prev_end) {
            return paragraph_start_before(text, prev_start);
        }
        pos = prev_start;
    }
    0
}

/// Ctrl+Down target: start of the next paragraph (buffer end when
/// there is none).
pub fn next_paragraph_pos(text: &str, caret: usize) -> usize {
    let caret = caret.min(text.len());
    let (_, mut end) = logical_line_bounds(text, caret);
    // Walk to the end of the current paragraph.
    loop {
        if end >= text.len() {
            return text.len();
        }
        let next_start = end + 1;
        let next_end = text[next_start..]
            .find('\n')
            .map(|i| next_start + i)
            .unwrap_or(text.len());
        if line_is_blank(text, next_start, next_end) {
            break;
        }
        end = next_end;
    }
    // Skip blank lines to the next paragraph's first line.
    let mut start = end + 1;
    loop {
        if start >= text.len() {
            return text.len();
        }
        let le = text[start..]
            .find('\n')
            .map(|i| start + i)
            .unwrap_or(text.len());
        if !line_is_blank(text, start, le) {
            return start;
        }
        start = le + 1;
    }
}

/// Word range ending at or before `pos` (for transpose-words).
pub(super) fn word_range_before(text: &str, pos: usize) -> Option<(usize, usize)> {
    let mut idx = pos.min(text.len());
    while idx > 0 {
        let prev = text[..idx].chars().next_back()?;
        if is_word_char(prev) {
            break;
        }
        idx -= prev.len_utf8();
    }
    let end = idx;
    if end == 0 {
        return None;
    }
    let start = word_backward_pos(text, end);
    if start >= end {
        None
    } else {
        Some((start, end))
    }
}

/// Word range starting at or after `pos` (for transpose-words).
pub(super) fn word_range_after(text: &str, pos: usize) -> Option<(usize, usize)> {
    let start = word_forward_pos(text, pos);
    // word_forward_pos lands past the word; recompute its start by
    // scanning back from there.
    let s = word_backward_pos(text, start);
    if s >= start { None } else { Some((s, start)) }
}

/// Whether a plain-text line may take part in a filled paragraph:
/// not blank, not a heading/keyword/table/drawer line, and not a
/// list item line of its own.
pub(super) fn fillable_line(line: &str) -> bool {
    let t = line.trim_start();
    if t.is_empty() {
        return false;
    }
    if t.starts_with('*') || t.starts_with('#') || t.starts_with('|') {
        return false;
    }
    if t.starts_with("- ") || t.starts_with("+ ") {
        return false;
    }
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty()
        && (t[digits.len()..].starts_with(". ") || t[digits.len()..].starts_with(") "))
    {
        return false;
    }
    if t.starts_with(':') || (t.len() >= 3 && t.chars().all(|c| c == '-')) {
        return false;
    }
    true
}

/// Wrap `words` to `width` columns: the first line carries
/// `first_prefix`, wrapped lines `cont_prefix` (equal for plain
/// paragraphs; the bullet prefix vs. text-column spaces for a
/// list item). A word longer than the width gets its own line.
pub(super) fn fill_wrapped(
    words: &[String],
    first_prefix: &str,
    cont_prefix: &str,
    width: usize,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::from(first_prefix);
    let mut fresh = true;
    for w in words {
        if fresh {
            cur.push_str(w);
            fresh = false;
        } else if cur.chars().count() + 1 + w.chars().count() > width {
            lines.push(cur);
            cur = format!("{cont_prefix}{w}");
        } else {
            cur.push(' ');
            cur.push_str(w);
        }
    }
    if !words.is_empty() {
        lines.push(cur);
    }
    lines.join("\n")
}

/// M-q on a list item: the filled replacement for the paragraph in
/// `info`'s item containing `caret`, as `(start, end, replacement)`
/// in `text` — `None` when the paragraph has fewer than two words.
/// The paragraph is the bullet line plus the continuation lines
/// aligned at the item text column (or at the caret line's own
/// indent) around the caret: blank lines, headings, other items
/// and deeper-indented (nested) lines bound it. When the caret's
/// paragraph does not include the bullet line (a later paragraph
/// of the item, after a blank line), every line gets the
/// text-column indent.
pub(super) fn list_paragraph_fill(
    text: &str,
    caret: usize,
    info: &ListInfo,
) -> Option<(usize, usize, String)> {
    let (caret_ls, caret_le) = line_range_at(text, caret);
    let caret_line = &text[caret_ls..caret_le];
    let caret_indent = caret_line.len() - caret_line.trim_start_matches([' ', '\t']).len();
    let continues = |ls: usize, le: usize| -> bool {
        let line = &text[ls..le];
        let ind = line.len() - line.trim_start_matches([' ', '\t']).len();
        ind > info.indent.len()
            && (ind == info.text_col || ind == caret_indent)
            && fillable_line(line)
            && !is_heading_line(line)
            && list_item_at(text, ls).is_none()
    };
    let mut start = caret_ls;
    let mut first_is_bullet = caret_ls == info.line_start;
    while start > 0 {
        let prev_end = start - 1;
        let prev_start = text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
        if prev_start == info.line_start {
            start = prev_start;
            first_is_bullet = true;
            break;
        }
        if !continues(prev_start, prev_end) {
            break;
        }
        start = prev_start;
    }
    let mut end = caret_le;
    while end < text.len() {
        let next_start = end + 1;
        let next_end = text[next_start..]
            .find('\n')
            .map(|i| next_start + i)
            .unwrap_or(text.len());
        if !continues(next_start, next_end) {
            break;
        }
        end = next_end;
    }
    let cont_prefix = " ".repeat(info.text_col);
    let (fill_from, first_prefix) = if first_is_bullet {
        let text_start = info.line_start + info.text_col;
        (text_start, text[info.line_start..text_start].to_string())
    } else {
        (start, cont_prefix.clone())
    };
    let words = fill_tokens(&text[fill_from..end]);
    if words.len() < 2 {
        return None;
    }
    let replacement = fill_wrapped(&words, &first_prefix, &cont_prefix, 72);
    Some((start, end, replacement))
}

/// Fill tokens: whitespace-separated words, except Org links
/// (`[[...]]`, description may contain spaces) and timestamps
/// (`<...>`, `[...]`) stay whole so fill never breaks inside them.
pub(super) fn fill_tokens(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0usize;
    let bytes = text.as_bytes();
    while i < text.len() {
        while i < text.len() && (bytes[i] == b' ' || bytes[i] == b'\t' || bytes[i] == b'\n') {
            i += 1;
        }
        if i >= text.len() {
            break;
        }
        let rest = &text[i..];
        let special_end = if rest.starts_with("[[") {
            Some(rest.find("]]").map(|j| i + j + 2).unwrap_or(text.len()))
        } else if rest.starts_with('<') {
            Some(rest.find('>').map(|j| i + j + 1).unwrap_or(text.len()))
        } else if rest.starts_with('[')
            && rest[1..]
                .chars()
                .next()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false)
        {
            Some(rest.find(']').map(|j| i + j + 1).unwrap_or(text.len()))
        } else {
            None
        };
        let end = match special_end {
            Some(mut e) => {
                // Trailing punctuation attached to the closing
                // bracket (`[[…]],`, `<…>.`) is part of the same
                // whitespace-delimited token: extend to the next
                // whitespace instead of rejoining it with a space.
                while e < text.len() {
                    match text[e..].chars().next() {
                        Some(c) if !c.is_whitespace() => e += c.len_utf8(),
                        _ => break,
                    }
                }
                e
            }
            None => match rest.find(|c: char| c.is_whitespace()) {
                Some(j) => i + j,
                None => text.len(),
            },
        };
        out.push(text[i..end].to_string());
        i = end;
    }
    out
}

/// Global Emacs kill ring (most recent first), shared across buffers.
pub(super) fn kill_ring() -> &'static Mutex<VecDeque<String>> {
    static RING: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    RING.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// Last text WE wrote to the system clipboard; external changes are
/// synced into the kill ring on yank (Emacs clipboard integration).
pub(super) fn clipboard_snapshot() -> &'static Mutex<Option<String>> {
    static SNAP: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    SNAP.get_or_init(|| Mutex::new(None))
}

pub(super) fn set_clipboard(cx: &mut App, text: &str) {
    if let Ok(mut snap) = clipboard_snapshot().lock() {
        *snap = Some(text.to_string());
    }
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
}

/// If the system clipboard holds text we didn't put there, push it
/// onto the kill ring so C-y yanks it (paste from other apps).
pub(super) fn sync_external_clipboard(cx: &mut App) {
    let Some(item) = cx.read_from_clipboard() else {
        return;
    };
    let Some(text) = item.text() else { return };
    if text.is_empty() {
        return;
    }
    let ours = clipboard_snapshot()
        .lock()
        .map(|s| s.clone())
        .unwrap_or(None);
    if ours.as_deref() == Some(text.as_str()) {
        return;
    }
    if let Ok(mut snap) = clipboard_snapshot().lock() {
        *snap = Some(text.clone());
    }
    ring_push(text, false);
}

/// Copy text to the kill ring and the system clipboard (shared
/// with the minibuffer's copy/cut/yank keys).
pub(crate) fn copy_to_kill_ring(cx: &mut App, text: &str) {
    ring_push(text.to_string(), false);
    set_clipboard(cx, text);
}

/// Kill-ring head for yank, after syncing an external clipboard
/// into the ring (shared with the minibuffer's C-y).
pub(crate) fn yank_head(cx: &mut App) -> Option<String> {
    sync_external_clipboard(cx);
    ring_snapshot().into_iter().next()
}

pub(super) fn ring_push(text: String, append: bool) {
    if text.is_empty() {
        return;
    }
    let mut ring = kill_ring().lock().unwrap_or_else(|p| p.into_inner());
    if append {
        if let Some(front) = ring.front_mut() {
            front.push_str(&text);
            return;
        }
    }
    ring.push_front(text);
    while ring.len() > 60 {
        ring.pop_back();
    }
}

pub(super) fn ring_snapshot() -> Vec<String> {
    kill_ring()
        .lock()
        .map(|r| r.iter().cloned().collect())
        .unwrap_or_default()
}

pub fn word_range_at(text: &str, offset: usize) -> (usize, usize) {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let idx = chars
        .iter()
        .position(|(i, _)| *i >= offset)
        .unwrap_or(chars.len());
    let mut start = offset.min(text.len());
    let mut end = start;
    let mut i = idx;
    while i > 0 {
        let (pos, c) = chars[i - 1];
        if is_word(c) || (c == '\'' && i >= 2 && is_word(chars[i - 2].1)) {
            start = pos;
            i -= 1;
        } else {
            break;
        }
    }
    let mut j = idx;
    while j < chars.len() {
        let (pos, c) = chars[j];
        if is_word(c) || (c == '\'' && j + 1 < chars.len() && is_word(chars[j + 1].1) && j > idx) {
            end = pos + c.len_utf8();
            j += 1;
        } else {
            break;
        }
    }
    // Clicking just past a word (on its trailing boundary) selects it;
    // but never recurse when the neighbour is not a word char (that
    // would loop on spaces/punctuation — stack overflow in src blocks).
    if start == end {
        let next_is_word = text[end..]
            .chars()
            .next()
            .map(|c| is_word(c))
            .unwrap_or(false);
        if next_is_word && end < text.len() {
            return word_range_at(text, end);
        }
        let prev_is_word = start > 0
            && text[..start]
                .chars()
                .next_back()
                .map(|c| is_word(c))
                .unwrap_or(false);
        if prev_is_word && start > 0 {
            return word_range_at(text, start - 1);
        }
    }
    (start, end)
}

/// Logical line range (excluding the newline) containing `offset`.
pub fn line_range_at(text: &str, offset: usize) -> (usize, usize) {
    let start = text[..offset.min(text.len())]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let end = text[offset.min(text.len())..]
        .find('\n')
        .map(|i| offset + i)
        .unwrap_or(text.len());
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::swapped_sibling_span;

    fn span(text: &str, start_marker: &str, end: usize) -> (usize, usize) {
        (text.find(start_marker).unwrap(), end)
    }

    #[test]
    fn swap_at_eof_without_trailing_newline_keeps_lines_separate() {
        // The later subtree ends at EOF with no trailing newline, and
        // the earlier subtree's span already includes its own trailing
        // newline (so the gap slice is empty): the swap must not glue
        // the two subtrees onto one line.
        let text = "* Sibling A\n** Child A\n* Sibling B\n** Child B";
        let a = span(text, "* Sibling A", text.find("* Sibling B").unwrap());
        let b = (a.1, text.len());
        assert_eq!(
            swapped_sibling_span(text, a, b),
            "* Sibling B\n** Child B\n* Sibling A\n** Child A\n"
        );
    }

    #[test]
    fn swap_mid_document_preserves_following_content() {
        let text = "* Sibling A\n** Child A\n* Sibling B\n** Child B\n* Third\n";
        let b_start = text.find("* Sibling B").unwrap();
        let b_end = text.find("* Third").unwrap();
        let swapped = swapped_sibling_span(text, (0, b_start), (b_start, b_end));
        let full = format!("{swapped}{}", &text[b_end..]);
        assert_eq!(
            full,
            "* Sibling B\n** Child B\n* Sibling A\n** Child A\n* Third\n"
        );
    }

    #[test]
    fn swap_with_gap_newline_does_not_double_it() {
        // Spans that exclude the trailing newline: the gap slice
        // supplies the separator, no extra newline is added.
        let text = "* Sibling A\n** Child A\n* Sibling B\n** Child B";
        let a_start = 0;
        let a_end = text.find("* Sibling B").unwrap() - 1;
        let b_start = a_end + 1;
        let swapped = swapped_sibling_span(text, (a_start, a_end), (b_start, text.len()));
        assert_eq!(swapped, "* Sibling B\n** Child B\n* Sibling A\n** Child A");
    }

    #[test]
    fn swap_preserves_trailing_blank_lines_of_earlier_subtree() {
        let text = "* A\n\n\n* B\n";
        let b_start = text.find("* B").unwrap();
        let swapped = swapped_sibling_span(text, (0, b_start), (b_start, text.len()));
        assert_eq!(swapped, "* B\n* A\n\n\n");
    }
}
