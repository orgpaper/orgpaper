//! Overlay vertical scrollbar (GNOME/macOS style): a thin thumb painted
//! over the content at the right edge, shown while scrolling or while the
//! pointer moves over the surface, then fading away. No track, no arrows,
//! no layout space reserved.
//!
//! The geometry is shared by every scroll surface:
//! - divs on a gpui [`ScrollHandle`] (agenda, menus),
//! - buffer panes (custom element with its own `scroll_y`),
//! - the minibuffer candidate list (a virtual 8-row window).
//!
//! Visibility is a small poke/fade state machine ([`ScrollbarVis`]); the
//! fade repaint ticks are spawned per surface via [`schedule_fade`].

use std::time::{Duration, Instant};

use gpui::{Context, CursorStyle, Hsla, ParentElement, ScrollHandle, Styled, WeakEntity, div, px};

/// Painted thumb width. Kept hairline-thin: the thumb shows on any
/// pointer movement, so it must read as a quiet edge mark, not a bar.
pub const THUMB_W: f32 = 4.0;
/// Width of the grabbable segment (the thumb itself plus a little slack).
pub const HIT_W: f32 = 12.0;
/// Distance from the surface's right edge to the thumb.
pub const EDGE_INSET: f32 = 3.0;
/// Smallest thumb length in px, however far the content overflows.
pub const MIN_THUMB: f32 = 28.0;
/// How long the thumb stays fully visible after the last poke.
pub const SHOW_MS: u64 = 900;
/// Duration of the fade-out once the show window lapses.
pub const FADE_MS: u64 = 300;

/// Thumb `(top, len)` inside a track of `viewport` px for `content` px of
/// content scrolled by `scroll`. `None` when everything fits.
pub fn thumb_geometry(
    viewport: f32,
    content: f32,
    scroll: f32,
    min_len: f32,
) -> Option<(f32, f32)> {
    if viewport <= 0.0 || content <= viewport {
        return None;
    }
    let len = (viewport * viewport / content).clamp(min_len.min(viewport), viewport);
    let max_scroll = content - viewport;
    let frac = if max_scroll > 0.0 {
        (scroll / max_scroll).clamp(0.0, 1.0)
    } else {
        0.0
    };
    Some((frac * (viewport - len), len))
}

/// Inverse of [`thumb_geometry`]: the scroll offset for a thumb at `top`.
pub fn scroll_from_thumb_top(top: f32, viewport: f32, content: f32, min_len: f32) -> f32 {
    if viewport <= 0.0 || content <= viewport {
        return 0.0;
    }
    let len = (viewport * viewport / content).clamp(min_len.min(viewport), viewport);
    let range = viewport - len;
    if range <= 0.0 {
        return 0.0;
    }
    (top / range).clamp(0.0, 1.0) * (content - viewport)
}

/// Thumb geometry read off a gpui [`ScrollHandle`] (values are from the
/// previous frame's prepaint, which is all a render can know).
pub struct HandleGeo {
    pub top: f32,
    pub len: f32,
    pub viewport: f32,
    /// Window-space y of the track's top edge.
    pub track_top: f32,
}

pub fn from_handle(handle: &ScrollHandle) -> Option<HandleGeo> {
    let bounds = handle.bounds();
    let viewport = f32::from(bounds.size.height);
    if viewport <= 0.0 {
        return None;
    }
    let content = viewport + f32::from(handle.max_offset().y);
    let scroll = -f32::from(handle.offset().y);
    let (top, len) = thumb_geometry(viewport, content, scroll, MIN_THUMB)?;
    Some(HandleGeo {
        top,
        len,
        viewport,
        track_top: f32::from(bounds.origin.y),
    })
}

/// Scroll offset (positive, content scrolled down) that puts the thumb
/// under a pointer at `pointer_y`, grabbed `grab_dy` px below its top.
pub fn drag_to_scroll(handle: &ScrollHandle, pointer_y: f32, grab_dy: f32) -> f32 {
    let Some(geo) = from_handle(handle) else {
        return 0.0;
    };
    let content = geo.viewport + f32::from(handle.max_offset().y);
    let new_top =
        (pointer_y - geo.track_top - grab_dy).clamp(0.0, (geo.viewport - geo.len).max(0.0));
    scroll_from_thumb_top(new_top, geo.viewport, content, MIN_THUMB)
}

/// Auto-hide state for one surface's thumb.
#[derive(Clone, Copy, Default)]
pub struct ScrollbarVis {
    last_poke: Option<Instant>,
    /// A fade-tick task is running for this surface.
    scheduled: bool,
    /// Thumb is being dragged: pinned visible regardless of the timer.
    dragging: bool,
}

impl ScrollbarVis {
    /// Mark activity now. Returns `true` when the caller should spawn the
    /// fade-tick task ([`schedule_fade`]) — i.e. none is running yet.
    pub fn poke(&mut self) -> bool {
        self.last_poke = Some(Instant::now());
        if self.scheduled {
            false
        } else {
            self.scheduled = true;
            true
        }
    }

    pub fn set_dragging(&mut self, dragging: bool) {
        self.dragging = dragging;
    }

    /// Opacity factor in `0.0..=1.0`: full while dragging or within the
    /// show window after the last poke, then a linear fade to zero.
    pub fn alpha(&self, now: Instant) -> f32 {
        if self.dragging {
            return 1.0;
        }
        let Some(last) = self.last_poke else {
            return 0.0;
        };
        let elapsed = now.duration_since(last);
        let show = Duration::from_millis(SHOW_MS);
        let fade = Duration::from_secs_f64(FADE_MS as f64 / 1000.0);
        if elapsed <= show {
            1.0
        } else if elapsed >= show + fade {
            0.0
        } else {
            1.0 - elapsed.saturating_sub(show).as_secs_f32() / fade.as_secs_f32()
        }
    }

    pub fn is_visible(&self, now: Instant) -> bool {
        self.alpha(now) > 0.0
    }

    /// Thumb colour: the surface's quiet neutral (`faint`) at a low
    /// resting alpha while shown (it is up whenever the pointer moves,
    /// so it must stay quiet), stronger only while dragged.
    pub fn color(&self, base: Hsla, now: Instant) -> Hsla {
        let mut c = base;
        c.a = (if self.dragging { 0.7 } else { 0.38 }) * self.alpha(now);
        c
    }
}

/// Spawn the repaint loop that ticks `notify` while a thumb fades out.
/// `access` borrows the surface's [`ScrollbarVis`] field; the loop owns
/// the `scheduled` flag and clears it when the fade completes.
pub fn schedule_fade<V: 'static>(
    cx: &mut Context<V>,
    mut access: impl FnMut(&mut V) -> &mut ScrollbarVis + 'static,
) {
    cx.spawn(async move |this: WeakEntity<V>, cx: &mut gpui::AsyncApp| {
        // The first tick notifies unconditionally: a poke from a plain
        // mouse-move handler does not repaint by itself, so without it
        // the thumb would only appear once the fade (and its notifies)
        // starts — after it should already be gone.
        let mut first = true;
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(40))
                .await;
            let cont = this
                .update(cx, |view, cx| {
                    let vis = access(view);
                    let alpha = vis.alpha(Instant::now());
                    if alpha <= 0.0 {
                        vis.scheduled = false;
                        // Final repaint so the thumb actually disappears
                        // instead of freezing at its last faded alpha.
                        cx.notify();
                        false
                    } else {
                        if first || alpha < 1.0 {
                            cx.notify();
                            first = false;
                        }
                        true
                    }
                })
                .unwrap_or(false);
            if !cont {
                break;
            }
        }
    })
    .detach();
}

/// The grabbable thumb segment: a `HIT_W`-wide strip at the surface's
/// right edge holding the visible pill. Absolute-positioned; the caller
/// adds its own `on_mouse_down` drag-start handler.
pub fn thumb_segment(top: f32, len: f32, color: Hsla) -> gpui::Div {
    div()
        .absolute()
        .right(px(0.0))
        .top(px(top))
        .w(px(HIT_W))
        .h(px(len))
        .cursor(CursorStyle::Arrow)
        .child(
            div()
                .absolute()
                .cursor(CursorStyle::Arrow)
                .right(px(EDGE_INSET))
                .top(px(0.0))
                .w(px(THUMB_W))
                .h(px(len))
                .rounded_full()
                .bg(color),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_none_when_fits() {
        assert_eq!(thumb_geometry(100.0, 100.0, 0.0, MIN_THUMB), None);
        assert_eq!(thumb_geometry(100.0, 80.0, 0.0, MIN_THUMB), None);
        assert_eq!(thumb_geometry(0.0, 500.0, 0.0, MIN_THUMB), None);
    }

    #[test]
    fn geometry_top_middle_bottom() {
        // viewport 100, content 400: len = 100*100/400 = 25 -> clamped 28.
        let (top, len) = thumb_geometry(100.0, 400.0, 0.0, MIN_THUMB).unwrap();
        assert_eq!(top, 0.0);
        assert_eq!(len, 28.0);
        // Scrolled to the bottom: thumb bottom flush with the track bottom.
        let (top, len) = thumb_geometry(100.0, 400.0, 300.0, MIN_THUMB).unwrap();
        assert_eq!(top + len, 100.0);
        // Halfway.
        let (top, _) = thumb_geometry(100.0, 400.0, 150.0, MIN_THUMB).unwrap();
        assert_eq!(top, 36.0);
        // Beyond the end clamps.
        let (top, len) = thumb_geometry(100.0, 400.0, 9999.0, MIN_THUMB).unwrap();
        assert_eq!(top + len, 100.0);
        // Proportional without clamp: content 200 -> len 50.
        let (_, len) = thumb_geometry(100.0, 200.0, 0.0, 10.0).unwrap();
        assert_eq!(len, 50.0);
    }

    #[test]
    fn drag_mapping_roundtrip() {
        // scroll -> top -> scroll
        for scroll in [0.0, 37.5, 150.0, 300.0] {
            let (top, _) = thumb_geometry(100.0, 400.0, scroll, MIN_THUMB).unwrap();
            let back = scroll_from_thumb_top(top, 100.0, 400.0, MIN_THUMB);
            assert!((back - scroll).abs() < 0.01, "{scroll} -> {back}");
        }
        // Out-of-range tops clamp.
        assert_eq!(scroll_from_thumb_top(-50.0, 100.0, 400.0, MIN_THUMB), 0.0);
        assert_eq!(
            scroll_from_thumb_top(9999.0, 100.0, 400.0, MIN_THUMB),
            300.0
        );
        assert_eq!(scroll_from_thumb_top(10.0, 100.0, 90.0, MIN_THUMB), 0.0);
    }

    #[test]
    fn visibility_show_then_fade() {
        let t0 = Instant::now();
        let mut vis = ScrollbarVis::default();
        assert_eq!(vis.alpha(t0), 0.0);
        vis.last_poke = Some(t0);
        let show = Duration::from_millis(SHOW_MS);
        let fade = Duration::from_millis(FADE_MS);
        assert_eq!(vis.alpha(t0), 1.0);
        assert_eq!(vis.alpha(t0 + show), 1.0);
        let mid = vis.alpha(t0 + show + fade / 2);
        assert!((mid - 0.5).abs() < 0.05, "mid fade alpha {mid}");
        assert_eq!(vis.alpha(t0 + show + fade), 0.0);
        assert_eq!(vis.alpha(t0 + show + fade * 3), 0.0);
        // Dragging pins it visible.
        vis.dragging = true;
        assert_eq!(vis.alpha(t0 + show + fade * 3), 1.0);
    }

    #[test]
    fn poke_schedules_once() {
        let mut vis = ScrollbarVis::default();
        assert!(vis.poke());
        assert!(!vis.poke());
    }
}
