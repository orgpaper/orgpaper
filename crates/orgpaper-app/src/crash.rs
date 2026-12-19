//! Crash reporting: a panic hook that appends a report (payload,
//! location, backtrace) to `crash.log` in the app data dir before
//! the default hook prints to stderr. The log is the diagnostic
//! when a panic's cause is not obvious from the terminal output
//! alone — e.g. a GPUI `debug_assert` deep in text shaping.
//!
//! Install via [`install`] as the first statement of `main`.
//! Set `ORGPAPER_CRASH_TEST=1` to trigger a test panic.

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// `data_dir()/orgpaper/crash.log` (with a cwd fallback).
pub fn crash_log_path() -> PathBuf {
    dirs::data_dir()
        .map(|d| d.join("orgpaper").join("crash.log"))
        .unwrap_or_else(|| PathBuf::from("orgpaper-crash.log"))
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

/// Append one report to the crash log (best effort: any IO error is
/// ignored — the default hook still reports on stderr).
fn append_report(report: &str) {
    let path = crash_log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.write_all(report.as_bytes());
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
        let unix_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let report = format_report(
            &payload_of(info),
            location,
            &thread_name,
            unix_secs,
            &backtrace,
        );
        append_report(&report);
        eprintln!(
            "orgpaper: crash report appended to {}",
            crash_log_path().display()
        );
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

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
