//! Platform services: the only crate that knows which OS it runs on.
//!
//! GPUI handles windows/rendering/keys. Everything GPUI does not provide —
//! opening files externally, revealing them in the file manager, moving
//! them to trash, locating Hunspell dictionaries — is behind the
//! [`Platform`] trait, implemented in `darwin.rs` (macOS), `linux.rs`
//! (Wayland/X11 desktops) and `fallback.rs` (everything else, so the
//! workspace always builds).

use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
mod darwin;
#[allow(dead_code)] // constructed only on platforms without a v1 backend
mod fallback;
#[cfg(target_os = "linux")]
mod linux;

/// One entry of a native OS context menu (NSMenu on macOS).
/// `tag` is the caller-defined action id returned on selection;
/// `alternate` entries replace the previous entry when Shift is
/// held (AppKit alternate-item behavior).
#[derive(Debug, Clone)]
pub struct NativeMenuEntry {
    pub title: String,
    pub tag: i32,
    pub enabled: bool,
    pub separator: bool,
    pub alternate: bool,
    pub submenu: Option<Vec<NativeMenuEntry>>,
}

impl NativeMenuEntry {
    pub fn new(title: impl Into<String>, tag: i32) -> NativeMenuEntry {
        NativeMenuEntry {
            title: title.into(),
            tag,
            enabled: true,
            separator: false,
            alternate: false,
            submenu: None,
        }
    }

    pub fn separator() -> NativeMenuEntry {
        NativeMenuEntry {
            title: String::new(),
            tag: -1,
            enabled: false,
            separator: true,
            alternate: false,
            submenu: None,
        }
    }
}

/// Local UTC offset (seconds east of UTC) at a unix moment, via the
/// OS timezone database (DST included). Unix only; callers on other
/// platforms get 0 from the trait default.
#[cfg(unix)]
pub(crate) fn local_utc_offset_at(unix_secs: i64) -> i32 {
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let t = unix_secs as libc::time_t;
        if libc::localtime_r(&t, &mut tm).is_null() {
            0
        } else {
            tm.tm_gmtoff as i32
        }
    }
}

pub trait Platform: Send + Sync {
    /// Short OS name for diagnostics (`darwin`, `linux`, `other`).
    fn name(&self) -> &'static str;
    /// Local UTC offset in seconds at the given unix moment.
    fn local_utc_offset_seconds(&self, _unix_secs: i64) -> i32 {
        0
    }
    /// System locale id for display formatting (`en_US`, `uk_UA`, …):
    /// the `LC_TIME` category (date/time names and conventions),
    /// falling back through `LC_ALL`/`LANG` on Linux and to
    /// `AppleLocale` on macOS. `en_US` when nothing is set.
    fn locale_id(&self) -> String {
        default_locale_id()
    }
    /// Open a path or URL with the default application.
    fn open_external(&self, target: &Path) -> Result<(), String>;
    /// Open a URL string (http:, mailto:, …) via the OS handler.
    fn open_url(&self, url: &str) -> Result<(), String>;
    /// Reveal a path in the file manager, selecting it.
    fn reveal(&self, path: &Path) -> Result<(), String>;
    /// Move a path to the system trash (never delete outright).
    fn trash(&self, path: &Path) -> Result<(), String>;
    /// Directories scanned for Hunspell `.dic` files, in priority order.
    fn hunspell_dirs(&self) -> Vec<PathBuf>;
    /// Sign to apply to raw *precise* (trackpad) wheel deltas so that
    /// scrolling follows the platform's native direction convention.
    /// GPUI forwards macOS `scrollingDeltaY` verbatim, whose sign is
    /// inverted relative to the usual "positive delta = scroll down"
    /// convention when natural scrolling is enabled — hence the
    /// darwin override. Discrete wheel lines (mouse) are deliberately
    /// not signed: the mouse wheel keeps its traditional direction,
    /// opposite to the trackpad gesture, as on macOS itself.
    fn scroll_delta_sign(&self) -> f32 {
        1.0
    }

    /// Sign for discrete mouse-wheel deltas (`ScrollDelta::Lines`).
    /// GPUI's macOS backend delivers wheel lines positive-down
    /// (traditional direction), so macOS keeps `1.0` here and only
    /// the trackpad (`scroll_delta_sign`) follows the natural-scroll
    /// preference. GPUI's Linux backends forward Wayland/X11 axis
    /// values verbatim, whose sign for the same physical wheel
    /// rotation is opposite — Linux therefore negates, which makes
    /// the mouse wheel behave traditionally (no inversion) there.
    fn scroll_wheel_sign(&self) -> f32 {
        1.0
    }

    /// Show a native OS context menu at the current mouse location
    /// and block until a selection is made. Returns:
    /// - `None` — native menus unsupported on this platform
    ///   (caller falls back to a custom popup),
    /// - `Some(None)` — menu shown but dismissed without a choice,
    /// - `Some(Some(tag))` — the chosen entry's tag.
    /// Linux/Wayland: GPUI's AnchoredPopup (xdg-popup) is the native
    /// path and is attempted by the caller before this fallback.
    fn popup_menu(&self, _items: &[NativeMenuEntry]) -> Option<Option<i32>> {
        let _ = _items;
        None
    }

    /// Whether `popup_menu` shows a real native menu here.
    fn native_menu_supported(&self) -> bool {
        false
    }

    /// Register the `org-protocol:` URL scheme handler for this app
    /// (best effort; e.g. a Linux `.desktop` entry pointing back at
    /// the running binary). Default: unsupported here.
    fn register_org_protocol(&self, _exe: &Path) -> Result<(), String> {
        Ok(())
    }
}

/// Environment-based locale id: `LC_ALL` (the override everything)
/// wins over `LC_TIME`, which wins over `LANG`, per POSIX category
/// precedence. Empty/`C` values pass through for the caller to
/// interpret; nothing set reads as `en_US`.
pub fn default_locale_id() -> String {
    for var in ["LC_ALL", "LC_TIME", "LANG"] {
        if let Ok(value) = std::env::var(var) {
            let value = value.trim();
            if !value.is_empty() {
                return value.to_string();
            }
        }
    }
    "en_US".to_string()
}

/// Linux desktop-environment family, for window-chrome conventions
/// (headerbar window buttons, corner radius). Only GNOME and KDE
/// are distinguished today; everything else is `Other` (see
/// `DEFERRED.org` for the pending Cinnamon/Xfce/MATE/tiling presets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopEnvironment {
    Gnome,
    Kde,
    Other,
}

/// Detect the desktop environment from the session environment:
/// `XDG_CURRENT_DESKTOP`, then `XDG_SESSION_DESKTOP`, then
/// `DESKTOP_SESSION` (values there may be session names or paths).
pub fn desktop_environment() -> DesktopEnvironment {
    for var in [
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_DESKTOP",
        "DESKTOP_SESSION",
    ] {
        if let Ok(value) = std::env::var(var) {
            let de = parse_desktop_environment(&value);
            if de != DesktopEnvironment::Other {
                return de;
            }
        }
    }
    DesktopEnvironment::Other
}

/// Parse a desktop/session value: a `:`-separated list
/// (`ubuntu:GNOME`) or a single name/path token (`plasmawayland`,
/// `/usr/share/xsessions/gnome`). The first recognized token wins.
pub fn parse_desktop_environment(value: &str) -> DesktopEnvironment {
    for token in value.split(':') {
        let base = token.trim().rsplit('/').next().unwrap_or(token.trim());
        let lower = base.to_ascii_lowercase();
        if lower == "gnome" || lower.starts_with("gnome-") {
            return DesktopEnvironment::Gnome;
        }
        if lower == "kde" || lower.starts_with("kde-") || lower.starts_with("plasma") {
            return DesktopEnvironment::Kde;
        }
    }
    DesktopEnvironment::Other
}

/// Window corner radius (px, all four corners) by desktop
/// convention: GNOME ~15, KDE ~5, everything else square.
/// Maximized/fullscreen windows are always square.
pub fn window_corner_radius_px(de: DesktopEnvironment, maximized_or_fullscreen: bool) -> f32 {
    if maximized_or_fullscreen {
        return 0.0;
    }
    match de {
        DesktopEnvironment::Gnome => 15.0,
        DesktopEnvironment::Kde => 5.0,
        DesktopEnvironment::Other => 0.0,
    }
}

pub fn platform() -> Box<dyn Platform> {
    #[cfg(target_os = "macos")]
    {
        Box::new(darwin::DarwinPlatform)
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(linux::LinuxPlatform)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Box::new(fallback::FallbackPlatform)
    }
}

/// Move `path` into `trash_dir` (created as needed), uniquifying the name.
pub(crate) fn move_to_trash(path: &Path, trash_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(trash_dir)
        .map_err(|e| format!("cannot create trash dir {}: {e}", trash_dir.display()))?;
    let name = path
        .file_name()
        .ok_or_else(|| "path has no file name".to_string())?
        .to_string_lossy()
        .into_owned();
    let mut dest = trash_dir.join(&name);
    let mut n = 1;
    while dest.exists() {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| name.clone());
        let ext = path
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        dest = trash_dir.join(format!("{stem}.{n}{ext}"));
        n += 1;
    }
    std::fs::rename(path, &dest)
        .map_err(|e| format!("cannot move {} to trash: {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_desktop_environment_values() {
        use DesktopEnvironment::*;
        assert_eq!(parse_desktop_environment("GNOME"), Gnome);
        assert_eq!(parse_desktop_environment("ubuntu:GNOME"), Gnome);
        assert_eq!(parse_desktop_environment("KDE"), Kde);
        assert_eq!(parse_desktop_environment("plasmawayland"), Kde);
        assert_eq!(
            parse_desktop_environment("/usr/share/xsessions/gnome"),
            Gnome
        );
        assert_eq!(parse_desktop_environment("Xfce"), Other);
        assert_eq!(parse_desktop_environment("Hyprland"), Other);
        assert_eq!(parse_desktop_environment(""), Other);
    }

    #[test]
    fn corner_radius_by_de_and_maximized() {
        use DesktopEnvironment::*;
        assert_eq!(window_corner_radius_px(Gnome, false), 15.0);
        assert_eq!(window_corner_radius_px(Kde, false), 5.0);
        assert_eq!(window_corner_radius_px(Other, false), 0.0);
        assert_eq!(window_corner_radius_px(Gnome, true), 0.0);
        assert_eq!(window_corner_radius_px(Kde, true), 0.0);
    }
}
