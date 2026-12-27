//! Safe file writes: the user's `.org` files are the source of truth and
//! Emacs may edit them concurrently.
//!
//! Rules (from the project spec):
//! - re-hash before writing; a mismatch is a CONFLICT, never an overwrite;
//! - an Emacs lock symlink `.#file` in the directory refuses the write;
//! - a symlinked file is written through to its target (the link is kept);
//! - a hardlinked file (`nlink > 1`) is written in place;
//! - otherwise: temp file in the same directory + fsync + rename +
//!   fsync(directory), preserving permissions.

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug)]
pub enum WriteError {
    Conflict {
        path: PathBuf,
        expected: u64,
        actual: u64,
    },
    LockedByEmacs {
        lock: PathBuf,
    },
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::Conflict { path, .. } => {
                write!(f, "conflict: {} changed on disk", path.display())
            }
            WriteError::LockedByEmacs { lock } => {
                write!(f, "locked by Emacs: {}", lock.display())
            }
            WriteError::Io { path, source } => {
                if let Some(code) = source.raw_os_error() {
                    // "os error 13: permission denied: /path" — code first, short.
                    write!(f, "os error {code}: {}: {}", source.kind(), path.display())
                } else {
                    write!(f, "{}: {}", source, path.display())
                }
            }
        }
    }
}

impl std::error::Error for WriteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            WriteError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

pub type WriteResult<T> = Result<T, WriteError>;

fn io_err(path: &Path, e: std::io::Error) -> WriteError {
    WriteError::Io {
        path: path.to_path_buf(),
        source: e,
    }
}

/// xxh3-64 of the raw file bytes (content hash used by index and writes).
pub fn hash_bytes(bytes: &[u8]) -> u64 {
    xxhash_rust::xxh3::xxh3_64(bytes)
}

pub fn hash_text(text: &str) -> u64 {
    hash_bytes(text.as_bytes())
}

pub fn hash_file(path: &Path) -> WriteResult<u64> {
    let bytes = std::fs::read(path).map_err(|e| io_err(path, e))?;
    Ok(hash_bytes(&bytes))
}

pub fn read_text(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// The parent directory of `path` when it does not exist (the path
/// has a non-empty parent that `exists()` reports missing), so a
/// save into it would fail. Mirrors the Emacs `basic-save-buffer`
/// check that prompts to create the directory before writing.
/// `None` when the parent exists (even as a non-directory — the
/// subsequent write reports that) or there is no parent to create.
pub fn missing_parent_dir(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    if parent.as_os_str().is_empty() {
        return None;
    }
    if parent.exists() {
        None
    } else {
        Some(parent.to_path_buf())
    }
}

fn emacs_lock_for(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    let name = path.file_name()?.to_string_lossy();
    let lock = dir.join(format!(".#{name}"));
    // Emacs creates the lock as a symlink (possibly dangling): presence of
    // the directory entry is what matters.
    if lock.symlink_metadata().is_ok() {
        Some(lock)
    } else {
        None
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn current_permissions(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).ok().map(|m| m.permissions().mode())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

#[cfg(unix)]
fn set_permissions(path: &Path, mode: u32) -> WriteResult<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|e| io_err(path, e))
}

#[cfg(not(unix))]
fn set_permissions(_path: &Path, _mode: u32) -> WriteResult<()> {
    Ok(())
}

fn fsync_dir(dir: &Path) {
    if let Ok(f) = std::fs::File::open(dir) {
        let _ = f.sync_all();
    }
}

fn write_in_place(path: &Path, content: &str) -> WriteResult<()> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(|e| io_err(path, e))?;
    f.write_all(content.as_bytes())
        .map_err(|e| io_err(path, e))?;
    f.sync_all().map_err(|e| io_err(path, e))?;
    Ok(())
}

fn write_via_temp_rename(path: &Path, content: &str) -> WriteResult<()> {
    let dir = path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".orgpaper-tmp-{}-{n}", std::process::id()));
    {
        // Errors are reported against the destination file, not the
        // temp staging name: a read-only directory otherwise echoes
        // ".orgpaper-tmp-<pid>-<n>: Permission denied", which names
        // neither the file the user tried to write nor why.
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| io_err(path, e))?;
        f.write_all(content.as_bytes()).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            io_err(path, e)
        })?;
        f.sync_all().map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            io_err(path, e)
        })?;
    }
    if let Some(mode) = current_permissions(path) {
        if let Err(e) = set_permissions(&tmp, mode) {
            let _ = std::fs::remove_file(&tmp);
            return Err(match e {
                WriteError::Io { source, .. } => io_err(path, source),
                other => other,
            });
        }
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        io_err(path, e)
    })?;
    fsync_dir(&dir);
    Ok(())
}

/// Write `content` to `path` if its current hash still equals
/// `expected_hash` (when given). Returns the new content hash.
pub fn write_file(path: &Path, content: &str, expected_hash: Option<u64>) -> WriteResult<u64> {
    // Resolve symlinks to their target (the link itself is never replaced).
    let target: PathBuf = match std::fs::symlink_metadata(path) {
        Ok(md) if md.file_type().is_symlink() => {
            std::fs::canonicalize(path).map_err(|e| io_err(path, e))?
        }
        _ => path.to_path_buf(),
    };

    if let Some(lock) = emacs_lock_for(&target) {
        return Err(WriteError::LockedByEmacs { lock });
    }

    if target.exists() {
        if let Some(expected) = expected_hash {
            let actual = hash_file(&target)?;
            if actual != expected {
                return Err(WriteError::Conflict {
                    path: path.to_path_buf(),
                    expected,
                    actual,
                });
            }
        }
    }

    #[cfg(unix)]
    let hardlinked = {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(&target)
            .map(|m| m.nlink() > 1)
            .unwrap_or(false)
    };
    #[cfg(not(unix))]
    let hardlinked = false;

    if hardlinked {
        write_in_place(&target, content)?;
    } else {
        write_via_temp_rename(&target, content)?;
    }
    Ok(hash_text(content))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("orgpaper-fsio-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_and_conflict() {
        let dir = tempdir("conflict");
        let p = dir.join("a.org");
        let h = write_file(&p, "* One\n", None).unwrap();
        assert_eq!(read_text(&p).unwrap(), "* One\n");
        // Stale expected hash -> conflict.
        let err = write_file(&p, "* Two\n", Some(12345)).unwrap_err();
        assert!(matches!(err, WriteError::Conflict { .. }), "{err}");
        // Correct hash -> ok.
        write_file(&p, "* Two\n", Some(h)).unwrap();
        assert_eq!(read_text(&p).unwrap(), "* Two\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn unwritable_dir_error_names_the_destination_not_the_temp() {
        // A read-only directory fails at temp creation; the error
        // must name the file the user tried to write, with the OS
        // reason, not the ".orgpaper-tmp-*" staging name.
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir("readonly");
        let p = dir.join("a.org");
        write_file(&p, "* One\n", None).unwrap();
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555));
        let probe = dir.join(".probe");
        let blocked = std::fs::write(&probe, "").is_err();
        let err = write_file(&p, "* Two\n", None).unwrap_err();
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755));
        let _ = std::fs::remove_dir_all(&dir);
        if !blocked {
            return; // running as root: permissions do not block
        }
        let msg = err.to_string();
        // os error code first, then the destination path (never the
        // temp staging file name).
        assert!(msg.contains("os error 13"), "{msg}");
        assert!(msg.contains("a.org"), "{msg}");
        assert!(!msg.contains(".orgpaper-tmp"), "{msg}");
    }

    #[test]
    fn symlink_target_written_link_kept() {
        let dir = tempdir("symlink");
        let target = dir.join("real.org");
        std::fs::write(&target, "* Real\n").unwrap();
        let link = dir.join("link.org");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        write_file(&link, "* Updated\n", None).unwrap();
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "* Updated\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hardlink_written_in_place() {
        let dir = tempdir("hardlink");
        let a = dir.join("a.org");
        let b = dir.join("b.org");
        std::fs::write(&a, "* A\n").unwrap();
        std::fs::hard_link(&a, &b).unwrap();
        let inode_before = {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                std::fs::metadata(&a).unwrap().ino()
            }
            #[cfg(not(unix))]
            {
                0
            }
        };
        write_file(&a, "* Changed\n", None).unwrap();
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "* Changed\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(std::fs::metadata(&a).unwrap().ino(), inode_before);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_parent_dir_cases() {
        let dir = tempdir("missingparent");
        // Existing parent: nothing missing.
        assert_eq!(missing_parent_dir(&dir.join("a.org")), None);
        // Missing parent (and grandparent): the full parent path.
        let nested = dir.join("new/sub/a.org");
        assert_eq!(
            missing_parent_dir(&nested),
            Some(dir.join("new/sub")),
            "{nested:?}"
        );
        std::fs::create_dir_all(dir.join("new/sub")).unwrap();
        assert_eq!(missing_parent_dir(&nested), None);
        // Bare file name and filesystem root have no directory to create.
        assert_eq!(missing_parent_dir(Path::new("a.org")), None);
        assert_eq!(missing_parent_dir(Path::new("/a.org")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn emacs_lock_refuses() {
        let dir = tempdir("lock");
        let p = dir.join("a.org");
        std::fs::write(&p, "* A\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("user@host.123", dir.join(".#a.org")).unwrap();
        let err = write_file(&p, "* B\n", None).unwrap_err();
        assert!(matches!(err, WriteError::LockedByEmacs { .. }), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
