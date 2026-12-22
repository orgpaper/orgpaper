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

    fn local_utc_offset_seconds(&self, unix_secs: i64) -> i32 {
        crate::local_utc_offset_at(unix_secs)
    }

    fn locale_id(&self) -> String {
        // `AppleLocale` is the region-formatted locale id
        // (`en_US`, `uk_UA`); read it once, like the scroll
        // preference below. Environment overrides still win when
        // set explicitly (a GUI launch usually has none).
        static LOCALE: OnceLock<String> = OnceLock::new();
        LOCALE
            .get_or_init(|| {
                match Command::new("defaults")
                    .args(["read", "-g", "AppleLocale"])
                    .output()
                {
                    Ok(o) if o.status.success() => {
                        let v = String::from_utf8_lossy(&o.stdout).trim().to_string();
                        if v.is_empty() {
                            crate::default_locale_id()
                        } else {
                            v
                        }
                    }
                    _ => crate::default_locale_id(),
                }
            })
            .clone()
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
        let mut dirs = vec![
            PathBuf::from("/opt/homebrew/share/hunspell"),
            PathBuf::from("/usr/local/share/hunspell"),
            PathBuf::from("/opt/local/share/hunspell"), // MacPorts
            PathBuf::from("/usr/share/hunspell"),
            PathBuf::from("/usr/share/myspell/dicts"),
        ];
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            dirs.push(home.join(".nix-profile/share/hunspell"));
            let data_home = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".local/share"));
            dirs.push(data_home.join("hunspell"));
            dirs.push(home.join(".local/share/hunspell"));
        }
        if let Some(xdg) = std::env::var_os("XDG_DATA_DIRS") {
            for entry in std::env::split_paths(&xdg) {
                if !entry.as_os_str().is_empty() {
                    dirs.push(entry.join("hunspell"));
                }
            }
        }
        dirs
    }

    fn popup_menu(&self, items: &[super::NativeMenuEntry]) -> Option<Option<i32>> {
        Self::popup_menu_native(items)
    }

    fn native_menu_supported(&self) -> bool {
        true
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

thread_local! {
    static CHOSEN_TAG: std::cell::Cell<i32> = const { std::cell::Cell::new(-1) };
}

objc2::define_class!(
    #[unsafe(super = objc2_foundation::NSObject)]
    #[thread_kind = objc2::MainThreadOnly]
    #[name = "OrgPaperMenuTarget"]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(orgpaperMenuChosen:))]
        fn chosen(&self, sender: &objc2::runtime::AnyObject) {
            let tag: isize = unsafe { objc2::msg_send![sender, tag] };
            CHOSEN_TAG.with(|c| c.set(tag as i32));
        }
    }
);

impl DarwinPlatform {
    fn popup_menu_native(items: &[super::NativeMenuEntry]) -> Option<Option<i32>> {
        use objc2::{MainThreadMarker, MainThreadOnly};
        use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSMenu, NSMenuItem};
        use objc2_foundation::NSString;

        fn build(
            menu: &NSMenu,
            items: &[super::NativeMenuEntry],
            mtm: MainThreadMarker,
            target: &MenuTarget,
        ) {
            for e in items {
                if e.separator {
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    continue;
                }
                let title = NSString::from_str(&e.title);
                let empty = NSString::from_str("");
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &title,
                        Some(objc2::sel!(orgpaperMenuChosen:)),
                        &empty,
                    )
                };
                // SAFETY: target outlives menu tracking (local Retained).
                unsafe { item.setTarget(Some(target)) };
                item.setTag(e.tag as isize);
                item.setEnabled(e.enabled);
                if e.alternate {
                    item.setAlternate(true);
                    item.setKeyEquivalentModifierMask(NSEventModifierFlags::Shift);
                }
                if let Some(sub) = &e.submenu {
                    let subm = NSMenu::new(mtm);
                    build(&subm, sub, mtm, target);
                    item.setSubmenu(Some(&subm));
                }
                menu.addItem(&item);
            }
        }

        let mtm = MainThreadMarker::new()?;
        let menu = NSMenu::new(mtm);
        let target: objc2::rc::Retained<MenuTarget> = unsafe {
            let allocated = MenuTarget::alloc(mtm);
            objc2::msg_send![allocated, init]
        };
        build(&menu, items, mtm, &target);
        let loc = NSEvent::mouseLocation();
        CHOSEN_TAG.with(|c| c.set(-1));
        let shown = menu.popUpMenuPositioningItem_atLocation_inView(None, loc, None);
        if !shown {
            return Some(None);
        }
        let tag = CHOSEN_TAG.with(|c| c.get());
        if tag < 0 { Some(None) } else { Some(Some(tag)) }
    }
}
