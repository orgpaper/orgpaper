use super::*;

impl OrgService {
    // -- spellcheck -------------------------------------------------------------

    pub fn spellcheck_text(
        &self,
        text: &str,
        langs: &[orgpaper_core::spell::LanguageId],
    ) -> Vec<orgpaper_core::spell::Misspelling> {
        match self.spell.lock() {
            Ok(guard) => {
                orgpaper_core::spell::spellcheck_text(text, &self.config().core, langs, &*guard)
            }
            Err(_) => Vec::new(),
        }
    }

    /// Like [`Self::spellcheck_text`] but over an already-parsed
    /// document, so callers that just parsed `text` (decorations)
    /// do not pay for a second full parse. `langs` are the buffer's
    /// concrete active dictionary ids (see [`Self::spell_resolve`]).
    pub fn spellcheck_document(
        &self,
        text: &str,
        doc: &orgcst::Document,
        langs: &[orgpaper_core::spell::LanguageId],
    ) -> Vec<orgpaper_core::spell::Misspelling> {
        match self.spell.lock() {
            Ok(guard) => orgpaper_core::spell::spellcheck_document(text, doc, langs, &*guard),
            Err(_) => Vec::new(),
        }
    }

    /// Union of suggestions across `langs` (deduped, ranked
    /// round-robin, capped at seven by the engine).
    pub fn spell_suggest(
        &self,
        word: &str,
        langs: &[orgpaper_core::spell::LanguageId],
    ) -> Vec<String> {
        match self.spell.lock() {
            Ok(c) => c.suggest(word, langs),
            Err(_) => Vec::new(),
        }
    }

    /// Add `word` to the personal dictionary for exactly `lang`.
    /// Returns false when the word was already known there.
    pub fn spell_add_word(
        &self,
        word: &str,
        lang: &orgpaper_core::spell::LanguageId,
    ) -> Result<bool, String> {
        let mut c = self.spell.lock().map_err(|_| "lock poisoned")?;
        c.add_word(word, lang)
    }

    /// Concrete dictionary ids that exist (system + personal-only).
    pub fn spell_available_languages(&self) -> Vec<orgpaper_core::spell::LanguageId> {
        match self.spell.lock() {
            Ok(c) => c.available_languages(),
            Err(_) => Vec::new(),
        }
    }

    /// Resolve requested codes for one buffer against what exists.
    pub fn spell_resolve(
        &self,
        requested: &[orgpaper_core::spell::LanguageId],
        source: orgpaper_core::spell::LanguageSource,
    ) -> orgpaper_core::spell::ResolvedLanguages {
        match self.spell.lock() {
            Ok(c) => c.resolve(requested, source),
            Err(_) => orgpaper_core::spell::ResolvedLanguages {
                requested: requested.to_vec(),
                active: Vec::new(),
                missing: requested.to_vec(),
                ambiguous: Vec::new(),
                source,
            },
        }
    }

    pub fn spell_source_annotation(&self, id: &orgpaper_core::spell::LanguageId) -> String {
        match self.spell.lock() {
            Ok(c) => c.source_annotation(id),
            Err(_) => String::new(),
        }
    }

    /// Discovery/load problems (bad explicit `spell_path` entries
    /// and friends), for the echo area and the modeline menu.
    pub fn spell_diagnostics(&self) -> Vec<crate::spell::DictionaryDiagnostic> {
        match self.spell.lock() {
            Ok(c) => c.diagnostics(),
            Err(_) => Vec::new(),
        }
    }
}
