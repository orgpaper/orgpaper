//! Linux platform services (Wayland or X11 desktops): `xdg-open` for
//! opening/revealing, XDG trash (via `gio trash` when available, else a
//! direct move into the Trash files directory).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{Platform, move_to_trash};

/// `<entry>/hunspell` for each entry of an `XDG_DATA_DIRS` value.
/// This is where distro/user-profile dictionary packages land on
/// non-FHS systems (NixOS: `/run/current-system/sw/share/hunspell`,
/// `~/.nix-profile/share/hunspell`, …) — the hard-coded FHS dirs
/// below do not exist there, which silently disabled spellcheck.
fn hunspell_dirs_from_data_dirs(data_dirs: Option<&OsStr>) -> Vec<PathBuf> {
    let Some(value) = data_dirs else {
        return Vec::new();
    };
    std::env::split_paths(value)
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.join("hunspell"))
        .collect()
}

pub struct LinuxPlatform;

fn run_xdg_open(target: &Path) -> Result<(), String> {
    let status = Command::new("xdg-open")
        .arg(target)
        .status()
        .map_err(|e| format!("failed to launch `xdg-open`: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "`xdg-open {}` exited with {status}",
            target.display()
        ))
    }
}

impl Platform for LinuxPlatform {
    fn name(&self) -> &'static str {
        "linux"
    }

    fn local_utc_offset_seconds(&self, unix_secs: i64) -> i32 {
        crate::local_utc_offset_at(unix_secs)
    }

    fn scroll_wheel_sign(&self) -> f32 {
        // GPUI Linux forwards wl_pointer/X11 axis values whose sign
        // is opposite to GPUI macOS for the same wheel rotation;
        // negating restores the traditional (non-inverted) mouse
        // wheel direction. Precise/trackpad deltas need no sign
        // flip on Linux (libinput values are already positive-down).
        -1.0
    }

    fn open_external(&self, target: &Path) -> Result<(), String> {
        run_xdg_open(target)
    }

    fn open_url(&self, url: &str) -> Result<(), String> {
        let status = Command::new("xdg-open")
            .arg(url)
            .status()
            .map_err(|e| format!("failed to launch `xdg-open`: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("`xdg-open {url}` exited with {status}"))
        }
    }

    fn reveal(&self, path: &Path) -> Result<(), String> {
        // `gio open --location` is not portable; opening the parent
        // directory is the available v1 behavior.
        match path.parent() {
            Some(parent) => run_xdg_open(parent),
            None => run_xdg_open(path),
        }
    }

    fn trash(&self, path: &Path) -> Result<(), String> {
        if let Ok(status) = Command::new("gio")
            .args(["trash", &path.display().to_string()])
            .status()
        {
            if status.success() {
                return Ok(());
            }
        }
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .ok_or("neither XDG_DATA_HOME nor HOME is set")?;
        move_to_trash(path, &data_home.join("Trash").join("files"))
    }

    fn register_org_protocol(&self, exe: &Path) -> Result<(), String> {
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .ok_or("neither XDG_DATA_HOME nor HOME is set")?;
        let dir = data_home.join("applications");
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=Org Paper (org-protocol)\nExec={} %u\nMimeType=x-scheme-handler/org-protocol;\nNoDisplay=true\n",
            exe.display()
        );
        std::fs::write(dir.join("orgpaper-org-protocol.desktop"), content)
            .map_err(|e| format!("cannot write org-protocol desktop entry: {e}"))
    }

    fn hunspell_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = vec![
            PathBuf::from("/usr/share/hunspell"),
            PathBuf::from("/usr/share/myspell/dicts"),
            PathBuf::from("/usr/local/share/hunspell"),
            PathBuf::from("/opt/homebrew/share/hunspell"),
        ];
        dirs.extend(hunspell_dirs_from_data_dirs(
            std::env::var_os("XDG_DATA_DIRS").as_deref(),
        ));
        // NixOS system profile even when XDG_DATA_DIRS is unset/minimal.
        dirs.push(PathBuf::from("/run/current-system/sw/share/hunspell"));
        // Per-user installs (nix profile, local/share).
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            dirs.push(home.join(".nix-profile/share/hunspell"));
            let data_home = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".local/share"));
            dirs.push(data_home.join("hunspell"));
            dirs.push(home.join(".local/share/hunspell"));
        }
        dirs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_data_dirs_become_hunspell_dirs() {
        let dirs = hunspell_dirs_from_data_dirs(Some(OsStr::new(
            "/run/current-system/sw/share:/home/x/.nix-profile/share:",
        )));
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/run/current-system/sw/share/hunspell"),
                PathBuf::from("/home/x/.nix-profile/share/hunspell"),
            ]
        );
        assert!(hunspell_dirs_from_data_dirs(None).is_empty());
        assert!(hunspell_dirs_from_data_dirs(Some(OsStr::new(""))).is_empty());
    }
}
