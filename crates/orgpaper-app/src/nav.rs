//! Pure path/text helpers for navigation UI: title truncation, sidebar
//! path shortening, home-relative display, find-file path parsing and
//! Org link construction. Kept free of GPUI so the logic is unit-tested.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

/// Split a file name into (stem, extension incl. dot). `.org_archive`
/// counts as one extension, mirroring the sidebar rendering.
pub fn split_stem_ext(name: &str) -> (String, String) {
    let lower = name.to_lowercase();
    if lower.ends_with(".org_archive") {
        let cut = name.len() - ".org_archive".len();
        return (name[..cut].to_string(), name[cut..].to_string());
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn take_chars_end(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    let start = chars.len().saturating_sub(n);
    chars[start..].iter().collect()
}

/// Window title: `"<buffer name> — Org Paper"`, with the buffer name
/// middle-truncated when it does not fit `max_chars`. The extension
/// and the `— Org Paper` suffix always stay visible; the stem keeps
/// its head (most informative start) and tail around a `…`.
pub fn middle_truncate_title(buffer_name: &str, max_chars: usize) -> String {
    let suffix = " — Org Paper";
    let full = format!("{buffer_name}{suffix}");
    if full.chars().count() <= max_chars {
        return full;
    }
    let suffix_len = suffix.chars().count();
    // Budget for the (truncated) buffer name incl. the ellipsis.
    let Some(name_budget) = max_chars.checked_sub(suffix_len) else {
        // Even the suffix alone does not fit: keep the suffix visible.
        return take_chars_end(suffix.trim_start(), max_chars);
    };
    if name_budget < 5 {
        return format!("{}{suffix}", take_chars(buffer_name, name_budget));
    }
    let (stem, ext) = split_stem_ext(buffer_name);
    let ext_len = ext.chars().count();
    let ellipsis_len = 1usize;
    // Stem budget = name budget minus extension and ellipsis.
    let stem_budget = name_budget.saturating_sub(ext_len + ellipsis_len).max(1);
    let head_len = (stem_budget * 2).div_ceil(3).max(1);
    let tail_len = stem_budget.saturating_sub(head_len);
    format!(
        "{}{}{}{ext}{suffix}",
        take_chars(&stem, head_len),
        "…",
        if tail_len > 0 {
            take_chars_end(&stem, tail_len)
        } else {
            String::new()
        }
    )
}

/// Shorten a displayed path to at most `max_chars` by hiding middle
/// components as `..N..` (N = number of hidden components). Keeps the
/// first components and the last ones; degrades gracefully to keeping
/// fewer components, and finally to middle-truncating the string.
/// The real path is never changed — display only.
pub fn shorten_path_for_width(path: &str, max_chars: usize) -> String {
    if path.chars().count() <= max_chars {
        return path.to_string();
    }
    let absolute = path.starts_with('/');
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() > 3 {
        // Try keeping k leading and m trailing components, most first.
        for keep in [(2usize, 2usize), (2, 1), (1, 2), (1, 1)] {
            let (head_n, tail_n) = keep;
            if head_n + tail_n >= parts.len() {
                continue;
            }
            let hidden = parts.len() - head_n - tail_n;
            let marker = format!("..{hidden}..");
            let mut cand = String::new();
            if absolute {
                cand.push('/');
            }
            cand.push_str(&parts[..head_n].join("/"));
            cand.push('/');
            cand.push_str(&marker);
            cand.push('/');
            cand.push_str(&parts[parts.len() - tail_n..].join("/"));
            if cand.chars().count() <= max_chars {
                return cand;
            }
        }
    }
    // Fallback: middle-truncate the whole string with `..` in the middle.
    let total = path.chars().count();
    if max_chars < 6 || total <= max_chars {
        return take_chars(path, max_chars);
    }
    let budget = max_chars - 2;
    let head = budget.div_ceil(2);
    let tail = budget - head;
    format!("{}..{}", take_chars(path, head), take_chars_end(path, tail))
}

/// File names (basenames) occurring more than once among `paths`.
/// Buffers/pins with one of these names get their parent directory
/// appended for disambiguation (`CHANGELOG.org | orgpaper-core`).
pub fn duplicated_file_names<'a>(paths: impl IntoIterator<Item = &'a Path>) -> HashSet<String> {
    let mut counts: HashMap<String, usize> = HashMap::default();
    for p in paths {
        if let Some(name) = p.file_name() {
            *counts
                .entry(name.to_string_lossy().into_owned())
                .or_default() += 1;
        }
    }
    counts
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(name, _)| name)
        .collect()
}

/// Parent directory basename for display, when `path`'s file name
/// is in `duplicated`: `Some(parent)` truncated to `max_chars`
/// characters with a trailing `..` when it does not fit. `None`
/// for unique names and for paths without a named parent (root,
/// bare file names).
pub fn duplicate_parent_label(
    path: &Path,
    duplicated: &HashSet<String>,
    max_chars: usize,
) -> Option<String> {
    let name = path.file_name()?.to_string_lossy();
    if !duplicated.contains(name.as_ref()) {
        return None;
    }
    let parent = path.parent()?.file_name()?.to_string_lossy().into_owned();
    if parent.chars().count() <= max_chars {
        return Some(parent);
    }
    if max_chars <= 2 {
        return Some(take_chars(&parent, max_chars));
    }
    Some(format!("{}..", take_chars(&parent, max_chars - 2)))
}

/// Display an absolute path through `~/` when it is inside `$HOME`.
pub fn display_home_path(path: &Path, home: &Path) -> String {
    let p = normalize_lexical(path);
    match p.strip_prefix(normalize_lexical(home)) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Lexically normalize `.` / `..` components (no filesystem access).
pub fn normalize_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Split find-file input into (directory part incl. trailing `/`,
/// partial last component). The directory part is empty when the
/// input contains no `/`.
pub fn split_input_path(input: &str) -> (String, String) {
    match input.rfind('/') {
        Some(i) => (input[..=i].to_string(), input[i + 1..].to_string()),
        None => (String::new(), input.to_string()),
    }
}

/// Resolve a find-file *directory part* (ending with `/` or empty) to
/// an absolute directory to list. `~`/`~/` is the home alias, a leading
/// `/` is absolute, anything else is relative to `base`.
pub fn resolve_dir_part(dir_part: &str, base: &Path, home: &Path) -> PathBuf {
    if dir_part.is_empty() {
        return base.to_path_buf();
    }
    if dir_part == "~/" || dir_part == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = dir_part.strip_prefix("~/") {
        return normalize_lexical(&home.join(rest));
    }
    let p = Path::new(dir_part);
    if p.is_absolute() {
        normalize_lexical(p)
    } else {
        normalize_lexical(&base.join(p))
    }
}

/// Resolve a complete typed path (file or directory) to an absolute,
/// lexically normalized path. `~/` expands to home, `/…` is absolute,
/// everything else is relative to `base`.
pub fn resolve_typed_path(input: &str, base: &Path, home: &Path) -> PathBuf {
    let t = input.trim();
    if t == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = t.strip_prefix("~/") {
        return normalize_lexical(&home.join(rest));
    }
    let p = Path::new(t);
    if p.is_absolute() {
        normalize_lexical(p)
    } else {
        normalize_lexical(&base.join(p))
    }
}

/// Directory to open for a `dired` (C-x d) target path: the
/// directory itself when `path` is one, otherwise its containing
/// directory. `None` for a bare file name with no parent. The
/// result's existence is not checked here (a nonexistent leaf
/// still yields its parent); callers validate before showing it.
pub fn dired_target_dir(path: &Path) -> Option<PathBuf> {
    if path.is_dir() {
        return Some(path.to_path_buf());
    }
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_path_buf())
}

/// C-w in find-file: delete the last path component. Works on a
/// partial (not yet existing) component too — everything after the
/// previous `/` goes. `~/org/no` -> `~/org/`, `~/org/` -> `~/`,
/// `~/` -> ``, `/org` -> `/`, `` -> ``.
pub fn kill_path_component(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let trimmed = input.trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new(); // was "/" (or all slashes)
    }
    match trimmed.rfind('/') {
        Some(i) => trimmed[..=i].to_string(),
        None => String::new(),
    }
}

/// Lexical relative path from `from_dir` to `to_path` (both absolute
/// preferred; falls back to `to_path` unchanged when they have no
/// common root). Used to build Org links for dropped files.
pub fn relative_path(from_dir: &Path, to_path: &Path) -> PathBuf {
    let from: Vec<String> = from_dir
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let to: Vec<String> = to_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let mut common = 0;
    while common < from.len() && common < to.len() && from[common] == to[common] {
        common += 1;
    }
    // No common component at all (different roots): use the full path.
    if common == 0 && !from.is_empty() && !to.is_empty() && from_dir.is_absolute() {
        // Still expressible via `../..`, keep it relative.
    }
    let mut out = PathBuf::new();
    for _ in common..from.len() {
        out.push("..");
    }
    for comp in &to[common..] {
        out.push(comp);
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// Percent-encode characters that would break Org bracket-link syntax
/// (spaces, brackets, backslash, controls) for use inside `[[…]]`.
pub fn encode_link_target(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '[' => out.push_str("%5B"),
            ']' => out.push_str("%5D"),
            '\\' => out.push_str("%5C"),
            c if c.is_control() => {
                out.push_str(&format!("%{:02X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Build an Org link for a dropped file. Images get a bare file
/// link; other files get a description (the stem). Targets are
/// `./`-prefixed when relative (bare paths would be fuzzy heading
/// searches in Org) and `file:`-prefixed when absolute.
pub fn org_link_for_file(source_file: Option<&Path>, file: &Path) -> String {
    let (target_raw, relative) = match source_file.and_then(Path::parent) {
        Some(dir) => (relative_path(dir, file).display().to_string(), true),
        None => (file.display().to_string(), false),
    };
    let encoded = encode_link_target(&target_raw);
    let target = if relative {
        if target_raw.starts_with("../") || target_raw == ".." {
            encoded
        } else {
            format!("./{encoded}")
        }
    } else {
        format!("file:{encoded}")
    };
    if orgpaper_core::link::is_image_path(&file.to_string_lossy()) {
        return format!("[[{target}]]");
    }
    let desc: String = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.display().to_string())
        .chars()
        .filter(|c| *c != '[' && *c != ']')
        .collect();
    if desc.is_empty() {
        format!("[[{target}]]")
    } else {
        format!("[[{target}][{desc}]]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_keeps_suffix_and_extension() {
        let t = middle_truncate_title("a-very-long-buffer-name-for-testing.org", 40);
        assert!(t.ends_with(" — Org Paper"), "{t}");
        assert!(t.contains(".org —"), "{t}");
        assert_eq!(t.chars().count(), 40, "{t}");
        let short = middle_truncate_title("inbox.org", 40);
        assert_eq!(short, "inbox.org — Org Paper");
        let exact = middle_truncate_title("abcdefghij.org", 26);
        assert_eq!(exact, "abcdefghij.org — Org Paper");
    }

    #[test]
    fn title_tiny_budget_keeps_suffix() {
        let t = middle_truncate_title("something.org", 16);
        assert!(t.ends_with("Org Paper"), "{t}");
        assert!(t.chars().count() <= 16, "{t}");
    }

    #[test]
    fn shorten_path_middle() {
        let p = "/Users/judaew/wrk/github.com/orgpaper/orgpaper/crates";
        let s = shorten_path_for_width(p, 35);
        assert!(s.chars().count() <= 35, "{s}");
        assert!(s.contains("..3.."), "{s}");
        assert!(s.starts_with("/Users"), "{s}");
        assert!(s.ends_with("crates"), "{s}");
        // Short paths untouched.
        assert_eq!(shorten_path_for_width("~/org", 35), "~/org");
        // Width-driven: narrower budget hides more.
        let narrow = shorten_path_for_width(p, 24);
        assert!(narrow.chars().count() <= 24, "{narrow}");
    }

    #[test]
    fn find_path_resolution() {
        let home = Path::new("/Users/u");
        let base = Path::new("/Users/u/org");
        assert_eq!(
            resolve_dir_part("~/", base, home),
            PathBuf::from("/Users/u")
        );
        assert_eq!(
            resolve_dir_part("~/org/", base, home),
            PathBuf::from("/Users/u/org")
        );
        assert_eq!(resolve_dir_part("/", base, home), PathBuf::from("/"));
        assert_eq!(
            resolve_dir_part("", base, home),
            PathBuf::from("/Users/u/org")
        );
        assert_eq!(
            resolve_dir_part("notes/", base, home),
            PathBuf::from("/Users/u/org/notes")
        );
        assert_eq!(
            resolve_typed_path("~/org/x.org", base, home),
            PathBuf::from("/Users/u/org/x.org")
        );
        assert_eq!(
            resolve_typed_path("/etc/hosts", base, home),
            PathBuf::from("/etc/hosts")
        );
        assert_eq!(
            resolve_typed_path("../shared/y.org", base, home),
            PathBuf::from("/Users/u/shared/y.org")
        );
        assert_eq!(
            display_home_path(Path::new("/Users/u/org/a.org"), home),
            "~/org/a.org"
        );
        assert_eq!(
            display_home_path(Path::new("/etc/hosts"), home),
            "/etc/hosts"
        );
        assert_eq!(display_home_path(home, home), "~");
    }

    #[test]
    fn dired_target_dir_cases() {
        // A directory opens itself; a file (existing or not) opens
        // its containing directory.
        let dir = std::env::temp_dir();
        assert_eq!(dired_target_dir(&dir), Some(dir.clone()));
        assert_eq!(
            dired_target_dir(&dir.join("no-such-file.org")),
            Some(dir.clone())
        );
        assert_eq!(
            dired_target_dir(Path::new("/etc/hosts")),
            Some(PathBuf::from("/etc"))
        );
        assert_eq!(dired_target_dir(Path::new("/")), Some(PathBuf::from("/")));
        assert_eq!(dired_target_dir(Path::new("a.org")), None);
    }

    #[test]
    fn kill_component_cases() {
        assert_eq!(kill_path_component("~/org/not"), "~/org/");
        assert_eq!(kill_path_component("~/org/"), "~/");
        assert_eq!(kill_path_component("~/"), "");
        assert_eq!(kill_path_component("/org"), "/");
        assert_eq!(kill_path_component("/"), "");
        assert_eq!(kill_path_component(""), "");
        assert_eq!(kill_path_component("plain"), "");
        assert_eq!(kill_path_component("~/org/notes/deep"), "~/org/notes/");
    }

    #[test]
    fn split_input_cases() {
        assert_eq!(split_input_path("~/org/no"), ("~/org/".into(), "no".into()));
        assert_eq!(split_input_path("~/org/"), ("~/org/".into(), "".into()));
        assert_eq!(split_input_path("plain"), ("".into(), "plain".into()));
        assert_eq!(split_input_path("/"), ("/".into(), "".into()));
    }

    #[test]
    fn relative_and_link_encoding() {
        let base = Path::new("/Users/u/org");
        assert_eq!(
            relative_path(base, Path::new("/Users/u/org/img/a b.png")),
            PathBuf::from("img/a b.png")
        );
        assert_eq!(
            relative_path(base, Path::new("/Users/u/shared/x.org")),
            PathBuf::from("../shared/x.org")
        );
        let link = org_link_for_file(
            Some(Path::new("/Users/u/org/a.org")),
            Path::new("/Users/u/org/img/my pic].png"),
        );
        assert_eq!(link, "[[./img/my%20pic%5D.png]]", "{link}");
        let abs = org_link_for_file(None, Path::new("/tmp/f ile.org"));
        assert_eq!(abs, "[[file:/tmp/f%20ile.org][f ile]]", "{abs}");
    }

    #[test]
    fn duplicated_names_get_parent_label() {
        let paths = [
            PathBuf::from("/wk/orgpaper-core/CHANGELOG.org"),
            PathBuf::from("/wk/orgpaper/CHANGELOG.org"),
            PathBuf::from("/wk/orgpaper/README.org"),
        ];
        let dup = duplicated_file_names(paths.iter().map(PathBuf::as_path));
        assert!(dup.contains("CHANGELOG.org"));
        assert!(!dup.contains("README.org"));
        // Duplicated: parent basename appended.
        assert_eq!(
            duplicate_parent_label(&paths[0], &dup, 40).as_deref(),
            Some("orgpaper-core")
        );
        assert_eq!(
            duplicate_parent_label(&paths[1], &dup, 40).as_deref(),
            Some("orgpaper")
        );
        // Unique name: no label.
        assert_eq!(duplicate_parent_label(&paths[2], &dup, 40), None);
        // Too-long parent truncates with a trailing "..".
        let long = duplicate_parent_label(&paths[0], &dup, 10).unwrap();
        assert_eq!(long, "orgpaper..");
        assert_eq!(long.chars().count(), 10);
        // Root-level file has no named parent to show.
        let root_dup: HashSet<String> = ["x.org".to_string()].into_iter().collect();
        assert_eq!(
            duplicate_parent_label(Path::new("/x.org"), &root_dup, 40),
            None
        );
    }
}
