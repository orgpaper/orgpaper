use super::*;
/// Where the current drag would land (Zed ProjectPanel pattern).
#[derive(Debug, Clone, PartialEq)]
pub(super) enum DragTarget {
    /// A folder row is highlighted (for file rows: their parent).
    EntryDir(PathBuf),
    /// The Files background: drop into the displayed root.
    Background,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum DragSource {
    Files(PathBuf),
    Buffer(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DragKind {
    Sidebar,
    Inspector,
    Agenda,
}

/// or a free-standing external directory ("external").
/// Internal Files drag payload (12.3).
#[derive(Debug, Clone)]
pub(super) struct FileDragPayload(pub(super) PathBuf);

/// Internal Buffers drag payload (12.4): buffer id.
#[derive(Debug, Clone)]
pub(super) struct BufferDragPayload(pub(super) usize);

/// Chip preview rendered while dragging files/buffers.
pub(super) struct DragChipView {
    pub(super) label: String,
    pub(super) theme: Theme,
    /// 0 = plain, 1 = folder, 2 = document, 3 = buffer.
    pub(super) icon: u8,
}

impl Render for DragChipView {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(space(1.5)))
            .px(px(space(2.0)))
            .py(px(2.0))
            .rounded_sm()
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.accent)
            .text_size(px(12.0))
            .text_color(t.ink)
            .child(match self.icon {
                1 => folder_icon(t),
                2 => document_icon(t),
                _ => buffers_icon(t),
            })
            .child(self.label.clone())
    }
}

/// New weight of the left/top pair member after dragging a divider
/// by `delta_w` (in flex-weight units), keeping the pair sum and a
/// minimum weight on both sides (same floor as `resize_path`).
pub(super) fn dragged_prev_weight(w_prev: f32, w_next: f32, delta_w: f32) -> f32 {
    let lo = 0.12;
    let hi = (w_prev + w_next - lo).max(lo);
    (w_prev + delta_w).clamp(lo, hi)
}

#[cfg(test)]
mod split_drag_tests {
    use super::*;

    pub(super) fn leaf(id: usize) -> WinNode {
        WinNode::Leaf { id, buf: id }
    }

    #[test]
    pub(super) fn dragged_prev_weight_moves_and_clamps() {
        // Pair (1, 1): no move, grow prev, shrink prev.
        assert_eq!(dragged_prev_weight(1.0, 1.0, 0.0), 1.0);
        assert_eq!(dragged_prev_weight(1.0, 1.0, 0.5), 1.5);
        assert_eq!(dragged_prev_weight(1.0, 1.0, -0.5), 0.5);
        // Clamped at the 0.12 floor on both sides, pair sum kept.
        assert_eq!(dragged_prev_weight(1.0, 1.0, -10.0), 0.12);
        assert_eq!(dragged_prev_weight(1.0, 1.0, 10.0), 1.88);
        // Tiny pair: floor collapses to the midpoint-ish max.
        assert_eq!(dragged_prev_weight(0.1, 0.1, 5.0), 0.12);
    }

    #[test]
    pub(super) fn split_children_mut_follows_path() {
        let mut tree = WinNode::Split {
            horizontal: true,
            children: vec![
                (leaf(0), 1.0),
                (
                    WinNode::Split {
                        horizontal: false,
                        children: vec![(leaf(1), 2.0), (leaf(2), 3.0)],
                    },
                    1.0,
                ),
            ],
        };
        // Root path.
        let root = split_children_mut(&mut tree, &[]).unwrap();
        assert_eq!(root.len(), 2);
        root[0].1 = 4.0;
        // Nested path [1] reaches the inner split.
        let inner = split_children_mut(&mut tree, &[1]).unwrap();
        assert_eq!(inner.len(), 2);
        inner[1].1 = 5.0;
        // Out-of-range and leaf paths miss.
        assert!(split_children_mut(&mut tree, &[2]).is_none());
        assert!(split_children_mut(&mut tree, &[0]).is_none());
        // Sibling weights untouched by the inner edit.
        match &tree {
            WinNode::Split { children, .. } => {
                assert_eq!(children[0].1, 4.0);
                match &children[1].0 {
                    WinNode::Split {
                        children: inner, ..
                    } => {
                        assert_eq!(inner[0].1, 2.0);
                        assert_eq!(inner[1].1, 5.0);
                    }
                    _ => panic!("inner split expected"),
                }
            }
            _ => panic!("root split expected"),
        }
    }
}

/// In-progress mouse drag of a split divider.
#[derive(Debug, Clone)]
pub(super) struct SplitDrag {
    /// Child-index path of the split node being resized.
    path: Vec<usize>,
    /// Divider between children `index - 1` and `index`.
    index: usize,
    /// Side-by-side split (divider dragged along x)?
    horizontal: bool,
    /// Pointer coordinate along the split axis at drag start.
    start: f32,
    /// Pair weights at drag start.
    w_prev: f32,
    w_next: f32,
    /// Sum of all child weights at drag start (px ↔ weight scale).
    total_weight: f32,
    /// Split container length along the axis, in px, at drag start.
    container_len: f32,
}

/// Adjust the weight of the child on the path to leaf `id`, at the
/// nearest ancestor split with the target orientation.
pub(super) fn resize_path(node: &mut WinNode, id: usize, horizontal: bool, delta: f32) -> bool {
    match node {
        WinNode::Leaf { .. } => false,
        WinNode::Split {
            horizontal: h,
            children,
        } => {
            if *h == horizontal {
                for (child, w) in children.iter_mut() {
                    let mut leaves = Vec::new();
                    collect_leaves(child, &mut leaves);
                    if leaves.iter().any(|(lid, _)| *lid == id) {
                        *w = (*w + delta).clamp(0.12, 6.0);
                        return true;
                    }
                }
                false
            } else {
                children
                    .iter_mut()
                    .any(|(c, _)| resize_path(c, id, horizontal, delta))
            }
        }
    }
}

impl WorkspaceView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin_split_drag(
        &mut self,
        path: Vec<usize>,
        index: usize,
        horizontal: bool,
        w_prev: f32,
        w_next: f32,
        total_weight: f32,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let bounds = self.split_bounds.borrow().get(&path).cloned();
        let Some(bounds) = bounds else { return };
        let (start, container_len) = if horizontal {
            (f32::from(pos.x), f32::from(bounds.size.width))
        } else {
            (f32::from(pos.y), f32::from(bounds.size.height))
        };
        if container_len <= 0.0 {
            return;
        }
        self.split_drag = Some(SplitDrag {
            path,
            index,
            horizontal,
            start,
            w_prev,
            w_next,
            total_weight,
            container_len,
        });
        cx.notify();
    }

    /// True (once) if a drag just ended on this file: suppresses
    /// the synthetic click that would open it after releasing.
    pub(super) fn take_file_click_guard(&mut self, path: &Path) -> bool {
        match &self.click_guard_file {
            Some((p, until)) if p == path && Instant::now() < *until => {
                self.click_guard_file = None;
                true
            }
            _ => false,
        }
    }

    pub(super) fn take_buffer_click_guard(&mut self, bid: usize) -> bool {
        match &self.click_guard_buffer {
            Some((b, until)) if *b == bid && Instant::now() < *until => {
                self.click_guard_buffer = None;
                true
            }
            _ => false,
        }
    }

    /// Clear all drag state (Zed ProjectPanel::clear_drag_state).
    pub fn clear_drag_state(&mut self, cx: &mut Context<Self>) {
        let had = self.drag_target.take().is_some()
            | self.drag_source.take().is_some()
            | self.hover_scroll_task.take().is_some()
            | self.hover_expand_task.take().is_some()
            | self.files_drag_active;
        self.files_drag_active = false;
        self.hover_scroll_dir = 0;
        if had {
            cx.notify();
        }
    }

    pub(super) fn files_source_is(&self, path: &Path) -> bool {
        matches!(&self.drag_source, Some(DragSource::Files(p)) if p == path)
    }

    /// Edge-proximity autoscroll loop (Zed hover_scroll_task pattern).
    pub(super) fn kick_hover_scroll(
        &mut self,
        pos: Point<Pixels>,
        bounds: gpui::Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let y = f32::from(pos.y);
        let top = f32::from(bounds.top());
        let bottom = f32::from(bounds.bottom());
        let dir = if y < top + 28.0 {
            1
        } else if y > bottom - 28.0 {
            -1
        } else {
            0
        };
        if dir == 0 {
            self.hover_scroll_task.take();
            self.hover_scroll_dir = 0;
            return;
        }
        if self.hover_scroll_dir == dir && self.hover_scroll_task.is_some() {
            return;
        }
        self.hover_scroll_task.take();
        self.hover_scroll_dir = dir;
        self.hover_scroll_task = Some(cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                loop {
                    let cont = this
                        .update(cx, |ws, cx| {
                            if ws.hover_scroll_task.is_none() || ws.hover_scroll_dir == 0 {
                                return false;
                            }
                            let dir = ws.hover_scroll_dir;
                            let cur = ws.sidebar_scroll.offset();
                            let max = f32::from(ws.sidebar_scroll.max_offset().y);
                            let next = if dir > 0 {
                                (f32::from(cur.y) + 10.0).min(0.0)
                            } else {
                                (f32::from(cur.y) - 10.0).max(-max)
                            };
                            ws.sidebar_scroll.set_offset(gpui::point(cur.x, px(next)));
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if !cont {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                }
            },
        ));
    }

    /// Expand a collapsed folder hovered for 500ms during a drag
    /// (Zed hover_expand_task pattern).
    pub(super) fn kick_hover_expand(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        // The synthetic ".." parent row is outside the displayed
        // tree: hovering it never expands anything.
        if self.files_root().parent() == Some(dir.as_path()) {
            return;
        }
        if self.expanded_dirs.contains(&dir) || self.hover_expand_task.is_some() {
            return;
        }
        let weak = cx.entity().downgrade();
        self.hover_expand_task = Some(cx.spawn(
            async move |_this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let _ = weak.update(cx, |ws, cx| {
                    if matches!(&ws.drag_target, Some(DragTarget::EntryDir(p)) if p == &dir)
                        && !ws.expanded_dirs.contains(&dir)
                    {
                        ws.expanded_dirs.insert(dir.clone());
                        ws.refresh_files();
                        ws.hover_expand_task = None;
                        cx.notify();
                    }
                });
            },
        ));
    }

    /// Central Files drag-target computation from painted row
    /// bounds (mirrors the Buffers approach): dir row -> itself,
    /// ".." row -> parent of the displayed root, file row -> parent
    /// folder, header/gap zones -> root.
    pub(super) fn files_target_at(&self, pos: Point<Pixels>) -> Option<DragTarget> {
        let rows = self.files_row_bounds.borrow();
        if rows.is_empty() || self.files_visual_rows.is_empty() {
            return None;
        }
        let root = self.files_root();
        let kind_target = |kind: &FilesRowKind| -> DragTarget {
            match kind {
                FilesRowKind::Dir(d) | FilesRowKind::Parent(d) => DragTarget::EntryDir(d.clone()),
                FilesRowKind::File(f) => {
                    let parent = f
                        .parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| root.clone());
                    if parent == root {
                        DragTarget::Background
                    } else {
                        DragTarget::EntryDir(parent)
                    }
                }
            }
        };
        let first_top = rows.first().unwrap().top();
        if pos.y < first_top - px(130.0) {
            return None;
        }
        if pos.y < first_top {
            return Some(DragTarget::Background);
        }
        for (i, b) in rows.iter().enumerate() {
            if pos.y < b.bottom() {
                let kind = if pos.y < b.top() && i > 0 {
                    &self.files_visual_rows[i - 1]
                } else {
                    &self.files_visual_rows[i.min(self.files_visual_rows.len() - 1)]
                };
                return Some(kind_target(kind));
            }
        }
        let last_bottom = rows.last().unwrap().bottom();
        if pos.y < last_bottom + px(80.0) {
            Some(DragTarget::Background)
        } else {
            None
        }
    }

    /// External files dropped on Files (folder row -> into it,
    /// elsewhere -> current root). Same-filesystem drops move,
    /// cross-device drops copy; conflicts never overwrite.
    pub(super) fn handle_external_files_drop(
        &mut self,
        paths: &[PathBuf],
        dest_dir: &Path,
        copy: bool,
        cx: &mut Context<Self>,
    ) {
        self.clear_drag_state(cx);
        let dest_dir = canon_or(dest_dir.to_path_buf());
        let mut ok = 0usize;
        for src in paths {
            let Some(name) = src.file_name() else {
                continue;
            };
            let dest = dest_dir.join(name);
            let src_c = canon_or(src.to_path_buf());
            if dest == src_c {
                continue;
            }
            if src.is_dir() && dest_dir.starts_with(&src_c) {
                self.set_status("Cannot drop a directory into itself", cx);
                continue;
            }
            if dest.exists() || dest.symlink_metadata().is_ok() {
                self.set_status(format!("{} already exists", dest.display()), cx);
                continue;
            }
            let result = if copy || !self.service.same_filesystem(src, &dest_dir) {
                self.service.copy_path(src, &dest)
            } else {
                self.service.move_path(src, &dest)
            };
            match result {
                Ok(()) => ok += 1,
                Err(e) => self.set_status(e, cx),
            }
        }
        if ok > 0 {
            self.expanded_dirs.insert(dest_dir.clone());
            self.refresh_files();
            self.set_status(
                format!("Dropped {ok} item(s) into {}", dest_dir.display()),
                cx,
            );
        }
        cx.notify();
    }

    /// Internal Files drag: move `src` into `dest_dir`.
    pub(super) fn handle_internal_files_drop(
        &mut self,
        src: &Path,
        dest_dir: &Path,
        copy: bool,
        cx: &mut Context<Self>,
    ) {
        self.clear_drag_state(cx);
        let dest_dir = canon_or(dest_dir.to_path_buf());
        let src_c = canon_or(src.to_path_buf());
        let Some(name) = src.file_name() else { return };
        let dest = dest_dir.join(name);
        if dest == src_c || dest_dir == src_c.parent().unwrap_or(&dest_dir) && dest == src_c {
            cx.notify();
            return;
        }
        if src_c.is_dir() && dest_dir.starts_with(&src_c) {
            self.set_status("Cannot move a directory into itself or a child", cx);
            cx.notify();
            return;
        }
        if dest.exists() || dest.symlink_metadata().is_ok() {
            self.set_status(format!("{} already exists", dest.display()), cx);
            cx.notify();
            return;
        }
        // Dropping on the current parent is a no-op, not an error.
        if src_c.parent() == Some(dest_dir.as_path()) {
            cx.notify();
            return;
        }
        let result = if copy {
            self.service.copy_path(src, &dest)
        } else {
            self.service.move_path(src, &dest)
        };
        match result {
            Ok(()) => {
                self.expanded_dirs.insert(dest_dir.clone());
                self.refresh_files();
                self.set_status(
                    format!(
                        "{} to {}",
                        if copy { "Copied" } else { "Moved" },
                        dest.display()
                    ),
                    cx,
                );
            }
            Err(e) => self.set_status(e, cx),
        }
        cx.notify();
    }

    /// Live-reorder a buffer during drag: the row itself moves to
    /// the target slot immediately, other rows shift around it.
    pub(super) fn move_buffer_live(
        &mut self,
        from_id: usize,
        to_index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(from) = self
            .editors
            .iter()
            .position(|e| e.read(cx).buffer.id == from_id)
        else {
            cx.notify();
            return;
        };
        let to_index = to_index.min(self.editors.len());
        if from == to_index || from + 1 == to_index {
            cx.notify();
            return;
        }
        let old_ids: Vec<usize> = self.editors.iter().map(|e| e.read(cx).buffer.id).collect();
        let item = self.editors.remove(from);
        let insert_at = if to_index > from {
            to_index - 1
        } else {
            to_index
        };
        self.editors.insert(insert_at, item);
        let new_ids: Vec<usize> = self.editors.iter().map(|e| e.read(cx).buffer.id).collect();
        let mut remap: HashMap<usize, usize> = HashMap::new();
        for (old_idx, id) in old_ids.iter().enumerate() {
            if let Some(new_idx) = new_ids.iter().position(|n| n == id) {
                remap.insert(old_idx, new_idx);
            }
        }
        for_each_leaf_mut(&mut self.win_tree, &mut |buf| {
            if let Some(n) = remap.get(buf) {
                *buf = *n;
            }
        });
        self.ensure_pane_editors(cx);
        cx.notify();
    }

    pub(super) fn on_sidebar_mouse_move(
        &mut self,
        _ev: &MouseMoveEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Force a repaint so .hover styles inside the scroll container
        // update without waiting for a scroll event.
        cx.notify();
    }

    pub(super) fn on_root_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_shift_held(ev.modifiers.shift, cx);
        // Split-divider drag (mouse equivalent of the resize
        // hotkeys/repeat-map): convert pointer px to flex weights
        // against the container length snapshot from drag start.
        if let Some(sd) = self.split_drag.clone() {
            let pos = if sd.horizontal {
                f32::from(ev.position.x)
            } else {
                f32::from(ev.position.y)
            };
            let delta_w = (pos - sd.start) / sd.container_len * sd.total_weight;
            let new_prev = dragged_prev_weight(sd.w_prev, sd.w_next, delta_w);
            let pair = sd.w_prev + sd.w_next;
            if let Some(children) = split_children_mut(&mut self.win_tree, &sd.path)
                && sd.index >= 1
                && sd.index < children.len()
            {
                children[sd.index - 1].1 = new_prev;
                children[sd.index].1 = pair - new_prev;
            }
            cx.notify();
            return;
        }
        let Some(drag) = self.drag else { return };
        let pos = ev.position;
        if let Some(start) = self.drag_start {
            let dx = f32::from(pos.x) - f32::from(start.x);
            let dy = f32::from(pos.y) - f32::from(start.y);
            if dx.abs() > 4.0 || dy.abs() > 4.0 {
                self.drag_moved = true;
            }
        }
        if !self.drag_moved {
            return;
        }
        match drag {
            DragKind::Sidebar => {
                self.sidebar_width = f32::from(pos.x).clamp(180.0, 460.0);
            }
            DragKind::Inspector => {
                let w = window.viewport_size();
                let total = f32::from(w.width);
                let x = f32::from(pos.x);
                self.inspector_width = (total - x).clamp(200.0, 520.0);
            }
            DragKind::Agenda => {
                let h = window.viewport_size();
                let total = f32::from(h.height);
                let y = f32::from(pos.y);
                // Modeline (30px) + echo area (26px) at the bottom.
                self.agenda.height = (total - y - 56.0).clamp(140.0, 620.0);
                // Dragging up from the closed strip opens the panel.
                self.agenda.open = true;
            }
        }
        cx.notify();
    }

    pub(super) fn on_root_mouse_up(
        &mut self,
        _: &MouseUpEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.split_drag = None;
        if !self.drag_moved {
            match self.drag {
                Some(DragKind::Sidebar) => self.sidebar_open = !self.sidebar_open,
                Some(DragKind::Inspector) => self.inspector_open = !self.inspector_open,
                Some(DragKind::Agenda) => {
                    if self.agenda.open {
                        self.agenda.open = false;
                        self.agenda.focused = false;
                    } else {
                        self.agenda_show(cx);
                    }
                }
                _ => {}
            }
        }
        self.drag = None;
        self.drag_start = None;
        self.drag_moved = false;
        if self.drag_source.is_some() {
            self.clear_drag_state(cx);
        }
        cx.notify();
    }
}
