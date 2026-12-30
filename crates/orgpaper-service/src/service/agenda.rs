use super::*;

impl OrgService {
    // -- agenda / search ------------------------------------------------------

    pub fn agenda(&self, view: AgendaView, today: Date) -> Vec<AgendaHit> {
        self.agenda_query(&AgendaQuery::new(view), today)
    }

    /// Stuck projects for an explicit projects matcher.
    pub fn agenda_stuck(&self, matcher: &AgendaMatcher, today: Date) -> Vec<AgendaHit> {
        let cfg = self.config();
        let entries = self.index.all_entries();
        let items = orgpaper_core::agenda::stuck_projects(&entries, matcher, today, &cfg.core);
        self.agenda_hits(&entries, items, &cfg)
    }

    fn agenda_hits(
        &self,
        entries: &[Entry],
        items: Vec<AgendaItem>,
        cfg: &crate::config::AppConfig,
    ) -> Vec<AgendaHit> {
        // org-agenda-files: when configured, agenda only searches
        // those files (paths relative to org_dir unless absolute).
        let files_filter: Option<std::collections::HashSet<PathBuf>> = if cfg
            .agenda_files
            .is_empty()
        {
            None
        } else {
            Some(
                cfg.agenda_files
                    .iter()
                    .map(|f| canon_path(&resolve_org_path(&cfg.org_dir, &f.display().to_string())))
                    .collect(),
            )
        };
        items
            .into_iter()
            .filter(|it| match &files_filter {
                None => true,
                Some(set) => set.contains(&canon_path(&entries[it.entry].file)),
            })
            .map(|it| {
                let e = &entries[it.entry];
                let category = agenda_category(e);
                let time_label = match it.kind {
                    AgendaKind::Scheduled => e.scheduled.as_ref().and_then(fmt_ts_time),
                    AgendaKind::Deadline => e.deadline.as_ref().and_then(fmt_ts_time),
                    AgendaKind::Timestamp => e
                        .body_timestamps
                        .iter()
                        .find(|ts| ts.repeater.is_some() || ts.date_parsed() == Some(it.date))
                        .and_then(fmt_ts_time),
                    _ => None,
                };
                let label = agenda_label(e, it.kind, it.date, &cfg.core);
                AgendaHit {
                    label,
                    entry_ref: EntryRef::from_entry(e),
                    title: e.title.clone(),
                    todo: e.todo.clone(),
                    is_done: e.is_done,
                    priority_cookie: e.priority.map(|p| p.cookie()),
                    kind: it.kind,
                    date: it.date,
                    category,
                    tags: e.tags_all.clone(),
                    time_label,
                    effort: e.effective_effort().map(|s| s.to_string()),
                    top_headline: top_headline_title(entries, it.entry),
                    clock_started_minutes: e
                        .running_clock
                        .as_ref()
                        .and_then(|t| t.absolute_minutes()),
                }
            })
            .collect()
    }

    /// Run one agenda query (view + optional matcher + settings
    /// overrides) and enrich the hits for display.
    pub fn agenda_query(&self, query: &AgendaQuery, today: Date) -> Vec<AgendaHit> {
        let mut cfg = self.config().clone();
        if let Some(w) = query.warning_days {
            cfg.core.deadline_warning_days = w;
        }
        if let Some(fr) = query.future_repeats {
            cfg.core.future_repeats = fr;
        }
        if let Some(d) = query.dedup {
            cfg.core.agenda_dedup = d;
        }
        let entries = self.index.all_entries();
        let items = core_agenda(
            &entries,
            query.view,
            today,
            &cfg.core,
            query.matcher.as_ref(),
        );
        self.agenda_hits(&entries, items, &cfg)
    }

    pub fn search_entries(&self, query: &str) -> Vec<Entry> {
        self.index.search_entries(query)
    }

    /// Full-text body search (`b:` in the search prompt).
    pub fn search_body(&self, query: &str) -> Vec<crate::index::BodyHit> {
        self.index.search_body(query)
    }

    /// Agenda search view (`org-search-view`): entries whose title,
    /// tags or body match every word (words are Emacs regexps over
    /// the title, literal terms over tags and body via FTS).
    /// `agenda_files` scoping applies as for other views.
    pub fn search_hits(
        &self,
        words: &str,
        todo_only: bool,
        show_done: bool,
        today: Date,
    ) -> Vec<AgendaHit> {
        let cfg = self.config();
        let entries = self.index.all_entries();
        let terms: Vec<String> = words.split_whitespace().map(|s| s.to_string()).collect();
        if terms.is_empty() {
            return Vec::new();
        }
        let title_expr = terms
            .iter()
            .map(|t| format!("/{t}/"))
            .collect::<Vec<_>>()
            .join("+");
        let title_matcher = AgendaMatcher::compile(&title_expr).ok();
        let by_key: HashMap<(PathBuf, usize), usize> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| ((e.file.clone(), e.start), i))
            .collect();
        let mut picked: HashSet<usize> = HashSet::new();
        for (i, e) in entries.iter().enumerate() {
            let title_hit = title_matcher
                .as_ref()
                .map(|m| m.matches(&entries, i, &cfg.core))
                .unwrap_or(false);
            let tag_hit = terms.iter().all(|t| {
                e.tags_all
                    .iter()
                    .any(|tag| tag.to_ascii_lowercase().contains(&t.to_ascii_lowercase()))
            });
            if title_hit || tag_hit {
                picked.insert(i);
            }
        }
        for hit in self.index.search_body(words) {
            if let Some(&i) = by_key.get(&(hit.entry.file.clone(), hit.entry.start)) {
                picked.insert(i);
            }
        }
        let mut idxs: Vec<usize> = picked
            .into_iter()
            .filter(|&i| {
                let e = &entries[i];
                !effectively_commented(&entries, i)
                    && (!todo_only || e.todo.is_some())
                    && (show_done || !e.is_done)
            })
            .collect();
        idxs.sort_by(|&a, &b| {
            entries[a]
                .file
                .cmp(&entries[b].file)
                .then(entries[a].start.cmp(&entries[b].start))
        });
        let items = idxs
            .into_iter()
            .map(|entry| AgendaItem {
                entry,
                kind: AgendaKind::Search,
                date: today,
            })
            .collect();
        self.agenda_hits(&entries, items, &cfg)
    }

    pub fn all_entries(&self) -> Vec<Entry> {
        self.index.all_entries()
    }

    pub fn entry_by_id(&self, id: &str) -> Option<Entry> {
        self.index.entry_by_id(id)
    }

    /// Every running clock in the indexed files, oldest first.
    pub fn running_clocks(&self) -> Vec<RunningClock> {
        let entries = self.index.all_entries();
        let mut out: Vec<RunningClock> = entries
            .iter()
            .filter_map(|e| {
                let started_minutes = e.running_clock.as_ref()?.absolute_minutes()?;
                Some(RunningClock {
                    title: e.title.clone(),
                    entry_ref: EntryRef::from_entry(e),
                    started_minutes,
                })
            })
            .collect();
        out.sort_by_key(|c| c.started_minutes);
        out
    }
}

fn fmt_ts_time(ts: &orgpaper_core::model::TimestampData) -> Option<String> {
    let start = ts.time.as_ref()?;
    Some(match &ts.end_time {
        Some(end) => format!("{start}-{end}"),
        None => start.clone(),
    })
}

/// Agenda category for an entry: the value resolved once at
/// extraction into `Entry.category` (:CATEGORY: property, else the
/// file's #+CATEGORY:, else the file stem — see orgpaper-core's
/// model). No file or index lookup happens here; the empty fallback
/// only covers entries constructed without extraction.
fn agenda_category(e: &Entry) -> String {
    if !e.category.is_empty() {
        return e.category.clone();
    }
    e.file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "General".to_string())
}

/// Level-1 ancestor title of `entries[idx]` (itself at level 1).
fn top_headline_title(entries: &[Entry], idx: usize) -> String {
    let e = &entries[idx];
    if e.level == 1 {
        return e.title.clone();
    }
    let mut top = String::new();
    for a in &entries[..idx] {
        if a.file == e.file && a.level == 1 && a.start < e.start && e.start < a.subtree_end {
            top = a.title.clone();
        }
    }
    top
}

fn agenda_label(
    e: &Entry,
    kind: AgendaKind,
    date: Date,
    cfg: &orgpaper_core::config::CoreConfig,
) -> String {
    match kind {
        AgendaKind::Deadline => {
            let Some(ts) = &e.deadline else {
                return "Deadline:".to_string();
            };
            let warning = cfg.deadline_warning_days.max(0);
            let occ = orgpaper_core::agenda::occurrences_in(ts, date, date.add_days(warning));
            match occ.first() {
                Some(&occ_date) if occ_date > date => {
                    format!("In {} d.:", occ_date.to_days() - date.to_days())
                }
                _ => "Deadline:".to_string(),
            }
        }
        AgendaKind::Scheduled => {
            let Some(ts) = &e.scheduled else {
                return "Scheduled:".to_string();
            };
            // Repeater count: occurrences fired up to this one
            // (base occurrence counts as the first firing).
            if ts.repeater.is_some() {
                if let (Some(base), Some(occ)) = (
                    ts.date_parsed(),
                    orgpaper_core::agenda::latest_on_or_before(ts, date),
                ) {
                    let fired = orgpaper_core::agenda::occurrences_in(ts, base, occ).len();
                    if fired >= 2 && occ >= base {
                        return format!("Sched. {fired}x:");
                    }
                }
            }
            match orgpaper_core::agenda::latest_on_or_before(ts, date) {
                Some(occ) if occ < date => "Sched.:".to_string(),
                _ => "Scheduled:".to_string(),
            }
        }
        AgendaKind::Timestamp => {
            // The hit date is an occurrence start. Multi-day range
            // events label it "Day 1/N" (range interior days are
            // not separate hits); a repeater adds the occurrence
            // count ("Day 1/3 (2x)", or a bare "2x" for single-day
            // events) so repeat occurrences are distinguishable,
            // like "Sched. 2x:".
            for ts in &e.body_timestamps {
                let Some(base) = ts.date_parsed() else {
                    continue;
                };
                if orgpaper_core::agenda::latest_on_or_before(ts, date) != Some(date) {
                    continue;
                }
                let total = match (&ts.end_date, ts.is_range) {
                    (Some(end_s), true) => match orgpaper_core::date::Date::parse(end_s) {
                        Some(end) => (end.to_days() - base.to_days() + 1).max(1),
                        None => 1,
                    },
                    _ => 1,
                };
                let mut label = if total > 1 {
                    format!("Day 1/{total}")
                } else {
                    String::new()
                };
                if ts.repeater.is_some() {
                    let fired = orgpaper_core::agenda::occurrences_in(ts, base, date).len();
                    if fired >= 2 {
                        label = if label.is_empty() {
                            format!("{fired}x")
                        } else {
                            format!("{label} ({fired}x)")
                        };
                    }
                }
                return label;
            }
            String::new()
        }
        _ => String::new(),
    }
}

fn effectively_commented(entries: &[Entry], i: usize) -> bool {
    let e = &entries[i];
    if e.commented {
        return true;
    }
    let mut j = i;
    while j > 0 {
        j -= 1;
        let a = &entries[j];
        if a.file == e.file
            && a.start < e.start
            && e.start < a.subtree_end
            && a.level < e.level
            && a.commented
        {
            return true;
        }
    }
    false
}
