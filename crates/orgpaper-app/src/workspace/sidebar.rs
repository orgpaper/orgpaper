use super::*;

impl WorkspaceView {
    pub(super) fn render_sidebar(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        // An open context menu owns hover: sidebar rows under it
        // must not light up at the same time (8.8).
        let menu_open = self.context_menu.is_some()
            || self.editor_menu.is_some()
            || self.context_popup.is_some();
        let this = cx.entity();
        let mut col = div()
            .flex()
            .flex_col()
            .w(px(self.sidebar_width))
            .h_full()
            .bg(t.sidebar_bg)
            .p(px(space(2.0)))
            .gap(px(space(1.0)))
            .id("sidebar-scroll")
            .track_scroll(&self.sidebar_scroll)
            .overflow_y_scroll()
            .on_mouse_move(cx.listener(Self::on_sidebar_mouse_move))
            .on_mouse_up(MouseButton::Left, {
                let this_up = this.clone();
                move |_ev: &MouseUpEvent, _w: &mut Window, cx: &mut App| {
                    this_up.update(cx, |ws, cx| {
                        if ws.drag_source.is_some() {
                            ws.clear_drag_state(cx);
                        }
                    });
                }
            })
            .on_drag_move::<ExternalPaths>({
                let this_dm = this.clone();
                move |ev: &DragMoveEvent<ExternalPaths>, _w: &mut Window, cx: &mut App| {
                    let pos = ev.event.position;
                    let bounds = ev.bounds;
                    let first = ev.drag(cx).paths().first().cloned();
                    let copy_mod = is_copy_modifier(&ev.event.modifiers);
                    this_dm.update(cx, |ws, cx| {
                        if !bounds.contains(&pos) {
                            ws.clear_drag_state(cx);
                            return;
                        }
                        ws.files_drag_active = true;
                        ws.kick_hover_scroll(pos, bounds, cx);
                        let target = ws.files_target_at(pos);
                        let target_dir = match &target {
                            Some(DragTarget::EntryDir(p)) => Some(p.clone()),
                            Some(DragTarget::Background) => Some(ws.files_root()),
                            _ => None,
                        };
                        ws.hover_copy = copy_mod
                            || target_dir.as_ref().is_some_and(|d| {
                                first
                                    .as_ref()
                                    .is_some_and(|f| !ws.service.same_filesystem(f, d))
                            });
                        ws.drag_target = target;
                        if let Some(DragTarget::EntryDir(d)) = &ws.drag_target.clone() {
                            let d = d.clone();
                            ws.kick_hover_expand(d, cx);
                        }
                        cx.notify();
                    });
                }
            })
            .on_drag_move::<FileDragPayload>({
                let this_dm = this.clone();
                move |ev: &DragMoveEvent<FileDragPayload>, _w: &mut Window, cx: &mut App| {
                    let pos = ev.event.position;
                    let bounds = ev.bounds;
                    let src = ev.drag(cx).0.clone();
                    let copy_mod = is_copy_modifier(&ev.event.modifiers);
                    this_dm.update(cx, |ws, cx| {
                        if !bounds.contains(&pos) {
                            ws.clear_drag_state(cx);
                            return;
                        }
                        ws.files_drag_active = true;
                        ws.hover_copy = copy_mod;
                        ws.kick_hover_scroll(pos, bounds, cx);
                        ws.drag_source = Some(DragSource::Files(src.clone()));
                        ws.click_guard_file =
                            Some((src, Instant::now() + Duration::from_millis(700)));
                        ws.drag_target = ws.files_target_at(pos);
                        if let Some(DragTarget::EntryDir(d)) = &ws.drag_target.clone() {
                            let d = d.clone();
                            ws.kick_hover_expand(d, cx);
                        }
                        cx.notify();
                    });
                }
            })
            .on_drag_move::<BufferDragPayload>({
                let this_dm = this.clone();
                move |ev: &DragMoveEvent<BufferDragPayload>, _w: &mut Window, cx: &mut App| {
                    let pos = ev.event.position;
                    let bounds = ev.bounds;
                    let dragged = ev.drag(cx).0;
                    this_dm.update(cx, |ws, cx| {
                        if !bounds.contains(&pos) {
                            ws.clear_drag_state(cx);
                            return;
                        }
                        ws.kick_hover_scroll(pos, bounds, cx);
                        ws.drag_source = Some(DragSource::Buffer(dragged));
                        ws.click_guard_buffer =
                            Some((dragged, Instant::now() + Duration::from_millis(700)));
                        // Central target computation from painted row
                        // bounds (visual order, source row included at
                        // its live position): slot walks smoothly in
                        // both directions, no dead zones.
                        let rows: Vec<gpui::Bounds<Pixels>> = ws.buffer_row_bounds.borrow().clone();
                        if rows.is_empty() {
                            return;
                        }
                        let src_ix = ws
                            .editors
                            .iter()
                            .position(|e| e.read(cx).buffer.id == dragged);
                        let Some(src_ix) = src_ix else { return };
                        let mut slot = rows.len();
                        for (v, b) in rows.iter().enumerate() {
                            if pos.y < b.top() {
                                slot = v;
                                break;
                            }
                            if pos.y < b.bottom() {
                                let mid = b.top() + (b.bottom() - b.top()) / 2.0;
                                slot = if pos.y < mid { v } else { v + 1 };
                                break;
                            }
                        }
                        if slot != src_ix && slot != src_ix + 1 {
                            ws.move_buffer_live(dragged, slot, cx);
                        }
                    });
                }
            })
            .on_drop::<ExternalPaths>({
                let this_drop = this.clone();
                let root_drop = self.files_root();
                move |paths: &ExternalPaths, window: &mut Window, cx: &mut App| {
                    let copy = is_copy_modifier(&window.modifiers());
                    let list: Vec<PathBuf> = paths.paths().to_vec();
                    this_drop.update(cx, |ws, cx| {
                        ws.handle_external_files_drop(&list, &root_drop, copy, cx)
                    });
                    cx.stop_propagation();
                }
            })
            .on_mouse_exit({
                let this_exit = this.clone();
                move |_ev: &gpui::MouseExitEvent, _w: &mut Window, cx: &mut App| {
                    this_exit.update(cx, |ws, cx| ws.clear_drag_state(cx));
                }
            })
            .on_file_drop_exit({
                let this_exit = this.clone();
                move |_ev: &gpui::FileDropEvent, _w: &mut Window, cx: &mut App| {
                    this_exit.update(cx, |ws, cx| ws.clear_drag_state(cx));
                }
            });

        // Pinned (only rendered when something is pinned; Capture and
        // Search live in the modeline now).
        if !self.pinned.is_empty() {
            col = col.child(section_header(
                "Pinned",
                true,
                t,
                "pinned",
                pin_icon(t, false),
                menu_open,
                {
                    let this = this.clone();
                    move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        this.update(cx, |ws, cx| {
                            ws.set_status("Pinned docs are managed via right-click on a file", cx);
                        });
                    }
                },
            ));
            let dup_pin_names =
                crate::nav::duplicated_file_names(self.pinned.iter().map(PathBuf::as_path));
            for (pi, p) in self.pinned.clone().iter().enumerate() {
                let this2 = this.clone();
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string());
                // Same file name pinned from two directories:
                // append the parent directory, muted, truncated.
                let parent_label = crate::nav::duplicate_parent_label(
                    p,
                    &dup_pin_names,
                    duplicate_parent_budget(self.sidebar_width, &name, 64.0),
                );
                let group = format!("pinned-row-{pi}");
                let p_open = p.clone();
                let p_unpin = p.clone();
                let this_unpin = this.clone();
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .w_full()
                        .min_w(px(0.0))
                        .px(px(space(2.0)))
                        .py(px(3.0))
                        .rounded_sm()
                        .text_size(px(13.0))
                        .cursor_pointer()
                        .group(group.clone())
                        .id(format!("pinned-open-{pi}"))
                        .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                this2.update(cx, |ws, cx| {
                                    ws.open_file_replace(&p_open, None, cx);
                                    ws.focus_editor_view(window, cx);
                                });
                            },
                        )
                        .child({
                            let mut cell = div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(space(1.0)))
                                .truncate()
                                .child(div().truncate().child(name));
                            if let Some(parent) = parent_label {
                                cell = cell.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(13.0))
                                        .text_color(t.muted)
                                        .child(format!("| {parent}")),
                                );
                            }
                            cell
                        })
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .px(px(space(1.0)))
                                .py(px(2.0))
                                .rounded_sm()
                                .hover(|s| s.bg(t.selection))
                                .invisible()
                                .group_hover(group, |s| s.visible())
                                .cursor_pointer()
                                .id(format!("pinned-unpin-{pi}"))
                                .tooltip(tip("Unpin", t))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                        this_unpin.update(cx, |ws, cx| {
                                            ws.toggle_pin(p_unpin.clone(), cx);
                                        });
                                        cx.stop_propagation();
                                    },
                                )
                                .child(pin_icon(t, true)),
                        ),
                );
            }
        }

        // Buffers
        col = col.child(section_header(
            "Buffers",
            self.buffers_open,
            t,
            "buffers",
            buffers_icon(t),
            menu_open,
            {
                let this = this.clone();
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this.update(cx, |ws, cx| {
                        ws.buffers_open = !ws.buffers_open;
                        cx.notify();
                    });
                }
            },
        ));
        let mut rows_col = div().flex().flex_col().gap(px(space(1.0)));
        if self.buffers_open {
            let dup_buffer_names = {
                let paths: Vec<Option<PathBuf>> = self
                    .editors
                    .iter()
                    .map(|ed| ed.read(cx).buffer.path.clone())
                    .collect();
                crate::nav::duplicated_file_names(paths.iter().flatten().map(PathBuf::as_path))
            };
            for (i, ed) in self.editors.clone().iter().enumerate() {
                let (name, dirty, is_focused, buf_path, buf_bid) = {
                    let b = &ed.read(cx).buffer;
                    (
                        b.display_name(),
                        b.is_dirty(),
                        self.focused_buffer_idx() == i,
                        b.path.clone(),
                        b.id,
                    )
                };
                let this2 = this.clone();
                let group = format!("buffer-row-{i}");
                // Same file name open from two directories: append
                // the parent directory, muted, truncated with "..".
                let parent_label = buf_path.as_ref().and_then(|p| {
                    crate::nav::duplicate_parent_label(
                        p,
                        &dup_buffer_names,
                        duplicate_parent_budget(self.sidebar_width, &name, 84.0),
                    )
                });
                let buf_name_drag = name.clone();
                let this_bufdrop = this.clone();
                rows_col = rows_col.child(
                    div()
                        .flex()
                        .flex_row()
                        .w_full()
                        .min_w(px(0.0))
                        .justify_between()
                        .items_center()
                        .px(px(space(2.0)))
                        .py(px(3.0))
                        .rounded_sm()
                        .cursor_pointer()
                        .group(group.clone())
                        .id(format!("buffer-drag-{i}"))
                        .bg(if is_focused { t.selection } else { t.sidebar_bg })
                        .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                        .on_drag(
                            BufferDragPayload(buf_bid),
                            move |_payload: &BufferDragPayload, _pos, _w, cx| {
                                cx.new(|_| DragChipView {
                                    label: buf_name_drag.clone(),
                                    theme: t,
                                    icon: 3,
                                })
                            },
                        )
                        .on_drop::<BufferDragPayload>({
                            let this_d = this_bufdrop.clone();
                            move |_payload: &BufferDragPayload,
                                  _w: &mut Window,
                                  cx: &mut App| {
                                this_d.update(cx, |ws, cx| ws.clear_drag_state(cx));
                                cx.stop_propagation();
                            }
                        })
                        .on_click({
                            let this3 = this2.clone();
                            move |_ev: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                                this3.update(cx, |ws, cx| {
                                    if !ws.take_buffer_click_guard(buf_bid) {
                                        ws.switch_to_buffer(i, window, cx)
                                    }
                                });
                            }
                        })
                        .on_mouse_down(MouseButton::Right, {
                            let this_r = this2.clone();
                            move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this_r.update(cx, |ws, cx| {
                                    if let Some(p) = &buf_path {
                                        let pb = _w.bounds();
                                        ws.open_files_context_menu(
                                            p.clone(),
                                            ev.position,
                                            ev.modifiers.shift,
                                            pb,
                                            FilesMenuOrigin::Buffers,
                                            cx,
                                        );
                                    }
                                });
                                cx.stop_propagation();
                            }
                        })
                        .child({
                            let mut cell = div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(space(1.0)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_size(px(13.0))
                                        .truncate()
                                        .child(name.clone()),
                                );
                            if let Some(parent) = parent_label {
                                cell = cell.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(13.0))
                                        .text_color(t.muted)
                                        .child(format!("| {parent}")),
                                );
                            }
                            cell
                        })
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .gap(px(space(1.0)))
                                .child({
                                    // Save shows only on row hover (also
                                    // for the active buffer).
                                    let this4 = this2.clone();
                                    div()
                                        .flex()
                                        .items_center()
                                        .px(px(space(1.0)))
                                        .py(px(2.0))
                                        .rounded_sm()
                                        .hover(|s| s.bg(t.selection))
                                        .cursor_pointer()
                                        .id(format!("buffer-save-{i}"))
                                        .tooltip(tip("Save buffer", t))
                                        .invisible()
                                        .group_hover(group.clone(), |s| s.visible())
                                        .on_mouse_down(MouseButton::Left, move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                            this4.update(cx, |ws, cx| {
                                                ws.save_buffer_by_id(buf_bid, window, cx);
                                            });
                                            cx.stop_propagation();
                                        })
                                        .child(save_icon(t))
                                })
                                .child({
                                    // Close slot: fixed 20px box shared by
                                    // the unsaved dot and the close ×, so
                                    // hovering swaps dot↔× in place with no
                                    // layout shift. The dot is purely
                                    // visual (no handler; clicks land on
                                    // the row): shown at rest when dirty,
                                    // replaced by × on row hover. The ×
                                    // itself shows on hover only, for
                                    // every buffer; clean slots rest empty.
                                    let this5 = this2;
                                    let close_btn = div()
                                        .text_size(px(13.0))
                                        .text_color(t.muted)
                                        .px(px(4.0))
                                        .py(px(2.0))
                                        .rounded_sm()
                                        .hover(|s| s.bg(t.selection))
                                        .cursor_pointer()
                                        .id(format!("buffer-close-{i}"))
                                        .tooltip(tip("Close buffer", t))
                                        .on_mouse_down(MouseButton::Left, move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                            this5.update(cx, |ws, cx| {
                                                ws.kill_buffer_by_index(i, window, cx);
                                            });
                                            cx.stop_propagation();
                                        })
                                        .invisible()
                                        .group_hover(group.clone(), |s| s.visible())
                                        .child("×");
                                    let mut slot = div()
                                        .relative()
                                        .flex_none()
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(close_btn);
                                    if dirty {
                                        // Unsaved dot in the heading-star
                                        // (faint) color, centered over the
                                        // slot; hidden while hovered (the
                                        // × shows instead).
                                        slot = slot.child(
                                            div()
                                                .absolute()
                                                .top(px(0.0))
                                                .left(px(0.0))
                                                .w_full()
                                                .h_full()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(10.0))
                                                .text_color(t.faint)
                                                .group_hover(group.clone(), |s| s.invisible())
                                                .child("●"),
                                        );
                                    }
                                    slot
                                }),
                        ),
                );
            }
        }

        let mut files_col = div().flex().flex_col().gap(px(space(1.0)));
        // Files — visually set apart from the other sections with a
        // divider and extra breathing room above. The header does not
        // collapse; right-clicking it opens the root menu. A toggle
        // switches the tree root between the configured org dir and
        // a free-standing external dir; below it, the (width-shortened)
        // root path with navigation buttons.
        {
            let bounds_cell = self.buffer_row_bounds.clone();
            col = col.child(rows_col.on_children_prepainted(move |bounds, _w, _cx| {
                *bounds_cell.borrow_mut() = bounds;
            }));
        }
        // Bottom zone for buffer dragging: hovering it moves the
        // dragged row to the end live.
        if matches!(self.drag_source, Some(DragSource::Buffer(_))) {
            let this_end2 = this.clone();
            col = col.child(div().h(px(14.0)).w_full().on_drop::<BufferDragPayload>({
                let this_d = this_end2.clone();
                move |_payload: &BufferDragPayload, _w: &mut Window, cx: &mut App| {
                    this_d.update(cx, |ws, cx| ws.clear_drag_state(cx));
                    cx.stop_propagation();
                }
            }));
        }

        files_col = files_col.child(div().h(px(1.0)).w_full().bg(t.border).mt(px(space(3.0))));
        {
            let pulse_bg = self.files_pulse_until.and_then(|until| {
                let now = Instant::now();
                if now < until {
                    let frac = (until - now).as_secs_f32() / 0.95;
                    let mut c = t.accent;
                    c.a = 0.22 * frac.clamp(0.0, 1.0);
                    Some(c)
                } else {
                    None
                }
            });
            let seg = |label: &'static str,
                       active: bool,
                       this: Entity<WorkspaceView>,
                       mode: FilesMode| {
                let mut s = div()
                    .px(px(space(1.5)))
                    .py(px(2.0))
                    .rounded_sm()
                    .text_size(px(11.0))
                    .cursor_pointer()
                    .id(format!("files-mode-{label}"))
                    .tooltip(tip(
                        if mode == FilesMode::Org {
                            "Show the org directory"
                        } else {
                            "Show the external directory"
                        },
                        t,
                    ))
                    .text_color(if active { t.ink } else { t.faint })
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this.update(cx, |ws, cx| {
                                if ws.files_mode != mode {
                                    ws.files_mode = mode;
                                    ws.refresh_files();
                                    cx.notify();
                                }
                            });
                            cx.stop_propagation();
                        },
                    );
                if active {
                    s = s.bg(t.chip_bg);
                } else {
                    s = s.hover(|st| st.bg(t.chip_bg));
                }
                s.child(label)
            };
            let mut header = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(space(1.0)))
                .px(px(space(2.0)))
                .py(px(space(1.5)))
                .rounded_sm()
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .child(folder_icon(t)),
                )
                .child(div().text_size(px(12.0)).text_color(t.muted).child("Files"))
                .child(div().flex_1())
                .child(seg(
                    "org",
                    self.files_mode == FilesMode::Org,
                    this.clone(),
                    FilesMode::Org,
                ))
                .child(div().text_size(px(11.0)).text_color(t.faint).child("|"))
                .child(seg(
                    "external",
                    self.files_mode == FilesMode::External,
                    this.clone(),
                    FilesMode::External,
                ))
                .on_mouse_down(MouseButton::Right, {
                    let this = this.clone();
                    let root = self.files_root();
                    move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        this.update(cx, |ws, cx| {
                            ws.open_files_context_menu(
                                root.clone(),
                                ev.position,
                                ev.modifiers.shift,
                                window.bounds(),
                                FilesMenuOrigin::Files,
                                cx,
                            );
                        });
                        cx.stop_propagation();
                    }
                });
            if let Some(c) = pulse_bg {
                header = header.bg(c);
            }
            files_col = files_col.child(header);

            // Shortened current-root path + navigation buttons. The
            // shortening budget follows the live sidebar width and
            // always reserves room for the three nav buttons, which
            // are full hover-sized boxes. (Drag-and-drop one level
            // up uses the synthetic ".." row at the top of the list
            // instead of this button.)
            let root = self.files_root();
            let home = dirs_home();
            let full_display = crate::nav::display_home_path(&root, &home);
            let max_chars = ((self.sidebar_width - 134.0) / 6.0).clamp(10.0, 60.0) as usize;
            let short_display = crate::nav::shorten_path_for_width(&full_display, max_chars);
            let this_up = this.clone();
            let this_eq = this.clone();
            let this_home = this.clone();
            let root_for_up = root.clone();
            files_col = files_col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(space(1.0)))
                    .pl(px(space(2.0) + 14.0))
                    .pr(px(space(2.0)))
                    .pb(px(space(1.0)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(t.faint)
                            .id("files-path")
                            .tooltip(tip(&full_display, t))
                            .child(short_display),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(28.0))
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.muted)
                            .id("files-nav-up")
                            .tooltip(tip("Go to parent folder (..)", t))
                            .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                    this_up.update(cx, |ws, cx| {
                                        if let Some(parent) = root_for_up.parent() {
                                            let parent = parent.to_path_buf();
                                            ws.navigate_files_to(&parent);
                                            cx.notify();
                                        }
                                    });
                                    cx.stop_propagation();
                                },
                            )
                            .child(".."),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(24.0))
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.muted)
                            .id("files-nav-eq")
                            .tooltip(tip("Go to active buffer's folder", t))
                            .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                    this_eq.update(cx, |ws, cx| ws.goto_active_buffer_dir(cx));
                                    cx.stop_propagation();
                                },
                            )
                            .child("="),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(28.0))
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_size(px(13.0))
                            .text_color(t.muted)
                            .id("files-nav-home")
                            .tooltip(tip("Go to org root (or $HOME in external mode)", t))
                            .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                    this_home.update(cx, |ws, cx| {
                                        match ws.files_mode {
                                            FilesMode::Org => {
                                                ws.org_display_root = ws.org_root_lex();
                                            }
                                            FilesMode::External => {
                                                ws.current_dir = dirs_home();
                                            }
                                        }
                                        ws.refresh_files();
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                },
                            )
                            .child(root_icon(t)),
                    ),
            );
            if let Some(target) = &self.drag_target {
                let target_dir = match target {
                    DragTarget::EntryDir(p) => Some(p.clone()),
                    DragTarget::Background => Some(self.files_root()),
                };
                if let Some(target_dir) = target_dir {
                    let label = format!(
                        "{} to {}",
                        if self.hover_copy { "Copy" } else { "Move" },
                        crate::nav::display_home_path(&target_dir, &home)
                    );
                    files_col = files_col.child(
                        div()
                            .pl(px(space(2.0) + 14.0))
                            .pb(px(space(1.0)))
                            .text_size(px(11.0))
                            .text_color(t.accent)
                            .child(label),
                    );
                }
            }
        }
        let mut files_rows_col = div().flex().flex_col().gap(px(space(1.0)));
        let mut files_visual: Vec<FilesRowKind> = Vec::new();
        {
            // Synthetic ".." row: painted only while a Files drag
            // (internal or external) hovers the sidebar, as the
            // first row and with a folder icon like other directory
            // rows. Dropping here throws the item one level up,
            // into the parent of the displayed root (hidden at the
            // filesystem root, which has no parent).
            if self.files_drag_active {
                if let Some(parent) = self.files_root().parent().map(|p| p.to_path_buf()) {
                    files_visual.push(FilesRowKind::Parent(parent.clone()));
                    let is_drop_target =
                        matches!(&self.drag_target, Some(DragTarget::EntryDir(p)) if p == &parent);
                    let this_parent_ext = this.clone();
                    let parent_ext = parent.clone();
                    let this_parent_int = this.clone();
                    let parent_int = parent.clone();
                    files_rows_col = files_rows_col.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .w_full()
                            .min_w(px(0.0))
                            .pl(px(space(2.0)))
                            .pr(px(space(2.0)))
                            .py(px(3.0))
                            .rounded_sm()
                            .text_size(px(13.0))
                            .cursor_pointer()
                            .relative()
                            .border_1()
                            .border_color(if is_drop_target {
                                t.accent
                            } else {
                                gpui::Hsla::transparent_black()
                            })
                            .bg(if is_drop_target {
                                t.selection
                            } else {
                                t.sidebar_bg
                            })
                            .id("files-parent-row")
                            .on_click(
                                move |_ev: &gpui::ClickEvent, _w: &mut Window, cx: &mut App| {
                                    // Only a drop target: never
                                    // navigate on the synthetic
                                    // click that follows a drag.
                                    cx.stop_propagation();
                                },
                            )
                            .on_drop::<ExternalPaths>({
                                let this_d = this_parent_ext.clone();
                                move |paths: &ExternalPaths, window: &mut Window, cx: &mut App| {
                                    let copy = is_copy_modifier(&window.modifiers());
                                    let list: Vec<PathBuf> = paths.paths().to_vec();
                                    this_d.update(cx, |ws, cx| {
                                        ws.handle_external_files_drop(&list, &parent_ext, copy, cx)
                                    });
                                    cx.stop_propagation();
                                }
                            })
                            .on_drop::<FileDragPayload>({
                                let this_d = this_parent_int.clone();
                                move |payload: &FileDragPayload,
                                      window: &mut Window,
                                      cx: &mut App| {
                                    let copy = is_copy_modifier(&window.modifiers());
                                    let src = payload.0.clone();
                                    this_d.update(cx, |ws, cx| {
                                        ws.handle_internal_files_drop(&src, &parent_int, copy, cx)
                                    });
                                    cx.stop_propagation();
                                }
                            })
                            .child(div().w(px(3.0)).h(px(14.0)).rounded_full().flex_none().bg(
                                if is_drop_target {
                                    t.accent
                                } else {
                                    gpui::Hsla::transparent_black()
                                },
                            ))
                            // Same width as the directory triangle
                            // button, so the folder icon shares the
                            // column with the rows below.
                            .child(div().w(px(16.0)).flex_none())
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .pr(px(space(1.0)))
                                    .child(folder_icon(t)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_color(t.muted)
                                    .child(".."),
                            ),
                    );
                }
            }
            for row in self.sidebar_rows.clone() {
                match row {
                    SidebarRow::Dir(dir, depth) => {
                        if !self.ancestors_expanded(&dir) {
                            continue;
                        }
                        files_visual.push(FilesRowKind::Dir(dir.clone()));
                        let expanded = self.expanded_dirs.contains(&dir);
                        // Directories carry a trailing slash (`dev/`).
                        let name = format!(
                            "{}/",
                            dir.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        );
                        let group = format!("dir-row-{}", dir.display());
                        let dir_id = format!("dir-new-{}", dir.display());
                        let dir_menu = dir.clone();
                        let this_menu = this.clone();
                        let dir_plus = dir.clone();
                        let this_plus = this.clone();
                        let is_drop_target =
                            matches!(&self.drag_target, Some(DragTarget::EntryDir(p)) if p == &dir);
                        let dir_drag = dir.clone();
                        let dir_ext = dir.clone();
                        let this_ext = this.clone();
                        let dir_int = dir.clone();
                        let this_int = this.clone();
                        let dir_toggle = dir.clone();
                        let this_toggle = this.clone();
                        let dir_nav = dir.clone();
                        let this_nav_row = this.clone();
                        files_rows_col = files_rows_col.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .w_full()
                                .min_w(px(0.0))
                                .pl(px(space(2.0) + depth as f32 * 14.0))
                                .pr(px(space(2.0)))
                                .py(px(3.0))
                                .rounded_sm()
                                .text_size(px(13.0))
                                .cursor_pointer()
                                .relative()
                                .border_1()
                                .border_color(if is_drop_target {
                                    t.accent
                                } else {
                                    gpui::Hsla::transparent_black()
                                })
                                .bg(if is_drop_target {
                                    t.selection
                                } else {
                                    t.sidebar_bg
                                })
                                .group(group.clone())
                                .id(format!("dir-drag-{}", dir.display()))
                                .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                                .on_click(
                                    move |_ev: &gpui::ClickEvent, _w: &mut Window, cx: &mut App| {
                                        this_nav_row.update(cx, |ws, cx| {
                                            if !ws.take_file_click_guard(&dir_nav) {
                                                ws.navigate_files_to(&dir_nav);
                                                cx.notify();
                                            }
                                        });
                                    },
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                        this_menu.update(cx, |ws, cx| {
                                            ws.open_files_context_menu(
                                                dir_menu.clone(),
                                                ev.position,
                                                ev.modifiers.shift,
                                                window.bounds(),
                                                FilesMenuOrigin::Files,
                                                cx,
                                            );
                                        });
                                        cx.stop_propagation();
                                    },
                                )
                                .on_drag(
                                    FileDragPayload(dir_drag.clone()),
                                    move |payload: &FileDragPayload, _pos, _w, cx| {
                                        cx.new(|_| DragChipView {
                                            label: payload
                                                .0
                                                .file_name()
                                                .map(|n| n.to_string_lossy().into_owned())
                                                .unwrap_or_default(),
                                            theme: t,
                                            icon: if payload.0.is_dir() { 1 } else { 2 },
                                        })
                                    },
                                )
                                .on_drop::<FileDragPayload>({
                                    let this_d = this_int.clone();
                                    move |payload: &FileDragPayload,
                                          window: &mut Window,
                                          cx: &mut App| {
                                        let copy = is_copy_modifier(&window.modifiers());
                                        let src = payload.0.clone();
                                        this_d.update(cx, |ws, cx| {
                                            ws.handle_internal_files_drop(
                                                &src, &dir_int, copy, cx,
                                            )
                                        });
                                        cx.stop_propagation();
                                    }
                                })
                                .on_drop::<ExternalPaths>({
                                    let this_d = this_ext.clone();
                                    move |paths: &ExternalPaths,
                                          window: &mut Window,
                                          cx: &mut App| {
                                        let copy = is_copy_modifier(&window.modifiers());
                                        let list: Vec<PathBuf> = paths.paths().to_vec();
                                        this_d.update(cx, |ws, cx| {
                                            ws.handle_external_files_drop(
                                                &list, &dir_ext, copy, cx,
                                            )
                                        });
                                        cx.stop_propagation();
                                    }
                                })
                                .child(
                                    div()
                                        .w(px(3.0))
                                        .h(px(14.0))
                                        .rounded_full()
                                        .flex_none()
                                        .bg(if is_drop_target {
                                            t.accent
                                        } else {
                                            gpui::Hsla::transparent_black()
                                        }),
                                )
                                .child({
                                    // Expand/collapse triangle: its own
                                    // button left of the folder icon
                                    // (Pin-style hover reveal; always
                                    // visible while expanded).
                                    let mut tri = div()
                                        .w(px(16.0))
                                        .h(px(18.0))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .text_size(px(10.0))
                                        .text_color(t.faint)
                                        .id(format!("dir-toggle-{}", dir_toggle.display()))
                                        .tooltip(tip(
                                            if expanded {
                                                "Collapse folder"
                                            } else {
                                                "Expand folder"
                                            },
                                            t,
                                        ))
                                        // Nested in a row whose own hover
                                        // is chip_bg: `selection`
                                        // (#e3d3ae in Paper) stays visible
                                        // on top of it (chip_bg would not).
                                        .hover(|s| s.bg(t.selection))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |_ev: &MouseDownEvent,
                                                  _w: &mut Window,
                                                  cx: &mut App| {
                                                this_toggle.update(cx, |ws, cx| {
                                                    if ws.expanded_dirs.contains(&dir_toggle) {
                                                        ws.expanded_dirs.remove(&dir_toggle);
                                                    } else {
                                                        ws.expanded_dirs
                                                            .insert(dir_toggle.clone());
                                                    }
                                                    ws.refresh_files();
                                                    cx.notify();
                                                });
                                                cx.stop_propagation();
                                            },
                                        )
                                        .child(if expanded { "\u{25BE}" } else { "\u{25B8}" });
                                    if !expanded {
                                        tri = tri
                                            .invisible()
                                            .group_hover(group.clone(), |s| s.visible());
                                    }
                                    tri
                                })
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .pr(px(space(1.0)))
                                        .child(folder_icon(t)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .id(format!("dir-name-{}", dir.display()))
                                        .tooltip(tip(&name, t))
                                        .text_color(if self.files_source_is(&dir) { t.faint } else { t.muted })
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(14.0))
                                        .text_color(t.accent)
                                        .px(px(space(1.0)))
                                        .py(px(2.0))
                                        .rounded_sm()
                                        .hover(|s| s.bg(t.selection))
                                        .invisible()
                                        .group_hover(group, |s| s.visible())
                                        .cursor_pointer()
                                        .id(dir_id)
                                        .tooltip(tip("New file or folder…", t))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |_ev: &MouseDownEvent,
                                                  window: &mut Window,
                                                  cx: &mut App| {
                                                this_plus.update(cx, |ws, cx| {
                                                    ws.prompt_create_in(
                                                        dir_plus.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                });
                                                cx.stop_propagation();
                                            },
                                        )
                                        .child("+"),
                                ),
                        );
                    }
                    SidebarRow::File(path, depth, is_org) => {
                        if !self.ancestors_expanded(&path) {
                            continue;
                        }
                        files_visual.push(FilesRowKind::File(path.clone()));
                        let this2 = this.clone();
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let this3 = this.clone();
                        let path_for_menu = path.clone();
                        let group = format!("file-row-{}", path.display());
                        let is_pinned = self.pinned.contains(&path);
                        let this_pin = this.clone();
                        let path_pin = path.clone();
                        let file_drag = path.clone();
                        let this_filedrag = this.clone();
                        let row_parent = path
                            .parent()
                            .map(|d| d.to_path_buf())
                            .unwrap_or_else(|| path.clone());
                        files_rows_col = files_rows_col.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .w_full()
                                .min_w(px(0.0))
                                .pr(px(space(2.0)))
                                .py(px(3.0))
                                .pl(px(space(2.0) + (depth as f32) * 14.0))
                                .rounded_sm()
                                .text_size(px(13.0))
                                .cursor_pointer()
                                .border_1()
                                .border_color(gpui::Hsla::transparent_black())
                                .group(group.clone())
                                .id(format!("file-drag-{}", path.display()))
                                .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                                .on_drag(
                                    FileDragPayload(file_drag.clone()),
                                    move |payload: &FileDragPayload, _pos, _w, cx| {
                                        cx.new(|_| DragChipView {
                                            label: payload
                                                .0
                                                .file_name()
                                                .map(|n| n.to_string_lossy().into_owned())
                                                .unwrap_or_default(),
                                            theme: t,
                                            icon: if payload.0.is_dir() { 1 } else { 2 },
                                        })
                                    },
                                )
                                .on_drop::<ExternalPaths>({
                                    let this_c = this_filedrag.clone();
                                    let parent_c = row_parent.clone();
                                    move |paths: &ExternalPaths,
                                          window: &mut Window,
                                          cx: &mut App| {
                                        let copy = is_copy_modifier(&window.modifiers());
                                        let list: Vec<PathBuf> = paths.paths().to_vec();
                                        this_c.update(cx, |ws, cx| {
                                            ws.handle_external_files_drop(
                                                &list, &parent_c, copy, cx,
                                            )
                                        });
                                        cx.stop_propagation();
                                    }
                                })
                                .on_drop::<FileDragPayload>({
                                    let this_c = this_filedrag.clone();
                                    let parent_c = row_parent.clone();
                                    move |payload: &FileDragPayload,
                                          window: &mut Window,
                                          cx: &mut App| {
                                        let copy = is_copy_modifier(&window.modifiers());
                                        let src = payload.0.clone();
                                        this_c.update(cx, |ws, cx| {
                                            ws.handle_internal_files_drop(
                                                &src, &parent_c, copy, cx,
                                            )
                                        });
                                        cx.stop_propagation();
                                    }
                                })
                                .on_click({
                                    let this4 = this2.clone();
                                    let path_c = path.clone();
                                    move |ev: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                                        this4.update(cx, |ws, cx| {
                                            if ws.take_file_click_guard(&path_c) {
                                                return;
                                            }
                                            if crate::workspace::is_org_path(&path_c) {
                                                if ev.modifiers().platform || ev.modifiers().control {
                                                    ws.open_in_split(&path_c, true, cx);
                                                } else {
                                                    ws.open_file_replace(&path_c, None, cx);
                                                }
                                                ws.focus_editor_view(window, cx);
                                            } else if let Err(e) = ws.service.open_external(&path_c)
                                            {
                                                ws.set_status(e, cx);
                                            }
                                            ws.context_menu = None;
                                        });
                                    }
                                })
                                .on_mouse_down(MouseButton::Right, {
                                    let this5 = this3;
                                    move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                        this5.update(cx, |ws, cx| {
                                            ws.open_files_context_menu(
                                                path_for_menu.clone(),
                                                ev.position,
                                                ev.modifiers.shift,
                                                window.bounds(),
                                                FilesMenuOrigin::Files,
                                                cx,
                                            );
                                        });
                                    }
                                })
                                .child(
                                    div()
                                        .w(px(3.0))
                                        .h(px(14.0))
                                        .flex_none()
                                        .bg(gpui::Hsla::transparent_black()),
                                )
                                // Same width as the directory triangle
                                // button, so folder and document icons
                                // share one column.
                                .child(div().w(px(16.0)).flex_none())
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .pr(px(space(1.0)))
                                        .child(document_icon(t)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .id(format!("file-name-{}", path.display()))
                                        .tooltip(tip(&name, t))
                                        .text_color(if self.file_clipboard.as_ref().map(|(p, cut)| *cut && p == &path).unwrap_or(false) || self.files_source_is(&path) { t.faint } else if is_org { t.ink } else { t.muted })
                                        .child(
                                            div()
                                                .truncate()
                                                .child(split_name_ext(&name).0),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_color(t.faint)
                                                .child(split_name_ext(&name).1),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .invisible()
                                        .group_hover(group, |s| s.visible())
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .px(px(space(1.0)))
                                                .py(px(2.0))
                                                .rounded_sm()
                                                .hover(|s| s.bg(t.selection))
                                                .cursor_pointer()
                                                .id(format!("file-pin-{}", path.display()))
                                                .tooltip(tip(
                                                    if is_pinned { "Unpin" } else { "Pin" },
                                                    t,
                                                ))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    move |_ev: &MouseDownEvent,
                                                          _w: &mut Window,
                                                          cx: &mut App| {
                                                        this_pin.update(cx, |ws, cx| {
                                                            ws.toggle_pin(path_pin.clone(), cx);
                                                        });
                                                        cx.stop_propagation();
                                                    },
                                                )
                                                .child(pin_icon(t, is_pinned)),
                                        ),
                                ),
                        );
                    }
                }
            }
        }

        self.files_visual_rows = files_visual;
        {
            let bounds_cell = self.files_row_bounds.clone();
            files_col = files_col.child(files_rows_col.on_children_prepainted(
                move |bounds, _w, _cx| {
                    *bounds_cell.borrow_mut() = bounds;
                },
            ));
        }
        col = col.child(files_col);
        // Browse: divider + quiet subheader above Tags/Recent.
        col = col.child(div().h(px(1.0)).w_full().bg(t.border).mt(px(space(3.0))));
        col = col.child(
            div()
                .px(px(space(2.0)))
                .py(px(space(1.5)))
                .text_size(px(11.0))
                .text_color(t.faint)
                .child("Browse"),
        );

        // Tags
        col = col.child(section_header(
            "Tags",
            self.tags_open,
            t,
            "tags",
            tag_icon(t),
            menu_open,
            {
                let this = this.clone();
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this.update(cx, |ws, cx| {
                        ws.tags_open = !ws.tags_open;
                        cx.notify();
                    });
                }
            },
        ));
        if self.tags_open {
            let mut counts: HashMap<String, usize> = HashMap::new();
            for e in self.service.all_entries() {
                for tag in &e.tags_all {
                    *counts.entry(tag.clone()).or_default() += 1;
                }
            }
            let mut tags: Vec<(String, usize)> = counts.into_iter().collect();
            tags.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            for (tag, n) in tags.into_iter().take(40) {
                let tag2 = tag.clone();
                let this2 = this.clone();
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .px(px(space(2.0)))
                        .py(px(3.0))
                        .rounded_sm()
                        .text_size(px(13.0))
                        .cursor_pointer()
                        .id(format!("tag-row-{tag}"))
                        .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this2.update(cx, |ws, cx| {
                                    ws.agenda_set_spec(
                                        AgendaSpecKey::Builtin(AgendaTab::Todos),
                                        false,
                                        _w,
                                        cx,
                                    );
                                    ws.agenda_apply_filter(&format!("+{tag2}"), cx);
                                    ws.agenda.open = true;
                                    ws.agenda.ensure_frames = 2;
                                    cx.notify();
                                });
                            },
                        )
                        .child(div().flex_1().min_w(px(0.0)).truncate().child(tag.clone()))
                        .child(div().flex_none().text_color(t.faint).child(n.to_string())),
                );
            }
        }

        // Recent
        col = col.child(section_header(
            "Recent",
            self.recent_open,
            t,
            "recent",
            clock_icon(t.muted),
            menu_open,
            {
                let this = this.clone();
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this.update(cx, |ws, cx| {
                        ws.recent_open = !ws.recent_open;
                        cx.notify();
                    });
                }
            },
        ));
        if self.recent_open {
            for p in self.recent.clone() {
                let this2 = this.clone();
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                col = col.child(sidebar_button(
                    &name,
                    t,
                    move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        this2.update(cx, |ws, cx| {
                            ws.open_file_replace(&p, None, cx);
                            ws.focus_editor_view(window, cx);
                        });
                    },
                ));
            }
        }

        col.into_any_element()
    }
}
