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
    /// Key sequence toggling the sidebar (default `C-c s`).
    #[serde(default = "default_sidebar_key")]
    pub sidebar_key: String,
    /// Key sequence toggling the inspector (default `C-c i`).
    #[serde(default = "default_inspector_key")]
    pub inspector_key: String,
    #[serde(default)]
    pub theme: ThemeChoice,
    /// Keybinding profile name; v1 ships `emacs` only.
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
    /// Explicit Hunspell `.dic` paths by language code (`en_US`,
    /// `uk`). A bad explicit path is an error, never silently
    /// replaced by a discovered dictionary.
    #[serde(default)]
    pub spell_path: std::collections::HashMap<String, PathBuf>,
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
    /// Agenda toggle key sequence (Emacs `C-c a` by default).
    #[serde(default = "default_agenda_key")]
    pub agenda_key: String,
    #[serde(default = "default_capture_templates")]
    pub capture_templates: Vec<CaptureTemplateCfg>,
    #[serde(default)]
    pub pinned_docs: Vec<PathBuf>,
    #[serde(default)]
    pub recent_files: Vec<PathBuf>,
    /// Core (parsing/agenda) settings, flattened into the same file.
    #[serde(flatten)]
    pub core: CoreConfig,
}

fn default_org_dir() -> PathBuf {
    default_home().join("org")
}

fn default_agenda_files() -> Vec<PathBuf> {
    vec![PathBuf::from("inbox.org"), PathBuf::from("agenda.org")]
}

fn default_agenda_key() -> String {
    "C-c a".to_string()
}

fn default_find_file_dir() -> PathBuf {
    default_home()
}

fn default_sidebar_key() -> String {
    "C-c s".to_string()
}

fn default_inspector_key() -> String {
    "C-c i".to_string()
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

fn default_spell_personal() -> PathBuf {
    config_dir().join("user-dictionary.txt")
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
            sidebar_key: default_sidebar_key(),
            inspector_key: default_inspector_key(),
            theme: ThemeChoice::default(),
            keymap_profile: default_keymap(),
            agenda_files: default_agenda_files(),
            agenda_key: default_agenda_key(),
            line_numbers: false,
            spell_languages: default_spell_languages(),
            spell_path: Default::default(),
            spell_save_languages: SpellSaveLanguages::default(),
            capture_templates: default_capture_templates(),
            pinned_docs: Vec::new(),
            recent_files: Vec::new(),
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
    pub user_dictionary: PathBuf,
    /// Org Paper's own per-language personal dictionaries
    /// (`<config>/orgpaper/spell/<Lang>.dic`).
    pub spell_personal_dir: PathBuf,
    /// Enchant-compatible personal dictionaries
    /// (`<config>/enchant/<Lang>.dic`), read alongside ours.
    pub enchant_dir: PathBuf,
}

impl Default for Locations {
    fn default() -> Self {
        Locations {
            config_file: config_dir().join("config.toml"),
            init_file: config_dir().join("init.org"),
            index_db: data_dir().join("index.sqlite"),
            user_dictionary: default_spell_personal(),
            spell_personal_dir: config_dir().join("spell"),
            enchant_dir: enchant_dir(),
        }
    }
}

impl Locations {
    pub fn ensure_dirs(&self) -> Result<(), String> {
        for p in [
            &self.config_file,
            &self.init_file,
            &self.index_db,
            &self.user_dictionary,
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
    let theme_name = match cfg.theme {
        ThemeChoice::Paper => "paper",
        ThemeChoice::Graphite => "graphite",
        ThemeChoice::System => "system",
    };
    let org_dir = cfg.org_dir.display().to_string();
    let find_file_dir = cfg.find_file_dir.display().to_string();
    let sidebar_key = &cfg.sidebar_key;
    let inspector_key = &cfg.inspector_key;
    let startup = match &cfg.startup_doc {
        Some(p) => format!(
            "startup_doc = \"{}\"\n",
            p.display().to_string().replace('\\', "\\\\")
        ),
        None => "# startup_doc = \"/path/to/startup.org\"\n".to_string(),
    };
    let core_toml = toml::to_string_pretty(&cfg.core).unwrap_or_default();
    let agenda_files_toml = format!(
        "[{}]",
        cfg.agenda_files
            .iter()
            .map(|f| format!("{:?}", f.display().to_string()))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let agenda_key = &cfg.agenda_key;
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
    format!(
        "#+TITLE: Org Paper settings\n\
         # Edit the toml blocks below and save (C-c C-s) — settings apply\n\
         # immediately, no restart needed. All blocks merge into one config.\n\n\
         * Theme\n\
         Available themes: \"paper\" (light), \"graphite\" (dark),\n\
         \"system\" (follows the OS appearance).\n\n\
         #+begin_src toml\n\
         theme = \"{theme_name}\"\n\
         #+end_src\n\n\
         * Files\n\
         org_dir is where your Org files live. startup_doc (optional) is\n\
         opened at launch instead of the scratch buffer. find_file_dir is\n\
         where C-x C-f starts for buffers without a file (default $HOME).\n\n\
         #+begin_src toml\n\
         org_dir = \"{org_dir}\"\n\
         {startup}\
         find_file_dir = \"{find_file_dir}\"\n\
         #+end_src\n\n\
         * Keybindings\n\
         Keymap profile; v1 ships \"emacs\" only. sidebar_key /\n\
         inspector_key toggle the sidebar / inspector panels.\n\n\
         #+begin_src toml\n\
         keymap_profile = \"{}\"\n\
         sidebar_key = \"{sidebar_key}\"\n\
         inspector_key = \"{inspector_key}\"\n\
         #+end_src\n\n\
         * Line numbers\n\
         Show absolute line numbers in the gutter of every window at\n\
         startup (global-line-number-mode). Can be toggled per window\n\
         with M-x line-number-mode, or globally with the modeline\n\
         button / M-x global-line-number-mode.\n\
         \n\
         #+begin_src toml\n\
         line_numbers = {line_numbers}\n\
         #+end_src\n\n\
         * Spelling\n\
         Default languages (lowest priority). A file overrides them with\n\
         #+SPELL_LANGUAGES: uk_UA en_US   (explicit list, strongest in-file)\n\
         #+LANGUAGE: uk                   (document language, weakest in-file hint)\n\
         and Emacs Local Variables are honored too:\n\
         # ispell-local-dictionary: \"uk_UA,en_US\"\n\
         # jinx-languages: \"uk_UA en_US\"\n\
         A per-buffer choice (modeline, right-click) beats all of these.\n\
         Canonical codes look like uk_UA (uk-UA works too); a bare uk means\n\
         the only Ukrainian dictionary available. Words you add to a dictionary\n\
         go to ~/.config/enchant/<Lang>.dic when that file exists, else to\n\
         ~/.config/orgpaper/spell/<Lang>.dic — never to a system dictionary.\n\
         spell_path overrides autodiscovery with explicit .dic files; a bad path\n\
         is reported as an error, not silently replaced:\n\
         # spell_path = {{ en_US = \"/path/to/en_US.dic\", uk_UA = \"/path/to/uk_UA.dic\" }}\n\
         spell_save_languages: \"ask\" prompts after Change languages, \"always\"\n\
         writes #+SPELL_LANGUAGES to the file, \"never\" keeps the choice buffer-only.\n\n\
         #+begin_src toml\n\
         {}\
         {}\
         {}\
         #+end_src\n\n\
         * Agenda\n\
         org-agenda-files: only these files are searched by the agenda\n\
         (relative to org_dir unless absolute). agenda_key is the key\n\
         sequence that toggles the agenda panel (Emacs: \"C-c a\").\n\
         \n\
         #+begin_src toml\n\
         agenda_files = {agenda_files_toml}\n\
         agenda_key = \"{agenda_key}\"\n\
         #+end_src\n\
         \n\
         * Pinned and recent\n\
         Files pinned to the top of the sidebar (or manage via right-click).\n\n\
         #+begin_src toml\n\
         {}\
         {}\
         #+end_src\n\n\
         * Core and agenda\n\
         Parsing/agenda semantics: TODO sequences, deadline warning,\n\
         tag inheritance, priorities and more (see field names below).\n\n\
         #+begin_src toml\n\
         {core_toml}\
         #+end_src\n\n\
         * Capture templates\n\
         Each entry: key (single-char selector), name, file (relative to\n\
         org_dir unless absolute), optional headline, template text.\n\n\
         #+begin_src toml\n\
         {}\
         #+end_src\n\n\
         ",
        cfg.keymap_profile,
        one("spell_languages", &cfg.spell_languages),
        one("spell_path", &cfg.spell_path),
        one("spell_save_languages", &cfg.spell_save_languages),
        one("pinned_docs", &cfg.pinned_docs),
        one("recent_files", &cfg.recent_files),
        capture_toml,
        line_numbers = cfg.line_numbers,
    )
}

/// Write the settings Org file for `cfg` (first run / legacy migration).
pub fn save_init_org(loc: &Locations, cfg: &AppConfig) -> Result<(), String> {
    loc.ensure_dirs()?;
    std::fs::write(&loc.init_file, render_init_org(cfg))
        .map_err(|e| format!("cannot write {}: {e}", loc.init_file.display()))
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
            user_dictionary: dir.join("user-dictionary.txt"),
            spell_personal_dir: dir.join("spell"),
            enchant_dir: dir.join("enchant"),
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
            user_dictionary: dir.join("user-dictionary.txt"),
            spell_personal_dir: dir.join("spell"),
            enchant_dir: dir.join("enchant"),
        };
        let cfg = load_config(&loc).unwrap();
        assert!(loc.init_file.exists());
        let text = std::fs::read_to_string(&loc.init_file).unwrap();
        assert!(text.contains("#+TITLE:"), "{text}");
        assert!(text.contains("org_dir"), "{text}");
        assert!(text.contains("#+begin_src toml"), "{text}");
        assert_eq!(cfg.org_dir, AppConfig::default().org_dir);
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
            user_dictionary: dir.join("user-dictionary.txt"),
            spell_personal_dir: dir.join("spell"),
            enchant_dir: dir.join("enchant"),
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
    fn tilde_expansion() {
        assert!(expand_tilde_str("~/org").ends_with("org"));
        assert_eq!(expand_tilde_str("/abs/path"), PathBuf::from("/abs/path"));
    }
}
