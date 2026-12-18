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

pub trait Platform: Send + Sync {
    /// Short OS name for diagnostics (`darwin`, `linux`, `other`).
    fn name(&self) -> &'static str;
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
