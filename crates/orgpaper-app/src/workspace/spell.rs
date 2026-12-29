use super::*;
/// Per-buffer spellcheck state. Windows only render the active
/// buffer's state; the dictionary cache on the service is shared,
/// but nothing about the active languages is.
#[derive(Debug, Clone)]
pub struct BufferSpellState {
    pub enabled: bool,
    /// Languages chosen via Change languages for this buffer only;
    /// `None` means follow file settings / user defaults.
    pub override_languages: Option<Vec<LanguageId>>,
    pub resolved: ResolvedLanguages,
}

impl BufferSpellState {
    pub fn available(&self) -> bool {
        !self.resolved.active.is_empty()
    }
}

impl WorkspaceView {
    pub(super) fn build_spell_state(
        &self,
        settings: &orgpaper_core::spell::FileLanguageSettings,
        override_languages: Option<Vec<LanguageId>>,
        enabled: bool,
    ) -> BufferSpellState {
        let user_defaults = self.service.config().spell_languages.clone();
        let (requested, source) =
            resolve_requested(override_languages.as_deref(), settings, &user_defaults);
        let resolved = self.service.spell_resolve(&requested, source);
        BufferSpellState {
            enabled,
            override_languages,
            resolved,
        }
    }

    pub(super) fn spell_editor_for_buffer(
        &self,
        bid: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<EditorView>> {
        self.all_editor_entities()
            .into_iter()
            .find(|e| e.read(cx).buffer.id == bid)
    }

    pub(super) fn sync_spell_to_editors(
        &self,
        bid: usize,
        cx: &mut Context<Self>,
        st: &BufferSpellState,
    ) {
        for ed in self.all_editor_entities() {
            if ed.read(cx).buffer.id == bid {
                let langs = st.resolved.active.clone();
                let enabled = st.enabled;
                ed.update(cx, |e, _| e.set_spell(enabled, langs));
            }
        }
    }

    /// State for `ed`'s buffer, resolved on first use and pushed
    /// into the editor. Called all over (render included) — cheap
    /// once the entry exists.
    pub(super) fn ensure_spell_state(
        &mut self,
        ed: &Entity<EditorView>,
        cx: &mut Context<Self>,
    ) -> BufferSpellState {
        let bid = ed.read(cx).buffer.id;
        if let Some(st) = self.spell_states.get(&bid).cloned() {
            let langs = st.resolved.active.clone();
            ed.update(cx, |e, _| e.set_spell(st.enabled, langs));
            return st;
        }
        let settings = ed.update(cx, |e, _| e.spell_file_settings());
        let st = self.build_spell_state(&settings, None, true);
        self.spell_states.insert(bid, st.clone());
        let langs = st.resolved.active.clone();
        ed.update(cx, |e, _| e.set_spell(st.enabled, langs));
        st
    }

    /// Re-resolve one editor's buffer from its current text
    /// (open/save/revert/init-reload). The per-buffer override and
    /// the enabled flag survive, unless `drop_override_if_file`
    /// and the file now carries its own settings.
    pub(super) fn refresh_spell_state(
        &mut self,
        ed: &Entity<EditorView>,
        cx: &mut Context<Self>,
        drop_override_if_file: bool,
    ) {
        let bid = ed.read(cx).buffer.id;
        let prev = self.spell_states.get(&bid).cloned();
        let settings = ed.update(cx, |e, _| e.spell_file_settings());
        let mut override_languages = prev.as_ref().and_then(|s| s.override_languages.clone());
        if drop_override_if_file && settings.effective().is_some() {
            override_languages = None;
        }
        let enabled = prev.map(|s| s.enabled).unwrap_or(true);
        let st = self.build_spell_state(&settings, override_languages, enabled);
        self.spell_states.insert(bid, st.clone());
        self.sync_spell_to_editors(bid, cx, &st);
    }

    pub(super) fn refresh_spell_for_buffer(
        &mut self,
        bid: usize,
        cx: &mut Context<Self>,
        drop_override_if_file: bool,
    ) {
        if let Some(ed) = self.spell_editor_for_buffer(bid, cx) {
            self.refresh_spell_state(&ed, cx, drop_override_if_file);
        }
    }

    /// Re-resolve every known buffer (a settings reload changed
    /// the user defaults / dictionaries).
    pub(super) fn refresh_all_spell_states(&mut self, cx: &mut Context<Self>) {
        let mut seen: HashSet<usize> = HashSet::new();
        for ed in self.all_editor_entities() {
            let bid = ed.read(cx).buffer.id;
            if seen.insert(bid) {
                if self.spell_states.contains_key(&bid) {
                    self.refresh_spell_state(&ed, cx, false);
                } else {
                    self.ensure_spell_state(&ed, cx);
                }
            }
        }
    }

    /// Per-frame cheap sync: ensure a state per buffer and push it
    /// to every pane showing that buffer.
    pub(super) fn sync_all_spell_states(&mut self, cx: &mut Context<Self>) {
        for ed in self.all_editor_entities() {
            self.ensure_spell_state(&ed, cx);
        }
    }

    /// Echo dictionary problems (bad explicit `spell_path`, load
    /// failures) in the error tone. No-op when all is well.
    pub(super) fn echo_spell_diagnostics(&mut self, cx: &mut Context<Self>) {
        let errs: Vec<String> = self
            .service
            .spell_diagnostics()
            .into_iter()
            .filter(|d| d.error)
            .map(|d| d.message)
            .collect();
        if !errs.is_empty() {
            self.set_status_error(errs.join("; "), cx);
        }
    }

    pub(super) fn toggle_spellcheck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        let st = self.ensure_spell_state(&ed, cx);
        if !st.available() {
            self.open_change_languages(&ed, window, cx);
            return;
        }
        let bid = ed.read(cx).buffer.id;
        let mut st = st;
        st.enabled = !st.enabled;
        self.spell_states.insert(bid, st.clone());
        self.sync_spell_to_editors(bid, cx, &st);
        cx.notify();
    }

    /// Every available language plus informational rows for the
    /// currently requested-but-missing ones. Which rows are
    /// visible is the minibuffer's business: it hides languages
    /// already written as complete segments, so an emptied line
    /// shows everything.
    pub(super) fn spell_candidate_rows(&self, st: &BufferSpellState) -> Vec<Candidate> {
        let mut rows = Vec::new();
        for id in self.service.spell_available_languages() {
            let ann = self.service.spell_source_annotation(&id);
            rows.push(Candidate::new(
                id.to_string(),
                ann,
                Payload::SpellLanguage(id),
            ));
        }
        for id in &st.resolved.missing {
            rows.push(Candidate::new(
                id.to_string(),
                "no dictionary found",
                Payload::SpellUnavailable(id.clone()),
            ));
        }
        for id in &st.resolved.ambiguous {
            rows.push(Candidate::new(
                id.to_string(),
                "multiple dictionaries — pick one above",
                Payload::SpellUnavailable(id.clone()),
            ));
        }
        rows
    }

    /// Open the Jinx-style multi-select for `ed`'s buffer. The
    /// input starts with the currently requested codes.
    pub(super) fn open_change_languages(
        &mut self,
        ed: &Entity<EditorView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let st = self.ensure_spell_state(ed, cx);
        let bid = ed.read(cx).buffer.id;
        let chosen = st.resolved.requested.clone();
        let mut input = chosen
            .iter()
            .map(|l| l.as_str().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        if !input.is_empty() {
            input.push_str(", ");
        }
        let cands = self.spell_candidate_rows(&st);
        self.minibuffer.update(cx, |mb, mcx| {
            mb.open_with_input(
                MiniMode::SpellLanguages,
                "Languages: ",
                input,
                cands,
                false,
                window,
                mcx,
            );
            mb.state.spell_chosen = chosen;
            mb.state.spell_buffer_id = Some(bid);
        });
    }

    /// RET in the language chooser: confirm the whole line.
    /// The input is a comma-separated list (`en_US, uk_UA`); every
    /// segment must resolve to an available dictionary. A trailing
    /// partial segment is completed from the highlighted candidate
    /// (Tab does the same without applying). An empty line clears
    /// the buffer's languages. On any invalid segment: red echo,
    /// minibuffer stays open, nothing is applied.
    pub(super) fn spell_languages_apply_from_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (input, bid, selected) = {
            let mb = self.minibuffer.read(cx);
            (
                mb.state.input.clone(),
                mb.state.spell_buffer_id,
                mb.state.selected_candidate().map(|c| c.payload.clone()),
            )
        };
        let Some(bid) = bid else {
            self.close_minibuffer(window, cx);
            self.set_status_error("Buffer gone", cx);
            return;
        };
        let mut segments: Vec<String> = input.split(',').map(|s| s.trim().to_string()).collect();
        while segments.last().map(|s| s.is_empty()).unwrap_or(false) {
            segments.pop();
        }
        let last_idx = segments.len().saturating_sub(1);
        let mut chosen: Vec<LanguageId> = Vec::new();
        for (idx, seg) in segments.iter().enumerate() {
            if seg.is_empty() {
                continue;
            }
            let push = |chosen: &mut Vec<LanguageId>, id: LanguageId| {
                if !chosen.contains(&id) {
                    chosen.push(id);
                }
            };
            let highlight_language = || match &selected {
                Some(Payload::SpellLanguage(id)) => Some(id.clone()),
                _ => None,
            };
            match LanguageId::parse(seg) {
                Some(id) => {
                    let resolved = self
                        .service
                        .spell_resolve(&[id.clone()], LanguageSource::UserDefaults);
                    if !resolved.active.is_empty() {
                        push(&mut chosen, id);
                        continue;
                    }
                    if idx == last_idx
                        && let Some(cid) = highlight_language()
                    {
                        push(&mut chosen, cid);
                        continue;
                    }
                    let why = if resolved.ambiguous.is_empty() {
                        format!("{id}: no dictionary found. See spell.toml spell_path.")
                    } else {
                        format!("{id}: multiple dictionaries — pick one from the list")
                    };
                    self.set_status_error(why, cx);
                    return;
                }
                None => {
                    if idx == last_idx
                        && let Some(cid) = highlight_language()
                    {
                        push(&mut chosen, cid);
                        continue;
                    }
                    self.set_status_error(format!("{seg} is not a language code (try uk_UA)"), cx);
                    return;
                }
            }
        }
        self.apply_spell_languages(bid, chosen, window, cx);
    }

    /// Apply a finished language choice: set the buffer override,
    /// then (per `spell_save_languages`) ask / always / never
    /// write it to the file.
    pub(super) fn apply_spell_languages(
        &mut self,
        bid: usize,
        chosen: Vec<LanguageId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_minibuffer(window, cx);
        let Some(ed) = self.spell_editor_for_buffer(bid, cx) else {
            self.set_status_error("Buffer gone", cx);
            return;
        };
        let enabled = self
            .spell_states
            .get(&bid)
            .map(|s| s.enabled)
            .unwrap_or(true);
        let settings = ed.update(cx, |e, _| e.spell_file_settings());
        let st = self.build_spell_state(&settings, Some(chosen.clone()), enabled);
        self.spell_states.insert(bid, st.clone());
        self.sync_spell_to_editors(bid, cx, &st);
        let save_mode = self.service.config().spell_save_languages;
        match save_mode {
            SpellSaveLanguages::Always => {
                self.save_spell_languages_to_file(bid, &chosen, cx);
            }
            SpellSaveLanguages::Ask => {
                let cands = vec![
                    Candidate::new("This buffer only", "", Payload::SpellBufferOnly),
                    Candidate::new("Save to file", "", Payload::SpellSaveToFile),
                ];
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.open(
                        MiniMode::SpellLanguagesSave,
                        "Save languages to this file? ",
                        cands,
                        window,
                        mcx,
                    );
                    mb.state.spell_chosen = chosen;
                    mb.state.spell_buffer_id = Some(bid);
                });
            }
            SpellSaveLanguages::Never => {
                self.set_status("Spell languages set for this buffer", cx);
            }
        }
    }

    pub(super) fn save_spell_languages_to_file(
        &mut self,
        bid: usize,
        langs: &[LanguageId],
        cx: &mut Context<Self>,
    ) {
        let Some(ed) = self.spell_editor_for_buffer(bid, cx) else {
            self.set_status_error("Buffer gone", cx);
            return;
        };
        if ed.read(cx).buffer.path.is_none() {
            self.set_status_error(
                "Save to file needs a file-backed buffer — languages apply to this buffer only",
                cx,
            );
            return;
        }
        match ed.update(cx, |e, ecx| e.set_spell_languages_directive(langs, ecx)) {
            Ok(()) => {
                self.refresh_spell_for_buffer(bid, cx, true);
                self.set_status("Languages written to the file header", cx);
            }
            Err(e) => self.set_status_error(e, cx),
        }
    }

    /// Right-click menu for the modeline spell button. Built from
    /// the same item model as the editor menu, so the native
    /// macOS popup and the GPUI popup share it.
    pub(super) fn open_modeline_spell_menu(
        &mut self,
        pos: Point<Pixels>,
        parent_bounds: gpui::Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let ed = self.focused_editor();
        let st = self.ensure_spell_state(&ed, cx);
        let act =
            |label: String, action: EditorMenuAction| EditorMenuItem::Action { label, action };
        let mut items: Vec<EditorMenuItem> = Vec::new();
        if st.available() {
            items.push(act(
                if st.enabled {
                    "Turn spellcheck off".into()
                } else {
                    "Turn spellcheck on".into()
                },
                EditorMenuAction::SpellToggle,
            ));
        } else {
            items.push(act(
                "Spellcheck unavailable — choose languages…".into(),
                EditorMenuAction::SpellChangeLanguages,
            ));
        }
        items.push(EditorMenuItem::Separator);
        items.push(act(
            "Change languages…".into(),
            EditorMenuAction::SpellChangeLanguages,
        ));
        for m in &st.resolved.missing {
            items.push(act(
                format!("{m} — no dictionary found"),
                EditorMenuAction::SpellChangeLanguages,
            ));
        }
        for a in &st.resolved.ambiguous {
            items.push(act(
                format!("{a} — multiple dictionaries, pick one above"),
                EditorMenuAction::SpellChangeLanguages,
            ));
        }
        items.push(EditorMenuItem::Separator);
        items.push(act(
            "Open settings (init.org)".into(),
            EditorMenuAction::SpellOpenSettings,
        ));
        let mut actions: Vec<NativeAction> = Vec::new();
        let entries = Self::editor_items_to_native(&items, &[], &mut actions);
        if self.spawn_native_menu(entries, actions, cx) {
            return;
        }
        self.context_popup_custom = true;
        let bid = ed.read(cx).buffer.id;
        self.editor_menu_ctx = Some((pos, bid));
        self.try_open_context_popup(PopupModel::Editor(items), pos, parent_bounds, cx);
        cx.notify();
    }
}
