use super::*;

impl OrgService {
    // -- structural ops on (possibly closed) files ---------------------------

    fn perform(
        &self,
        path: &Path,
        f: impl FnOnce(&str, &CoreConfig) -> Result<Edited, OpError>,
    ) -> Result<Edited, String> {
        let (text, hash) = self.read_file(path).map_err(|e| e.to_string())?;
        let core = self.effective_core_config(path, &text);
        let edited = f(&text, &core).map_err(|e| e.to_string())?;
        if edited.text != text {
            self.write_file(path, &edited.text, Some(hash))
                .map_err(|e| e.to_string())?;
        }
        Ok(edited)
    }

    pub fn op_set_todo(
        &self,
        path: &Path,
        start: usize,
        state: Option<&str>,
        now: Now,
    ) -> Result<Edited, String> {
        self.perform(path, |text, core| {
            orgpaper_core::ops::set_todo(text, path, core, start, state, now)
        })
    }

    pub fn op_cycle_todo(&self, path: &Path, start: usize, now: Now) -> Result<Edited, String> {
        self.perform(path, |text, core| {
            orgpaper_core::ops::cycle_todo(text, path, core, start, now)
        })
    }

    pub fn op_set_todo_with_note(
        &self,
        path: &Path,
        start: usize,
        state: Option<&str>,
        note: Option<&str>,
        now: Now,
    ) -> Result<Edited, String> {
        self.perform(path, |text, core| {
            orgpaper_core::ops::set_todo_with_note(text, path, core, start, state, note, now)
        })
    }

    /// Whether the transition needs a note prompt first (see core
    /// `todo_note_requirement`); `None` = no prompt needed.
    pub fn todo_note_requirement(
        &self,
        path: &Path,
        start: usize,
        new_state: Option<&str>,
    ) -> Option<orgpaper_core::ops::NoteRequirement> {
        let (text, _) = self.read_file(path).ok()?;
        let core = self.effective_core_config(path, &text);
        orgpaper_core::ops::todo_note_requirement(&text, path, &core, start, new_state)
    }

    /// Effective TODO sequences of a file (its own `#+TODO:` lines
    /// over setup-file over global), for note/state pickers.
    pub fn file_todo_sequences(
        &self,
        path: &Path,
    ) -> Result<Vec<orgpaper_core::config::TodoSequenceCfg>, String> {
        let (text, _) = self.read_file(path)?;
        let core = self.effective_core_config(path, &text);
        let doc = orgcst::parse_with(&text, &core.parse_config());
        Ok(CoreConfig::sequences_from_orgcst(
            doc.config().todo_sequences(),
        ))
    }

    /// Every TODO keyword usable in agenda views: the global
    /// config's sequences plus each agenda file's effective
    /// sequences (file `#+TODO:` over setup-file over global),
    /// deduplicated in first-seen order. For the dispatcher `T`
    /// picker, which has no single file.
    pub fn all_todo_keywords(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut add = |kw: &str| {
            if seen.insert(kw.to_string()) {
                out.push(kw.to_string());
            }
        };
        for seq in &self.config().core.todo {
            for kw in seq.all_keywords() {
                add(&kw);
            }
        }
        let cfg = self.config();
        for f in &cfg.agenda_files {
            let p = resolve_org_path(&cfg.org_dir, &f.display().to_string());
            if let Ok(seqs) = self.file_todo_sequences(&p) {
                for seq in &seqs {
                    for kw in seq.all_keywords() {
                        add(&kw);
                    }
                }
            }
        }
        out
    }

    pub fn entry_has_running_clock(&self, path: &Path, start: usize) -> bool {
        let Ok((text, _)) = self.read_file(path) else {
            return false;
        };
        let core = self.effective_core_config(path, &text);
        orgpaper_core::ops::has_running_clock(&text, &core, start)
    }

    pub fn op_cycle_priority(
        &self,
        path: &Path,
        start: usize,
        down: bool,
    ) -> Result<Edited, String> {
        self.perform(path, |text, core| {
            orgpaper_core::ops::cycle_priority(text, path, core, start, down)
        })
    }

    pub fn op_set_priority(
        &self,
        path: &Path,
        start: usize,
        priority: Option<orgpaper_core::model::Priority>,
    ) -> Result<Edited, String> {
        self.perform(path, |text, core| {
            orgpaper_core::ops::set_priority(text, core, start, priority)
        })
    }

    pub fn op_set_tags(
        &self,
        path: &Path,
        start: usize,
        tags: &[String],
    ) -> Result<Edited, String> {
        self.perform(path, |text, core| {
            orgpaper_core::ops::set_tags(text, core, start, tags)
        })
    }

    pub fn op_set_property(
        &self,
        path: &Path,
        start: usize,
        key: &str,
        value: Option<&str>,
    ) -> Result<Edited, String> {
        self.perform(path, |text, core| {
            orgpaper_core::ops::set_property(text, core, start, key, value)
        })
    }

    pub fn op_toggle_checkbox(&self, path: &Path, offset: usize) -> Result<Edited, String> {
        self.perform(path, |text, core| {
            orgpaper_core::ops::toggle_checkbox(text, core, offset)
        })
    }

    fn emit_clock_changed(&self, path: &Path, result: &Result<Edited, String>) {
        if result.is_ok() {
            self.queue_pending(&[ServiceEvent::ClockChanged(canon_path(path))]);
        }
    }

    pub fn op_clock_in(&self, path: &Path, start: usize, now: Now) -> Result<Edited, String> {
        let result = self.perform(path, |text, core| {
            orgpaper_core::ops::clock_in(text, core, start, now)
        });
        self.emit_clock_changed(path, &result);
        result
    }

    pub fn op_clock_out(&self, path: &Path, start: usize, now: Now) -> Result<Edited, String> {
        let result = self.perform(path, |text, core| {
            orgpaper_core::ops::clock_out(text, core, start, now)
        });
        self.emit_clock_changed(path, &result);
        result
    }

    pub fn op_clock_cancel(&self, path: &Path, start: usize) -> Result<Edited, String> {
        let result = self.perform(path, |text, core| {
            orgpaper_core::ops::clock_cancel(text, core, start)
        });
        self.emit_clock_changed(path, &result);
        result
    }

    pub fn op_kill_entry(&self, path: &Path, start: usize) -> Result<Edited, String> {
        self.perform(path, |text, core| {
            orgpaper_core::ops::kill_entry(text, path, core, start)
        })
    }

    /// Set/clear one planning slot (`SCHEDULED:`/`DEADLINE:`) to a
    /// plain date (agenda `>`-prompt and Schedule/Deadline actions).
    pub fn op_set_planning_date(
        &self,
        path: &Path,
        start: usize,
        slot: PlanningSlot,
        date: Option<Date>,
    ) -> Result<Edited, String> {
        use orgcst::SlotPatch;
        let patch: orgpaper_core::model::TimestampData = match date {
            Some(d) => orgpaper_core::model::TimestampData::simple(d),
            None => orgpaper_core::model::TimestampData::simple(Date::new(2000, 1, 1).unwrap()),
        };
        self.perform(path, move |text, core| {
            let sp = match date {
                Some(_) => SlotPatch::Set(patch.clone()),
                None => SlotPatch::Clear,
            };
            let (sched, dead, closed) = match slot {
                PlanningSlot::Scheduled => (sp, SlotPatch::Keep, SlotPatch::Keep),
                PlanningSlot::Deadline => (SlotPatch::Keep, sp, SlotPatch::Keep),
            };
            orgpaper_core::ops::set_planning(text, core, start, sched, dead, closed)
        })
    }

    pub fn op_shift_planning(
        &self,
        path: &Path,
        start: usize,
        slot: PlanningSlot,
        delta_days: i64,
    ) -> Result<Edited, String> {
        self.perform(path, |text, core| {
            orgpaper_core::ops::shift_planning(
                text,
                path,
                core,
                start,
                match slot {
                    PlanningSlot::Scheduled => orgpaper_core::ops::PlanningSlot::Scheduled,
                    PlanningSlot::Deadline => orgpaper_core::ops::PlanningSlot::Deadline,
                },
                delta_days,
            )
        })
    }

    pub fn op_add_note(
        &self,
        path: &Path,
        start: usize,
        note: &str,
        now: Now,
    ) -> Result<Edited, String> {
        self.perform(path, |text, core| {
            orgpaper_core::ops::add_note(text, core, start, note, now)
        })
    }

    /// A fresh UUID for `:ID:` properties (`org-id-new`).
    pub fn new_uuid() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    pub fn op_update_cookies(&self, path: &Path) -> Result<Edited, String> {
        self.perform(path, |text, core| {
            orgpaper_core::ops::update_statistics_cookies(text, core)
        })
    }
}
