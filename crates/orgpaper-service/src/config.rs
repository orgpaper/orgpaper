//! Application configuration and on-disk locations.
//!
//! The settings live in an Org file (`init.org` in the config dir)
//! whose `#+begin_src toml` blocks are merged into one TOML document
//! (Beorg-style): each block documents one section and edits apply
//! when the file is saved.
//!
//! Layout (via the `dirs` crate, never hardcoded):
//! config: `config_dir/orgpaper/init.org`
//! data:   `data_dir/orgpaper/index.sqlite`
//! user dictionary: next to the config file.

use std::path::{Path, PathBuf};

use orgpaper_core::config::CoreConfig;
use orgpaper_core::spell::LanguageId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    Paper,
    Graphite,
    System,
}

impl Default for ThemeChoice {
    fn default() -> Self {
        ThemeChoice::Paper
    }
}

/// Whether an interactive language change is also written to the
/// file as `#+SPELL_LANGUAGES:`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpellSaveLanguages {
    #[default]
    Ask,
    Always,
    Never,
}

/// `spell_path` setting: explicit dictionary locations, either a
/// per-language map of `.dic` files or plain path(s) (a directory
/// scanned for dictionaries, or a single `.dic` file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpellPathConfig {
    /// `{ en_US = "/path/en_US.dic", uk_UA = "/path/uk_UA.dic" }`
    /// (the default empty map renders as `spell_path = {}`).
    Map(std::collections::HashMap<String, PathBuf>),
    /// `"/path/to/dicts/"` (one entry) or `["/a/", "/b/en_US.dic"]`.
    Paths(Vec<PathBuf>),
}

impl Default for SpellPathConfig {
    fn default() -> Self {
        SpellPathConfig::Map(std::collections::HashMap::new())
    }
}

impl SpellPathConfig {
    /// Per-language explicit map (empty for the plain-paths form).
    pub fn explicit_map(&self) -> std::collections::HashMap<String, PathBuf> {
        match self {
            SpellPathConfig::Map(m) => m.clone(),
            SpellPathConfig::Paths(_) => std::collections::HashMap::new(),
        }
    }

    /// Plain dictionary paths (directory or `.dic` file), empty for
    /// the map form.
    pub fn extra_paths(&self) -> Vec<PathBuf> {
        match self {
            SpellPathConfig::Map(_) => Vec::new(),
            SpellPathConfig::Paths(p) => p.clone(),
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            SpellPathConfig::Map(m) => m.is_empty(),
            SpellPathConfig::Paths(p) => p.is_empty(),
        }
    }
}

impl Serialize for SpellPathConfig {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            // An empty map serializes as an (empty) inline table:
            // `spell_path = {}` in the rendered init.org.
            SpellPathConfig::Map(m) => m.serialize(serializer),
            SpellPathConfig::Paths(p) if p.len() == 1 => p[0].serialize(serializer),
            SpellPathConfig::Paths(p) => p.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for SpellPathConfig {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Map(std::collections::HashMap<String, PathBuf>),
            One(PathBuf),
            Many(Vec<PathBuf>),
        }
        Ok(match Repr::deserialize(deserializer)? {
            Repr::Map(m) => SpellPathConfig::Map(m),
            Repr::One(p) => SpellPathConfig::Paths(vec![p]),
            Repr::Many(p) => SpellPathConfig::Paths(p),
        })
    }
}

/// Per-section settings of an agenda command entry. All fields are
/// optional overrides of the global core settings for that section.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgendaSettingsCfg {
    #[serde(default)]
    pub dedup: Option<bool>,
    #[serde(default, rename = "warning-days")]
    pub warning_days: Option<i64>,
    /// `all | next | none` (`org-agenda-show-future-repeats`).
    #[serde(default, rename = "future-repeats")]
    pub future_repeats: Option<String>,
    #[serde(default, rename = "show-done")]
    pub show_done: Option<bool>,
}

/// One declarative agenda command (`[[agenda_command]]` tables, the
/// analogue of Emacs `org-agenda-custom-commands`). No code: only a
/// view type, a matcher string and settings. `type = "block"` with
/// `parts` builds a composite multi-section agenda.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgendaCommandCfg {
    /// Dispatcher key; empty for block parts.
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub name: Option<String>,
    /// `agenda | todo | alltodo | tags | tags-todo | search | stuck | upcoming | block`.
    #[serde(default, rename = "type")]
    pub typ: String,
    /// Matcher / keyword expression for the searching types.
    #[serde(default, rename = "match")]
    pub match_: String,
    /// Span for `agenda` sections: `day|week|fortnight|month|year` or days.
    #[serde(default)]
    pub span: Option<orgpaper_core::config::AgendaSpan>,
    /// `today | monday` anchoring for `agenda` sections.
    #[serde(default, rename = "start-day")]
    pub start_day: Option<String>,
    #[serde(default)]
    pub settings: Option<AgendaSettingsCfg>,
    /// Block parts (`[[agenda_command.parts]]`).
    #[serde(default)]
    pub parts: Vec<AgendaCommandCfg>,
}

impl AgendaCommandCfg {
    /// Display name: configured, else built from type + match.
    pub fn display_name(&self) -> String {
        if let Some(n) = &self.name {
            if !n.is_empty() {
                return n.clone();
            }
        }
        if self.match_.is_empty() {
            self.typ.clone()
        } else {
            format!("{} {}", self.typ, self.match_)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureTemplateCfg {
    /// Single-key selector used by the capture(minibuffer) UI.
    pub key: String,
    pub name: String,
    /// Target file (relative to `org_dir` unless absolute).
    pub file: String,
    #[serde(default)]
    pub headline: Option<String>,
    pub template: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    /// Root of the user's Org files. Default `~/org`.
    #[serde(default = "default_org_dir", deserialize_with = "expand_tilde")]
    pub org_dir: PathBuf,
    /// File opened at startup instead of the scratch buffer.
    #[serde(default, deserialize_with = "expand_tilde_opt")]
    pub startup_doc: Option<PathBuf>,
    /// Default directory for find-file (C-x C-f) when the active
    /// buffer has no file path (e.g. *scratch*). Default `$HOME`.
    #[serde(default = "default_find_file_dir", deserialize_with = "expand_tilde")]
    pub find_file_dir: PathBuf,
    /// Key sequence toggling the sidebar. `None` (the default) means
    /// no keybinding at all: the sidebar still toggles from the
    /// modeline button and `M-x toggle-sidebar`. Only an explicit
    /// value in `init.org` binds a key.
    #[serde(default)]
    pub sidebar_key: Option<String>,
    /// Key sequence toggling the inspector (same opt-in rule as
    /// `sidebar_key`).
    #[serde(default)]
    pub inspector_key: Option<String>,
    #[serde(default)]
    pub theme: ThemeChoice,
    /// Keybinding profile name: `emacs` (default) or `system`
    /// (Cmd on macOS, Ctrl on other platforms). See
    /// `docs/keybindings.org` in the repository for the full table.
    #[serde(default = "default_keymap")]
    pub keymap_profile: String,
    /// Start with global line numbers on (global-line-number-mode).
    #[serde(default)]
    pub line_numbers: bool,
    /// Default spellcheck languages (`spell_languages`): canonical
    /// codes like `uk_UA`, or bare `uk` for the only available
    /// dictionary of that language. Per-file `#+SPELL_LANGUAGES:`
    /// and per-buffer overrides win over this.
    #[serde(default = "default_spell_languages")]
    pub spell_languages: Vec<LanguageId>,
    /// Explicit Hunspell dictionary locations: either a map from
    /// language code to a `.dic` file (`{ en_US = "/path/en_US.dic" }`)
    /// or plain path(s) — a directory scanned for dictionaries
    /// (`"/path/to/dicts/"`, every `*.dic` in it) or a single `.dic`
    /// file. A bad explicit path is an error, never silently
    /// replaced by a discovered dictionary.
    #[serde(default)]
    pub spell_path: SpellPathConfig,
    /// What `Change languages` does after the user picks languages:
    /// ask (default), always save `#+SPELL_LANGUAGES` to the file,
    /// or never (buffer override only).
    #[serde(default)]
    pub spell_save_languages: SpellSaveLanguages,
    /// Files the agenda searches (`org-agenda-files`); relative to
    /// `org_dir` unless absolute. Defaults to inbox + agenda.
    #[serde(
        default = "default_agenda_files",
        deserialize_with = "expand_tilde_list"
    )]
    pub agenda_files: Vec<PathBuf>,
    /// Agenda toggle key sequence. `None` (the default) means no
    /// keybinding (same opt-in rule as `sidebar_key`); the agenda
    /// still opens from the modeline button and `M-x org-agenda`.
    #[serde(default)]
    pub agenda_key: Option<String>,
    #[serde(default = "default_capture_templates")]
    pub capture_templates: Vec<CaptureTemplateCfg>,
    /// Custom agenda commands (`[[agenda_command]]` tables).
    #[serde(default, rename = "agenda_command", alias = "agenda_commands")]
    pub agenda_commands: Vec<AgendaCommandCfg>,
    /// Add an `:ID:` property to captured entries (`off | id`).
    #[serde(default = "default_capture_id")]
    pub capture_id: String,
    #[serde(default, deserialize_with = "expand_tilde_list")]
    pub pinned_docs: Vec<PathBuf>,
    #[serde(default, deserialize_with = "expand_tilde_list")]
    pub recent_files: Vec<PathBuf>,
    /// Org language name -> syntax grammar name map, consulted when
    /// resolving the language of `#+begin_src` / inline-src bodies for
    /// code highlighting. Lookup order: a direct grammar match on the
    /// language token (extension, then case-insensitive name), then
    /// this map, then the mapped name retried as a grammar token. Keys
    /// are lowercased Org language names; values are grammar names from
    /// the bundled (two-face/syntect) set. Rendered as an editable
    /// table in `init.org` so the aliases can be reviewed and adjusted
    /// without a code change. An unresolvable language falls back to
    /// the language-agnostic naive highlighter.
    #[serde(default = "default_syntax_aliases")]
    pub syntax_aliases: std::collections::BTreeMap<String, String>,
    /// Core (parsing/agenda) settings, flattened into the same file.
    #[serde(flatten)]
    pub core: CoreConfig,
}

/// Built-in Org-language -> grammar aliases. These cover common Org
/// spellings that are not grammar tokens on their own (`emacs-lisp`);
/// most short forms (`rs`, `py`, `js`, …) already resolve as grammar
/// file extensions and need no entry. The table is user-editable in
/// `init.org`; an entry whose target does not resolve simply leaves the
/// block on the naive highlighter.
pub fn default_syntax_aliases() -> std::collections::BTreeMap<String, String> {
    let mut m = std::collections::BTreeMap::new();
    m.insert("emacs-lisp".to_string(), "lisp".to_string());
    m.insert("elisp".to_string(), "lisp".to_string());
    m.insert("el".to_string(), "lisp".to_string());
    m.insert("lisp".to_string(), "lisp".to_string());
    m.insert("zsh".to_string(), "bash".to_string());
    m.insert("shell".to_string(), "bash".to_string());
    m.insert("console".to_string(), "bash".to_string());
    m.insert("python2".to_string(), "python".to_string());
    m.insert("python3".to_string(), "python".to_string());
    m.insert("nodejs".to_string(), "javascript".to_string());
    m.insert("node".to_string(), "javascript".to_string());
    m.insert("babel".to_string(), "javascript".to_string());
    m.insert("jsx".to_string(), "javascript".to_string());
    m.insert("tsx".to_string(), "typescript".to_string());
    m.insert("cc".to_string(), "c++".to_string());
    m.insert("cxx".to_string(), "c++".to_string());
    m.insert("hpp".to_string(), "c++".to_string());
    m.insert("h".to_string(), "c".to_string());
    m.insert("docker".to_string(), "dockerfile".to_string());
    m.insert("sqlite3".to_string(), "sql".to_string());
    m.insert("sqlite".to_string(), "sql".to_string());
    m.insert("proto".to_string(), "protobuf".to_string());
    m
}

fn default_org_dir() -> PathBuf {
    default_home().join("org")
}

fn default_agenda_files() -> Vec<PathBuf> {
    vec![PathBuf::from("inbox.org"), PathBuf::from("agenda.org")]
}

fn default_find_file_dir() -> PathBuf {
    default_home()
}

/// Default capture templates (converted from the classic Emacs
/// `org-capture-templates` t/s/l set; `:empty-lines 1` is implicit
/// in our insert).
pub fn default_capture_templates() -> Vec<CaptureTemplateCfg> {
    vec![
        CaptureTemplateCfg {
            key: "t".to_string(),
            name: "Task (Inbox)".to_string(),
            file: "inbox.org".to_string(),
            headline: Some("Tasks".to_string()),
            template: "* TODO %^{Task title}\n:PROPERTIES:\n:CREATED: %U\n:END:\n%?".to_string(),
        },
        CaptureTemplateCfg {
            key: "s".to_string(),
            name: "Scheduled Task".to_string(),
            file: "inbox.org".to_string(),
            headline: Some("Tasks".to_string()),
            template:
                "* TODO %^{Task title}\nSCHEDULED: %^t\n:PROPERTIES:\n:CREATED: %U\n:END:\n%?"
                    .to_string(),
        },
        CaptureTemplateCfg {
            key: "l".to_string(),
            name: "Link / Bookmark (with context)".to_string(),
            file: "inbox.org".to_string(),
            headline: Some("Bookmarks".to_string()),
            template: "* TODO Review: %a\n:PROPERTIES:\n:CREATED: %U\n:END:\n%?".to_string(),
        },
    ]
}

fn expand_tilde_list<'de, D>(deserializer: D) -> Result<Vec<PathBuf>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Vec::<PathBuf>::deserialize(deserializer)?;
    Ok(v.into_iter()
        .map(|p| expand_tilde_str(&p.display().to_string()))
        .collect())
}

fn default_keymap() -> String {
    "emacs".to_string()
}

fn default_capture_id() -> String {
    "off".to_string()
}

pub fn default_home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn expand_tilde_str(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix("~/") {
        default_home().join(rest)
    } else if s == "~" {
        default_home()
    } else {
        PathBuf::from(s)
    }
}

fn expand_tilde<'de, D>(deserializer: D) -> Result<PathBuf, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s = String::deserialize(deserializer)?;
    Ok(expand_tilde_str(&s))
}

fn expand_tilde_opt<'de, D>(deserializer: D) -> Result<Option<PathBuf>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let s = Option::<String>::deserialize(deserializer)?;
    Ok(s.map(|v| expand_tilde_str(&v)))
}

fn default_spell_languages() -> Vec<LanguageId> {
    vec![LanguageId::parse("en").expect("en is a language code")]
}

/// `dirs::config_dir()/enchant` — Enchant-compatible personal
/// dictionaries (`en_US.dic`, one word per line) live here.
pub fn enchant_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| default_home().join(".config"))
        .join("enchant")
}

impl Default for AppConfig {
    fn default() -> Self {
        AppConfig {
            org_dir: default_org_dir(),
            startup_doc: None,
            find_file_dir: default_find_file_dir(),
            sidebar_key: None,
            inspector_key: None,
            theme: ThemeChoice::default(),
            keymap_profile: default_keymap(),
            agenda_files: default_agenda_files(),
            agenda_key: None,
            line_numbers: false,
            spell_languages: default_spell_languages(),
            spell_path: Default::default(),
            spell_save_languages: SpellSaveLanguages::default(),
            capture_templates: default_capture_templates(),
            agenda_commands: Vec::new(),
            capture_id: default_capture_id(),
            pinned_docs: Vec::new(),
            recent_files: Vec::new(),
            syntax_aliases: default_syntax_aliases(),
            core: CoreConfig::default(),
        }
    }
}

/// `dirs::config_dir()/orgpaper`
pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| default_home().join(".config"))
        .join("orgpaper")
}

/// `dirs::data_dir()/orgpaper`
pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| default_home().join(".local/share"))
        .join("orgpaper")
}

#[derive(Debug, Clone)]
pub struct Locations {
    pub config_file: PathBuf,
    /// Org settings file (`init.org`) — the primary config store.
    pub init_file: PathBuf,
    pub index_db: PathBuf,
    /// Org Paper's own per-language personal dictionaries
    /// (`<config>/orgpaper/spell/<Lang>.dic`).
    pub spell_personal_dir: PathBuf,
    /// Enchant-compatible personal dictionaries
    /// (`<config>/enchant/<Lang>.dic`), read alongside ours.
    pub enchant_dir: PathBuf,
    /// First-run welcome document, written next to `init.org` when
    /// `init.org` is first created (`config_dir/orgpaper/welcome.org`).
    pub welcome_file: PathBuf,
    /// Runtime-pinned files, one path per line, merged *after* the
    /// `pinned_docs` list from `init.org` (`config_dir/orgpaper/pinned.txt`).
    /// Pin/unpin from the UI writes here, never to `init.org`; a line
    /// `- <path>` suppresses a pin that comes from `init.org`.
    pub pinned_file: PathBuf,
}

impl Default for Locations {
    fn default() -> Self {
        Locations {
            config_file: config_dir().join("config.toml"),
            init_file: config_dir().join("init.org"),
            index_db: data_dir().join("index.sqlite"),
            spell_personal_dir: config_dir().join("spell"),
            enchant_dir: enchant_dir(),
            welcome_file: config_dir().join("welcome.org"),
            pinned_file: config_dir().join("pinned.txt"),
        }
    }
}

impl Locations {
    /// Minibuffer frecency stats (`data_dir/orgpaper/frecency.tsv`):
    /// machine-local usage counts, rewritten often, so they live in
    /// the data dir (not the user-edited `init.org`) and apart from
    /// the disposable SQLite index.
    pub fn frecency_file(&self) -> PathBuf {
        self.index_db
            .parent()
            .map(|p| p.join("frecency.tsv"))
            .unwrap_or_else(|| PathBuf::from("frecency.tsv"))
    }

    pub fn ensure_dirs(&self) -> Result<(), String> {
        for p in [
            &self.config_file,
            &self.init_file,
            &self.index_db,
            &self.spell_personal_dir,
        ] {
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
        }
        Ok(())
    }
}

/// One frecency line: `<count>\t<last_used_unix>\t<key>`. The key
/// is the remainder of the line (paths may contain spaces).
pub fn parse_frecency(text: &str) -> std::collections::HashMap<String, (f64, i64)> {
    let mut out = std::collections::HashMap::new();
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(count), Some(last), Some(key)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if let (Ok(count), Ok(last)) = (count.trim().parse::<f64>(), last.trim().parse::<i64>())
            && !key.is_empty()
        {
            out.insert(key.to_string(), (count, last));
        }
    }
    out
}

/// Load frecency stats (missing/unreadable file = empty history).
pub fn load_frecency(path: &Path) -> std::collections::HashMap<String, (f64, i64)> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_frecency(&text),
        Err(_) => std::collections::HashMap::new(),
    }
}

/// Persist frecency stats (keys sorted for a stable file).
pub fn save_frecency(
    path: &Path,
    map: &std::collections::HashMap<String, (f64, i64)>,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let mut rows: Vec<(&String, &(f64, i64))> = map.iter().collect();
    rows.sort_by(|a, b| a.0.cmp(b.0));
    let mut text = String::new();
    for (key, (count, last)) in rows {
        text.push_str(&format!("{count:.4}\t{last}\t{key}\n"));
    }
    std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Merge every `#+begin_src toml` block in an Org file into a single
/// TOML document (blocks in file order). Non-toml src blocks and all
/// other text are ignored.
pub fn merge_org_toml_blocks(text: &str) -> String {
    let mut out = String::new();
    let mut in_block = false;
    for line in text.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_lowercase();
        if !in_block {
            if lower.starts_with("#+begin_src") {
                let lang = lower
                    .strip_prefix("#+begin_src")
                    .unwrap_or("")
                    .trim()
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                if lang == "toml" {
                    in_block = true;
                }
            }
            continue;
        }
        if lower.starts_with("#+end_src") {
            in_block = false;
            out.push('\n');
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Header written at the top of a freshly created `pinned.txt`.
pub const PINNED_FILE_HEADER: &str = "# Pinned files, one path per line. This list is merged after the\n# pinned_docs list from init.org (init pins first, in their written\n# order, then these, in file order; duplicates keep the first).\n# A line starting with '- ' removes a pin that comes from init.org.\n# Blank lines and lines starting with # are ignored. ~ is expanded.\n";

/// Compare two pin paths spelling-insensitively: tilde-expanded,
/// made absolute against `base` when relative, and canonicalized
/// when both exist (symlink spellings must not split the list).
fn same_pin_path(a: &Path, b: &Path, base: &Path) -> bool {
    fn norm(p: &Path, base: &Path) -> PathBuf {
        let expanded = expand_tilde_str(&p.display().to_string());
        let abs = if expanded.is_absolute() {
            expanded
        } else {
            base.join(expanded)
        };
        std::fs::canonicalize(&abs).unwrap_or(abs)
    }
    norm(a, base) == norm(b, base)
}

/// Parse `pinned.txt` content into (pins, exclusions). Relative
/// paths resolve against the pinned file's directory.
pub fn parse_pinned_file(text: &str, base_dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut pins = Vec::new();
    let mut excludes = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (target, neg) = match line.strip_prefix("- ") {
            Some(rest) => (rest.trim(), true),
            None => (line, false),
        };
        if target.is_empty() {
            continue;
        }
        let expanded = expand_tilde_str(target);
        let path = if expanded.is_absolute() {
            expanded
        } else {
            base_dir.join(expanded)
        };
        if neg {
            excludes.push(path);
        } else {
            pins.push(path);
        }
    }
    (pins, excludes)
}

/// Effective pinned list: `init.org` pins first (in their written
/// order), then `pinned.txt` pins (in file order), minus `- `
/// exclusions, duplicates keeping the first occurrence.
pub fn merged_pinned_docs(
    init_pins: &[PathBuf],
    file_pins: &[PathBuf],
    excludes: &[PathBuf],
    base_dir: &Path,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in init_pins.iter().chain(file_pins.iter()) {
        if excludes.iter().any(|e| same_pin_path(e, p, base_dir)) {
            continue;
        }
        if out.iter().any(|o| same_pin_path(o, p, base_dir)) {
            continue;
        }
        out.push(p.clone());
    }
    out
}

/// Read and merge the pinned list for `loc` against the `init.org`
/// pins (`cfg_pinned`, already tilde-expanded by the config load).
pub fn effective_pinned_docs(loc: &Locations, cfg_pinned: &[PathBuf]) -> Vec<PathBuf> {
    let base = loc
        .pinned_file
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let text = std::fs::read_to_string(&loc.pinned_file).unwrap_or_default();
    let (pins, excludes) = parse_pinned_file(&text, &base);
    merged_pinned_docs(cfg_pinned, &pins, &excludes, &base)
}

/// Apply one pin/unpin to `pinned.txt` content (pure): pinning
/// appends a plain line (unless `init.org` already pins the path,
/// in which case any `- ` exclusion is just dropped); unpinning
/// drops the plain line and, for paths pinned from `init.org`,
/// appends a `- ` exclusion so the unpin survives the merge.
pub fn apply_pin_change(
    text: &str,
    init_pins: &[PathBuf],
    path: &Path,
    pinned: bool,
    base_dir: &Path,
) -> String {
    let display = path.display().to_string();
    let mut lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
    let line_path = |raw: &str| -> Option<(bool, PathBuf)> {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (target, neg) = match line.strip_prefix("- ") {
            Some(rest) => (rest.trim(), true),
            None => (line, false),
        };
        if target.is_empty() {
            return None;
        }
        let expanded = expand_tilde_str(target);
        let p = if expanded.is_absolute() {
            expanded
        } else {
            base_dir.join(expanded)
        };
        Some((neg, p))
    };
    let in_init = init_pins.iter().any(|p| same_pin_path(p, path, base_dir));
    if pinned {
        lines.retain(
            |l| !matches!(line_path(l), Some((true, p)) if same_pin_path(&p, path, base_dir)),
        );
        if !in_init
            && !lines.iter().any(
                |l| matches!(line_path(l), Some((false, p)) if same_pin_path(&p, path, base_dir)),
            )
        {
            lines.push(display);
        }
    } else {
        lines.retain(
            |l| !matches!(line_path(l), Some((false, p)) if same_pin_path(&p, path, base_dir)),
        );
        if in_init
            && !lines.iter().any(
                |l| matches!(line_path(l), Some((true, p)) if same_pin_path(&p, path, base_dir)),
            )
        {
            lines.push(format!("- {display}"));
        }
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Pin or unpin `path` in the runtime pinned list file, returning
/// the new effective (merged) pinned list. `init_pins` is the
/// current `pinned_docs` list from `init.org`.
pub fn set_pin(
    loc: &Locations,
    init_pins: &[PathBuf],
    path: &Path,
    pinned: bool,
) -> Result<Vec<PathBuf>, String> {
    loc.ensure_dirs()?;
    let base = loc
        .pinned_file
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let existed = loc.pinned_file.exists();
    let text = std::fs::read_to_string(&loc.pinned_file).unwrap_or_default();
    let mut new_text = apply_pin_change(&text, init_pins, path, pinned, &base);
    if !existed {
        new_text = format!("{PINNED_FILE_HEADER}{new_text}");
    }
    std::fs::write(&loc.pinned_file, &new_text)
        .map_err(|e| format!("cannot write {}: {e}", loc.pinned_file.display()))?;
    Ok(effective_pinned_docs(loc, init_pins))
}

/// Path display with `~` abbreviation for home-relative paths
/// (`~/org`, `~/`), so generated files do not bake in `$HOME`.
pub fn tilde_display(p: &Path) -> String {
    let home = default_home();
    if p == home {
        return "~/".to_string();
    }
    if let Ok(rest) = p.strip_prefix(&home) {
        return format!("~/{}", rest.display());
    }
    p.display().to_string()
}

/// Render the settings Org file: one documented section per block,
/// pre-filled with the given config's current values.
pub fn render_init_org(cfg: &AppConfig) -> String {
    fn one<T: serde::Serialize>(key: &str, value: &T) -> String {
        // Inline-table/array rendering via toml::Value: pretty-printing
        // a wrapper map would emit `[spell_path]` as a table header,
        // swallowing every following key into that table.
        match toml::Value::try_from(value) {
            Ok(v) => format!("{key} = {v}\n"),
            Err(_) => String::new(),
        }
    }
    fn quoted(s: &str) -> String {
        format!("{s:?}")
    }
    fn path_list(paths: &[PathBuf]) -> String {
        let items: Vec<String> = paths.iter().map(|p| quoted(&tilde_display(p))).collect();
        format!("[{}]", items.join(", "))
    }
    fn toml_array(items: &[String], indent: &str) -> String {
        if items.is_empty() {
            return "[]".to_string();
        }
        let mut out = String::from("[\n");
        for it in items {
            out.push_str(indent);
            out.push_str(&quoted(it));
            out.push_str(",\n");
        }
        out.push(']');
        out
    }

    let theme_name = match cfg.theme {
        ThemeChoice::Paper => "paper",
        ThemeChoice::Graphite => "graphite",
        ThemeChoice::System => "system",
    };
    let org_dir = tilde_display(&cfg.org_dir);
    let find_file_dir = tilde_display(&cfg.find_file_dir);
    let startup = match &cfg.startup_doc {
        Some(p) => format!("startup_doc = {}\n", quoted(&tilde_display(p))),
        None => "# startup_doc = \"/path/to/startup.org\"\n".to_string(),
    };
    // Sidebar/inspector/agenda keys have no binding unless the user
    // sets one explicitly: render the active line only for `Some`,
    // otherwise the commented-out example.
    let key_line = |key: &str, val: &Option<String>, example: &str| -> String {
        let pad = " ".repeat(14usize.saturating_sub(key.len()));
        match val {
            Some(v) => format!("{key}{pad}= {}\n", quoted(v)),
            None => format!("# {key}{pad}= {}\n", quoted(example)),
        }
    };
    let agenda_files_toml = path_list(&cfg.agenda_files);

    // TODO block: the priority default is a bare root key, written
    // with the other bare keys; the [[todo]] tables go at the end
    // of the file (TOML root keys must precede every table).
    let todo_default_toml = format!(
        "priority_default = {}\n",
        quoted(&cfg.core.priority_default.to_string())
    );
    let mut todo_toml = String::new();
    for seq in &cfg.core.todo {
        todo_toml.push_str("\n[[todo]]\n");
        todo_toml.push_str(&format!("active = {}\n", toml_array(&seq.active, "    ")));
        todo_toml.push_str(&format!("done = {}\n", toml_array(&seq.done, "    ")));
        let interp = match seq.interpretation {
            orgpaper_core::config::Interpretation::Sequence => "sequence",
            orgpaper_core::config::Interpretation::Type => "type",
        };
        todo_toml.push_str(&format!("\ninterpretation = {}\n", quoted(interp)));
        if seq.keywords.is_empty() {
            todo_toml.push_str("keywords = []\n");
        } else {
            todo_toml.push('\n');
            for kw in &seq.keywords {
                todo_toml.push_str("[[todo.keywords]]\n");
                todo_toml.push_str(&format!("name = {}\n", quoted(&kw.name)));
                if let Some(k) = kw.key {
                    todo_toml.push_str(&format!("key = {}\n", quoted(&k.to_string())));
                }
                let mark = |m: orgpaper_core::config::LogMark| match m {
                    orgpaper_core::config::LogMark::Time => "time",
                    orgpaper_core::config::LogMark::Note => "note",
                };
                if let Some(m) = kw.enter {
                    todo_toml.push_str(&format!("enter = {}\n", quoted(mark(m))));
                }
                if let Some(m) = kw.leave {
                    todo_toml.push_str(&format!("leave = {}\n", quoted(mark(m))));
                }
                todo_toml.push('\n');
            }
        }
    }

    // Behavior block: the remaining core settings, one key per line.
    let mut behavior_toml = String::new();
    behavior_toml.push_str(&one("org-log-done", &cfg.core.org_log_done));
    behavior_toml.push_str(&one(
        "deadline_warning_days",
        &cfg.core.deadline_warning_days,
    ));
    behavior_toml.push_str(&one("future_repeats", &cfg.core.future_repeats));
    behavior_toml.push_str(&one("agenda_dedup", &cfg.core.agenda_dedup));
    behavior_toml.push_str(&one("agenda_span", &cfg.core.agenda_span));
    behavior_toml.push_str(&one("log_into_drawer", &cfg.core.log_into_drawer));
    behavior_toml.push_str(&one("log_state_time", &cfg.core.log_state_time));
    behavior_toml.push_str(&one("stuck_match", &cfg.core.stuck_match));
    behavior_toml.push_str(&one("stuck_next", &cfg.core.stuck_next));
    behavior_toml.push_str(&one("tag_inheritance", &cfg.core.tag_inheritance));
    behavior_toml.push_str(&one(
        "tags_exclude_from_inheritance",
        &cfg.core.tags_exclude_from_inheritance,
    ));
    match cfg.core.align_tags_column {
        Some(n) => behavior_toml.push_str(&one("align_tags_column", &n)),
        None => behavior_toml.push_str("# align_tags_column = -77\n"),
    }
    behavior_toml.push_str(&one("log_repeat", &cfg.core.log_repeat));
    behavior_toml.push_str(&one("clock_out_when_done", &cfg.core.clock_out_when_done));
    behavior_toml.push_str(&one("fold_drawers", &cfg.core.fold_drawers));
    behavior_toml.push_str(&one(
        "todo_hierarchical_statistics",
        &cfg.core.todo_hierarchical_statistics,
    ));
    behavior_toml.push_str(&one(
        "checkbox_hierarchical_statistics",
        &cfg.core.checkbox_hierarchical_statistics,
    ));

    fn render_agenda_command(cmd: &AgendaCommandCfg, header: &str, out: &mut String) {
        out.push_str(&format!("{header}\n"));
        out.push_str(&format!("key = {}\n", quoted(&cmd.key)));
        if let Some(n) = &cmd.name {
            out.push_str(&format!("name = {}\n", quoted(n)));
        }
        out.push_str(&format!("type = {}\n", quoted(&cmd.typ)));
        if !cmd.match_.is_empty() {
            out.push_str(&format!("match = {}\n", quoted(&cmd.match_)));
        }
        if let Some(span) = &cmd.span {
            match span {
                orgpaper_core::config::AgendaSpan::Custom(n) => {
                    out.push_str(&format!("span = {n}\n"))
                }
                other => out.push_str(&format!("span = {}\n", quoted(&other.name()))),
            }
        }
        if let Some(sd) = &cmd.start_day {
            out.push_str(&format!("start-day = {}\n", quoted(sd)));
        }
        if let Some(s) = &cmd.settings {
            // Inline table: a `[settings]` header after an array
            // element would define a top-level table, not a nested one.
            let mut parts: Vec<String> = Vec::new();
            if let Some(v) = s.dedup {
                parts.push(format!("dedup = {v}"));
            }
            if let Some(v) = s.warning_days {
                parts.push(format!("warning-days = {v}"));
            }
            if let Some(v) = &s.future_repeats {
                parts.push(format!("future-repeats = {}", quoted(v)));
            }
            if let Some(v) = s.show_done {
                parts.push(format!("show-done = {v}"));
            }
            out.push_str(&format!("settings = {{ {} }}\n", parts.join(", ")));
        }
        for part in &cmd.parts {
            render_agenda_command(part, "[[agenda_command.parts]]", out);
        }
        out.push('\n');
    }
    let mut agenda_commands_toml = String::new();
    for c in &cfg.agenda_commands {
        render_agenda_command(c, "[[agenda_command]]", &mut agenda_commands_toml);
    }

    let capture_id_toml = format!("capture_id = {}\n", quoted(&cfg.capture_id));
    let mut capture_toml = String::new();
    for t in &cfg.capture_templates {
        capture_toml.push_str("[[capture_templates]]\n");
        capture_toml.push_str(&format!(
            "key = {:?}\nname = {:?}\nfile = {:?}\n",
            t.key, t.name, t.file
        ));
        if let Some(h) = &t.headline {
            capture_toml.push_str(&format!("headline = {:?}\n", h));
        }
        capture_toml.push_str(&format!("template = {:?}\n\n", t.template));
    }

    let mut out = String::new();
    out.push_str(&format!(
        "#+title: Org Paper settings\n\
         #+version: {}\n\
         \n\
         Use =M-x org-paper-show-init-example= to view an example in a split buffer.\n\
         \n\
         Edit the =toml= blocks below and save with =C-x C-s=. Changes take effect immediately. All blocks are merged into a single configuration.\n\
         \n\
         * Appearance\n\
         \n\
         Choose the color theme.\n\
         \n\
         #+begin_src toml\n\
         theme = \"{theme_name}\"\n\
         #+end_src\n\
         \n\
         Available themes:\n\
         - =paper= (light)\n\
         - =graphite= (dark)\n\
         - =system= (follow the system appearance)\n\
         \n",
        env!("CARGO_PKG_VERSION")
    ));
    out.push_str("* Files\n\n");
    out.push_str(
        "=org_dir= is the directory used for Org files. =startup_doc= is opened at launch instead of the scratch buffer.\n\n\
         =find_file_dir= sets the starting directory for =C-x C-f= when the current buffer has no file. Defaults to =$HOME=.\n\n\
         #+begin_src toml\n",
    );
    out.push_str(&format!("org_dir = {}\n", quoted(&org_dir)));
    out.push_str(&startup);
    out.push_str(&format!("find_file_dir = {}\n", quoted(&find_file_dir)));
    out.push_str("#+end_src\n\n");
    out.push_str(
        "* Editor\n\n\
         Show absolute line numbers in the gutter when a window opens. This setting applies to all windows.\n\n\
         Line numbers can also be toggled per window with =M-x line-number-mode=. Use the mode-line button or =M-x global-line-number-mode= to change the global setting.\n\n\
         #+begin_src toml\n",
    );
    out.push_str(&format!("line_numbers = {}\n", cfg.line_numbers));
    out.push_str(
        "#+end_src\n\n\
         * Sidebar\n\n\
         Files pinned to the top of the sidebar (or manage via right-click). Pins made in the UI are stored in =pinned.txt= next to this file and merged after the list below.\n\n\
         #+begin_src toml\n",
    );
    out.push_str(&format!("pinned_docs = {}\n", path_list(&cfg.pinned_docs)));
    out.push_str(&format!(
        "recent_files = {}\n",
        path_list(&cfg.recent_files)
    ));
    out.push_str(
        "#+end_src\n\n\
         * Keybindings\n\n\
         The keymap profile determines the keyboard shortcuts. =emacs= (the default) uses Emacs-style keys. =system= uses the platform convention: Cmd on macOS, Ctrl elsewhere. See the repository's =docs/keybindings.org= for the full table of both profiles.\n\n\
         =sidebar_key= toggles the Files sidebar. =inspector_key= toggles the inspector. =agenda_key= toggles the agenda panel. None of them has a keybinding unless you set one here explicitly. Values accept Emacs notation (=C-c s=, =M-x=) and system notation (=Cmd-S=, =Ctrl-Shift-P=, =Primary-Q=).\n\n\
         Save the file to apply changes. In Emacs mode, press =C-x C-s= (=Ctrl-X=, then =Ctrl-S=). Subsequent shortcuts use the selected keymap profile.\n\n\
         #+begin_src toml\n",
    );
    out.push_str(&format!(
        "keymap_profile = {}\n",
        quoted(&cfg.keymap_profile)
    ));
    let (sidebar_ex, inspector_ex, agenda_ex) = if cfg.keymap_profile == "system" {
        if cfg!(target_os = "macos") {
            ("Cmd-B", "Cmd-I", "Cmd-Shift-A")
        } else {
            ("Ctrl-B", "Ctrl-I", "Ctrl-Shift-A")
        }
    } else {
        ("C-c s", "C-c i", "C-c a")
    };
    out.push_str(&key_line("sidebar_key", &cfg.sidebar_key, sidebar_ex));
    out.push_str(&key_line("inspector_key", &cfg.inspector_key, inspector_ex));
    out.push_str(&key_line("agenda_key", &cfg.agenda_key, agenda_ex));
    out.push_str("#+end_src\n\n");
    out.push_str(
        "* Spelling\n\n\
         Default dictionaries used when a file does not specify\n\
         its own languages.\n\n\
         #+begin_src toml\n",
    );
    out.push_str(&one("spell_languages", &cfg.spell_languages));
    out.push_str(
        "#+end_src\n\n\
         ** Language selection\n\n\
         A file can set its spelling languages with =#+SPELL_LANGUAGES=. This takes priority over\n\
         =#+LANGUAGE=, which is treated as a language hint.\n\n\
         For example:\n\n\
         - =#+SPELL_LANGUAGES: en_US uk_UA= sets both dictionaries.\n\
         - =#+LANGUAGE: en= uses the document language as a hint.\n\n\
         Emacs Local Variables are also supported:\n\n\
         - =ispell-local-dictionary: \"de_DE,en_US\"=\n\
         - =jinx-languages: \"de_DE en_US\"=\n\n\
         A language selected for the current buffer takes priority over all file and global settings.\n\n\
         Use canonical language codes such as =en_GB=. Hyphenated codes like =en-GB= are also accepted. A bare language code such as =en= selects the only available English dictionary.\n\n\
         *Dictionary paths*\n\n\
         On Linux, personal dictionaries live under =$XDG_CONFIG_HOME= (default =~/.config=). On macOS, they live under =~/Library/Application Support=. Here =<config>= stands for that base directory. Words added by the user go to =<config>/enchant/<Lang>.dic= when that file exists. Otherwise, Org Paper uses =<config>/orgpaper/spell/<Lang>.dic=.\n\n\
         =spell_path= names Hunspell dictionaries explicitly. The value is a per-language map, a directory scanned for dictionaries, or a single =.dic= file. An invalid explicit path is reported as an error.\n\n\
         #+begin_src toml\n",
    );
    out.push_str(&one("spell_path", &cfg.spell_path));
    out.push_str(
        "#+end_src\n\n\
         Example: src_toml{spell_path = { en_US = \"/path/to/en_US.dic\", uk_UA = \"/path/to/uk_UA.dic\" }} or src_toml{spell_path = \"/path/to/dicts/\"}.\n\n\
         *Saving language changes*\n\n\
         =spell_save_languages= controls what happens after using Change languages:\n\n\
         - =ask= (ask whether to save the choice to the file)\n\
         - =always= (write =#+SPELL_LANGUAGES= to the file)\n\
         - =never= (keep the choice for the current buffer only)\n\n\
         #+begin_src toml\n",
    );
    out.push_str(&one("spell_save_languages", &cfg.spell_save_languages));
    out.push_str(
        "#+end_src\n\n\
         * Agenda\n\n\
         =agenda_files= lists the files searched by the agenda. Paths are relative to =org_dir= unless they are absolute.\n\n\
         =agenda_key= opens the agenda dispatcher (see Keybindings above).\n\n\
         Custom agenda commands appear in the dispatcher beside the built-in views. Types are =agenda=, =todo=, =alltodo=, =tags=, =tags-todo=, =search=, =stuck=, =upcoming= and =block= (with =parts=). =match= is a matcher expression. Settings override the global behavior keys for that section. The =[[agenda_command]]= tables are written at the end of this file.\n\n\
         #+begin_src toml\n",
    );
    out.push_str(&format!("agenda_files = {agenda_files_toml}\n"));
    // [[agenda_command]] tables are emitted at the end of the file.
    out.push_str("#+end_src\n\n");
    out.push_str(
        "* Behavior\n\n\
         These settings control how Org Paper handles entries, timestamps, tags and completed tasks.\n\n\
         #+begin_src toml\n",
    );
    out.push_str(&behavior_toml);
    out.push_str(
        "#+end_src\n\n\
         * TODOs\n\n\
         Set the default priority for new entries. =todo= defines the TODO keywords and their order; each sequence has active and done states, and the =[[todo]]= tables are written at the end of this file.\n\n\
         #+begin_src toml\n",
    );
    out.push_str(&todo_default_toml);
    out.push_str(
        "#+end_src\n\n\
         * Capture\n\n\
         Capture templates define the entries created by the capture command.\n\n\
         Each template has a single-character key, a name, a target file and a template body. The target file is relative to org_dir unless it is an absolute path. headline is optional.\n\n\
         Template placeholders are expanded when the entry is captured. The =[[capture_templates]]= tables are written at the end of this file.\n\n\
         #+begin_src toml\n",
    );
    out.push_str(&capture_id_toml);
    out.push_str(
        "#+end_src\n\n\
         TOML root keys must come before any table, so every bare key is above and the tables are collected at the end of this file.\n\n\
         * TODO sequences\n\n\
         #+begin_src toml\n",
    );
    out.push_str(&todo_toml);
    out.push_str("#+end_src\n\n* Capture templates\n\n#+begin_src toml\n");
    out.push_str(&capture_toml);
    out.push_str("#+end_src\n");
    if !agenda_commands_toml.trim().is_empty() {
        out.push_str("\n* Agenda commands\n\n#+begin_src toml\n");
        out.push_str(&agenda_commands_toml);
        out.push_str("#+end_src\n");
    }
    // Syntax-highlighting aliases: a `[syntax_aliases]` table at the end
    // (with the other tables, so every root key still precedes it), one
    // `"org-language" = "grammar"` line per entry so the map is easy to
    // review and edit.
    let mut syntax_aliases_toml = String::new();
    for (k, v) in &cfg.syntax_aliases {
        syntax_aliases_toml.push_str(&format!("{} = {}\n", quoted(k), quoted(v)));
    }
    out.push_str(
        "\n* Syntax highlighting\n\n\
         Source blocks (#+begin_src …) and inline src bodies are highlighted with per-language grammars. \
         =syntax_aliases= maps an Org language name to a grammar name; it is consulted only after a direct \
         grammar match on the language fails. Keys are Org language names (lowercased), values are grammar \
         names. Add, edit or remove entries here and save to apply. A language that resolves to no grammar \
         (and has no working alias) falls back to the language-agnostic naive highlighter.\n\n\
         #+begin_src toml\n[syntax_aliases]\n",
    );
    out.push_str(&syntax_aliases_toml);
    out.push_str("#+end_src\n");
    out
}

/// Write the settings Org file for `cfg` (first run / legacy migration).
pub fn save_init_org(loc: &Locations, cfg: &AppConfig) -> Result<(), String> {
    loc.ensure_dirs()?;
    std::fs::write(&loc.init_file, render_init_org(cfg))
        .map_err(|e| format!("cannot write {}: {e}", loc.init_file.display()))
}

/// First-run welcome document, written next to `init.org` when
/// `init.org` is first created, pinned (in `pinned.txt`), and opened
/// as the startup buffer so a new user lands on a guided tour.
pub fn welcome_org() -> String {
    format!(
        r#"#+title: Welcome to Org Paper
#+subtitle: A place for your notes, tasks and ideas.
#+version: {}

* Welcome

Org Paper is an editor for plain Org files. It brings together writing, task management and an agenda in one place.

Your documents are ordinary text files stored on disk. You can open them in Emacs, another editor, or work with them directly in Org Paper.

If you're not familiar with Emacs shortcuts, you can switch to the =system= keymap profile in Settings.

** Settings

Open Settings using the button at the bottom-right corner of the window.

You can change the theme, Org directory, keyboard shortcuts, spelling dictionaries and agenda files.

Changes take effect as soon as you save the settings.

* A quick look at Org

Org is a plain-text format for writing and organizing information. A few examples are enough to get started.

** Heading

Headings organize a document into sections. Use them to split notes into smaller parts.

*** Subheading

Headings can be nested as deeply as needed.

** Lists

Unordered lists are useful for notes and simple checklists.

- First item
- Second item
  - A nested item
  - Another nested item
- Third item

Ordered lists work too:

1) First step
2) Second step
3) Third step

* Tasks

Add a TODO keyword to a heading to make it a task.

** TODO Try Org Paper
** NEXT Read about Org syntax
** DONE Open the Welcome document

** Checkboxes

Use checkboxes for smaller tasks within a heading.

- [X] Open Org Paper
- [-] Read this page
- [ ] Create your first document
- [ ] Add a few tasks

** Tables

Tables can be edited directly in the document.

| Item      | Quantity | Done |
|-----------+----------+------|
| Books     |        3 | yes  |
| Notebooks |        2 | no   |
| Pens      |        5 | yes  |

** Links

Links can point to websites, files or other places in your Org documents.

- [[https://orgmode.org/][Org Mode manual]]
- [[https://orgmode.org/worg/][Worg community documentation]]

** Timestamps

Org understands dates and times. They can be used for scheduled tasks, deadlines and agenda entries.

A scheduled task:

** TODO Plan the week
SCHEDULED: <2026-12-22 Tue>

A deadline:

** TODO Finish the project
DEADLINE: <2026-12-28 Mon>

* Make it yours

** Your files

Org Paper works with files in your Org directories. Use =C-x C-f= to open an existing file or create a new one.

You can keep your notes, projects and task lists in separate files or organize everything in one place.

** The agenda

The agenda collects tasks and scheduled events from the files configured for it.

Open the agenda using the mode-line button or =M-x org-agenda=.

** Capture

Capture lets you add a task or note without first opening its destination file.

Capture templates can be changed in Settings.

* Learn more

Org Paper uses the Org file format developed for Emacs.

The Org Mode website has a manual covering its syntax, timestamps, links, tables, tasks and other features.

- [[https://orgmode.org/][Org Mode]]
- [[https://orgmode.org/manual/][Org Mode manual]]
- [[https://orgmode.org/worg/][Worg]]
"#,
        env!("CARGO_PKG_VERSION")
    )
}

/// First-run companion to a freshly generated `init.org`: write
/// `welcome.org` next to it (never overwriting an existing file)
/// and pin it in `pinned.txt`. Returns the welcome path. Callers
/// treat a run that created `init.org` as the first run and open
/// the welcome document.
pub fn ensure_first_run_files(loc: &Locations, cfg: &AppConfig) -> Result<PathBuf, String> {
    loc.ensure_dirs()?;
    if !loc.welcome_file.exists() {
        std::fs::write(&loc.welcome_file, welcome_org())
            .map_err(|e| format!("cannot write {}: {e}", loc.welcome_file.display()))?;
    }
    set_pin(loc, &cfg.pinned_docs, &loc.welcome_file.clone(), true)?;
    Ok(loc.welcome_file.clone())
}

pub fn load_config(loc: &Locations) -> Result<AppConfig, String> {
    if loc.init_file.exists() {
        let text = std::fs::read_to_string(&loc.init_file)
            .map_err(|e| format!("cannot read {}: {e}", loc.init_file.display()))?;
        let merged = merge_org_toml_blocks(&text);
        if merged.trim().is_empty() {
            return Ok(AppConfig::default());
        }
        let mut cfg: AppConfig = toml::from_str(&merged)
            .map_err(|e| format!("cannot parse {}: {e}", loc.init_file.display()))?;
        // Older generated init.org files carry `capture_templates = []`;
        // treat an empty list as "use the defaults".
        if cfg.capture_templates.is_empty() {
            cfg.capture_templates = default_capture_templates();
        }
        return Ok(cfg);
    }
    // First run: materialize init.org with current defaults so users
    // have an editable, documented example in the config directory.
    // (No legacy config.toml migration: there is no released version
    // with existing user configs yet.)
    let cfg = AppConfig::default();
    let _ = save_init_org(loc, &cfg);
    Ok(cfg)
}

/// Legacy TOML writer (kept for tests/backcompat; the primary store is
/// now `init.org` via [`save_init_org`]).
pub fn save_config(loc: &Locations, cfg: &AppConfig) -> Result<(), String> {
    loc.ensure_dirs()?;
    let body = toml::to_string_pretty(cfg).map_err(|e| format!("cannot serialize config: {e}"))?;
    let text =
        format!("# Org Paper configuration (generated defaults — edit and restart).\n{body}");
    std::fs::write(&loc.config_file, text)
        .map_err(|e| format!("cannot write {}: {e}", loc.config_file.display()))
}

pub fn toml_path() -> PathBuf {
    Locations::default().config_file
}

pub fn path_is_org(p: &Path) -> bool {
    // `.org_archive` files are ordinary Org buffers (the standard
    // archive target naming: `file.org_archive`).
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.ends_with(".org") || name.ends_with(".org_archive")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_in_temp() {
        let dir = std::env::temp_dir().join(format!("orgpaper-cfg-{}", std::process::id()));
        let loc = Locations {
            config_file: dir.join("config.toml"),
            init_file: dir.join("init.org"),
            index_db: dir.join("index.sqlite"),
            spell_personal_dir: dir.join("spell"),
            enchant_dir: dir.join("enchant"),
            welcome_file: dir.join("welcome.org"),
            pinned_file: dir.join("pinned.txt"),
        };
        let mut cfg = AppConfig::default();
        cfg.org_dir = PathBuf::from("/tmp/my-org");
        cfg.pinned_docs.push(PathBuf::from("/tmp/my-org/index.org"));
        save_init_org(&loc, &cfg).unwrap();
        let loaded = load_config(&loc).unwrap();
        assert_eq!(loaded.org_dir, PathBuf::from("/tmp/my-org"));
        assert_eq!(loaded.pinned_docs.len(), 1);
        assert_eq!(loaded.keymap_profile, "emacs");
        assert_eq!(loaded.core.deadline_warning_days, 14);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_load_generates_config_file() {
        let dir = std::env::temp_dir().join(format!("orgpaper-cfg-gen-{}", std::process::id()));
        let loc = Locations {
            config_file: dir.join("config.toml"),
            init_file: dir.join("init.org"),
            index_db: dir.join("index.sqlite"),
            spell_personal_dir: dir.join("spell"),
            enchant_dir: dir.join("enchant"),
            welcome_file: dir.join("welcome.org"),
            pinned_file: dir.join("pinned.txt"),
        };
        let cfg = load_config(&loc).unwrap();
        assert!(loc.init_file.exists());
        let text = std::fs::read_to_string(&loc.init_file).unwrap();
        assert!(text.contains("#+title:"), "{text}");
        assert!(text.contains("org_dir"), "{text}");
        assert!(text.contains("#+begin_src toml"), "{text}");
        assert_eq!(cfg.org_dir, AppConfig::default().org_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn syntax_aliases_roundtrip() {
        let dir = std::env::temp_dir().join(format!("orgpaper-cfg-aliases-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let loc = Locations {
            config_file: dir.join("config.toml"),
            init_file: dir.join("init.org"),
            index_db: dir.join("index.sqlite"),
            spell_personal_dir: dir.join("spell"),
            enchant_dir: dir.join("enchant"),
            welcome_file: dir.join("welcome.org"),
            pinned_file: dir.join("pinned.txt"),
        };
        let mut cfg = AppConfig::default();
        cfg.syntax_aliases
            .insert("mylang".to_string(), "lisp".to_string());
        save_init_org(&loc, &cfg).unwrap();
        // The rendered file carries an editable `[syntax_aliases]` table
        // with both the built-in defaults and the custom entry.
        let text = std::fs::read_to_string(&loc.init_file).unwrap();
        assert!(text.contains("[syntax_aliases]"), "{text}");
        assert!(text.contains("\"mylang\" = \"lisp\""), "{text}");
        assert!(text.contains("\"emacs-lisp\" = \"lisp\""), "{text}");
        // Round-trip: custom entry and defaults survive save + load.
        let loaded = load_config(&loc).unwrap();
        assert_eq!(
            loaded.syntax_aliases.get("mylang").map(String::as_str),
            Some("lisp")
        );
        assert_eq!(
            loaded.syntax_aliases.get("emacs-lisp").map(String::as_str),
            Some("lisp")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_org_blocks_merge_and_parse() {
        let dir = std::env::temp_dir().join(format!("orgpaper-init-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let loc = Locations {
            config_file: dir.join("config.toml"),
            init_file: dir.join("init.org"),
            index_db: dir.join("index.sqlite"),
            spell_personal_dir: dir.join("spell"),
            enchant_dir: dir.join("enchant"),
            welcome_file: dir.join("welcome.org"),
            pinned_file: dir.join("pinned.txt"),
        };
        std::fs::write(
            &loc.init_file,
            "#+TITLE: Org Paper settings\n\n* Theme\n#+begin_src toml\ntheme = \"graphite\"\n#+end_src\n\n* Files\n#+begin_src toml\norg_dir = \"/tmp/my-org\"\n#+end_src\n\n#+begin_src python\nignored = true\n#+end_src\n",
        )
        .unwrap();
        let cfg = load_config(&loc).unwrap();
        assert_eq!(cfg.org_dir, PathBuf::from("/tmp/my-org"));
        assert!(matches!(cfg.theme, ThemeChoice::Graphite));
        // Rendered template round-trips through the merger.
        let rendered = render_init_org(&AppConfig::default());
        let merged = merge_org_toml_blocks(&rendered);
        let reparsed: AppConfig = toml::from_str(&merged).unwrap();
        assert_eq!(reparsed.org_dir, AppConfig::default().org_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn minimal_handwritten_config_parses() {
        let cfg: AppConfig =
            toml::from_str("org_dir = \"~/org\"\nstartup_doc = \"/tmp/x.org\"\n").unwrap();
        assert_eq!(cfg.core.todo.len(), 1);
        assert_eq!(
            cfg.core.todo[0].active,
            vec!["TODO".to_string(), "NEXT".to_string()]
        );
        assert!(cfg.startup_doc.is_some());
    }

    #[test]
    fn rendered_init_org_shape_and_roundtrip() {
        let rendered = render_init_org(&AppConfig::default());
        // Header + save hint use C-x C-s (not C-c C-s).
        assert!(
            rendered.contains("#+title: Org Paper settings"),
            "{rendered}"
        );
        assert!(rendered.contains("#+version:"), "{rendered}");
        assert!(
            rendered.contains("org-paper-show-init-example"),
            "{rendered}"
        );
        assert!(rendered.contains("=C-x C-s="), "{rendered}");
        assert!(!rendered.contains("C-c C-s"), "{rendered}");
        // Home-relative defaults render with ~, not a baked $HOME.
        assert!(rendered.contains("org_dir = \"~/org\""), "{rendered}");
        assert!(rendered.contains("find_file_dir = \"~/\""), "{rendered}");
        // Sidebar/inspector/agenda keys are opt-in: commented out by
        // default, and parse back as None.
        assert!(rendered.contains("# sidebar_key"), "{rendered}");
        assert!(rendered.contains("# inspector_key"), "{rendered}");
        assert!(rendered.contains("# agenda_key"), "{rendered}");
        assert!(
            rendered.contains(
                "Save the file to apply changes. In Emacs mode, press =C-x C-s= (=Ctrl-X=, then =Ctrl-S=). Subsequent shortcuts use the selected keymap profile."
            ),
            "{rendered}"
        );
        let merged = merge_org_toml_blocks(&rendered);
        let reparsed: AppConfig = toml::from_str(&merged).unwrap();
        assert_eq!(reparsed.sidebar_key, None);
        assert_eq!(reparsed.inspector_key, None);
        assert_eq!(reparsed.agenda_key, None);
        assert_eq!(reparsed.org_dir, AppConfig::default().org_dir);
        assert_eq!(reparsed.find_file_dir, AppConfig::default().find_file_dir);
        assert_eq!(reparsed.core.todo.len(), 1);
        assert_eq!(reparsed.core.todo[0].active, vec!["TODO", "NEXT"]);
        assert_eq!(reparsed.core.priority_default, 'B');
        assert_eq!(reparsed.core.deadline_warning_days, 14);
        assert!(reparsed.spell_path.is_empty());
        // Explicit keys render active and parse back.
        let mut cfg = AppConfig::default();
        cfg.sidebar_key = Some("C-c s".to_string());
        let rendered2 = render_init_org(&cfg);
        assert!(
            rendered2.contains("sidebar_key   = \"C-c s\""),
            "{rendered2}"
        );
        let reparsed2: AppConfig = toml::from_str(&merge_org_toml_blocks(&rendered2)).unwrap();
        assert_eq!(reparsed2.sidebar_key.as_deref(), Some("C-c s"));
    }

    #[test]
    fn spell_path_accepts_map_string_and_list() {
        let map: AppConfig = toml::from_str("spell_path = { en_US = \"/a/en_US.dic\" }\n").unwrap();
        assert_eq!(
            map.spell_path.explicit_map()["en_US"],
            PathBuf::from("/a/en_US.dic")
        );
        let dir: AppConfig = toml::from_str("spell_path = \"/path/to/dicts/\"\n").unwrap();
        assert_eq!(
            dir.spell_path.extra_paths(),
            vec![PathBuf::from("/path/to/dicts/")]
        );
        assert!(dir.spell_path.explicit_map().is_empty());
        let list: AppConfig = toml::from_str("spell_path = [\"/a/\", \"/b/en_US.dic\"]\n").unwrap();
        assert_eq!(list.spell_path.extra_paths().len(), 2);
        let empty: AppConfig = toml::from_str("spell_path = {}\n").unwrap();
        assert!(empty.spell_path.is_empty());
        // Rendered single-path form stays a plain string.
        let mut cfg = AppConfig::default();
        cfg.spell_path = SpellPathConfig::Paths(vec![PathBuf::from("/path/to/dicts/")]);
        let rendered = render_init_org(&cfg);
        assert!(
            rendered.contains("spell_path = \"/path/to/dicts/\""),
            "{rendered}"
        );
    }

    #[test]
    fn pinned_file_merges_after_init_pins() {
        let base = PathBuf::from("/tmp");
        let init = vec![PathBuf::from("/a.org"), PathBuf::from("/b.org")];
        let text = "/c.org\n/a.org\n- /b.org\n# comment\n\n/d.org\n";
        let (pins, excludes) = parse_pinned_file(text, &base);
        let merged = merged_pinned_docs(&init, &pins, &excludes, &base);
        // Init order first (b excluded), then file order, deduped.
        assert_eq!(
            merged,
            vec![
                PathBuf::from("/a.org"),
                PathBuf::from("/c.org"),
                PathBuf::from("/d.org"),
            ]
        );
        // Pinning a new path appends one plain line.
        let text2 = apply_pin_change(text, &init, Path::new("/e.org"), true, &base);
        assert!(text2.contains("/e.org"), "{text2}");
        // Unpinning an init pin adds an exclusion, keeps everybody else.
        let text3 = apply_pin_change(text, &init, Path::new("/a.org"), false, &base);
        assert!(text3.contains("- /a.org"), "{text3}");
        assert!(text3.contains("/c.org"), "{text3}");
        // Re-pinning an excluded init pin drops the exclusion only.
        let text4 = apply_pin_change(&text3, &init, Path::new("/a.org"), true, &base);
        assert!(!text4.contains("- /a.org"), "{text4}");
    }

    #[test]
    fn first_run_writes_and_pins_welcome() {
        let dir = std::env::temp_dir().join(format!("orgpaper-welcome-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let loc = Locations {
            config_file: dir.join("config.toml"),
            init_file: dir.join("init.org"),
            index_db: dir.join("index.sqlite"),
            spell_personal_dir: dir.join("spell"),
            enchant_dir: dir.join("enchant"),
            welcome_file: dir.join("welcome.org"),
            pinned_file: dir.join("pinned.txt"),
        };
        let cfg = AppConfig::default();
        save_init_org(&loc, &cfg).unwrap();
        let welcome = ensure_first_run_files(&loc, &cfg).unwrap();
        assert!(welcome.exists());
        let text = std::fs::read_to_string(&welcome).unwrap();
        assert!(text.contains("#+title: Welcome to Org Paper"), "{text}");
        assert!(
            text.contains(&format!("#+version: {}", env!("CARGO_PKG_VERSION"))),
            "{text}"
        );
        assert!(
            text.contains(
                "If you're not familiar with Emacs shortcuts, you can switch to the =system= keymap profile in Settings."
            ),
            "{text}"
        );
        // Pinned via pinned.txt (init.org itself untouched).
        let effective = effective_pinned_docs(&loc, &cfg.pinned_docs);
        assert_eq!(effective, vec![welcome.clone()]);
        // Idempotent: a user-edited welcome.org is never overwritten.
        std::fs::write(&welcome, "mine\n").unwrap();
        ensure_first_run_files(&loc, &cfg).unwrap();
        assert_eq!(std::fs::read_to_string(&welcome).unwrap(), "mine\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agenda_commands_parse_block_and_upcoming() {
        let text = "#+begin_src toml\norg_dir = \"/tmp/opencode/agenda-manual-test/org\"\nagenda_files = [\"inbox.org\", \"projects.org\"]\nagenda_span = \"week\"\nagenda_key = \"C-c a\"\n\n[[agenda_command]]\nkey = \"d\"\nname = \"My day\"\ntype = \"block\"\n\n[[agenda_command.parts]]\ntype = \"agenda\"\nspan = 1\nstart-day = \"today\"\n\n[[agenda_command.parts]]\ntype = \"tags-todo\"\nname = \"Work TODOs\"\nmatch = \"+work\"\n\n[[agenda_command.parts]]\ntype = \"todo\"\nname = \"Waiting\"\nmatch = \"WAIT\"\n\n[[agenda_command]]\nkey = \"u\"\nname = \"Upcoming 30d\"\ntype = \"upcoming\"\nspan = 30\n#+end_src\n";
        let merged = merge_org_toml_blocks(text);
        let cfg: AppConfig = toml::from_str(&merged).unwrap();
        let keys: Vec<&str> = cfg.agenda_commands.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["d", "u"], "{:?}", cfg.agenda_commands);
        assert_eq!(cfg.agenda_commands[0].parts.len(), 3);
        assert_eq!(cfg.agenda_commands[0].display_name(), "My day");
        assert_eq!(cfg.agenda_commands[1].typ, "upcoming");
        // The rendered init.org round-trips back to the same commands
        // and to non-default bare keys (all root keys precede the
        // [[table]] headers, or TOML would swallow them into the
        // preceding table).
        let mut cfg = cfg;
        cfg.core.deadline_warning_days = 99;
        cfg.capture_id = "id".to_string();
        let rendered = render_init_org(&cfg);
        assert!(rendered.contains("[[agenda_command]]"), "{rendered}");
        let reparsed: AppConfig = toml::from_str(&merge_org_toml_blocks(&rendered)).unwrap();
        let keys2: Vec<&str> = reparsed
            .agenda_commands
            .iter()
            .map(|c| c.key.as_str())
            .collect();
        assert_eq!(keys2, vec!["d", "u"], "{:?}", reparsed.agenda_commands);
        assert_eq!(reparsed.agenda_commands[0].parts.len(), 3);
        assert_eq!(reparsed.agenda_commands[1].typ, "upcoming");
        assert_eq!(reparsed.core.deadline_warning_days, 99);
        assert_eq!(reparsed.capture_id, "id");
    }

    #[test]
    fn tilde_expansion() {
        assert!(expand_tilde_str("~/org").ends_with("org"));
        assert_eq!(expand_tilde_str("/abs/path"), PathBuf::from("/abs/path"));
    }
}
