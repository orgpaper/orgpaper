//! Shared per-file undo history: edit-based entries plus snapshot
//! entries for multi-part/multi-file service operations.
//!
//! A `FileHistory` is the single owner of one file's undo/redo
//! stacks. Every `Buffer` for that file (including pane duplicates)
//! holds a handle to the same history, and the workspace registry
//! keeps histories alive after their buffers close. The global
//! `seq` on each entry exists only to order operations across
//! files (agenda undo/redo selection); there is no global stack.
//!
//! Threading: histories are touched only from GPUI UI-thread code
//! (`WorkspaceView`, `EditorView`, `Buffer`) and unit tests. The
//! service/core crates know nothing about this module.

use std::cell::RefCell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// One replacement in pre-edit byte coordinates. `replaced` is the
/// text that was removed (captured when the edit is built/applied);
/// together with `replacement` it makes the edit invertible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEdit {
    pub range: Range<usize>,
    pub replacement: String,
    pub replaced: String,
}

/// An ordered, non-overlapping batch of replacements in pre-edit
/// coordinates (the app-local counterpart of orgcst `EditSet`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppEditSet {
    pub edits: Vec<AppEdit>,
}

impl AppEditSet {
    pub fn single(range: Range<usize>, replacement: String, replaced: String) -> Self {
        AppEditSet {
            edits: vec![AppEdit {
                range,
                replacement,
                replaced,
            }],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.edits.is_empty()
    }

    pub fn is_identity(&self) -> bool {
        self.edits.iter().all(|e| e.replacement == e.replaced)
    }

    /// The inverse batch, in post-edit coordinates: applying it to
    /// the text this set produced restores the original text.
    pub fn inverse(&self) -> AppEditSet {
        let mut delta: i64 = 0;
        let mut edits = Vec::with_capacity(self.edits.len());
        for e in &self.edits {
            let new_start = (e.range.start as i64 + delta).max(0) as usize;
            edits.push(AppEdit {
                range: new_start..new_start + e.replacement.len(),
                replacement: e.replaced.clone(),
                replaced: e.replacement.clone(),
            });
            delta += e.replacement.len() as i64 - (e.range.end - e.range.start) as i64;
        }
        AppEditSet { edits }
    }

    /// Convert to an orgcst `EditSet` validated against `src`
    /// (the previous document's source at the incremental-reparse
    /// boundary, or a file text being rewritten on disk).
    pub fn to_orgcst(&self, src: &str) -> Result<orgcst::EditSet, String> {
        let mut edits = Vec::with_capacity(self.edits.len());
        for e in &self.edits {
            let ts = |n: usize| -> Result<orgcst::TextSize, String> {
                u32::try_from(n)
                    .map(orgcst::TextSize::from)
                    .map_err(|_| "offset overflow".to_string())
            };
            edits.push(orgcst::Edit {
                range: orgcst::TextRange::new(ts(e.range.start)?, ts(e.range.end)?),
                replacement: e.replacement.clone(),
            });
        }
        orgcst::EditSet::new(src, edits).map_err(|e| e.to_string())
    }

    /// Build from an orgcst set, capturing the replaced text from
    /// the text the set was built against.
    pub fn from_orgcst(set: &orgcst::EditSet, old: &str) -> AppEditSet {
        AppEditSet {
            edits: set
                .edits()
                .iter()
                .map(|e| {
                    let s = usize::from(e.range.start());
                    let en = usize::from(e.range.end());
                    AppEdit {
                        range: s..en,
                        replacement: e.replacement.clone(),
                        replaced: old[s..en].to_string(),
                    }
                })
                .collect(),
        }
    }

    /// Splice into a plain string (right-to-left keeps the
    /// pre-edit coordinates valid). For rewriting closed files.
    pub fn apply_to_text(&self, text: &str) -> String {
        let mut out = text.to_string();
        for e in self.edits.iter().rev() {
            debug_assert!(out.is_char_boundary(e.range.start));
            debug_assert!(out.is_char_boundary(e.range.end));
            out.replace_range(e.range.clone(), &e.replacement);
        }
        out
    }

    /// Map an offset through this batch with fold/spell semantics:
    /// inside a replaced range it lands at the replacement start
    /// (in new coordinates); at/after a range end it shifts by the
    /// accumulated delta. Matches the former single-range remap.
    pub fn remap_offset(&self, off: usize) -> usize {
        let mut delta: i64 = 0;
        for e in &self.edits {
            if off < e.range.start {
                break;
            }
            if off < e.range.end {
                return (e.range.start as i64 + delta).max(0) as usize;
            }
            delta += e.replacement.len() as i64 - (e.range.end - e.range.start) as i64;
        }
        (off as i64 + delta).max(0) as usize
    }

    /// Map an offset with caret bias: `Right` lands after text
    /// inserted/replacing at the offset, `Left` before it.
    pub fn map_offset(&self, off: usize, right_bias: bool) -> usize {
        let mut delta: i64 = 0;
        for e in &self.edits {
            let s = e.range.start;
            let en = e.range.end;
            if off < s {
                break;
            }
            if off <= en {
                let s_new = (s as i64 + delta).max(0) as usize;
                return if right_bias {
                    s_new + e.replacement.len()
                } else {
                    s_new
                };
            }
            delta += e.replacement.len() as i64 - (en - s) as i64;
        }
        (off as i64 + delta).max(0) as usize
    }
}

/// Map an offset through a whole hop chain (remap semantics).
pub fn remap_through(chain: &[AppEditSet], mut off: usize) -> usize {
    for set in chain {
        off = set.remap_offset(off);
    }
    off
}

/// Map an offset through a hop chain with caret bias.
pub fn map_through(chain: &[AppEditSet], mut off: usize, right_bias: bool) -> usize {
    for set in chain {
        off = set.map_offset(off, right_bias);
    }
    off
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Editor,
    Service,
}

/// Before/after texts of one file touched by a snapshot operation
/// (capture/archive/refile/bulk), with the content hashes used
/// for the write-conflict check on undo/redo.
#[derive(Debug, Clone)]
pub struct FileSnapshot {
    pub path: PathBuf,
    pub before: String,
    pub after: String,
    pub hash_before: u64,
    pub hash_after: u64,
}

#[derive(Debug, Clone)]
pub enum HistoryKind {
    Edits {
        /// Forward hop chain, in application order.
        forward: Vec<AppEditSet>,
        /// Inverse hop chain (reverse order, each inverted).
        inverse: Vec<AppEditSet>,
    },
    Snapshot {
        files: Vec<FileSnapshot>,
    },
}

#[derive(Debug, Clone)]
pub struct HistoryEntry {
    /// Globally increasing record order (across all files).
    pub seq: u64,
    pub origin: Origin,
    /// Short human label for status messages ("TODO change", …).
    pub label: String,
    /// History state ids before/after this entry (primary file).
    pub state_before: u64,
    pub state_after: u64,
    /// Content hash of the primary file before/after (single-file
    /// disk-backed entries); `None` for purely in-memory edits.
    pub hash_before: Option<u64>,
    pub hash_after: Option<u64>,
    /// Whether undo/redo must write through to disk.
    pub disk_backed: bool,
    pub caret_before: Option<(usize, usize)>,
    pub caret_after: Option<(usize, usize)>,
    pub kind: HistoryKind,
}

impl HistoryEntry {
    pub fn is_service(&self) -> bool {
        self.origin == Origin::Service
    }
}

static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn next_seq() -> u64 {
    NEXT_SEQ.fetch_add(1, Ordering::Relaxed)
}

const MAX_HISTORY: usize = 200;

/// The single owner of one file's undo/redo stacks, dirty-state
/// ids, and typing-coalescing state.
#[derive(Debug)]
pub struct FileHistory {
    pub file: Option<PathBuf>,
    undo_stack: Vec<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
    pub current_state: u64,
    pub saved_state: u64,
    next_state: u64,
    pub last_edit: Option<Instant>,
    pub break_next_group: bool,
    /// Hash of the last content this app itself wrote to the file
    /// (own-write recognition alongside the index hash).
    pub last_own_hash: Option<u64>,
}

impl FileHistory {
    pub fn new(file: Option<PathBuf>) -> FileHistory {
        FileHistory {
            file,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            current_state: 0,
            saved_state: 0,
            next_state: 1,
            last_edit: None,
            break_next_group: true,
            last_own_hash: None,
        }
    }

    pub fn alloc_state(&mut self) -> u64 {
        let id = self.next_state;
        self.next_state += 1;
        id
    }

    pub fn undo_stack(&self) -> &[HistoryEntry] {
        &self.undo_stack
    }

    pub fn redo_stack(&self) -> &[HistoryEntry] {
        &self.redo_stack
    }

    pub fn undo_stack_mut(&mut self) -> &mut Vec<HistoryEntry> {
        &mut self.undo_stack
    }

    pub fn redo_stack_mut(&mut self) -> &mut Vec<HistoryEntry> {
        &mut self.redo_stack
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn peek_undo(&self) -> Option<&HistoryEntry> {
        self.undo_stack.last()
    }

    pub fn peek_redo(&self) -> Option<&HistoryEntry> {
        self.redo_stack.last()
    }

    /// Record a fresh entry: becomes the new top, clears redo,
    /// advances the current state, caps the stack.
    pub fn push_entry(&mut self, entry: HistoryEntry) {
        self.current_state = entry.state_after;
        self.undo_stack.push(entry);
        if self.undo_stack.len() > MAX_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        self.break_next_group = false;
        self.last_edit = Some(Instant::now());
    }

    /// Move the top undo entry to redo (caller has applied it).
    pub fn move_undo_to_redo(&mut self) -> Option<HistoryEntry> {
        let entry = self.undo_stack.pop()?;
        self.current_state = entry.state_before;
        self.redo_stack.push(entry.clone());
        self.break_next_group = true;
        Some(entry)
    }

    /// Move the top redo entry back to undo (caller has applied it).
    pub fn move_redo_to_undo(&mut self) -> Option<HistoryEntry> {
        let entry = self.redo_stack.pop()?;
        self.current_state = entry.state_after;
        self.undo_stack.push(entry.clone());
        self.break_next_group = true;
        Some(entry)
    }

    pub fn mark_saved(&mut self, hash: u64) {
        self.saved_state = self.current_state;
        self.last_own_hash = Some(hash);
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.break_next_group = true;
        self.last_edit = None;
    }

    /// External change / revert: forget all history and start a
    /// fresh saved state at the adopted content.
    pub fn reset_to_saved(&mut self, hash: u64) {
        self.clear();
        let id = self.alloc_state();
        self.current_state = id;
        self.saved_state = id;
        self.last_own_hash = Some(hash);
    }
}

/// First differing region between two texts as
/// `(start, old_end, new_end)`, snapped to char boundaries of
/// `new`. Used to locate a snapshot undo/redo's affected span.
pub fn changed_span(old: &str, new: &str) -> (usize, usize, usize) {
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
    (p, old.len() - suf, new.len() - suf)
}

/// Agenda selection over the shared histories: the service entry
/// with the highest `seq` (undo) or lowest `seq` (redo), refused
/// when it is not on top of its file's stack — editor changes in
/// between must be undone/redone in the editor first. Returns
/// the file path and entry seq of the selected entry.
pub fn select_service_entry(
    histories: &[(PathBuf, Rc<RefCell<FileHistory>>)],
    redo: bool,
) -> Result<(PathBuf, u64), String> {
    let mut best: Option<(u64, PathBuf, bool)> = None;
    for (path, handle) in histories {
        let hb = handle.borrow();
        let stack = if redo {
            hb.redo_stack()
        } else {
            hb.undo_stack()
        };
        for e in stack.iter().filter(|e| e.is_service()) {
            let better = match &best {
                None => true,
                Some((seq, _, _)) => {
                    if redo {
                        e.seq < *seq
                    } else {
                        e.seq > *seq
                    }
                }
            };
            if better {
                let is_top = stack.last().map(|t| t.seq == e.seq).unwrap_or(false);
                best = Some((e.seq, path.clone(), is_top));
            }
        }
    }
    let Some((seq, file, is_top)) = best else {
        return Err(if redo {
            "Nothing to redo in agenda".to_string()
        } else {
            "Nothing to undo in agenda".to_string()
        });
    };
    if !is_top {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.display().to_string());
        return Err(if redo {
            format!("{name} has editor changes to redo first")
        } else {
            format!(
                "{name} has unsaved editor changes on top of the last \
                 agenda operation; undo them in the editor first"
            )
        });
    }
    Ok((file, seq))
}

pub type HistoryHandle = Rc<RefCell<FileHistory>>;

pub fn new_history(file: Option<PathBuf>) -> HistoryHandle {
    Rc::new(RefCell::new(FileHistory::new(file)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(edits: Vec<(usize, usize, &str, &str)>) -> AppEditSet {
        AppEditSet {
            edits: edits
                .into_iter()
                .map(|(s, e, r, old)| AppEdit {
                    range: s..e,
                    replacement: r.to_string(),
                    replaced: old.to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn inverse_roundtrip_multi_edit() {
        let text = "abcdef";
        let fwd = set(vec![(1, 3, "XY", "bc"), (4, 5, "", "e")]);
        let out = fwd.apply_to_text(text);
        assert_eq!(out, "aXYdf");
        let back = fwd.inverse().apply_to_text(&out);
        assert_eq!(back, text);
    }

    #[test]
    fn inverse_of_insert_and_delete_at_edges() {
        let ins = set(vec![(0, 0, ">>", "")]);
        assert_eq!(ins.inverse().apply_to_text(">>ab"), "ab");
        let del = set(vec![(2, 6, "", "cdef")]);
        assert_eq!(del.inverse().apply_to_text("ab"), "abcdef");
    }

    #[test]
    fn remap_matches_former_single_range_semantics() {
        // Replace [2,5) "cde" with "XY": delta -1.
        let s = set(vec![(2, 5, "XY", "cde")]);
        assert_eq!(s.remap_offset(0), 0);
        assert_eq!(s.remap_offset(2), 2);
        assert_eq!(s.remap_offset(3), 2);
        assert_eq!(s.remap_offset(5), 4);
        assert_eq!(s.remap_offset(8), 7);
        // Pure insertion at 3: offset at the point shifts after it.
        let ins = set(vec![(3, 3, "ZZ", "")]);
        assert_eq!(ins.remap_offset(2), 2);
        assert_eq!(ins.remap_offset(3), 5);
        assert_eq!(ins.remap_offset(6), 8);
    }

    fn entry(seq: u64, origin: Origin) -> HistoryEntry {
        HistoryEntry {
            seq,
            origin,
            label: "test".to_string(),
            state_before: seq,
            state_after: seq + 100,
            hash_before: None,
            hash_after: None,
            disk_backed: origin == Origin::Service,
            caret_before: None,
            caret_after: None,
            kind: HistoryKind::Edits {
                forward: Vec::new(),
                inverse: Vec::new(),
            },
        }
    }

    fn hist_with(undo: Vec<HistoryEntry>, redo: Vec<HistoryEntry>) -> HistoryHandle {
        let h = new_history(None);
        {
            let mut hb = h.borrow_mut();
            hb.undo_stack_mut().extend(undo);
            hb.redo_stack_mut().extend(redo);
        }
        h
    }

    #[test]
    fn agenda_undo_picks_latest_service_top_across_files() {
        let a = hist_with(vec![entry(1, Origin::Service)], vec![]);
        let b = hist_with(
            vec![entry(2, Origin::Editor), entry(3, Origin::Service)],
            vec![],
        );
        let all = vec![(PathBuf::from("/a.org"), a), (PathBuf::from("/b.org"), b)];
        assert_eq!(
            select_service_entry(&all, false).unwrap(),
            (PathBuf::from("/b.org"), 3)
        );
    }

    #[test]
    fn agenda_undo_refuses_when_editor_change_is_on_top() {
        let a = hist_with(
            vec![entry(1, Origin::Service), entry(2, Origin::Editor)],
            vec![],
        );
        let all = vec![(PathBuf::from("/tasks.org"), a)];
        let err = select_service_entry(&all, false).unwrap_err();
        assert!(err.contains("tasks.org"), "{err}");
        assert!(err.contains("editor"), "{err}");
    }

    #[test]
    fn agenda_redo_picks_earliest_undone_service_entry() {
        // Redo stacks: service seq 5 was undone first, then the
        // older editor entry seq 3 — redo top is the editor entry,
        // so agenda redo refuses until the editor entry is redone.
        let a = hist_with(
            vec![],
            vec![entry(5, Origin::Service), entry(3, Origin::Editor)],
        );
        let all = vec![(PathBuf::from("/a.org"), a)];
        let err = select_service_entry(&all, true).unwrap_err();
        assert!(err.contains("redo first"), "{err}");
    }

    #[test]
    fn agenda_redo_ok_when_service_is_on_top() {
        let a = hist_with(vec![], vec![entry(2, Origin::Service)]);
        let b = hist_with(vec![], vec![entry(1, Origin::Service)]);
        let all = vec![(PathBuf::from("/a.org"), a), (PathBuf::from("/b.org"), b)];
        assert_eq!(
            select_service_entry(&all, true).unwrap(),
            (PathBuf::from("/b.org"), 1)
        );
    }

    #[test]
    fn map_offset_biases() {
        let s = set(vec![(2, 5, "XY", "cde")]);
        assert_eq!(s.map_offset(2, false), 2);
        assert_eq!(s.map_offset(2, true), 4);
        assert_eq!(s.map_offset(3, true), 4);
        assert_eq!(s.map_offset(5, false), 2);
        assert_eq!(s.map_offset(5, true), 4);
    }
}
