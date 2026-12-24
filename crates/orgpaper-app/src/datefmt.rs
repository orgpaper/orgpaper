//! Display date formatting under the system locale.
//!
//! The app UI is English, and Org source timestamps stay ISO with
//! English weekday abbreviations (that is the file format). What
//! follows the machine locale is only the field order the reader
//! expects: American month-first (`Dec 20` / `December 20, 2026`)
//! where the locale writes month-first, day-first elsewhere
//! (`20 Dec` / `20 December 2026`). Month and weekday names stay
//! English in both.

use orgpaper_core::date::{Date, month_short};

const MONTH_LONG: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A parsed system locale id (`en_US`, `de_DE.UTF-8`, …) reduced to
/// the one thing display needs: whether the month comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateLocale {
    month_first: bool,
}

impl DateLocale {
    /// The `en_US` default: American month-first order (the format
    /// chips used before locales were honored).
    pub const EN_US: DateLocale = DateLocale { month_first: true };

    /// Parse a locale id as reported by the platform (`LC_TIME` /
    /// `LANG` on Linux, `AppleLocale` on macOS). `C`/`POSIX` and
    /// anything unparsable read as `en_US`.
    pub fn from_id(id: &str) -> DateLocale {
        let base = id
            .trim()
            .split(['.', '@'])
            .next()
            .unwrap_or_default()
            .replace('-', "_");
        let mut parts = base.split('_');
        let lang = parts.next().unwrap_or_default().to_ascii_lowercase();
        let region = parts.next().unwrap_or_default().to_ascii_uppercase();
        if lang.is_empty() || lang == "c" || lang == "posix" {
            return DateLocale::EN_US;
        }
        // Month-first writing is the American convention (plus a
        // few US territories and the Philippines); every other
        // region writes the day first.
        const MONTH_FIRST_REGIONS: [&str; 8] = ["US", "PH", "GU", "AS", "VI", "MP", "UM", "PR"];
        let month_first = if region.is_empty() {
            // A bare `en` reads as en_US; other bare languages
            // write the day first.
            lang == "en"
        } else {
            MONTH_FIRST_REGIONS.contains(&region.as_str())
        };
        DateLocale { month_first }
    }

    /// Chip date without a year: `Dec 20`, `20 Dec`.
    pub fn chip_date(&self, d: Date) -> String {
        if self.month_first {
            format!("{} {}", month_short(d.month), d.day)
        } else {
            format!("{} {}", d.day, month_short(d.month))
        }
    }

    /// Agenda long date: `December 15, 2026`, `15 December 2026`.
    pub fn long_date(&self, d: Date) -> String {
        let month = MONTH_LONG[(d.month.clamp(1, 12) - 1) as usize];
        if self.month_first {
            format!("{month} {}, {}", d.day, d.year)
        } else {
            format!("{} {month} {}", d.day, d.year)
        }
    }
}

/// English weekday abbreviation (Org file format stays English
/// regardless of the display locale).
pub fn weekday_abbr(d: Date) -> &'static str {
    match d.weekday() {
        orgpaper_core::date::Weekday::Mon => "Mon",
        orgpaper_core::date::Weekday::Tue => "Tue",
        orgpaper_core::date::Weekday::Wed => "Wed",
        orgpaper_core::date::Weekday::Thu => "Thu",
        orgpaper_core::date::Weekday::Fri => "Fri",
        orgpaper_core::date::Weekday::Sat => "Sat",
        orgpaper_core::date::Weekday::Sun => "Sun",
    }
}

/// One timestamp chip: `<2026-12-23 Wed>`.
pub fn timestamp_chip(d: Date) -> String {
    format!(
        "<{:04}-{:02}-{:02} {}>",
        d.year,
        d.month,
        d.day,
        weekday_abbr(d)
    )
}

/// Result of parsing a date answer typed at a planning prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateInput {
    Date(Date),
    Clear,
    Invalid,
}

/// Parse a planning-prompt answer: empty clears, `today` /
/// `tomorrow`, `+Nw` / `+Nd` relative to `today`, or an ISO date.
pub fn parse_date_input(s: &str, today: Date) -> DateInput {
    let t = s.trim();
    if t.is_empty() {
        return DateInput::Clear;
    }
    match t {
        "today" => return DateInput::Date(today),
        "tomorrow" => return DateInput::Date(today.add_days(1)),
        _ => {}
    }
    if let Some(rest) = t.strip_prefix('+') {
        if let Some(n) = rest.strip_suffix('w').and_then(|n| n.parse::<i64>().ok()) {
            return DateInput::Date(today.add_days(n * 7));
        }
        if let Some(n) = rest.strip_suffix('d').and_then(|n| n.parse::<i64>().ok()) {
            return DateInput::Date(today.add_days(n));
        }
    }
    match Date::parse(t) {
        Some(d) => DateInput::Date(d),
        None => DateInput::Invalid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u8, day: u8) -> Date {
        Date::new(y, m, day).unwrap()
    }

    #[test]
    fn locale_id_parsing_and_order() {
        // American: month first.
        let us = DateLocale::from_id("en_US.UTF-8");
        assert!(us.month_first);
        assert_eq!(us.chip_date(d(2026, 12, 20)), "Dec 20");
        assert_eq!(us.long_date(d(2026, 12, 15)), "December 15, 2026");
        // European locales (any language): day first, English names.
        for id in ["en_GB", "uk_UA.UTF-8", "de_DE@euro", "fr-FR"] {
            let loc = DateLocale::from_id(id);
            assert!(!loc.month_first, "{id}");
            assert_eq!(loc.chip_date(d(2026, 12, 20)), "20 Dec", "{id}");
            assert_eq!(loc.long_date(d(2026, 12, 15)), "15 December 2026", "{id}");
        }
        // C locale and junk read as en_US.
        assert_eq!(DateLocale::from_id("C"), DateLocale::EN_US);
        assert_eq!(DateLocale::from_id(""), DateLocale::EN_US);
        assert_eq!(DateLocale::from_id("POSIX"), DateLocale::EN_US);
        assert_eq!(DateLocale::from_id("en"), DateLocale::EN_US);
    }

    #[test]
    fn parse_date_input_forms() {
        let today = d(2026, 12, 23);
        assert_eq!(parse_date_input("", today), DateInput::Clear);
        assert_eq!(parse_date_input("  ", today), DateInput::Clear);
        assert_eq!(parse_date_input("today", today), DateInput::Date(today));
        assert_eq!(
            parse_date_input("tomorrow", today),
            DateInput::Date(d(2026, 12, 24))
        );
        assert_eq!(
            parse_date_input("+1w", today),
            DateInput::Date(d(2026, 12, 30))
        );
        assert_eq!(
            parse_date_input("+3d", today),
            DateInput::Date(d(2026, 12, 26))
        );
        assert_eq!(
            parse_date_input("2026-12-16", today),
            DateInput::Date(d(2026, 12, 16))
        );
        assert_eq!(parse_date_input("next friday", today), DateInput::Invalid);
        assert_eq!(timestamp_chip(today), "<2026-12-23 Wed>");
    }
}
