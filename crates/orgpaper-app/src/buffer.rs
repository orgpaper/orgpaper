//! Editor buffer model: rope text + selection + shared undo.
//!
//! The buffer is the editor-side mirror of a file (or the in-memory
//! `*scratch*`). Text lives in a `crop::Rope` behind a byte-offset
//! facade; whole-text `&str` materialization (`snapshot()`) happens
//! only at boundaries (core ops, save, spellcheck), never per
//! keystroke. Undo history is edit-based and lives in the shared
//! per-file `FileHistory` (see `undo.rs`); this buffer records its
//! own edits there and exposes the applied edit chain since the
//! last render (`pending_edits`) for exact-span consumers.

use std::ops::Range;
use std::path::PathBuf;
use std::time::Instant;

use crop::Rope;
use orgpaper_core::ops::Edited;

use crate::undo::{
    AppEdit, AppEditSet, FileHistory, HistoryEntry, HistoryKind, Origin, map_through, new_history,
    next_seq,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    New,
    Coalesce,
}

#[derive(Debug, Clone)]
pub struct Buffer {
    pub id: usize,
    /// `None` = scratch/untitled (never prompted to save on quit).
    pub path: Option<PathBuf>,
    /// Display name for path-less buffers other than `*scratch*`.
    pub name_override: Option<String>,
    rope: Rope,
    /// Hash of the file content this buffer is based on: as
    /// visited, as last saved by us, or as confirmed at edit time
    /// (answering yes to the changed-on-disk prompt moves this
    /// baseline to the current disk content, like Emacs's visited
    /// modtime). Dirty state lives in the history, not here.
    pub saved_hash: Option<u64>,
    /// Selection anchor / caret, byte offsets.
    pub anchor: usize,
    pub head: usize,
    history: crate::undo::HistoryHandle,
    /// Edit chain applied since the last render consumed it.
    pending_edits: Vec<AppEditSet>,
    /// Mutation counter (monotonic per buffer instance); the
    /// editor view compares it instead of comparing full texts.
    rev: u64,
}

impl Buffer {
    fn blank(id: usize, path: Option<PathBuf>, name_override: Option<String>) -> Buffer {
        Buffer {
            id,
            path: path.clone(),
            name_override,
            rope: Rope::new(),
            saved_hash: None,
            anchor: 0,
            head: 0,
            history: new_history(path),
            pending_edits: Vec::new(),
            rev: 0,
        }
    }

    pub fn new_scratch(id: usize) -> Buffer {
        Buffer::blank(id, None, None)
    }

    /// Path-less buffer with pre-filled text (saved state = the
    /// text, so it starts clean; saving prompts for a file like any
    /// scratch buffer).
    pub fn new_named_scratch(id: usize, name: String, text: String) -> Buffer {
        let mut b = Buffer::blank(id, None, Some(name));
        b.rope = Rope::from(text);
        b
    }

    pub fn from_file(id: usize, path: PathBuf, text: String, hash: u64) -> Buffer {
        let mut b = Buffer::blank(id, Some(path), None);
        b.rope = Rope::from(text);
        b.saved_hash = Some(hash);
        b.history.borrow_mut().last_own_hash = Some(hash);
        b
    }

    /// Adopt a workspace-owned history for this buffer's file
    /// (the buffer must be fresh: no edits recorded yet).
    pub fn attach_history(&mut self, history: crate::undo::HistoryHandle) {
        self.history = history;
    }

    pub fn history_handle(&self) -> crate::undo::HistoryHandle {
        self.history.clone()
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

    // -- text facade -------------------------------------------------

    pub fn len(&self) -> usize {
        self.rope.byte_len()
    }

    /// Whole-text materialization (boundaries only: parse/core ops,
    /// save, spellcheck, search).
    pub fn snapshot(&self) -> String {
        self.rope.byte_slice(..).to_string()
    }

    /// Owned slice of a byte range, clamped to char boundaries.
    pub fn slice_to_string<R: std::ops::RangeBounds<usize>>(&self, range: R) -> String {
        use std::ops::Bound;
        let s_raw = match range.start_bound() {
            Bound::Included(&n) => n,
            Bound::Excluded(&n) => n + 1,
            Bound::Unbounded => 0,
        };
        let e_raw = match range.end_bound() {
            Bound::Included(&n) => n + 1,
            Bound::Excluded(&n) => n,
            Bound::Unbounded => self.len(),
        };
        let s = self.clamp_boundary(s_raw.min(self.len()));
        let e = self.clamp_boundary(e_raw.min(self.len())).max(s);
        self.rope.byte_slice(s..e).to_string()
    }

    pub fn rope_clone(&self) -> Rope {
        self.rope.clone()
    }

    pub fn byte_at(&self, off: usize) -> Option<u8> {
        if off < self.len() {
            Some(self.rope.byte(off))
        } else {
            None
        }
    }

    /// Hash a byte range chunk-wise (no materialization); the
    /// value is only compared within a run (shape caches).
    pub fn hash_range<H: std::hash::Hasher>(&self, range: Range<usize>, h: &mut H) {
        use std::hash::Hash;
        let s = self.clamp_boundary(range.start.min(self.len()));
        let e = self.clamp_boundary(range.end.min(self.len())).max(s);
        for chunk in self.rope.byte_slice(s..e).chunks() {
            chunk.hash(h);
        }
    }

    /// Largest char boundary <= `offset`.
    pub fn clamp_boundary(&self, offset: usize) -> usize {
        let mut off = offset.min(self.len());
        while off > 0 && !self.rope.is_char_boundary(off) {
            off -= 1;
        }
        off
    }

    pub fn prev_grapheme_boundary(&self, offset: usize) -> usize {
        let off = self.clamp_boundary(offset);
        let line = self.rope.line_of_byte(off);
        let start = self.rope.byte_of_line(line);
        if off > start {
            let slice = self.slice_to_string(start..off);
            start + prev_grapheme_boundary(&slice, slice.len())
        } else if off > 0 {
            // At a line start: previous grapheme is the line break
            // ending the previous line; look at the previous line.
            let prev_start = self.rope.byte_of_line(line - 1);
            let slice = self.slice_to_string(prev_start..off);
            prev_start + prev_grapheme_boundary(&slice, slice.len())
        } else {
            0
        }
    }

    pub fn next_grapheme_boundary(&self, offset: usize) -> usize {
        let off = self.clamp_boundary(offset);
        if off >= self.len() {
            return off;
        }
        let line = self.rope.line_of_byte(off);
        let end = self.line_end(line);
        let slice = self.slice_to_string(off..end);
        off + next_grapheme_boundary(&slice, 0)
    }

    /// Byte offset just past line `line`'s newline (or text end).
    pub fn line_end(&self, line: usize) -> usize {
        let total = self.rope.line_len();
        if line >= total {
            self.len()
        } else {
            self.rope.byte_of_line(line + 1)
        }
    }

    pub fn line_start_of(&self, offset: usize) -> usize {
        let off = offset.min(self.len());
        self.rope.byte_of_line(self.rope.line_of_byte(off))
    }

    // -- state / dirty -----------------------------------------------

    pub fn rev(&self) -> u64 {
        self.rev
    }

    pub fn set_rev(&mut self, rev: u64) {
        self.rev = rev;
    }

    pub fn is_dirty(&self) -> bool {
        let h = self.history.borrow();
        h.current_state != h.saved_state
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
        self.anchor = self.clamp_boundary(anchor);
        self.head = self.clamp_boundary(head);
        self.history.borrow_mut().break_next_group = true;
    }

    pub fn set_head(&mut self, head: usize) {
        self.head = self.clamp_boundary(head);
    }

    pub fn collapse(&mut self, at: usize) {
        self.set_selection(at, at);
    }

    pub fn mark_saved(&mut self, hash: u64) {
        self.saved_hash = Some(hash);
        self.history.borrow_mut().mark_saved(hash);
    }

    // -- pending edits (exact span for the view) ----------------------

    pub fn peek_pending_edits(&self) -> Vec<AppEditSet> {
        self.pending_edits.clone()
    }

    pub fn take_pending_edits(&mut self) -> Vec<AppEditSet> {
        std::mem::take(&mut self.pending_edits)
    }

    // -- recording -----------------------------------------------------

    fn capture_set(&self, set: &AppEditSet) -> AppEditSet {
        AppEditSet {
            edits: set
                .edits
                .iter()
                .map(|e| AppEdit {
                    range: e.range.clone(),
                    replacement: e.replacement.clone(),
                    replaced: self.slice_to_string(e.range.clone()),
                })
                .collect(),
        }
    }

    fn apply_set_to_rope(&mut self, set: &AppEditSet) {
        for e in set.edits.iter().rev() {
            self.rope.replace(e.range.clone(), e.replacement.as_str());
        }
    }

    /// Merge a single-edit typing step into the top history entry
    /// when it continues it (insert run, backspace run, …).
    fn try_merge(h: &mut FileHistory, new_edit: &AppEdit, caret_after: (usize, usize)) -> bool {
        let coalesce = !h.break_next_group
            && h.last_edit
                .map(|t| t.elapsed().as_millis() < 800)
                .unwrap_or(false);
        if !coalesce {
            return false;
        }
        let merged = {
            let Some(top) = h.undo_stack().last() else {
                return false;
            };
            if top.origin != Origin::Editor || top.disk_backed {
                return false;
            }
            let HistoryKind::Edits { forward, .. } = &top.kind else {
                return false;
            };
            if forward.len() != 1 || forward[0].edits.len() != 1 {
                return false;
            }
            merge_single_edit(&forward[0].edits[0], new_edit)
        };
        let Some(merged) = merged else {
            return false;
        };
        let id = h.alloc_state();
        h.current_state = id;
        let merged_set = AppEditSet {
            edits: vec![merged],
        };
        let inverse = vec![merged_set.inverse()];
        let top = h.undo_stack_mut().last_mut().expect("checked above");
        top.state_after = id;
        top.caret_after = Some(caret_after);
        top.kind = HistoryKind::Edits {
            forward: vec![merged_set],
            inverse,
        };
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        forward: Vec<AppEditSet>,
        caret_before: (usize, usize),
        caret_after: (usize, usize),
        group: Group,
        origin: Origin,
        disk_backed: bool,
        label: &str,
        hash_before: Option<u64>,
        hash_after: Option<u64>,
        state_before: u64,
    ) {
        let inverse: Vec<AppEditSet> = forward.iter().rev().map(|s| s.inverse()).collect();
        let mut h = self.history.borrow_mut();
        let merged = matches!(group, Group::Coalesce)
            && forward.len() == 1
            && forward[0].edits.len() == 1
            && Self::try_merge(&mut h, &forward[0].edits[0], caret_after);
        if !merged {
            let state_after = h.alloc_state();
            h.push_entry(HistoryEntry {
                seq: next_seq(),
                origin,
                label: label.to_string(),
                state_before,
                state_after,
                hash_before,
                hash_after,
                disk_backed,
                caret_before: Some(caret_before),
                caret_after: Some(caret_after),
                kind: HistoryKind::Edits { forward, inverse },
            });
        } else {
            h.redo_stack_mut().clear();
            h.break_next_group = false;
            h.last_edit = Some(Instant::now());
        }
    }

    fn state_before(&self) -> u64 {
        self.history.borrow().current_state
    }

    // -- mutators ------------------------------------------------------

    /// Replace `[start, end)` with `replacement`; caret lands after
    /// the inserted text.
    pub fn replace_range(&mut self, start: usize, end: usize, replacement: &str, group: Group) {
        let start = self.clamp_boundary(start);
        let end = self.clamp_boundary(end.max(start));
        if start == end && replacement.is_empty() {
            return;
        }
        let replaced = self.slice_to_string(start..end);
        if replaced == replacement {
            return;
        }
        let caret_before = (self.anchor, self.head);
        let state_before = self.state_before();
        let forward = AppEditSet::single(start..end, replacement.to_string(), replaced);
        self.rope.replace(start..end, replacement);
        let caret = start + replacement.len();
        self.anchor = caret;
        self.head = caret;
        self.record(
            vec![forward.clone()],
            caret_before,
            (caret, caret),
            group,
            Origin::Editor,
            false,
            "edit",
            None,
            None,
            state_before,
        );
        self.pending_edits.push(forward);
        self.rev += 1;
    }

    /// Apply a core `Edited` (structural op). Selection is mapped
    /// through the edits with end bias.
    pub fn apply_edited(&mut self, edited: &Edited, group: Group) {
        if edited.hops.is_empty() {
            return;
        }
        let caret_before = (self.anchor, self.head);
        let state_before = self.state_before();
        let new_anchor = edited.map_offset(self.anchor, true);
        let new_head = edited.map_offset(self.head, true);
        let mut forward: Vec<AppEditSet> = Vec::new();
        for hop in &edited.hops {
            let set = AppEditSet {
                edits: hop
                    .edits()
                    .iter()
                    .map(|e| {
                        let s = usize::from(e.range.start());
                        let en = usize::from(e.range.end());
                        AppEdit {
                            range: s..en,
                            replacement: e.replacement.clone(),
                            replaced: self.slice_to_string(s..en),
                        }
                    })
                    .collect(),
            };
            self.apply_set_to_rope(&set);
            forward.push(set);
        }
        if forward.iter().all(|s| s.is_identity()) {
            return;
        }
        debug_assert_eq!(self.snapshot(), edited.text);
        self.anchor = self.clamp_boundary(new_anchor);
        self.head = self.clamp_boundary(new_head);
        self.record(
            forward.clone(),
            caret_before,
            (self.anchor, self.head),
            group,
            Origin::Editor,
            false,
            "edit",
            None,
            None,
            state_before,
        );
        self.pending_edits.extend(forward);
        self.rev += 1;
    }

    /// Apply a recorded hop chain (service op on this buffer, peer
    /// sync). With `record=true` an inverse is captured from the
    /// current rope and a history entry is pushed (service origin);
    /// with `false` the chain is applied silently (peer panes,
    /// undo/redo application) and appended to `pending_edits`.
    /// Returns whether the text changed.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_chain(
        &mut self,
        chain: &[AppEditSet],
        record: bool,
        origin: Origin,
        disk_backed: bool,
        label: &str,
        hash_before: Option<u64>,
        hash_after: Option<u64>,
        caret_after: Option<(usize, usize)>,
    ) -> bool {
        if chain.iter().all(|s| s.is_empty() || s.is_identity()) {
            return false;
        }
        let caret_before = (self.anchor, self.head);
        let state_before = self.state_before();
        let mut forward: Vec<AppEditSet> = Vec::with_capacity(chain.len());
        for set in chain {
            if set.is_empty() {
                continue;
            }
            let captured = self.capture_set(set);
            self.apply_set_to_rope(&captured);
            forward.push(captured);
        }
        if forward.iter().all(|s| s.is_identity()) {
            return false;
        }
        if record {
            let (a, hd) = caret_after.unwrap_or((
                map_through(&forward, caret_before.0, true),
                map_through(&forward, caret_before.1, true),
            ));
            self.anchor = self.clamp_boundary(a);
            self.head = self.clamp_boundary(hd);
            self.record(
                forward.clone(),
                caret_before,
                (self.anchor, self.head),
                Group::New,
                origin,
                disk_backed,
                label,
                hash_before,
                hash_after,
                state_before,
            );
        } else if caret_before.0 == caret_before.1 {
            // Collapsed caret stays collapsed: both ends take the
            // same bias, or the peer pane would show the inserted
            // text as a selection.
            let mapped = self.clamp_boundary(map_through(&forward, caret_before.0, true));
            self.anchor = mapped;
            self.head = mapped;
        } else {
            // Peer/undo application: keep this pane's selection
            // anchored around the change (anchor left, head right).
            self.anchor = self.clamp_boundary(map_through(&forward, caret_before.0, false));
            self.head = self.clamp_boundary(map_through(&forward, caret_before.1, true));
        }
        self.pending_edits.extend(forward);
        self.rev += 1;
        true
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
        let prev = self.prev_grapheme_boundary(self.head);
        self.replace_range(prev, self.head, "", Group::Coalesce);
    }

    pub fn delete_forward(&mut self) {
        if self.delete_selection(Group::New) {
            return;
        }
        let next = self.next_grapheme_boundary(self.head);
        if next != self.head {
            let cur = self.head;
            self.replace_range(cur, next, "", Group::Coalesce);
            self.collapse(cur);
        }
    }

    /// Adopt a whole new rope without recording (peer fallback /
    /// snapshot application). The caller owns history bookkeeping;
    /// decorations go cold for this buffer (no pending chain).
    pub fn sync_rope(&mut self, rope: Rope) {
        self.rope = rope;
        self.pending_edits.clear();
        self.anchor = self.clamp_boundary(self.anchor);
        self.head = self.clamp_boundary(self.head);
        self.rev += 1;
    }

    /// Adopt disk content (external reload / revert). History is
    /// cleared: pre-existing entries no longer describe this text.
    /// Returns the new revision.
    pub fn reload(&mut self, text: String, hash: u64) -> u64 {
        self.rope = Rope::from(text);
        self.saved_hash = Some(hash);
        self.history.borrow_mut().reset_to_saved(hash);
        self.pending_edits.clear();
        self.anchor = self.clamp_boundary(self.anchor);
        self.head = self.clamp_boundary(self.head);
        self.rev += 1;
        self.rev
    }

    // -- local undo/redo (pure editor entries only) --------------------

    pub fn peek_undo_entry(&self) -> Option<HistoryEntry> {
        self.history.borrow().peek_undo().cloned()
    }

    pub fn peek_redo_entry(&self) -> Option<HistoryEntry> {
        self.history.borrow().peek_redo().cloned()
    }

    /// Undo a top entry that needs no disk/snapshot handling.
    /// Returns false when the top entry is disk-backed or a
    /// snapshot (the workspace executes those).
    pub fn undo_local(&mut self) -> bool {
        let Some(entry) = self.peek_undo_entry() else {
            return false;
        };
        if entry.disk_backed {
            return false;
        }
        let HistoryKind::Edits { inverse, .. } = &entry.kind else {
            return false;
        };
        let inverse = inverse.clone();
        self.apply_chain(&inverse, false, Origin::Editor, false, "", None, None, None);
        if let Some((a, h)) = entry.caret_before {
            self.anchor = self.clamp_boundary(a);
            self.head = self.clamp_boundary(h);
        }
        self.history.borrow_mut().move_undo_to_redo();
        true
    }

    pub fn redo_local(&mut self) -> bool {
        let Some(entry) = self.peek_redo_entry() else {
            return false;
        };
        if entry.disk_backed {
            return false;
        }
        let HistoryKind::Edits { forward, .. } = &entry.kind else {
            return false;
        };
        let forward = forward.clone();
        self.apply_chain(&forward, false, Origin::Editor, false, "", None, None, None);
        if let Some((a, h)) = entry.caret_after {
            self.anchor = self.clamp_boundary(a);
            self.head = self.clamp_boundary(h);
        }
        self.history.borrow_mut().move_redo_to_undo();
        true
    }

    pub fn can_undo(&self) -> bool {
        self.history.borrow().can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.borrow().can_redo()
    }

    /// 1-based (line, column-in-chars) of the caret.
    pub fn line_col(&self) -> (usize, usize) {
        let head = self.clamp_boundary(self.head);
        let line = self.rope.line_of_byte(head);
        let start = self.rope.byte_of_line(line);
        let prefix = self.slice_to_string(start..head);
        (line + 1, prefix.chars().count() + 1)
    }
}

/// Compose two consecutive single edits into one when the second
/// continues the first (typing/backspace/delete runs).
fn merge_single_edit(prev: &AppEdit, new: &AppEdit) -> Option<AppEdit> {
    let ps = prev.range.start;
    let pe = prev.range.end;
    let pr = &prev.replacement;
    let ns = new.range.start;
    let ne = new.range.end;
    let nr = &new.replacement;
    // Insert run: append at the end of the previous insert.
    if ps == pe
        && prev.replaced.is_empty()
        && ns == ne
        && ne == ps + pr.len()
        && new.replaced.is_empty()
    {
        return Some(AppEdit {
            range: ps..ps,
            replacement: format!("{pr}{nr}"),
            replaced: String::new(),
        });
    }
    // Backspace into the tail of the previous insert.
    if ps == pe
        && prev.replaced.is_empty()
        && nr.is_empty()
        && ne == ps + pr.len()
        && ns >= ps
        && ns <= ne
    {
        return Some(AppEdit {
            range: ps..ps,
            replacement: pr[..ns - ps].to_string(),
            replaced: String::new(),
        });
    }
    // Backspace run: delete immediately before the previous delete.
    if pr.is_empty() && nr.is_empty() && ne == ps {
        return Some(AppEdit {
            range: ns..pe,
            replacement: String::new(),
            replaced: format!("{}{}", new.replaced, prev.replaced),
        });
    }
    // Delete-forward run: delete at the previous delete point.
    if pr.is_empty() && nr.is_empty() && ns == ps {
        return Some(AppEdit {
            range: ps..pe + (ne - ns),
            replacement: String::new(),
            replaced: format!("{}{}", prev.replaced, new.replaced),
        });
    }
    None
}

/// Largest char boundary <= `offset` in a string (kept for the
/// pure-text helpers and tests).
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
        .next_back()
        .map(|(i, _)| i)
        .unwrap_or(0)
}

pub fn next_grapheme_boundary(s: &str, offset: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    let offset = clamp_boundary(s, offset);
    let from = &s[offset..];
    let mut it = from.grapheme_indices(true);
    match (it.next(), it.next()) {
        (_, Some((i, _))) => offset + i,
        (Some((_, g)), None) => offset + g.len(),
        _ => offset,
    }
}

impl Buffer {
    #[cfg(test)]
    fn break_group(&mut self) {
        self.history.borrow_mut().break_next_group = true;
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
        assert_eq!(b.snapshot(), "hello world");
        assert!(b.is_dirty());
        assert!(b.undo_local());
        assert_eq!(b.snapshot(), "");
        assert!(!b.is_dirty());
        assert!(b.redo_local());
        assert_eq!(b.snapshot(), "hello world");
        assert!(b.is_dirty());
    }

    #[test]
    fn pane_clones_share_history_stacks() {
        let mut a = Buffer::new_scratch(1);
        a.insert_at_cursor("hello", Group::New);
        let mut b = a.clone();
        assert!(b.undo_local());
        assert_eq!(b.snapshot(), "");
        assert!(!a.can_undo());
        assert!(a.can_redo());
    }

    #[test]
    fn peer_apply_keeps_collapsed_caret_collapsed() {
        let mut a = Buffer::new_scratch(1);
        a.insert_at_cursor("hello", Group::New);
        let mut b = a.clone();
        let chain = vec![AppEditSet::single(5..5, "!".to_string(), String::new())];
        assert!(b.apply_chain(&chain, false, Origin::Editor, false, "", None, None, None,));
        assert_eq!(b.snapshot(), "hello!");
        assert_eq!(b.anchor, b.head);
    }

    #[test]
    fn backspace_run_coalesces() {
        let mut b = Buffer::new_scratch(1);
        b.insert_at_cursor("abc", Group::New);
        b.break_group();
        b.backspace();
        b.backspace();
        assert_eq!(b.snapshot(), "a");
        assert!(b.undo_local());
        assert_eq!(b.snapshot(), "abc");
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
        assert_eq!(b.snapshot(), "приві");
    }

    #[test]
    fn edited_hops_roundtrip_undo_redo() {
        use orgcst::TextSize;
        let mut b = Buffer::new_scratch(1);
        b.insert_at_cursor("hello world", Group::New);
        let ts = |n: u32| TextSize::from(n);
        let edits =
            orgcst::EditSet::single("hello world", orgcst::TextRange::new(ts(6), ts(11)), "світ")
                .unwrap();
        let edited = Edited::from_hops("hello world", vec![edits]);
        b.apply_edited(&edited, Group::New);
        assert_eq!(b.snapshot(), "hello світ");
        assert!(b.undo_local());
        assert_eq!(b.snapshot(), "hello world");
        assert!(b.redo_local());
        assert_eq!(b.snapshot(), "hello світ");
    }

    #[test]
    fn visited_baseline_move_keeps_dirty_and_history() {
        // Answering yes to the changed-on-disk edit prompt moves
        // `saved_hash` to the disk content (the Emacs visited-
        // baseline move). Dirty state lives in the history, so the
        // buffer stays dirty with its undo stack intact, while the
        // save-time hash check now passes against the disk file.
        let mut b = Buffer::from_file(1, PathBuf::from("x.org"), "visited".to_string(), 10);
        b.insert_at_cursor("!", Group::New);
        assert!(b.is_dirty());
        b.saved_hash = Some(20);
        assert!(b.is_dirty());
        assert!(b.can_undo());
        assert!(b.undo_local());
        assert_eq!(b.snapshot(), "visited");
    }

    #[test]
    fn reload_clears_history_and_is_clean() {
        let mut b = Buffer::new_scratch(1);
        b.insert_at_cursor("x", Group::New);
        assert!(b.can_undo());
        b.reload("from disk".to_string(), 42);
        assert_eq!(b.snapshot(), "from disk");
        assert!(!b.is_dirty());
        assert!(!b.can_undo());
        assert!(!b.can_redo());
    }
}
