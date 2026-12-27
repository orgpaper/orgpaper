//! Editor buffer model: plain source text + selection + undo.
//!
//! The buffer is the editor-side mirror of a file (or the in-memory
//! `*scratch*`). Decorations/shaping live in the editor view; undo here
//! is snapshot-based with typing coalescing (Org files are small enough
//! that snapshots are fine for v1; a rope switch is a later optimization).

use std::path::PathBuf;
use std::time::Instant;

use orgpaper_core::ops::Edited;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    New,
    Coalesce,
}

#[derive(Debug, Clone)]
struct UndoEntry {
    text: String,
    anchor: usize,
    head: usize,
}

#[derive(Debug, Clone)]
pub struct Buffer {
    pub id: usize,
    /// `None` = scratch/untitled (never prompted to save on quit).
    pub path: Option<PathBuf>,
    /// Display name for path-less buffers other than `*scratch*`
    /// (e.g. the generated init.org example buffer).
    pub name_override: Option<String>,
    pub text: String,
    saved_text: String,
    pub saved_hash: Option<u64>,
    /// Selection anchor / caret, byte offsets.
    pub anchor: usize,
    pub head: usize,
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    last_edit: Option<Instant>,
    break_next_group: bool,
}

impl Buffer {
    pub fn new_scratch(id: usize) -> Buffer {
        Buffer {
            id,
            path: None,
            name_override: None,
            text: String::new(),
            saved_text: String::new(),
            saved_hash: None,
            anchor: 0,
            head: 0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_edit: None,
            break_next_group: true,
        }
    }

    /// Path-less buffer with pre-filled text (saved state = the
    /// text, so it starts clean; saving prompts for a file like any
    /// scratch buffer).
    pub fn new_named_scratch(id: usize, name: String, text: String) -> Buffer {
        Buffer {
            id,
            path: None,
            name_override: Some(name),
            saved_text: text.clone(),
            text,
            saved_hash: None,
            anchor: 0,
            head: 0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_edit: None,
            break_next_group: true,
        }
    }

    pub fn from_file(id: usize, path: PathBuf, text: String, hash: u64) -> Buffer {
        Buffer {
            id,
            path: Some(path),
            name_override: None,
            saved_text: text.clone(),
            text,
            saved_hash: Some(hash),
            anchor: 0,
            head: 0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_edit: None,
            break_next_group: true,
        }
    }

    pub fn display_name(&self) -> String {
        match &self.path {
            Some(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string()),
            None => self
                .name_override
                .clone()
                .unwrap_or_else(|| "*scratch*".to_string()),
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.text != self.saved_text
    }

    pub fn is_scratch(&self) -> bool {
        self.path.is_none()
    }

    pub fn cursor(&self) -> usize {
        self.head
    }

    pub fn selection_range(&self) -> (usize, usize) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    pub fn set_selection(&mut self, anchor: usize, head: usize) {
        self.anchor = clamp_boundary(&self.text, anchor);
        self.head = clamp_boundary(&self.text, head);
        self.break_next_group = true;
    }

    pub fn set_head(&mut self, head: usize) {
        self.head = clamp_boundary(&self.text, head);
    }

    pub fn collapse(&mut self, at: usize) {
        self.set_selection(at, at);
    }

    fn clamp_to_char_boundary(&self, mut off: usize) -> usize {
        off = off.min(self.text.len());
        while off > 0 && !self.text.is_char_boundary(off) {
            off -= 1;
        }
        off
    }

    fn push_undo(&mut self, group: Group) {
        let coalesce = matches!(group, Group::Coalesce)
            && !self.break_next_group
            && self
                .last_edit
                .map(|t| t.elapsed().as_millis() < 800)
                .unwrap_or(false)
            && !self.undo_stack.is_empty();
        if !coalesce {
            self.undo_stack.push(UndoEntry {
                text: self.text.clone(),
                anchor: self.anchor,
                head: self.head,
            });
            if self.undo_stack.len() > 200 {
                self.undo_stack.remove(0);
            }
        }
        self.redo_stack.clear();
        self.break_next_group = false;
        self.last_edit = Some(Instant::now());
    }

    /// Replace `[start, end)` with `replacement`; caret lands after the
    /// inserted text. Returns the replaced slice length info for callers.
    pub fn replace_range(&mut self, start: usize, end: usize, replacement: &str, group: Group) {
        let start = self.clamp_to_char_boundary(start);
        let end = self.clamp_to_char_boundary(end.max(start));
        if start == end && replacement.is_empty() {
            return;
        }
        self.push_undo(group);
        self.text.replace_range(start..end, replacement);
        let caret = start + replacement.len();
        self.anchor = caret;
        self.head = caret;
    }

    /// Apply a core `Edited` (structural op). Selection is mapped through
    /// the edits with end bias.
    pub fn apply_edited(&mut self, edited: &Edited, group: Group) {
        if edited.text == self.text {
            return;
        }
        self.push_undo(group);
        let new_anchor = edited.map_offset(self.anchor, true);
        let new_head = edited.map_offset(self.head, true);
        // Sanity: replaying the hop chain over the old text must
        // reconstruct the new text exactly.
        debug_assert!(
            edited.hops.is_empty() || {
                let mut cur = self.text.clone();
                for es in &edited.hops {
                    cur = es.apply_to_text(&cur);
                }
                cur == edited.text
            },
            "hop chain must replay the old buffer text to the edited text"
        );
        self.text = edited.text.clone();
        self.anchor = self.clamp_to_char_boundary(new_anchor);
        self.head = self.clamp_to_char_boundary(new_head);
    }

    pub fn insert_at_cursor(&mut self, s: &str, group: Group) {
        let (a, b) = self.selection_range();
        self.replace_range(a, b, s, group);
    }

    pub fn delete_selection(&mut self, group: Group) -> bool {
        let (a, b) = self.selection_range();
        if a == b {
            return false;
        }
        self.replace_range(a, b, "", group);
        true
    }

    /// Delete the grapheme before the caret (or the selection).
    pub fn backspace(&mut self) {
        if self.delete_selection(Group::New) {
            return;
        }
        if self.head == 0 {
            return;
        }
        let prev = prev_grapheme_boundary(&self.text, self.head);
        self.replace_range(prev, self.head, "", Group::Coalesce);
    }

    pub fn delete_forward(&mut self) {
        if self.delete_selection(Group::New) {
            return;
        }
        let next = next_grapheme_boundary(&self.text, self.head);
        if next != self.head {
            let cur = self.head;
            self.replace_range(cur, next, "", Group::Coalesce);
            self.collapse(cur);
        }
    }

    /// Adopt text edited in another window showing the same buffer
    /// (Emacs same-buffer split): text only, this window keeps its
    /// own point (clamped). Undo history is not merged across panes.
    pub fn sync_text(&mut self, text: String) {
        if self.text == text {
            return;
        }
        let (anchor, head) = (self.anchor, self.head);
        self.text = text;
        self.anchor = clamp_boundary(&self.text, anchor);
        self.head = clamp_boundary(&self.text, head);
    }

    pub fn mark_saved(&mut self, hash: u64) {
        self.saved_text = self.text.clone();
        self.saved_hash = Some(hash);
    }

    /// Adopt disk content (external reload of a clean buffer).
    pub fn reload(&mut self, text: String, hash: u64) {
        self.push_undo(Group::New);
        self.text = text;
        self.saved_text = self.text.clone();
        self.saved_hash = Some(hash);
        self.anchor = clamp_boundary(&self.text, self.anchor);
        self.head = clamp_boundary(&self.text, self.head);
    }

    pub fn undo(&mut self) -> bool {
        let Some(entry) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(UndoEntry {
            text: std::mem::replace(&mut self.text, entry.text),
            anchor: self.anchor,
            head: self.head,
        });
        self.anchor = clamp_boundary(&self.text, entry.anchor);
        self.head = clamp_boundary(&self.text, entry.head);
        self.break_next_group = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(entry) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(UndoEntry {
            text: std::mem::replace(&mut self.text, entry.text),
            anchor: self.anchor,
            head: self.head,
        });
        self.anchor = clamp_boundary(&self.text, entry.anchor);
        self.head = clamp_boundary(&self.text, entry.head);
        self.break_next_group = true;
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// 1-based (line, column-in-chars) of the caret.
    pub fn line_col(&self) -> (usize, usize) {
        let upto = &self.text[..clamp_boundary(&self.text, self.head)];
        let line = upto.matches('\n').count() + 1;
        let col = upto
            .rsplit('\n')
            .next()
            .map(|s| s.chars().count() + 1)
            .unwrap_or(1);
        (line, col)
    }
}

/// Largest char boundary <= `offset` (offsets from proportional
/// display->source mapping can land inside a multi-byte char).
pub fn clamp_boundary(s: &str, offset: usize) -> usize {
    let mut off = offset.min(s.len());
    while off > 0 && !s.is_char_boundary(off) {
        off -= 1;
    }
    off
}

pub fn prev_grapheme_boundary(s: &str, offset: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    let offset = clamp_boundary(s, offset);
    let upto = &s[..offset];
    upto.grapheme_indices(true)
        .last()
        .map(|(i, _)| i)
        .unwrap_or(0)
}

pub fn next_grapheme_boundary(s: &str, offset: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    let offset = clamp_boundary(s, offset);
    let from = &s[offset..];
    let mut it = from.grapheme_indices(true);
    match (it.next(), it.nth(0)) {
        (_, Some((i, _))) => offset + i,
        (Some((_, g)), None) => offset + g.len(),
        _ => offset,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_undo_redo() {
        let mut b = Buffer::new_scratch(1);
        b.insert_at_cursor("hello", Group::New);
        b.insert_at_cursor(" world", Group::Coalesce);
        assert_eq!(b.text, "hello world");
        assert!(b.is_dirty());
        assert!(b.undo());
        assert_eq!(b.text, "");
        assert!(b.redo());
        assert_eq!(b.text, "hello world");
        assert!(!b.is_dirty() == false);
    }

    #[test]
    fn mid_char_caret_is_clamped() {
        let mut b = Buffer::new_scratch(1);
        b.insert_at_cursor("привіт", Group::New);
        // 'і' occupies bytes 4..6; setting the caret inside it clamps down.
        b.set_head(5);
        assert_eq!(b.head, 4);
        assert_eq!(b.line_col(), (1, 3));
        b.set_selection(5, 5);
        assert_eq!(b.cursor(), 4);
        assert_eq!(b.line_col().0, 1);
    }

    #[test]
    fn named_scratch_is_pathless_and_prompted_on_save() {
        // `C-x b` on a fresh buffer name creates a named scratch:
        // path-less (so save prompts for a file, like *scratch*)
        // but titled with the typed name.
        let b = Buffer::new_named_scratch(7, "newnote".to_string(), String::new());
        assert!(b.is_scratch());
        assert!(b.path.is_none());
        assert_eq!(b.display_name(), "newnote");
        assert!(!b.is_dirty());
    }

    #[test]
    fn backspace_grapheme_utf8() {
        let mut b = Buffer::new_scratch(1);
        b.insert_at_cursor("привіт", Group::New);
        b.backspace();
        assert_eq!(b.text, "приві");
    }
}
