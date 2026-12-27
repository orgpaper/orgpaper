//! SQLite entry index: a cache over the user's `.org` files, never a
//! source of truth. Rebuilt wholesale when the schema version mismatches.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use orgpaper_core::model::{Entry, Priority, TimestampData};
use rusqlite::{Connection, params};

const SCHEMA_VERSION: i64 = 6;
const SEP: char = '\u{1f}';

pub struct Index {
    conn: Mutex<Connection>,
}

fn entry_to_row(e: &Entry) -> rusqlite::Result<EntryRow> {
    Ok(EntryRow {
        file: e.file.clone(),
        start: e.start as i64,
        heading_end: e.heading_end as i64,
        subtree_end: e.subtree_end as i64,
        level: e.level as i64,
        todo: e.todo.clone(),
        is_done: e.is_done,
        commented: e.commented,
        priority: e.priority.map(|p| p.cookie()),
        title: e.title.clone(),
        tags_all: e.tags_all.join(&SEP.to_string()),
        tags_own: e.tags_own.join(&SEP.to_string()),
        scheduled: e
            .scheduled
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(to_rusqlite)?,
        deadline: e
            .deadline
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(to_rusqlite)?,
        closed: e
            .closed
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(to_rusqlite)?,
        properties: serde_json::to_string(&e.properties).map_err(to_rusqlite)?,
        properties_inherited: serde_json::to_string(&e.properties_inherited)
            .map_err(to_rusqlite)?,
        doc_priority_default: e.doc_priority_default.map(|p| p.cookie()),
        body_timestamps: serde_json::to_string(&e.body_timestamps).map_err(to_rusqlite)?,
        id: e.id.clone(),
        effort: e.effort.clone(),
        category: e.category.clone(),
        running_clock: e
            .running_clock
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(to_rusqlite)?,
    })
}

fn to_rusqlite(e: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::ToSqlConversionFailure(Box::new(e))
}

struct EntryRow {
    file: PathBuf,
    start: i64,
    heading_end: i64,
    subtree_end: i64,
    level: i64,
    todo: Option<String>,
    is_done: bool,
    commented: bool,
    priority: Option<String>,
    title: String,
    tags_all: String,
    tags_own: String,
    scheduled: Option<String>,
    deadline: Option<String>,
    closed: Option<String>,
    properties: String,
    properties_inherited: String,
    doc_priority_default: Option<String>,
    body_timestamps: String,
    id: Option<String>,
    effort: Option<String>,
    category: String,
    running_clock: Option<String>,
}

fn split_tags(s: &str) -> Vec<String> {
    if s.is_empty() {
        Vec::new()
    } else {
        s.split(SEP).map(|x| x.to_string()).collect()
    }
}

fn row_to_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    let de_ts = |opt: Option<String>| -> rusqlite::Result<Option<TimestampData>> {
        match opt {
            Some(s) => Ok(serde_json::from_str(&s).map_err(to_rusqlite)?),
            None => Ok(None),
        }
    };
    let props_json: String = r.get("properties")?;
    let inherited_json: String = r
        .get::<_, Option<String>>("properties_inherited")?
        .unwrap_or_else(|| "[]".to_string());
    Ok(Entry {
        file: PathBuf::from(r.get::<_, String>("file")?),
        start: r.get::<_, i64>("start")? as usize,
        heading_end: r.get::<_, i64>("heading_end")? as usize,
        subtree_end: r.get::<_, i64>("subtree_end")? as usize,
        level: r.get::<_, i64>("level")? as usize,
        todo: r.get("todo")?,
        is_done: r.get::<_, i64>("is_done")? != 0,
        commented: r.get::<_, i64>("commented")? != 0,
        priority: r
            .get::<_, Option<String>>("priority")?
            .and_then(|s| Priority::parse(&s)),
        title: r.get("title")?,
        tags_all: split_tags(&r.get::<_, String>("tags_all")?),
        tags_own: split_tags(&r.get::<_, String>("tags_own")?),
        scheduled: de_ts(r.get("scheduled")?)?,
        deadline: de_ts(r.get("deadline")?)?,
        closed: de_ts(r.get("closed")?)?,
        properties: serde_json::from_str(&props_json).map_err(to_rusqlite)?,
        properties_inherited: serde_json::from_str(&inherited_json).unwrap_or_default(),
        doc_priority_default: r
            .get::<_, Option<String>>("doc_priority_default")?
            .and_then(|s| Priority::parse(&s)),
        body_timestamps: serde_json::from_str(
            &r.get::<_, Option<String>>("body_timestamps")?
                .unwrap_or_else(|| "[]".to_string()),
        )
        .unwrap_or_default(),
        id: r.get("id")?,
        effort: r.get("effort")?,
        category: r.get("category").unwrap_or_default(),
        running_clock: de_ts(r.get("running_clock")?)?,
    })
}

const ENTRY_COLS: &str = "file, start, heading_end, subtree_end, level, todo, is_done, commented, priority, title, tags_all, tags_own, scheduled, deadline, closed, properties, properties_inherited, doc_priority_default, body_timestamps, id, effort, category, running_clock";

/// One FTS body-search result.
pub struct BodyHit {
    pub entry: Entry,
    /// Matched terms wrapped in `<…>`, with `...` elision.
    pub snippet: String,
    /// Byte offset of the first hit in the entry's file.
    pub offset: usize,
}

impl Index {
    pub fn open(path: &Path) -> Result<Index, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .map_err(|e| format!("cannot open index {}: {e}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )
        .map_err(|e| e.to_string())?;
        let version: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key='schema_version'",
                [],
                |r| r.get(0),
            )
            .ok();
        let current: i64 = version.and_then(|v| v.parse().ok()).unwrap_or(0);
        if current != SCHEMA_VERSION {
            conn.execute_batch(
                "DROP TABLE IF EXISTS entries;
                 DROP TABLE IF EXISTS files;
                 DROP TABLE IF EXISTS entry_tags;
                 DROP TABLE IF EXISTS entries_fts;
                 CREATE TABLE files (path TEXT PRIMARY KEY, hash INTEGER NOT NULL, mtime INTEGER NOT NULL DEFAULT 0, category TEXT, doc_title TEXT);
                 CREATE TABLE entries (
                   file TEXT NOT NULL, start INTEGER NOT NULL, heading_end INTEGER NOT NULL,
                   subtree_end INTEGER NOT NULL, level INTEGER NOT NULL, todo TEXT,
                   is_done INTEGER NOT NULL DEFAULT 0, commented INTEGER NOT NULL DEFAULT 0,
                   priority TEXT, title TEXT NOT NULL, tags_all TEXT NOT NULL DEFAULT '',
                   tags_own TEXT NOT NULL DEFAULT '', scheduled TEXT, deadline TEXT, closed TEXT,
                   properties TEXT NOT NULL DEFAULT '[]',
                   properties_inherited TEXT NOT NULL DEFAULT '[]',
                   doc_priority_default TEXT,
                   body_timestamps TEXT NOT NULL DEFAULT '[]', id TEXT, effort TEXT,
                   category TEXT NOT NULL DEFAULT '', running_clock TEXT
                 );
                 CREATE INDEX idx_entries_file ON entries(file);
                 CREATE INDEX idx_entries_id ON entries(id);
                 CREATE INDEX idx_entries_todo ON entries(todo, is_done);
                 CREATE TABLE entry_tags (file TEXT NOT NULL, start INTEGER NOT NULL, tag TEXT NOT NULL);
                 CREATE INDEX idx_tags_tag ON entry_tags(tag);
                 CREATE INDEX idx_tags_file_start ON entry_tags(file, start);
                 CREATE VIRTUAL TABLE entries_fts USING fts5(file, start, body);",
            )
            .map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES('schema_version', ?1)",
                params![SCHEMA_VERSION.to_string()],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(Index {
            conn: Mutex::new(conn),
        })
    }

    /// Replace all entries for `file`. `bodies` aligns with
    /// `entries` (own-section text for FTS; missing entries index
    /// as empty). `category` is the file's `#+CATEGORY:` and
    /// `doc_title` its `#+TITLE:`.
    pub fn upsert_file(
        &self,
        file: &Path,
        hash: u64,
        entries: &[Entry],
        bodies: &[String],
        category: Option<&str>,
        doc_title: Option<&str>,
    ) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "index lock poisoned")?;
        let file_str = file.display().to_string();
        conn.execute("BEGIN", []).map_err(|e| e.to_string())?;
        let res = (|| -> Result<(), String> {
            conn.execute(
                "INSERT OR REPLACE INTO files(path, hash, category, doc_title) VALUES(?1, ?2, ?3, ?4)",
                params![file_str, hash as i64, category, doc_title],
            )
            .map_err(|e| e.to_string())?;
            conn.execute("DELETE FROM entries WHERE file=?1", params![file_str])
                .map_err(|e| e.to_string())?;
            conn.execute("DELETE FROM entry_tags WHERE file=?1", params![file_str])
                .map_err(|e| e.to_string())?;
            conn.execute("DELETE FROM entries_fts WHERE file=?1", params![file_str])
                .map_err(|e| e.to_string())?;
            for (ei, e) in entries.iter().enumerate() {
                let row = entry_to_row(e).map_err(|e| e.to_string())?;
                conn.execute(
                    &format!(
                        "INSERT INTO entries({ENTRY_COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)"
                    ),
                    params![
                        row.file.display().to_string(),
                        row.start,
                        row.heading_end,
                        row.subtree_end,
                        row.level,
                        row.todo,
                        row.is_done as i64,
                        row.commented as i64,
                        row.priority,
                        row.title,
                        row.tags_all,
                        row.tags_own,
                        row.scheduled,
                        row.deadline,
                        row.closed,
                        row.properties,
                        row.properties_inherited,
                        row.doc_priority_default,
                        row.body_timestamps,
                        row.id,
                        row.effort,
                        row.category,
                        row.running_clock,
                    ],
                )
                .map_err(|e| e.to_string())?;
                let body = bodies.get(ei).map(|s| s.as_str()).unwrap_or("");
                conn.execute(
                    "INSERT INTO entries_fts(file, start, body) VALUES(?1, ?2, ?3)",
                    params![file_str, e.start as i64, body],
                )
                .map_err(|e| e.to_string())?;
                for tag in &e.tags_all {
                    conn.execute(
                        "INSERT INTO entry_tags(file, start, tag) VALUES(?1, ?2, ?3)",
                        params![file_str, e.start as i64, tag],
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            Ok(())
        })();
        match res {
            Ok(()) => {
                conn.execute("COMMIT", []).map_err(|e| e.to_string())?;
            }
            Err(e) => {
                let _ = conn.execute("ROLLBACK", []);
                return Err(e);
            }
        }
        Ok(())
    }

    pub fn delete_file(&self, file: &Path) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "index lock poisoned")?;
        let f = file.display().to_string();
        conn.execute("DELETE FROM files WHERE path=?1", params![f])
            .map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM entries WHERE file=?1", params![f])
            .map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM entry_tags WHERE file=?1", params![f])
            .map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM entries_fts WHERE file=?1", params![f])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// The file's `#+CATEGORY:` recorded at index time.
    pub fn file_category(&self, file: &Path) -> Option<String> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT category FROM files WHERE path=?1",
            params![file.display().to_string()],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
    }

    /// The file's `#+TITLE:` recorded at index time.
    pub fn file_title(&self, file: &Path) -> Option<String> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT doc_title FROM files WHERE path=?1",
            params![file.display().to_string()],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
    }

    /// Every indexed file's `#+TITLE:`, keyed by path (batch
    /// lookup for candidate lists and search matching).
    pub fn file_titles(&self) -> std::collections::HashMap<PathBuf, String> {
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return std::collections::HashMap::new(),
        };
        let Ok(mut stmt) = conn.prepare("SELECT path, doc_title FROM files WHERE doc_title IS NOT NULL") else {
            return std::collections::HashMap::new();
        };
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        });
        match rows {
            Ok(rows) => rows
                .filter_map(|r| r.ok())
                .map(|(p, t)| (PathBuf::from(p), t))
                .collect(),
            Err(_) => std::collections::HashMap::new(),
        }
    }

    pub fn file_hash(&self, file: &Path) -> Option<u64> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            "SELECT hash FROM files WHERE path=?1",
            params![file.display().to_string()],
            |r| r.get::<_, i64>(0),
        )
        .ok()
        .map(|h| h as u64)
    }

    pub fn all_file_paths(&self) -> Vec<PathBuf> {
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let mut stmt = match conn.prepare("SELECT path FROM files") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map(|rows| rows.filter_map(|r| r.ok()).map(PathBuf::from).collect())
            .unwrap_or_default();
        rows
    }

    /// All indexed entries (agenda/search working set).
    pub fn all_entries(&self) -> Vec<Entry> {
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let mut stmt = match conn.prepare(&format!(
            "SELECT {ENTRY_COLS} FROM entries ORDER BY file, start"
        )) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_and_then([], row_to_entry);
        match rows {
            Ok(rows) => rows.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Entries matching a free-text query: every space-separated
    /// term must appear (case-insensitively) in the heading title,
    /// a tag, the file path, or the file's `#+TITLE:`. Entries
    /// matching without needing the file title come first (stable
    /// within each tier), so heading hits outrank file-title hits.
    pub fn search_entries(&self, query: &str) -> Vec<Entry> {
        let terms: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();
        let doc_titles = self.file_titles();
        let mut tiered: Vec<(u8, Entry)> = Vec::new();
        for e in self.all_entries() {
            let title = e.title.to_lowercase();
            let doc_title = doc_titles
                .get(&e.file)
                .map(|t| t.to_lowercase())
                .unwrap_or_default();
            let file_path = e.file.display().to_string().to_lowercase();
            let in_heading = |t: &str| {
                title.contains(t)
                    || e.tags_all
                        .iter()
                        .any(|tag| tag.to_lowercase().contains(t))
                    || file_path.contains(t)
            };
            let matched = terms.iter().all(|t| in_heading(t) || doc_title.contains(t.as_str()));
            if matched {
                let tier = if terms.iter().all(|t| in_heading(t)) {
                    0
                } else {
                    1
                };
                tiered.push((tier, e));
            }
        }
        // Stable sort: (file, start) order preserved within tiers.
        tiered.sort_by_key(|(tier, _)| *tier);
        tiered.into_iter().map(|(_, e)| e).collect()
    }

    /// Full-text search over entry bodies (FTS5). Every whitespace
    /// term must match as a token prefix (partial words match, as
    /// in Emacs `org-search-view` substring search); results carry
    /// a snippet and the byte offset of the first hit in the file,
    /// ordered by (file, start) for a stable result set.
    pub fn search_body(&self, query: &str) -> Vec<BodyHit> {
        let terms: Vec<String> = query.split_whitespace().map(|s| s.to_string()).collect();
        if terms.is_empty() {
            return Vec::new();
        }
        let expr = terms
            .iter()
            .map(|t| format!("\"{}\"*", t.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" ");
        // Entry lookup first: `all_entries` takes the same lock, so
        // it must not run while the connection guard below is held.
        let mut by_key: std::collections::HashMap<(String, i64), Entry> =
            std::collections::HashMap::new();
        for e in self.all_entries() {
            by_key.insert((e.file.display().to_string(), e.start as i64), e);
        }
        let conn = match self.conn.lock() {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let mut stmt = match conn.prepare(
            "SELECT file, start, snippet(entries_fts, 2, '<', '>', '...', 12) \
             FROM entries_fts WHERE entries_fts MATCH ?1 ORDER BY file, start",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows: Vec<(String, i64, String)> = match stmt.query_map(params![expr], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) {
            Ok(rows) => rows.filter_map(|r| r.ok()).collect(),
            Err(_) => return Vec::new(),
        };
        drop(stmt);
        let mut out = Vec::new();
        for (file, start, snippet) in rows {
            let Some(entry) = by_key.get(&(file.clone(), start)).cloned() else {
                continue;
            };
            let body: String = conn
                .query_row(
                    "SELECT body FROM entries_fts WHERE file=?1 AND start=?2",
                    params![file, start],
                    |r| r.get(0),
                )
                .unwrap_or_default();
            // Byte offset of the first term occurrence (ASCII
            // case-insensitive) inside the raw body slice.
            let lower = body.to_ascii_lowercase();
            let mut at: Option<usize> = None;
            for t in &terms {
                if let Some(i) = lower.find(&t.to_ascii_lowercase()) {
                    at = Some(at.map_or(i, |a: usize| a.min(i)));
                }
            }
            let offset = entry.heading_end + at.unwrap_or(0);
            out.push(BodyHit {
                entry,
                snippet,
                offset,
            });
        }
        out
    }

    pub fn entry_by_id(&self, id: &str) -> Option<Entry> {
        let conn = self.conn.lock().ok()?;
        conn.query_row(
            &format!("SELECT {ENTRY_COLS} FROM entries WHERE id=?1 LIMIT 1"),
            params![id],
            row_to_entry,
        )
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orgpaper_core::config::CoreConfig;
    use orgpaper_core::model::parse_entries;

    #[test]
    fn index_roundtrip() {
        let dir = std::env::temp_dir().join(format!("orgpaper-idx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("index.sqlite");
        let file = dir.join("a.org");
        let src = "#+CATEGORY: work\n* TODO [#A] Ship it :work:\nSCHEDULED: <2026-12-20 Sun +1w>\nBody mentions kubernetes here.\n";
        let cfg = CoreConfig::default();
        let entries = parse_entries(src, &file, &cfg);
        let bodies: Vec<String> = entries
            .iter()
            .map(|e| src[e.heading_end..e.subtree_end].to_string())
            .collect();
        let idx = Index::open(&db).unwrap();
        idx.upsert_file(&file, 42, &entries, &bodies, Some("work"), None)
            .unwrap();
        assert_eq!(idx.file_category(&file).as_deref(), Some("work"));
        assert_eq!(idx.file_hash(&file), Some(42));
        let all = idx.all_entries();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].title, "Ship it");
        // The resolved category (file #+CATEGORY: here) round-trips
        // through the entries table (schema 6).
        assert_eq!(all[0].category, "work");
        assert_eq!(all[0].priority, Some(Priority::Letter('A')));
        assert_eq!(all[0].scheduled.as_ref().unwrap().date, "2026-12-20");
        assert_eq!(idx.search_entries("ship").len(), 1);
        assert_eq!(idx.search_entries("nope").len(), 0);
        // FTS body search finds the body-only term and positions it.
        let hits = idx.search_body("kubernetes");
        assert_eq!(hits.len(), 1);
        assert!(
            hits[0].snippet.contains("<kubernetes>"),
            "{}",
            hits[0].snippet
        );
        assert_eq!(&src[hits[0].offset..hits[0].offset + 10], "kubernetes");
        // Partial words match as token prefixes (substring-style).
        let hits = idx.search_body("kube");
        assert_eq!(hits.len(), 1);
        assert_eq!(&src[hits[0].offset..hits[0].offset + 4], "kube");
        assert_eq!(idx.search_entries("shi").len(), 1);
        idx.delete_file(&file).unwrap();
        assert!(idx.all_entries().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_matches_file_title_below_heading_hits() {
        let dir = std::env::temp_dir().join(format!("orgpaper-idx-title-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("index.sqlite");
        let idx = Index::open(&db).unwrap();
        // a.org carries the word only in its #+TITLE:; b.org in a heading.
        let a = dir.join("a.org");
        let src_a = "#+TITLE: Trip Notes\n\n* Pack\n";
        let entries_a = parse_entries(src_a, &a, &CoreConfig::default());
        idx.upsert_file(&a, 1, &entries_a, &[], None, Some("Trip Notes"))
            .unwrap();
        let b = dir.join("b.org");
        let src_b = "* Trip packing list\n";
        let entries_b = parse_entries(src_b, &b, &CoreConfig::default());
        idx.upsert_file(&b, 2, &entries_b, &[], None, None).unwrap();
        assert_eq!(idx.file_title(&a).as_deref(), Some("Trip Notes"));
        let hits = idx.search_entries("trip");
        assert_eq!(hits.len(), 2);
        // Heading hit (b.org) outranks the file-title-only hit (a.org),
        // even though file order alone would put a.org first.
        assert_eq!(hits[0].file, b);
        assert_eq!(hits[1].file, a);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
