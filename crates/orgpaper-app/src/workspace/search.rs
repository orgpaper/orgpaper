use super::*;
/// Build find-file candidates for one directory (dirs first,
/// hidden only when `partial` starts with a dot). Paths stay
/// lexical as listed (symlink spellings preserved). Org files
/// carry their `#+TITLE:` as aux text (shown in the title column
/// and matched below filename hits).
pub fn build_find_candidates(service: &OrgService, dir: &Path, partial: &str) -> Vec<Candidate> {
    let include_hidden = partial.starts_with('.');
    let Ok(entries) = service.list_dir_entries(dir) else {
        return Vec::new();
    };
    let org_paths: Vec<PathBuf> = entries
        .iter()
        .filter(|e| !e.is_dir && e.is_org)
        .map(|e| e.path.clone())
        .collect();
    let titles = service.file_titles(&org_paths);
    let title_of: std::collections::HashMap<&Path, &str> = org_paths
        .iter()
        .zip(titles.iter())
        .filter_map(|(p, t)| t.as_ref().map(|t| (p.as_path(), t.as_str())))
        .collect();
    let mut out = Vec::new();
    for e in entries {
        let name = e
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !include_hidden && name.starts_with('.') {
            continue;
        }
        let path = e.path.clone();
        if e.is_dir {
            out.push(Candidate::new(
                format!("{name}/"),
                "directory",
                Payload::DirPath(path),
            ));
        } else {
            let cand = Candidate::new(
                name,
                if e.is_org { "Org file" } else { "file" },
                Payload::FilePath(path.clone()),
            );
            let cand = match title_of.get(path.as_path()) {
                Some(t) => cand.with_aux(t.to_string()),
                None => cand,
            };
            out.push(cand);
        }
    }
    out
}

impl WorkspaceView {
    pub(super) fn start_search(&mut self, backward: bool, cx: &mut Context<Self>) {
        if !self.search_active {
            self.search_origin = self.focused_editor().read(cx).buffer.cursor();
            self.search_query = String::new();
            self.search_match = None;
            self.search_failed = false;
        }
        self.search_backward = backward;
        self.search_active = true;
        if self.search_query.is_empty() && !self.last_search.is_empty() {
            self.search_query = self.last_search.clone();
            self.search_jump(false, cx);
        }
        cx.notify();
    }

    /// Set the I-search match highlight on every pane showing the
    /// focused buffer (same-buffer splits highlight together).
    pub(super) fn set_search_highlight_all(
        &mut self,
        hl: Option<(String, Option<(usize, usize)>)>,
        cx: &mut Context<Self>,
    ) {
        let bid = self.focused_editor().read(cx).buffer.id;
        for ed in self.all_editor_entities() {
            if ed.read(cx).buffer.id == bid {
                let hl2 = hl.clone();
                ed.update(cx, |e, ecx| e.set_search_highlight(hl2, ecx));
            }
        }
    }

    pub(super) fn finish_search(&mut self, cx: &mut Context<Self>) {
        if !self.search_query.is_empty() {
            self.last_search = self.search_query.clone();
        }
        self.search_active = false;
        self.search_total = 0;
        self.search_index = 0;
        let hl = None;
        self.set_search_highlight_all(hl, cx);
    }

    pub(super) fn search_jump(&mut self, repeat: bool, cx: &mut Context<Self>) {
        let query = if self.search_query.is_empty() {
            self.last_search.clone()
        } else {
            self.search_query.clone()
        };
        if query.is_empty() {
            return;
        }
        let ed = self.focused_editor();
        let text = ed.read(cx).buffer.text.clone();
        let found = find_search_match(
            &text,
            &query,
            self.search_backward,
            repeat,
            self.search_match,
            self.search_origin,
        );
        // Echo counts: index of the current match among all matches.
        let matches = search_matches(&text, &query);
        self.search_total = matches.len();
        self.search_index = found
            .and_then(|f| matches.iter().position(|m| *m == f))
            .map(|i| i + 1)
            .unwrap_or(0);
        let hl = Some((query.clone(), found));
        self.set_search_highlight_all(hl, cx);
        match found {
            Some((s, e)) => {
                self.search_match = Some((s, e));
                self.search_failed = false;
                let point_at_end = !self.search_backward;
                ed.update(cx, |editor, _| {
                    editor.set_search_selection(s, e, point_at_end)
                });
            }
            None => {
                self.search_failed = true;
            }
        }
        cx.notify();
    }

    /// Returns true when the keystroke was consumed by search.
    pub(super) fn handle_search_key(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let profile = self.keymap.profile();
        if profile.is_emacs() && ks.modifiers.control && !ks.modifiers.alt && ks.key == "g" {
            // C-g: abort, restore the starting point.
            let origin = self.search_origin;
            self.finish_search(cx);
            let ed = self.focused_editor();
            ed.update(cx, |e, ecx| {
                e.buffer.collapse(origin);
                e.clear_mark(ecx);
            });
            cx.notify();
            return true;
        }
        if ks.key == "escape" || ks.key == "enter" {
            self.finish_search(cx);
            cx.notify();
            return true;
        }
        if profile.is_emacs() {
            if ks.modifiers.control && !ks.modifiers.platform && ks.key == "s" {
                self.search_backward = false;
                self.search_jump(true, cx);
                return true;
            }
            if ks.modifiers.control && !ks.modifiers.platform && ks.key == "r" {
                self.search_backward = true;
                self.search_jump(true, cx);
                return true;
            }
        } else {
            // System profile: Cmd/Ctrl+G and F3 jump to the next
            // match, with Shift to the previous one.
            if ks.key == "f3" {
                self.search_backward = ks.modifiers.shift;
                self.search_jump(true, cx);
                return true;
            }
            let primary = if profile.is_system_mac() {
                ks.modifiers.platform && !ks.modifiers.alt
            } else {
                ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform
            };
            if primary && ks.key == "g" {
                self.search_backward = ks.modifiers.shift;
                self.search_jump(true, cx);
                return true;
            }
        }
        if ks.key == "backspace" {
            self.search_query.pop();
            self.search_jump(false, cx);
            return true;
        }
        if let Some(ch) = ks.key_char.as_deref() {
            if ch.chars().count() == 1
                && !ks.modifiers.control
                && !ks.modifiers.alt
                && !ks.modifiers.platform
            {
                self.search_query.push_str(ch);
                self.search_jump(false, cx);
                return true;
            }
        }
        // Any other key exits search and is processed normally.
        self.finish_search(cx);
        let _ = window;
        false
    }

    pub(super) fn jump_to_search(&mut self, search: &Option<SearchOption>, cx: &mut Context<Self>) {
        let target = match search {
            Some(SearchOption::Heading(h)) if !h.is_empty() => {
                let text = self.focused_editor().read(cx).buffer.text.clone();
                let doc = orgcst::parse_with(&text, &self.service.config().core.parse_config());
                orgpaper_core::link::find_heading(&doc, h)
            }
            Some(s) => {
                let text = self.focused_editor().read(cx).buffer.text.clone();
                let doc = orgcst::parse_with(&text, &self.service.config().core.parse_config());
                orgpaper_core::link::find_by_search(&doc, s)
            }
            None => None,
        };
        // `::/…/` matching is literal substring in v1; say so when
        // the pattern smells like a regexp instead of silently
        // searching for the literal text.
        if let Some(SearchOption::Regexp(pat)) = search {
            if orgpaper_core::link::regexp_looks_like_regexp(pat) {
                self.set_status(
                    "Regexp search is literal-substring only in v1 (regexp unsupported)",
                    cx,
                );
            }
        }
        if let Some(off) = target {
            self.focused_editor().update(cx, |e, ecx| {
                e.reveal_offset(off);
                e.buffer.collapse(off);
                ecx.notify();
            });
        }
    }

    pub(super) fn find_candidates_in(&self, dir: &Path, partial: &str) -> Vec<Candidate> {
        build_find_candidates(&self.service, dir, partial)
    }

    /// Backwards-compatible alias used by older call sites.
    pub(super) fn file_candidates(&self, dir: &Path) -> Vec<Candidate> {
        self.find_candidates_in(dir, "")
    }

    /// Starting directory for C-x C-f: the active buffer's folder, or
    /// the configured `find_file_dir` (default $HOME) for buffers
    /// without a file path.
    pub(super) fn set_find_base(&mut self, dir: PathBuf) {
        self.find_base_dir = dir.clone();
        if let Ok(mut g) = self.find_base_shared.lock() {
            *g = dir;
        }
    }

    pub(super) fn find_start_dir(&self, cx: &Context<Self>) -> PathBuf {
        let ed = self.focused_editor();
        if let Some(p) = ed.read(cx).buffer.path.clone() {
            if let Some(parent) = p.parent() {
                return self.tree_display_path(parent);
            }
        }
        lex_abs(&self.service.config().find_file_dir)
    }

    pub(super) fn find_input_for_dir(dir: &Path) -> String {
        let disp = crate::nav::display_home_path(dir, &dirs_home());
        if disp.ends_with('/') {
            disp
        } else {
            format!("{disp}/")
        }
    }

    pub(super) fn open_find_file(
        &mut self,
        mode: MiniMode,
        prompt: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = self.find_start_dir(cx);
        self.set_find_base(start.clone());
        let input = Self::find_input_for_dir(&start);
        let cands = self.find_candidates_in(&start, "");
        let frecency = self.service.frecency_snapshot();
        self.minibuffer.update(cx, |mb, mcx| {
            mb.set_frecency(frecency);
            mb.open_with_input(mode, prompt.to_string(), input, cands, true, window, mcx);
        });
    }

    /// Re-list the directory named by the current find-file input
    /// (after typing / C-w navigates across components).
    pub(super) fn refresh_find_candidates_now(&mut self, cx: &mut Context<Self>) {
        let st = self.minibuffer.read(cx).state.clone();
        if !st.is_file_mode() {
            return;
        }
        let (dir_part, partial) = crate::nav::split_input_path(&st.input);
        let dir = crate::nav::resolve_dir_part(&dir_part, &self.find_base_dir, &dirs_home());
        let cands = self.find_candidates_in(&dir, &partial);
        self.minibuffer.update(cx, |mb, mcx| {
            mb.refresh_candidates(cands);
            mcx.notify();
        });
    }

    /// Enter a directory inside find-file: input becomes its
    /// `~/`-displayed path, the list shows its contents, and the
    /// input row is the selection again.
    pub(super) fn enter_find_dir(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let dir = lex_abs(dir);
        self.record_dir_use(&dir);
        self.set_find_base(dir.clone());
        let input = Self::find_input_for_dir(&dir);
        let cands = self.find_candidates_in(&dir, "");
        self.minibuffer.update(cx, |mb, mcx| {
            mb.set_input_text(input, true);
            mb.refresh_candidates(cands);
            mcx.notify();
        });
    }

    /// Tab in find-file: on a selected directory enter it; on a
    /// selected file complete its name; on the input row complete
    /// the typed prefix (unique match enters/completes, multiple
    /// matches complete the common prefix).
    pub(super) fn find_file_tab(&mut self, cx: &mut Context<Self>) {
        let st = self.minibuffer.read(cx).state.clone();
        if !st.input_selected {
            if let Some(cand) = st.selected_candidate().cloned() {
                match cand.payload {
                    Payload::DirPath(d) => {
                        self.enter_find_dir(&d, cx);
                    }
                    Payload::FilePath(f) => {
                        let text = crate::nav::display_home_path(&f, &dirs_home());
                        self.minibuffer.update(cx, |mb, mcx| {
                            mb.set_input_text(text, false);
                            mcx.notify();
                        });
                        self.refresh_find_candidates_now(cx);
                    }
                    _ => {}
                }
                return;
            }
        }
        let (dir_part, partial) = crate::nav::split_input_path(&st.input);
        if partial.is_empty() {
            // At a directory boundary with the input selected: the
            // listing already shows this directory; nothing to do.
            self.refresh_find_candidates_now(cx);
            return;
        }
        let dir = crate::nav::resolve_dir_part(&dir_part, &self.find_base_dir, &dirs_home());
        let include_hidden = partial.starts_with('.');
        let Ok(entries) = self.service.list_dir_entries(&dir) else {
            return;
        };
        let matches: Vec<_> = entries
            .into_iter()
            .filter(|e| {
                let name = e
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (include_hidden || !name.starts_with('.')) && name.starts_with(&partial)
            })
            .collect();
        if matches.len() == 1 {
            let e = &matches[0];
            let name = e
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if e.is_dir {
                self.enter_find_dir(&e.path.clone(), cx);
            } else {
                let text = format!("{dir_part}{name}");
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.set_input_text(text, false);
                    mcx.notify();
                });
                self.refresh_find_candidates_now(cx);
            }
        } else if matches.len() > 1 {
            let mut common = matches[0]
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            for e in &matches[1..] {
                let name = e
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut i = 0;
                while i < common.len()
                    && i < name.len()
                    && common.as_bytes()[i] == name.as_bytes()[i]
                {
                    i += 1;
                }
                common.truncate(i);
            }
            if common.len() > partial.len() {
                let text = format!("{dir_part}{common}");
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.set_input_text(text, false);
                    mcx.notify();
                });
                self.refresh_find_candidates_now(cx);
            }
        }
    }

    /// C-w (or Shift+Backspace) in find-file: delete the last path
    /// component of the input, even mid-typing.
    pub(super) fn find_file_kill_component(&mut self, cx: &mut Context<Self>) {
        let input = self.minibuffer.read(cx).state.input.clone();
        let new_input = crate::nav::kill_path_component(&input);
        self.minibuffer.update(cx, |mb, mcx| {
            mb.set_input_text(new_input, false);
            mcx.notify();
        });
        self.refresh_find_candidates_now(cx);
    }

    pub(super) fn open_search_entries(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Candidates are driven live by the search provider (title
        // search, or FTS body search for `b:` queries).
        let hits = self.service.search_entries("");
        let files: Vec<PathBuf> = hits.iter().map(|e| e.file.clone()).collect();
        let titles = self.service.file_titles(&files);
        let cands: Vec<Candidate> = hits
            .iter()
            .take(500)
            .zip(titles.iter())
            .map(|(e, t)| {
                Candidate::new(
                    e.title.clone(),
                    e.file
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    Payload::SearchEntry(e.file.clone(), e.start),
                )
                .with_aux(t.clone().unwrap_or_default())
            })
            .collect();
        self.open_minibuffer(
            MiniMode::SearchEntries,
            "Search entries (b: = body): ",
            cands,
            window,
            cx,
        );
    }
}

/// Find a search match in `text` (ASCII case-insensitive, like Emacs
/// smart-case for all-lowercase queries; otherwise exact).
/// All (overlapping) matches of `query` in `text` with the same
/// smart-case rule as `find_search_match` (echo-area counts).
/// Case-insensitive substring search (always, for C-s/C-r):
/// folds both sides with full Unicode lowercase and maps folded
/// byte ranges back to original source ranges (lowercasing can
/// change byte lengths, so indices go through a per-char table).
fn fold_search(text: &str, query: &str) -> Vec<(usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut folded = String::with_capacity(text.len());
    let mut pos_map: Vec<usize> = Vec::new();
    for (oi, ch) in text.char_indices() {
        for lc in ch.to_lowercase() {
            pos_map.push(oi);
            folded.push(lc);
        }
    }
    pos_map.push(text.len());
    let needle: String = query.chars().flat_map(|c| c.to_lowercase()).collect();
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(i) = folded[from..].find(&needle) {
        let fs = from + i;
        let fe = fs + needle.len();
        let sc = folded[..fs].chars().count();
        let ec = folded[..fe].chars().count();
        let os = pos_map.get(sc).copied().unwrap_or(text.len());
        let oe = pos_map.get(ec).copied().unwrap_or(text.len());
        out.push((os, oe));
        from = fs + needle.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        if from > folded.len() {
            break;
        }
    }
    out
}

fn search_matches(text: &str, query: &str) -> Vec<(usize, usize)> {
    fold_search(text, query)
}

fn find_search_match(
    text: &str,
    query: &str,
    backward: bool,
    repeat: bool,
    current: Option<(usize, usize)>,
    origin: usize,
) -> Option<(usize, usize)> {
    if query.is_empty() {
        return None;
    }
    let hits = fold_search(text, query);
    if hits.is_empty() {
        return None;
    }
    if backward {
        if repeat {
            if let Some((cs, _)) = current {
                if let Some(h) = hits.iter().rev().find(|(s, _)| *s < cs) {
                    return Some(*h);
                }
            }
        } else if let Some(h) = hits
            .iter()
            .rev()
            .find(|(s, e)| *s < origin && *e <= origin + (*e - *s))
        {
            return Some(*h);
        } else if let Some(h) = hits.iter().rev().find(|(s, _)| *s < origin) {
            return Some(*h);
        }
        hits.last().copied()
    } else {
        if repeat {
            if let Some((_, ce)) = current {
                if let Some(h) = hits.iter().find(|(s, _)| *s >= ce) {
                    return Some(*h);
                }
            }
        } else if let Some(h) = hits.iter().find(|(s, _)| *s >= origin) {
            return Some(*h);
        }
        hits.first().copied()
    }
}
