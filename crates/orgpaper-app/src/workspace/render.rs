use super::*;

/// Character budget for a duplicate-name parent label
/// (`CHANGELOG.org | orgpaper-core`): what is left of the sidebar
/// row after the file name and `reserve_px` of row chrome, at
/// roughly 6.5px per 13px character, clamped so the label stays a
/// hint rather than the row.
pub(super) fn duplicate_parent_budget(sidebar_width: f32, name: &str, reserve_px: f32) -> usize {
    let total = ((sidebar_width - reserve_px) / 6.5).max(8.0) as i32;
    (total - name.chars().count() as i32).clamp(6, 32) as usize
}

pub(super) fn sidebar_button<F>(label: &str, t: Theme, on_click: F) -> gpui::Stateful<gpui::Div>
where
    F: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
{
    div()
        .w_full()
        .min_w(px(0.0))
        .px(px(space(2.0)))
        // Same row height as the buffer/file/tag rows.
        .py(px(3.0))
        .rounded_sm()
        .text_size(px(13.0))
        // Long names shrink with an ellipsis instead of overflowing.
        .truncate()
        .cursor_pointer()
        .id(format!("sidebar-btn-{label}"))
        .hover(|s| s.bg(t.chip_bg))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label.to_string())
}

/// Plain text tooltip view (GPUI tooltips are views, not elements).
pub(super) struct TextTooltip {
    text: String,
    theme: Theme,
}

impl Render for TextTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let mut col = div()
            .flex()
            .flex_col()
            .px(px(space(2.0)))
            .py(px(2.0))
            .rounded_sm()
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .text_size(px(11.0))
            .text_color(t.ink);
        for line in self.text.lines() {
            col = col.child(div().child(line.to_string()));
        }
        if self.text.is_empty() {
            col = col.child(div().child(String::new()));
        }
        col
    }
}

/// GPUI tooltip builder closure showing `text` after a short hover.
pub(super) fn tip(text: &str, t: Theme) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.to_string();
    move |_window, cx| {
        cx.new(|_| TextTooltip {
            text: text.clone(),
            theme: t,
        })
        .into()
    }
}

/// Spellcheck glyph (16×16), stroked on a canvas like `root_icon`:
/// a capital A over a wavy underline, with a check at lower right —
/// the conventional spellcheck mark, drawn as clean line strokes.
pub(super) fn spell_icon(col: gpui::Hsla) -> gpui::Canvas<()> {
    gpui::canvas(
        |_bounds, _window, _cx| {},
        move |bounds, (), window, _cx| {
            let o = bounds.origin;
            let pts = |x: f32, y: f32| gpui::point(o.x + px(x), o.y + px(y));
            let mut pb = gpui::PathBuilder::stroke(px(1.4));
            // Capital A: two legs and the crossbar.
            pb.move_to(pts(5.5, 3.0));
            pb.line_to(pts(2.5, 12.5));
            pb.move_to(pts(5.5, 3.0));
            pb.line_to(pts(8.5, 12.5));
            pb.move_to(pts(4.0, 9.5));
            pb.line_to(pts(7.0, 9.5));
            // Check at lower right.
            pb.move_to(pts(9.5, 11.0));
            pb.line_to(pts(11.5, 13.0));
            pb.line_to(pts(15.0, 7.0));
            // Wavy underline beneath the A.
            pb.move_to(pts(2.5, 14.8));
            pb.line_to(pts(4.5, 14.0));
            pb.line_to(pts(6.5, 14.8));
            pb.line_to(pts(8.5, 14.0));
            pb.line_to(pts(10.5, 14.8));
            if let Ok(path) = pb.build() {
                let _ = window.paint_path(path, col);
            }
        },
    )
    .w(px(16.0))
    .h(px(16.0))
    .flex_none()
}

/// Sliders icon for Settings: three rails with knobs (16×12).
/// "123" style line-numbers icon: a digit column plus text lines.
pub(super) fn line_numbers_icon(t: Theme, active: bool) -> gpui::Div {
    let col = if active { t.accent } else { t.muted };
    let mut icon = div().flex().flex_col().gap(px(3.0)).w(px(18.0)).py(px(1.0));
    for _ in 0..3 {
        icon = icon.child(
            div()
                .flex()
                .flex_row()
                .gap(px(3.0))
                .items_center()
                .child(div().w(px(5.0)).h(px(2.0)).rounded_full().bg(col))
                .child(div().flex_1().h(px(2.0)).rounded_full().bg(t.faint)),
        );
    }
    icon
}

#[derive(Clone, Copy)]
pub(super) enum TitleAction {
    Focus,
    Search,
    UndoRedo,
}

/// Titlebar icon/text button (Focus, Search, Undo/Redo). Disabled
/// buttons are faint with no hover and no pointer cursor. The
/// Undo/Redo button keeps one fixed box: holding Shift swaps the
/// glyph to Redo in place (handled by the caller passing the
/// redo-preview state); a Shift+click performs Redo.
#[allow(clippy::too_many_arguments)]
pub(super) fn titlebar_button(
    t: Theme,
    label: String,
    tip_text: &str,
    enabled: bool,
    fixed_w: Option<f32>,
    action: TitleAction,
    ws: Entity<WorkspaceView>,
) -> gpui::Stateful<gpui::Div> {
    let mut btn = div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(26.0))
        .px(px(space(2.0)))
        .rounded_sm()
        // Icon-only boxes (fixed width: search, undo/redo) carry a
        // larger glyph than the 12px text labels (Focus/Unfocus).
        .text_size(px(if fixed_w.is_some() { 14.0 } else { 12.0 }))
        .text_color(if enabled { t.ink } else { t.faint })
        .id(format!("titlebar-{label}"))
        .tooltip(tip(tip_text, t));
    if let Some(w) = fixed_w {
        btn = btn.w(px(w)).flex_none();
    }
    if enabled {
        btn = btn
            .cursor_pointer()
            .hover(|s| s.bg(t.chip_bg))
            .on_mouse_down(
                MouseButton::Left,
                move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                    let shift = ev.modifiers.shift;
                    ws.update(cx, |ws, cx| match action {
                        TitleAction::Focus => {
                            ws.focus_mode = !ws.focus_mode;
                            cx.notify();
                        }
                        TitleAction::Search => ws.open_search_entries(window, cx),
                        TitleAction::UndoRedo => {
                            let ed = ws.focused_editor();
                            let (can_undo, can_redo) = {
                                let b = &ed.read(cx).buffer;
                                (b.can_undo(), b.can_redo())
                            };
                            if shift && can_redo {
                                ed.update(cx, |e, ecx| e.do_redo(ecx));
                            } else if !shift && can_undo {
                                ed.update(cx, |e, ecx| e.do_undo(ecx));
                            }
                        }
                    });
                    cx.stop_propagation();
                },
            );
    }
    btn.child(label)
}

/// Invisible window-edge resize strip (Linux client decorations):
/// hands the drag to the compositor via `start_window_resize`.
#[allow(clippy::too_many_arguments)]
pub(super) fn resize_strip(
    edge: gpui::ResizeEdge,
    cursor: gpui::CursorStyle,
    top: Option<f32>,
    left: Option<f32>,
    right: Option<f32>,
    bottom: Option<f32>,
    w: f32,
    h: f32,
) -> gpui::Div {
    let mut d = div()
        .absolute()
        .w(px(w))
        .h(px(h))
        .cursor(cursor)
        .on_mouse_down(
            MouseButton::Left,
            move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                window.start_window_resize(edge);
                cx.stop_propagation();
            },
        );
    if let Some(v) = top {
        d = d.top(px(v));
    }
    if let Some(v) = left {
        d = d.left(px(v));
    }
    if let Some(v) = right {
        d = d.right(px(v));
    }
    if let Some(v) = bottom {
        d = d.bottom(px(v));
    }
    d
}

#[derive(Clone, Copy)]
pub(super) enum TrafficKind {
    Close,
    Minimize,
    Zoom,
}

/// Custom traffic-light button (always visible, glyph on hover).
/// Clicks are handled directly: nested WindowControlAreas under the
/// titlebar Drag area didn't fire reliably.
pub(super) fn traffic_light(
    t: Theme,
    kind: TrafficKind,
    color: gpui::Hsla,
    glyph: &'static str,
    group: &'static str,
    ws: Entity<WorkspaceView>,
) -> gpui::Div {
    div()
        .w(px(12.0))
        .h(px(12.0))
        .rounded_full()
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .group(group)
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                match kind {
                    TrafficKind::Close => {
                        ws.update(cx, move |ws, cx| ws.request_quit(window, cx));
                    }
                    TrafficKind::Minimize => window.minimize_window(),
                    TrafficKind::Zoom => window.zoom_window(),
                }
                cx.stop_propagation();
            },
        )
        .child(
            div()
                .invisible()
                .group_hover(group, |s| s.visible())
                .text_size(px(9.0))
                .text_color(t.bg)
                .child(glyph),
        )
}

/// Linux headerbar window button (Adwaita-style: flat circular
/// button, symbolic icon drawn from divs so it does not depend on
/// font glyphs). Sits at the end (right in LTR) of the headerbar.
/// Which buttons appear is the caller's DE call: GNOME shows close
/// only (minimize/maximize are not headerbar buttons there); KDE
/// and other environments show minimize, zoom/restore, close.
/// Clicks are direct handlers, as with the macOS traffic lights.
pub(super) fn header_window_button(
    t: Theme,
    kind: TrafficKind,
    maximized: bool,
    group: &'static str,
    ws: Entity<WorkspaceView>,
) -> gpui::Div {
    let icon: gpui::Div = match kind {
        TrafficKind::Minimize => div()
            .w(px(12.0))
            .h(px(2.0))
            .rounded_full()
            .bg(t.muted)
            .group_hover(group, |s| s.bg(t.ink)),
        TrafficKind::Zoom if maximized => div()
            .relative()
            .w(px(12.0))
            .h(px(12.0))
            .child(
                div()
                    .absolute()
                    .top(px(0.0))
                    .right(px(0.0))
                    .w(px(8.0))
                    .h(px(8.0))
                    .border_1()
                    .border_color(t.muted)
                    .rounded(px(2.0))
                    .group_hover(group, |s| s.border_color(t.ink)),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(0.0))
                    .left(px(0.0))
                    .w(px(8.0))
                    .h(px(8.0))
                    .border_1()
                    .border_color(t.muted)
                    .rounded(px(2.0))
                    .group_hover(group, |s| s.border_color(t.ink)),
            ),
        TrafficKind::Zoom => div()
            .w(px(11.0))
            .h(px(11.0))
            .border_1()
            .border_color(t.muted)
            .rounded(px(2.0))
            .group_hover(group, |s| s.border_color(t.ink)),
        TrafficKind::Close => div()
            .text_size(px(16.0))
            .text_color(t.muted)
            .group_hover(group, |s| s.text_color(t.bg))
            .child("×"),
    };

    let button = div()
        .w(px(32.0))
        .h(px(32.0))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .group(group)
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                match kind {
                    TrafficKind::Close => {
                        ws.update(cx, move |ws, cx| ws.request_quit(window, cx));
                    }
                    TrafficKind::Minimize => window.minimize_window(),
                    TrafficKind::Zoom => window.zoom_window(),
                }
                cx.stop_propagation();
            },
        )
        .child(icon);
    // Adwaita: close is the only button that fills on hover.
    if matches!(kind, TrafficKind::Close) {
        button.hover(|s| s.bg(t.error))
    } else {
        button.hover(|s| s.bg(t.chip_bg))
    }
}

pub(super) fn sliders_icon(t: Theme) -> gpui::Div {
    fn rail(top: f32, knob_left: f32, t: Theme) -> gpui::Div {
        div()
            .absolute()
            .left(px(0.0))
            .top(px(top))
            .w(px(16.0))
            .h(px(1.5))
            .rounded_full()
            .bg(t.muted)
            .child(
                div()
                    .absolute()
                    .left(px(knob_left))
                    .top(px(-1.0))
                    .w(px(3.5))
                    .h(px(3.5))
                    .rounded_full()
                    .bg(t.sidebar_bg)
                    .border_1()
                    .border_color(t.muted),
            )
    }
    div()
        .relative()
        .w(px(16.0))
        .h(px(12.0))
        .child(rail(1.0, 3.0, t))
        .child(rail(5.25, 10.0, t))
        .child(rail(9.5, 6.0, t))
}

/// Small floppy-disk save icon drawn from boxes (no emoji/font glyph).
pub(super) fn save_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(12.0))
        .h(px(12.0))
        .border_1()
        .border_color(t.muted)
        .rounded(px(1.5))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .right(px(1.5))
                .w(px(5.0))
                .h(px(4.0))
                .bg(t.muted),
        )
        .child(
            div()
                .absolute()
                .bottom(px(1.0))
                .left(px(2.5))
                .w(px(5.0))
                .h(px(5.0))
                .border_1()
                .border_color(t.muted),
        )
}

/// Pushpin icon (head + stem); filled in accent when `filled`.
pub(super) fn pin_icon(t: Theme, filled: bool) -> gpui::Div {
    let color = if filled { t.accent } else { t.muted };
    let mut head = div()
        .absolute()
        .top(px(0.0))
        .left(px(2.5))
        .w(px(7.0))
        .h(px(7.0))
        .rounded_full()
        .border_1()
        .border_color(color);
    if filled {
        head = head.bg(t.accent);
    }
    div().relative().w(px(12.0)).h(px(12.0)).child(head).child(
        div()
            .absolute()
            .top(px(6.0))
            .left(px(5.5))
            .w(px(1.5))
            .h(px(6.0))
            .bg(color),
    )
}

/// Stacked-rectangles icon for Buffers.
pub(super) fn buffers_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(13.0))
        .h(px(13.0))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .w(px(9.0))
                .h(px(9.0))
                .border_1()
                .border_color(t.muted)
                .rounded(px(1.0)),
        )
        .child(
            div()
                .absolute()
                .bottom(px(0.0))
                .left(px(0.0))
                .w(px(9.0))
                .h(px(9.0))
                .border_1()
                .border_color(t.muted)
                .rounded(px(1.0))
                .bg(t.sidebar_bg),
        )
}

/// Tag icon (body + hole).
pub(super) fn tag_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(13.0))
        .h(px(12.0))
        .child(
            div()
                .absolute()
                .left(px(1.0))
                .top(px(2.0))
                .w(px(10.0))
                .h(px(7.0))
                .border_1()
                .border_color(t.muted)
                .rounded(px(1.0)),
        )
        .child(
            div()
                .absolute()
                .right(px(2.0))
                .top(px(4.0))
                .w(px(3.0))
                .h(px(3.0))
                .rounded_full()
                .border_1()
                .border_color(t.muted),
        )
}

/// Small clock face (Recent header in muted, a running clock
/// in the accent).
pub(super) fn clock_icon(col: gpui::Hsla) -> gpui::Div {
    div()
        .relative()
        .w(px(12.0))
        .h(px(12.0))
        .rounded_full()
        .border_1()
        .border_color(col)
        .child(
            div()
                .absolute()
                .left(px(5.5))
                .top(px(1.5))
                .w(px(1.0))
                .h(px(4.0))
                .bg(col),
        )
        .child(
            div()
                .absolute()
                .left(px(5.5))
                .top(px(5.0))
                .w(px(3.5))
                .h(px(1.0))
                .bg(col),
        )
}

/// Folder icon (tab + body).
pub(super) fn folder_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(14.0))
        .h(px(12.0))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .w(px(6.0))
                .h(px(4.0))
                .border_1()
                .border_color(t.muted)
                .border_b_0()
                .rounded_t(px(2.0)),
        )
        .child(
            div()
                .absolute()
                .bottom(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .h(px(8.0))
                .border_1()
                .border_color(t.muted)
                .rounded(px(1.5)),
        )
}

/// Document icon (page outline, folded corner, text lines).
pub(super) fn document_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(11.0))
        .h(px(13.0))
        .border_1()
        .border_color(t.muted)
        .rounded(px(1.5))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .w(px(4.0))
                .h(px(4.0))
                .border_l_1()
                .border_b_1()
                .border_color(t.muted),
        )
        .child(
            div()
                .absolute()
                .left(px(2.0))
                .top(px(5.0))
                .w(px(6.0))
                .h(px(1.0))
                .bg(t.faint),
        )
        .child(
            div()
                .absolute()
                .left(px(2.0))
                .top(px(8.0))
                .w(px(6.0))
                .h(px(1.0))
                .bg(t.faint),
        )
}

/// Jump-to-root icon for the Files nav row: an up arrow into a
/// top bar — the root of the tree, as opposed to `..` (one level
/// up). Deliberately just three open strokes at text-glyph weight,
/// so it sits quietly next to the plain `..` and `=` glyphs
/// instead of reading as a dense little drawing. 16px box.
pub(super) fn root_icon(t: Theme) -> gpui::Canvas<()> {
    let color = t.muted;
    gpui::canvas(
        |_bounds, _window, _cx| {},
        move |bounds, (), window, _cx| {
            let o = bounds.origin;
            let mut pb = gpui::PathBuilder::stroke(px(1.1));
            // Root bar at the top.
            pb.move_to(gpui::point(o.x + px(3.0), o.y + px(2.5)));
            pb.line_to(gpui::point(o.x + px(13.0), o.y + px(2.5)));
            // Arrowhead pointing up at the bar.
            pb.move_to(gpui::point(o.x + px(4.0), o.y + px(9.0)));
            pb.line_to(gpui::point(o.x + px(8.0), o.y + px(4.5)));
            pb.line_to(gpui::point(o.x + px(12.0), o.y + px(9.0)));
            // Shaft.
            pb.move_to(gpui::point(o.x + px(8.0), o.y + px(4.5)));
            pb.line_to(gpui::point(o.x + px(8.0), o.y + px(14.0)));
            if let Ok(path) = pb.build() {
                let _ = window.paint_path(path, color);
            }
        },
    )
    .w(px(16.0))
    .h(px(16.0))
}

pub(super) fn section_header<F>(
    label: &str,
    expanded: bool,
    t: Theme,
    id: &str,
    icon: gpui::Div,
    menu_open: bool,
    on_click: F,
) -> gpui::Stateful<gpui::Div>
where
    F: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
{
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(space(1.0)))
        .px(px(space(2.0)))
        .py(px(space(1.5)))
        .rounded_sm()
        .cursor_pointer()
        // Stateful id: hover transitions notify + repaint at once.
        .id(id.to_string())
        .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
        .on_mouse_down(MouseButton::Left, on_click)
        .child(div().flex_none().flex().items_center().child(icon))
        .child(
            div()
                .text_color(t.faint)
                .text_size(px(11.0))
                .child(if expanded { "▾" } else { "▸" }.to_string()),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(t.muted)
                .child(label.to_string()),
        )
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Deferred stats/agenda/clock refreshes run here, once,
        // before anything that draws their values.
        self.flush_dirty(cx);
        self.main_window_handle = Some(window.window_handle());
        let t = self.theme;
        // Title bar text: "<buffer name> — Org Paper" (middle-truncated
        // to the available width; the OS window title stays full).
        // The buffer's #+TITLE: wins when it has one; the file or
        // buffer name is the fallback.
        let buffer_name = {
            let ed = self.focused_editor();
            let b = &ed.read(cx).buffer;
            orgpaper_service::config::doc_title_from_text(&b.snapshot())
                .unwrap_or_else(|| b.display_name())
        };
        let window_title = format!("{buffer_name} — Org Paper");
        if window_title != self.last_window_title {
            window.set_window_title(&window_title);
            self.last_window_title = window_title.clone();
        }
        let viewport_w = f32::from(window.viewport_size().width);
        let title_max_chars = ((viewport_w - 2.0 * 150.0 - 32.0) / 7.5).clamp(24.0, 90.0) as usize;
        let drawn_title = crate::nav::middle_truncate_title(&buffer_name, title_max_chars);
        let viewport = window.viewport_size();
        let this = cx.entity();
        let traffic_ws = this.clone();

        // Headerbar leading/trailing boxes are platform-shaped:
        // macOS keeps the custom traffic lights at the start;
        // Linux follows the GNOME headerbar convention — empty start
        // box, centered (semibold) title, window controls at the end.
        // The leading box matches the trailing width so the title
        // stays truly centered on Linux.
        let on_linux = cfg!(target_os = "linux");
        // Window corner radius by Linux DE convention (GNOME 15px,
        // KDE 5px, others square), square when maximized/fullscreen.
        // Published to platform effects and to the minibuffer (the
        // bottom-most bar while open) every frame; the root, header
        // and echo/minibuffer backgrounds round with the same value
        // so no square bar pokes out of a rounded corner.
        let de = orgpaper_platform::desktop_environment();
        let maximized = window.is_maximized();
        // A maximized or fullscreen window cannot be resized, so
        // the resize strips below must not render either (they
        // would show resize cursors and start drags the WM
        // ignores).
        let window_fixed = maximized || window.is_fullscreen();
        let corner_radius = if on_linux {
            orgpaper_platform::window_corner_radius_px(de, window_fixed)
        } else {
            0.0
        };
        if on_linux {
            window.set_client_corner_radii(gpui::Corners::all(px(corner_radius)));
        }
        cx.set_global(crate::minibuffer::WindowCornerRadius(corner_radius));
        // Focus / Search / Undo-Redo live in the title bar. Their side
        // follows the OS window-control position: right on macOS,
        // left on Linux. Both header side boxes share one width so
        // the centered title stays centered. Undo swaps to Redo
        // while Shift is held (fixed box, no animation).
        let (can_undo, can_redo) = {
            let b = &self.focused_editor().read(cx).buffer;
            (b.can_undo(), b.can_redo())
        };
        let redo_preview = self.titlebar_shift;
        let undo_enabled = if redo_preview { can_redo } else { can_undo };
        let titlebar_actions = |ws_ent: Entity<WorkspaceView>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(space(1.0)))
                .child(titlebar_button(
                    t,
                    if self.focus_mode {
                        "Unfocus".into()
                    } else {
                        "Focus".into()
                    },
                    match self.keymap.profile() {
                        KeymapProfile::Emacs => "Toggle focus mode (C-c C-f)",
                        KeymapProfile::SystemMac => "Toggle focus mode",
                        KeymapProfile::SystemOther => "Toggle focus mode (F11)",
                    },
                    true,
                    None,
                    TitleAction::Focus,
                    ws_ent.clone(),
                ))
                .child(titlebar_button(
                    t,
                    "⌕".into(),
                    "Search entries",
                    true,
                    Some(28.0),
                    TitleAction::Search,
                    ws_ent.clone(),
                ))
                .child(titlebar_button(
                    t,
                    if redo_preview {
                        "↪".into()
                    } else {
                        "↩".into()
                    },
                    if redo_preview {
                        "Redo"
                    } else {
                        "Undo (hold Shift for Redo)"
                    },
                    undo_enabled,
                    Some(28.0),
                    TitleAction::UndoRedo,
                    ws_ent,
                ))
        };
        let header_leading: gpui::Div = if on_linux {
            div()
                .flex()
                .flex_row()
                .items_center()
                .pl(px(8.0))
                .w(px(150.0))
                .flex_none()
                .child(titlebar_actions(traffic_ws.clone()))
        } else {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .pl(px(16.0))
                .w(px(150.0))
                .flex_none()
                .child(traffic_light(
                    t,
                    TrafficKind::Close,
                    t.error,
                    "×",
                    "traffic-close",
                    traffic_ws.clone(),
                ))
                .child(traffic_light(
                    t,
                    TrafficKind::Minimize,
                    t.accent,
                    "−",
                    "traffic-min",
                    traffic_ws.clone(),
                ))
                .child(traffic_light(
                    t,
                    TrafficKind::Zoom,
                    t.todo_done,
                    "+",
                    "traffic-zoom",
                    traffic_ws.clone(),
                ))
        };
        let header_trailing: gpui::Div = if on_linux {
            // GNOME headerbars carry no minimize/maximize buttons
            // (close only, at the end); KDE and other environments
            // show all three. The fixed trailing box keeps the
            // centered title centered either way.
            let mut trailing = div()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(px(space(1.0)))
                .pr(px(space(2.0)))
                .w(px(150.0))
                .flex_none();
            if de != orgpaper_platform::DesktopEnvironment::Gnome {
                trailing = trailing
                    .child(header_window_button(
                        t,
                        TrafficKind::Minimize,
                        maximized,
                        "win-min",
                        traffic_ws.clone(),
                    ))
                    .child(header_window_button(
                        t,
                        TrafficKind::Zoom,
                        maximized,
                        "win-zoom",
                        traffic_ws.clone(),
                    ));
            }
            trailing.child(header_window_button(
                t,
                TrafficKind::Close,
                maximized,
                "win-close",
                traffic_ws.clone(),
            ))
        } else {
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .pr(px(8.0))
                .w(px(150.0))
                .flex_none()
                .child(titlebar_actions(traffic_ws.clone()))
        };

        // Edge strips (click to toggle the same panel). Only the
        // direction chevron shows at rest; the whole strip lights up
        // in the accent color on hover, so the affordance is
        // discoverable without chrome.
        let sidebar_strip = {
            let this2 = this.clone();
            let chevron = if self.sidebar_open { "‹" } else { "›" };
            div()
                .w(px(12.0))
                .h_full()
                .bg(t.sidebar_bg)
                .border_r_1()
                .border_color(t.border)
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .pb(px(space(3.0)))
                .cursor_ew_resize()
                .group("sidebar-strip")
                .id("sidebar-strip-tip")
                .tooltip(tip("Toggle sidebar — drag to resize", t))
                .hover(|s| s.bg(t.chip_bg).border_color(t.accent))
                .on_mouse_down(
                    MouseButton::Left,
                    move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        this2.update(cx, |ws, cx| {
                            ws.drag = Some(DragKind::Sidebar);
                            ws.drag_start = Some(ev.position);
                            ws.drag_moved = false;
                            cx.notify();
                        });
                    },
                )
                .child(
                    div()
                        .mt(px(2.0))
                        .text_size(px(11.0))
                        .text_color(t.faint)
                        .group_hover("sidebar-strip", |s| s.text_color(t.accent))
                        .child(chevron),
                )
        };
        let inspector_strip = {
            let this2 = this.clone();
            let chevron = if self.inspector_open { "›" } else { "‹" };
            div()
                .w(px(12.0))
                .h_full()
                .bg(t.panel_bg)
                .border_l_1()
                .border_color(t.border)
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .pb(px(space(3.0)))
                .cursor_ew_resize()
                .group("inspector-strip")
                .id("inspector-strip-tip")
                .tooltip(tip("Toggle inspector — drag to resize", t))
                .hover(|s| s.bg(t.chip_bg).border_color(t.accent))
                .on_mouse_down(
                    MouseButton::Left,
                    move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        this2.update(cx, |ws, cx| {
                            ws.drag = Some(DragKind::Inspector);
                            ws.drag_start = Some(ev.position);
                            ws.drag_moved = false;
                            cx.notify();
                        });
                    },
                )
                .child(
                    div()
                        .mt(px(2.0))
                        .text_size(px(11.0))
                        .text_color(t.faint)
                        .group_hover("inspector-strip", |s| s.text_color(t.accent))
                        .child(chevron),
                )
        };

        let mut main_col = div().flex().flex_col().flex_1().min_w(px(0.0)).relative();
        main_col = main_col.child(self.render_panes(cx));
        if self.agenda.open && !self.focus_mode {
            main_col = main_col.child(self.render_agenda(cx));
        } else if !self.focus_mode {
            // Closed-agenda strip at the bottom of the screen
            // area, like the closed sidebar/inspector edge strips:
            // click opens the panel, drag up opens and resizes.
            let this_strip = this.clone();
            main_col = main_col.child(
                div()
                    .h(px(12.0))
                    .flex_none()
                    .w_full()
                    .bg(t.panel_bg)
                    .border_t_1()
                    .border_color(t.border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .cursor_ns_resize()
                    .group("agenda-strip")
                    .id("agenda-closed-strip-tip")
                    .tooltip(tip("Open agenda — drag to resize", t))
                    .hover(|s| s.bg(t.selection))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this_strip.update(cx, |ws, cx| {
                                ws.drag = Some(DragKind::Agenda);
                                ws.drag_start = Some(ev.position);
                                ws.drag_moved = false;
                                cx.notify();
                            });
                        },
                    )
                    .child(
                        div()
                            .w(px(28.0))
                            .h(px(2.0))
                            .rounded_full()
                            .bg(t.faint)
                            .group_hover("agenda-strip", |s| s.bg(t.accent).w(px(48.0)).h(px(4.0))),
                    ),
            );
        }
        let mut middle = div().flex().flex_row().flex_1().min_h(px(0.0));
        if !self.focus_mode {
            if self.sidebar_open {
                middle = middle.child(self.render_sidebar(cx)).child(sidebar_strip);
            } else {
                middle = middle.child(sidebar_strip);
            }
        }
        middle = middle.child(main_col);
        if !self.focus_mode {
            if self.inspector_open {
                middle = middle
                    .child(inspector_strip)
                    .child(self.render_inspector(cx));
            } else {
                middle = middle.child(inspector_strip);
            }
        }

        let root = div()
            .flex()
            .flex_col()
            .size_full()
            .relative()
            .bg(t.bg)
            .rounded(px(corner_radius))
            .text_color(t.ink)
            .font_family(crate::theme::UI_FONT)
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .on_mouse_down(
                MouseButton::Left,
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this.update(cx, |ws, cx| {
                        ws.context_menu = None;
                        ws.editor_menu = None;
                        ws.agenda_menu = None;
                        ws.agenda_menu_submenu = None;
                        ws.close_context_popup(cx);
                        // A mouse press cancels a pending minibuffer
                        // C-x prefix (typing h afterwards inserts).
                        ws.minibuffer_ctrl_x_pending = false;
                        cx.notify();
                    });
                },
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .h(px(if on_linux { 44.0 } else { 38.0 }))
                    .bg(t.sidebar_bg)
                    .rounded_t(px(corner_radius))
                    .border_b_1()
                    .border_color(t.border)
                    .window_control_area(gpui::WindowControlArea::Drag)
                    .on_mouse_down(
                        MouseButton::Left,
                        |ev: &MouseDownEvent, window: &mut Window, _cx: &mut App| {
                            if ev.click_count >= 2 {
                                window.zoom_window();
                            } else if cfg!(target_os = "linux") {
                                // Linux/Wayland: GPUI Drag areas alone do
                                // not move the window — hand the gesture
                                // to the compositor. Interactive titlebar
                                // buttons stop propagation, so they never
                                // start a move.
                                window.start_window_move();
                            }
                        },
                    )
                    .child(header_leading)
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .justify_center()
                            .text_color(if on_linux { t.ink } else { t.muted })
                            .font_weight(if on_linux {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_size(px(13.0))
                            .child(drawn_title.clone()),
                    )
                    .child(header_trailing),
            )
            .child(middle)
            .child(self.render_context_menu(cx, viewport))
            .child(self.render_editor_menu(cx, viewport))
            .child(self.render_agenda_menu(cx, viewport))
            .child({
                let _ = window;
                self.render_modeline(cx)
            })
            .child(self.render_echo_area(cx))
            .child(self.minibuffer.clone())
            .child(self.render_which_key(cx))
            .child(self.render_agenda_dispatcher(cx))
            .child(self.render_confirm_help())
            .children(if cfg!(target_os = "linux") && !window_fixed {
                use gpui::CursorStyle as CS;
                use gpui::ResizeEdge as E;
                vec![
                    resize_strip(
                        E::Left,
                        CS::ResizeLeftRight,
                        Some(0.0),
                        Some(0.0),
                        None,
                        None,
                        6.0,
                        f32::from(viewport.height),
                    ),
                    resize_strip(
                        E::Right,
                        CS::ResizeLeftRight,
                        Some(0.0),
                        None,
                        Some(0.0),
                        None,
                        6.0,
                        f32::from(viewport.height),
                    ),
                    resize_strip(
                        E::Top,
                        CS::ResizeUpDown,
                        Some(0.0),
                        Some(0.0),
                        None,
                        None,
                        f32::from(viewport.width),
                        6.0,
                    ),
                    resize_strip(
                        E::Bottom,
                        CS::ResizeUpDown,
                        None,
                        Some(0.0),
                        None,
                        Some(0.0),
                        f32::from(viewport.width),
                        6.0,
                    ),
                    resize_strip(
                        E::TopLeft,
                        CS::ResizeUpLeftDownRight,
                        Some(0.0),
                        Some(0.0),
                        None,
                        None,
                        12.0,
                        12.0,
                    ),
                    resize_strip(
                        E::TopRight,
                        CS::ResizeUpRightDownLeft,
                        Some(0.0),
                        None,
                        Some(0.0),
                        None,
                        12.0,
                        12.0,
                    ),
                    resize_strip(
                        E::BottomLeft,
                        CS::ResizeUpRightDownLeft,
                        None,
                        Some(0.0),
                        None,
                        Some(0.0),
                        12.0,
                        12.0,
                    ),
                    resize_strip(
                        E::BottomRight,
                        CS::ResizeUpLeftDownRight,
                        None,
                        None,
                        Some(0.0),
                        Some(0.0),
                        12.0,
                        12.0,
                    ),
                ]
            } else {
                Vec::new()
            });

        root
    }
}
