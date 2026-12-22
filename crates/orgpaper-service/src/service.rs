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
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use orgpaper_core::agenda::{AgendaItem, AgendaKind, AgendaView, agenda as core_agenda};
use orgpaper_core::capture::{CaptureCtx, CaptureTarget, expand as expand_capture, insert_capture};
use orgpaper_core::config::CoreConfig;
use orgpaper_core::date::{Date, DateTime};
use orgpaper_core::link::{Resolution, classify_link_for};
use orgpaper_core::model::{Entry, EntryRef, parse_entries};
use orgpaper_core::ops::{Edited, Now, OpError};
use orgpaper_core::spell::SpellChecker as _;

use crate::config::{AppConfig, Locations, load_config, path_is_org};
use crate::fsio::{self, WriteError};
use crate::index::Index;
use crate::spell::SpellService;
use crate::watcher::{WatcherHandle, spawn_watcher};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceEvent {
    /// A file changed on disk outside our own writes (reindexed already).
    ExternalChange(PathBuf),
    /// A file was deleted from disk (removed from the index).
    Removed(PathBuf),
    /// Full index (re)scan finished.
    Rescanned,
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
    /// "Sched.:" (overdue), or "" for plain events/TODO list rows.
    pub label: String,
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

pub struct OrgService {
    /// RwLock so the settings file (`init.org`) can be reloaded live
    /// after the user saves it, without restarting the app.
    config: RwLock<AppConfig>,
    locations: Locations,
    platform: Box<dyn orgpaper_platform::Platform>,
    index: Arc<Index>,
    spell: Mutex<SpellService>,
    watcher_rx: Mutex<Option<mpsc::Receiver<Vec<PathBuf>>>>,
    _watcher: Mutex<Option<WatcherHandle>>,
    known_dirty: Mutex<HashSet<PathBuf>>,
    /// Minibuffer frecency stats (prescient-style): key (`cmd:<name>`,
    /// `file:<path>`, `dir:<path>`) -> (decayed count, last use unix).
    frecency: Mutex<HashMap<String, (f64, i64)>>,
    /// Set only when this launch created `init.org` (first run):
    /// the welcome document written next to it, to open at startup.
    first_run_welcome: Option<PathBuf>,
}

impl OrgService {
    pub fn new(locations: Locations) -> Result<OrgService, String> {
        // A run that finds no init.org is the first run: load_config
        // generates it, and we add + pin + open welcome.org next to it.
        let first_run = !locations.init_file.exists();
        let config = load_config(&locations)?;
        locations.ensure_dirs()?;
        let first_run_welcome = if first_run {
            Some(crate::config::ensure_first_run_files(&locations, &config)?)
        } else {
            None
        };
        let index = Arc::new(Index::open(&locations.index_db)?);
        let platform = orgpaper_platform::platform();
        let spell = SpellService::load(
            &platform.hunspell_dirs(),
            &config.spell_path,
            &locations.enchant_dir,
            &locations.spell_personal_dir,
            Some(&locations.user_dictionary),
        );
        let frecency = crate::config::load_frecency(&locations.frecency_file());
        Ok(OrgService {
            config: RwLock::new(config),
            locations,
            platform,
            index,
            spell: Mutex::new(spell),
            watcher_rx: Mutex::new(None),
            _watcher: Mutex::new(None),
            known_dirty: Mutex::new(HashSet::new()),
            frecency: Mutex::new(frecency),
            first_run_welcome,
        })
    }

    pub fn with_default_locations() -> Result<OrgService, String> {
        OrgService::new(Locations::default())
    }

    pub fn config(&self) -> RwLockReadGuard<'_, AppConfig> {
        self.config.read().unwrap_or_else(|p| p.into_inner())
    }

    /// Owned snapshot of the core config (the live one is behind a
    /// lock so `init.org` edits can reload it).
    pub fn core_config(&self) -> CoreConfig {
        self.config().core.clone()
    }

    /// Re-read the settings file and swap it in. Returns the new
    /// config so callers can re-apply theme/core settings.
    pub fn reload_config(&self) -> Result<AppConfig, String> {
        let cfg = load_config(&self.locations)?;
        // Dictionaries are reclained under the new spell_path /
        // personal locations (load diagnostics ride along and are
        // echoed by the caller).
        let spell = SpellService::load(
            &self.platform.hunspell_dirs(),
            &cfg.spell_path,
            &self.locations.enchant_dir,
            &self.locations.spell_personal_dir,
            Some(&self.locations.user_dictionary),
        );
        *self.spell.lock().unwrap_or_else(|p| p.into_inner()) = spell;
        *self.config.write().unwrap_or_else(|p| p.into_inner()) = cfg.clone();
        Ok(cfg)
    }

    pub fn locations(&self) -> &Locations {
        &self.locations
    }

    /// Welcome document to open when this launch was the first run
    /// (it created `init.org`), else `None`.
    pub fn first_run_welcome(&self) -> Option<PathBuf> {
        self.first_run_welcome.clone()
    }

    /// Effective pinned files: `pinned_docs` from `init.org` first
    /// (in their written order), then the runtime list in
    /// `pinned.txt`, minus `- ` exclusions from that file.
    pub fn pinned_docs(&self) -> Vec<PathBuf> {
        crate::config::effective_pinned_docs(&self.locations, &self.config().pinned_docs)
    }

    /// Pin/unpin one file in the runtime pinned list (`pinned.txt`,
    /// one path per line; `init.org` is never rewritten). Returns
    /// the new effective pinned list.
    pub fn set_pin(&self, path: &Path, pinned: bool) -> Result<Vec<PathBuf>, String> {
        let init_pins = self.config().pinned_docs.clone();
        crate::config::set_pin(&self.locations, &init_pins, path, pinned)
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

    // -- filesystem listing -------------------------------------------------

    /// All files under `org_dir`, sorted, Org and non-Org alike. The root
    /// is canonicalized first (`~/org` is commonly a symlink), so paths
    /// agree with index keys and watcher events.
    pub fn list_files(&self) -> Vec<FileEntry> {
        let mut out = Vec::new();
        fn walk(dir: &Path, out: &mut Vec<FileEntry>) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue; // hidden files and VCS dirs (.git, .DS_Store)
                }
                let path = entry.path();
                let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if is_dir {
                    walk(&path, out);
                } else {
                    out.push(FileEntry {
                        is_org: path_is_org(&path),
                        path,
                    });
                }
            }
        }
        walk(&canon_path(&self.config().org_dir), &mut out);
        out
    }

    /// All directories under `org_dir` (including empty ones, so the
    /// file tree can show freshly created folders), sorted.
    pub fn list_dirs(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                if entry.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                let path = entry.path();
                if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    out.push(path.clone());
                    walk(&path, out);
                }
            }
        }
        walk(&canon_path(&self.config().org_dir), &mut out);
        out.sort();
        out
    }

    /// List one directory (non-recursive): directories first, then
    /// files, each group sorted by name. Symlinks to directories
    /// count as directories; broken symlinks count as files.
    /// Permission errors surface as `Err` with a readable message.
    pub fn list_dir_entries(&self, dir: &Path) -> Result<Vec<DirEntryInfo>, String> {
        let rd =
            std::fs::read_dir(dir).map_err(|e| format!("Cannot open {}: {e}", dir.display()))?;
        let mut dirs: Vec<DirEntryInfo> = Vec::new();
        let mut files: Vec<DirEntryInfo> = Vec::new();
        for entry in rd {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            let is_dir = std::fs::metadata(&path)
                .map(|m| m.is_dir())
                .unwrap_or(false);
            let info = DirEntryInfo {
                is_org: path_is_org(&path),
                path,
                is_dir,
            };
            if is_dir {
                dirs.push(info);
            } else {
                files.push(info);
            }
        }
        let by_name =
            |a: &DirEntryInfo, b: &DirEntryInfo| a.path.file_name().cmp(&b.path.file_name());
        dirs.sort_by(by_name);
        files.sort_by(by_name);
        dirs.extend(files);
        Ok(dirs)
    }

    pub fn org_files(&self) -> Vec<PathBuf> {
        self.list_files()
            .into_iter()
            .filter(|f| f.is_org)
            .map(|f| f.path)
            .collect()
    }

    // -- indexing -----------------------------------------------------------

    /// (Re)index one file from its current disk content.
    pub fn index_file(&self, path: &Path) -> Result<usize, String> {
        let path = canon_path(path);
        let text = fsio::read_text(&path)?;
        let hash = fsio::hash_text(&text);
        self.index_text(&path, &text, hash)
    }

    pub fn index_text(&self, path: &Path, text: &str, hash: u64) -> Result<usize, String> {
        let path = canon_path(path);
        let entries = parse_entries(text, &path, &self.config().core);
        let n = entries.len();
        self.index.upsert_file(&path, hash, &entries)?;
        Ok(n)
    }

    /// Scan `org_dir`: reindex changed Org files, drop vanished ones.
    /// Returns the number of indexed entries.
    pub fn rescan_all(&self) -> Result<usize, String> {
        let on_disk: HashSet<PathBuf> = self
            .org_files()
            .into_iter()
            .map(|p| canon_path(&p))
            .collect();
        let mut total = 0usize;
        for f in &on_disk {
            let Ok(hash) = fsio::hash_file(f) else {
                continue;
            };
            if self.index.file_hash(f) != Some(hash) {
                if let Ok(n) = self.index_file(f) {
                    total += n;
                }
            }
        }
        for f in self.index.all_file_paths() {
            if !on_disk.contains(&f) {
                let _ = self.index.delete_file(&f);
            }
        }
        Ok(total)
    }

    // -- watcher --------------------------------------------------------------

    pub fn start_watcher(&self, debounce_ms: u64) -> Result<(), String> {
        if self._watcher.lock().map(|w| w.is_some()).unwrap_or(false) {
            return Ok(());
        }
        let (rx, handle) = spawn_watcher(
            self.config().org_dir.clone(),
            Duration::from_millis(debounce_ms),
        )?;
        *self.watcher_rx.lock().map_err(|_| "lock poisoned")? = Some(rx);
        *self._watcher.lock().map_err(|_| "lock poisoned")? = Some(handle);
        Ok(())
    }

    /// Drain pending watcher batches, reindexing changed files. Own writes
    /// are suppressed by the index hash comparison. The app's bridge calls
    /// this periodically and forwards the events to views.
    pub fn poll_events(&self) -> Vec<ServiceEvent> {
        let mut events = Vec::new();
        let batches: Vec<Vec<PathBuf>> = {
            let guard = match self.watcher_rx.lock() {
                Ok(g) => g,
                Err(_) => return events,
            };
            let Some(rx) = guard.as_ref() else {
                return events;
            };
            let mut acc = Vec::new();
            while let Ok(batch) = rx.try_recv() {
                acc.push(batch);
            }
            acc
        };
        let mut changed: HashSet<PathBuf> = HashSet::new();
        for b in batches {
            changed.extend(b);
        }
        for path in changed {
            if !path_is_org(&path) {
                continue;
            }
            let path = canon_path(&path);
            if !path.exists() {
                let _ = self.index.delete_file(&path);
                events.push(ServiceEvent::Removed(path));
                continue;
            }
            let Ok(hash) = fsio::hash_file(&path) else {
                continue;
            };
            if self.index.file_hash(&path) == Some(hash) {
                continue; // our own write (or no-op touch)
            }
            if self.index_file(&path).is_ok() {
                events.push(ServiceEvent::ExternalChange(path));
            }
        }
        events
    }

    // -- file read/write ------------------------------------------------------

    /// Current on-disk content hash, when the file can be read.
    pub fn disk_hash(&self, path: &Path) -> Option<u64> {
        fsio::hash_file(path).ok()
    }

    /// The parent directory of `path` when it does not exist yet
    /// (see [`fsio::missing_parent_dir`]): the save prompt asks
    /// whether to create it instead of failing the write.
    pub fn missing_parent_dir(&self, path: &Path) -> Option<PathBuf> {
        fsio::missing_parent_dir(path)
    }

    pub fn read_file(&self, path: &Path) -> Result<(String, u64), String> {
        let text = fsio::read_text(path)?;
        Ok((text.clone(), fsio::hash_text(&text)))
    }

    /// Write with conflict detection, then reindex from the written text.
    pub fn write_file(
        &self,
        path: &Path,
        text: &str,
        expected_hash: Option<u64>,
    ) -> Result<u64, WriteError> {
        let hash = fsio::write_file(path, text, expected_hash)?;
        let _ = self.index_text(path, text, hash);
        if let Ok(mut dirty) = self.known_dirty.lock() {
            dirty.remove(path);
        }
        Ok(hash)
    }

    /// Create an empty file (parent directories as needed). Errors when
    /// something already exists at `path`.
    pub fn create_file(&self, path: &Path) -> Result<(), String> {
        if path.exists() {
            return Err(format!("already exists: {}", path.display()));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        self.write_file(path, "", None)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Create a directory (parents as needed).
    pub fn create_dir(&self, path: &Path) -> Result<(), String> {
        if path.exists() {
            return Err(format!("already exists: {}", path.display()));
        }
        std::fs::create_dir_all(path).map_err(|e| format!("cannot create {}: {e}", path.display()))
    }

    /// Emacs `make-directory` with parents: create `path` and any
    /// missing parents. Returns `Ok(true)` when `path` already was
    /// a directory (no error, like Emacs), `Ok(false)` when it was
    /// created. Errors when something non-directory is in the way
    /// or creation fails.
    pub fn make_directory(&self, path: &Path) -> Result<bool, String> {
        if path.is_dir() {
            return Ok(true);
        }
        if path.symlink_metadata().is_ok() {
            return Err(format!("{} exists and is not a directory", path.display()));
        }
        std::fs::create_dir_all(path)
            .map(|()| false)
            .map_err(|e| format!("cannot create {}: {e}", path.display()))
    }

    // -- filesystem operations (rename/move/copy for Files) -------------------

    /// Rename `old` to `new` (the link itself when `old` is a symlink).
    /// Cross-device moves fall back to copy+delete.
    pub fn rename_path(&self, old: &Path, new: &Path) -> Result<PathBuf, String> {
        self.move_path(old, new)?;
        Ok(new.to_path_buf())
    }

    /// Move a file/dir/symlink to `new`, which must not already exist
    /// as a different entry handled by the caller (overwrite of a file
    /// is allowed by `fs::rename` semantics on Unix).
    pub fn move_path(&self, src: &Path, dst: &Path) -> Result<(), String> {
        if let Some(parent) = dst.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                return Err(format!(
                    "destination directory does not exist: {}",
                    parent.display()
                ));
            }
        }
        match std::fs::rename(src, dst) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
                self.copy_path(src, dst).and_then(|()| remove_path(src))
            }
            Err(e) => Err(format!(
                "cannot move {} to {}: {e}",
                src.display(),
                dst.display()
            )),
        }
    }

    /// Recursive copy preserving symlinks as symlinks.
    pub fn copy_path(&self, src: &Path, dst: &Path) -> Result<(), String> {
        let md = std::fs::symlink_metadata(src)
            .map_err(|e| format!("cannot stat {}: {e}", src.display()))?;
        if md.file_type().is_symlink() {
            #[cfg(unix)]
            {
                let target = std::fs::read_link(src)
                    .map_err(|e| format!("cannot read link {}: {e}", src.display()))?;
                std::os::unix::fs::symlink(&target, dst).map_err(|e| {
                    format!("cannot copy {} to {}: {e}", src.display(), dst.display())
                })?;
                return Ok(());
            }
            #[cfg(not(unix))]
            {
                return std::fs::copy(src, dst).map(|_| ()).map_err(|e| {
                    format!("cannot copy {} to {}: {e}", src.display(), dst.display())
                });
            }
        }
        if md.is_dir() {
            std::fs::create_dir_all(dst)
                .map_err(|e| format!("cannot create {}: {e}", dst.display()))?;
            let rd = std::fs::read_dir(src)
                .map_err(|e| format!("cannot open {}: {e}", src.display()))?;
            for entry in rd {
                let entry = entry.map_err(|e| format!("cannot read {}: {e}", src.display()))?;
                self.copy_path(&entry.path(), &dst.join(entry.file_name()))?;
            }
            Ok(())
        } else {
            std::fs::copy(src, dst)
                .map(|_| ())
                .map_err(|e| format!("cannot copy {} to {}: {e}", src.display(), dst.display()))
        }
    }

    /// Copy `src` next to itself as "<stem> copy<ext>" ("<stem> copy 2…").
    pub fn duplicate_path(&self, src: &Path) -> Result<PathBuf, String> {
        let parent = src.parent().unwrap_or_else(|| Path::new("."));
        let name = src
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "copy".to_string());
        let (stem, ext) = match name.rfind('.') {
            Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
            _ => (name.clone(), String::new()),
        };
        let mut n = 1;
        loop {
            let cand_name = if n == 1 {
                format!("{stem} copy{ext}")
            } else {
                format!("{stem} copy {n}{ext}")
            };
            let cand = parent.join(&cand_name);
            if !cand.exists() && cand.symlink_metadata().is_err() {
                self.copy_path(src, &cand)?;
                return Ok(cand);
            }
            n += 1;
        }
    }

    /// True when both paths live on the same filesystem (Unix `st_dev`).
    pub fn same_filesystem(&self, a: &Path, b: &Path) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            match (std::fs::metadata(a), std::fs::metadata(b)) {
                (Ok(ma), Ok(mb)) => ma.dev() == mb.dev(),
                _ => false,
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (a, b);
            true
        }
    }

    // -- agenda / search ------------------------------------------------------

    pub fn agenda(&self, view: AgendaView, today: Date) -> Vec<AgendaHit> {
        let cfg = self.config();
        // org-agenda-files: when configured, agenda only searches
        // those files (paths relative to org_dir unless absolute).
        let files_filter: Option<std::collections::HashSet<PathBuf>> = if cfg
            .agenda_files
            .is_empty()
        {
            None
        } else {
            Some(
                cfg.agenda_files
                    .iter()
                    .map(|f| canon_path(&resolve_org_path(&cfg.org_dir, &f.display().to_string())))
                    .collect(),
            )
        };
        let entries = self.index.all_entries();
        let items: Vec<AgendaItem> = core_agenda(&entries, view, today, &cfg.core);
        let mut category_cache: HashMap<PathBuf, Option<String>> = HashMap::new();
        items
            .into_iter()
            .filter(|it| match &files_filter {
                None => true,
                Some(set) => set.contains(&canon_path(&entries[it.entry].file)),
            })
            .map(|it| {
                let e = &entries[it.entry];
                let category = agenda_category(e, &entries, self, &mut category_cache);
                let time_label = match it.kind {
                    AgendaKind::Scheduled => e.scheduled.as_ref().and_then(fmt_ts_time),
                    AgendaKind::Deadline => e.deadline.as_ref().and_then(fmt_ts_time),
                    AgendaKind::Timestamp => e
                        .body_timestamps
                        .iter()
                        .find(|ts| ts.repeater.is_some() || ts.date_parsed() == Some(it.date))
                        .and_then(fmt_ts_time),
                    _ => None,
                };
                let label = agenda_label(e, it.kind, it.date, &cfg.core);
                AgendaHit {
                    label,
                    entry_ref: EntryRef::from_entry(e),
                    title: e.title.clone(),
                    todo: e.todo.clone(),
                    is_done: e.is_done,
                    priority_cookie: e.priority.map(|p| p.cookie()),
                    kind: it.kind,
                    date: it.date,
                    category,
                    tags: e.tags_all.clone(),
                    time_label,
                }
            })
            .collect()
    }

    pub fn search_entries(&self, query: &str) -> Vec<Entry> {
        self.index.search_entries(query)
    }

    pub fn all_entries(&self) -> Vec<Entry> {
        self.index.all_entries()
    }

    pub fn entry_by_id(&self, id: &str) -> Option<Entry> {
        self.index.entry_by_id(id)
    }

    // -- links --------------------------------------------------------------

    /// Resolve a link given its raw path part (as written after `[[`),
    /// relative to `source_file`. Links are classified by orgcst rules.
    pub fn resolve_link(&self, source_file: &Path, raw: &str) -> Resolution {
        let c = classify_link_for(raw);
        orgpaper_core::link::resolve(source_file, &c)
    }

    /// Resolve an already-classified link (the editor's shape-aware
    /// classification of the actual link node).
    pub fn resolve_classified(&self, source_file: &Path, c: &orgcst::ClassifiedLink) -> Resolution {
        orgpaper_core::link::resolve(source_file, c)
    }

    /// Resolve with the source document's `#+LINK:` abbreviations
    /// (supplied by the editor from its live parse, so unsaved
    /// definitions count).
    pub fn resolve_classified_with_abbrevs(
        &self,
        source_file: &Path,
        c: &orgcst::ClassifiedLink,
        abbrevs: &[(String, String)],
    ) -> Resolution {
        orgpaper_core::link::resolve_with_abbrevs(source_file, c, abbrevs)
    }

    /// Native OS context menu (NSMenu on macOS). See
    /// `Platform::popup_menu` for the return-value contract.
    pub fn native_menu_supported(&self) -> bool {
        self.platform.native_menu_supported()
    }

    pub fn popup_menu(&self, items: &[orgpaper_platform::NativeMenuEntry]) -> Option<Option<i32>> {
        self.platform.popup_menu(items)
    }

    pub fn open_external(&self, path: &Path) -> Result<(), String> {
        self.platform.open_external(path)
    }

    pub fn open_url(&self, url: &str) -> Result<(), String> {
        self.platform.open_url(url)
    }

    pub fn reveal(&self, path: &Path) -> Result<(), String> {
        self.platform.reveal(path)
    }

    pub fn trash(&self, path: &Path) -> Result<(), String> {
        self.platform.trash(path)
    }

    // -- structural ops on (possibly closed) files ---------------------------

    fn perform(
        &self,
        path: &Path,
        f: impl FnOnce(&str) -> Result<Edited, OpError>,
    ) -> Result<Edited, String> {
        let (text, hash) = self.read_file(path).map_err(|e| e.to_string())?;
        let edited = f(&text).map_err(|e| e.to_string())?;
        if edited.text != text {
            self.write_file(path, &edited.text, Some(hash))
                .map_err(|e| e.to_string())?;
        }
        Ok(edited)
    }

    pub fn op_set_todo(
        &self,
        path: &Path,
        start: usize,
        state: Option<&str>,
        now: Now,
    ) -> Result<Edited, String> {
        self.perform(path, |text| {
            orgpaper_core::ops::set_todo(text, path, &self.config().core, start, state, now)
        })
    }

    pub fn op_cycle_todo(&self, path: &Path, start: usize, now: Now) -> Result<Edited, String> {
        self.perform(path, |text| {
            orgpaper_core::ops::cycle_todo(text, path, &self.config().core, start, now)
        })
    }

    pub fn op_cycle_priority(
        &self,
        path: &Path,
        start: usize,
        down: bool,
    ) -> Result<Edited, String> {
        self.perform(path, |text| {
            orgpaper_core::ops::cycle_priority(text, path, &self.config().core, start, down)
        })
    }

    pub fn op_set_priority(
        &self,
        path: &Path,
        start: usize,
        priority: Option<orgpaper_core::model::Priority>,
    ) -> Result<Edited, String> {
        self.perform(path, |text| {
            orgpaper_core::ops::set_priority(text, &self.config().core, start, priority)
        })
    }

    pub fn op_set_tags(
        &self,
        path: &Path,
        start: usize,
        tags: &[String],
    ) -> Result<Edited, String> {
        self.perform(path, |text| {
            orgpaper_core::ops::set_tags(text, &self.config().core, start, tags)
        })
    }

    pub fn op_set_property(
        &self,
        path: &Path,
        start: usize,
        key: &str,
        value: Option<&str>,
    ) -> Result<Edited, String> {
        self.perform(path, |text| {
            orgpaper_core::ops::set_property(text, &self.config().core, start, key, value)
        })
    }

    pub fn op_toggle_checkbox(&self, path: &Path, offset: usize) -> Result<Edited, String> {
        self.perform(path, |text| {
            orgpaper_core::ops::toggle_checkbox(text, &self.config().core, offset)
        })
    }

    pub fn op_clock_in(&self, path: &Path, start: usize, now: Now) -> Result<Edited, String> {
        self.perform(path, |text| {
            orgpaper_core::ops::clock_in(text, &self.config().core, start, now)
        })
    }

    pub fn op_clock_out(&self, path: &Path, start: usize, now: Now) -> Result<Edited, String> {
        self.perform(path, |text| {
            orgpaper_core::ops::clock_out(text, &self.config().core, start, now)
        })
    }

    pub fn op_update_cookies(&self, path: &Path) -> Result<Edited, String> {
        self.perform(path, |text| {
            orgpaper_core::ops::update_statistics_cookies(text, &self.config().core)
        })
    }

    // -- capture --------------------------------------------------------------

    /// Expand and insert a capture template (by key from config, or an
    /// ad-hoc template). Returns the target path and cursor byte offset.
    pub fn capture_add(
        &self,
        template_key: Option<&str>,
        template: Option<&str>,
        target_file: Option<&Path>,
        target_headline: Option<&str>,
        ctx: CaptureCtx,
    ) -> Result<(PathBuf, usize), String> {
        let (tmpl, file, headline) = match template_key {
            Some(key) => {
                let t = self
                    .config()
                    .capture_templates
                    .iter()
                    .find(|t| t.key == key)
                    .cloned()
                    .ok_or_else(|| format!("no capture template with key {key}"))?;
                (
                    t.template.clone(),
                    resolve_org_path(&self.config().org_dir, &t.file),
                    t.headline.clone(),
                )
            }
            None => (
                template
                    .ok_or("capture_add needs a template key or text")?
                    .to_string(),
                target_file
                    .map(|p| p.to_path_buf())
                    .ok_or("capture_add needs a target file")?,
                target_headline.map(|s| s.to_string()),
            ),
        };
        let file = match template_key {
            Some(_) => file,
            None => file,
        };
        let mut ctx = ctx;
        self.preload_capture_files(&tmpl, &mut ctx)?;
        let expanded = expand_capture(&tmpl, &ctx).map_err(|e| e)?;
        let headline = headline.or_else(|| target_headline.map(|s| s.to_string()));
        let target = match &headline {
            Some(h) => CaptureTarget::Headline(h.clone()),
            None => CaptureTarget::Eof,
        };
        let existing = if file.exists() {
            fsio::read_text(&file)?
        } else {
            String::new()
        };
        let hash = fsio::hash_text(&existing);
        let inserted = insert_capture(&existing, &self.config().core, &target, &expanded);
        self.write_file(&file, &inserted.text, Some(hash))
            .map_err(|e| e.to_string())?;
        Ok((file, inserted.cursor))
    }

    /// The file's `#+TITLE:` keyword (before the first heading), if any.
    pub fn file_title(&self, path: &Path) -> Option<String> {
        let (text, _) = self.read_file(path).ok()?;
        let mut found = None;
        for line in text.lines() {
            let t = line.trim_start();
            if t.starts_with('*') {
                break;
            }
            if t.len() >= 7 && t[..7].eq_ignore_ascii_case("#+title") {
                found = Some(t[7..].trim().trim_matches('"').to_string());
            }
        }
        found.filter(|s| !s.is_empty())
    }

    /// Expand a named capture template without inserting: returns
    /// the expansion (with unanswered prompt names) so the UI can
    /// ask them one by one, then re-expand with answers.
    pub fn capture_expand(
        &self,
        key: &str,
        ctx: &CaptureCtx,
    ) -> Result<orgpaper_core::capture::Expanded, String> {
        let cfg = self.config();
        let t = cfg
            .capture_templates
            .iter()
            .find(|t| t.key == key)
            .ok_or_else(|| format!("no capture template with key {key}"))?;
        let mut ctx = ctx.clone();
        self.preload_capture_files(&t.template, &mut ctx)?;
        expand_capture(&t.template, &ctx).map_err(|e| e.to_string())
    }

    /// Preload every `%[file]` the template references into
    /// `ctx.files` (keyed by the path as written). Relative paths
    /// resolve against `ctx.base_dir` — the directory of the buffer
    /// capture was invoked from, set by the app — absolute paths and
    /// `~/…` always work. Any read failure aborts the whole capture
    /// (never a silent empty insertion).
    fn preload_capture_files(&self, template: &str, ctx: &mut CaptureCtx) -> Result<(), String> {
        let mut i = 0usize;
        while i < template.len() {
            if template[i..].starts_with("\\%") {
                i += 2;
                continue;
            }
            if template[i..].starts_with("%[") {
                let Some(rel) = template[i + 2..].find(']') else {
                    return Err("unterminated %[…] in capture template".into());
                };
                let path = &template[i + 2..i + 2 + rel];
                if !ctx.files.contains_key(path) {
                    let resolved = if let Some(rest) = path.strip_prefix("~/") {
                        let home = std::env::var_os("HOME")
                            .filter(|v| !v.is_empty())
                            .map(PathBuf::from)
                            .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
                            .ok_or_else(|| {
                                format!("cannot expand ~ in %[{path}]: no home directory")
                            })?;
                        home.join(rest)
                    } else if Path::new(path).is_absolute() {
                        PathBuf::from(path)
                    } else {
                        let base = ctx.base_dir.clone().ok_or_else(|| {
                            format!(
                                "relative %[{path}] needs a capture base directory (invoke capture from a file buffer)"
                            )
                        })?;
                        base.join(path)
                    };
                    let content = fsio::read_text(&resolved).map_err(|e| {
                        format!("cannot read %[{path}] ({}): {e}", resolved.display())
                    })?;
                    ctx.files.insert(path.to_string(), content);
                }
                i += 2 + rel + 1;
                continue;
            }
            i += template[i..]
                .chars()
                .next()
                .map(|c| c.len_utf8())
                .unwrap_or(1);
        }
        Ok(())
    }

    // -- archive / refile -------------------------------------------------------

    /// Archive file for `file` per its `#+ARCHIVE:` line (default
    /// `<file>_archive`), plus an optional heading part after `::`.
    pub fn archive_target(&self, file: &Path, file_text: &str) -> (PathBuf, Option<String>) {
        let doc = orgcst::parse_with(file_text, &self.config().core.parse_config());
        let loc = doc.archive_location().map(|s| s.trim().to_string());
        let (pattern, heading) = match loc {
            Some(v) => match v.split_once("::") {
                Some((pat, head)) => (
                    pat.to_string(),
                    Some(head.trim().to_string()).filter(|h| !h.is_empty()),
                ),
                None => (v, None),
            },
            None => ("%s_archive".to_string(), None),
        };
        let full_name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let pattern = pattern.replace("%s", &full_name);
        let path = if Path::new(&pattern).is_absolute() {
            PathBuf::from(pattern)
        } else {
            file.parent()
                .map(|d| d.join(&pattern))
                .unwrap_or_else(|| PathBuf::from(pattern))
        };
        (path, heading)
    }

    pub fn archive_entry(&self, path: &Path, start: usize, now: Now) -> Result<PathBuf, String> {
        let (text, hash) = self.read_file(path)?;
        let outcome = orgpaper_core::ops::archive_subtree(
            text.as_str(),
            path,
            &self.config().core,
            start,
            now,
        )
        .map_err(|e| e.to_string())?;
        let (archive_path, _heading) = self.archive_target(path, &text);
        self.write_file(path, &outcome.remaining, Some(hash))
            .map_err(|e| e.to_string())?;
        let existing = if archive_path.exists() {
            fsio::read_text(&archive_path)?
        } else {
            String::new()
        };
        let ahash = fsio::hash_text(&existing);
        let mut combined = existing.clone();
        if !combined.is_empty() && !combined.ends_with("\n\n") {
            if combined.ends_with('\n') {
                combined.push('\n');
            } else {
                combined.push_str("\n\n");
            }
        }
        combined.push_str(&outcome.archived);
        self.write_file(&archive_path, &combined, Some(ahash))
            .map_err(|e| e.to_string())?;
        Ok(archive_path)
    }

    /// Move the entry at `start` in `src` under `dest_headline` (or to the
    /// end of `dest` when `None`), releveling as Org does on refile.
    pub fn refile_entry(
        &self,
        src: &Path,
        start: usize,
        dest: &Path,
        dest_headline: Option<&str>,
        now: Now,
    ) -> Result<(), String> {
        let (src_text, src_hash) = self.read_file(src)?;
        let entries = parse_entries(&src_text, src, &self.config().core);
        let entry = entries
            .iter()
            .find(|e| e.start == start)
            .ok_or_else(|| format!("no entry at byte {start}"))?
            .clone();
        let subtree = src_text[entry.start..entry.subtree_end].to_string();

        let (dest_text, dest_hash) = self.read_file(dest)?;
        let dest_entries = parse_entries(&dest_text, dest, &self.config().core);
        let (insert_at, level) = match dest_headline {
            Some(title) => {
                let found = dest_entries
                    .iter()
                    .find(|e| e.title.eq_ignore_ascii_case(title))
                    .ok_or_else(|| format!("destination headline {title} not found"))?;
                (found.subtree_end, found.level + 1)
            }
            None => (dest_text.len(), 1),
        };
        let releveled = orgpaper_core::ops::relevel_text(&subtree, &self.config().core, level)
            .map_err(|e| e.to_string())?;
        let mut prefix = dest_text[..insert_at].to_string();
        while prefix.ends_with("\n\n") {
            prefix.pop();
        }
        let mut new_dest = String::with_capacity(prefix.len() + releveled.len());
        new_dest.push_str(&prefix);
        if !prefix.is_empty() && !prefix.ends_with("\n\n") {
            new_dest.push('\n');
        }
        new_dest.push_str(&releveled);
        new_dest.push_str(&dest_text[insert_at..]);

        if src == dest {
            // Same-file move: rebuild in one write by removing the source
            // span from the already-inserted text is fragile with shifting
            // offsets; use core archive for removal then re-insert.
            let outcome = orgpaper_core::ops::archive_subtree(
                &src_text,
                src,
                &self.config().core,
                start,
                now,
            )
            .map_err(|e| e.to_string())?;
            let _ = new_dest;
            // Recompute destination against remaining text.
            let dest_entries2 = parse_entries(&outcome.remaining, dest, &self.config().core);
            let (insert_at2, level2) = match dest_headline {
                Some(title) => {
                    let found = dest_entries2
                        .iter()
                        .find(|e| e.title.eq_ignore_ascii_case(title))
                        .ok_or_else(|| format!("destination headline {title} not found"))?;
                    (found.subtree_end, found.level + 1)
                }
                None => (outcome.remaining.len(), 1),
            };
            let releveled2 =
                orgpaper_core::ops::relevel_text(&subtree, &self.config().core, level2)
                    .map_err(|e| e.to_string())?;
            let mut prefix2 = outcome.remaining[..insert_at2].to_string();
            while prefix2.ends_with("\n\n") {
                prefix2.pop();
            }
            let mut final_text = String::new();
            final_text.push_str(&prefix2);
            if !prefix2.is_empty() && !prefix2.ends_with("\n\n") {
                final_text.push('\n');
            }
            final_text.push_str(&releveled2);
            final_text.push_str(&outcome.remaining[insert_at2..]);
            self.write_file(src, &final_text, Some(src_hash))
                .map_err(|e| e.to_string())?;
            return Ok(());
        }

        self.write_file(dest, &new_dest, Some(dest_hash))
            .map_err(|e| e.to_string())?;
        let outcome =
            orgpaper_core::ops::archive_subtree(&src_text, src, &self.config().core, start, now)
                .map_err(|e| e.to_string())?;
        self.write_file(src, &outcome.remaining, Some(src_hash))
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // -- spellcheck -------------------------------------------------------------

    pub fn spellcheck_text(
        &self,
        text: &str,
        langs: &[orgpaper_core::spell::LanguageId],
    ) -> Vec<orgpaper_core::spell::Misspelling> {
        match self.spell.lock() {
            Ok(guard) => {
                orgpaper_core::spell::spellcheck_text(text, &self.config().core, langs, &*guard)
            }
            Err(_) => Vec::new(),
        }
    }

    /// Like [`Self::spellcheck_text`] but over an already-parsed
    /// document, so callers that just parsed `text` (decorations)
    /// do not pay for a second full parse. `langs` are the buffer's
    /// concrete active dictionary ids (see [`Self::spell_resolve`]).
    pub fn spellcheck_document(
        &self,
        text: &str,
        doc: &orgcst::Document,
        langs: &[orgpaper_core::spell::LanguageId],
    ) -> Vec<orgpaper_core::spell::Misspelling> {
        match self.spell.lock() {
            Ok(guard) => orgpaper_core::spell::spellcheck_document(text, doc, langs, &*guard),
            Err(_) => Vec::new(),
        }
    }

    /// Union of suggestions across `langs` (deduped, ranked
    /// round-robin, capped at seven by the engine).
    pub fn spell_suggest(
        &self,
        word: &str,
        langs: &[orgpaper_core::spell::LanguageId],
    ) -> Vec<String> {
        match self.spell.lock() {
            Ok(c) => c.suggest(word, langs),
            Err(_) => Vec::new(),
        }
    }

    /// Add `word` to the personal dictionary for exactly `lang`.
    /// Returns false when the word was already known there.
    pub fn spell_add_word(
        &self,
        word: &str,
        lang: &orgpaper_core::spell::LanguageId,
    ) -> Result<bool, String> {
        let mut c = self.spell.lock().map_err(|_| "lock poisoned")?;
        c.add_word(word, lang)
    }

    /// Concrete dictionary ids that exist (system + personal-only).
    pub fn spell_available_languages(&self) -> Vec<orgpaper_core::spell::LanguageId> {
        match self.spell.lock() {
            Ok(c) => c.available_languages(),
            Err(_) => Vec::new(),
        }
    }

    /// Resolve requested codes for one buffer against what exists.
    pub fn spell_resolve(
        &self,
        requested: &[orgpaper_core::spell::LanguageId],
        source: orgpaper_core::spell::LanguageSource,
    ) -> orgpaper_core::spell::ResolvedLanguages {
        match self.spell.lock() {
            Ok(c) => c.resolve(requested, source),
            Err(_) => orgpaper_core::spell::ResolvedLanguages {
                requested: requested.to_vec(),
                active: Vec::new(),
                missing: requested.to_vec(),
                ambiguous: Vec::new(),
                source,
            },
        }
    }

    pub fn spell_source_annotation(&self, id: &orgpaper_core::spell::LanguageId) -> String {
        match self.spell.lock() {
            Ok(c) => c.source_annotation(id),
            Err(_) => String::new(),
        }
    }

    /// Discovery/load problems (bad explicit `spell_path` entries
    /// and friends), for the echo area and the modeline menu.
    pub fn spell_diagnostics(&self) -> Vec<crate::spell::DictionaryDiagnostic> {
        match self.spell.lock() {
            Ok(c) => c.diagnostics(),
            Err(_) => Vec::new(),
        }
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
    pub fn frecency_snapshot(&self) -> HashMap<String, (f64, i64)> {
        self.frecency
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Record one minibuffer choice: decay every count by 0.99,
    /// increment `key`, stamp it now, prune to the 1000 strongest
    /// keys, and persist (best effort — stats are a cache).
    pub fn record_frecency(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        let now = unix_now_secs();
        let path = self.locations.frecency_file();
        let mut map = self.frecency.lock().unwrap_or_else(|p| p.into_inner());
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
        let _ = crate::config::save_frecency(&path, &map);
    }

    pub fn now_datetime(&self) -> DateTime {
        let n = self.now();
        DateTime::new(n.date, Some(n.time))
    }

    pub fn mark_dirty(&self, path: &Path) {
        if let Ok(mut s) = self.known_dirty.lock() {
            s.insert(path.to_path_buf());
        }
    }
}

fn fmt_ts_time(ts: &orgpaper_core::model::TimestampData) -> Option<String> {
    let start = ts.time.as_ref()?;
    Some(match &ts.end_time {
        Some(end) => format!("{start}-{end}"),
        None => start.clone(),
    })
}

/// Agenda category for an entry: inherited `:CATEGORY:` property
/// (deepest ancestor wins), else the file's `#+CATEGORY:`, else the
/// file stem (Emacs org-agenda rules).
fn agenda_category(
    e: &Entry,
    entries: &[Entry],
    svc: &OrgService,
    cache: &mut HashMap<PathBuf, Option<String>>,
) -> String {
    let own_or_ancestor = |ent: &Entry| {
        ent.properties
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("CATEGORY"))
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    if let Some(c) = own_or_ancestor(e) {
        return c;
    }
    let mut best: Option<(usize, String)> = None;
    for a in entries {
        if a.file == e.file && a.start < e.start && a.subtree_end > e.start && a.level < e.level {
            if let Some(c) = own_or_ancestor(a) {
                if best
                    .as_ref()
                    .map(|(lvl, _)| a.level >= *lvl)
                    .unwrap_or(true)
                {
                    best = Some((a.level, c));
                }
            }
        }
    }
    if let Some((_, c)) = best {
        return c;
    }
    let file_cat = cache.entry(e.file.clone()).or_insert_with(|| {
        let Ok((text, _)) = svc.read_file(&e.file) else {
            return None;
        };
        let mut found = None;
        for line in text.lines() {
            let t = line.trim_start();
            if t.len() >= 10 && t[..10].eq_ignore_ascii_case("#+category") {
                found = Some(t[10..].trim().trim_matches('"').to_string());
            }
        }
        found
    });
    if let Some(c) = file_cat {
        return c.clone();
    }
    e.file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "General".to_string())
}

fn agenda_label(
    e: &Entry,
    kind: AgendaKind,
    date: Date,
    cfg: &orgpaper_core::config::CoreConfig,
) -> String {
    match kind {
        AgendaKind::Deadline => {
            let Some(ts) = &e.deadline else {
                return "Deadline:".to_string();
            };
            let warning = cfg.deadline_warning_days.max(0);
            let occ = orgpaper_core::agenda::occurrences_in(ts, date, date.add_days(warning));
            match occ.first() {
                Some(&occ_date) if occ_date > date => {
                    format!("In {} d.:", occ_date.to_days() - date.to_days())
                }
                _ => "Deadline:".to_string(),
            }
        }
        AgendaKind::Scheduled => {
            let Some(ts) = &e.scheduled else {
                return "Scheduled:".to_string();
            };
            match orgpaper_core::agenda::latest_on_or_before(ts, date) {
                Some(occ) if occ < date => "Sched.:".to_string(),
                _ => "Scheduled:".to_string(),
            }
        }
        _ => String::new(),
    }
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
    use crate::config::AppConfig;
    use orgpaper_core::date::Date;

    fn test_service(dir: &Path) -> OrgService {
        let mut cfg = AppConfig::default();
        cfg.org_dir = dir.to_path_buf();
        cfg.agenda_files = Vec::new(); // tests use arbitrary filenames
        // Keep the config (init.org) OUTSIDE the org tree, like real life.
        let cfg_base = dir.with_extension("cfg");
        let _ = std::fs::remove_dir_all(&cfg_base);
        let loc = Locations {
            config_file: cfg_base.join("config.toml"),
            init_file: cfg_base.join("init.org"),
            index_db: cfg_base.join("index.sqlite"),
            user_dictionary: cfg_base.join("user-dictionary.txt"),
            spell_personal_dir: cfg_base.join("spell"),
            enchant_dir: cfg_base.join("enchant"),
            welcome_file: cfg_base.join("welcome.org"),
            pinned_file: cfg_base.join("pinned.txt"),
        };
        crate::config::save_init_org(&loc, &cfg).unwrap();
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
            user_dictionary: cfg_base.join("user-dictionary.txt"),
            spell_personal_dir: cfg_base.join("spell"),
            enchant_dir: cfg_base.join("enchant"),
            welcome_file: cfg_base.join("welcome.org"),
            pinned_file: cfg_base.join("pinned.txt"),
        };
        // First run: init.org absent -> generated, welcome.org
        // written next to it, pinned, and reported for opening.
        let svc = OrgService::new(loc.clone()).unwrap();
        let welcome = cfg_base.join("welcome.org");
        assert_eq!(svc.first_run_welcome(), Some(welcome.clone()));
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
        assert_eq!(svc.first_run_welcome(), None);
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
        let (path, _cursor) = svc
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
        let (cfile, _cursor) = svc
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
        let mut cfg = AppConfig::default();
        cfg.org_dir = link.clone();
        let cfg_base = dir.with_extension("cfg");
        let _ = std::fs::remove_dir_all(&cfg_base);
        let loc = Locations {
            config_file: cfg_base.join("config.toml"),
            init_file: cfg_base.join("init.org"),
            index_db: cfg_base.join("index.sqlite"),
            user_dictionary: cfg_base.join("user-dictionary.txt"),
            spell_personal_dir: cfg_base.join("spell"),
            enchant_dir: cfg_base.join("enchant"),
            welcome_file: cfg_base.join("welcome.org"),
            pinned_file: cfg_base.join("pinned.txt"),
        };
        crate::config::save_init_org(&loc, &cfg).unwrap();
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
        let svc = test_service(&dir);
        svc.rescan_all().unwrap();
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
}
