use super::*;
/// Action selected from a native popup menu, to execute on return.
#[derive(Debug, Clone)]
pub(super) enum NativeAction {
    Editor(EditorMenuAction),
    Files(FilesMenuAction, PathBuf),
    Agenda(AgendaMenuAction),
}

/// Model rendered by the native popup context menu window.
#[derive(Debug, Clone)]
pub(super) enum PopupModel {
    Editor(Vec<EditorMenuItem>),
    Files(Vec<FilesMenuItem>, PathBuf),
    Agenda(Vec<AgendaMenuItem>, AgendaHit),
}

fn popup_base_height(model: &PopupModel) -> f32 {
    // Exact content height: a 13px text row is py 6+6 + 21px line
    // (GPUI default line height is font_size * phi ≈ 21px) = 33px;
    // separator 9 (margins 4+4 + 1px rule); root padding+border 10.
    let mut h = 10.0f32;
    match model {
        PopupModel::Editor(items) => {
            for it in items {
                h += match it {
                    EditorMenuItem::Action { .. } | EditorMenuItem::Submenu { .. } => 33.0,
                    EditorMenuItem::Separator => 9.0,
                    EditorMenuItem::ClipRow { .. } => 99.0,
                };
            }
        }
        PopupModel::Files(items, _) => {
            for it in items {
                h += match it {
                    FilesMenuItem::Action { .. } => 33.0,
                    FilesMenuItem::ClipRow { .. } => 99.0,
                };
            }
        }
        PopupModel::Agenda(items, _) => {
            for it in items {
                h += match it {
                    AgendaMenuItem::Action { .. } | AgendaMenuItem::Submenu { .. } => 33.0,
                    AgendaMenuItem::Separator => 9.0,
                };
            }
        }
    }
    h
}

/// Height of a drilled-in submenu page: header row (36: py 12 +
/// 24px back button) + child rows.
fn popup_submenu_height(child_count: usize) -> f32 {
    10.0 + 36.0 + child_count as f32 * 33.0
}

/// Initial popup window height: tall enough for the base page
/// *and* every drilled-in submenu page, so no page ever overflows
/// the surface before its deferred resize lands. Drill-in/out
/// resizes are deferred to mouse-up (`pending_height`) — resizing
/// on mouse-down dismissed the grabbed popup (the drilled page
/// flashed, then the whole menu vanished).
fn popup_window_height(model: &PopupModel) -> f32 {
    let base = popup_base_height(model);
    match model {
        PopupModel::Editor(items) => items.iter().fold(base, |h, it| match it {
            EditorMenuItem::Submenu { items: sub, .. } => h.max(popup_submenu_height(sub.len())),
            _ => h,
        }),
        PopupModel::Files(_, _) => base,
        PopupModel::Agenda(items, _) => items.iter().fold(base, |h, it| match it {
            AgendaMenuItem::Submenu { items: sub, .. } => h.max(popup_submenu_height(sub.len())),
            _ => h,
        }),
    }
}

fn popup_model_width(model: &PopupModel) -> f32 {
    match model {
        PopupModel::Editor(_) => 248.0,
        PopupModel::Files(_, _) => 232.0,
        PopupModel::Agenda(_, _) => 232.0,
    }
}

/// Outcome of one keystroke in the popup menu window.
pub(super) enum PopupKeyOutcome {
    Unhandled,
    Handled,
    Close,
    Exec(FlatMenuAction),
}

/// Native popup-window context menu (AnchoredPopup, else PopUp,
/// else the in-window fallback in WorkspaceView).
pub(super) struct ContextPopupView {
    focus_handle: gpui::FocusHandle,
    focused_once: bool,
    ws: WeakEntity<WorkspaceView>,
    model: PopupModel,
    theme: Theme,
    open_submenu: Option<usize>,
    /// Keyboard selection (arrow keys): index into the flattened
    /// selectable rows of the current page, or `None` before the
    /// first arrow key (no row is active when the menu opens).
    selected: Option<usize>,
    /// Window height to apply on the next mouse-up after a
    /// drill-in/out page swap. Resizing on mouse-down dismissed
    /// the grabbed popup (page flashed, whole menu vanished);
    /// deferring to mouse-up keeps the grab intact.
    pending_height: Option<f32>,
    scroll: ScrollHandle,
    sb_vis: ScrollbarVis,
    sb_drag: Option<f32>,
    sb_seen_y: f32,
}

impl ContextPopupView {
    pub(super) fn new(
        ws: WeakEntity<WorkspaceView>,
        model: PopupModel,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> ContextPopupView {
        ContextPopupView {
            focus_handle: cx.focus_handle(),
            focused_once: false,
            ws,
            model,
            theme,
            open_submenu: None,
            selected: None,
            pending_height: None,
            scroll: ScrollHandle::new(),
            sb_vis: ScrollbarVis::default(),
            sb_drag: None,
            sb_seen_y: 0.0,
        }
    }

    pub(super) fn poke_sb(&mut self, cx: &mut Context<Self>) {
        if self.sb_vis.poke() {
            crate::scrollbar::schedule_fade(cx, move |v| &mut v.sb_vis);
        }
    }

    pub(super) fn sb_down(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(geo) = crate::scrollbar::from_handle(&self.scroll) else {
            return;
        };
        self.sb_drag = Some(f32::from(pos.y) - (geo.track_top + geo.top));
        self.sb_vis.set_dragging(true);
        self.poke_sb(cx);
        cx.notify();
    }

    pub(super) fn sb_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(grab) = self.sb_drag else { return };
        let scroll = crate::scrollbar::drag_to_scroll(&self.scroll, f32::from(pos.y), grab);
        let off = self.scroll.offset();
        self.scroll.set_offset(gpui::point(off.x, px(-scroll)));
        self.poke_sb(cx);
        cx.notify();
    }

    pub(super) fn sb_end(&mut self, cx: &mut Context<Self>) {
        if self.sb_drag.is_some() {
            self.sb_drag = None;
            self.sb_vis.set_dragging(false);
            self.poke_sb(cx);
            cx.notify();
        }
    }

    pub(super) fn set_model(&mut self, model: PopupModel, cx: &mut Context<Self>) {
        self.model = model;
        self.open_submenu = None;
        self.selected = None;
        self.pending_height = None;
        cx.notify();
    }

    /// Selectable rows of the current page, flattened for
    /// arrow-key navigation.
    fn flat_rows(&self) -> Vec<FlatMenuAction> {
        match &self.model {
            PopupModel::Editor(items) => flatten_editor_items(items, self.open_submenu),
            PopupModel::Agenda(items, _) => flatten_agenda_items(items, self.open_submenu),
            PopupModel::Files(items, path) => flatten_files_items(items, path),
        }
    }

    /// Arrow-key handling: Up/Down move (wrapping), Enter/Space
    /// activates, Right drills into a submenu, Left goes back a
    /// page, Esc closes. Leaf activation is reported back so the
    /// caller can run it against the workspace; drill/back need
    /// no window resize because the popup opens tall enough for
    /// every page.
    pub(super) fn handle_menu_key(&mut self, ks: &gpui::Keystroke) -> PopupKeyOutcome {
        let flat = self.flat_rows();
        match ks.key.as_str() {
            "escape" => PopupKeyOutcome::Close,
            "up" | "down" => {
                self.selected = menu_move_from(
                    self.selected,
                    if ks.key == "down" { 1 } else { -1 },
                    flat.len(),
                );
                PopupKeyOutcome::Handled
            }
            "left" => {
                if self.open_submenu.take().is_some() {
                    self.selected = None;
                }
                PopupKeyOutcome::Handled
            }
            "enter" | "space" | "right" => {
                let Some(sel0) = self.selected else {
                    // Nothing active yet (no arrow pressed).
                    return PopupKeyOutcome::Handled;
                };
                if flat.is_empty() {
                    return PopupKeyOutcome::Handled;
                }
                let sel = sel0.min(flat.len() - 1);
                self.selected = Some(sel);
                match &flat[sel] {
                    FlatMenuAction::Submenu(idx) => {
                        self.open_submenu = Some(*idx);
                        self.selected = None;
                        PopupKeyOutcome::Handled
                    }
                    action => PopupKeyOutcome::Exec(action.clone()),
                }
            }
            _ => PopupKeyOutcome::Unhandled,
        }
    }

    pub(super) fn exec(
        ws: WeakEntity<WorkspaceView>,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&mut WorkspaceView, &mut Window, &mut Context<WorkspaceView>),
    ) {
        let main = ws
            .upgrade()
            .and_then(|e| Some(e.read(cx).main_window_handle))
            .flatten();
        window.remove_window();
        if let Some(main) = main {
            let _ = main.update(cx, |view, win, cx| {
                if let Ok(ent) = view.downcast::<WorkspaceView>() {
                    ent.update(cx, |ws, cx| {
                        ws.context_popup = None;
                        ws.context_popup_handle = None;
                        ws.context_popup_gen = ws.context_popup_gen.wrapping_add(1);
                        f(ws, win, cx);
                    });
                }
            });
        }
    }

    /// Close the popup from its own window (Escape in its key
    /// handler): remove this window directly — we hold
    /// `&mut Window` here, unlike the workspace interceptor path
    /// whose handle update fails mid-dispatch — then clear the
    /// workspace-side state on the main window.
    pub(super) fn close(ws: WeakEntity<WorkspaceView>, window: &mut Window, cx: &mut App) {
        let main = ws
            .upgrade()
            .and_then(|e| Some(e.read(cx).main_window_handle))
            .flatten();
        window.remove_window();
        if let Some(main) = main {
            let _ = main.update(cx, |view, _win, cx| {
                if let Ok(ent) = view.downcast::<WorkspaceView>() {
                    ent.update(cx, |ws, cx| {
                        ws.context_popup = None;
                        ws.context_popup_handle = None;
                        ws.context_popup_gen = ws.context_popup_gen.wrapping_add(1);
                        cx.notify();
                    });
                }
            });
        }
    }
}

impl Render for ContextPopupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused_once {
            self.focused_once = true;
            window.focus(&self.focus_handle, cx);
        }
        let t = self.theme;
        let ws = self.ws.clone();
        let model = self.model.clone();
        let model_w = popup_model_width(&model);
        let open_sub = self.open_submenu;
        let this = cx.entity();
        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .text_color(t.ink)
            .p(px(space(1.0)))
            .id("context-popup")
            .track_focus(&self.focus_handle)
            .on_key_down({
                let ws_k = self.ws.clone();
                let this_k = this.clone();
                move |ev: &gpui::KeyDownEvent, window: &mut Window, cx: &mut App| {
                    let outcome = this_k.update(cx, |v, cx| {
                        let outcome = v.handle_menu_key(&ev.keystroke);
                        cx.notify();
                        outcome
                    });
                    match outcome {
                        PopupKeyOutcome::Unhandled => {}
                        PopupKeyOutcome::Handled => cx.stop_propagation(),
                        PopupKeyOutcome::Close => {
                            ContextPopupView::close(ws_k.clone(), window, cx);
                            cx.stop_propagation();
                        }
                        PopupKeyOutcome::Exec(flat) => {
                            cx.stop_propagation();
                            match flat {
                                FlatMenuAction::Editor(a) => ContextPopupView::exec(
                                    ws_k.clone(),
                                    window,
                                    cx,
                                    move |w, win, c| w.exec_editor_menu_action(a, win, c),
                                ),
                                FlatMenuAction::Agenda(a) => ContextPopupView::exec(
                                    ws_k.clone(),
                                    window,
                                    cx,
                                    move |w, win, c| w.exec_agenda_menu_action(a, win, c),
                                ),
                                FlatMenuAction::Files(a, p) => ContextPopupView::exec(
                                    ws_k.clone(),
                                    window,
                                    cx,
                                    move |w, win, c| w.exec_files_menu_action(&a, &p, win, c),
                                ),
                                FlatMenuAction::Submenu(_) => {}
                            }
                        }
                    }
                }
            })
            .on_mouse_move({
                let ws_m = self.ws.clone();
                let this_m = this.clone();
                move |ev: &MouseMoveEvent, _w: &mut Window, cx: &mut App| {
                    let shift = ev.modifiers.shift;
                    let _ = ws_m.update(cx, |ws, cx| ws.set_shift_held(shift, cx));
                    this_m.update(cx, |v, cx| {
                        v.poke_sb(cx);
                        cx.notify();
                    });
                }
            })
            .on_modifiers_changed({
                let ws_m = self.ws.clone();
                move |ev: &gpui::ModifiersChangedEvent, _w: &mut Window, cx: &mut App| {
                    let shift = ev.modifiers.shift;
                    let _ = ws_m.update(cx, |ws, cx| ws.set_shift_held(shift, cx));
                }
            })
            .track_scroll(&self.scroll)
            .overflow_y_scroll();
        let row = |label: String,
                   enabled: bool,
                   highlighted: bool,
                   ws: WeakEntity<WorkspaceView>,
                   exec: std::sync::Arc<
            dyn Fn(&mut WorkspaceView, &mut Window, &mut Context<WorkspaceView>) + Send + Sync,
        >| {
            let ws2 = ws.clone();
            let mut d = div()
                .id(format!("popup-row-{label}"))
                .px(px(space(3.0)))
                .py(px(space(1.5)))
                .text_size(px(13.0))
                .text_color(if enabled { t.ink } else { t.faint });
            if highlighted {
                d = d.bg(t.selection);
            }
            if enabled {
                d = d
                    .cursor_pointer()
                    .hover(|s| s.bg(t.selection))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            let exec2 = exec.clone();
                            ContextPopupView::exec(ws2.clone(), window, cx, move |w, win, c| {
                                exec2(w, win, c)
                            });
                        },
                    );
            }
            d.child(label)
        };
        // Keyboard-selection counter in flattened-row order;
        // `popup_row!` highlights the selected enabled row.
        let mut sel_ix = 0usize;
        let selected_ix = self.selected;
        macro_rules! popup_row {
            ($label:expr, $enabled:expr, $exec:expr) => {{
                let en: bool = $enabled;
                let hl = en && Some(sel_ix) == selected_ix;
                if en {
                    sel_ix += 1;
                }
                row($label, en, hl, ws.clone(), $exec)
            }};
        }
        match model {
            PopupModel::Editor(items) => {
                // Drilled-in submenu page (GNOME/Nautilus style):
                // the submenu replaces the menu content, with a
                // back header; clicking a submenu row swaps pages.
                let drilled = open_sub
                    .and_then(|idx| items.get(idx))
                    .and_then(|it| match it {
                        EditorMenuItem::Submenu { label, items } => {
                            Some((label.clone(), items.clone()))
                        }
                        _ => None,
                    });
                if let Some((sub_label, sub_items)) = drilled {
                    let ent = this.clone();
                    root = root.child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(space(3.0)))
                            .py(px(space(1.5)))
                            .child(
                                div()
                                    .id("popup-submenu-back")
                                    .absolute()
                                    .left(px(space(2.0)))
                                    .w(px(24.0))
                                    .h(px(24.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .text_size(px(16.0))
                                    .text_color(t.muted)
                                    .hover(|s| s.bg(t.selection))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        move |_ev: &MouseDownEvent,
                                              _window: &mut Window,
                                              cx: &mut App| {
                                            // Resize deferred to
                                            // mouse-up (pending_height):
                                            // resizing on mouse-down
                                            // dismissed the grabbed
                                            // popup.
                                            let ent2 = ent.clone();
                                            ent2.update(cx, |v, cx| {
                                                v.open_submenu = None;
                                                v.selected = None;
                                                v.pending_height =
                                                    Some(popup_base_height(&v.model));
                                                cx.notify();
                                            });
                                            cx.stop_propagation();
                                        },
                                    )
                                    .child("‹"),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(t.ink)
                                    .child(sub_label),
                            ),
                    );
                    for (slabel, sact) in sub_items {
                        let sact2 = sact.clone();
                        root = root.child(popup_row!(
                            slabel,
                            true,
                            std::sync::Arc::new(move |w, win, c| {
                                w.exec_editor_menu_action(sact2.clone(), win, c)
                            })
                        ));
                    }
                } else {
                    for (idx, item) in items.into_iter().enumerate() {
                        match item {
                            EditorMenuItem::Separator => {
                                root = root.child(
                                    div()
                                        .h(px(1.0))
                                        .w_full()
                                        .bg(t.border)
                                        .mx(px(space(2.0)))
                                        .my(px(space(1.0))),
                                );
                            }
                            EditorMenuItem::ClipRow { cut, copy, paste } => {
                                // Three full rows, like every other menu
                                // item (and like macOS/Nautilus menus).
                                let seg =
                                    |label: &'static str,
                                     enabled: bool,
                                     highlighted: bool,
                                     action: EditorMenuAction| {
                                        let action2 = action.clone();
                                        row(
                                            label.to_string(),
                                            enabled,
                                            highlighted,
                                            ws.clone(),
                                            std::sync::Arc::new(move |w, win, c| {
                                                w.exec_editor_menu_action(action2.clone(), win, c)
                                            }),
                                        )
                                    };
                                macro_rules! seg_hl {
                                    ($enabled:expr) => {{
                                        let hl = $enabled && Some(sel_ix) == selected_ix;
                                        if $enabled {
                                            sel_ix += 1;
                                        }
                                        hl
                                    }};
                                }
                                root = root
                                    .child(seg("Cut", cut, seg_hl!(cut), EditorMenuAction::Cut))
                                    .child(seg("Copy", copy, seg_hl!(copy), EditorMenuAction::Copy))
                                    .child(seg(
                                        "Paste",
                                        paste,
                                        seg_hl!(paste),
                                        EditorMenuAction::Paste,
                                    ));
                            }
                            EditorMenuItem::Action { label, action } => {
                                let action2 = action.clone();
                                root = root.child(popup_row!(
                                    label,
                                    true,
                                    std::sync::Arc::new(move |w, win, c| {
                                        w.exec_editor_menu_action(action2.clone(), win, c)
                                    })
                                ));
                            }
                            EditorMenuItem::Submenu {
                                label,
                                items: sub_items,
                            } => {
                                // Click drills in: the submenu replaces the
                                // menu content (see the drilled branch above).
                                let hl = Some(sel_ix) == selected_ix;
                                sel_ix += 1;
                                let ent = this.clone();
                                let n = sub_items.len();
                                let mut sub_row = div()
                                    .id(format!("popup-submenu-row-{idx}"))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .px(px(space(3.0)))
                                    .py(px(space(1.5)))
                                    .rounded_sm()
                                    .text_size(px(13.0))
                                    .text_color(t.ink)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.selection))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        move |_ev: &MouseDownEvent,
                                              _window: &mut Window,
                                              cx: &mut App| {
                                            // Resize deferred to
                                            // mouse-up (pending_height):
                                            // resizing on mouse-down
                                            // dismissed the grabbed
                                            // popup (page flashed,
                                            // then the menu vanished).
                                            let ent2 = ent.clone();
                                            ent2.update(cx, |v, cx| {
                                                v.open_submenu = Some(idx);
                                                v.selected = None;
                                                v.pending_height =
                                                    Some(popup_submenu_height(n));
                                                cx.notify();
                                            });
                                            cx.stop_propagation();
                                        },
                                    )
                                    .child(label)
                                    .child(div().text_color(t.faint).child("›"));
                                if hl {
                                    sub_row = sub_row.bg(t.selection);
                                }
                                root = root.child(sub_row);
                            }
                        }
                    }
                }
            }
            PopupModel::Agenda(items, _hit) => {
                let drilled = open_sub
                    .and_then(|idx| items.get(idx))
                    .and_then(|it| match it {
                        AgendaMenuItem::Submenu { label, items } => {
                            Some((label.clone(), items.clone()))
                        }
                        _ => None,
                    });
                if let Some((sub_label, sub_items)) = drilled {
                    let ent = this.clone();
                    root = root.child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(space(3.0)))
                            .py(px(space(1.5)))
                            .child(
                                div()
                                    .id("popup-agenda-submenu-back")
                                    .absolute()
                                    .left(px(space(2.0)))
                                    .w(px(24.0))
                                    .h(px(24.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_sm()
                                    .cursor_pointer()
                                    .text_size(px(16.0))
                                    .text_color(t.muted)
                                    .hover(|s| s.bg(t.selection))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        move |_ev: &MouseDownEvent,
                                              _window: &mut Window,
                                              cx: &mut App| {
                                            let ent2 = ent.clone();
                                            ent2.update(cx, |v, cx| {
                                                v.open_submenu = None;
                                                v.selected = None;
                                                let model = v.model.clone();
                                                v.pending_height =
                                                    Some(popup_base_height(&model));
                                                cx.notify();
                                            });
                                            cx.stop_propagation();
                                        },
                                    )
                                    .child("‹"),
                            )
                            .child(div().text_size(px(13.0)).text_color(t.ink).child(sub_label)),
                    );
                    for (slabel, sact) in sub_items {
                        root = root.child(popup_row!(
                            slabel,
                            true,
                            std::sync::Arc::new(move |w, win, c| {
                                w.exec_agenda_menu_action(sact.clone(), win, c)
                            })
                        ));
                    }
                } else {
                    for (idx, item) in items.into_iter().enumerate() {
                        match item {
                            AgendaMenuItem::Separator => {
                                root = root.child(
                                    div()
                                        .h(px(1.0))
                                        .w_full()
                                        .bg(t.border)
                                        .mx(px(space(2.0)))
                                        .my(px(space(1.0))),
                                );
                            }
                            AgendaMenuItem::Action { label, action } => {
                                root = root.child(popup_row!(
                                    label,
                                    true,
                                    std::sync::Arc::new(move |w, win, c| {
                                        w.exec_agenda_menu_action(action.clone(), win, c)
                                    })
                                ));
                            }
                            AgendaMenuItem::Submenu { label, items: sub } => {
                                let hl = Some(sel_ix) == selected_ix;
                                sel_ix += 1;
                                let n = sub.len() as f32 * 33.0 + 36.0;
                                let ent3 = this.clone();
                                let mut sub_row = div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .px(px(space(3.0)))
                                    .py(px(space(1.5)))
                                    .rounded_sm()
                                    .text_size(px(13.0))
                                    .text_color(t.ink)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.selection))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        move |_ev: &MouseDownEvent,
                                              _window: &mut Window,
                                              cx: &mut App| {
                                            ent3.update(cx, |v, cx| {
                                                v.open_submenu = Some(idx);
                                                v.selected = None;
                                                v.pending_height = Some(n + 10.0);
                                                cx.notify();
                                            });
                                            cx.stop_propagation();
                                        },
                                    )
                                    .child(label)
                                    .child(div().text_color(t.faint).child("›"));
                                if hl {
                                    sub_row = sub_row.bg(t.selection);
                                }
                                root = root.child(sub_row);
                            }
                        }
                    }
                }
            }
            PopupModel::Files(items, path) => {
                for item in items {
                    match item {
                        FilesMenuItem::Action {
                            label,
                            action,
                            enabled,
                        } => {
                            let p2 = path.clone();
                            root = root.child(popup_row!(
                                label,
                                enabled,
                                std::sync::Arc::new(move |w, win, c| {
                                    w.exec_files_menu_action(&action, &p2, win, c)
                                })
                            ));
                        }
                        FilesMenuItem::ClipRow {
                            paste_dest,
                            paste_enabled,
                            duplicate,
                        } => {
                            let p_cut = path.clone();
                            let p_mid = path.clone();
                            root = root
                                .child(popup_row!(
                                    "Cut".into(),
                                    true,
                                    std::sync::Arc::new(move |w, _win, c| w.files_cut(&p_cut, c))
                                ))
                                .child(popup_row!(
                                    if duplicate { "Duplicate" } else { "Copy" }.into(),
                                    true,
                                    std::sync::Arc::new(move |w, _win, c| {
                                        if duplicate {
                                            w.files_duplicate(&p_mid, c)
                                        } else {
                                            w.files_copy(&p_mid, c)
                                        }
                                    })
                                ))
                                .child(popup_row!(
                                    "Paste".into(),
                                    paste_enabled,
                                    std::sync::Arc::new(move |w, _win, c| {
                                        w.file_clipboard_paste(&paste_dest, c)
                                    })
                                ));
                        }
                    }
                }
            }
        }
        // Overlay thumb, like the workspace surfaces: a relative wrapper
        // carries the absolute segment and the drag handlers, while the
        // popup root itself stays the scroll container.
        let off_y = f32::from(self.scroll.offset().y);
        if self.sb_seen_y != off_y {
            self.sb_seen_y = off_y;
            self.poke_sb(cx);
        }
        let this_wrap = this.clone();
        let this_up = this.clone();
        let this_out = this.clone();
        let mut wrap = div()
            .relative()
            .size_full()
            .child(root)
            .on_mouse_move(move |ev: &MouseMoveEvent, _w: &mut Window, cx: &mut App| {
                let pos = ev.position;
                this_wrap.update(cx, |v, cx| v.sb_move(pos, cx));
            })
            .on_mouse_up(
                MouseButton::Left,
                move |_ev: &MouseUpEvent, window: &mut Window, cx: &mut App| {
                    // Apply a deferred drill-in/out resize now that
                    // the click is complete (see pending_height).
                    let pending = this_up.update(cx, |v, cx| {
                        v.sb_end(cx);
                        v.pending_height.take()
                    });
                    if let Some(h) = pending {
                        window.resize(size(px(model_w), px(h)));
                    }
                },
            )
            .on_mouse_up_out(
                MouseButton::Left,
                move |_ev: &MouseUpEvent, _w: &mut Window, cx: &mut App| {
                    this_out.update(cx, |v, cx| {
                        v.sb_end(cx);
                        v.pending_height = None;
                    });
                },
            );
        let now = Instant::now();
        if self.sb_vis.is_visible(now)
            && let Some(geo) = crate::scrollbar::from_handle(&self.scroll)
        {
            let color = self.sb_vis.color(self.theme.faint, now);
            let this_down = this.clone();
            wrap = wrap.child(
                crate::scrollbar::thumb_segment(geo.top, geo.len, color).on_mouse_down(
                    MouseButton::Left,
                    move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        let pos = ev.position;
                        this_down.update(cx, |v, cx| v.sb_down(pos, cx));
                        cx.stop_propagation();
                    },
                ),
            );
        }
        wrap.into_any_element()
    }
}

impl WorkspaceView {
    pub(super) fn popup_fallback(&mut self, model: PopupModel) {
        match model {
            PopupModel::Editor(items) => {
                if let Some((pos, _)) = self.editor_menu_ctx {
                    self.editor_menu_submenu = None;
                    self.editor_menu_selected = None;
                    self.editor_menu = Some((pos, items));
                }
            }
            PopupModel::Files(_, path) => {
                if let Some((_, pos)) = self.files_menu_ctx.clone() {
                    self.context_menu_selected = None;
                    self.context_menu = Some((path, pos));
                }
            }
            PopupModel::Agenda(items, hit) => {
                if let Some((pos, _)) = &self.agenda_menu_ctx {
                    self.agenda_menu_submenu = None;
                    self.agenda_menu_selected = None;
                    self.agenda_menu = Some((*pos, items, hit));
                }
            }
        }
    }

    pub(super) fn close_context_popup(&mut self, cx: &mut Context<Self>) {
        // Invalidate any in-flight open: its completion must not
        // resurrect (or overwrite) a menu after this close.
        self.context_popup_gen = self.context_popup_gen.wrapping_add(1);
        self.context_popup = None;
        if let Some(handle) = self.context_popup_handle.take() {
            // `update` fails while the popup window itself is
            // mid-dispatch (GPUI takes it out of the windows map
            // then — e.g. ESC reaching this via the workspace
            // interceptor during the popup's own key dispatch).
            // Retrying in a defer lands after dispatch, when the
            // removal succeeds. Losing the handle instead would
            // leave a live grabbed popup with no owner, and the
            // next popup's grab is a Wayland protocol error
            // (compositor disconnects: broken pipe on flush).
            if handle
                .update(cx, |_, window, _| window.remove_window())
                .is_err()
            {
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                });
            }
        }
    }

    pub(super) fn refresh_context_popup(&mut self, cx: &mut Context<Self>) {
        if self.context_popup_custom {
            return;
        }
        let Some(ent) = self.context_popup.clone() else {
            return;
        };
        let current = ent.read(cx).model.clone();
        let model = match &current {
            PopupModel::Editor(_) => {
                if self.editor_menu_ctx.is_none() {
                    return;
                }
                PopupModel::Editor(self.build_editor_menu_items(self.titlebar_shift, cx))
            }
            PopupModel::Files(_, path) => {
                let items =
                    self.build_files_menu_items(path, self.titlebar_shift, self.files_menu_origin);
                PopupModel::Files(items, path.clone())
            }
            PopupModel::Agenda(_, hit) => {
                PopupModel::Agenda(self.build_agenda_menu_items(hit), hit.clone())
            }
        };
        ent.update(cx, |v, vcx| v.set_model(model, vcx));
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_open_context_popup(
        &mut self,
        model: PopupModel,
        pos: Point<Pixels>,
        parent_bounds: gpui::Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(parent) = self.main_window_handle else {
            eprintln!("orgpaper: context popup: no parent window handle, using in-window fallback");
            self.popup_fallback(model);
            return;
        };
        // A previous popup must not linger.
        self.close_context_popup(cx);
        let popup_gen = self.context_popup_gen;
        let (w, h) = (popup_model_width(&model), popup_window_height(&model));
        // Screen-space origin for the plain PopUp attempt (macOS):
        // flip/clamp against the display so it stays on-screen but
        // may extend beyond the parent window.
        let display = cx
            .displays()
            .first()
            .map(|d| d.bounds())
            .unwrap_or_else(|| {
                gpui::Bounds::new(gpui::point(px(0.0), px(0.0)), size(px(4000.0), px(4000.0)))
            });
        let mut ox = parent_bounds.origin.x + pos.x;
        let mut oy = parent_bounds.origin.y + pos.y;
        if ox + px(w) > display.right() {
            ox = (display.right() - px(w)).max(display.left());
        }
        if oy + px(h) > display.bottom() {
            oy = (parent_bounds.origin.y + pos.y - px(h)).max(display.top());
        }
        let ws_weak = cx.entity().downgrade();
        let theme = self.theme;
        let cell_a: std::rc::Rc<std::cell::RefCell<Option<Entity<ContextPopupView>>>> =
            Default::default();
        let cell_b: std::rc::Rc<std::cell::RefCell<Option<Entity<ContextPopupView>>>> =
            Default::default();
        let model_a = model.clone();
        let model_b = model.clone();
        let anchored_opts = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                gpui::point(px(0.0), px(0.0)),
                size(px(w), px(h)),
            ))),
            kind: gpui::WindowKind::AnchoredPopup(gpui::popup::PopupOptions {
                parent,
                anchor_rect: gpui::Bounds::new(pos, size(px(1.0), px(1.0))),
                anchor: gpui::popup::PopupAnchor::TopLeft,
                gravity: gpui::popup::PopupGravity::BottomRight,
                constraint_adjustment: gpui::popup::PopupConstraintAdjustment::SLIDE_X
                    | gpui::popup::PopupConstraintAdjustment::SLIDE_Y
                    | gpui::popup::PopupConstraintAdjustment::FLIP_X
                    | gpui::popup::PopupConstraintAdjustment::FLIP_Y
                    | gpui::popup::PopupConstraintAdjustment::RESIZE_X
                    | gpui::popup::PopupConstraintAdjustment::RESIZE_Y,
                offset: gpui::point(px(0.0), px(0.0)),
                // Menus grab: GPUI requires a grabbing popup to be
                // opened from the triggering press (its serial is
                // still the most recent press when the deferred
                // spawn runs), and compositors dismiss non-grab
                // popups created after the press instead of keeping
                // them as menus.
                grab: true,
            }),
            ..Default::default()
        };
        let popup_opts = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                gpui::point(ox, oy),
                size(px(w), px(h)),
            ))),
            kind: gpui::WindowKind::PopUp,
            // Borderless menu panel: transparent titlebar, no traffic
            // lights (macOS PopUp path; ignored elsewhere).
            titlebar: Some(gpui::TitlebarOptions {
                title: None,
                appears_transparent: true,
                traffic_light_position: Some(gpui::point(px(-100.0), px(-100.0))),
            }),
            ..Default::default()
        };
        let cell_a2 = cell_a.clone();
        let cell_b2 = cell_b.clone();
        cx.spawn(
            async move |_this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                let ws1 = ws_weak.clone();
                let first = cx.open_window(anchored_opts, move |_window, cx| {
                    let v = cx.new(|ec| ContextPopupView::new(ws1, model_a.clone(), theme, ec));
                    *cell_a2.borrow_mut() = Some(v.clone());
                    v
                });
                match first.await {
                    Ok(handle) => {
                        if let Some(ent) = cell_a.borrow_mut().take() {
                            let any_handle: gpui::AnyWindowHandle = handle.into();
                            // Superseded by a close or a newer open
                            // while this spawn was in flight: remove
                            // the just-opened window instead of
                            // resurrecting a stale grabbed popup.
                            let stale = ws_weak
                                .update(cx, |ws, _cx| ws.context_popup_gen != popup_gen)
                                .unwrap_or(true);
                            if stale {
                                let _ = any_handle.update(cx, |_, window, _| {
                                    window.remove_window();
                                });
                            } else {
                                let _ = ws_weak.update(cx, |ws, cx| {
                                    ws.context_popup = Some(ent);
                                    ws.context_popup_handle = Some(any_handle);
                                    ws.context_menu = None;
                                    ws.editor_menu = None;
                                    ws.agenda_menu = None;
                                    ws.agenda_menu_submenu = None;
                                    cx.notify();
                                });
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!(
                            "orgpaper: context popup AnchoredPopup failed ({e:#}); trying PopUp"
                        );
                        let ws2 = ws_weak.clone();
                        let second = cx.open_window(popup_opts, move |_window, cx| {
                            let v =
                                cx.new(|ec| ContextPopupView::new(ws2, model_b.clone(), theme, ec));
                            *cell_b2.borrow_mut() = Some(v.clone());
                            v
                        });
                        match second.await {
                            Ok(handle) => {
                                if let Some(ent) = cell_b.borrow_mut().take() {
                                    let any_handle: gpui::AnyWindowHandle = handle.into();
                                    let stale = ws_weak
                                        .update(cx, |ws, _cx| ws.context_popup_gen != popup_gen)
                                        .unwrap_or(true);
                                    if stale {
                                        let _ = any_handle.update(cx, |_, window, _| {
                                            window.remove_window();
                                        });
                                    } else {
                                        let _ = ws_weak.update(cx, |ws, cx| {
                                            ws.context_popup = Some(ent);
                                            ws.context_popup_handle = Some(any_handle);
                                            ws.context_menu = None;
                                            ws.editor_menu = None;
                                    ws.agenda_menu = None;
                                    ws.agenda_menu_submenu = None;
                                            cx.notify();
                                        });
                                    }
                                }
                            }
                            Err(e) => {
                                eprintln!(
                                    "orgpaper: context popup PopUp failed ({e:#}); using in-window fallback"
                                );
                                let _ = ws_weak.update(cx, |ws, _cx| {
                                    if ws.context_popup_gen == popup_gen {
                                        ws.popup_fallback(model);
                                    }
                                });
                            }
                        }
                    }
                }
            },
        )
        .detach();
    }

    pub(super) fn render_context_menu(
        &mut self,
        cx: &mut Context<Self>,
        viewport: gpui::Size<Pixels>,
    ) -> gpui::AnyElement {
        let Some((path, pos)) = self.context_menu.clone() else {
            return div().into_any_element();
        };
        let is_dir = path.is_dir();
        // Flip near edges so the menu never opens half off-window.
        // The Buffers variant carries one extra row ("Open in Files").
        let est_h = if is_dir {
            274.0
        } else if self.files_menu_origin == FilesMenuOrigin::Buffers {
            373.0
        } else {
            340.0
        };
        let (menu_x, menu_y) = adjusted_menu_pos(pos, 240.0, est_h, viewport);
        let shift = self.context_menu_shift;
        let t = self.theme;
        let this = cx.entity();
        // Menu item with optional disabled state (faint, inert).
        let item =
            |label: String,
             enabled: bool,
             highlighted: bool,
             this: Entity<WorkspaceView>,
             f: fn(&mut WorkspaceView, &PathBuf, &mut Window, &mut Context<Self>)| {
                let this2 = this.clone();
                let path_c = path.clone();
                let mut d = div()
                    .px(px(space(3.0)))
                    .py(px(space(1.5)))
                    .text_size(px(13.0))
                    .text_color(if enabled { t.ink } else { t.faint });
                if highlighted {
                    d = d.bg(t.chip_bg);
                }
                if enabled {
                    d = d.cursor_pointer().hover(|s| s.bg(t.chip_bg)).on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.context_menu = None;
                                f(ws, &path_c, window, cx);
                            });
                            cx.stop_propagation();
                        },
                    );
                }
                d.child(label)
            };
        // Cut / Copy / Paste as three full rows. With Shift held,
        // Copy becomes Duplicate. Paste is inert without a clipboard
        // entry; its destination is `paste_dest`.
        let clip_row = |paste_dest: PathBuf,
                        this: Entity<WorkspaceView>,
                        sel_start: usize,
                        selected_ix: Option<usize>| {
            let mut ix = sel_start;
            let mut next_hl = |enabled: bool| {
                let hl = enabled && Some(ix) == selected_ix;
                if enabled {
                    ix += 1;
                }
                hl
            };
            let seg =
                |label: &'static str,
                 enabled: bool,
                 highlighted: bool,
                 this: Entity<WorkspaceView>,
                 f: Box<dyn Fn(&mut WorkspaceView, &mut Context<Self>)>| {
                    let mut d = div()
                        .px(px(space(3.0)))
                        .py(px(space(1.5)))
                        .rounded_sm()
                        .text_size(px(13.0))
                        .text_color(if enabled { t.ink } else { t.faint });
                    if highlighted {
                        d = d.bg(t.chip_bg);
                    }
                    if enabled {
                        d = d.cursor_pointer().hover(|s| s.bg(t.chip_bg)).on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this.update(cx, |ws, cx| {
                                    ws.context_menu = None;
                                    f(ws, cx);
                                });
                                cx.stop_propagation();
                            },
                        );
                    }
                    d.child(label)
                };
            let path_c = path.clone();
            let dest_c = paste_dest.clone();
            let paste_enabled = self.file_clipboard.is_some();
            vec![
                seg(
                    "Cut",
                    true,
                    next_hl(true),
                    this.clone(),
                    Box::new({
                        let pc = path_c.clone();
                        move |ws: &mut WorkspaceView, cx: &mut Context<Self>| ws.files_cut(&pc, cx)
                    }),
                ),
                if shift {
                    seg(
                        "Duplicate",
                        true,
                        next_hl(true),
                        this.clone(),
                        Box::new({
                            let pc = path_c.clone();
                            move |ws: &mut WorkspaceView, cx: &mut Context<Self>| {
                                ws.files_duplicate(&pc, cx)
                            }
                        }),
                    )
                } else {
                    seg(
                        "Copy",
                        true,
                        next_hl(true),
                        this.clone(),
                        Box::new({
                            let pc = path_c.clone();
                            move |ws: &mut WorkspaceView, cx: &mut Context<Self>| {
                                ws.files_copy(&pc, cx)
                            }
                        }),
                    )
                },
                seg(
                    "Paste",
                    paste_enabled,
                    next_hl(paste_enabled),
                    this,
                    Box::new({
                        move |ws: &mut WorkspaceView, cx: &mut Context<Self>| {
                            ws.file_clipboard_paste(&dest_c, cx)
                        }
                    }),
                ),
            ]
        };
        // Keyboard-selection counter in flattened-row order.
        let mut sel_ix = 0usize;
        let selected_ix = self.context_menu_selected;
        macro_rules! menu_item {
            ($label:expr, $enabled:expr, $f:expr) => {{
                let en: bool = $enabled;
                let hl = en && Some(sel_ix) == selected_ix;
                if en {
                    sel_ix += 1;
                }
                item($label, en, hl, this.clone(), $f)
            }};
        }
        let parent_of = |p: &Path| {
            p.parent()
                .map(|d| d.to_path_buf())
                .unwrap_or_else(|| p.to_path_buf())
        };
        let mut menu = div()
            .absolute()
            .top(px(menu_y))
            .left(px(menu_x))
            .flex()
            .flex_col()
            .min_w(px(200.0))
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .p(px(space(1.0)));
        if is_dir {
            if shift {
                menu = menu.child(menu_item!(
                    "Open in File Manager".into(),
                    true,
                    |ws, p, _w, cx| {
                        if let Err(e) = ws.service.open_external(p) {
                            ws.set_status(e, cx);
                        }
                    }
                ));
            } else {
                menu = menu.child(menu_item!("Open in Files".into(), true, |ws, p, _w, cx| ws
                    .show_dir_in_files(p, cx)));
            }
            menu = menu
                .child(menu_item!(
                    "New file or directory…".into(),
                    true,
                    |ws, p, window, cx| ws.prompt_create_in(p.clone(), window, cx)
                ))
                .child(menu_item!("Rename…".into(), true, |ws, p, window, cx| ws
                    .prompt_rename(p, window, cx)));
            menu = menu.children(clip_row(path.clone(), this.clone(), sel_ix, selected_ix));
            sel_ix += 2 + usize::from(self.file_clipboard.is_some());
            menu = menu
                .child(menu_item!("Copy path".into(), true, |ws, p, _w, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(p.display().to_string()));
                    ws.set_status("Path copied", cx);
                }))
                .child(menu_item!(
                    "Move to Trash".into(),
                    true,
                    |ws, p, window, cx| ws.trash_sidebar_path(p, window, cx)
                ));
        } else {
            if shift {
                menu = menu.child(menu_item!(
                    "Open externally".into(),
                    true,
                    |ws, p, _w, cx| {
                        if let Err(e) = ws.service.open_external(p) {
                            ws.set_status(e, cx);
                        }
                    }
                ));
            } else {
                menu = menu.child(menu_item!("Open".into(), true, |ws, p, window, cx| {
                    ws.open_file_replace(p, None, cx);
                    ws.focus_editor_view(window, cx);
                }));
            }
            menu = menu
                .child(menu_item!(
                    "Open in split below".into(),
                    true,
                    |ws, p, _w, cx| ws.open_in_split(p, false, cx)
                ))
                .child(menu_item!(
                    "Open in split right".into(),
                    true,
                    |ws, p, _w, cx| ws.open_in_split(p, true, cx)
                ));
            // Buffers only (see build_files_menu_items).
            if self.files_menu_origin == FilesMenuOrigin::Buffers {
                menu = menu.child(menu_item!("Open in Files".into(), true, |ws, p, _w, cx| {
                    let parent = p
                        .parent()
                        .map(|d| d.to_path_buf())
                        .unwrap_or_else(|| p.to_path_buf());
                    ws.show_dir_in_files(&parent, cx);
                }));
            }
            menu = menu
                .child(menu_item!(
                    "New file or directory…".into(),
                    true,
                    |ws, p, window, cx| {
                        let parent = p
                            .parent()
                            .map(|d| d.to_path_buf())
                            .unwrap_or_else(|| p.to_path_buf());
                        ws.prompt_create_in(parent, window, cx);
                    }
                ))
                .child(menu_item!("Rename…".into(), true, |ws, p, window, cx| ws
                    .prompt_rename(p, window, cx)));
            menu = menu.children(clip_row(
                parent_of(&path),
                this.clone(),
                sel_ix,
                selected_ix,
            ));
            sel_ix += 2 + usize::from(self.file_clipboard.is_some());
            menu = menu
                .child(menu_item!("Copy path".into(), true, |ws, p, _w, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(p.display().to_string()));
                    ws.set_status("Path copied", cx);
                }))
                .child(menu_item!(
                    "Move to Trash".into(),
                    true,
                    |ws, p, window, cx| ws.trash_sidebar_path(p, window, cx)
                ));
        }
        let _ = sel_ix;
        menu.into_any_element()
    }
}

/// Adjust a context-menu anchor so a menu of the estimated size
/// stays on screen: flip up/left near the bottom/right edges.
pub(super) fn adjusted_menu_pos(
    pos: Point<Pixels>,
    est_w: f32,
    est_h: f32,
    viewport: gpui::Size<Pixels>,
) -> (f32, f32) {
    let vw = f32::from(viewport.width);
    let vh = f32::from(viewport.height);
    let mut x = f32::from(pos.x);
    let mut y = f32::from(pos.y);
    if x + est_w > vw - 8.0 {
        x = (vw - est_w - 8.0).max(8.0);
    }
    if y + est_h > vh - 8.0 {
        y = (y - est_h).max(8.0);
    }
    (x, y)
}

/// Zed copy modifier: Alt on macOS, Ctrl elsewhere.
pub(super) fn is_copy_modifier(m: &gpui::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.alt
    } else {
        m.control
    }
}
