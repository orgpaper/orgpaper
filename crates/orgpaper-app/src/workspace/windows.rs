use super::*;
/// Window tree (Emacs frame model): leaves are windows showing a
/// buffer (the same buffer may appear in several leaves), internal
/// nodes split side-by-side (`horizontal`) or stacked. Sizes are
/// flex-grow weights.
#[derive(Debug, Clone)]
pub(super) enum WinNode {
    Leaf {
        id: usize,
        buf: usize,
    },
    Split {
        horizontal: bool,
        children: Vec<(WinNode, f32)>,
    },
}

pub(super) fn collect_leaves(node: &WinNode, out: &mut Vec<(usize, usize)>) {
    match node {
        WinNode::Leaf { id, buf } => out.push((*id, *buf)),
        WinNode::Split { children, .. } => {
            for (child, _) in children {
                collect_leaves(child, out);
            }
        }
    }
}

pub(super) fn find_leaf_buf_mut<'a>(node: &'a mut WinNode, id: usize) -> Option<&'a mut usize> {
    match node {
        WinNode::Leaf { id: lid, buf } if *lid == id => Some(buf),
        WinNode::Leaf { .. } => None,
        WinNode::Split { children, .. } => children
            .iter_mut()
            .find_map(|(child, _)| find_leaf_buf_mut(child, id)),
    }
}

pub(super) fn leaf_buf_of(node: &WinNode, id: usize) -> Option<usize> {
    match node {
        WinNode::Leaf { id: lid, buf } if *lid == id => Some(*buf),
        WinNode::Leaf { .. } => None,
        WinNode::Split { children, .. } => children.iter().find_map(|(c, _)| leaf_buf_of(c, id)),
    }
}

pub(super) fn for_each_leaf_mut(node: &mut WinNode, f: &mut dyn FnMut(&mut usize)) {
    match node {
        WinNode::Leaf { buf, .. } => f(buf),
        WinNode::Split { children, .. } => {
            for (child, _) in children {
                for_each_leaf_mut(child, f);
            }
        }
    }
}

/// Replace leaf `id` with a split of (old leaf, new leaf showing
/// `new_buf`). Flattens into a parent split of the same orientation.
pub(super) fn split_leaf(
    node: &mut WinNode,
    id: usize,
    horizontal: bool,
    new_buf: usize,
    new_id: usize,
) -> bool {
    match node {
        WinNode::Leaf { id: lid, buf } if *lid == id => {
            let old = WinNode::Leaf {
                id: *lid,
                buf: *buf,
            };
            let new_leaf = WinNode::Leaf {
                id: new_id,
                buf: new_buf,
            };
            *node = WinNode::Split {
                horizontal,
                children: vec![(old, 1.0), (new_leaf, 1.0)],
            };
            true
        }
        WinNode::Leaf { .. } => false,
        WinNode::Split {
            horizontal: h,
            children,
        } => {
            if *h == horizontal {
                for i in 0..children.len() {
                    if let WinNode::Leaf { id: lid, buf: lb } = children[i].0 {
                        if lid == id {
                            let w = children[i].1;
                            let old = WinNode::Leaf { id: lid, buf: lb };
                            children[i] = (old, w / 2.0);
                            children.insert(
                                i + 1,
                                (
                                    WinNode::Leaf {
                                        id: new_id,
                                        buf: new_buf,
                                    },
                                    w / 2.0,
                                ),
                            );
                            return true;
                        }
                    }
                }
            }
            children
                .iter_mut()
                .any(|(child, _)| split_leaf(child, id, horizontal, new_buf, new_id))
        }
    }
}

/// Remove leaf `id`; collapses splits that drop to one child.
pub(super) fn remove_leaf(node: &mut WinNode, id: usize) -> bool {
    match node {
        WinNode::Leaf { .. } => false,
        WinNode::Split { children, .. } => {
            if let Some(pos) = children
                .iter()
                .position(|(c, _)| matches!(c, WinNode::Leaf { id: lid, .. } if *lid == id))
            {
                children.remove(pos);
            } else if !children.iter_mut().any(|(c, _)| remove_leaf(c, id)) {
                return false;
            }
            if children.len() == 1 {
                let (only, _) = children[0].clone();
                *node = only;
            }
            true
        }
    }
}

pub(super) fn balance_node(node: &mut WinNode) {
    if let WinNode::Split { children, .. } = node {
        for (child, w) in children.iter_mut() {
            *w = 1.0;
            balance_node(child);
        }
    }
}

/// Children of the split at `path` (child indices from the root),
/// for mouse-dragging a divider.
pub(super) fn split_children_mut<'a>(
    node: &'a mut WinNode,
    path: &[usize],
) -> Option<&'a mut Vec<(WinNode, f32)>> {
    if path.is_empty() {
        return match node {
            WinNode::Split { children, .. } => Some(children),
            WinNode::Leaf { .. } => None,
        };
    }
    match node {
        WinNode::Split { children, .. } => {
            let (child, _) = children.get_mut(path[0])?;
            split_children_mut(child, &path[1..])
        }
        WinNode::Leaf { .. } => None,
    }
}

/// Buffer index `delta` steps from `cur` in a list of `count`
/// buffers (wraps both ways); `None` when there are no buffers.
pub(super) fn next_buffer_index(cur: usize, count: usize, delta: i32) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let n = count as i32;
    Some((cur as i32 + delta).rem_euclid(n) as usize)
}

impl WorkspaceView {
    pub(super) fn leaves(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        collect_leaves(&self.win_tree, &mut out);
        out
    }

    pub(super) fn focused_leaf(&self) -> usize {
        let leaves = self.leaves();
        if leaves.iter().any(|(id, _)| *id == self.win_focus) {
            self.win_focus
        } else {
            leaves.first().map(|(id, _)| *id).unwrap_or(0)
        }
    }

    pub(super) fn focused_editor(&self) -> Entity<EditorView> {
        self.pane_editor_for(self.focused_leaf())
    }

    pub(super) fn focused_buffer_idx(&self) -> usize {
        leaf_buf_of(&self.win_tree, self.focused_leaf())
            .unwrap_or(0)
            .min(self.editors.len().saturating_sub(1))
    }

    /// First window id showing buffer `buf_idx`, if any.
    pub(super) fn window_of_buffer(&self, buf_idx: usize) -> Option<usize> {
        self.leaves()
            .iter()
            .find(|(_, b)| *b == buf_idx)
            .map(|(id, _)| *id)
    }

    /// Editor entity for a window: the primary buffer editor for the
    /// first leaf showing a buffer, its pane duplicate afterwards.
    pub(super) fn pane_editor_for(&self, win_id: usize) -> Entity<EditorView> {
        let buf = leaf_buf_of(&self.win_tree, win_id)
            .unwrap_or(0)
            .min(self.editors.len().saturating_sub(1));
        if let Some(entity) = self.pane_editors.get(&win_id) {
            return entity.clone();
        }
        self.editors[buf].clone()
    }

    pub(super) fn all_editor_entities(&self) -> Vec<Entity<EditorView>> {
        let mut out = self.editors.clone();
        out.extend(self.pane_editors.values().cloned());
        out
    }

    /// Create/remove pane duplicates so every non-primary leaf has
    /// one (a leaf is primary for its buffer when it is the first
    /// leaf, in tree order, showing that buffer).
    pub(super) fn ensure_pane_editors(&mut self, cx: &mut Context<Self>) {
        let leaves = self.leaves();
        let mut primary_seen: HashSet<usize> = HashSet::new();
        let mut needed: HashSet<usize> = HashSet::new();
        for (win_id, buf) in &leaves {
            if primary_seen.insert(*buf) && self.editors.get(*buf).is_some() {
                continue;
            }
            needed.insert(*win_id);
        }
        self.pane_editors.retain(|win, _| needed.contains(win));
        for win_id in needed {
            let buf = leaf_buf_of(&self.win_tree, win_id).unwrap_or(0);
            let Some(primary) = self.editors.get(buf) else {
                continue;
            };
            let primary_id = primary.read(cx).buffer.id;
            let stale = self
                .pane_editors
                .get(&win_id)
                .map(|e| e.read(cx).buffer.id != primary_id)
                .unwrap_or(false);
            if stale {
                self.pane_editors.remove(&win_id);
            }
            if !self.pane_editors.contains_key(&win_id) {
                let clone = primary.read(cx).buffer.clone();
                let entity = self.make_editor(clone, cx);
                self.pane_editors.insert(win_id, entity);
            }
        }
    }

    /// Set the buffer shown by window `win_id` (no-op if unknown).
    pub(super) fn set_leaf_buffer(&mut self, win_id: usize, buf_idx: usize) {
        if let Some(buf) = find_leaf_buf_mut(&mut self.win_tree, win_id) {
            *buf = buf_idx;
        }
    }

    /// Split the focused window, showing `buf_idx` in the new window
    /// (same buffer when `buf_idx` is the focused window's buffer).
    /// Returns the new window id.
    pub(super) fn split_focused_with(
        &mut self,
        horizontal: bool,
        buf_idx: usize,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        // No fixed window count limit: refuse only when the new pane
        // would be too small to work in (roughly <15 columns wide
        // for side-by-side, <~4 lines tall for stacked splits).
        if let Some((pw, ph)) = self.focused_editor().read(cx).pane_size() {
            if horizontal && pw / 2.0 < 124.0 {
                self.set_status("Window too narrow to split right", cx);
                return None;
            }
            if !horizontal && ph / 2.0 < 110.0 {
                self.set_status("Window too short to split below", cx);
                return None;
            }
        }
        let focused = self.focused_leaf();
        let new_id = self.next_window_id;
        self.next_window_id += 1;
        if split_leaf(&mut self.win_tree, focused, horizontal, buf_idx, new_id) {
            self.win_focus = new_id;
            self.ensure_pane_editors(cx);
            Some(new_id)
        } else {
            None
        }
    }

    /// Show a buffer in a window: focus its window if shown, replace
    /// a lone scratch window, else split the focused window to the
    /// right. The buffer list keeps every opened buffer (Emacs model).
    pub(super) fn display_buffer(&mut self, buf_idx: usize, cx: &mut Context<Self>) {
        if let Some(w) = self.window_of_buffer(buf_idx) {
            self.win_focus = w;
            self.ensure_pane_editors(cx);
            return;
        }
        let leaves = self.leaves();
        if leaves.len() == 1 {
            let sole_buf = leaves[0].1;
            if self.editors[sole_buf].read(cx).buffer.is_scratch() {
                let win = leaves[0].0;
                self.set_leaf_buffer(win, buf_idx);
                self.win_focus = win;
                self.ensure_pane_editors(cx);
                return;
            }
        }
        if self.split_focused_with(true, buf_idx, cx).is_none() {
            let win = self.focused_leaf();
            self.set_leaf_buffer(win, buf_idx);
            self.win_focus = win;
            self.ensure_pane_editors(cx);
        }
    }

    pub(super) fn focus_pane(
        &mut self,
        win_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if leaf_buf_of(&self.win_tree, win_id).is_none() {
            return;
        }
        self.agenda.focused = false;
        self.win_focus = win_id;
        self.ensure_pane_editors(cx);
        let handle = self.pane_editor_for(win_id).read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Focus the leaf `delta` positions after the focused one (wraps).
    pub(super) fn focus_window_by(
        &mut self,
        delta: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let leaves = self.leaves();
        if leaves.is_empty() {
            return;
        }
        let cur = leaves
            .iter()
            .position(|(id, _)| *id == self.focused_leaf())
            .unwrap_or(0);
        let n = leaves.len() as i32;
        let next = leaves[(cur as i32 + delta).rem_euclid(n) as usize].0;
        self.focus_pane(next, window, cx);
    }

    /// next-buffer / previous-buffer (C-x <right>/<left>): switch
    /// the focused window to the next/previous buffer in the
    /// buffer list (Emacs `next-buffer` semantics — buffers, not
    /// windows; `other-window` on C-x o covers panes). The buffer
    /// changes in the current window only: when the target buffer
    /// is already shown in another window, focus stays here and
    /// this window shows it too (explicit switch-to-buffer is the
    /// command that jumps to the window showing a buffer).
    pub(super) fn cycle_buffer(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = next_buffer_index(self.focused_buffer_idx(), self.editors.len(), delta)
        else {
            return;
        };
        if idx == self.focused_buffer_idx() {
            return;
        }
        self.agenda.focused = false;
        let win = self.focused_leaf();
        self.set_leaf_buffer(win, idx);
        self.win_focus = win;
        self.ensure_pane_editors(cx);
        self.focus_editor_view(window, cx);
        cx.notify();
    }

    pub(super) fn switch_to_buffer(
        &mut self,
        buf_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = self
            .editors
            .get(buf_idx)
            .and_then(|e| e.read(cx).buffer.path.clone())
        {
            // Buffer switching boosts frecency for this session
            // only; it must not persist across restarts.
            self.record_file_use_session(&p);
        }
        if let Some(w) = self.window_of_buffer(buf_idx) {
            self.focus_pane(w, window, cx);
            self.maybe_prompt_external_change(buf_idx, window, cx);
            return;
        }
        let win = self.focused_leaf();
        self.set_leaf_buffer(win, buf_idx);
        self.win_focus = win;
        self.ensure_pane_editors(cx);
        self.focus_editor_view(window, cx);
        self.maybe_prompt_external_change(buf_idx, window, cx);
        cx.notify();
    }

    pub(super) fn focus_editor_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.focused_editor().read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// When switching to a dirty buffer whose file changed on disk,
    /// surface the same y/n/r confirmation used by save.
    fn maybe_prompt_external_change(
        &mut self,
        buf_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_confirm.is_some()
            || self.minibuffer.read(cx).state.mode != crate::minibuffer::MiniMode::Hidden
        {
            return;
        }
        let Some(ed) = self.editors.get(buf_idx).cloned() else {
            return;
        };
        let (bid, name, changed) = {
            let b = &ed.read(cx).buffer;
            let changed = b.is_dirty()
                && b.path
                    .as_deref()
                    .map(|p| self.buffer_changed_on_disk(p, b.saved_hash))
                    .unwrap_or(false);
            (b.id, b.display_name(), changed)
        };
        if !changed {
            return;
        }
        self.pending_confirm = Some(ConfirmKind::SaveAnyway { bid });
        self.open_confirm_yn(
            &format!(
                "{name} changed on disk; really edit the buffer? (y, n, r or {}) ",
                confirm_help_key(self.keymap.profile())
            ),
            window,
            cx,
        );
    }

    /// Remove a window only; its buffer stays in the buffer list.
    /// Focus moves to the next window in traversal order.
    pub(super) fn close_pane(&mut self, win_id: usize, cx: &mut Context<Self>) {
        let leaves = self.leaves();
        if leaves.len() <= 1 {
            return;
        }
        let Some(idx) = leaves.iter().position(|(id, _)| *id == win_id) else {
            return;
        };
        let was_focused = self.focused_leaf() == win_id;
        if !remove_leaf(&mut self.win_tree, win_id) {
            return;
        }
        self.pane_editors.remove(&win_id);
        self.line_numbers_local.remove(&win_id);
        if was_focused {
            let now = self.leaves();
            let next = now.get(idx).or_else(|| now.last()).map(|(id, _)| *id);
            if let Some(next) = next {
                self.win_focus = next;
            }
        }
        self.ensure_pane_editors(cx);
        cx.notify();
    }

    pub(super) fn render_panes(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.ensure_pane_editors(cx);
        self.sync_all_spell_states(cx);
        self.apply_line_numbers(cx);
        // Refreshed by prepaint below during this frame's paint.
        self.split_bounds.borrow_mut().clear();
        let tree = self.win_tree.clone();
        self.render_win_node(&tree, &[], cx)
    }

    pub(super) fn render_win_node(
        &self,
        node: &WinNode,
        path: &[usize],
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let t = self.theme;
        match node {
            WinNode::Leaf { id, .. } => {
                let win_id = *id;
                let ed = self.pane_editor_for(win_id);
                let this = cx.entity();
                // Focused window gets a soft accent frame — only
                // when several windows are open (a lone window needs
                // no marker). The 2px border is always reserved so
                // focus switches don't shift content.
                let focused = win_id == self.focused_leaf() && self.leaves().len() > 1;
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .min_w(px(0.0))
                    .relative()
                    .border_2()
                    .border_color(if focused {
                        let mut c = t.accent;
                        c.a = 0.5;
                        c
                    } else {
                        gpui::Hsla::transparent_black()
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this.update(cx, |ws, cx| ws.focus_pane(win_id, window, cx));
                        },
                    )
                    .child(ed)
                    .into_any_element()
            }
            WinNode::Split {
                horizontal,
                children,
            } => {
                let mut container = if *horizontal {
                    div()
                        .flex()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                };
                // Container bounds (union of child bounds) for
                // divider-drag px→weight conversion.
                let bounds_cell = self.split_bounds.clone();
                let path_prepaint = path.to_vec();
                container = container.on_children_prepainted(move |bounds, _w, _cx| {
                    if let Some(first) = bounds.first() {
                        let (mut min_x, mut min_y) = (first.origin.x, first.origin.y);
                        let (mut max_x, mut max_y) = (
                            first.origin.x + first.size.width,
                            first.origin.y + first.size.height,
                        );
                        for b in &bounds[1..] {
                            min_x = min_x.min(b.origin.x);
                            min_y = min_y.min(b.origin.y);
                            max_x = max_x.max(b.origin.x + b.size.width);
                            max_y = max_y.max(b.origin.y + b.size.height);
                        }
                        let union = gpui::Bounds::from_corners(
                            gpui::point(min_x, min_y),
                            gpui::point(max_x, max_y),
                        );
                        bounds_cell
                            .borrow_mut()
                            .insert(path_prepaint.clone(), union);
                    }
                });
                let total_weight: f32 = children.iter().map(|(_, w)| *w).sum();
                let this = cx.entity();
                for (i, (child, weight)) in children.iter().enumerate() {
                    if i > 0 {
                        // Draggable divider: a 9px hit strip with
                        // negative margins (net 1px layout) around
                        // the visible 1px rule; hover accents it.
                        let group = format!("split-divider-{path:?}-{i}");
                        let div_path = path.to_vec();
                        let w_prev = children[i - 1].1;
                        let w_next = *weight;
                        let horiz = *horizontal;
                        let on_down = {
                            let this_d = this.clone();
                            move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this_d.update(cx, |ws, cx| {
                                    ws.begin_split_drag(
                                        div_path.clone(),
                                        i,
                                        horiz,
                                        w_prev,
                                        w_next,
                                        total_weight,
                                        ev.position,
                                        cx,
                                    )
                                });
                            }
                        };
                        let strip = if horiz {
                            div()
                                .w(px(9.0))
                                .mx(px(-4.0))
                                .flex_none()
                                .cursor_ew_resize()
                                .group(group.clone())
                                .hover(|s| s.bg(t.chip_bg))
                                .on_mouse_down(MouseButton::Left, on_down)
                                .child(
                                    div()
                                        .w(px(1.0))
                                        .h_full()
                                        .ml(px(4.0))
                                        .bg(t.border)
                                        .group_hover(group.clone(), |s| s.bg(t.accent)),
                                )
                        } else {
                            div()
                                .h(px(9.0))
                                .my(px(-4.0))
                                .flex_none()
                                .cursor_ns_resize()
                                .group(group.clone())
                                .hover(|s| s.bg(t.chip_bg))
                                .on_mouse_down(MouseButton::Left, on_down)
                                .child(
                                    div()
                                        .h(px(1.0))
                                        .w_full()
                                        .mt(px(4.0))
                                        .bg(t.border)
                                        .group_hover(group.clone(), |s| s.bg(t.accent)),
                                )
                        };
                        container = container.child(strip);
                    }
                    let mut child_path = path.to_vec();
                    child_path.push(i);
                    container = container.child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_grow(*weight)
                            .flex_basis(px(0.0))
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .child(self.render_win_node(child, &child_path, cx)),
                    );
                }
                container.into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod buffer_cycle_tests {
    use super::*;

    #[test]
    pub(super) fn next_buffer_index_wraps_both_ways() {
        assert_eq!(next_buffer_index(0, 3, 1), Some(1));
        assert_eq!(next_buffer_index(2, 3, 1), Some(0));
        assert_eq!(next_buffer_index(0, 3, -1), Some(2));
        assert_eq!(next_buffer_index(1, 3, -1), Some(0));
        assert_eq!(next_buffer_index(0, 1, 1), Some(0));
        assert_eq!(next_buffer_index(0, 0, 1), None);
    }
}
