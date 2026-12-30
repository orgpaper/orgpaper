use super::*;

impl OrgService {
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
    /// Completion values for one property from the file's
    /// `#+PROPERTY: KEY_ALL ...` declaration (whitespace-split),
    /// e.g. every `Effort_ALL` estimate. Empty when undeclared or
    /// the file cannot be read.
    pub fn property_all_values(&self, path: &Path, key: &str) -> Vec<String> {
        let Ok((text, _)) = self.read_file(path) else {
            return Vec::new();
        };
        let core = self.effective_core_config(path, &text);
        let doc = orgcst::parse_with(&text, &core.parse_config());
        let want = format!("{key}_ALL");
        for (p, _) in doc.file_properties() {
            if p.base_key().eq_ignore_ascii_case(&want) {
                return p
                    .value()
                    .split_whitespace()
                    .map(|s| s.to_string())
                    .collect();
            }
        }
        // Setup-chain merge: the document's own declaration wins
        // (above); otherwise offer the setup files' values.
        for (k, v) in &core.setup_file_properties {
            if k.eq_ignore_ascii_case(&want) {
                return v.split_whitespace().map(|s| s.to_string()).collect();
            }
        }
        Vec::new()
    }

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
}
