use super::*;

impl EditorView {
    /// (Re)start the typing quiet period: the word under the caret
    /// stays unflagged until `SPELL_QUIET` after the last edit.
    /// Each keystroke spawns a timer; only the last one's expiry
    /// finds the deadline actually reached (earlier expiries just
    /// force a recompute that still filters, harmlessly).
    pub(super) fn arm_spell_quiet(&mut self, cx: &mut Context<Self>) {
        self.spell_quiet_until = Instant::now() + SPELL_QUIET;
        cx.spawn(
            async move |this: WeakEntity<EditorView>, cx: &mut AsyncApp| {
                cx.background_executor().timer(SPELL_QUIET).await;
                let _ = this.update(cx, |v, cx| {
                    v.spell_force = true;
                    cx.notify();
                });
            },
        )
        .detach();
    }

    pub fn spell_error_count(&self) -> usize {
        self.spell.len()
    }

    /// Push the buffer's spell state (enabled + active languages)
    /// from the workspace. No-op when nothing changed.
    pub fn set_spell(&mut self, enabled: bool, langs: Vec<LanguageId>) {
        if self.spell_enabled == enabled && self.spell_languages == langs {
            return;
        }
        self.spell_enabled = enabled;
        self.spell_languages = langs;
        self.spell_stale = true;
        self.spell_force = true;
        if !enabled {
            self.spell_raw = Vec::new();
            self.spell = Vec::new();
        }
    }

    /// Force an immediate spell recheck on the next render
    /// (language change, dictionary edit, revert…).
    pub fn force_spell_recheck(&mut self) {
        self.spell_stale = true;
        self.spell_force = true;
        self.spell_quiet_until = Instant::now() - SPELL_QUIET;
    }

    /// File-level language settings of this buffer's current text,
    /// from the last parsed document when available.
    pub fn spell_file_settings(&self) -> orgpaper_core::spell::FileLanguageSettings {
        match &self.document {
            Some(doc) if doc.source() == self.buffer.text.as_str() => {
                orgpaper_core::spell::file_language_settings(doc)
            }
            _ => orgpaper_core::spell::file_language_settings_from_text(&self.buffer.text),
        }
    }

    /// The misspelling at the caret (raw list, so it also answers
    /// during the quiet period for the context menu).
    pub fn misspelling_at_caret(&self) -> Option<Misspelling> {
        let caret = self.buffer.cursor();
        self.spell_raw
            .iter()
            .find(|m| m.start <= caret && caret <= m.end)
            .cloned()
    }

    /// Replace a misspelling with a chosen correction and recheck.
    pub fn replace_misspelling(
        &mut self,
        m: &Misspelling,
        replacement: &str,
        cx: &mut Context<Self>,
    ) {
        let start = m.start.min(self.buffer.text.len());
        let end = m.end.min(self.buffer.text.len()).max(start);
        self.buffer
            .replace_range(start, end, replacement, Group::New);
        self.force_spell_recheck();
        self.after_text_change(cx);
    }

    /// Write `#+SPELL_LANGUAGES: <langs>` into the buffer's header
    /// cluster (replacing the first existing directive and dropping
    /// duplicates; inserting after the last leading `#+KEY:` line,
    /// else at the top). One undoable edit; caret/selection are
    /// mapped through it. The file is not saved here — the next
    /// save both persists and re-resolves from the directive.
    pub fn set_spell_languages_directive(
        &mut self,
        langs: &[LanguageId],
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if langs.is_empty() {
            return Err("no languages to save".into());
        }
        let line = format!(
            "#+SPELL_LANGUAGES: {}",
            langs
                .iter()
                .map(|l| l.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        );
        let text = self.buffer.text.clone();
        let (start, end, replacement) = spell_directive_edit(&text, &line);
        if text[start..end] == replacement {
            return Ok(());
        }
        let old_anchor = self.buffer.anchor;
        let old_head = self.buffer.head;
        let delta = replacement.len() as i64 - (end - start) as i64;
        let map = |off: usize| -> usize {
            if off >= end {
                (off as i64 + delta).max(0) as usize
            } else if off > start {
                start + replacement.len()
            } else {
                off
            }
        };
        let new_anchor = map(old_anchor);
        let new_head = map(old_head);
        self.buffer
            .replace_range(start, end, &replacement, Group::New);
        self.buffer.anchor = crate::buffer::clamp_boundary(&self.buffer.text, new_anchor);
        self.buffer.head = crate::buffer::clamp_boundary(&self.buffer.text, new_head);
        self.force_spell_recheck();
        self.after_text_change(cx);
        Ok(())
    }
}
