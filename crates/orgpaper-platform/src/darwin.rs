//! macOS platform services via the standard `open` command and the
//! per-user Trash directory. No Objective-C bridging needed for v1.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use super::{Platform, move_to_trash};

pub struct DarwinPlatform;

fn run_open(args: &[&str]) -> Result<(), String> {
    let status = Command::new("open")
        .args(args)
        .status()
        .map_err(|e| format!("failed to launch `open`: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`open {}` exited with {status}", args.join(" ")))
    }
}

impl Platform for DarwinPlatform {
    fn name(&self) -> &'static str {
        "darwin"
    }

    fn open_external(&self, target: &Path) -> Result<(), String> {
        run_open(&[&target.display().to_string()])
    }

    fn open_url(&self, url: &str) -> Result<(), String> {
        run_open(&[url])
    }

    fn reveal(&self, path: &Path) -> Result<(), String> {
        run_open(&["-R", &path.display().to_string()])
    }

    fn trash(&self, path: &Path) -> Result<(), String> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or("HOME is not set")?;
        move_to_trash(path, &home.join(".Trash"))
    }

    fn hunspell_dirs(&self) -> Vec<PathBuf> {
        vec![
            PathBuf::from("/opt/homebrew/share/hunspell"),
            PathBuf::from("/usr/local/share/hunspell"),
            PathBuf::from("/usr/share/hunspell"),
            PathBuf::from("/usr/share/myspell/dicts"),
        ]
    }

    fn scroll_delta_sign(&self) -> f32 {
        // macOS natural scrolling (the default) inverts trackpad/wheel
        // deltas at the AppKit level, so raw `scrollingDeltaY` runs
        // opposite to GPUI's positive-down convention. Read the
        // user's preference once (`com.apple.swipescrolldirection`,
        // unset = natural on) and flip accordingly.
        static NATURAL: OnceLock<bool> = OnceLock::new();
        let natural = *NATURAL.get_or_init(|| {
            // Unset preference = macOS default (natural scrolling ON);
            // `defaults read` fails (exit 1, empty stdout) when unset,
            // which must NOT be read as "off" (that bug made the sign
            // silently +1 on stock machines).
            match Command::new("defaults")
                .args(["read", "-g", "com.apple.swipescrolldirection"])
                .output()
            {
                Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim() != "0",
                _ => true,
            }
        });
        if natural { -1.0 } else { 1.0 }
    }
}
