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

/// Embedded minijinja templates for the generated Org files, kept in
/// `templates/` so the document layout is easy to read and edit.
const INIT_ORG_TEMPLATE: &str = include_str!("../templates/init.org.j2");
const WELCOME_ORG_TEMPLATE: &str = include_str!("../templates/welcome.org.j2");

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

/// The `keys` value of a `[[keybinding]]` table: one key sequence
/// as a string (`"C-c C-t"`) or several as a list
/// (`["C-x C-s", "M-s"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum KeySeqCfg {
    One(String),
    Many(Vec<String>),
}

impl KeySeqCfg {
    /// The sequences as a slice (the string form is one element).
    pub fn as_slice(&self) -> &[String] {
        match self {
            KeySeqCfg::One(s) => std::slice::from_ref(s),
            KeySeqCfg::Many(v) => v,
        }
    }
}

/// One `[[keybinding]]` table: bind a command from the registry to
/// key sequences. The service stores the raw strings only; the app
/// side (keymap) parses the notation, resolves the command name and
/// validates the result against the profile defaults and the
/// reserved keys.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeybindingCfg {
    /// Registry command name (`org-todo`, `save-buffer`, ...).
    pub command: String,
    /// One key sequence or a list of them.
    pub keys: KeySeqCfg,
    /// Authoritative definition of the command's bindings: applying
    /// this entry replaces every binding the command currently has
    /// instead of adding to them.
    #[serde(default)]
    pub r#override: bool,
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
    #[serde(default)]
    pub theme: ThemeChoice,
    /// Keybinding profile name: `emacs` (default) or `system`
    /// (Cmd on macOS, Ctrl on other platforms). See
    /// `docs/keybindings.org` in the repository for the full table.
    #[serde(default = "default_keymap")]
    pub keymap_profile: String,
    /// User keybindings (`[[keybinding]]` tables): bind registry
    /// commands to key sequences on top of the profile defaults.
    /// The service stores the raw entries; validation and
    /// application live on the app side (keymap).
    #[serde(default, rename = "keybinding", alias = "keybindings")]
    pub keybindings: Vec<KeybindingCfg>,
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
/// file extensions and need no entry. The alias table is consulted
/// only after a direct grammar match fails, so a key that already
/// resolves as a grammar token (`lisp`, `el`, `h`, `zsh`, …) would
/// never apply and stays out of the table. The table is user-editable
/// in `init.org`; an entry whose target does not resolve simply leaves
/// the block on the naive highlighter.
pub fn default_syntax_aliases() -> std::collections::BTreeMap<String, String> {
    let mut m = std::collections::BTreeMap::new();
    m.insert("emacs-lisp".to_string(), "lisp".to_string());
    m.insert("elisp".to_string(), "lisp".to_string());
    m.insert("shell".to_string(), "bash".to_string());
    m.insert("console".to_string(), "bash".to_string());
    m.insert("python2".to_string(), "python".to_string());
    m.insert("python3".to_string(), "python".to_string());
    m.insert("nodejs".to_string(), "javascript".to_string());
    m.insert("node".to_string(), "javascript".to_string());
    m.insert("babel".to_string(), "javascript".to_string());
    m.insert("jsx".to_string(), "javascript".to_string());
    m.insert("docker".to_string(), "dockerfile".to_string());
    m.insert("sqlite3".to_string(), "sql".to_string());
    m.insert("sqlite".to_string(), "sql".to_string());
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
            theme: ThemeChoice::default(),
            keymap_profile: default_keymap(),
            keybindings: Vec::new(),
            agenda_files: default_agenda_files(),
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

/// Runtime directory for ephemeral per-session state (the
/// org-protocol Unix socket): `$XDG_RUNTIME_DIR/orgpaper` where
/// the session provides it — per-user, tmpfs, removed at logout —
/// falling back to the platform runtime dir, then the temp dir.
pub fn runtime_dir() -> PathBuf {
    runtime_dir_with(
        std::env::var_os("XDG_RUNTIME_DIR"),
        dirs::runtime_dir(),
        std::env::temp_dir(),
    )
}

fn runtime_dir_with(
    xdg_runtime: Option<std::ffi::OsString>,
    platform_runtime: Option<PathBuf>,
    temp: PathBuf,
) -> PathBuf {
    if let Some(x) = xdg_runtime.filter(|v| !v.is_empty()) {
        return PathBuf::from(x).join("orgpaper");
    }
    if let Some(r) = platform_runtime {
        return r.join("orgpaper");
    }
    temp.join("orgpaper")
}

/// Path of the org-protocol Unix socket (`runtime_dir` based, so
/// it never outlives the login session).
pub fn protocol_socket_path() -> PathBuf {
    runtime_dir().join("org-protocol.sock")
}

/// The document's `#+TITLE:` value: the last `#+TITLE:` line
/// before the first heading, trimmed (surrounding quotes
/// stripped). `None` when there is no such line or it is empty.
/// One definition shared by the index, find-file candidates and
/// the titlebar, so all three agree on what a file's title is.
pub fn doc_title_from_text(text: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with('*') {
            break;
        }
        if t.get(..8)
            .map(|p| p.eq_ignore_ascii_case("#+title:"))
            .unwrap_or(false)
        {
            let v = t[8..].trim().trim_matches('"').trim().to_string();
            if !v.is_empty() {
                found = Some(v);
            }
        }
    }
    found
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

    /// Main-window size state (`data_dir/orgpaper/window-state.toml`):
    /// machine-local runtime state rewritten as the window is resized,
    /// so it lives in the data dir like `frecency.tsv`, not in the
    /// user-edited `init.org` (rewriting that file on every resize
    /// would clobber the user's own edits).
    pub fn window_state_file(&self) -> PathBuf {
        self.index_db
            .parent()
            .map(|p| p.join("window-state.toml"))
            .unwrap_or_else(|| PathBuf::from("window-state.toml"))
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

/// Remembered main-window geometry: the windowed size in logical
/// pixels plus whether the window was maximized when last observed.
/// Position is deliberately not stored: the window stays centered on
/// the primary display, so a size saved on one monitor cannot strand
/// the window off-screen on another.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub width: f32,
    pub height: f32,
    /// `maximized` defaults to false so a file written without the
    /// key still parses.
    #[serde(default)]
    pub maximized: bool,
}

impl WindowState {
    /// A restorable size is finite and positive on both axes. A
    /// zero-sized report (some compositors send one for a minimized
    /// window) must never overwrite the last real size.
    pub fn is_valid(&self) -> bool {
        self.width.is_finite() && self.height.is_finite() && self.width > 0.0 && self.height > 0.0
    }
}

/// Parse `window-state.toml` content. Missing/unreadable/invalid
/// content (including implausible sizes) yields `None`, and the
/// caller falls back to the default window size.
pub fn parse_window_state(text: &str) -> Option<WindowState> {
    let state: WindowState = toml::from_str(text).ok()?;
    state.is_valid().then_some(state)
}

/// Load the remembered window state (missing/unreadable/invalid =
/// `None`).
pub fn load_window_state(path: &Path) -> Option<WindowState> {
    let text = std::fs::read_to_string(path).ok()?;
    parse_window_state(&text)
}

/// Persist the remembered window state. An invalid state is refused
/// rather than written, so a zero-sized report can never clobber a
/// previously saved real size.
pub fn save_window_state(path: &Path, state: &WindowState) -> Result<(), String> {
    if !state.is_valid() {
        return Err(format!(
            "refusing to save invalid window size {}x{}",
            state.width, state.height
        ));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let body = toml::to_string(state).map_err(|e| format!("cannot serialize window state: {e}"))?;
    std::fs::write(path, body).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// A `:config <name>` channel of an `init.org` settings file.
///
/// Every `#+begin_src toml` block belongs to exactly one channel:
/// blocks without `:config` are the *root* channel and hold plain
/// keys only; a named channel holds that config's tables. Blocks of
/// the same channel merge in file order, so one table type may span
/// several blocks — and keys of one channel can never leak into
/// another channel's tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigChannel {
    Root,
    Keybindings,
    AgendaCommands,
    CaptureTemplates,
    Todo,
    SyntaxAliases,
}

/// The channel names accepted after `:config`, for error messages.
const CHANNEL_NAMES: &str = "keybindings, agenda_commands, capture_templates, todo, syntax_aliases";

impl ConfigChannel {
    fn from_name(name: &str) -> Option<ConfigChannel> {
        match name {
            "keybindings" => Some(ConfigChannel::Keybindings),
            "agenda_commands" => Some(ConfigChannel::AgendaCommands),
            "capture_templates" => Some(ConfigChannel::CaptureTemplates),
            "todo" => Some(ConfigChannel::Todo),
            "syntax_aliases" => Some(ConfigChannel::SyntaxAliases),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            ConfigChannel::Root => "root",
            ConfigChannel::Keybindings => "keybindings",
            ConfigChannel::AgendaCommands => "agenda_commands",
            ConfigChannel::CaptureTemplates => "capture_templates",
            ConfigChannel::Todo => "todo",
            ConfigChannel::SyntaxAliases => "syntax_aliases",
        }
    }

    /// The top-level TOML table this channel holds (the root of a
    /// dotted header such as `agenda_command.parts`), for the
    /// root-block strictness check.
    fn table(self) -> Option<&'static str> {
        match self {
            ConfigChannel::Root => None,
            ConfigChannel::Keybindings => Some("keybinding"),
            ConfigChannel::AgendaCommands => Some("agenda_command"),
            ConfigChannel::CaptureTemplates => Some("capture_templates"),
            ConfigChannel::Todo => Some("todo"),
            ConfigChannel::SyntaxAliases => Some("syntax_aliases"),
        }
    }

    fn channel_for_table(table: &str) -> Option<ConfigChannel> {
        [
            ConfigChannel::Keybindings,
            ConfigChannel::AgendaCommands,
            ConfigChannel::CaptureTemplates,
            ConfigChannel::Todo,
            ConfigChannel::SyntaxAliases,
        ]
        .into_iter()
        .find(|c| c.table() == Some(table))
    }
}

/// If `line` is a TOML table header — `[name]` or `[[name]]` with a
/// bare-key path (dots for sub-tables) and nothing after the closing
/// bracket but optional whitespace/comment — its `(is_array, name)`.
/// Array-continuation lines such as `[1, 2]` do not qualify: their
/// content is not a key path.
fn table_header(line: &str) -> Option<(bool, String)> {
    let t = line.trim().strip_prefix('[')?;
    let double = t.starts_with('[');
    let rest = if double { &t[1..] } else { t };
    let close = rest.find(if double { "]]" } else { "]" })?;
    let name = rest[..close].trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return None;
    }
    let after = rest[close + if double { 2 } else { 1 }..].trim();
    if !after.is_empty() && !after.starts_with('#') {
        return None;
    }
    Some((double, name.to_string()))
}

/// One scanned channel: the merged lines of all its blocks (file
/// order) and the file line of its first `#+begin_src`.
struct ChannelBuf {
    channel: ConfigChannel,
    first_line: usize,
    text: String,
}

/// Split an `init.org` document into the root channel (all untagged
/// `#+begin_src toml` blocks, merged) and one buffer per used `:config`
/// channel (its blocks merged in file order). Non-toml src blocks
/// (`#+begin_example` included) and all other text are ignored. A
/// table header in a root block is refused right away: it would
/// swallow every following plain key into its table.
fn scan_config_blocks(text: &str, path: &Path) -> Result<(String, Vec<ChannelBuf>), ConfigError> {
    let mut root = String::new();
    let mut channels: Vec<ChannelBuf> = Vec::new();
    let mut in_toml = false;
    let mut active: Option<(ConfigChannel, usize)> = None;
    for (i, line) in text.lines().enumerate() {
        let file_line = i + 1;
        let lower = line.trim().to_lowercase();
        if !in_toml {
            if let Some(begin_rest) = lower.strip_prefix("#+begin_src") {
                let mut tokens = begin_rest.split_whitespace();
                if tokens.next() == Some("toml") {
                    // `:config <name>` (or `:config=<name>`); the first
                    // occurrence wins, other Org header arguments are
                    // ignored.
                    let mut channel = ConfigChannel::Root;
                    while let Some(tok) = tokens.next() {
                        let value: String = if let Some(v) = tok.strip_prefix(":config=") {
                            v.to_string()
                        } else if tok == ":config" {
                            match tokens.next() {
                                Some(v) => v.to_string(),
                                None => {
                                    return Err(ConfigError::plain(format!(
                                        "cannot parse {}: :config on line {file_line} has no channel name; valid channels: {CHANNEL_NAMES}",
                                        path.display()
                                    )));
                                }
                            }
                        } else {
                            continue;
                        };
                        channel = ConfigChannel::from_name(&value).ok_or_else(|| {
                            ConfigError::plain(format!(
                                "cannot parse {}: unknown config channel \"{}\" on line {file_line}; valid channels: {CHANNEL_NAMES}",
                                path.display(),
                                value
                            ))
                        })?;
                        break;
                    }
                    in_toml = true;
                    active = Some((channel, file_line));
                }
            }
            continue;
        }
        if lower.starts_with("#+end_src") {
            in_toml = false;
            active = None;
            continue;
        }
        let (channel, first_line) = active.expect("in_toml is only set together with a channel");
        if channel == ConfigChannel::Root {
            if let Some((array, name)) = table_header(line) {
                let open = if array { "[[" } else { "[" };
                let close = if array { "]]" } else { "]" };
                let root_name = name.split('.').next().unwrap_or(&name);
                return Err(match ConfigChannel::channel_for_table(root_name) {
                    Some(ch) => ConfigError::plain(format!(
                        "cannot parse {}: table {open}{name}{close} on line {file_line} must live in a '#+begin_src toml :config {}' block; root blocks hold plain keys only",
                        path.display(),
                        ch.name()
                    )),
                    None => ConfigError::plain(format!(
                        "cannot parse {}: unknown table {open}{name}{close} on line {file_line}; valid tables: [[keybinding]] (:config keybindings), [[agenda_command]] (:config agenda_commands), [[capture_templates]] (:config capture_templates), [[todo]] (:config todo), [syntax_aliases] (:config syntax_aliases)",
                        path.display()
                    )),
                });
            }
            root.push_str(line);
            root.push('\n');
        } else if let Some(buf) = channels.iter_mut().find(|b| b.channel == channel) {
            buf.text.push_str(line);
            buf.text.push('\n');
        } else {
            channels.push(ChannelBuf {
                channel,
                first_line,
                text: format!("{line}\n"),
            });
        }
    }
    Ok((root, channels))
}

/// One `:config` channel document: its single table field. Strict,
/// so a wrong table or a stray plain key inside the channel is an
/// error naming the field, not a confusing type mismatch.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeybindingsChannel {
    #[serde(rename = "keybinding", alias = "keybindings", default)]
    keybindings: Vec<KeybindingCfg>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgendaCommandsChannel {
    #[serde(rename = "agenda_command", default)]
    agenda_commands: Vec<AgendaCommandCfg>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureTemplatesChannel {
    #[serde(default)]
    capture_templates: Vec<CaptureTemplateCfg>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoChannel {
    #[serde(default)]
    todo: Vec<orgpaper_core::config::TodoSequenceCfg>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SyntaxAliasesChannel {
    #[serde(default)]
    syntax_aliases: std::collections::BTreeMap<String, String>,
}

/// The display pair for a channel-document parse failure: the summary
/// names the channel and its block's first file line (a toml
/// line/column would point into the channel document, not the file).
fn channel_error(path: &Path, buf: &ChannelBuf, e: &toml::de::Error) -> ConfigError {
    let message: String = e.message().split_whitespace().collect::<Vec<_>>().join(" ");
    ConfigError {
        summary: format!(
            "cannot parse {}: :config {} block (line {}): {message}",
            path.display(),
            buf.channel.name(),
            buf.first_line
        ),
        detail: format!(
            "cannot parse {}: :config {} block (starting at line {}): {e}",
            path.display(),
            buf.channel.name(),
            buf.first_line
        ),
    }
}

/// Parse an `init.org` settings document: the untagged blocks into
/// the plain [`AppConfig`] keys, each `:config` channel into its
/// tables. `path` names the document in diagnostics.
pub fn parse_init_org(text: &str, path: &Path) -> Result<AppConfig, ConfigError> {
    let (root, channels) = scan_config_blocks(text, path)?;
    let mut cfg: AppConfig = if root.trim().is_empty() {
        AppConfig::default()
    } else {
        toml::from_str(&root).map_err(|e| toml_config_error(path, &root, &e))?
    };
    for buf in &channels {
        match buf.channel {
            ConfigChannel::Keybindings => {
                let doc: KeybindingsChannel =
                    toml::from_str(&buf.text).map_err(|e| channel_error(path, buf, &e))?;
                cfg.keybindings = doc.keybindings;
            }
            ConfigChannel::AgendaCommands => {
                let doc: AgendaCommandsChannel =
                    toml::from_str(&buf.text).map_err(|e| channel_error(path, buf, &e))?;
                cfg.agenda_commands = doc.agenda_commands;
            }
            ConfigChannel::CaptureTemplates => {
                let doc: CaptureTemplatesChannel =
                    toml::from_str(&buf.text).map_err(|e| channel_error(path, buf, &e))?;
                if !doc.capture_templates.is_empty() {
                    cfg.capture_templates = doc.capture_templates;
                }
            }
            ConfigChannel::Todo => {
                let doc: TodoChannel =
                    toml::from_str(&buf.text).map_err(|e| channel_error(path, buf, &e))?;
                if !doc.todo.is_empty() {
                    cfg.core.todo = doc.todo;
                }
            }
            ConfigChannel::SyntaxAliases => {
                let doc: SyntaxAliasesChannel =
                    toml::from_str(&buf.text).map_err(|e| channel_error(path, buf, &e))?;
                if !doc.syntax_aliases.is_empty() {
                    cfg.syntax_aliases = doc.syntax_aliases;
                }
            }
            ConfigChannel::Root => {}
        }
    }
    // Older generated init.org files carry `capture_templates = []`;
    // treat an empty list as "use the defaults".
    if cfg.capture_templates.is_empty() {
        cfg.capture_templates = default_capture_templates();
    }
    Ok(cfg)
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

/// Render an embedded minijinja template. A template failure is a
/// programmer error (the template ships inside the binary), so it panics.
fn render_embedded(template: &str, ctx: &minijinja::Value) -> String {
    let mut env = minijinja::Environment::new();
    // The generated files end with a newline; minijinja strips it by default.
    env.set_keep_trailing_newline(true);
    let tmpl = env
        .template_from_str(template)
        .expect("embedded template parses");
    tmpl.render(ctx).expect("embedded template renders")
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
    let agenda_files_toml = path_list(&cfg.agenda_files);

    // Active user keybindings as [[keybinding]] tables. They are
    // written at the end of the file with the other tables: a bare
    // root key after a [[table]] header would land inside that
    // table.
    let mut keybindings_toml = String::new();
    for kb in &cfg.keybindings {
        keybindings_toml.push_str("\n[[keybinding]]\n");
        keybindings_toml.push_str(&format!("command = {}\n", quoted(&kb.command)));
        match &kb.keys {
            KeySeqCfg::One(s) => keybindings_toml.push_str(&format!("keys = {}\n", quoted(s))),
            KeySeqCfg::Many(v) => {
                let items: Vec<String> = v.iter().map(|s| quoted(s)).collect();
                keybindings_toml.push_str(&format!("keys = [{}]\n", items.join(", ")));
            }
        }
        if kb.r#override {
            keybindings_toml.push_str("override = true\n");
        }
    }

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

    // Behavior block: the remaining core settings, one key per line,
    // in the order of the documentation table in `init.org.j2`
    // (* Behavior).
    let mut behavior_toml = String::new();
    behavior_toml.push_str(&one("org-log-done", &cfg.core.org_log_done));
    behavior_toml.push_str(&one("log_into_drawer", &cfg.core.log_into_drawer));
    behavior_toml.push_str(&one("log_state_time", &cfg.core.log_state_time));
    behavior_toml.push_str(&one("log_repeat", &cfg.core.log_repeat));
    behavior_toml.push_str(&one("clock_out_when_done", &cfg.core.clock_out_when_done));
    behavior_toml.push_str(&one(
        "deadline_warning_days",
        &cfg.core.deadline_warning_days,
    ));
    behavior_toml.push_str(&one("future_repeats", &cfg.core.future_repeats));
    behavior_toml.push_str(&one("agenda_dedup", &cfg.core.agenda_dedup));
    behavior_toml.push_str(&one("agenda_span", &cfg.core.agenda_span));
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

    // Syntax-highlighting aliases: a `[syntax_aliases]` table at the end
    // (with the other tables, so every root key still precedes it), one
    // `"org-language" = "grammar"` line per entry so the map is easy to
    // review and edit.
    let mut syntax_aliases_toml = String::new();
    for (k, v) in &cfg.syntax_aliases {
        syntax_aliases_toml.push_str(&format!("{} = {}\n", quoted(k), quoted(v)));
    }

    // The document skeleton and prose live in the embedded minijinja
    // template (`templates/init.org.j2`); the computed TOML fragments
    // are passed in as pre-rendered strings. Each fragment is a run of
    // complete lines ending with its own newline, so the template puts
    // `#+end_src` (or the next key) directly after `{{ fragment }}`;
    // the template must not add a newline there, or an empty fragment
    // would leave a blank line behind.
    let ctx = minijinja::context! {
        version => env!("CARGO_PKG_VERSION"),
        theme => theme_name,
        org_dir => org_dir,
        find_file_dir => find_file_dir,
        startup => startup,
        // minijinja renders bools Python-style (`False`); TOML wants lowercase.
        line_numbers => cfg.line_numbers.to_string(),
        pinned_docs => path_list(&cfg.pinned_docs),
        recent_files => path_list(&cfg.recent_files),
        keymap_profile => cfg.keymap_profile.clone(),
        keybindings => keybindings_toml,
        spell_languages => one("spell_languages", &cfg.spell_languages),
        spell_path => one("spell_path", &cfg.spell_path),
        spell_save_languages => one("spell_save_languages", &cfg.spell_save_languages),
        agenda_files => agenda_files_toml,
        behavior => behavior_toml,
        todo_default => todo_default_toml,
        todo => todo_toml,
        capture_id => capture_id_toml,
        capture => capture_toml,
        agenda_commands => agenda_commands_toml,
        syntax_aliases => syntax_aliases_toml,
    };
    render_embedded(INIT_ORG_TEMPLATE, &ctx)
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
    render_embedded(
        WELCOME_ORG_TEMPLATE,
        &minijinja::context! { version => env!("CARGO_PKG_VERSION") },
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

/// A settings load failure split for display: `summary` is a single
/// line fit for the echo area, `detail` is the full diagnostic (for
/// a TOML parse error, the multi-line snippet) for a tooltip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub summary: String,
    pub detail: String,
}

impl ConfigError {
    fn plain(message: String) -> Self {
        ConfigError {
            summary: message.clone(),
            detail: message,
        }
    }
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.summary)
    }
}

impl std::error::Error for ConfigError {}

/// Build the display pair for a TOML parse failure: the summary
/// carries the 1-based line/column of the error span in the merged
/// TOML document plus the short message; the detail is the full
/// `toml` diagnostic with its snippet.
fn toml_config_error(path: &Path, input: &str, e: &toml::de::Error) -> ConfigError {
    let detail = format!("cannot parse {}: {e}", path.display());
    let whereabouts = e.span().map(|span| {
        let start = span.start.min(input.len());
        let mut line = 1usize;
        let mut col = 1usize;
        for ch in input[..start].chars() {
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        format!(" (line {line}, column {col})")
    });
    let message: String = e.message().split_whitespace().collect::<Vec<_>>().join(" ");
    let summary = format!(
        "cannot parse {}{whereabouts}: {message}",
        path.display(),
        whereabouts = whereabouts.as_deref().unwrap_or("")
    );
    ConfigError { summary, detail }
}

pub fn load_config(loc: &Locations) -> Result<AppConfig, String> {
    load_config_detailed(loc).map_err(|e| e.summary)
}

/// Like [`load_config`], but keeps the full diagnostic alongside the
/// one-line summary (see [`ConfigError`]).
pub fn load_config_detailed(loc: &Locations) -> Result<AppConfig, ConfigError> {
    if loc.init_file.exists() {
        let text = std::fs::read_to_string(&loc.init_file).map_err(|e| {
            ConfigError::plain(format!("cannot read {}: {e}", loc.init_file.display()))
        })?;
        return parse_init_org(&text, &loc.init_file);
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
    fn runtime_dir_prefers_xdg_then_platform_then_temp() {
        let xdg = Some(std::ffi::OsString::from("/run/user/1000"));
        assert_eq!(
            runtime_dir_with(xdg, Some(PathBuf::from("/plat")), PathBuf::from("/tmp")),
            PathBuf::from("/run/user/1000/orgpaper")
        );
        // Empty XDG_RUNTIME_DIR is ignored, like an unset one.
        assert_eq!(
            runtime_dir_with(
                Some(std::ffi::OsString::new()),
                Some(PathBuf::from("/plat")),
                PathBuf::from("/tmp")
            ),
            PathBuf::from("/plat/orgpaper")
        );
        assert_eq!(
            runtime_dir_with(None, None, PathBuf::from("/tmp")),
            PathBuf::from("/tmp/orgpaper")
        );
    }

    #[test]
    fn doc_title_extraction() {
        assert_eq!(
            doc_title_from_text("#+TITLE: My Notes\n\n* Head\n").as_deref(),
            Some("My Notes")
        );
        // Case-insensitive key, no space after the colon, quotes stripped.
        assert_eq!(
            doc_title_from_text("#+title:\"Quoted\"\n* H\n").as_deref(),
            Some("Quoted")
        );
        // After the first heading it does not count.
        assert_eq!(doc_title_from_text("* H\n#+TITLE: Late\n"), None);
        // Last one before the heading wins; empty does not.
        assert_eq!(
            doc_title_from_text("#+TITLE: First\n#+TITLE: Second\n* H\n").as_deref(),
            Some("Second")
        );
        assert_eq!(doc_title_from_text("#+TITLE:\n* H\n"), None);
        assert_eq!(doc_title_from_text("plain text\n"), None);
    }

    #[test]
    fn broken_toml_error_splits_summary_and_detail() {
        let dir = std::env::temp_dir().join(format!("orgpaper-cfg-bad-{}", std::process::id()));
        let loc = Locations {
            config_file: dir.join("config.toml"),
            init_file: dir.join("init.org"),
            welcome_file: dir.join("welcome.org"),
            pinned_file: dir.join("pinned.txt"),
            index_db: dir.join("index.sqlite"),
            spell_personal_dir: dir.join("spell"),
            enchant_dir: dir.join("enchant"),
        };
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            &loc.init_file,
            "#+begin_src toml\nthis is not = toml\n#+end_src\n",
        )
        .unwrap();
        let err = load_config_detailed(&loc).unwrap_err();
        // Summary is a single echo-ready line with the position and
        // the short message; detail keeps the full snippet.
        assert!(!err.summary.contains('\n'), "summary: {}", err.summary);
        assert!(
            err.summary.contains("line 1, column"),
            "summary: {}",
            err.summary
        );
        assert!(
            err.summary.contains("cannot parse"),
            "summary: {}",
            err.summary
        );
        assert!(err.detail.contains('\n'), "detail: {}", err.detail);
        assert!(err.detail.contains("this is not"), "detail: {}", err.detail);
        // The plain String API surfaces the summary.
        assert_eq!(load_config(&loc).unwrap_err(), err.summary);
    }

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
        // Rendered template round-trips through the parser.
        let rendered = render_init_org(&AppConfig::default());
        let reparsed =
            parse_init_org(&rendered, Path::new("init.org")).expect("rendered config parses");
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
        // User keybindings are opt-in: the template documents them
        // with commented examples in a :config keybindings block,
        // and no active table is rendered for the default config.
        assert!(rendered.contains("# [[keybinding]]"), "{rendered}");
        assert!(
            rendered.contains(
                "Save the file to apply changes. The save key follows the profile: =C-x C-s="
            ),
            "{rendered}"
        );
        // Every config table lives in a tagged channel block.
        for tag in [
            ":config keybindings",
            ":config todo",
            ":config capture_templates",
            ":config syntax_aliases",
        ] {
            assert!(
                rendered.contains(&format!("#+begin_src toml {tag}")),
                "{tag}"
            );
        }
        let reparsed = parse_init_org(&rendered, Path::new("init.org")).unwrap();
        assert!(reparsed.keybindings.is_empty());
        assert_eq!(reparsed.org_dir, AppConfig::default().org_dir);
        assert_eq!(reparsed.find_file_dir, AppConfig::default().find_file_dir);
        assert_eq!(reparsed.core.todo.len(), 1);
        assert_eq!(reparsed.core.todo[0].active, vec!["TODO", "NEXT"]);
        assert_eq!(reparsed.core.priority_default, 'B');
        assert_eq!(reparsed.core.deadline_warning_days, 14);
        assert!(reparsed.spell_path.is_empty());
        // User keybindings render as [[keybinding]] tables at the
        // end of the file (string and list keys, override) and
        // parse back unchanged.
        let mut cfg = AppConfig::default();
        cfg.keybindings = vec![
            KeybindingCfg {
                command: "org-todo".to_string(),
                keys: KeySeqCfg::One("C-c C-t".to_string()),
                r#override: false,
            },
            KeybindingCfg {
                command: "save-buffer".to_string(),
                keys: KeySeqCfg::Many(vec!["C-x C-s".to_string(), "M-s".to_string()]),
                r#override: true,
            },
        ];
        let rendered2 = render_init_org(&cfg);
        assert!(rendered2.contains("[[keybinding]]"), "{rendered2}");
        assert!(rendered2.contains("* User keybindings"), "{rendered2}");
        let reparsed2 = parse_init_org(&rendered2, Path::new("init.org")).unwrap();
        assert_eq!(reparsed2.keybindings.len(), 2);
        assert_eq!(reparsed2.keybindings[0].command, "org-todo");
        assert_eq!(reparsed2.keybindings[0].keys.as_slice(), ["C-c C-t"]);
        assert!(!reparsed2.keybindings[0].r#override);
        assert_eq!(reparsed2.keybindings[1].command, "save-buffer");
        assert_eq!(reparsed2.keybindings[1].keys.as_slice(), ["C-x C-s", "M-s"]);
        assert!(reparsed2.keybindings[1].r#override);
    }

    #[test]
    fn keybinding_tables_parse_string_and_list_keys() {
        let cfg: AppConfig = toml::from_str(
            "[[keybinding]]\ncommand = \"org-todo\"\nkeys = \"C-c C-t\"\n\n[[keybinding]]\ncommand = \"save-buffer\"\nkeys = [\"C-x C-s\", \"M-s\"]\n\n[[keybinding]]\ncommand = \"toggle-sidebar\"\nkeys = \"C-c s\"\noverride = true\n",
        )
        .unwrap();
        assert_eq!(cfg.keybindings.len(), 3);
        assert_eq!(cfg.keybindings[0].command, "org-todo");
        assert_eq!(cfg.keybindings[0].keys.as_slice(), ["C-c C-t"]);
        assert!(!cfg.keybindings[0].r#override);
        assert_eq!(cfg.keybindings[1].keys.as_slice(), ["C-x C-s", "M-s"]);
        assert_eq!(cfg.keybindings[2].command, "toggle-sidebar");
        assert!(cfg.keybindings[2].r#override);
        // The plural alias works too, and an unknown field is an
        // error (the table is strict, like the other [[...]] tables).
        let aliased: AppConfig =
            toml::from_str("[[keybindings]]\ncommand = \"undo\"\nkeys = \"C-x u\"\n").unwrap();
        assert_eq!(aliased.keybindings.len(), 1);
        let bad = toml::from_str::<AppConfig>(
            "[[keybinding]]\ncommand = \"undo\"\nkeys = \"C-x u\"\nnope = true\n",
        );
        assert!(bad.is_err());
    }

    // The reported failure: a [[keybinding]] table before the other
    // keys made them land inside the table ("unknown field
    // agenda_dedup ..."). With channels the tables are isolated:
    // plain keys of later blocks stay root keys.
    #[test]
    fn root_keys_after_a_channel_table_stay_root() {
        let text = "#+begin_src toml\nkeymap_profile = \"emacs\"\n#+end_src\n\n#+begin_src toml :config keybindings\n[[keybinding]]\ncommand = \"org-todo\"\nkeys = \"C-c C-t\"\n#+end_src\n\n#+begin_src toml\nagenda_dedup = false\nspell_languages = [\"en\"]\n#+end_src\n";
        let cfg = parse_init_org(text, Path::new("init.org")).unwrap();
        assert_eq!(cfg.keybindings.len(), 1);
        assert!(!cfg.core.agenda_dedup);
        assert_eq!(cfg.spell_languages.len(), 1);
    }

    #[test]
    fn root_table_headers_are_errors_naming_the_channel() {
        let path = Path::new("init.org");
        // [[keybinding]] in an untagged block: error with the channel
        // hint and the file line of the header.
        let err = parse_init_org(
            "#+begin_src toml\norg_dir = \"/tmp/x\"\n\n[[keybinding]]\ncommand = \"org-todo\"\nkeys = \"C-c C-t\"\n#+end_src\n",
            path,
        )
        .unwrap_err();
        assert!(
            err.summary.contains(":config keybindings"),
            "{}",
            err.summary
        );
        assert!(err.summary.contains("line 4"), "{}", err.summary);
        // A single-bracket table behaves the same.
        let err =
            parse_init_org("#+begin_src toml\n[syntax_aliases]\n#+end_src\n", path).unwrap_err();
        assert!(
            err.summary.contains(":config syntax_aliases"),
            "{}",
            err.summary
        );
        // A dotted header points at its parent's channel.
        let err =
            parse_init_org("#+begin_src toml\n[[todo.keywords]]\n#+end_src\n", path).unwrap_err();
        assert!(err.summary.contains(":config todo"), "{}", err.summary);
        // An unknown table lists the valid ones.
        let err =
            parse_init_org("#+begin_src toml\n[[keybindingg]]\n#+end_src\n", path).unwrap_err();
        assert!(err.summary.contains("unknown table"), "{}", err.summary);
        assert!(err.summary.contains("keybinding"), "{}", err.summary);
    }

    #[test]
    fn keybinding_channel_blocks_merge_in_file_order() {
        // Several blocks of one channel concatenate in file order;
        // prose outside blocks is never config.
        let text = "#+begin_src toml\norg_dir = \"/tmp/x\"\n#+end_src\n\n#+begin_src toml :config keybindings\n[[keybinding]]\ncommand = \"org-todo\"\nkeys = \"C-c C-t\"\n#+end_src\n\nSome prose [[keybinding]] outside any block.\n\n#+begin_src toml :config keybindings\n[[keybinding]]\ncommand = \"save-buffer\"\nkeys = [\"C-x C-s\", \"M-s\"]\noverride = true\n#+end_src\n";
        let cfg = parse_init_org(text, Path::new("init.org")).unwrap();
        assert_eq!(cfg.org_dir, PathBuf::from("/tmp/x"));
        assert_eq!(cfg.keybindings.len(), 2);
        assert_eq!(cfg.keybindings[0].command, "org-todo");
        assert_eq!(cfg.keybindings[1].command, "save-buffer");
        assert!(cfg.keybindings[1].r#override);
        // The plural alias works inside a channel too.
        let cfg = parse_init_org(
            "#+begin_src toml :config keybindings\n[[keybindings]]\ncommand = \"undo\"\nkeys = \"C-x u\"\n#+end_src\n",
            Path::new("init.org"),
        )
        .unwrap();
        assert_eq!(cfg.keybindings.len(), 1);
        // #+begin_example blocks are not config, even when tagged.
        let cfg = parse_init_org(
            "#+begin_example toml :config keybindings\n[[keybinding]]\ncommand = \"org-todo\"\nkeys = \"C-c C-t\"\n#+end_example\n",
            Path::new("init.org"),
        )
        .unwrap();
        assert!(cfg.keybindings.is_empty());
    }

    #[test]
    fn unknown_config_channel_is_an_error() {
        let path = Path::new("init.org");
        let err = parse_init_org(
            "#+begin_src toml :config widgets\n[[keybinding]]\n#+end_src\n",
            path,
        )
        .unwrap_err();
        assert!(
            err.summary.contains("unknown config channel"),
            "{}",
            err.summary
        );
        assert!(err.summary.contains("widgets"), "{}", err.summary);
        // :config without a channel name.
        let err = parse_init_org("#+begin_src toml :config\n#+end_src\n", path).unwrap_err();
        assert!(err.summary.contains("no channel name"), "{}", err.summary);
        // The `:config=name` form works.
        let cfg = parse_init_org(
            "#+begin_src toml :config=keybindings\n[[keybinding]]\ncommand = \"undo\"\nkeys = \"C-x u\"\n#+end_src\n",
            path,
        )
        .unwrap();
        assert_eq!(cfg.keybindings.len(), 1);
    }

    #[test]
    fn wrong_content_inside_a_channel_is_an_error() {
        let path = Path::new("init.org");
        // A table of another channel: the strict single-field document
        // names the channel and its block line.
        let err = parse_init_org(
            "#+begin_src toml :config keybindings\n[[agenda_command]]\nkey = \"d\"\ntype = \"todo\"\n#+end_src\n",
            path,
        )
        .unwrap_err();
        assert!(
            err.summary.contains(":config keybindings"),
            "{}",
            err.summary
        );
        assert!(err.summary.contains("line 1"), "{}", err.summary);
        // A stray plain key inside a channel block.
        let err = parse_init_org(
            "#+begin_src toml :config keybindings\norg_dir = \"/tmp/x\"\n[[keybinding]]\ncommand = \"undo\"\nkeys = \"C-x u\"\n#+end_src\n",
            path,
        )
        .unwrap_err();
        assert!(err.summary.contains("org_dir"), "{}", err.summary);
    }

    #[test]
    fn channel_parts_span_blocks_of_the_same_channel() {
        // [[agenda_command.parts]] in a separate block attaches to
        // its parent: the channel's blocks merge in file order.
        let text = "#+begin_src toml :config agenda_commands\n[[agenda_command]]\nkey = \"d\"\nname = \"My day\"\ntype = \"block\"\n#+end_src\n\n#+begin_src toml :config agenda_commands\n[[agenda_command.parts]]\ntype = \"todo\"\nname = \"Waiting\"\nmatch = \"WAIT\"\n#+end_src\n";
        let cfg = parse_init_org(text, Path::new("init.org")).unwrap();
        assert_eq!(cfg.agenda_commands.len(), 1);
        assert_eq!(cfg.agenda_commands[0].parts.len(), 1);
    }

    #[test]
    fn todo_and_capture_channels_replace_the_defaults() {
        let text = "#+begin_src toml :config todo\n[[todo]]\nactive = [\"WAIT\"]\ndone = [\"DONE\"]\n#+end_src\n\n#+begin_src toml :config capture_templates\n[[capture_templates]]\nkey = \"t\"\nname = \"Mine\"\nfile = \"inbox.org\"\ntemplate = \"* TODO %?\"\n#+end_src\n";
        let cfg = parse_init_org(text, Path::new("init.org")).unwrap();
        assert_eq!(cfg.core.todo.len(), 1);
        assert_eq!(cfg.core.todo[0].active, vec!["WAIT".to_string()]);
        assert_eq!(cfg.capture_templates.len(), 1);
        assert_eq!(cfg.capture_templates[0].name, "Mine");
        // An empty channel keeps the defaults.
        let cfg = parse_init_org(
            "#+begin_src toml :config todo\n# nothing yet\n#+end_src\n",
            Path::new("init.org"),
        )
        .unwrap();
        assert_eq!(cfg.core.todo, CoreConfig::default().todo);
        // The syntax_aliases channel replaces the default map.
        let cfg = parse_init_org(
            "#+begin_src toml :config syntax_aliases\n[syntax_aliases]\nmylang = \"lisp\"\n#+end_src\n",
            Path::new("init.org"),
        )
        .unwrap();
        assert_eq!(
            cfg.syntax_aliases.get("mylang").map(String::as_str),
            Some("lisp")
        );
        assert!(!cfg.syntax_aliases.contains_key("emacs-lisp"));
    }

    #[test]
    fn behavior_keys_follow_the_documented_table_order() {
        // The order is the table in `templates/init.org.j2`
        // (* Behavior); keep the rendered block and the table in sync.
        let keys = [
            "org-log-done",
            "log_into_drawer",
            "log_state_time",
            "log_repeat",
            "clock_out_when_done",
            "deadline_warning_days",
            "future_repeats",
            "agenda_dedup",
            "agenda_span",
            "stuck_match",
            "stuck_next",
            "tag_inheritance",
            "tags_exclude_from_inheritance",
            "align_tags_column",
            "fold_drawers",
            "todo_hierarchical_statistics",
            "checkbox_hierarchical_statistics",
        ];
        let rendered = render_init_org(&AppConfig::default());
        let mut last = 0usize;
        for key in keys {
            // The commented-out default form counts for this key.
            let plain = format!("\n{key} =");
            let commented = format!("\n# {key} =");
            let pos = rendered[last..]
                .find(&plain)
                .map(|p| last + p)
                .or_else(|| rendered[last..].find(&commented).map(|p| last + p))
                .unwrap_or_else(|| panic!("{key} missing after offset {last}:\n{rendered}"));
            last = pos + key.len();
        }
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
        let text = "#+begin_src toml\norg_dir = \"/tmp/opencode/agenda-manual-test/org\"\nagenda_files = [\"inbox.org\", \"projects.org\"]\nagenda_span = \"week\"\n#+end_src\n\n#+begin_src toml :config agenda_commands\n[[agenda_command]]\nkey = \"d\"\nname = \"My day\"\ntype = \"block\"\n\n[[agenda_command.parts]]\ntype = \"agenda\"\nspan = 1\nstart-day = \"today\"\n\n[[agenda_command.parts]]\ntype = \"tags-todo\"\nname = \"Work TODOs\"\nmatch = \"+work\"\n\n[[agenda_command.parts]]\ntype = \"todo\"\nname = \"Waiting\"\nmatch = \"WAIT\"\n\n[[agenda_command]]\nkey = \"u\"\nname = \"Upcoming 30d\"\ntype = \"upcoming\"\nspan = 30\n#+end_src\n";
        let cfg = parse_init_org(text, Path::new("init.org")).unwrap();
        let keys: Vec<&str> = cfg.agenda_commands.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["d", "u"], "{:?}", cfg.agenda_commands);
        assert_eq!(cfg.agenda_commands[0].parts.len(), 3);
        assert_eq!(cfg.agenda_commands[0].display_name(), "My day");
        assert_eq!(cfg.agenda_commands[1].typ, "upcoming");
        // The rendered init.org round-trips back to the same commands
        // and to non-default bare keys (the tables live in their
        // :config channel blocks, the plain keys in the untagged
        // ones).
        let mut cfg = cfg;
        cfg.core.deadline_warning_days = 99;
        cfg.capture_id = "id".to_string();
        let rendered = render_init_org(&cfg);
        assert!(rendered.contains("[[agenda_command]]"), "{rendered}");
        let reparsed = parse_init_org(&rendered, Path::new("init.org")).unwrap();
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

    #[test]
    fn window_state_roundtrips_and_rejects_invalid_sizes() {
        let state = WindowState {
            width: 1600.0,
            height: 1000.0,
            maximized: true,
        };
        let text = toml::to_string(&state).unwrap();
        assert_eq!(parse_window_state(&text), Some(state));
        // A file without the maximized key parses as not maximized.
        assert_eq!(
            parse_window_state("width = 800.0\nheight = 600.0\n"),
            Some(WindowState {
                width: 800.0,
                height: 600.0,
                maximized: false,
            })
        );
        // Zero, negative and non-finite sizes are not restorable.
        assert_eq!(parse_window_state("width = 0.0\nheight = 600.0\n"), None);
        assert_eq!(parse_window_state("width = -10.0\nheight = 600.0\n"), None);
        assert_eq!(parse_window_state("width = inf\nheight = 600.0\n"), None);
        assert_eq!(parse_window_state("not toml at all = ="), None);
        // Saving refuses an invalid state instead of clobbering the
        // last real size on disk.
        let dir = std::env::temp_dir().join(format!("orgpaper-winstate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("window-state.toml");
        save_window_state(&path, &state).unwrap();
        assert_eq!(load_window_state(&path), Some(state));
        assert!(
            save_window_state(
                &path,
                &WindowState {
                    width: 0.0,
                    height: 0.0,
                    maximized: false,
                }
            )
            .is_err()
        );
        assert_eq!(load_window_state(&path), Some(state));
        assert_eq!(
            load_window_state(&dir.join("missing.toml")),
            None,
            "a missing file yields no remembered size"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
