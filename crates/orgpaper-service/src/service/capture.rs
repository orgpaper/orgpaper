use super::*;

impl OrgService {
    // -- capture --------------------------------------------------------------

    /// Expand and insert a capture template (by key from config, or an
    /// ad-hoc template). Returns the target path, cursor byte
    /// offset, and the target's text before insertion (empty when
    /// the file did not exist) for caller-side undo snapshots.
    pub fn capture_add(
        &self,
        template_key: Option<&str>,
        template: Option<&str>,
        target_file: Option<&Path>,
        target_headline: Option<&str>,
        ctx: CaptureCtx,
    ) -> Result<(PathBuf, usize, String), String> {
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
        // `capture_id = "id"`: stamp a fresh :ID: on the captured
        // entry when it has none, so it can be linked reliably.
        if self.config().capture_id == "id" {
            let core = self.effective_core_config(&file, &inserted.text);
            let entries = parse_entries(&inserted.text, &file, &core);
            if let Some(e) = entries.iter().rev().find(|e| e.start <= inserted.cursor) {
                if e.id.is_none() {
                    if let Ok(edited) = orgpaper_core::ops::set_property(
                        &inserted.text,
                        &core,
                        e.start,
                        "ID",
                        Some(&Self::new_uuid()),
                    ) {
                        let h2 = fsio::hash_text(&inserted.text);
                        let _ = self.write_file(&file, &edited.text, Some(h2));
                    }
                }
            }
        }
        Ok((file, inserted.cursor, existing))
    }

    /// The file's `#+TITLE:` keyword (before the first heading),
    /// if any. Indexed files answer from the index; other files
    /// are read head-only (up to the first heading) through a
    /// small mtime-keyed cache, so a directory listing in
    /// find-file stays cheap on every keystroke.
    pub fn file_title(&self, path: &Path) -> Option<String> {
        if let Some(t) = self.index.file_title(path) {
            return Some(t);
        }
        let Ok(meta) = std::fs::metadata(path) else {
            return None;
        };
        let (secs, nanos) = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| (d.as_secs(), d.subsec_nanos() as u64))
            .unwrap_or((0, 0));
        let stamp = (secs, nanos, meta.len());
        {
            let cache = self
                .doc_title_cache
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if let Some((cstamp, title)) = cache.get(path)
                && *cstamp == stamp
            {
                return title.clone();
            }
        }
        let title = read_head_title(path);
        let mut cache = self
            .doc_title_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        cache.insert(path.to_path_buf(), (stamp, title.clone()));
        title
    }

    /// Titles for a batch of paths (aligned with the input):
    /// indexed titles from one map lookup, the rest through
    /// [`Self::file_title`]'s cache/head-read.
    pub fn file_titles(&self, paths: &[PathBuf]) -> Vec<Option<String>> {
        let indexed = self.index.file_titles();
        paths
            .iter()
            .map(|p| match indexed.get(p) {
                Some(t) => Some(t.clone()),
                None => self.file_title(p),
            })
            .collect()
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
        // Expand `~/` before the absolute/relative decision, or a
        // `~/...` pattern would be joined under the file's directory.
        let expanded = crate::config::expand_tilde_str(&pattern);
        let path = if expanded.is_absolute() {
            expanded
        } else {
            file.parent().map(|d| d.join(&expanded)).unwrap_or(expanded)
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
        let (archive_path, heading) = self.archive_target(path, &text);
        // Everything is computed before the first write: read the
        // archive up front so a read failure leaves the source
        // untouched, then add first and remove second (see
        // `rollback_add_first` for the failure path).
        let archive_existed = archive_path.exists();
        let existing = if archive_existed {
            fsio::read_text(&archive_path)?
        } else {
            String::new()
        };
        let ahash = fsio::hash_text(&existing);
        // With a ::Heading location the archived subtree goes under
        // that headline in the archive file (created when missing);
        // without one it appends at EOF, as before.
        let combined = match &heading {
            Some(h) => orgpaper_core::capture::insert_under_heading(
                &existing,
                &self.config().core,
                h,
                &outcome.archived,
            ),
            None => {
                let mut combined = existing.clone();
                if !combined.is_empty() && !combined.ends_with("\n\n") {
                    if combined.ends_with('\n') {
                        combined.push('\n');
                    } else {
                        combined.push_str("\n\n");
                    }
                }
                combined.push_str(&outcome.archived);
                combined
            }
        };
        let written = self
            .write_file(&archive_path, &combined, Some(ahash))
            .map_err(|e| e.to_string())?;
        match self.write_file(path, &outcome.remaining, Some(hash)) {
            Ok(_) => Ok(archive_path),
            Err(e) => Err(self.rollback_add_first(
                &archive_path,
                archive_existed,
                &existing,
                written,
                path,
                &e.to_string(),
            )),
        }
    }

    /// Undo the "add" half of a two-file move after the "remove" half
    /// failed, and format the error the caller surfaces. The entry
    /// was already written to `added_path`; rollback restores its
    /// previous text (or deletes the file when the add created it,
    /// clearing its index rows too). Restoring goes through
    /// `write_file`, so the index hash is restored together with the
    /// text and the watcher does not report the rollback as an
    /// external change. When even the rollback fails, the error
    /// names both copies so the user can remove one manually.
    fn rollback_add_first(
        &self,
        added_path: &Path,
        existed_before: bool,
        original: &str,
        written_hash: u64,
        source_path: &Path,
        remove_error: &str,
    ) -> String {
        let rolled_back = if existed_before {
            self.write_file(added_path, original, Some(written_hash))
                .map(|_| ())
                .map_err(|e| e.to_string())
        } else {
            std::fs::remove_file(added_path)
                .map_err(|e| format!("cannot delete {}: {e}", added_path.display()))
                .map(|()| {
                    let _ = self.index.delete_file(added_path);
                })
        };
        match rolled_back {
            Ok(()) => format!(
                "{remove_error}; rolled back (source unchanged: {}, destination unchanged: {})",
                source_path.display(),
                added_path.display(),
            ),
            Err(rollback_error) => format!(
                "{remove_error}; entry exists in BOTH {} and {} — remove one copy manually (rollback failed: {})",
                source_path.display(),
                added_path.display(),
                rollback_error
            ),
        }
    }

    /// Move the entry at `start` in `src` under `dest_headline` (or to the
    /// end of `dest` when `None`), releveling as Org does on refile. A
    /// `dest` file that does not exist yet is created (entry at top
    /// level); a named headline that is not in an existing `dest` is
    /// an error, as the picker only offers existing headings. A
    /// cross-file move adds to `dest` first and removes from `src`
    /// second, rolling the addition back when the removal fails.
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

        // A destination that does not exist yet is created by the
        // write below (with the entry at top level), mirroring
        // `archive_entry`'s missing-archive-file handling.
        let dest_missing = !dest.exists();
        let (dest_text, dest_hash) = if dest_missing {
            (String::new(), fsio::hash_text(""))
        } else {
            self.read_file(dest)?
        };
        let dest_entries = parse_entries(&dest_text, dest, &self.config().core);

        if src == dest {
            // Same-file move: one write, so nothing to roll back.
            // Remove the source span first (in memory), then insert
            // into the remainder, whose offsets already account for
            // the removal.
            let outcome = orgpaper_core::ops::archive_subtree(
                &src_text,
                src,
                &self.config().core,
                start,
                now,
            )
            .map_err(|e| e.to_string())?;
            // Recompute destination against remaining text.
            let dest_entries2 = parse_entries(&outcome.remaining, dest, &self.config().core);
            let (insert_at2, level2) = match dest_headline {
                Some(title) => {
                    let found = dest_entries2
                        .iter()
                        .find(|e| e.title.trim() == title.trim())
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

        let (insert_at, level) = match dest_headline.filter(|_| !dest_missing) {
            Some(title) => {
                let found = dest_entries
                    .iter()
                    .find(|e| e.title.trim() == title.trim())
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

        // Compute the removal before any write, then add first and
        // remove second; a failed removal rolls the addition back
        // (see `rollback_add_first`).
        let outcome =
            orgpaper_core::ops::archive_subtree(&src_text, src, &self.config().core, start, now)
                .map_err(|e| e.to_string())?;
        let written = self
            .write_file(dest, &new_dest, Some(dest_hash))
            .map_err(|e| e.to_string())?;
        self.write_file(src, &outcome.remaining, Some(src_hash))
            .map_err(|e| {
                self.rollback_add_first(
                    dest,
                    !dest_missing,
                    &dest_text,
                    written,
                    src,
                    &e.to_string(),
                )
            })?;
        Ok(())
    }
}

/// Read only the head of `path` (through the first heading) and
/// extract its `#+TITLE:` — see [`crate::config::doc_title_from_text`].
fn read_head_title(path: &Path) -> Option<String> {
    use std::io::{BufRead, BufReader};
    let file = std::fs::File::open(path).ok()?;
    let mut head = String::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let is_heading = line.trim_start().starts_with('*');
        head.push_str(&line);
        head.push('\n');
        if is_heading {
            break;
        }
    }
    crate::config::doc_title_from_text(&head)
}
