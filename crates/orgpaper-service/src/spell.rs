//! Spellcheck service: Hunspell dictionaries (spellbook) discovered from
//! explicit config + platform locations, plus a persisted personal
//! dictionary (`user-dictionary.txt`, one word per line).
//!
//! Note: spellbook is MPL-2.0. We use it as a library dependency only
//! (no modified copies), which keeps the rest of the project under
//! Apache-2.0.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use orgpaper_core::spell::SpellChecker;
use spellbook::Dictionary;

pub struct SpellService {
    dicts: HashMap<String, Dictionary>,
    user_words: HashSet<String>,
    user_dict_path: PathBuf,
}

/// Language code from a dictionary file name: `en_US.dic` → `en`,
/// `uk_UA.dic` → `uk`, `english.dic` → `english` (kept verbatim).
pub fn lang_from_dic_name(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".dic")?;
    if let Some((lang, _region)) = stem.split_once('_') {
        if !lang.is_empty() {
            return Some(lang.to_lowercase());
        }
    }
    if stem.len() == 2 && stem.chars().all(|c| c.is_ascii_alphabetic()) {
        return Some(stem.to_lowercase());
    }
    match stem.to_lowercase().as_str() {
        "english" => Some("en".into()),
        "ukrainian" => Some("uk".into()),
        other => Some(other.to_string()),
    }
}

/// Candidate dictionaries from search dirs + explicit config paths.
/// Explicit entries win over discovered ones for the same language.
pub fn dictionary_candidates(
    dirs: &[PathBuf],
    explicit: &HashMap<String, PathBuf>,
) -> Vec<(String, PathBuf, PathBuf)> {
    let mut out: Vec<(String, PathBuf, PathBuf)> = Vec::new();
    let mut seen_langs: HashSet<String> = HashSet::new();
    for (lang, dic) in explicit {
        let aff = dic.with_extension("aff");
        out.push((lang.clone(), dic.clone(), aff));
        seen_langs.insert(lang.clone());
    }
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path
                .extension()
                .map(|e| e.eq_ignore_ascii_case("dic"))
                .unwrap_or(false)
            {
                let Some(lang) = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(lang_from_dic_name)
                else {
                    continue;
                };
                if seen_langs.contains(&lang) {
                    continue;
                }
                seen_langs.insert(lang.clone());
                out.push((lang, path.clone(), path.with_extension("aff")));
            }
        }
    }
    out
}

impl SpellService {
    pub fn load(
        search_dirs: &[PathBuf],
        explicit: &HashMap<String, PathBuf>,
        user_dict_path: &Path,
    ) -> SpellService {
        let mut dicts = HashMap::new();
        for (lang, dic_path, aff_path) in dictionary_candidates(search_dirs, explicit) {
            let Ok(dic) = std::fs::read_to_string(&dic_path) else {
                continue;
            };
            let aff = std::fs::read_to_string(&aff_path).unwrap_or_default();
            // spellbook masks dictionary text as &'static via leaking the
            // owned strings internally? Its API takes &str with lifetime
            // tied to the Dictionary; to keep ownership simple we leak the
            // (small, long-lived) dictionary texts for the process life.
            let dic_static: &'static str = Box::leak(dic.into_boxed_str());
            let aff_static: &'static str = Box::leak(aff.into_boxed_str());
            match Dictionary::new(aff_static, dic_static) {
                Ok(d) => {
                    dicts.insert(lang, d);
                }
                Err(_) => continue,
            }
        }
        let mut user_words = HashSet::new();
        if let Ok(text) = std::fs::read_to_string(user_dict_path) {
            for line in text.lines() {
                let w = line.trim();
                if !w.is_empty() {
                    user_words.insert(w.to_lowercase());
                }
            }
        }
        SpellService {
            dicts,
            user_words,
            user_dict_path: user_dict_path.to_path_buf(),
        }
    }

    /// Languages with a loaded dictionary.
    pub fn languages(&self) -> Vec<String> {
        let mut v: Vec<String> = self.dicts.keys().cloned().collect();
        v.sort();
        v
    }

    pub fn is_user_word(&self, word: &str) -> bool {
        self.user_words.contains(&word.to_lowercase())
    }

    /// Persist a word into the personal dictionary.
    pub fn add_word(&self, word: &str) -> Result<(), String> {
        if let Some(parent) = self.user_dict_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.user_dict_path)
            .map_err(|e| format!("cannot open {}: {e}", self.user_dict_path.display()))?;
        writeln!(f, "{word}")
            .map_err(|e| format!("cannot write {}: {e}", self.user_dict_path.display()))?;
        Ok(())
    }

    /// Add in memory (and persist). Returns false if already present.
    pub fn learn_word(&mut self, word: &str) -> bool {
        let key = word.to_lowercase();
        if self.user_words.insert(key) {
            let _ = self.add_word(word);
            true
        } else {
            false
        }
    }
}

impl SpellChecker for SpellService {
    fn check(&self, word: &str, lang: &str) -> bool {
        if self.user_words.contains(&word.to_lowercase()) {
            return true;
        }
        match self.dicts.get(lang) {
            Some(d) => d.check(word),
            // No dictionary for this language: don't flag.
            None => true,
        }
    }

    fn suggest(&self, word: &str, lang: &str) -> Vec<String> {
        match self.dicts.get(lang) {
            Some(d) => {
                let mut out = Vec::new();
                d.suggest(word, &mut out);
                out
            }
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_dictionary_and_personal_words() {
        let dir = std::env::temp_dir().join(format!("orgpaper-spell-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("en_US.aff"), "SET UTF-8\n").unwrap();
        std::fs::write(dir.join("en_US.dic"), "3\nhello\nworld\ntest\n").unwrap();
        std::fs::write(dir.join("user-dictionary.txt"), "orgmode\n").unwrap();
        let explicit: HashMap<String, PathBuf> = HashMap::new();
        let svc = SpellService::load(&[dir.clone()], &explicit, &dir.join("user-dictionary.txt"));
        assert_eq!(svc.languages(), vec!["en".to_string()]);
        assert!(svc.check("hello", "en"));
        assert!(!svc.check("helo", "en"));
        assert!(svc.check("orgmode", "en")); // personal dictionary
        assert!(svc.check("anything", "uk")); // no uk dictionary: not flagged
        let sugg = svc.suggest("helo", "en");
        assert!(sugg.iter().any(|s| s == "hello"), "{sugg:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dic_name_languages() {
        assert_eq!(lang_from_dic_name("en_US.dic").as_deref(), Some("en"));
        assert_eq!(lang_from_dic_name("uk_UA.dic").as_deref(), Some("uk"));
        assert_eq!(lang_from_dic_name("en.dic").as_deref(), Some("en"));
    }
}
