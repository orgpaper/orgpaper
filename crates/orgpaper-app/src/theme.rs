//! Design tokens: warm paper / graphite, sepia accent, quiet chrome.
//! 4px grid spacing is applied at call sites via `px()` multiples.

use gpui::{Font, FontFallbacks, FontFeatures, FontStyle, FontWeight, Hsla, SharedString, rgb};

pub const DOC_FONT: &str = "Iosevka Aile";
pub const UI_FONT: &str = "Iosevka Aile";
pub const MONO_FONT: &str = "Iosevka Term Curly";
pub const MONO_FONT_ALT: &str = "Iosevka Curly";

pub fn font(family: &str, weight: FontWeight) -> Font {
    Font {
        family: SharedString::from(family),
        weight,
        style: FontStyle::Normal,
        features: FontFeatures::default(),
        fallbacks: Some(FontFallbacks::from_fonts(vec![
            DOC_FONT.to_string(),
            "Iosevka".to_string(),
            "system-ui".to_string(),
        ])),
    }
}

pub fn mono_font(weight: FontWeight) -> Font {
    Font {
        family: SharedString::from(MONO_FONT),
        weight,
        style: FontStyle::Normal,
        features: FontFeatures::default(),
        fallbacks: Some(FontFallbacks::from_fonts(vec![
            MONO_FONT_ALT.to_string(),
            "Iosevka".to_string(),
            "monospace".to_string(),
        ])),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub bg: Hsla,
    pub sidebar_bg: Hsla,
    pub panel_bg: Hsla,
    pub ink: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,
    pub accent: Hsla,
    pub accent_contrast: Hsla,
    pub border: Hsla,
    pub selection: Hsla,
    pub chip_bg: Hsla,
    pub code_bg: Hsla,
    pub error: Hsla,
    pub tip: Hsla,
    pub todo_done: Hsla,
    pub todo_active: Hsla,
    pub table_alt: Hsla,
}

fn h(hex: u32) -> Hsla {
    rgb(hex).into()
}

impl Theme {
    pub fn paper() -> Theme {
        Theme {
            bg: h(0xf6f1e7),
            sidebar_bg: h(0xefe7d8),
            panel_bg: h(0xefe7d8),
            ink: h(0x2c2721),
            muted: h(0x6f6455),
            faint: h(0x9a8c76),
            accent: h(0x7a4a21),
            accent_contrast: h(0xf6f1e7),
            border: h(0xd8cbb2),
            selection: h(0xe3d3ae),
            chip_bg: h(0xe9dfc9),
            code_bg: h(0xeee4cd),
            error: h(0xa63d2a),
            tip: h(0x5a723f),
            todo_done: h(0x8a7a5f),
            todo_active: h(0x7a4a21),
            table_alt: h(0xf1e9d8),
        }
    }

    pub fn graphite() -> Theme {
        Theme {
            bg: h(0x211d19),
            sidebar_bg: h(0x29241e),
            panel_bg: h(0x29241e),
            ink: h(0xe8e0d0),
            muted: h(0xb0a48e),
            faint: h(0x7d7260),
            accent: h(0xd29a5b),
            accent_contrast: h(0x211d19),
            border: h(0x453b2e),
            selection: h(0x4d3f2a),
            chip_bg: h(0x3a332a),
            code_bg: h(0x2e2a24),
            error: h(0xd97a63),
            tip: h(0x9cbd7f),
            todo_done: h(0x8a7a63),
            todo_active: h(0xd29a5b),
            table_alt: h(0x272219),
        }
    }

    pub fn resolve(choice: orgpaper_service::ThemeChoice, system_dark: bool) -> Theme {
        match choice {
            orgpaper_service::ThemeChoice::Paper => Theme::paper(),
            orgpaper_service::ThemeChoice::Graphite => Theme::graphite(),
            orgpaper_service::ThemeChoice::System => {
                if system_dark {
                    Theme::graphite()
                } else {
                    Theme::paper()
                }
            }
        }
    }
}

/// Spacing scale (4px grid).
pub fn space(n: f32) -> f32 {
    n * 4.0
}
