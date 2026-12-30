//! `OrgService`: the backend facade the GPUI app talks to. No GPUI types
//! here — the app wraps this in an entity and translates [`ServiceEvent`]s
//! into view notifications.
//!
//! Files on disk are the source of truth. The SQLite index is a cache;
//! the watcher revalidates by content hash (own writes update the index
//! first, so they never surface as external changes); writes are guarded
//! by expected-hash conflict checks (see `fsio`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use orgpaper_core::agenda::{AgendaItem, AgendaKind, AgendaView, agenda as core_agenda};
use orgpaper_core::capture::{CaptureCtx, CaptureTarget, expand as expand_capture, insert_capture};
use orgpaper_core::config::{CoreConfig, FutureRepeats};
use orgpaper_core::date::{Date, DateTime};
use orgpaper_core::link::{Resolution, classify_link_for};
use orgpaper_core::matcher::AgendaMatcher;
use orgpaper_core::model::{Entry, EntryRef, extract_entries, parse_entries};
use orgpaper_core::ops::{Edited, Now, OpError};
use orgpaper_core::spell::SpellChecker as _;

use crate::config::{AppConfig, Locations, load_config, path_is_org};
use crate::fsio::{self, WriteError};
use crate::index::Index;
use crate::spell::SpellService;
use crate::watcher::{WatcherHandle, spawn_watcher};

mod agenda;
mod capture;
mod files;
mod index;
mod ops;
mod platform;
mod spell;

/// Events the service reports to the app. `Created`/`Removed` are
/// filesystem facts (the Files tree is built from directory
/// listings, not the index, so they fire whether or not the path
/// was ever indexed); `ExternalChange` is an index fact (the file
/// was indexed, its hash changed, and the reindex succeeded).
/// Own writes never surface: the write updates the index hash
/// first. A `Rescanned` batch is emitted after any full rescan,
/// last in its batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceEvent {
    /// A path appeared on disk that the index did not know.
    Created(PathBuf),
    /// An indexed file changed on disk (reindexed already).
    ExternalChange(PathBuf),
    /// A path vanished from disk (removed from the index if present).
    Removed(PathBuf),
    /// Full index (re)scan finished; per-file events of the scan
    /// precede it in the same batch.
    Rescanned,
    /// A clock operation changed the running-clock set on this file.
    ClockChanged(PathBuf),
    /// An `org-protocol:` URL arrived (socket listener or launch
    /// argument). The only non-filesystem variant.
    ProtocolOpen(String),
}

/// Push bus for [`ServiceEvent`]s: subscribers receive batches in
/// emission order; with no subscriber, events accumulate in the
/// backlog and the next subscriber (or `poll_events`) drains it.
/// One batch is emitted under one lock, so a rescan batch stays
/// contiguous with its `Rescanned` last.
pub(crate) struct EventBus {
    senders: Vec<async_channel::Sender<ServiceEvent>>,
    backlog: std::collections::VecDeque<ServiceEvent>,
}

impl EventBus {
    fn emit(&mut self, events: &[ServiceEvent]) {
        if self.senders.is_empty() {
            self.backlog.extend(events.iter().cloned());
            return;
        }
        for ev in events {
            // Unbounded channel: try_send fails only when the
            // receiver is gone; prune dead subscribers.
            self.senders.retain(|s| s.try_send(ev.clone()).is_ok());
        }
    }
}

pub(crate) fn bus_emit(bus: &Arc<Mutex<EventBus>>, events: &[ServiceEvent]) {
    if let Ok(mut bus) = bus.lock() {
        bus.emit(events);
    }
}

#[derive(Debug, Clone)]
pub struct AgendaHit {
    pub entry_ref: EntryRef,
    pub title: String,
    pub todo: Option<String>,
    pub is_done: bool,
    pub priority_cookie: Option<String>,
    pub kind: AgendaKind,
    pub date: Date,
    /// `:CATEGORY:` property, else file `#+CATEGORY:`, else file stem.
    pub category: String,
    /// Own + inherited + file tags (for the right-aligned tag column).
    pub tags: Vec<String>,
    /// `HH:MM` or `HH:MM-HH:MM` of the driving timestamp, if timed.
    pub time_label: Option<String>,
    /// Agenda line label: "Scheduled:", "Deadline:", "In 2 d.:",
    /// "Sched.:" (overdue), "Sched. 3x:" (repeater fired N times),
    /// "Day 2/7" (multi-day range events), or "" otherwise.
    pub label: String,
    /// Effective effort (local or inherited), as written.
    pub effort: Option<String>,
    /// Title of the level-1 ancestor (the entry itself at level 1);
    /// drives the `^` top-headline agenda filter.
    pub top_headline: String,
    /// Absolute minutes (`TimestampData::absolute_minutes`) of the
    /// entry's running CLOCK start, when a clock is running on it.
    pub clock_started_minutes: Option<i64>,
}

/// One running (unclosed) clock across the indexed Org files, for
/// the modeline indicator. Survives reload: it is read back from
/// the indexed `CLOCK:` line, not from session state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningClock {
    pub title: String,
    pub entry_ref: EntryRef,
    /// Absolute minutes of the CLOCK start stamp.
    pub started_minutes: i64,
}

/// Which log items an agenda log view shows (Emacs
/// `org-agenda-log-mode-items`): `ClosedClock` is the default
/// `(closed clock)` set; `All` adds logged state changes (the
/// `v L` / Log-all mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogScope {
    ClosedClock,
    All,
}

impl LogScope {
    pub fn includes_state(self) -> bool {
        matches!(self, LogScope::All)
    }
}

/// One row of an agenda clock report (`org-agenda-clockreport`):
/// an entry at level 1–2 (or a deeper entry with no shallow
/// ancestor) with its subtree's clocked minutes inside the
/// window, descendants rolled up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockReportRow {
    pub entry_ref: orgpaper_core::model::EntryRef,
    pub title: String,
    pub level: usize,
    /// Clocked minutes inside the report window.
    pub minutes: i64,
}

/// Which planning slot an operation targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanningSlot {
    Scheduled,
    Deadline,
}

/// One agenda query: a view plus an optional entry matcher and
/// per-section settings overrides (custom commands).
#[derive(Debug, Clone)]
pub struct AgendaQuery {
    pub view: AgendaView,
    pub matcher: Option<AgendaMatcher>,
    pub warning_days: Option<i64>,
    pub future_repeats: Option<FutureRepeats>,
    pub dedup: Option<bool>,
}

impl AgendaQuery {
    pub fn new(view: AgendaView) -> AgendaQuery {
        AgendaQuery {
            view,
            matcher: None,
            warning_days: None,
            future_repeats: None,
            dedup: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub path: PathBuf,
    pub is_org: bool,
}

/// One entry of a single directory listing (find-file + Files tree).
/// `is_dir` follows symlinks. Hidden entries are included; callers
/// decide whether to show them.
#[derive(Debug, Clone)]
pub struct DirEntryInfo {
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_org: bool,
}

/// Canonicalize a path when it exists (macOS `/var` vs `/private/var`
/// must not split index keys), else return it unchanged.
pub fn canon_path(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Wall-clock `Now` for a unix moment shifted by `offset_secs` east
/// of UTC. Pure (the offset comes from the platform's timezone
/// database), so timezone behavior is unit-testable without the OS.
pub fn now_at(secs: i64, offset_secs: i32) -> Now {
    let local = secs + offset_secs as i64;
    let days = local.div_euclid(86400);
    let secs_of_day = local.rem_euclid(86400);
    Now {
        date: Date::from_days(days),
        time: (
            (secs_of_day / 3600) as u8,
            ((secs_of_day % 3600) / 60) as u8,
        ),
    }
}

/// Current UTC moment as core `Now` (deterministic uses only; the
/// service default [`OrgService::now`] is local time, like Emacs).
pub fn now_utc() -> Now {
    now_at(unix_now_secs(), 0)
}

/// One prescient-style frecency bump: decay every count by 0.99,
/// increment `key`, stamp it now, prune to the 1000 strongest keys.
fn bump_frecency(map: &mut HashMap<String, (f64, i64)>, key: &str, now: i64) {
    for v in map.values_mut() {
        v.0 *= 0.99;
    }
    let e = map.entry(key.to_string()).or_insert((0.0, 0));
    e.0 += 1.0;
    e.1 = now;
    if map.len() > 1000 {
        let mut rows: Vec<(String, f64)> = map.iter().map(|(k, v)| (k.clone(), v.0)).collect();
        rows.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let keep: HashSet<&str> = rows[..1000].iter().map(|(k, _)| k.as_str()).collect();
        map.retain(|k, _| keep.contains(k.as_str()));
    }
}

pub struct OrgService {
    /// RwLock so the settings files (`*.toml`) can be reloaded live
    /// after the user saves one, without restarting the app.
    config: RwLock<AppConfig>,
    locations: Locations,
    platform: Box<dyn orgpaper_platform::Platform>,
    index: Arc<Index>,
    spell: Mutex<SpellService>,
    _watcher: Mutex<Option<WatcherHandle>>,
    /// Push bus for typed events (watcher pump, rescan batches,
    /// clock operations, protocol URLs). Shared with the protocol
    /// listener thread, hence the `Arc`.
    event_bus: Arc<Mutex<EventBus>>,
    _protocol_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// Minibuffer frecency stats (prescient-style): key (`cmd:<name>`,
    /// `file:<path>`, `dir:<path>`) -> (decayed count, last use unix).
    /// Persisted to `frecency.tsv`.
    frecency: Mutex<HashMap<String, (f64, i64)>>,
    /// Session-only frecency layer (buffer switching via `C-x b`):
    /// boosts ranking within this launch only — never written to
    /// disk, so it cannot outlive the session.
    frecency_session: Mutex<HashMap<String, (f64, i64)>>,
    /// `#+TITLE:` cache for files outside the index (find-file
    /// browsing any directory): path -> ((mtime secs, mtime
    /// nanos, len), title). Invalidated by stamp mismatch.
    doc_title_cache: Mutex<HashMap<PathBuf, ((u64, u64, u64), Option<String>)>>,
}

impl OrgService {
    pub fn new(locations: Locations) -> Result<OrgService, String> {
        // A run that finds no init.org is the first run: load_config
        // generates it, and we write + pin welcome.org in the data
        // directory. It stays pinned in the sidebar but is not opened
        // automatically; the app starts on the scratch buffer.
        let first_run = !locations.init_file.exists();
        let config = load_config(&locations)?;
        locations.ensure_dirs()?;
        if first_run {
            crate::config::ensure_first_run_files(&locations, &config)?;
        }
        let index = Arc::new(Index::open(&locations.index_db)?);
        let platform = orgpaper_platform::platform();
        let spell = SpellService::load(
            &platform.hunspell_dirs(),
            &config.spell_path,
            &locations.enchant_dir,
            &locations.spell_personal_dir,
        );
        let frecency = crate::config::load_frecency(&locations.frecency_file());
        Ok(OrgService {
            config: RwLock::new(config),
            locations,
            platform,
            index,
            spell: Mutex::new(spell),
            _watcher: Mutex::new(None),
            event_bus: Arc::new(Mutex::new(EventBus {
                senders: Vec::new(),
                backlog: std::collections::VecDeque::new(),
            })),
            _protocol_thread: Mutex::new(None),
            frecency: Mutex::new(frecency),
            frecency_session: Mutex::new(HashMap::new()),
            doc_title_cache: Mutex::new(HashMap::new()),
        })
    }

    pub fn with_default_locations() -> Result<OrgService, String> {
        OrgService::new(Locations::default())
    }

    pub fn config(&self) -> RwLockReadGuard<'_, AppConfig> {
        self.config.read().unwrap_or_else(|p| p.into_inner())
    }

    /// Owned snapshot of the core config (the live one is behind a
    /// lock so settings-file edits can reload it).
    pub fn core_config(&self) -> CoreConfig {
        self.config().core.clone()
    }

    /// Re-read the settings file and swap it in. Returns the new
    /// config so callers can re-apply theme/core settings.
    pub fn reload_config(&self) -> Result<AppConfig, crate::config::ConfigError> {
        let cfg = crate::config::load_config_detailed(&self.locations)?;
        // Dictionaries are reclained under the new spell_path /
        // personal locations (load diagnostics ride along and are
        // echoed by the caller).
        let spell = SpellService::load(
            &self.platform.hunspell_dirs(),
            &cfg.spell_path,
            &self.locations.enchant_dir,
            &self.locations.spell_personal_dir,
        );
        *self.spell.lock().unwrap_or_else(|p| p.into_inner()) = spell;
        *self.config.write().unwrap_or_else(|p| p.into_inner()) = cfg.clone();
        Ok(cfg)
    }

    pub fn locations(&self) -> &Locations {
        &self.locations
    }

    /// Effective pinned files: `pinned_docs` from `sidebar.toml` first
    /// (in their written order), then the runtime list in
    /// `pinned.txt`, minus `- ` exclusions from that file.
    pub fn pinned_docs(&self) -> Vec<PathBuf> {
        crate::config::effective_pinned_docs(&self.locations, &self.config().pinned_docs)
    }

    /// Pin/unpin one file in the runtime pinned list (`pinned.txt`,
    /// one path per line; no settings file is ever rewritten). Returns
    /// the new effective pinned list.
    pub fn set_pin(&self, path: &Path, pinned: bool) -> Result<Vec<PathBuf>, String> {
        let sidebar_pins = self.config().pinned_docs.clone();
        crate::config::set_pin(&self.locations, &sidebar_pins, path, pinned)
    }

    pub fn platform_name(&self) -> &'static str {
        self.platform.name()
    }

    /// Sign for raw trackpad deltas (see `Platform::scroll_delta_sign`).
    pub fn scroll_delta_sign(&self) -> f32 {
        self.platform.scroll_delta_sign()
    }

    /// Sign for discrete mouse-wheel deltas (see `Platform::scroll_wheel_sign`).
    pub fn scroll_wheel_sign(&self) -> f32 {
        self.platform.scroll_wheel_sign()
    }

    pub fn index(&self) -> &Index {
        &self.index
    }
    /// Current local moment (platform timezone offset), matching
    /// Emacs `decode-time` for capture timestamps and "today".
    pub fn now(&self) -> Now {
        let secs = unix_now_secs();
        now_at(secs, self.platform.local_utc_offset_seconds(secs))
    }

    pub fn today(&self) -> Date {
        self.now().date
    }

    /// System locale id (`uk_UA`, `en_US`, …) from the host platform,
    /// for display date formatting (agenda rows, timestamp chips).
    /// Org source stamps themselves stay ISO/English.
    pub fn locale_id(&self) -> String {
        self.platform.locale_id()
    }

    /// Snapshot of minibuffer frecency stats for completion sorting:
    /// key (`cmd:<name>`, `file:<path>`, `dir:<path>`) -> (count,
    /// last-used unix seconds). The count decays on every recorded
    /// use (prescient-style), so recent choices outrank stale ones.
    /// Session-only entries are merged over the persisted stats
    /// (counts add, last-used takes the newer stamp).
    pub fn frecency_snapshot(&self) -> HashMap<String, (f64, i64)> {
        let mut out = self
            .frecency
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let session = self
            .frecency_session
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        for (key, (count, last)) in session.iter() {
            let e = out.entry(key.clone()).or_insert((0.0, 0));
            e.0 += *count;
            e.1 = e.1.max(*last);
        }
        out
    }

    /// Record one minibuffer choice: decay every count by 0.99,
    /// increment `key`, stamp it now, prune to the 1000 strongest
    /// keys, and persist (best effort — stats are a cache).
    pub fn record_frecency(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        let path = self.locations.frecency_file();
        let mut map = self.frecency.lock().unwrap_or_else(|p| p.into_inner());
        bump_frecency(&mut map, key, unix_now_secs());
        let _ = crate::config::save_frecency(&path, &map);
    }

    /// Remembered main-window size from the previous launch
    /// (`window-state.toml` in the data dir), or `None` when there
    /// is none yet or the file does not parse.
    pub fn window_state(&self) -> Option<crate::config::WindowState> {
        crate::config::load_window_state(&self.locations.window_state_file())
    }

    /// Persist the main-window size for the next launch (best
    /// effort, like frecency: the size is remembered state, not
    /// user data). Invalid sizes are refused by the saver.
    pub fn save_window_state(&self, state: &crate::config::WindowState) {
        let _ = crate::config::save_window_state(&self.locations.window_state_file(), state);
    }

    /// Session-only counterpart of [`Self::record_frecency`]:
    /// same decay/prune, but never persisted — used for buffer
    /// switching (`C-x b`), which should boost a buffer for the
    /// rest of this launch only, not across restarts.
    pub fn record_frecency_session(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        let mut map = self
            .frecency_session
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        bump_frecency(&mut map, key, unix_now_secs());
    }

    pub fn now_datetime(&self) -> DateTime {
        let n = self.now();
        DateTime::new(n.date, Some(n.time))
    }
}

/// `#+SETUPFILE:` targets declared before the first heading,
/// resolved relative to the declaring file (with `%s` = the
/// declaring file's name, as Org does).
fn setup_files_of(text: &str, of_file: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with('*') {
            break;
        }
        if t.get(..12)
            .map(|p| p.eq_ignore_ascii_case("#+setupfile:"))
            .unwrap_or(false)
        {
            let raw = t[12..].trim().trim_matches('"').trim();
            if raw.is_empty() {
                continue;
            }
            let stem = of_file
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let expanded = raw.replace("%s", &stem);
            let p = expand_tilde_path(&expanded);
            let resolved = if p.is_absolute() {
                p
            } else {
                of_file
                    .parent()
                    .map(|d| d.join(p))
                    .unwrap_or_else(|| PathBuf::from(expanded))
            };
            out.push(resolved);
        }
    }
    out
}

fn expand_tilde_path(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(s)
}

fn resolve_org_path(org_dir: &Path, file: &str) -> PathBuf {
    let p = Path::new(file);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        org_dir.join(p)
    }
}

/// Remove a file/dir/symlink recursively (move fallback only).
fn remove_path(p: &Path) -> Result<(), String> {
    let md =
        std::fs::symlink_metadata(p).map_err(|e| format!("cannot stat {}: {e}", p.display()))?;
    if md.is_dir() && !md.file_type().is_symlink() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    }
    .map_err(|e| format!("cannot remove {}: {e}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use orgpaper_core::date::Date;

    /// Write minimal settings files for a test service: the given
    /// org_dir (sidebar.toml) and agenda files (agenda.toml),
    /// everything else generated from the templates on load.
    fn write_test_init(loc: &Locations, org_dir: &Path, agenda_files: &[&str]) {
        std::fs::create_dir_all(loc.init_file.parent().unwrap()).unwrap();
        std::fs::write(
            loc.settings_path("sidebar.toml"),
            format!("org_dir = {:?}\n", org_dir.display().to_string()),
        )
        .unwrap();
        let files = agenda_files
            .iter()
            .map(|f| format!("{f:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        std::fs::write(
            loc.settings_path("agenda.toml"),
            format!("agenda_files = [{files}]\n"),
        )
        .unwrap();
    }

    fn test_service(dir: &Path) -> OrgService {
        // Keep the config (init.org) OUTSIDE the org tree, like real life.
        let cfg_base = dir.with_extension("cfg");
        let _ = std::fs::remove_dir_all(&cfg_base);
        let loc = Locations {
            config_file: cfg_base.join("config.toml"),
            init_file: cfg_base.join("init.org"),
            index_db: cfg_base.join("index.sqlite"),
            spell_personal_dir: cfg_base.join("spell"),
            enchant_dir: cfg_base.join("enchant"),
            welcome_file: cfg_base.join("welcome.org"),
            pinned_file: cfg_base.join("pinned.txt"),
        };
        // Tests use arbitrary filenames, so no agenda files.
        write_test_init(&loc, dir, &[]);
        OrgService::new(loc).unwrap()
    }

    #[test]
    fn frecency_records_decays_and_persists() {
        let dir = tempdir("frecency");
        let svc = test_service(&dir);
        svc.record_frecency("cmd:a");
        svc.record_frecency("cmd:a");
        svc.record_frecency("cmd:b");
        let snap = svc.frecency_snapshot();
        // a: 1 -> decayed to 0.99 -> +1 = 1.99 -> decayed 1.9701.
        assert!((snap["cmd:a"].0 - 1.9701).abs() < 1e-9, "{snap:?}");
        assert_eq!(snap["cmd:b"].0, 1.0);
        assert!(snap["cmd:b"].1 > 0);
        // The stats persist to frecency.tsv and reload identically
        // (a second test_service would wipe its cfg dir first).
        let loaded = crate::config::load_frecency(&svc.locations().frecency_file());
        assert_eq!(loaded["cmd:b"].0, 1.0);
        assert!((loaded["cmd:a"].0 - snap["cmd:a"].0).abs() < 1e-9);
    }

    #[test]
    fn frecency_session_boosts_snapshot_but_never_persists() {
        // Buffer switching (C-x b) records into the session layer:
        // it must boost the in-memory snapshot (over the persisted
        // count) yet leave frecency.tsv untouched, so a restart
        // starts from the persisted ranking only.
        let dir = tempdir("frecency-session");
        let svc = test_service(&dir);
        svc.record_frecency("file:/d/a.org");
        svc.record_frecency_session("file:/d/a.org");
        svc.record_frecency_session("file:/d/a.org");
        svc.record_frecency_session("file:/d/b.org");
        let snap = svc.frecency_snapshot();
        // Persisted a=1 (before session records it was decayed by
        // later persisted bumps only); session adds ~1.99 on top.
        assert!(snap["file:/d/a.org"].0 > 1.9, "{snap:?}");
        assert_eq!(snap["file:/d/b.org"].0, 1.0);
        let loaded = crate::config::load_frecency(&svc.locations().frecency_file());
        assert!(!loaded.contains_key("file:/d/b.org"), "{loaded:?}");
        assert!(loaded["file:/d/a.org"].0 < snap["file:/d/a.org"].0);
    }

    #[test]
    fn window_state_persists_and_rejects_invalid() {
        let dir = tempdir("window-state");
        let svc = test_service(&dir);
        // No file yet: no remembered size.
        assert_eq!(svc.window_state(), None);
        let state = crate::config::WindowState {
            width: 1280.0,
            height: 800.0,
            maximized: false,
        };
        svc.save_window_state(&state);
        assert_eq!(svc.window_state(), Some(state));
        // An invalid size is refused and leaves the saved file alone.
        svc.save_window_state(&crate::config::WindowState {
            width: 0.0,
            height: 0.0,
            maximized: true,
        });
        assert_eq!(svc.window_state(), Some(state));
        // A corrupt file reads back as "nothing remembered".
        std::fs::write(svc.locations().window_state_file(), "garbage = =\n").unwrap();
        assert_eq!(svc.window_state(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn tempdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("orgpaper-svc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn first_run_creates_welcome_and_pins_survive_restart() {
        let dir = tempdir("first-run");
        let cfg_base = dir.with_extension("cfg");
        let _ = std::fs::remove_dir_all(&cfg_base);
        let loc = Locations {
            config_file: cfg_base.join("config.toml"),
            init_file: cfg_base.join("init.org"),
            index_db: cfg_base.join("index.sqlite"),
            spell_personal_dir: cfg_base.join("spell"),
            enchant_dir: cfg_base.join("enchant"),
            welcome_file: cfg_base.join("welcome.org"),
            pinned_file: cfg_base.join("pinned.txt"),
        };
        // First run: init.org absent -> generated, welcome.org
        // written and pinned.
        let svc = OrgService::new(loc.clone()).unwrap();
        let welcome = cfg_base.join("welcome.org");
        assert!(welcome.exists());
        assert!(loc.init_file.exists());
        assert_eq!(svc.pinned_docs(), vec![welcome.clone()]);
        // pinned.txt is one path per line.
        let pinned_text = std::fs::read_to_string(&loc.pinned_file).unwrap();
        let paths: Vec<&str> = pinned_text
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
            .collect();
        assert_eq!(paths, vec![welcome.display().to_string().as_str()]);
        // Pinning another file appends its line; unpinning the
        // welcome file removes the line. Both persist.
        let other = dir.join("other.org");
        std::fs::write(&other, "* Other\n").unwrap();
        let merged = svc.set_pin(&other, true).unwrap();
        assert_eq!(merged, vec![welcome.clone(), other.clone()]);
        let merged = svc.set_pin(&welcome, false).unwrap();
        assert_eq!(merged, vec![other.clone()]);
        drop(svc);
        // Restart: no longer first run, pins still there.
        let svc = OrgService::new(loc.clone()).unwrap();
        assert_eq!(svc.pinned_docs(), vec![other]);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cfg_base);
    }

    #[test]
    fn now_at_applies_offset_across_midnight() {
        // 2026-01-01T00:30:00Z east a day boundary at +2h, west at -5h.
        let secs = 1767227400i64; // 2026-01-01 00:30 UTC
        let east = now_at(secs, 2 * 3600);
        assert_eq!(east.date.format(), "2026-01-01");
        assert_eq!(east.time, (2, 30));
        let west = now_at(secs, -5 * 3600);
        assert_eq!(west.date.format(), "2025-12-31");
        assert_eq!(west.time, (19, 30));
        let utc = now_at(secs, 0);
        assert_eq!(utc.date.format(), "2026-01-01");
        assert_eq!(utc.time, (0, 30));
    }

    #[test]
    fn capture_file_include_preloads_relative_to_base_dir() {
        let dir = tempdir("capture-file");
        std::fs::write(dir.join("frag.org"), "* Fragment %U not rescanned\n").unwrap();
        let svc = test_service(&dir);
        let mut ctx = CaptureCtx {
            now: Some(orgpaper_core::date::DateTime::new(
                Date::new(2026, 12, 15).unwrap(),
                Some((10, 30)),
            )),
            base_dir: Some(dir.clone()),
            ..Default::default()
        };
        let (path, _cursor, _before) = svc
            .capture_add(
                None,
                Some("* TODO %[frag.org] done"),
                Some(&dir.join("inbox.org")),
                None,
                ctx.clone(),
            )
            .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("* Fragment %U not rescanned"), "{text}");
        assert!(text.contains("done"), "{text}");
        // Missing relative file aborts the whole capture.
        ctx.files.clear();
        let err = svc
            .capture_add(
                None,
                Some("* TODO %[missing.org]"),
                Some(&dir.join("inbox.org")),
                None,
                ctx,
            )
            .unwrap_err();
        assert!(err.contains("missing.org"), "{err}");
        // Relative path without any base directory errors clearly.
        let ctx2 = CaptureCtx::default();
        let err = svc
            .capture_add(
                None,
                Some("* TODO %[frag.org]"),
                Some(&dir.join("inbox.org")),
                None,
                ctx2,
            )
            .unwrap_err();
        assert!(err.contains("base directory"), "{err}");
    }

    #[test]
    fn rescan_agenda_and_ops_roundtrip() {
        let dir = tempdir("ops");
        let file = dir.join("tasks.org");
        std::fs::write(
            &file,
            "* TODO Planned\nSCHEDULED: <2026-12-15 Tue>\n* TODO Other\n",
        )
        .unwrap();
        let svc = test_service(&dir);
        svc.rescan_all().unwrap();
        let today = Date::new(2026, 12, 15).unwrap();
        let hits = svc.agenda(AgendaView::Today, today);
        assert!(hits.iter().any(|h| h.title == "Planned"), "{hits:?}");
        // Cycle the second entry on disk.
        let entries = svc.all_entries();
        let other = entries.iter().find(|e| e.title == "Other").unwrap();
        let now = Now {
            date: today,
            time: (9, 0),
        };
        svc.op_cycle_todo(&file, other.start, now).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("* NEXT Other"), "{text}");
        // Capture into the same file under "Planned"? Use EOF headline.
        let ctx = CaptureCtx {
            now: Some(DateTime::new(today, Some((9, 0)))),
            ..Default::default()
        };
        let (cfile, _cursor, _before) = svc
            .capture_add(
                None,
                Some("* TODO Captured %?"),
                Some(&file),
                Some("Other"),
                ctx,
            )
            .unwrap();
        assert_eq!(cfile, file);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("** TODO Captured"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agenda_query_panel_views_with_files_filter() {
        // Mirror the panel: default agenda_files (inbox.org) filter
        // active, Span week + All queries through agenda_query.
        let dir = tempdir("panel-views");
        let file = dir.join("inbox.org");
        std::fs::write(
            &file,
            "* TODO Planned\nSCHEDULED: <2026-12-15 Tue>\n* TODO Plain\n* NEXT Nexted\nDEADLINE: <2026-12-18 Fri>\n",
        )
        .unwrap();
        let cfg_base = dir.with_extension("cfg2");
        let _ = std::fs::remove_dir_all(&cfg_base);
        let loc = Locations {
            config_file: cfg_base.join("config.toml"),
            init_file: cfg_base.join("init.org"),
            index_db: cfg_base.join("index.sqlite"),
            spell_personal_dir: cfg_base.join("spell"),
            enchant_dir: cfg_base.join("enchant"),
            welcome_file: cfg_base.join("welcome.org"),
            pinned_file: cfg_base.join("pinned.txt"),
        };
        // agenda_files stays at the default [inbox.org, agenda.org].
        write_test_init(&loc, &dir, &["inbox.org", "agenda.org"]);
        let svc = OrgService::new(loc).unwrap();
        svc.rescan_all().unwrap();
        let today = Date::new(2026, 12, 15).unwrap();
        let monday = Date::new(2026, 12, 14).unwrap();
        let span = svc.agenda_query(
            &AgendaQuery::new(AgendaView::Span {
                start: monday,
                days: 7,
            }),
            today,
        );
        assert!(
            span.iter().any(|h| h.title == "Planned"),
            "span hits: {span:?}"
        );
        let all = svc.agenda_query(&AgendaQuery::new(AgendaView::All), today);
        assert_eq!(all.len(), 3, "all hits: {all:?}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cfg_base);
    }

    #[test]
    fn archive_creates_archive_file() {
        let dir = tempdir("archive");
        let file = dir.join("tasks.org");
        std::fs::write(&file, "* TODO Old\nbody\n* Keep\n").unwrap();
        let svc = test_service(&dir);
        svc.rescan_all().unwrap();
        let now = Now {
            date: Date::new(2026, 12, 15).unwrap(),
            time: (10, 0),
        };
        let archive = svc.archive_entry(&file, 0, now).unwrap();
        assert_eq!(archive.file_name().unwrap(), "tasks.org_archive");
        let archived = std::fs::read_to_string(&archive).unwrap();
        assert!(archived.contains("* TODO Old"), "{archived}");
        assert!(archived.contains(":ARCHIVE_TIME:"), "{archived}");
        let remaining = std::fs::read_to_string(&file).unwrap();
        assert!(!remaining.contains("Old"), "{remaining}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_honors_heading_part_of_archive_location() {
        // B2.14: #+ARCHIVE: path::Heading inserts the archived subtree
        // under that heading in the archive file (created at level 1
        // when missing), releveled as its last child.
        let dir = tempdir("archive-heading");
        let now = Now {
            date: Date::new(2026, 12, 15).unwrap(),
            time: (10, 0),
        };
        let svc = test_service(&dir);

        // Existing heading in a pre-existing archive file.
        let file = dir.join("tasks.org");
        let src = "#+ARCHIVE: %s_archive::Archive\n* TODO Old\nbody\n* Keep\n";
        std::fs::write(&file, src).unwrap();
        std::fs::write(dir.join("tasks.org_archive"), "* Archive\nexisting\n").unwrap();
        svc.rescan_all().unwrap();
        let archive = svc
            .archive_entry(&file, src.find("* TODO Old").unwrap(), now)
            .unwrap();
        let archived = std::fs::read_to_string(&archive).unwrap();
        let existing_at = archived.find("existing").unwrap();
        assert!(
            existing_at < archived.find("** TODO Old").unwrap(),
            "{archived}"
        );
        assert!(
            archived.lines().any(|l| l.starts_with("** TODO Old")),
            "{archived}"
        );
        assert!(!archived.lines().any(|l| l == "* TODO Old"), "{archived}");
        let remaining = std::fs::read_to_string(&file).unwrap();
        assert!(!remaining.contains("Old"), "{remaining}");
        assert!(remaining.contains("* Keep"), "{remaining}");

        // Missing heading and missing archive file: both created.
        let file2 = dir.join("notes.org");
        let src2 = "#+ARCHIVE: %s_archive::Archive\n* TODO Old2\nbody\n";
        std::fs::write(&file2, src2).unwrap();
        svc.rescan_all().unwrap();
        let archive2 = svc
            .archive_entry(&file2, src2.find("* TODO Old2").unwrap(), now)
            .unwrap();
        let archived2 = std::fs::read_to_string(&archive2).unwrap();
        assert!(
            archived2.starts_with("* Archive\n** TODO Old2"),
            "{archived2}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_target_expands_tilde_before_joining() {
        let dir = tempdir("archive-tilde");
        let svc = test_service(&dir);
        let file = dir.join("tasks.org");
        let (path, heading) =
            svc.archive_target(&file, "#+ARCHIVE: ~/x/%s_archive::Archive\n* TODO T\n");
        assert_eq!(
            path,
            crate::config::expand_tilde_str("~/x/tasks.org_archive")
        );
        assert_eq!(heading.as_deref(), Some("Archive"));
        let (rel, none) = svc.archive_target(&file, "* TODO T\n");
        assert_eq!(rel, dir.join("tasks.org_archive"));
        assert_eq!(none, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn make_directory_creates_parents_and_tolerates_existing() {
        let dir = tempdir("mkdir");
        let svc = test_service(&dir);
        let nested = dir.join("a/b/c");
        // Missing parents are created along with the directory.
        assert_eq!(
            svc.missing_parent_dir(&nested.join("f.org")),
            Some(nested.clone())
        );
        assert!(!svc.make_directory(&nested).unwrap());
        assert!(nested.is_dir());
        assert_eq!(svc.missing_parent_dir(&nested.join("f.org")), None);
        // Emacs: an already-existing directory is not an error.
        assert!(svc.make_directory(&nested).unwrap());
        // A regular file in the way is an error.
        let file = dir.join("plain");
        std::fs::write(&file, "*x*\n").unwrap();
        let err = svc.make_directory(&file).unwrap_err();
        assert!(err.contains("not a directory"), "{err}");
        // ...including as a missing intermediate component.
        assert!(svc.make_directory(&file.join("sub")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn setupfile_todo_vocabulary_applies() {
        let dir = tempdir("setupfile");
        std::fs::write(
            dir.join("setup.org"),
            "#+TODO: TODO(t) NEXT(n) WAIT(w@/!) | DONE(d) CANCELED(c)\n",
        )
        .unwrap();
        let file = dir.join("tasks.org");
        std::fs::write(
            &file,
            "#+SETUPFILE: setup.org\n* WAIT Blocked\n* CANCELED Dead\n",
        )
        .unwrap();
        let svc = test_service(&dir);
        let seqs = svc.file_todo_sequences(&file).unwrap();
        let kws: Vec<String> = seqs.iter().flat_map(|s| s.all_keywords()).collect();
        assert!(kws.iter().any(|k| k == "WAIT"), "{kws:?}");
        assert!(kws.iter().any(|k| k == "DONE"), "{kws:?}");
        assert!(kws.iter().any(|k| k == "CANCELED"), "{kws:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn running_clocks_and_hit_clock_minutes() {
        let dir = tempdir("runclock");
        std::fs::write(
            dir.join("tasks.org"),
            "* NEXT Clocked task\n:LOGBOOK:\nCLOCK: [2026-12-24 Thu 09:00]\n:END:\n* TODO Plain\n* TODO Closed\n:LOGBOOK:\nCLOCK: [2026-12-24 Thu 09:00]--[2026-12-24 Thu 10:00] =>  1:00\n:END:\n",
        )
        .unwrap();
        let svc = test_service(&dir);
        svc.rescan_all().unwrap();
        let clocks = svc.running_clocks();
        assert_eq!(clocks.len(), 1, "{clocks:?}");
        assert_eq!(clocks[0].title, "Clocked task");
        let day = Date::new(2026, 12, 24).unwrap().to_days();
        assert_eq!(clocks[0].started_minutes, day * 1440 + 9 * 60);
        let hits = svc.agenda(AgendaView::All, Date::new(2026, 12, 24).unwrap());
        let clocked = hits.iter().find(|h| h.title == "Clocked task").unwrap();
        assert_eq!(
            clocked.clock_started_minutes,
            Some(day * 1440 + 9 * 60),
            "{clocked:?}"
        );
        let plain = hits.iter().find(|h| h.title == "Plain").unwrap();
        assert_eq!(plain.clock_started_minutes, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repeater_range_and_single_labels_carry_occurrence_count() {
        let dir = tempdir("repeaterlabel");
        std::fs::write(
            dir.join("tasks.org"),
            "* TODO Trip\n<2026-01-05 Mon>--<2026-01-07 Wed +1w>\n* TODO Standup\n<2026-01-05 Mon +1w>\n",
        )
        .unwrap();
        let svc = test_service(&dir);
        svc.rescan_all().unwrap();
        let label_at = |svc: &OrgService, title: &str, day: Date| -> Option<String> {
            let hits = svc.agenda(
                AgendaView::Span {
                    start: day,
                    days: 1,
                },
                day,
            );
            hits.iter()
                .find(|h| h.title == title && h.kind == AgendaKind::Timestamp)
                .map(|h| h.label.clone())
        };
        let d0 = Date::new(2026, 1, 5).unwrap();
        let d1 = Date::new(2026, 1, 12).unwrap();
        assert_eq!(label_at(&svc, "Trip", d0).as_deref(), Some("Day 1/3"));
        assert_eq!(label_at(&svc, "Trip", d1).as_deref(), Some("Day 1/3 (2x)"));
        assert_eq!(label_at(&svc, "Standup", d0).as_deref(), Some(""));
        assert_eq!(label_at(&svc, "Standup", d1).as_deref(), Some("2x"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn property_all_values_reads_effort_all() {
        let dir = tempdir("propall");
        let file = dir.join("tasks.org");
        std::fs::write(
            &file,
            "#+PROPERTY: Effort_ALL 0:10 0:30 1:00 2:00\n* TODO Task\n",
        )
        .unwrap();
        let svc = test_service(&dir);
        assert_eq!(
            svc.property_all_values(&file, "Effort"),
            vec!["0:10", "0:30", "1:00", "2:00"]
        );
        assert!(svc.property_all_values(&file, "Missing").is_empty());
        assert!(svc
            .property_all_values(&dir.join("nope.org"), "Effort")
            .is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_hits_and_clock_report() {
        let dir = tempdir("logview");
        std::fs::write(
            dir.join("tasks.org"),
            "* DONE Alpha\nCLOSED: [2026-12-24 Thu 16:00]\n:LOGBOOK:\n- State \"DONE\" from \"TODO\" [2026-12-24 Thu 15:00]\n  finished the thing\nCLOCK: [2026-12-24 Thu 09:00]--[2026-12-24 Thu 10:30] =>  1:30\n:END:\n** TODO Child\n:LOGBOOK:\nCLOCK: [2026-12-24 Thu 11:00]--[2026-12-24 Thu 11:45] =>  0:45\n:END:\n* TODO Beta\n:LOGBOOK:\nCLOCK: [2026-12-25 Thu 09:00]--[2026-12-25 Thu 10:00] =>  1:00\n:END:\n",
        )
        .unwrap();
        let svc = test_service(&dir);
        let day = Date::new(2026, 12, 24).unwrap();
        let closed_clock = svc.log_hits(day, 1, LogScope::ClosedClock);
        let labels: Vec<&str> = closed_clock.iter().map(|h| h.label.as_str()).collect();
        assert!(labels.contains(&"Closed:"), "{labels:?}");
        assert!(labels.contains(&"Clocked: 1:30"), "{labels:?}");
        assert!(labels.contains(&"Clocked: 0:45"), "{labels:?}");
        assert!(
            !labels.iter().any(|l| l.starts_with("State ")),
            "state lines leaked into ClosedClock scope: {labels:?}"
        );
        assert!(
            closed_clock.iter().all(|h| h.date == day),
            "out-of-window hit: {closed_clock:?}"
        );
        let all = svc.log_hits(day, 1, LogScope::All);
        let state: Vec<&str> = all
            .iter()
            .map(|h| h.label.as_str())
            .filter(|l| l.starts_with("State "))
            .collect();
        assert_eq!(state.len(), 1, "state hits: {state:?}");
        assert!(state[0].contains("TODO -> DONE"), "{state:?}");
        assert!(state[0].contains("finished the thing"), "{state:?}");

        let rows = svc.clock_report(day, 1);
        let by_title: std::collections::HashMap<&str, i64> = rows
            .iter()
            .map(|r| (r.title.as_str(), r.minutes))
            .collect();
        assert_eq!(by_title.get("Alpha"), Some(&135), "{rows:?}");
        assert_eq!(by_title.get("Child"), Some(&45), "{rows:?}");
        assert!(!by_title.contains_key("Beta"), "{rows:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn setupfile_declarations_merge_into_indexed_entries() {
        let dir = tempdir("setupmerge");
        std::fs::write(
            dir.join("setup.org"),
            "#+FILETAGS: :fromsetup:\n#+PROPERTY: Effort_ALL 0:10 1:00\n#+PRIORITIES: A D C\n#+TAGS: {alpha beta}\n* Setup headline\n",
        )
        .unwrap();
        let file = dir.join("main.org");
        std::fs::write(
            &file,
            "#+SETUPFILE: setup.org\n* TODO Task\n** NEXT Child\n",
        )
        .unwrap();
        let svc = test_service(&dir);
        svc.rescan_all().unwrap();
        let entries = svc.all_entries();
        let child = entries.iter().find(|e| e.title == "Child").unwrap();
        assert!(
            child.tags_all.iter().any(|t| t == "fromsetup"),
            "setup filetag missing: {:?}",
            child.tags_all
        );
        assert_eq!(child.effective_effort(), Some("0:10 1:00"));
        assert_eq!(
            svc.property_all_values(&file, "Effort"),
            vec!["0:10".to_string(), "1:00".to_string()]
        );
        assert_eq!(
            child.doc_priority_default,
            Some(orgpaper_core::model::Priority::Letter('C'))
        );
        // Exclusive group from the setup file: setting both members
        // keeps only the last.
        let task = entries.iter().find(|e| e.title == "Task").unwrap();
        let edited = svc
            .op_set_tags(&file, task.start, &["alpha".into(), "beta".into()])
            .unwrap();
        assert!(edited.text.contains(":beta:"), "{}", edited.text);
        assert!(!edited.text.contains(":alpha:"), "{}", edited.text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_block_and_upcoming_commands_query() {
        // The manual-test fixture shape: =d= (My day) as a block
        // with today / work-TODO / WAIT sections and =u= (Upcoming
        // 30d) flat. The queries below are exactly what the panel
        // builds from those commands.
        let dir = tempdir("custom-commands");
        std::fs::write(
            dir.join("tasks.org"),
            "#+TODO: TODO NEXT WAIT | DONE CANCELED\n* TODO Today task :work:\nSCHEDULED: <2026-12-24 Thu>\n* WAIT Waiting for client :work:\n* TODO Write docs :work:\n* TODO Future thing\nSCHEDULED: <2027-01-10 Sun>\n* NEXT Call landlord\nDEADLINE: <2026-12-29 Tue>\n",
        )
        .unwrap();
        let cfg_base = dir.with_extension("cfgcustom");
        let _ = std::fs::remove_dir_all(&cfg_base);
        let loc = Locations {
            config_file: cfg_base.join("config.toml"),
            init_file: cfg_base.join("init.org"),
            index_db: cfg_base.join("index.sqlite"),
            spell_personal_dir: cfg_base.join("spell"),
            enchant_dir: cfg_base.join("enchant"),
            welcome_file: cfg_base.join("welcome.org"),
            pinned_file: cfg_base.join("pinned.txt"),
        };
        std::fs::create_dir_all(loc.init_file.parent().unwrap()).unwrap();
        std::fs::write(
            loc.settings_path("sidebar.toml"),
            format!("org_dir = {:?}\n", dir.display().to_string()),
        )
        .unwrap();
        std::fs::write(
            loc.settings_path("agenda.toml"),
            "agenda_files = []\n\n[[agenda_command]]\nkey = \"d\"\nname = \"My day\"\ntype = \"block\"\n\n[[agenda_command.parts]]\ntype = \"agenda\"\nspan = 1\nstart-day = \"today\"\n\n[[agenda_command.parts]]\ntype = \"tags-todo\"\nname = \"Work TODOs\"\nmatch = \"+work\"\n\n[[agenda_command.parts]]\ntype = \"todo\"\nname = \"Waiting\"\nmatch = \"WAIT\"\n\n[[agenda_command]]\nkey = \"u\"\nname = \"Upcoming 30d\"\ntype = \"upcoming\"\nspan = 30\n",
        )
        .unwrap();
        let parsed = crate::config::load_config(&loc).unwrap();
        assert_eq!(parsed.agenda_commands.len(), 2);
        let svc = OrgService::new(loc).unwrap();
        svc.rescan_all().unwrap();
        let today = Date::new(2026, 12, 24).unwrap();
        fn titles<'a>(hits: &'a [AgendaHit]) -> Vec<&'a str> {
            hits.iter().map(|h| h.title.as_str()).collect()
        }
        // Section 1: today's agenda.
        let mut q = AgendaQuery::new(AgendaView::Span {
            start: today,
            days: 1,
        });
        let hits = svc.agenda_query(&q, today);
        assert!(titles(&hits).contains(&"Today task"), "{hits:?}");
        // Section 2: work TODOs.
        q = AgendaQuery::new(AgendaView::Search {
            todo_only: true,
            show_done: false,
        });
        q.matcher = AgendaMatcher::compile("+work").ok();
        let hits = svc.agenda_query(&q, today);
        let ts = titles(&hits);
        assert!(
            ts.contains(&"Today task")
                && ts.contains(&"Waiting for client")
                && ts.contains(&"Write docs"),
            "{ts:?}"
        );
        // Section 3: WAIT only.
        q = AgendaQuery::new(AgendaView::All);
        q.matcher = AgendaMatcher::compile("TODO=\"WAIT\"").ok();
        let hits = svc.agenda_query(&q, today);
        assert_eq!(titles(&hits), vec!["Waiting for client"]);
        // =u=: flat upcoming list over 30 days.
        let hits = svc.agenda_query(&AgendaQuery::new(AgendaView::Upcoming { days: 30 }), today);
        let ts = titles(&hits);
        assert!(
            ts.contains(&"Future thing")
                && ts.contains(&"Call landlord")
                && ts.contains(&"Today task"),
            "{ts:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cfg_base);
    }

    #[test]
    fn refile_creates_missing_dest_file() {
        let dir = tempdir("refile-new");
        let src = dir.join("tasks.org");
        std::fs::write(&src, "* TODO Move me\nbody\n* Keep\n").unwrap();
        let dest = dir.join("projects.org");
        let svc = test_service(&dir);
        svc.rescan_all().unwrap();
        let now = Now {
            date: Date::new(2026, 12, 15).unwrap(),
            time: (10, 0),
        };
        svc.refile_entry(&src, 0, &dest, None, now).unwrap();
        let dest_text = std::fs::read_to_string(&dest).unwrap();
        assert!(dest_text.contains("* TODO Move me"), "{dest_text}");
        let src_text = std::fs::read_to_string(&src).unwrap();
        assert!(!src_text.contains("Move me"), "{src_text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Same-file refile seam (oracle for the D1.2 ordering fix): the
    // single-write path must keep working for destinations below and
    // above the source, at EOF, and must not write anything when the
    // destination headline disappears with the moved subtree.
    #[test]
    fn refile_same_file_under_headline_below_and_above() {
        let dir = tempdir("refile-same");
        let now = Now {
            date: Date::new(2026, 12, 15).unwrap(),
            time: (10, 0),
        };
        let svc = test_service(&dir);

        // Destination below the source.
        let file = dir.join("below.org");
        std::fs::write(
            &file,
            "* TODO Move me\nbody\n* Projects\n** existing\n* Tail\n",
        )
        .unwrap();
        svc.rescan_all().unwrap();
        svc.refile_entry(&file, 0, &file, Some("Projects"), now)
            .unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            text, "* Projects\n** existing\n\n** TODO Move me\nbody\n* Tail\n",
            "{text}"
        );

        // Destination above the source (removal shifts offsets).
        let file = dir.join("above.org");
        std::fs::write(&file, "* Projects\n* TODO Move me\nbody\n* Tail\n").unwrap();
        svc.rescan_all().unwrap();
        let start = 11; // byte offset of "* TODO Move me"
        svc.refile_entry(&file, start, &file, Some("Projects"), now)
            .unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            text, "* Projects\n\n** TODO Move me\nbody\n* Tail\n",
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refile_same_file_to_eof_and_descendant_target_errors_without_write() {
        let dir = tempdir("refile-same-eof");
        let now = Now {
            date: Date::new(2026, 12, 15).unwrap(),
            time: (10, 0),
        };
        let svc = test_service(&dir);

        // No headline: entry lands at top level at EOF.
        let file = dir.join("eof.org");
        std::fs::write(&file, "* TODO Move me\nbody\n* Keep\n").unwrap();
        svc.rescan_all().unwrap();
        svc.refile_entry(&file, 0, &file, None, now).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, "* Keep\n\n* TODO Move me\nbody\n", "{text}");

        // Destination headline inside the moved subtree: after removal
        // it no longer exists, so the move errors and writes nothing.
        let file = dir.join("descendant.org");
        let original = "* TODO Move me\n** Child\n* Keep\n";
        std::fs::write(&file, original).unwrap();
        svc.rescan_all().unwrap();
        let err = svc
            .refile_entry(&file, 0, &file, Some("Child"), now)
            .unwrap_err();
        assert!(err.contains("not found"), "{err}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refile_destination_headline_matches_exactly() {
        // B2.8 (service half): with both "Inbox" and "INBOX" in the
        // destination, refiling to "INBOX" lands under "INBOX".
        let dir = tempdir("refile-exact");
        let src = dir.join("tasks.org");
        std::fs::write(&src, "* TODO Move me\nbody\n").unwrap();
        let dest = dir.join("dest.org");
        std::fs::write(&dest, "* Inbox\nfirst\n* INBOX\nsecond\n").unwrap();
        let svc = test_service(&dir);
        svc.rescan_all().unwrap();
        let now = Now {
            date: Date::new(2026, 12, 15).unwrap(),
            time: (10, 0),
        };
        svc.refile_entry(&src, 0, &dest, Some("INBOX"), now)
            .unwrap();
        let text = std::fs::read_to_string(&dest).unwrap();
        assert!(text.contains("* Inbox\nfirst\n* INBOX"), "{text}");
        assert!(text.contains("second\n\n** TODO Move me"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // D1.2 failure oracles. `make_unwritable` chmods a directory
    // read-only and reports whether that actually blocks writes
    // (it does not under root, where these tests bow out).
    #[cfg(unix)]
    fn make_unwritable(dir: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555));
        let probe = dir.join(".probe-write");
        match std::fs::write(&probe, "") {
            Ok(()) => {
                let _ = std::fs::remove_file(&probe);
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755));
                false
            }
            Err(_) => true,
        }
    }

    #[cfg(unix)]
    fn make_writable(dir: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755));
    }

    #[test]
    fn archive_add_failure_leaves_source_untouched() {
        // The archive path is a directory: reading it must fail
        // before anything is written, so the source keeps its entry.
        // (The old source-first order lost the entry here.)
        let dir = tempdir("archive-add-fails");
        let file = dir.join("tasks.org");
        let src = "* TODO Old\nbody\n* Keep\n";
        std::fs::write(&file, src).unwrap();
        std::fs::create_dir(dir.join("tasks.org_archive")).unwrap();
        let svc = test_service(&dir);
        svc.rescan_all().unwrap();
        let now = Now {
            date: Date::new(2026, 12, 15).unwrap(),
            time: (10, 0),
        };
        assert!(svc.archive_entry(&file, 0, now).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), src);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn refile_rolls_back_dest_when_source_write_fails() {
        let dir = tempdir("refile-rollback");
        let now = Now {
            date: Date::new(2026, 12, 15).unwrap(),
            time: (10, 0),
        };
        let svc = test_service(&dir);
        let src_dir = dir.join("src");
        let dest_dir = dir.join("dest");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dest_dir).unwrap();
        let src = src_dir.join("tasks.org");
        let src_text = "* TODO Move me\nbody\n* Keep\n";
        std::fs::write(&src, src_text).unwrap();
        let dest = dest_dir.join("projects.org");
        std::fs::write(&dest, "* Projects\n").unwrap();
        svc.rescan_all().unwrap();
        if !make_unwritable(&src_dir) {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let err = svc.refile_entry(&src, 0, &dest, None, now).unwrap_err();
        make_writable(&src_dir);
        assert!(err.contains("rolled back"), "{err}");
        // The addition was undone: dest kept its original text and
        // index hash (write_file re-indexes on rollback), source is
        // unchanged.
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "* Projects\n");
        assert_eq!(std::fs::read_to_string(&src).unwrap(), src_text);
        assert_eq!(
            svc.index.file_hash(&dest),
            Some(fsio::hash_text("* Projects\n"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn archive_rolls_back_new_file_when_source_write_fails() {
        let dir = tempdir("archive-rollback");
        let now = Now {
            date: Date::new(2026, 12, 15).unwrap(),
            time: (10, 0),
        };
        let svc = test_service(&dir);
        let src_dir = dir.join("src");
        let arch_dir = dir.join("arch");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&arch_dir).unwrap();
        let archive_file = arch_dir.join("archived.org");
        let file = src_dir.join("tasks.org");
        let src_text = format!(
            "#+ARCHIVE: {}\n* TODO Old\nbody\n* Keep\n",
            archive_file.display()
        );
        std::fs::write(&file, &src_text).unwrap();
        svc.rescan_all().unwrap();
        if !make_unwritable(&src_dir) {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let start = src_text.find("* TODO Old").unwrap();
        let err = svc.archive_entry(&file, start, now).unwrap_err();
        make_writable(&src_dir);
        assert!(err.contains("rolled back"), "{err}");
        // The just-created archive file was deleted again, and the
        // source kept its entry.
        assert!(!archive_file.exists(), "{}", archive_file.display());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), src_text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn all_todo_keywords_unions_setup_vocab() {
        let dir = tempdir("all-kw");
        std::fs::write(
            dir.join("setup.org"),
            "#+TODO: TODO(t) NEXT(n) WAIT(w@/!) | DONE(d) CANCELED(c)\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("tasks.org"),
            "#+SETUPFILE: setup.org\n* WAIT Blocked\n",
        )
        .unwrap();
        let cfg_base = dir.with_extension("cfgkw");
        let _ = std::fs::remove_dir_all(&cfg_base);
        let loc = Locations {
            config_file: cfg_base.join("config.toml"),
            init_file: cfg_base.join("init.org"),
            index_db: cfg_base.join("index.sqlite"),
            spell_personal_dir: cfg_base.join("spell"),
            enchant_dir: cfg_base.join("enchant"),
            welcome_file: cfg_base.join("welcome.org"),
            pinned_file: cfg_base.join("pinned.txt"),
        };
        write_test_init(&loc, &dir, &["tasks.org"]);
        let svc = OrgService::new(loc).unwrap();
        let kws = svc.all_todo_keywords();
        assert!(kws.iter().any(|k| k == "WAIT"), "{kws:?}");
        assert!(kws.iter().any(|k| k == "CANCELED"), "{kws:?}");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&cfg_base);
    }

    #[test]
    fn body_search_offset_skips_planning_line() {
        let dir = tempdir("body-offset");
        let file = dir.join("tasks.org");
        let text = "* TODO Ship\nSCHEDULED: <2026-12-23 Wed>\nRelease to kubernetes today\n";
        std::fs::write(&file, text).unwrap();
        let svc = test_service(&dir);
        svc.rescan_all().unwrap();
        let hits = svc.search_body("kubernetes");
        assert_eq!(hits.len(), 1);
        assert!(
            text[hits[0].offset..].starts_with("kubernetes"),
            "offset {} does not point at the match: {:?}",
            hits[0].offset,
            &text[hits[0].offset..]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_files_canonicalizes_symlinked_org_dir() {
        let dir = tempdir("symlinkroot");
        let real = dir.join("real-org");
        std::fs::create_dir_all(real.join("sub")).unwrap();
        std::fs::write(real.join("a.org"), "* A\n").unwrap();
        std::fs::write(real.join("sub").join("b.org"), "* B\n").unwrap();
        std::fs::write(real.join(".DS_Store"), "").unwrap();
        let link = dir.join("org");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let cfg_base = dir.with_extension("cfg");
        let _ = std::fs::remove_dir_all(&cfg_base);
        let loc = Locations {
            config_file: cfg_base.join("config.toml"),
            init_file: cfg_base.join("init.org"),
            index_db: cfg_base.join("index.sqlite"),
            spell_personal_dir: cfg_base.join("spell"),
            enchant_dir: cfg_base.join("enchant"),
            welcome_file: cfg_base.join("welcome.org"),
            pinned_file: cfg_base.join("pinned.txt"),
        };
        write_test_init(&loc, &link, &["inbox.org", "agenda.org"]);
        let svc = OrgService::new(loc).unwrap();
        let files = svc.list_files();
        let paths: Vec<String> = files.iter().map(|f| f.path.display().to_string()).collect();
        assert_eq!(paths.len(), 2, "{paths:?}");
        assert!(paths.iter().all(|p| !p.contains(".DS_Store")), "{paths:?}");
        assert!(
            paths
                .iter()
                .all(|p| p.starts_with(&canon_path(&real).display().to_string())),
            "{paths:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watcher_poll_detects_external_edit_but_not_own() {
        let dir = tempdir("watch");
        let file = dir.join("a.org");
        std::fs::write(&file, "* One\n").unwrap();
        let svc = std::sync::Arc::new(test_service(&dir));
        svc.rescan_all().unwrap();
        // A finished rescan surfaces once as Rescanned.
        let evs = svc.poll_events();
        assert!(
            evs.iter().any(|e| matches!(e, ServiceEvent::Rescanned)),
            "rescan not reported: {evs:?}"
        );
        svc.start_watcher(50).unwrap();
        // Own write: suppressed.
        svc.write_file(&file, "* Two\n", None).unwrap();
        std::thread::sleep(Duration::from_millis(350));
        let evs = svc.poll_events();
        assert!(evs.is_empty(), "own write leaked: {evs:?}");
        // External write: detected.
        std::fs::write(&file, "* Three\n").unwrap();
        std::thread::sleep(Duration::from_millis(350));
        let evs = svc.poll_events();
        assert!(
            evs.iter()
                .any(|e| matches!(e, ServiceEvent::ExternalChange(p) if p == &canon_path(&file))),
            "external edit missed: {evs:?}"
        );
        let titles: Vec<String> = svc.all_entries().iter().map(|e| e.title.clone()).collect();
        assert_eq!(titles, vec!["Three".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watcher_classifies_created_external_and_removed() {
        let dir = tempdir("watchclass");
        let file = dir.join("a.org");
        std::fs::write(&file, "* One\n").unwrap();
        let svc = std::sync::Arc::new(test_service(&dir));
        svc.rescan_all().unwrap();
        let _ = svc.poll_events();
        svc.start_watcher(50).unwrap();
        // canon_path cannot resolve a deleted file's parent
        // symlink (/var vs /private/var), so compare through the
        // canonical parent plus the file name.
        let canonish = |path: &Path| -> PathBuf {
            let parent = path.parent().unwrap_or(path);
            let name = path.file_name().unwrap_or_default();
            canon_path(parent).join(name)
        };
        let has = |evs: &[ServiceEvent], path: &Path| {
            evs.iter().any(|e| match e {
                ServiceEvent::Created(p)
                | ServiceEvent::ExternalChange(p)
                | ServiceEvent::Removed(p)
                | ServiceEvent::ClockChanged(p) => *p == canonish(path),
                ServiceEvent::Rescanned | ServiceEvent::ProtocolOpen(_) => false,
            })
        };
        // New Org file: Created, not ExternalChange.
        let b = dir.join("b.org");
        std::fs::write(&b, "* B\n").unwrap();
        std::thread::sleep(Duration::from_millis(350));
        let evs = svc.poll_events();
        assert!(
            evs.iter()
                .any(|e| matches!(e, ServiceEvent::Created(p) if p == &canonish(&b))),
            "created missed: {evs:?}"
        );
        assert!(
            !evs.iter()
                .any(|e| matches!(e, ServiceEvent::ExternalChange(p) if p == &canonish(&b))),
            "created misclassified: {evs:?}"
        );
        // New non-Org file: still a filesystem Created.
        let c = dir.join("c.txt");
        std::fs::write(&c, "hi\n").unwrap();
        std::thread::sleep(Duration::from_millis(350));
        let evs = svc.poll_events();
        assert!(
            evs.iter()
                .any(|e| matches!(e, ServiceEvent::Created(p) if p == &canonish(&c))),
            "non-org created missed: {evs:?}"
        );
        // Edited indexed file: ExternalChange.
        std::fs::write(&file, "* One edited\n").unwrap();
        std::thread::sleep(Duration::from_millis(350));
        let evs = svc.poll_events();
        assert!(
            evs.iter()
                .any(|e| matches!(e, ServiceEvent::ExternalChange(p) if p == &canonish(&file))),
            "external change missed: {evs:?}"
        );
        // File created and deleted inside one debounce window, never
        // indexed: Removed is a filesystem fact and still fires.
        let d = dir.join("d.org");
        std::fs::write(&d, "* D\n").unwrap();
        std::fs::remove_file(&d).unwrap();
        std::thread::sleep(Duration::from_millis(350));
        let evs = svc.poll_events();
        assert!(
            evs.iter()
                .any(|e| matches!(e, ServiceEvent::Removed(p) if p == &canonish(&d))),
            "unindexed removed missed: {evs:?}"
        );
        assert!(has(&evs, &d));
        // Deleted indexed file: Removed, and gone from the index.
        std::fs::remove_file(&file).unwrap();
        std::thread::sleep(Duration::from_millis(350));
        let evs = svc.poll_events();
        assert!(
            evs.iter()
                .any(|e| matches!(e, ServiceEvent::Removed(p) if p == &canonish(&file))),
            "removed missed: {evs:?}"
        );
        assert!(svc.index.file_hash(&canon_path(&file)).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clock_ops_emit_clock_changed() {
        let dir = tempdir("clockev");
        let file = dir.join("tasks.org");
        std::fs::write(&file, "* NEXT Task\n").unwrap();
        let svc = test_service(&dir);
        svc.rescan_all().unwrap();
        let _ = svc.poll_events();
        let entry = svc
            .all_entries()
            .into_iter()
            .find(|e| e.title == "Task")
            .unwrap();
        let now = Now {
            date: Date::new(2026, 12, 24).unwrap(),
            time: (9, 0),
        };
        svc.op_clock_in(&file, entry.start, now).unwrap();
        let evs = svc.poll_events();
        assert!(
            evs.iter()
                .any(|e| matches!(e, ServiceEvent::ClockChanged(p) if p == &canon_path(&file))),
            "clock-in event missed: {evs:?}"
        );
        svc.op_clock_out(&file, entry.start, now).unwrap();
        let evs = svc.poll_events();
        assert!(
            evs.iter()
                .any(|e| matches!(e, ServiceEvent::ClockChanged(p) if p == &canon_path(&file))),
            "clock-out event missed: {evs:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn event_bus_replays_backlog_then_delivers_live() {
        let dir = tempdir("bus");
        let file = dir.join("tasks.org");
        std::fs::write(&file, "* NEXT Task\n").unwrap();
        let svc = test_service(&dir);
        svc.rescan_all().unwrap();
        // Backlog before any subscription: delivered on subscribe,
        // Rescanned last in its batch.
        let rx = svc.subscribe_events();
        let mut got: Vec<ServiceEvent> = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            got.push(ev);
        }
        assert!(
            matches!(got.last(), Some(ServiceEvent::Rescanned)),
            "backlog order wrong: {got:?}"
        );
        assert!(
            got.iter()
                .any(|e| matches!(e, ServiceEvent::Created(p) if p == &canon_path(&file))),
            "backlog missing Created: {got:?}"
        );
        // Live delivery without polling.
        let entry = svc
            .all_entries()
            .into_iter()
            .find(|e| e.title == "Task")
            .unwrap();
        let now = Now {
            date: Date::new(2026, 12, 24).unwrap(),
            time: (9, 0),
        };
        svc.op_clock_in(&file, entry.start, now).unwrap();
        let live = rx.try_recv().expect("live ClockChanged missed");
        assert!(
            matches!(live, ServiceEvent::ClockChanged(ref p) if p == &canon_path(&file)),
            "live event wrong: {live:?}"
        );
        svc.queue_protocol_url("org-protocol://capture?template=x".to_string());
        let live = rx.try_recv().expect("live ProtocolOpen missed");
        assert!(
            matches!(live, ServiceEvent::ProtocolOpen(ref u) if u.contains("capture")),
            "protocol event wrong: {live:?}"
        );
        // Nothing also lands in the poll backlog once subscribed.
        assert!(svc.poll_events().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
