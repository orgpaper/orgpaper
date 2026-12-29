mod buffer;
mod crash;
mod datefmt;
mod decorations;
mod editor;
mod keymap;
mod minibuffer;
mod nav;
mod scrollbar;
mod syntax;
mod theme;
mod transclude;
mod undo;
mod workspace;

use std::sync::Arc;

use gpui::{App, AppContext, Bounds, WindowBounds, WindowOptions, px, size};
use orgpaper_service::OrgService;

use workspace::{QuitApp, WorkspaceView};

/// Embedded subsetted Iosevka faces (see scripts/subset-fonts.py
/// and crates/orgpaper-app/assets/fonts/LICENSE-OFL.txt). Their
/// families are renamed to the "OrgPaper Iosevka …" names the
/// theme uses, and they are registered on every platform and run,
/// so text rendering never depends on system-installed fonts.
/// Glyphs the subsets deliberately omit (emoji, CJK) fall back
/// to system fonts via the theme fallback chains.
const EMBEDDED_FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/OrgPaperIosevkaAile-Regular.ttf"),
    include_bytes!("../assets/fonts/OrgPaperIosevkaAile-Italic.ttf"),
    include_bytes!("../assets/fonts/OrgPaperIosevkaAile-Bold.ttf"),
    include_bytes!("../assets/fonts/OrgPaperIosevkaAile-BoldItalic.ttf"),
    include_bytes!("../assets/fonts/OrgPaperIosevkaAile-SemiBold.ttf"),
    include_bytes!("../assets/fonts/OrgPaperIosevkaTermCurly-Regular.ttf"),
    include_bytes!("../assets/fonts/OrgPaperIosevkaTermCurly-Italic.ttf"),
];

fn main() {
    // First thing: panics from here on also land in a crash-*.log file.
    crash::install();
    if std::env::var_os("ORGPAPER_CRASH_TEST").is_some() {
        panic!("orgpaper crash-test trigger (ORGPAPER_CRASH_TEST)");
    }
    // org-protocol: a second launch with an org-protocol: URL
    // forwards it to the running instance over its socket and exits.
    let protocol_url = std::env::args()
        .nth(1)
        .filter(|a| a.starts_with("org-protocol:"));
    if let Some(url) = &protocol_url {
        if OrgService::forward_to_running_instance(url) {
            return;
        }
    }
    let service = match OrgService::with_default_locations() {
        Ok(s) => Arc::new(s),
        Err(e) => {
            eprintln!("orgpaper: failed to initialize service: {e}");
            std::process::exit(1);
        }
    };
    let _ = service.start_watcher(300);
    service.start_protocol();
    if let Some(exe) = std::env::current_exe().ok() {
        let _ = service.register_org_protocol(&exe);
    }
    // A URL we launched with is queued for the workspace poll loop.
    if let Some(url) = protocol_url {
        service.queue_protocol_url(url);
    }

    gpui_platform::application().run(move |cx: &mut App| {
        // Register the embedded fonts before any window/text is
        // laid out. A failure only loses the exact metrics (the
        // theme fallback chains still resolve family names), so
        // log it instead of aborting startup.
        if let Err(err) = cx.text_system().add_fonts(
            EMBEDDED_FONTS
                .iter()
                .map(|bytes| std::borrow::Cow::Borrowed(*bytes))
                .collect(),
        ) {
            eprintln!("orgpaper: failed to register embedded fonts: {err}");
        }
        editor::bind_editor_keys(cx);
        minibuffer::bind_minibuffer_keys(cx);
        workspace::bind_app_keys(cx);
        cx.on_action(|_: &QuitApp, cx: &mut App| cx.quit());

        // Initial index scan on a background task.
        let svc_scan = service.clone();
        cx.background_spawn(async move {
            let _ = svc_scan.rescan_all();
        })
        .detach();

        // Restore the previous launch's window size (centered, as
        // before; only the size is remembered, never the position).
        // A size saved for a larger display is clamped to this one
        // by `Bounds::centered`. No saved state: the default size.
        let window_bounds = match service.window_state() {
            Some(state) => {
                let bounds = Bounds::centered(None, size(px(state.width), px(state.height)), cx);
                if state.maximized {
                    WindowBounds::Maximized(bounds)
                } else {
                    WindowBounds::Windowed(bounds)
                }
            }
            None => WindowBounds::Windowed(Bounds::centered(None, size(px(1440.0), px(900.0)), cx)),
        };
        let service2 = service.clone();
        // macOS: transparent titlebar, app-drawn traffic lights.
        // Linux: no titlebar option and client-side decorations forced —
        // the app draws a GNOME-style headerbar itself (centered title,
        // window controls at the end). Without forcing Client, GPUI
        // asks the compositor for server decorations: GNOME falls back
        // to client, but KDE would draw its own titlebar around ours.
        #[cfg(target_os = "macos")]
        let (titlebar, window_decorations) = (
            Some(gpui::TitlebarOptions {
                title: Some(gpui::SharedString::from("Org Paper")),
                appears_transparent: true,
                // Native buttons vanish on inactive windows with a
                // transparent titlebar; the app draws its own.
                traffic_light_position: Some(gpui::point(px(-100.0), px(-100.0))),
            }),
            None,
        );
        #[cfg(target_os = "linux")]
        let (titlebar, window_decorations) = (None, Some(gpui::WindowDecorations::Client));
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let (titlebar, window_decorations) = (
            Some(gpui::TitlebarOptions {
                title: Some(gpui::SharedString::from("Org Paper")),
                appears_transparent: true,
                traffic_light_position: Some(gpui::point(px(-100.0), px(-100.0))),
            }),
            None,
        );
        // Linux CSD corners are painted rounded by the app (see
        // WorkspaceView render); the surface must be transparent
        // outside the arcs or the corners stay square. Square
        // environments (and other OSes) keep the opaque default.
        #[cfg(target_os = "linux")]
        let window_background = if orgpaper_platform::window_corner_radius_px(
            orgpaper_platform::desktop_environment(),
            false,
        ) > 0.0
        {
            gpui::WindowBackgroundAppearance::Transparent
        } else {
            gpui::WindowBackgroundAppearance::Opaque
        };
        #[cfg(not(target_os = "linux"))]
        let window_background = gpui::WindowBackgroundAppearance::Opaque;
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(window_bounds),
                titlebar,
                window_decorations,
                window_background,
                ..Default::default()
            },
            move |window, cx| {
                // File-association / argv launch: `orgpaper <path>`
                // seeds the first buffer and the Files root.
                let initial = std::env::args().nth(1).map(std::path::PathBuf::from);
                let ws =
                    cx.new(|cx| WorkspaceView::new_with_initial(service2.clone(), initial, cx));
                WorkspaceView::install_interceptor(ws.downgrade(), cx);
                let dark = matches!(
                    window.appearance(),
                    gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
                );
                ws.update(cx, |ws, cx| {
                    ws.apply_system_appearance(dark, cx);
                    ws.wire_all_editors(cx);
                });
                ws
            },
        );
        // NOTE: dropping this Task would cancel window creation — GPUI
        // Task handles cancel on drop. Keep it alive in a spawn (same
        // pattern as GPUI's own input.rs example), then focus/activate.
        cx.spawn(async move |cx| match opening.await {
            Ok(window_handle) => {
                eprintln!("orgpaper: window opened");
                let _ = window_handle.update(cx, |view: &mut WorkspaceView, window, cx| {
                    // Remember resizes/maximizes for the next launch.
                    view.install_window_bounds_observer(window, cx);
                    view.focus_focused_editor(window, cx);
                    cx.activate(true);
                });
            }
            Err(e) => {
                eprintln!("orgpaper: failed to open window: {e:?}");
            }
        })
        .detach();
    });
}
