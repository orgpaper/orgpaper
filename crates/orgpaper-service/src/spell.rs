//! Spellcheck service, in three parts that know nothing about GPUI:
//!
//! - [`DictionaryRegistry`] — which Hunspell dictionaries exist:
//!   explicit `spell_path` entries (validated, never silently
//!   substituted) plus autodiscovery in platform dirs. Language ids
//!   are full stems (`en_US`, `en_GB` stay distinct); a bare `en`
//!   wildcard resolves at use time, not discovery time.
//! - [`SpellService`] — the spellbook engine cache over the registry.
//!   A word is correct when *any* active dictionary (or the personal
//!   dictionary for that language) accepts it.
//! - [`PersonalDictionary`] — per-language word sets. Both
//!   Enchant-compatible files (`<config>/enchant/<Lang>.dic`) and
//!   Org Paper's own (`<config>/orgpaper/spell/<Lang>.dic`) are read;
//!   new words go to the Enchant file when it already exists, else
//!   to the Org Paper one. System dictionaries are never written.
//!   The legacy single-file `user-dictionary.txt` keeps working as a
//!   shared overlay for every language.
//!
//! Note: spellbook is MPL-2.0. We use it as a library dependency only
//! (no modified copies), which keeps the rest of the project under
//! Apache-2.0.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use orgpaper_core::spell::{
    LanguageId, LanguageSource, ResolvedLanguages, SpellChecker, resolve_against_available,
};
use spellbook::Dictionary;

/// A problem found while discovering or loading dictionaries.
/// Surfaced in the echo area (errors) and in the modeline menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictionaryDiagnostic {
    pub language: Option<LanguageId>,
    pub path: Option<PathBuf>,
    pub message: String,
    /// True for problems the user must fix (bad explicit path);
    /// false for skipped broken discoveries.
    pub error: bool,
}

/// One usable Hunspell dictionary pair and where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictionaryInfo {
    pub id: LanguageId,
    pub dic_path: PathBuf,
    pub aff_path: PathBuf,
    pub explicit: bool,
}

/// The catalog of dictionaries that exist, before any loading.
#[derive(Debug, Clone, Default)]
pub struct DictionaryRegistry {
    infos: Vec<DictionaryInfo>,
    diagnostics: Vec<DictionaryDiagnostic>,
}

fn expand_tilde(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    } else if s == "~"
        && let Some(home) = dirs::home_dir()
    {
        return home;
    }
    p.to_path_buf()
}

impl DictionaryRegistry {
    /// Build the catalog from explicit `spell_path` entries (first,
    /// so they win) and then the search dirs in priority order.
    /// Explicit entries pointing at a missing `.dic`/`.aff` pair
    /// become error diagnostics and are *not* replaced by a
    /// discovered dictionary for the same language.
    pub fn discover(
        search_dirs: &[PathBuf],
        explicit: &crate::config::SpellPathConfig,
    ) -> DictionaryRegistry {
        let mut infos: Vec<DictionaryInfo> = Vec::new();
        let mut diagnostics: Vec<DictionaryDiagnostic> = Vec::new();
        let mut seen: HashSet<LanguageId> = HashSet::new();

        let explicit_map = explicit.explicit_map();
        let mut explicit_sorted: Vec<(&String, &PathBuf)> = explicit_map.iter().collect();
        explicit_sorted.sort_by(|a, b| a.0.cmp(b.0));
        for (key, raw_path) in explicit_sorted {
            let Some(id) = LanguageId::parse(key) else {
                diagnostics.push(DictionaryDiagnostic {
                    language: None,
                    path: Some(raw_path.clone()),
                    message: format!("spell_path key {key:?} is not a language code"),
                    error: true,
                });
                continue;
            };
            let path = expand_tilde(raw_path);
            let dic_path = if path.is_dir() {
                path.join(format!("{}.dic", id.as_str()))
            } else if path
                .extension()
                .map(|e| e.eq_ignore_ascii_case("aff"))
                .unwrap_or(false)
            {
                path.with_extension("dic")
            } else {
                path.clone()
            };
            let aff_path = dic_path.with_extension("aff");
            if !dic_path.is_file() || !aff_path.is_file() {
                let missing = if !dic_path.is_file() {
                    format!("dictionary not found at {}", dic_path.display())
                } else {
                    format!("affix file not found at {}", aff_path.display())
                };
                diagnostics.push(DictionaryDiagnostic {
                    language: Some(id.clone()),
                    path: Some(dic_path.clone()),
                    message: format!("{id}: {missing} (spell_path)"),
                    error: true,
                });
                // Claim the id so discovery cannot silently
                // substitute a different dictionary for it.
                seen.insert(id);
                continue;
            }
            seen.insert(id.clone());
            infos.push(DictionaryInfo {
                id,
                dic_path,
                aff_path,
                explicit: true,
            });
        }

        // Plain spell_path entries (string or list form): a directory
        // is scanned for dictionaries (priority right after the map,
        // before system dirs, marked explicit); a `.dic` file names
        // its own language by stem; anything else is an error.
        let mut spell_dirs: Vec<PathBuf> = Vec::new();
        for raw_path in explicit.extra_paths() {
            let path = expand_tilde(&raw_path);
            if path.is_dir() {
                spell_dirs.push(path);
                continue;
            }
            let is_dic_file = path
                .extension()
                .map(|e| e.eq_ignore_ascii_case("dic") || e.eq_ignore_ascii_case("aff"))
                .unwrap_or(false);
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let id = if is_dic_file {
                LanguageId::from_dic_stem(stem)
            } else {
                None
            };
            let Some(id) = id else {
                diagnostics.push(DictionaryDiagnostic {
                    language: None,
                    path: Some(path.clone()),
                    message: format!(
                        "spell_path {:?} is not a dictionary directory or .dic file",
                        raw_path.display().to_string()
                    ),
                    error: true,
                });
                continue;
            };
            let dic_path = if path
                .extension()
                .map(|e| e.eq_ignore_ascii_case("aff"))
                .unwrap_or(false)
            {
                path.with_extension("dic")
            } else {
                path.clone()
            };
            let aff_path = dic_path.with_extension("aff");
            if !dic_path.is_file() || !aff_path.is_file() {
                let missing = if !dic_path.is_file() {
                    format!("dictionary not found at {}", dic_path.display())
                } else {
                    format!("affix file not found at {}", aff_path.display())
                };
                diagnostics.push(DictionaryDiagnostic {
                    language: Some(id.clone()),
                    path: Some(dic_path.clone()),
                    message: format!("{id}: {missing} (spell_path)"),
                    error: true,
                });
                seen.insert(id);
                continue;
            }
            if seen.insert(id.clone()) {
                infos.push(DictionaryInfo {
                    id,
                    dic_path,
                    aff_path,
                    explicit: true,
                });
            }
        }

        let scan_dirs: Vec<(PathBuf, bool)> = spell_dirs
            .iter()
            .map(|d| (d.clone(), true))
            .chain(search_dirs.iter().map(|d| (d.clone(), false)))
            .collect();
        for (dir, dir_explicit) in &scan_dirs {
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            paths.sort();
            for path in paths {
                if !path
                    .extension()
                    .map(|e| e.eq_ignore_ascii_case("dic"))
                    .unwrap_or(false)
                {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let Some(id) = LanguageId::from_dic_stem(stem) else {
                    continue;
                };
                if seen.contains(&id) {
                    continue;
                }
                let aff_path = path.with_extension("aff");
                if !aff_path.is_file() {
                    diagnostics.push(DictionaryDiagnostic {
                        language: Some(id.clone()),
                        path: Some(path.clone()),
                        message: format!("{id}: affix file not found at {}", aff_path.display()),
                        error: false,
                    });
                    seen.insert(id);
                    continue;
                }
                seen.insert(id.clone());
                infos.push(DictionaryInfo {
                    id,
                    dic_path: path,
                    aff_path,
                    explicit: *dir_explicit,
                });
            }
        }

        DictionaryRegistry { infos, diagnostics }
    }

    pub fn infos(&self) -> &[DictionaryInfo] {
        &self.infos
    }

    pub fn diagnostics(&self) -> &[DictionaryDiagnostic] {
        &self.diagnostics
    }

    /// Concrete dictionary ids that exist, sorted.
    pub fn available(&self) -> Vec<LanguageId> {
        let mut v: Vec<LanguageId> = self.infos.iter().map(|i| i.id.clone()).collect();
        v.sort();
        v.dedup();
        v
    }
}

fn load_word_set(path: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Ok(text) = std::fs::read_to_string(path) {
        for line in text.lines() {
            let w = line.trim();
            if !w.is_empty() {
                out.insert(w.to_lowercase());
            }
        }
    }
    out
}

fn append_word(path: &Path, word: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let needs_leading_nl = std::fs::read(path)
        .map(|b| !b.is_empty() && !b.ends_with(b"\n"))
        .unwrap_or(false);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    if needs_leading_nl {
        writeln!(f).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    writeln!(f, "{word}").map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(())
}

/// Per-language personal word sets (Enchant-compatible + Org Paper
/// own files, read unioned; legacy shared file as overlay).
#[derive(Debug)]
pub struct PersonalDictionary {
    enchant_dir: PathBuf,
    own_dir: PathBuf,
    by_lang: HashMap<LanguageId, HashSet<String>>,
    legacy: HashSet<String>,
}

impl PersonalDictionary {
    pub fn load(
        enchant_dir: &Path,
        own_dir: &Path,
        legacy_path: Option<&Path>,
    ) -> PersonalDictionary {
        let mut by_lang: HashMap<LanguageId, HashSet<String>> = HashMap::new();
        for dir in [enchant_dir, own_dir] {
            let Ok(rd) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            paths.sort();
            for path in paths {
                if !path
                    .extension()
                    .map(|e| e.eq_ignore_ascii_case("dic"))
                    .unwrap_or(false)
                {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let Some(id) = LanguageId::from_dic_stem(stem) else {
                    continue;
                };
                by_lang.entry(id).or_default().extend(load_word_set(&path));
            }
        }
        let legacy = legacy_path.map(load_word_set).unwrap_or_default();
        PersonalDictionary {
            enchant_dir: enchant_dir.to_path_buf(),
            own_dir: own_dir.to_path_buf(),
            by_lang,
            legacy,
        }
    }

    /// Languages with at least one personal word, sorted.
    pub fn languages(&self) -> Vec<LanguageId> {
        let mut v: Vec<LanguageId> = self
            .by_lang
            .iter()
            .filter(|(_, words)| !words.is_empty())
            .map(|(l, _)| l.clone())
            .collect();
        v.sort();
        v
    }

    pub fn contains(&self, word: &str, lang: &LanguageId) -> bool {
        let key = word.to_lowercase();
        if self.legacy.contains(&key) {
            return true;
        }
        self.by_lang
            .get(lang)
            .map(|s| s.contains(&key))
            .unwrap_or(false)
    }

    /// Where a new word for `lang` will be written: the Enchant file
    /// when it already exists, else the Org Paper one.
    pub fn target_file(&self, lang: &LanguageId) -> PathBuf {
        let enchant = self.enchant_dir.join(format!("{}.dic", lang.as_str()));
        if enchant.is_file() {
            enchant
        } else {
            self.own_dir.join(format!("{}.dic", lang.as_str()))
        }
    }

    /// Persist `word` for `lang`. Returns false when already known
    /// for that language.
    pub fn add_word(&mut self, word: &str, lang: &LanguageId) -> Result<bool, String> {
        let key = word.to_lowercase();
        if self
            .by_lang
            .get(lang)
            .map(|s| s.contains(&key))
            .unwrap_or(false)
        {
            return Ok(false);
        }
        let path = self.target_file(lang);
        append_word(&path, word)?;
        self.by_lang.entry(lang.clone()).or_default().insert(key);
        Ok(true)
    }
}

/// The `SET <encoding>` declared by an .aff file (read from raw
/// bytes; the declaration itself is ASCII). Defaults to UTF-8.
fn aff_encoding_label(aff: &[u8]) -> String {
    for raw in aff.split(|b| *b == b'\n') {
        let line = String::from_utf8_lossy(raw);
        let mut toks = line.split_whitespace();
        if let Some(first) = toks.next()
            && first.eq_ignore_ascii_case("SET")
            && let Some(second) = toks.next()
        {
            return second.trim().trim_matches('"').to_string();
        }
    }
    "UTF-8".to_string()
}

fn is_utf8_label(label: &str) -> bool {
    let normalized: String = label
        .chars()
        .filter(|c| *c != '-' && *c != '_' && *c != ' ')
        .collect::<String>()
        .to_ascii_uppercase();
    normalized == "UTF8" || normalized == "UTF"
}

/// Decode dictionary bytes in the encoding its .aff declares
/// (KOI8-R, windows-1251, …) to the UTF-8 strings spellbook wants.
/// UTF-8 inputs stay strict: invalid bytes are an error, not
/// silently replacement-charred words.
fn decode_dict_text(bytes: &[u8], label: &str, what: &str) -> Result<String, String> {
    if is_utf8_label(label) {
        String::from_utf8(bytes.to_vec()).map_err(|e| format!("{what} is not valid UTF-8: {e}"))
    } else {
        let enc = encoding_rs::Encoding::for_label(label.as_bytes())
            .ok_or_else(|| format!("unsupported dictionary encoding {label:?}"))?;
        Ok(enc.decode(bytes).0.into_owned())
    }
}

/// Hunspell tolerates aff table headers whose declared row count
/// disagrees with the rows that follow (uk_UA ships `ICONV 64`
/// with two rules); spellbook rejects the whole dictionary.
/// Recount, in memory only, for the counted-table forms:
/// `ICONV n`, `OCONV n`, `MAP n`, `BREAK n`, `REP n` and
/// `SFX/PFX <flag> <Y|N> <n>`.
fn fix_table_counts(aff: &str) -> String {
    let lines: Vec<&str> = aff.lines().collect();
    fn first_tok<'a>(s: &'a str) -> &'a str {
        s.split_whitespace().next().unwrap_or("")
    }
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        if toks.len() == 2
            && matches!(toks[0], "ICONV" | "OCONV" | "MAP" | "BREAK" | "REP")
            && toks[1].parse::<usize>().is_ok()
        {
            let kw = toks[0];
            let count = lines[i + 1..]
                .iter()
                .take_while(|l| first_tok(l) == kw)
                .count();
            out.push(format!("{kw} {count}"));
        } else if toks.len() == 4
            && matches!(toks[0], "SFX" | "PFX")
            && toks[2].len() == 1
            && toks[1].parse::<usize>().is_err()
            && toks[3].parse::<usize>().is_ok()
        {
            let (kw, flag) = (toks[0], toks[1]);
            let count = lines[i + 1..]
                .iter()
                .take_while(|l| {
                    let t: Vec<&str> = l.split_whitespace().collect();
                    t.first() == Some(&kw) && t.get(1) == Some(&flag)
                })
                .count();
            out.push(format!("{kw} {flag} {} {count}", toks[2]));
        } else {
            out.push(line.to_string());
        }
    }
    let mut s = out.join("\n");
    if aff.ends_with('\n') {
        s.push('\n');
    }
    s
}

fn rewrite_set_utf8(aff: &str) -> String {
    let mut s = String::with_capacity(aff.len());
    for line in aff.lines() {
        if line
            .split_whitespace()
            .next()
            .map(|t| t.eq_ignore_ascii_case("SET"))
            .unwrap_or(false)
        {
            s.push_str("SET UTF-8");
        } else {
            s.push_str(line);
        }
        s.push('\n');
    }
    s
}

pub struct SpellService {
    registry: DictionaryRegistry,
    dicts: HashMap<LanguageId, Dictionary>,
    personal: PersonalDictionary,
    load_diagnostics: Vec<DictionaryDiagnostic>,
    /// Memoized suggestions by (word, languages); menu builds ask
    /// repeatedly for the same misspelling.
    suggestion_cache: std::sync::Mutex<HashMap<(String, Vec<LanguageId>), Vec<String>>>,
}

impl SpellService {
    pub fn load(
        search_dirs: &[PathBuf],
        explicit: &crate::config::SpellPathConfig,
        enchant_dir: &Path,
        own_dir: &Path,
        legacy_path: Option<&Path>,
    ) -> SpellService {
        let registry = DictionaryRegistry::discover(search_dirs, explicit);
        let mut dicts = HashMap::new();
        let mut load_diagnostics = Vec::new();
        for info in registry.infos() {
            // Dictionaries are not necessarily UTF-8 on disk: the
            // .aff `SET` line declares the encoding (ru_RU ships
            // KOI8-R). Read bytes, transcode to UTF-8 for spellbook,
            // and repair table counts spellbook is strict about —
            // all in memory; system files are never modified.
            let aff_bytes = match std::fs::read(&info.aff_path) {
                Ok(b) => b,
                Err(e) => {
                    load_diagnostics.push(DictionaryDiagnostic {
                        language: Some(info.id.clone()),
                        path: Some(info.aff_path.clone()),
                        message: format!(
                            "{}: cannot read {}: {e}",
                            info.id,
                            info.aff_path.display()
                        ),
                        error: true,
                    });
                    continue;
                }
            };
            let dic_bytes = match std::fs::read(&info.dic_path) {
                Ok(b) => b,
                Err(e) => {
                    load_diagnostics.push(DictionaryDiagnostic {
                        language: Some(info.id.clone()),
                        path: Some(info.dic_path.clone()),
                        message: format!(
                            "{}: cannot read {}: {e}",
                            info.id,
                            info.dic_path.display()
                        ),
                        error: true,
                    });
                    continue;
                }
            };
            let label = aff_encoding_label(&aff_bytes);
            let dic = match decode_dict_text(&dic_bytes, &label, "dictionary") {
                Ok(d) => d,
                Err(e) => {
                    load_diagnostics.push(DictionaryDiagnostic {
                        language: Some(info.id.clone()),
                        path: Some(info.dic_path.clone()),
                        message: format!("{}: {} ({})", info.id, info.dic_path.display(), e),
                        error: true,
                    });
                    continue;
                }
            };
            let aff_decoded = match decode_dict_text(&aff_bytes, &label, "affix file") {
                Ok(a) => a,
                Err(e) => {
                    load_diagnostics.push(DictionaryDiagnostic {
                        language: Some(info.id.clone()),
                        path: Some(info.aff_path.clone()),
                        message: format!("{}: {} ({e})", info.id, info.aff_path.display()),
                        error: true,
                    });
                    continue;
                }
            };
            let mut aff = fix_table_counts(&aff_decoded);
            if !is_utf8_label(&label) {
                aff = rewrite_set_utf8(&aff);
            }
            // spellbook masks dictionary text as &'static via leaking
            // the owned strings (the dictionaries live for the whole
            // process anyway; a reload leaks a fresh copy).
            let dic_static: &'static str = Box::leak(dic.into_boxed_str());
            let aff_static: &'static str = Box::leak(aff.into_boxed_str());
            match Dictionary::new(aff_static, dic_static) {
                Ok(d) => {
                    dicts.insert(info.id.clone(), d);
                }
                Err(e) => {
                    load_diagnostics.push(DictionaryDiagnostic {
                        language: Some(info.id.clone()),
                        path: Some(info.dic_path.clone()),
                        message: format!(
                            "{}: failed to load {}: {e:?}",
                            info.id,
                            info.dic_path.display()
                        ),
                        error: true,
                    });
                }
            }
        }
        SpellService {
            registry,
            dicts,
            personal: PersonalDictionary::load(enchant_dir, own_dir, legacy_path),
            load_diagnostics,
            suggestion_cache: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Registry discovery problems plus load failures.
    pub fn diagnostics(&self) -> Vec<DictionaryDiagnostic> {
        let mut out: Vec<DictionaryDiagnostic> = self.registry.diagnostics().to_vec();
        out.extend(self.load_diagnostics.iter().cloned());
        out
    }

    /// Dictionary ids that exist: system dictionaries with a loaded
    /// engine, plus personal-only languages.
    pub fn available_languages(&self) -> Vec<LanguageId> {
        let mut v: Vec<LanguageId> = self.dicts.keys().cloned().collect();
        for l in self.personal.languages() {
            if !v.contains(&l) {
                v.push(l);
            }
        }
        v.sort();
        v.dedup();
        v
    }

    /// Languages with a loaded system dictionary (kept name for the
    /// modeline/settings callers that only care about those).
    pub fn languages(&self) -> Vec<LanguageId> {
        self.available_languages()
    }

    /// Resolve requested codes against what exists (system +
    /// personal), with wildcard/bare fallbacks.
    pub fn resolve(&self, requested: &[LanguageId], source: LanguageSource) -> ResolvedLanguages {
        resolve_against_available(requested, &self.available_languages(), source)
    }

    pub fn personal(&self) -> &PersonalDictionary {
        &self.personal
    }

    /// One-line provenance for the language chooser's annotation
    /// column.
    pub fn source_annotation(&self, id: &LanguageId) -> String {
        if let Some(info) = self.registry.infos().iter().find(|i| &i.id == id) {
            if info.explicit {
                return format!("spell_path · {}", info.dic_path.display());
            }
            return "Hunspell dictionary".to_string();
        }
        if self.dicts.contains_key(id) {
            return "Hunspell dictionary".to_string();
        }
        "personal dictionary only".to_string()
    }

    /// Persist a word into the personal dictionary for `lang`.
    /// Returns false if the word was already known there.
    pub fn add_word(&mut self, word: &str, lang: &LanguageId) -> Result<bool, String> {
        self.personal.add_word(word, lang)
    }

    /// Legacy-compatible wrapper (shared dictionary, English).
    pub fn learn_word(&mut self, word: &str) -> bool {
        let lang = LanguageId::parse("en").expect("en parses");
        self.personal.add_word(word, &lang).unwrap_or(false)
    }
}

impl SpellChecker for SpellService {
    fn check(&self, word: &str, langs: &[LanguageId]) -> bool {
        langs.iter().any(|lang| {
            self.personal.contains(word, lang)
                || self.dicts.get(lang).map(|d| d.check(word)).unwrap_or(false)
        })
    }

    fn suggest(&self, word: &str, langs: &[LanguageId]) -> Vec<String> {
        const MAX: usize = 7;
        // Spellbook's default suggester runs ngram similarity over
        // the whole wordlist (~720ms on uk_UA, measured) — far too
        // heavy to run while building a context menu on every
        // open/refresh. The edit-based suggestions without ngram
        // take ~10ms and keep the top corrections; results are
        // additionally cached per (word, languages).
        let key = (word.to_string(), langs.to_vec());
        if let Ok(cache) = self.suggestion_cache.lock()
            && let Some(hit) = cache.get(&key)
        {
            return hit.clone();
        }
        let mut per_lang: Vec<Vec<String>> = Vec::new();
        for lang in langs {
            if let Some(d) = self.dicts.get(lang) {
                let mut out = Vec::new();
                d.suggester()
                    .with_ngram_suggestions(false)
                    .suggest(word, &mut out);
                per_lang.push(out);
            }
        }
        // Round-robin by rank so no language's tail is crowded out,
        // deduped, capped at MAX.
        let merged = {
            let mut out: Vec<String> = Vec::new();
            let mut rank = 0;
            'merge: loop {
                let mut any = false;
                for list in &per_lang {
                    if let Some(s) = list.get(rank) {
                        any = true;
                        if !out.contains(s) {
                            out.push(s.clone());
                            if out.len() >= MAX {
                                break 'merge;
                            }
                        }
                    }
                }
                if !any {
                    break;
                }
                rank += 1;
            }
            out
        };
        if let Ok(mut cache) = self.suggestion_cache.lock() {
            if cache.len() > 512 {
                cache.clear();
            }
            cache.insert(key, merged.clone());
        }
        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lid(s: &str) -> LanguageId {
        LanguageId::parse(s).unwrap()
    }

    fn write_dict(dir: &Path, stem: &str, words: &[&str]) {
        // Real dictionaries ship TRY (the edit alphabet the
        // suggester generates corrections from).
        std::fs::write(
            dir.join(format!("{stem}.aff")),
            "SET UTF-8\nTRY abcdefghijklmnopqrstuvwxyzабвгдеєжзиіїйклмнопрстуфхцчшщьюяАБВГДЕЄЖЗИІЇЙКЛМНОПРСТУФХЦЧШЩЬЮЯ\n",
        )
        .unwrap();
        let mut body = format!("{}\n", words.len());
        for w in words {
            body.push_str(w);
            body.push('\n');
        }
        std::fs::write(dir.join(format!("{stem}.dic")), body).unwrap();
    }

    #[test]
    fn loads_dictionary_and_personal_words() {
        let dir = std::env::temp_dir().join(format!("orgpaper-spell-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("enchant")).unwrap();
        std::fs::create_dir_all(dir.join("own")).unwrap();
        write_dict(&dir, "en_US", &["hello", "world", "test"]);
        write_dict(&dir, "en_GB", &["colour"]);
        write_dict(&dir, "uk_UA", &["привіт", "світ"]);
        std::fs::write(dir.join("legacy.txt"), "orgmode\n").unwrap();
        std::fs::write(dir.join("enchant/uk_UA.dic"), "енчант\n").unwrap();

        let explicit = crate::config::SpellPathConfig::default();
        let mut svc = SpellService::load(
            std::slice::from_ref(&dir),
            &explicit,
            &dir.join("enchant"),
            &dir.join("own"),
            Some(&dir.join("legacy.txt")),
        );
        // Regions stay distinct (regression: en_US/en_GB collapsed).
        assert_eq!(
            svc.languages(),
            vec![lid("en_GB"), lid("en_US"), lid("uk_UA")]
        );
        assert!(svc.check("hello", &[lid("en_US")]));
        assert!(!svc.check("hello", &[lid("en_GB")]));
        assert!(svc.check("colour", &[lid("en_US"), lid("en_GB")]));
        assert!(svc.check("привіт", &[lid("en_US"), lid("uk_UA")]));
        assert!(!svc.check("helo", &[lid("en_US"), lid("uk_UA")]));
        assert!(svc.check("orgmode", &[lid("uk_UA")])); // legacy overlay
        assert!(svc.check("енчант", &[lid("uk_UA")])); // enchant personal
        assert!(!svc.check("енчант", &[lid("en_US")]));
        let sugg = svc.suggest("helo", &[lid("en_US"), lid("uk_UA")]);
        assert!(sugg.iter().any(|s| s == "hello"), "{sugg:?}");

        // Add to a language with an enchant file → goes there.
        assert!(svc.add_word("нова", &lid("uk_UA")).unwrap());
        let enchant = std::fs::read_to_string(dir.join("enchant/uk_UA.dic")).unwrap();
        assert!(enchant.contains("нова"), "{enchant}");
        // Add to a language without one → Org Paper own file.
        assert!(svc.add_word("brandnew", &lid("en_US")).unwrap());
        let own = std::fs::read_to_string(dir.join("own/en_US.dic")).unwrap();
        assert!(own.contains("brandnew"), "{own}");
        assert!(svc.check("brandnew", &[lid("en_US")]));
        // Already known → no duplicate return.
        assert!(!svc.add_word("brandnew", &lid("en_US")).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_missing_is_an_error_not_a_substitute() {
        let dir = std::env::temp_dir().join(format!("orgpaper-spell2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_dict(&dir, "en_US", &["hello"]);
        let mut explicit_map: HashMap<String, PathBuf> = HashMap::new();
        explicit_map.insert("en_US".into(), dir.join("nowhere.dic"));
        let explicit = crate::config::SpellPathConfig::Map(explicit_map);
        let svc = SpellService::load(
            std::slice::from_ref(&dir),
            &explicit,
            &dir.join("enchant"),
            &dir.join("own"),
            None,
        );
        let diags = svc.diagnostics();
        assert!(
            diags
                .iter()
                .any(|d| d.error && d.language == Some(lid("en_US"))),
            "{diags:?}"
        );
        // The discovered en_US must NOT silently take over.
        assert!(
            !svc.languages().contains(&lid("en_US")),
            "{:?}",
            svc.languages()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn spell_path_directory_and_file_paths_load() {
        let dir = std::env::temp_dir().join(format!("orgpaper-spellpath-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("dicts")).unwrap();
        write_dict(&dir.join("dicts"), "en_US", &["hello"]);
        write_dict(&dir.join("dicts"), "uk_UA", &["привіт"]);
        write_dict(&dir, "de_DE", &["hallo"]);
        // Directory form: every dictionary in it is available.
        let by_dir = crate::config::SpellPathConfig::Paths(vec![dir.join("dicts")]);
        let svc = SpellService::load(&[], &by_dir, &dir.join("enchant"), &dir.join("own"), None);
        assert_eq!(svc.languages(), vec![lid("en_US"), lid("uk_UA")]);
        assert!(svc.check("hello", &[lid("en_US")]));
        assert!(svc.check("привіт", &[lid("uk_UA")]));
        // Single-file form: only that dictionary, language from stem.
        let by_file = crate::config::SpellPathConfig::Paths(vec![dir.join("de_DE.dic")]);
        let svc = SpellService::load(&[], &by_file, &dir.join("enchant"), &dir.join("own"), None);
        assert_eq!(svc.languages(), vec![lid("de_DE")]);
        assert!(svc.check("hallo", &[lid("de_DE")]));
        // A bogus path is an error diagnostic, not a silent skip.
        let bogus = crate::config::SpellPathConfig::Paths(vec![dir.join("nope")]);
        let svc = SpellService::load(&[], &bogus, &dir.join("enchant"), &dir.join("own"), None);
        assert!(
            svc.diagnostics().iter().any(|d| d.error),
            "{:?}",
            svc.diagnostics()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn table_counts_are_recounted() {
        // uk_UA ships ICONV 64 with two rules; spellbook rejects
        // the mismatch, the recount makes it loadable.
        let aff = "SET UTF-8\nICONV 64\nICONV ʼ '\nICONV ’ '\n\nSFX ! Y 9\nSFX ! 0 е\n";
        let fixed = fix_table_counts(aff);
        assert!(fixed.contains("ICONV 2\n"), "{fixed}");
        assert!(fixed.contains("SFX ! Y 1\n"), "{fixed}");
        assert_eq!(aff_encoding_label(aff.as_bytes()), "UTF-8");
        assert_eq!(aff_encoding_label(b"SET KOI8-R\nTRY x\n"), "KOI8-R");
    }

    #[test]
    fn koi8r_dictionary_transcodes_and_loads() {
        let dir = std::env::temp_dir().join(format!("orgpaper-spell4-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let enc = encoding_rs::KOI8_R;
        let (dic_bytes, _, _) = enc.encode("2\nпривет\nсвет\n");
        std::fs::write(dir.join("ru_RU.dic"), dic_bytes.as_ref()).unwrap();
        std::fs::write(dir.join("ru_RU.aff"), "SET KOI8-R\n").unwrap();
        let svc = SpellService::load(
            std::slice::from_ref(&dir),
            &crate::config::SpellPathConfig::default(),
            &dir.join("enchant"),
            &dir.join("own"),
            None,
        );
        assert!(svc.diagnostics().is_empty(), "{:?}", svc.diagnostics());
        assert!(
            svc.check("привет", &[lid("ru_RU")]),
            "{:?}",
            svc.languages()
        );
        assert!(!svc.check("приветт", &[lid("ru_RU")]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bare_language_resolves_uniquely() {
        let dir = std::env::temp_dir().join(format!("orgpaper-spell3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_dict(&dir, "uk_UA", &["привіт"]);
        let svc = SpellService::load(
            std::slice::from_ref(&dir),
            &crate::config::SpellPathConfig::default(),
            &dir.join("enchant"),
            &dir.join("own"),
            None,
        );
        let r = svc.resolve(&[lid("uk")], LanguageSource::UserDefaults);
        assert_eq!(r.active, vec![lid("uk_UA")]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
