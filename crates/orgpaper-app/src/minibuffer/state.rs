use super::*;

impl MiniState {
    pub fn hidden() -> MiniState {
        MiniState {
            mode: MiniMode::Hidden,
            prompt: String::new(),
            input: String::new(),
            candidates: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            input_selected: false,
            spell_chosen: Vec::new(),
            spell_buffer_id: None,
            frecency: HashMap::new(),
            date_today: None,
            date_base: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.mode != MiniMode::Hidden
    }

    pub fn open(&mut self, mode: MiniMode, prompt: impl Into<String>, candidates: Vec<Candidate>) {
        self.mode = mode;
        self.prompt = prompt.into();
        self.spell_chosen.clear();
        self.spell_buffer_id = None;
        self.date_today = None;
        self.date_base = None;
        self.input.clear();
        self.candidates = candidates;
        self.selected = 0;
        self.input_selected = false;
        self.refilter();
    }

    /// Open with preset input (find-file starts at a directory path).
    pub fn open_with_input(
        &mut self,
        mode: MiniMode,
        prompt: impl Into<String>,
        input: String,
        candidates: Vec<Candidate>,
        input_selected: bool,
    ) {
        self.mode = mode;
        self.prompt = prompt.into();
        self.spell_chosen.clear();
        self.spell_buffer_id = None;
        self.date_today = None;
        self.date_base = None;
        self.input = input;
        self.candidates = candidates;
        self.selected = 0;
        self.input_selected = input_selected;
        self.refilter();
    }

    pub fn is_file_mode(&self) -> bool {
        matches!(
            self.mode,
            MiniMode::FindFile | MiniMode::SaveAs | MiniMode::FindDir
        )
    }

    /// Effective filter query: for file modes only the last path
    /// component filters the candidate names.
    fn filter_query(&self) -> &str {
        if self.is_file_mode() {
            match self.input.rfind('/') {
                Some(i) => &self.input[i + 1..],
                None => &self.input,
            }
        } else if self.mode == MiniMode::SpellLanguages {
            // Only the segment being typed filters: earlier
            // segments are the committed choices (`uk_UA, en`).
            match self.input.rfind(',') {
                Some(i) => self.input[i + 1..].trim_start(),
                None => &self.input,
            }
        } else {
            &self.input
        }
    }

    /// SpellLanguages segments before the last one (the committed
    /// codes in `uk_UA, en`), parsed.
    pub fn spell_committed(&self) -> Vec<LanguageId> {
        if self.mode != MiniMode::SpellLanguages {
            return Vec::new();
        }
        let mut parts: Vec<&str> = self.input.split(',').collect();
        parts.pop(); // the segment being typed
        parts
            .iter()
            .filter_map(|s| LanguageId::parse(s.trim()))
            .collect()
    }

    /// Replace the segment being typed with a completion.
    pub fn spell_replace_last_segment(&mut self, id: &LanguageId) {
        let prefix_end = self.input.rfind(',').map(|i| i + 1).unwrap_or(0);
        let mut text = self.input[..prefix_end].to_string();
        if !text.is_empty() && !text.ends_with(' ') {
            text.push(' ');
        }
        text.push_str(id.as_str());
        self.input = text;
        self.selected = 0;
        self.input_selected = false;
        self.refilter();
    }

    pub fn refilter(&mut self) {
        let query = self.filter_query().to_string();
        // Whitespace separates query tokens: every token must
        // fuzzy-match somewhere, so `W ` still matches WELCOME.org
        // and `w come`, `w come or` narrow by successive tokens.
        // A trailing space therefore never empties the list.
        let tokens: Vec<String> = query.split_whitespace().map(str::to_string).collect();
        let committed = self.spell_committed();
        let is_spell = self.mode == MiniMode::SpellLanguages;
        // Scored as (candidate index, score, tier): tier 0 when
        // every token matches a primary field (title, plus the
        // palette description), tier 1 when some token matches
        // only the aux text (a file's #+TITLE:). Filename matches
        // always outrank aux-only matches.
        let mut scored: Vec<(usize, i32, u8)> = self
            .candidates
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                // SpellLanguages: languages already written as
                // complete segments leave the candidate list (an
                // emptied line therefore shows every language).
                if is_spell {
                    let cand_id = match &c.payload {
                        Payload::SpellLanguage(id) | Payload::SpellUnavailable(id) => {
                            Some(id.clone())
                        }
                        _ => None,
                    };
                    if let Some(cid) = cand_id
                        && committed
                            .iter()
                            .any(|t| t == &cid || (t.is_bare() && cid.language() == t.language()))
                    {
                        return None;
                    }
                }
                // The command palette matches the description
                // (annotation) as well as the command name, like
                // Emacs `M-x`; annotation-only hits rank slightly
                // below name hits. Other modes filter on titles
                // and aux only (file annotations must not match
                // filenames).
                let mut score = 0i32;
                let mut tier = 0u8;
                for tok in &tokens {
                    let title_score = fuzzy_score(tok, &c.title);
                    let ann_score = if self.mode == MiniMode::Palette {
                        fuzzy_score(tok, &c.annotation)
                    } else {
                        None
                    };
                    let primary = match (title_score, ann_score) {
                        (Some(t), Some(a)) => Some(t.max(a.saturating_sub(2))),
                        (Some(t), None) => Some(t),
                        (None, Some(a)) => Some(a.saturating_sub(2)),
                        (None, None) => None,
                    };
                    let aux_score = if c.aux.is_empty() {
                        None
                    } else {
                        fuzzy_score(tok, &c.aux)
                    };
                    match (primary, aux_score) {
                        (Some(p), Some(a)) => score += p.max(a),
                        (Some(p), None) => score += p,
                        (None, Some(a)) => {
                            tier = 1;
                            score += a;
                        }
                        (None, None) => return None,
                    }
                }
                Some((i, score, tier))
            })
            .collect();
        // Order: match tier first (filename hits above aux-only
        // hits), then prescient-style frecency (most-decayed
        // count, then most recently used), then fuzzy score, then
        // construction order. File modes keep directories before
        // files (the service listing groups them that way and
        // navigation expects it), frecency within each group.
        let hist: Vec<(f64, i64)> = self
            .candidates
            .iter()
            .map(|c| {
                payload_frecency_key(&c.payload)
                    .and_then(|k| self.frecency.get(&k).copied())
                    .unwrap_or((0.0, 0))
            })
            .collect();
        let by_frecency =
            |a: &(usize, i32, u8), b: &(usize, i32, u8), hist: &Vec<(f64, i64)>| {
                hist[b.0]
                    .0
                    .partial_cmp(&hist[a.0].0)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| hist[b.0].1.cmp(&hist[a.0].1))
            };
        if self.is_file_mode() {
            let is_dir = |i: usize| matches!(self.candidates[i].payload, Payload::DirPath(_));
            scored.sort_by(|a, b| {
                is_dir(b.0)
                    .cmp(&is_dir(a.0))
                    .then_with(|| a.2.cmp(&b.2))
                    .then_with(|| by_frecency(a, b, &hist))
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.0.cmp(&b.0))
            });
        } else {
            scored.sort_by(|a, b| {
                a.2.cmp(&b.2)
                    .then_with(|| by_frecency(a, b, &hist))
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.0.cmp(&b.0))
            });
        }
        self.filtered = scored.into_iter().map(|(i, _, _)| i).collect();
        if self.selected >= self.filtered.len() {
            self.selected = 0;
        }
    }

    pub fn move_selection(&mut self, delta: i32) {
        if self.filtered.is_empty() {
            return;
        }
        let n = self.filtered.len() as i32;
        self.selected = (self.selected as i32 + delta).rem_euclid(n) as usize;
    }

    /// File-mode navigation without wrap-around: positions are
    /// [input row, candidate 0, candidate 1, …]. Up from the first
    /// candidate lands back on the input row; down from the input
    /// row enters the list at the first candidate.
    pub fn move_selection_file(&mut self, delta: i32) {
        if delta < 0 {
            if self.input_selected {
                return;
            }
            if self.selected == 0 {
                self.input_selected = true;
            } else {
                self.selected -= 1;
            }
        } else if delta > 0 {
            if self.input_selected {
                if !self.filtered.is_empty() {
                    self.input_selected = false;
                    self.selected = 0;
                }
            } else if self.selected + 1 < self.filtered.len() {
                self.selected += 1;
            }
        }
    }

    pub fn selected_candidate(&self) -> Option<&Candidate> {
        if self.input_selected {
            return None;
        }
        self.filtered
            .get(self.selected)
            .map(|i| &self.candidates[*i])
    }

    /// Accept the current selection (or the raw input for TextPrompt /
    /// file paths typed manually).
    pub fn accept(&self) -> Option<Payload> {
        if self.mode == MiniMode::TextPrompt {
            return Some(Payload::TextInput);
        }
        self.selected_candidate().map(|c| c.payload.clone())
    }

    /// First visible row of the 8-row window.
    pub fn win_start(&self) -> usize {
        let max = 8usize;
        if self.filtered.len() <= max {
            0
        } else {
            self.selected
                .saturating_sub(max / 2)
                .min(self.filtered.len() - max)
        }
    }

    /// Visible slice window around the selection (max 8 rows).
    pub fn visible_window(&self) -> Vec<usize> {
        let max = 8usize;
        if self.filtered.len() <= max {
            return self.filtered.clone();
        }
        let start = self.win_start();
        self.filtered[start..start + max].to_vec()
    }
}
