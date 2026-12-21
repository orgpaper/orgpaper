//! Crash reporting: a panic hook that writes a report (payload,
//! location, backtrace) to its own file `crash-<local date and time>.log`
//! in the app data dir before the default hook prints to stderr. One
//! file per panic, so reports never interleave or bury each other in a
//! growing append log. The file is the diagnostic when a panic's cause
//! is not obvious from the terminal output alone — e.g. a GPUI
//! `debug_assert` deep in text shaping.
//!
//! Install via [`install`] as the first statement of `main`.
//! Set `ORGPAPER_CRASH_TEST=1` to trigger a test panic.

use std::path::PathBuf;

/// `crash-2026-12-21_14-30-05.log` for the given instant in `tz`.
fn crash_file_name(ts: jiff::Timestamp, tz: &jiff::tz::TimeZone) -> String {
    let z = ts.to_zoned(tz.clone());
    format!(
        "crash-{:04}-{:02}-{:02}_{:02}-{:02}-{:02}.log",
        z.year(),
        z.month(),
        z.day(),
        z.hour(),
        z.minute(),
        z.second()
    )
}

/// `data_dir()/orgpaper/crash-<local date and time>.log` for `ts`.
/// `None` when there is no data dir — the report then only goes to
/// stderr via the previous hook.
pub fn crash_log_path(ts: jiff::Timestamp) -> Option<PathBuf> {
    dirs::data_dir().map(|d| {
        d.join("orgpaper")
            .join(crash_file_name(ts, &jiff::tz::TimeZone::system()))
    })
}

fn format_report(
    payload: &str,
    location: Option<String>,
    thread: &str,
    unix_secs: u64,
    backtrace: &str,
) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "=== orgpaper crash unix={unix_secs} thread={thread:?} ===\n"
    ));
    s.push_str(&format!("payload: {payload}\n"));
    match &location {
        Some(loc) => s.push_str(&format!("location: {loc}\n")),
        None => s.push_str("location: (unknown)\n"),
    }
    s.push_str("backtrace:\n");
    s.push_str(backtrace);
    if !backtrace.ends_with('\n') {
        s.push('\n');
    }
    s
}

fn payload_of(info: &std::panic::PanicHookInfo<'_>) -> String {
    if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic payload".to_string()
    }
}

/// Write one report to its own crash file (best effort: any IO error
/// is ignored — the default hook still reports on stderr). Returns the
/// path written, for the stderr note.
fn write_report(report: &str, ts: jiff::Timestamp) -> Option<PathBuf> {
    let path = crash_log_path(ts)?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::write(&path, report) {
        Ok(()) => Some(path),
        Err(_) => None,
    }
}

/// Install the crash hook. Must run before anything that can panic
/// in interesting ways (service init, GPUI startup).
pub fn install() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("<unnamed>").to_string();
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        let ts = jiff::Timestamp::now();
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let report = format_report(
            &payload_of(info),
            location,
            &thread_name,
            ts.as_second().max(0) as u64,
            &backtrace,
        );
        if let Some(path) = write_report(&report, ts) {
            eprintln!("orgpaper: crash report written to {}", path.display());
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_name_shape() {
        // 1_700_000_000 = 2023-11-14T22:13:20Z.
        let ts = jiff::Timestamp::from_second(1_700_000_000).unwrap();
        assert_eq!(
            crash_file_name(ts, &jiff::tz::TimeZone::UTC),
            "crash-2023-11-14_22-13-20.log"
        );
        let epoch = jiff::Timestamp::from_second(0).unwrap();
        assert_eq!(
            crash_file_name(epoch, &jiff::tz::TimeZone::UTC),
            "crash-1970-01-01_00-00-00.log"
        );
    }

    #[test]
    fn format_report_shape() {
        let r = format_report(
            "text argument should not contain newlines",
            Some("gpui/text_system.rs:791:9".into()),
            "main",
            1_700_000_000,
            "   0: orgpaper::crash::install\n",
        );
        assert!(r.contains("unix=1700000000"), "{r}");
        assert!(r.contains("thread=\"main\""), "{r}");
        assert!(
            r.contains("payload: text argument should not contain newlines"),
            "{r}"
        );
        assert!(r.contains("location: gpui/text_system.rs:791:9"), "{r}");
        assert!(
            r.contains("backtrace:\n   0: orgpaper::crash::install\n"),
            "{r}"
        );
        assert!(r.ends_with('\n'));
        // Unknown location and backtrace without trailing newline.
        let r2 = format_report("boom", None, "worker", 0, "frame0");
        assert!(r2.contains("location: (unknown)"), "{r2}");
        assert!(r2.ends_with("frame0\n"), "{r2}");
    }
}
