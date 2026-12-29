//! Application configuration and on-disk locations.
//!
//! The settings live in plain TOML files in the config dir (one
//! file per area: `appearance.toml`, `sidebar.toml`, …; see
//! [`SETTINGS_FILES`]), read directly by the loader below. Missing
//! files are recreated from the embedded defaults on startup.
//! `init.org` in the same directory is a generated brochure: prose
//! plus one transclude per settings file. It holds no settings
//! itself; saving it changes nothing.
//!
//! Layout (via the `dirs` crate, never hardcoded):
//! config: `config_dir/orgpaper/*.toml` (+ the `init.org` brochure)
//! data:   `data_dir/orgpaper/index.sqlite`
//! user dictionary: next to the config files.

use std::path::{Path, PathBuf};

use orgpaper_core::config::{CoreConfig, FutureRepeats, LogDone, TodoSequenceCfg};
use orgpaper_core::spell::LanguageId;
use serde::{Deserialize, Serialize};

/// Embedded minijinja templates for the generated Org files, kept in
/// `templates/` so the document layout is easy to read and edit.
const INIT_ORG_TEMPLATE: &str = include_str!("../templates/init.org.j2");
const WELCOME_ORG_TEMPLATE: &str = include_str!("../templates/welcome.org.j2");

/// One settings file in the config dir: its name and the default
/// content written when it is missing. The order is the loader's
/// error-reporting order (first broken file wins).
struct SettingsFile {
    name: &'static str,
    template: &'static str,
}

/// The settings files, in load order. Each holds exactly the keys
/// of its area; a key in the wrong file is an unknown-field error
/// naming that file.
const SETTINGS_FILES: &[SettingsFile] = &[
    SettingsFile {
        name: "appearance.toml",
        template: include_str!("../templates/appearance.toml"),
    },
    SettingsFile {
        name: "sidebar.toml",
        template: include_str!("../templates/sidebar.toml"),
    },
    SettingsFile {
        name: "editor.toml",
        template: include_str!("../templates/editor.toml"),
    },
    SettingsFile {
        name: "behavior.toml",
        template: include_str!("../templates/behavior.toml"),
    },
    SettingsFile {
        name: "keybindings.toml",
        template: include_str!("../templates/keybindings.toml"),
    },
    SettingsFile {
        name: "spell.toml",
        template: include_str!("../templates/spell.toml"),
    },
    SettingsFile {
        name: "agenda.toml",
        template: include_str!("../templates/agenda.toml"),
    },
    SettingsFile {
        name: "todo.toml",
        template: include_str!("../templates/todo.toml"),
    },
    SettingsFile {
        name: "capture.toml",
        template: include_str!("../templates/capture.toml"),
    },
    SettingsFile {
        name: "syntax.toml",
        template: include_str!("../templates/syntax.toml"),
    },
];

/// The settings file names, for callers that only need to know
/// whether a path is one of them (the save-reload trigger).
pub const SETTINGS_TOML_NAMES: &[&str] = &[
    "appearance.toml",
    "sidebar.toml",
    "editor.toml",
    "behavior.toml",
    "keybindings.toml",
    "spell.toml",
    "agenda.toml",
    "todo.toml",
    "capture.toml",
    "syntax.toml",
];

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
            // `spell_path = {}` in spell.toml.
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
    #[serde(default)]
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
    /// table in `syntax.toml` so the aliases can be reviewed and adjusted
    /// without a code change. An unresolvable language falls back to
    /// the language-agnostic naive highlighter.
    #[serde(default)]
    pub syntax_aliases: std::collections::BTreeMap<String, String>,
    /// Core (parsing/agenda) settings, flattened into the same file.
    #[serde(flatten)]
    pub core: CoreConfig,
}

// -- per-file settings documents -------------------------------------------
//
// Each settings file parses into its own strict partial struct and
// merges into the aggregate [`AppConfig`] (which stays the in-memory
// model). Field defaults mirror `AppConfig::default()` /
// `CoreConfig::default()`, so an absent key — or an absent file,
// which parses from its generated template — means the default.

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AppearanceCfg {
    #[serde(default)]
    theme: ThemeChoice,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SidebarCfg {
    #[serde(default = "default_org_dir", deserialize_with = "expand_tilde")]
    org_dir: PathBuf,
    #[serde(default, deserialize_with = "expand_tilde_opt")]
    startup_doc: Option<PathBuf>,
    #[serde(default = "default_find_file_dir", deserialize_with = "expand_tilde")]
    find_file_dir: PathBuf,
    #[serde(default, deserialize_with = "expand_tilde_list")]
    pinned_docs: Vec<PathBuf>,
    #[serde(default, deserialize_with = "expand_tilde_list")]
    recent_files: Vec<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditorCfg {
    #[serde(default)]
    line_numbers: bool,
}

fn behavior_default_true() -> bool {
    true
}

fn behavior_default_warning_days() -> i64 {
    14
}

fn behavior_default_stuck_match() -> String {
    "+LEVEL=1".to_string()
}

fn behavior_default_stuck_next() -> Vec<String> {
    vec!["NEXT".to_string()]
}

fn behavior_default_align_tags_column() -> Option<i32> {
    Some(-77)
}

/// The behavior keys: the core settings except the TODO sequences
/// and `priority_default`, which live in `todo.toml`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BehaviorCfg {
    #[serde(default, rename = "org-log-done")]
    org_log_done: LogDone,
    #[serde(default = "behavior_default_warning_days")]
    deadline_warning_days: i64,
    #[serde(default)]
    future_repeats: FutureRepeats,
    #[serde(default = "behavior_default_true")]
    agenda_dedup: bool,
    #[serde(default)]
    agenda_span: orgpaper_core::config::AgendaSpan,
    #[serde(default = "behavior_default_true")]
    log_into_drawer: bool,
    #[serde(default)]
    log_state_time: bool,
    #[serde(default = "behavior_default_stuck_match")]
    stuck_match: String,
    #[serde(default = "behavior_default_stuck_next")]
    stuck_next: Vec<String>,
    #[serde(default = "behavior_default_true")]
    tag_inheritance: bool,
    #[serde(default)]
    tags_exclude_from_inheritance: Vec<String>,
    #[serde(default = "behavior_default_align_tags_column")]
    align_tags_column: Option<i32>,
    #[serde(default = "behavior_default_true")]
    log_repeat: bool,
    #[serde(default = "behavior_default_true")]
    clock_out_when_done: bool,
    #[serde(default = "behavior_default_true")]
    fold_drawers: bool,
    #[serde(default = "behavior_default_true")]
    todo_hierarchical_statistics: bool,
    #[serde(default = "behavior_default_true")]
    checkbox_hierarchical_statistics: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct KeybindingsFileCfg {
    #[serde(default = "default_keymap")]
    keymap_profile: String,
    #[serde(default, rename = "keybinding", alias = "keybindings")]
    keybindings: Vec<KeybindingCfg>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SpellCfg {
    #[serde(default = "default_spell_languages")]
    spell_languages: Vec<LanguageId>,
    #[serde(default)]
    spell_path: SpellPathConfig,
    #[serde(default)]
    spell_save_languages: SpellSaveLanguages,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AgendaFileCfg {
    #[serde(
        default = "default_agenda_files",
        deserialize_with = "expand_tilde_list"
    )]
    agenda_files: Vec<PathBuf>,
    #[serde(default, rename = "agenda_command", alias = "agenda_commands")]
    agenda_commands: Vec<AgendaCommandCfg>,
}

fn todo_default_priority() -> char {
    'B'
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoFileCfg {
    #[serde(default = "todo_default_priority")]
    priority_default: char,
    #[serde(default)]
    todo: Vec<TodoSequenceCfg>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureFileCfg {
    #[serde(default = "default_capture_id")]
    capture_id: String,
    #[serde(default)]
    capture_templates: Vec<CaptureTemplateCfg>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SyntaxFileCfg {
    #[serde(default)]
    syntax_aliases: std::collections::BTreeMap<String, String>,
}

/// Parse one settings file's text into its partial struct, with the
/// failure split by [`toml_config_error`] (file name + line/column).
fn parse_settings_file<T: serde::de::DeserializeOwned>(
    text: &str,
    path: &Path,
) -> Result<T, ConfigError> {
    toml::from_str(text).map_err(|e| toml_config_error(path, text, &e))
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
            capture_templates: Vec::new(),
            agenda_commands: Vec::new(),
            capture_id: default_capture_id(),
            pinned_docs: Vec::new(),
            recent_files: Vec::new(),
            syntax_aliases: Default::default(),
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
    /// Org settings brochure (`init.org`): prose plus a transclude
    /// per settings file. Holds no settings itself; also the anchor
    /// for the settings files' directory (see [`Locations::settings_path`]).
    pub init_file: PathBuf,
    pub index_db: PathBuf,
    /// Org Paper's own per-language personal dictionaries
    /// (`<config>/orgpaper/spell/<Lang>.dic`).
    pub spell_personal_dir: PathBuf,
    /// Enchant-compatible personal dictionaries
    /// (`<config>/enchant/<Lang>.dic`), read alongside ours.
    pub enchant_dir: PathBuf,
    /// First-run welcome document, written when `init.org` is first
    /// created (`data_dir/orgpaper/welcome.org`).
    pub welcome_file: PathBuf,
    /// Runtime-pinned files, one path per line, merged *after* the
    /// `pinned_docs` list from `sidebar.toml` (`config_dir/orgpaper/pinned.txt`).
    /// Pin/unpin from the UI writes here, never to a settings file; a line
    /// `- <path>` suppresses a pin that comes from `sidebar.toml`.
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
            welcome_file: data_dir().join("welcome.org"),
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

    /// Path of one settings file (`appearance.toml`, …) in the
    /// config directory (the `init.org` brochure's directory).
    pub fn settings_path(&self, name: &str) -> PathBuf {
        self.init_file
            .parent()
            .map(|p| p.join(name))
            .unwrap_or_else(|| PathBuf::from(name))
    }

    /// Whether `path` is one of the settings files (by canonical
    /// path when both exist, else by spelling): the save-reload
    /// trigger for settings edits.
    pub fn is_settings_toml(&self, path: &Path) -> bool {
        fn norm(p: &Path) -> PathBuf {
            std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
        }
        let target = norm(path);
        SETTINGS_TOML_NAMES
            .iter()
            .any(|name| norm(&self.settings_path(name)) == target)
    }

    pub fn ensure_dirs(&self) -> Result<(), String> {
        for p in [
            &self.config_file,
            &self.init_file,
            &self.index_db,
            &self.spell_personal_dir,
            &self.welcome_file,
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

/// Header written at the top of a freshly created `pinned.txt`.
pub const PINNED_FILE_HEADER: &str = "# Pinned files, one path per line. This list is merged after the\n# pinned_docs list from sidebar.toml (sidebar pins first, in their written\n# order, then these, in file order; duplicates keep the first).\n# A line starting with '- ' removes a pin that comes from sidebar.toml.\n# Blank lines and lines starting with # are ignored. ~ is expanded.\n";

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

/// Effective pinned list: `sidebar.toml` pins first (in their written
/// order), then `pinned.txt` pins (in file order), minus `- `
/// exclusions, duplicates keeping the first occurrence.
pub fn merged_pinned_docs(
    sidebar_pins: &[PathBuf],
    file_pins: &[PathBuf],
    excludes: &[PathBuf],
    base_dir: &Path,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in sidebar_pins.iter().chain(file_pins.iter()) {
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

/// Read and merge the pinned list for `loc` against the `sidebar.toml`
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
/// appends a plain line (unless `sidebar.toml` already pins the path,
/// in which case any `- ` exclusion is just dropped); unpinning
/// drops the plain line and, for paths pinned from `sidebar.toml`,
/// appends a `- ` exclusion so the unpin survives the merge.
pub fn apply_pin_change(
    text: &str,
    sidebar_pins: &[PathBuf],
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
    let in_sidebar = sidebar_pins
        .iter()
        .any(|p| same_pin_path(p, path, base_dir));
    if pinned {
        lines.retain(
            |l| !matches!(line_path(l), Some((true, p)) if same_pin_path(&p, path, base_dir)),
        );
        if !in_sidebar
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
        if in_sidebar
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
/// the new effective (merged) pinned list. `sidebar_pins` is the
/// current `pinned_docs` list from `sidebar.toml`.
pub fn set_pin(
    loc: &Locations,
    sidebar_pins: &[PathBuf],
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
    let mut new_text = apply_pin_change(&text, sidebar_pins, path, pinned, &base);
    if !existed {
        new_text = format!("{PINNED_FILE_HEADER}{new_text}");
    }
    std::fs::write(&loc.pinned_file, &new_text)
        .map_err(|e| format!("cannot write {}: {e}", loc.pinned_file.display()))?;
    Ok(effective_pinned_docs(loc, sidebar_pins))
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

/// Render the settings brochure from the embedded template
/// (`templates/init.org.j2`): prose plus one transclude per
/// settings file. The only substituted variable is the version.
pub fn render_init_org() -> String {
    render_embedded(
        INIT_ORG_TEMPLATE,
        &minijinja::context! { version => env!("CARGO_PKG_VERSION") },
    )
}

/// Write the settings brochure from [`render_init_org`].
pub fn save_init_org(loc: &Locations) -> Result<(), String> {
    loc.ensure_dirs()?;
    std::fs::write(&loc.init_file, render_init_org())
        .map_err(|e| format!("cannot write {}: {e}", loc.init_file.display()))
}

/// Parse a dotted version ("0.12.0") into a comparable numeric
/// tuple. `None` for anything else, so a malformed version never
/// counts as older.
fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.trim().split('.');
    let major = parts.next()?.trim().parse().ok()?;
    let minor = parts.next()?.trim().parse().ok()?;
    let patch = parts.next()?.trim().parse().ok()?;
    // Exactly three numeric components; anything else (a suffix,
    // extra dots) is not a version this check understands.
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Whether the text of a generated Org file (`init.org`,
/// `welcome.org`) was written by an older version: it carries a
/// `#+version:` line older than the running one. Text without a
/// parsable version line (the user's own file, or a file from
/// before the line was introduced) is not outdated.
fn org_text_is_outdated(text: &str) -> bool {
    let current = parse_version(env!("CARGO_PKG_VERSION")).unwrap_or((0, 0, 0));
    text.lines().any(|line| {
        line.trim_start()
            .to_ascii_lowercase()
            .strip_prefix("#+version:")
            .and_then(parse_version)
            .is_some_and(|written| written < current)
    })
}

/// Whether the generated Org file at `path` should be regenerated:
/// its `#+version:` line is older than the running version. A
/// missing file or one without the line is not outdated; the
/// callers create missing files and keep the line-less case as the
/// user's own.
fn generated_org_is_outdated(path: &Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|text| org_text_is_outdated(&text))
}

/// First-run welcome document, written to the data directory when
/// `init.org` is first created and pinned (in `pinned.txt`) so a new
/// user finds a guided tour in the sidebar. It is not opened
/// automatically: the app starts on the scratch buffer.
pub fn welcome_org() -> String {
    render_embedded(
        WELCOME_ORG_TEMPLATE,
        &minijinja::context! { version => env!("CARGO_PKG_VERSION") },
    )
}

/// First-run companion to a freshly generated `init.org`: write
/// `welcome.org` to the data directory (never overwriting an existing
/// file) and pin it in `pinned.txt`. Returns the welcome path.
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
///
/// Missing settings files (and the `init.org` brochure) are written
/// from their embedded defaults first, best-effort: a file that
/// cannot be written still parses from its template text, so the
/// shipped values (capture templates, keybindings, syntax aliases)
/// apply. The generated Org files follow the app version: an
/// existing `init.org` in the old settings format (it carries TOML
/// source blocks) or one carrying an older `#+version:` is replaced
/// by the brochure, and its values are not carried over (pre-v1, no
/// migration). An existing `welcome.org` carrying an older
/// `#+version:` is regenerated in place; a file the user replaced
/// (no version line) is left alone.
pub fn load_config_detailed(loc: &Locations) -> Result<AppConfig, ConfigError> {
    loc.ensure_dirs().map_err(ConfigError::plain)?;
    if !loc.init_file.exists() {
        let _ = save_init_org(loc);
    } else {
        let replace = std::fs::read_to_string(&loc.init_file).is_ok_and(|text| {
            text.lines().any(|l| {
                l.trim_start()
                    .to_ascii_lowercase()
                    .starts_with("#+begin_src toml")
            }) || org_text_is_outdated(&text)
        });
        if replace {
            let _ = save_init_org(loc);
        }
    }
    // `welcome.org` follows the version like the brochure does, but
    // is only refreshed when it exists: creating and pinning it is
    // the first-run path (see [`ensure_first_run_files`]).
    if generated_org_is_outdated(&loc.welcome_file) {
        let _ = std::fs::write(&loc.welcome_file, welcome_org());
    }
    for file in SETTINGS_FILES {
        let path = loc.settings_path(file.name);
        if !path.exists() {
            let _ = std::fs::write(&path, file.template);
        }
    }
    let mut cfg = AppConfig::default();
    for file in SETTINGS_FILES {
        let path = loc.settings_path(file.name);
        let text = if path.exists() {
            std::fs::read_to_string(&path)
                .map_err(|e| ConfigError::plain(format!("cannot read {}: {e}", path.display())))?
        } else {
            // The write above failed (unwritable config dir): fall
            // back to the template text so defaults still apply.
            file.template.to_string()
        };
        match file.name {
            "appearance.toml" => {
                let f: AppearanceCfg = parse_settings_file(&text, &path)?;
                cfg.theme = f.theme;
            }
            "sidebar.toml" => {
                let f: SidebarCfg = parse_settings_file(&text, &path)?;
                cfg.org_dir = f.org_dir;
                cfg.startup_doc = f.startup_doc;
                cfg.find_file_dir = f.find_file_dir;
                cfg.pinned_docs = f.pinned_docs;
                cfg.recent_files = f.recent_files;
            }
            "editor.toml" => {
                let f: EditorCfg = parse_settings_file(&text, &path)?;
                cfg.line_numbers = f.line_numbers;
            }
            "behavior.toml" => {
                let f: BehaviorCfg = parse_settings_file(&text, &path)?;
                cfg.core.org_log_done = f.org_log_done;
                cfg.core.deadline_warning_days = f.deadline_warning_days;
                cfg.core.future_repeats = f.future_repeats;
                cfg.core.agenda_dedup = f.agenda_dedup;
                cfg.core.agenda_span = f.agenda_span;
                cfg.core.log_into_drawer = f.log_into_drawer;
                cfg.core.log_state_time = f.log_state_time;
                cfg.core.stuck_match = f.stuck_match;
                cfg.core.stuck_next = f.stuck_next;
                cfg.core.tag_inheritance = f.tag_inheritance;
                cfg.core.tags_exclude_from_inheritance = f.tags_exclude_from_inheritance;
                cfg.core.align_tags_column = f.align_tags_column;
                cfg.core.log_repeat = f.log_repeat;
                cfg.core.clock_out_when_done = f.clock_out_when_done;
                cfg.core.fold_drawers = f.fold_drawers;
                cfg.core.todo_hierarchical_statistics = f.todo_hierarchical_statistics;
                cfg.core.checkbox_hierarchical_statistics = f.checkbox_hierarchical_statistics;
            }
            "keybindings.toml" => {
                let f: KeybindingsFileCfg = parse_settings_file(&text, &path)?;
                cfg.keymap_profile = f.keymap_profile;
                cfg.keybindings = f.keybindings;
            }
            "spell.toml" => {
                let f: SpellCfg = parse_settings_file(&text, &path)?;
                cfg.spell_languages = f.spell_languages;
                cfg.spell_path = f.spell_path;
                cfg.spell_save_languages = f.spell_save_languages;
            }
            "agenda.toml" => {
                let f: AgendaFileCfg = parse_settings_file(&text, &path)?;
                cfg.agenda_files = f.agenda_files;
                cfg.agenda_commands = f.agenda_commands;
            }
            "todo.toml" => {
                let f: TodoFileCfg = parse_settings_file(&text, &path)?;
                cfg.core.priority_default = f.priority_default;
                if !f.todo.is_empty() {
                    cfg.core.todo = f.todo;
                }
            }
            "capture.toml" => {
                let f: CaptureFileCfg = parse_settings_file(&text, &path)?;
                cfg.capture_id = f.capture_id;
                cfg.capture_templates = f.capture_templates;
            }
            "syntax.toml" => {
                let f: SyntaxFileCfg = parse_settings_file(&text, &path)?;
                cfg.syntax_aliases = f.syntax_aliases;
            }
            _ => unreachable!("registry names are matched exhaustively above"),
        }
    }
    Ok(cfg)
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
        std::fs::write(loc.settings_path("editor.toml"), "this is not = toml\n").unwrap();
        let err = load_config_detailed(&loc).unwrap_err();
        // The summary names the broken file, not a merged document.
        assert!(
            err.summary.contains("editor.toml"),
            "summary: {}",
            err.summary
        );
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
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            loc.settings_path("sidebar.toml"),
            "org_dir = \"/tmp/my-org\"\npinned_docs = [\"/tmp/my-org/index.org\"]\n",
        )
        .unwrap();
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
        // The brochure transcludes every settings file and holds
        // no TOML blocks of its own.
        for name in SETTINGS_TOML_NAMES {
            assert!(
                text.contains(&format!("#+transclude: [[file:./{name}][{name}]]")),
                "{name} missing from brochure:\n{text}"
            );
            assert!(loc.settings_path(name).exists(), "{name} not generated");
        }
        assert!(!text.contains("#+begin_src toml"), "{text}");
        assert_eq!(cfg.org_dir, AppConfig::default().org_dir);
        // The first load parses the just-written template back, so
        // the values it ships apply from the first launch: the two
        // keybindings, the capture templates, the syntax aliases.
        assert_eq!(cfg.keybindings.len(), 2);
        let capture_keys: Vec<&str> = cfg
            .capture_templates
            .iter()
            .map(|t| t.key.as_str())
            .collect();
        assert_eq!(capture_keys, vec!["t", "s"]);
        assert_eq!(
            cfg.syntax_aliases.get("emacs-lisp").map(String::as_str),
            Some("lisp")
        );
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
        // The generated syntax.toml carries the editable
        // `[syntax_aliases]` table shipped by the template.
        let loaded = load_config(&loc).unwrap();
        let text = std::fs::read_to_string(loc.settings_path("syntax.toml")).unwrap();
        assert!(text.contains("[syntax_aliases]"), "{text}");
        assert!(text.contains("\"emacs-lisp\" = \"lisp\""), "{text}");
        assert_eq!(
            loaded.syntax_aliases.get("emacs-lisp").map(String::as_str),
            Some("lisp")
        );
        // A hand-written syntax.toml is the whole table: entries
        // not listed there simply do not exist (no code defaults).
        std::fs::write(
            loc.settings_path("syntax.toml"),
            "[syntax_aliases]\nmylang = \"lisp\"\n",
        )
        .unwrap();
        let loaded = load_config(&loc).unwrap();
        assert_eq!(
            loaded.syntax_aliases.get("mylang").map(String::as_str),
            Some("lisp")
        );
        assert!(!loaded.syntax_aliases.contains_key("emacs-lisp"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_files_merge_into_one_config() {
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
            loc.settings_path("appearance.toml"),
            "theme = \"graphite\"\n",
        )
        .unwrap();
        std::fs::write(
            loc.settings_path("sidebar.toml"),
            "org_dir = \"/tmp/my-org\"\n",
        )
        .unwrap();
        std::fs::write(loc.settings_path("behavior.toml"), "agenda_dedup = false\n").unwrap();
        let cfg = load_config(&loc).unwrap();
        assert_eq!(cfg.org_dir, PathBuf::from("/tmp/my-org"));
        assert!(matches!(cfg.theme, ThemeChoice::Graphite));
        assert!(!cfg.core.agenda_dedup);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_init_org_is_replaced_by_the_brochure() {
        let dir = std::env::temp_dir().join(format!("orgpaper-legacy-{}", std::process::id()));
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
            "#+begin_src toml\ntheme = \"graphite\"\n#+end_src\n",
        )
        .unwrap();
        let cfg = load_config(&loc).unwrap();
        // The old blocks are ignored (no migration) and the file
        // becomes the brochure; settings come from the TOML files.
        assert!(matches!(cfg.theme, ThemeChoice::Paper));
        let text = std::fs::read_to_string(&loc.init_file).unwrap();
        assert!(text.contains("#+transclude:"), "{text}");
        assert!(!text.contains("#+begin_src toml"), "{text}");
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
    fn generated_brochure_and_settings_roundtrip() {
        let rendered = render_init_org();
        assert!(
            rendered.contains("#+title: Org Paper settings"),
            "{rendered}"
        );
        assert!(rendered.contains("#+version:"), "{rendered}");
        // The brochure holds no settings: one transclude per file.
        assert!(!rendered.contains("#+begin_src toml"), "{rendered}");
        for name in SETTINGS_TOML_NAMES {
            assert!(
                rendered.contains(&format!(
                    "#+transclude: [[file:./{name}][{name}]] :src toml"
                )),
                "{name} missing from brochure:\n{rendered}"
            );
        }
        // Home-relative defaults use ~, not a baked $HOME.
        let sidebar = SETTINGS_FILES
            .iter()
            .find(|f| f.name == "sidebar.toml")
            .unwrap()
            .template;
        assert!(sidebar.contains("org_dir = \"~/org\""), "{sidebar}");
        assert!(sidebar.contains("find_file_dir = \"~/\""), "{sidebar}");
        // The generated settings files parse back to exactly the
        // shipped values on a first load.
        let dir =
            std::env::temp_dir().join(format!("orgpaper-cfg-roundtrip-{}", std::process::id()));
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
        let reparsed = load_config(&loc).unwrap();
        assert_eq!(reparsed.keybindings.len(), 2);
        assert_eq!(reparsed.keybindings[0].command, "toggle-agenda");
        assert_eq!(reparsed.keybindings[0].keys.as_slice(), ["C-c a"]);
        assert_eq!(reparsed.keybindings[1].command, "org-capture");
        assert_eq!(reparsed.keybindings[1].keys.as_slice(), ["C-c c"]);
        assert_eq!(reparsed.org_dir, AppConfig::default().org_dir);
        assert_eq!(reparsed.find_file_dir, AppConfig::default().find_file_dir);
        assert_eq!(reparsed.core.todo.len(), 1);
        assert_eq!(reparsed.core.todo[0].active, vec!["TODO", "NEXT"]);
        assert_eq!(reparsed.core.priority_default, 'B');
        assert_eq!(reparsed.core.deadline_warning_days, 14);
        assert!(reparsed.spell_path.is_empty());
        assert!(reparsed.agenda_commands.is_empty());
        let capture_keys: Vec<&str> = reparsed
            .capture_templates
            .iter()
            .map(|t| t.key.as_str())
            .collect();
        assert_eq!(capture_keys, vec!["t", "s"]);
        assert_eq!(reparsed.capture_templates[0].name, "Task (Inbox)");
        assert_eq!(reparsed.capture_templates[1].name, "Scheduled Task");
        assert_eq!(reparsed.syntax_aliases.len(), 13);
        assert_eq!(
            reparsed
                .syntax_aliases
                .get("emacs-lisp")
                .map(String::as_str),
            Some("lisp")
        );
        let _ = std::fs::remove_dir_all(&dir);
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

    fn temp_locations(label: &str) -> (PathBuf, Locations) {
        let dir = std::env::temp_dir().join(format!("orgpaper-{label}-{}", std::process::id()));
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
        (dir, loc)
    }

    #[test]
    fn unknown_key_in_a_settings_file_is_an_error_naming_the_file() {
        let (dir, loc) = temp_locations("cfg-wrongfile");
        // org_dir belongs in sidebar.toml, not behavior.toml.
        std::fs::write(loc.settings_path("behavior.toml"), "org_dir = \"/tmp/x\"\n").unwrap();
        let err = load_config_detailed(&loc).unwrap_err();
        assert!(err.summary.contains("behavior.toml"), "{}", err.summary);
        assert!(err.summary.contains("org_dir"), "{}", err.summary);
        // A table of another area's file is likewise refused.
        std::fs::write(loc.settings_path("behavior.toml"), "# fixed\n").unwrap();
        std::fs::write(
            loc.settings_path("keybindings.toml"),
            "keymap_profile = \"emacs\"\n\n[[agenda_command]]\nkey = \"d\"\n",
        )
        .unwrap();
        let err = load_config_detailed(&loc).unwrap_err();
        assert!(err.summary.contains("keybindings.toml"), "{}", err.summary);
        assert!(err.summary.contains("agenda_command"), "{}", err.summary);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn todo_and_capture_files_replace_the_defaults() {
        let (dir, loc) = temp_locations("cfg-todocap");
        // priority_default alone: the core default sequences stay.
        std::fs::write(loc.settings_path("todo.toml"), "priority_default = \"A\"\n").unwrap();
        let cfg = load_config(&loc).unwrap();
        assert_eq!(cfg.core.priority_default, 'A');
        assert_eq!(cfg.core.todo, CoreConfig::default().todo);
        // A [[todo]] table replaces the sequences wholesale.
        std::fs::write(
            loc.settings_path("todo.toml"),
            "[[todo]]\nactive = [\"WAIT\"]\ndone = [\"DONE\"]\n",
        )
        .unwrap();
        let cfg = load_config(&loc).unwrap();
        assert_eq!(cfg.core.todo.len(), 1);
        assert_eq!(cfg.core.todo[0].active, vec!["WAIT".to_string()]);
        assert_eq!(cfg.core.priority_default, 'B');
        // An empty capture.toml is just empty: the generated file
        // carried the shipped templates, a hand-emptied one has none.
        std::fs::write(loc.settings_path("capture.toml"), "# nothing yet\n").unwrap();
        let cfg = load_config(&loc).unwrap();
        assert!(cfg.capture_templates.is_empty());
        assert_eq!(cfg.capture_id, "off");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agenda_parts_attach_within_agenda_toml() {
        let f: AgendaFileCfg = toml::from_str(
            "[[agenda_command]]\nkey = \"d\"\nname = \"My day\"\ntype = \"block\"\n\n[[agenda_command.parts]]\ntype = \"todo\"\nname = \"Waiting\"\nmatch = \"WAIT\"\n",
        )
        .unwrap();
        assert_eq!(f.agenda_commands.len(), 1);
        assert_eq!(f.agenda_commands[0].parts.len(), 1);
        assert_eq!(
            f.agenda_commands[0].parts[0].name.as_deref(),
            Some("Waiting")
        );
        // The generated agenda.toml (commented example only) has
        // no commands and the default agenda files.
        let template = SETTINGS_FILES
            .iter()
            .find(|f| f.name == "agenda.toml")
            .unwrap()
            .template;
        let f: AgendaFileCfg = toml::from_str(template).unwrap();
        assert!(f.agenda_commands.is_empty());
        assert_eq!(f.agenda_files, default_agenda_files());
    }

    #[test]
    fn behavior_keys_follow_the_documented_table_order() {
        // The order is the table in `templates/init.org.j2`
        // (* Behavior); keep behavior.toml and the table in sync.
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
        // Leading newline so the first key (at the template's
        // start, with no header comment) matches the `\nkey =`
        // search below like every other key.
        let rendered = format!(
            "\n{}",
            SETTINGS_FILES
                .iter()
                .find(|f| f.name == "behavior.toml")
                .unwrap()
                .template
        );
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
    }

    #[test]
    fn pinned_file_merges_after_sidebar_pins() {
        let base = PathBuf::from("/tmp");
        let init = vec![PathBuf::from("/a.org"), PathBuf::from("/b.org")];
        let text = "/c.org\n/a.org\n- /b.org\n# comment\n\n/d.org\n";
        let (pins, excludes) = parse_pinned_file(text, &base);
        let merged = merged_pinned_docs(&init, &pins, &excludes, &base);
        // Sidebar order first (b excluded), then file order, deduped.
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
        // Unpinning a sidebar pin adds an exclusion, keeps everybody else.
        let text3 = apply_pin_change(text, &init, Path::new("/a.org"), false, &base);
        assert!(text3.contains("- /a.org"), "{text3}");
        assert!(text3.contains("/c.org"), "{text3}");
        // Re-pinning an excluded sidebar pin drops the exclusion only.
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
        save_init_org(&loc).unwrap();
        let welcome = ensure_first_run_files(&loc, &cfg).unwrap();
        assert!(welcome.exists());
        let text = std::fs::read_to_string(&welcome).unwrap();
        assert!(text.contains("#+title: Welcome to Org Paper"), "{text}");
        assert!(
            text.contains(&format!("#+version: {}", env!("CARGO_PKG_VERSION"))),
            "{text}"
        );
        // Pinned via pinned.txt (no settings file is rewritten).
        let effective = effective_pinned_docs(&loc, &cfg.pinned_docs);
        assert_eq!(effective, vec![welcome.clone()]);
        // Idempotent: a user-edited welcome.org is never overwritten.
        std::fs::write(&welcome, "mine\n").unwrap();
        ensure_first_run_files(&loc, &cfg).unwrap();
        assert_eq!(std::fs::read_to_string(&welcome).unwrap(), "mine\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_version_compares_numerically() {
        assert_eq!(parse_version("0.9.0"), Some((0, 9, 0)));
        assert_eq!(parse_version(" 1.2.3 "), Some((1, 2, 3)));
        // Numeric order, not lexicographic.
        assert!(parse_version("0.9.0") < parse_version("0.10.0"));
        assert_eq!(parse_version("not-a-version"), None);
        assert_eq!(parse_version("0.12"), None);
        assert_eq!(parse_version("0.12.0.1"), None);
    }

    #[test]
    fn org_text_outdated_follows_the_running_version() {
        let current = env!("CARGO_PKG_VERSION");
        assert!(org_text_is_outdated("#+version: 0.0.1\n"));
        // The keyword is matched case-insensitively.
        assert!(org_text_is_outdated("#+VERSION: 0.0.1\n"));
        assert!(!org_text_is_outdated(&format!("#+version: {current}\n")));
        // A newer file (an app downgrade) is not overwritten.
        assert!(!org_text_is_outdated("#+version: 999.0.0\n"));
        // No version line, or an unparsable one: left alone.
        assert!(!org_text_is_outdated("#+title: mine\n"));
        assert!(!org_text_is_outdated("#+version: not-a-version\n"));
    }

    #[test]
    fn generated_org_files_refresh_when_their_version_is_older() {
        let dir = std::env::temp_dir().join(format!("orgpaper-ver-{}", std::process::id()));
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
        let current = env!("CARGO_PKG_VERSION");
        // Both files come from an older version.
        std::fs::write(
            &loc.init_file,
            "#+title: Org Paper settings\n#+version: 0.0.1\n\nold brochure\n",
        )
        .unwrap();
        std::fs::write(
            &loc.welcome_file,
            "#+title: Welcome to Org Paper\n#+version: 0.0.1\n\nold tour\n",
        )
        .unwrap();
        load_config(&loc).unwrap();
        let init = std::fs::read_to_string(&loc.init_file).unwrap();
        assert!(init.contains(&format!("#+version: {current}")), "{init}");
        assert!(
            init.contains("#+transclude: [[file:./appearance.toml][appearance.toml]]"),
            "{init}"
        );
        let welcome = std::fs::read_to_string(&loc.welcome_file).unwrap();
        assert!(
            welcome.contains(&format!("#+version: {current}")),
            "{welcome}"
        );
        assert!(!welcome.contains("old tour"), "{welcome}");
        // A file carrying the running version is left alone, even
        // when the user edited it.
        let edited = format!("#+version: {current}\n\nmine\n");
        std::fs::write(&loc.init_file, &edited).unwrap();
        std::fs::write(&loc.welcome_file, &edited).unwrap();
        load_config(&loc).unwrap();
        assert_eq!(std::fs::read_to_string(&loc.init_file).unwrap(), edited);
        assert_eq!(std::fs::read_to_string(&loc.welcome_file).unwrap(), edited);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agenda_commands_parse_block_and_upcoming() {
        let text = "agenda_files = [\"inbox.org\", \"projects.org\"]\n\n[[agenda_command]]\nkey = \"d\"\nname = \"My day\"\ntype = \"block\"\n\n[[agenda_command.parts]]\ntype = \"agenda\"\nspan = 1\nstart-day = \"today\"\n\n[[agenda_command.parts]]\ntype = \"tags-todo\"\nname = \"Work TODOs\"\nmatch = \"+work\"\n\n[[agenda_command.parts]]\ntype = \"todo\"\nname = \"Waiting\"\nmatch = \"WAIT\"\n\n[[agenda_command]]\nkey = \"u\"\nname = \"Upcoming 30d\"\ntype = \"upcoming\"\nspan = 30\n";
        let cfg: AgendaFileCfg = toml::from_str(text).unwrap();
        let keys: Vec<&str> = cfg.agenda_commands.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(keys, vec!["d", "u"], "{:?}", cfg.agenda_commands);
        assert_eq!(cfg.agenda_commands[0].parts.len(), 3);
        assert_eq!(cfg.agenda_commands[0].display_name(), "My day");
        assert_eq!(cfg.agenda_commands[1].typ, "upcoming");
        assert_eq!(
            cfg.agenda_files,
            vec![PathBuf::from("inbox.org"), PathBuf::from("projects.org")]
        );
        // The shipped template carries only a commented agenda
        // example, so it parses to no custom commands (covered
        // against the generated file in the roundtrip test).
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
