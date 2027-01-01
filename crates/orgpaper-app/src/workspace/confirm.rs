use super::*;
/// Key that toggles the explanation panel in confirm prompts:
/// `C-h` in the Emacs profile, `?` in the system profile.
pub(super) fn confirm_help_key(profile: KeymapProfile) -> &'static str {
    if profile.is_emacs() { "C-h" } else { "?" }
}

/// The changed-on-disk confirmation prompt, in clickable-option
/// form (`(y)es (n)o (r)evert (h)elp` renders as bold-key chips;
/// `h` toggles the help panel, as do `C-h`/`?`).
pub(super) fn external_change_prompt(name: &str) -> String {
    format!("{name} changed on disk; really edit the buffer? (y)es (n)o (r)evert (h)elp")
}

/// Pending y/n confirmation (save-overwrite prompts etc.).
#[derive(Debug, Clone)]
pub(super) enum ConfirmKind {
    /// Buffer changed on disk since visited/saved: save anyway?
    SaveAnyway { bid: usize },
    /// Same on-disk change, asked at edit time: really edit?
    /// Yes acknowledges the disk content (nothing is saved);
    /// no aborts the pending edit and re-arms the question.
    EditAnyway { bid: usize },
    /// write-file target exists and is a different file: overwrite?
    SaveAsOverwrite { bid: usize, path: PathBuf },
    /// rename-file destination exists: overwrite?
    RenameOverwrite { old: PathBuf, new: PathBuf },
    /// rename-file source changed/moved on disk externally: proceed?
    RenameChanged { old: PathBuf, new: PathBuf },
    /// save-buffer target's directory is missing: create it (and
    /// parents), then retry the save?
    CreateDirForSave { bid: usize },
    /// write-file target's directory is missing: create it (and
    /// parents), then retry write-file? (The buffer is re-derived
    /// from the focused editor on retry, like write-file itself.)
    CreateDirForSaveAs { path: PathBuf },
    /// Agenda `C-k`: delete the hit's subtree after confirming.
    AgendaKill { hit: AgendaHit },
    /// Agenda `a`: archive the hit's subtree after confirming.
    AgendaArchive { hit: AgendaHit },
}

impl WorkspaceView {
    /// y/n(/r) confirmation prompt: no candidate list — answers are
    /// single keypresses (y/n/r, help on C-h), Emacs read-key style.
    pub(super) fn open_confirm_yn(
        &mut self,
        prompt: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirm_help = false;
        self.open_minibuffer(MiniMode::Confirm, prompt, Vec::new(), window, cx);
    }

    pub(super) fn open_confirm(
        &mut self,
        prompt: &str,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = action;
        self.confirm_help = false;
        self.open_minibuffer(MiniMode::Confirm, prompt, Vec::new(), window, cx);
    }

    /// Execute a confirmation answer ("y"/"n"/"r"/"s"/"d"/"c").
    pub(super) fn dispatch_confirm_answer(
        &mut self,
        answer: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Clicking the help chip (or pressing its key) toggles the
        // explanation panel without consuming the pending confirmation.
        if (answer == "h" || answer == confirm_help_key(self.keymap.profile()))
            && matches!(
                self.pending_confirm,
                Some(ConfirmKind::SaveAnyway { .. } | ConfirmKind::EditAnyway { .. })
            )
        {
            self.confirm_help = !self.confirm_help;
            self.minibuffer.update(cx, |mb, mcx| {
                mb.prefill(String::new());
                mcx.notify();
            });
            cx.notify();
            return;
        }
        self.confirm_help = false;
        self.close_minibuffer(window, cx);
        if let Some(kind) = self.pending_confirm.take() {
            let yes = matches!(answer, "y" | "s");
            match kind {
                ConfirmKind::SaveAnyway { bid } => {
                    if answer == "r" {
                        self.revert_buffer(bid, cx);
                    } else if yes {
                        let ed = self
                            .editors
                            .iter()
                            .find(|e| e.read(cx).buffer.id == bid)
                            .cloned();
                        let saved_path = ed.as_ref().and_then(|e| e.read(cx).buffer.path.clone());
                        match ed.map(|e| e.update(cx, |e, _| e.save_force())) {
                            Some(Ok(Some(h))) => {
                                self.sync_buffer_saved(bid, h, cx);
                                // Re-resolve spell languages from the
                                // now-saved header (a settings-TOML
                                // reload inside sets its own status).
                                let is_settings = saved_path
                                    .as_deref()
                                    .map(|p| self.saved_path_is_settings_toml(p))
                                    .unwrap_or(false);
                                self.after_saved_path(saved_path.as_deref(), cx);
                                if !is_settings {
                                    self.set_status("Saved", cx);
                                }
                            }
                            Some(Ok(None)) => {}
                            Some(Err(e)) => self.set_status(e, cx),
                            None => self.set_status("Buffer gone", cx),
                        }
                    } else {
                        self.set_status("Save cancelled", cx);
                    }
                }
                ConfirmKind::EditAnyway { bid } => {
                    if answer == "r" {
                        self.revert_buffer(bid, cx);
                    } else if yes {
                        // Allow editing past the disk change. The
                        // file is not saved now. Moving the visited
                        // baseline to the current disk content
                        // (Emacs updates the visited modtime here)
                        // lets later edits proceed and the eventual
                        // save write over this content without
                        // re-asking; a further on-disk change moves
                        // the disk hash away from the baseline and
                        // re-arms the question. Split panes each
                        // hold a Buffer for this bid: move them all.
                        let disk = self
                            .editors
                            .iter()
                            .find(|e| e.read(cx).buffer.id == bid)
                            .and_then(|ed| ed.read(cx).buffer.path.clone())
                            .and_then(|p| self.service.disk_hash(&p));
                        if let Some(disk) = disk {
                            for ed in self.all_editor_entities() {
                                if ed.read(cx).buffer.id == bid {
                                    ed.update(cx, |e, _| e.buffer.saved_hash = Some(disk));
                                }
                            }
                        }
                    } else {
                        self.set_status("Edit aborted", cx);
                    }
                }
                ConfirmKind::SaveAsOverwrite { bid, path } => {
                    if yes {
                        self.write_buffer_to(bid, &path, cx);
                    } else {
                        self.set_status("Save cancelled", cx);
                    }
                }
                ConfirmKind::RenameOverwrite { old, new } => {
                    if yes {
                        self.perform_rename(&old, &new, true, cx);
                    } else {
                        self.set_status("Rename cancelled", cx);
                    }
                }
                ConfirmKind::RenameChanged { old, new } => {
                    if yes {
                        self.perform_rename(&old, &new, false, cx);
                    } else {
                        self.set_status("Rename cancelled", cx);
                    }
                }
                ConfirmKind::CreateDirForSave { bid } => {
                    if yes {
                        let path = self
                            .editors
                            .iter()
                            .find(|e| e.read(cx).buffer.id == bid)
                            .and_then(|e| e.read(cx).buffer.path.clone());
                        match path {
                            Some(p) => match self.create_missing_parent_dir(&p) {
                                Ok(()) => {
                                    self.refresh_files();
                                    self.save_buffer_by_id(bid, window, cx);
                                }
                                Err(e) => self.set_status(e, cx),
                            },
                            None => self.set_status("Buffer gone", cx),
                        }
                    } else {
                        self.set_status("Save cancelled", cx);
                    }
                }
                ConfirmKind::CreateDirForSaveAs { path } => {
                    if yes {
                        match self.create_missing_parent_dir(&path) {
                            Ok(()) => {
                                self.refresh_files();
                                self.do_save_as(&path, window, cx);
                            }
                            Err(e) => self.set_status(e, cx),
                        }
                    } else {
                        self.set_status("Save cancelled", cx);
                    }
                }
                ConfirmKind::AgendaKill { hit } => {
                    if yes {
                        self.agenda_apply_op(
                            &hit,
                            window,
                            cx,
                            "kill entry",
                            move |svc, path, s| svc.op_kill_entry(path, s),
                        );
                    }
                }
                ConfirmKind::AgendaArchive { hit } => {
                    if yes {
                        let file = hit.entry_ref.file.clone();
                        let _ = self.save_first_buffers_of(&file, cx);
                        let before = self
                            .service
                            .read_file(&file)
                            .map(|(t, _)| t)
                            .unwrap_or_default();
                        match self.service.archive_entry(
                            &file,
                            hit.entry_ref.start,
                            self.service.now(),
                        ) {
                            Ok(p) => {
                                self.set_status(format!("Archived to {}", p.display()), cx);
                                if let Ok((after, _)) = self.service.read_file(&file) {
                                    self.record_snapshot(
                                        vec![(file.clone(), before, after)],
                                        "archive entry",
                                        &file,
                                        cx,
                                    );
                                }
                                self.refresh_agenda_hits();
                            }
                            Err(e) => self.set_status(e, cx),
                        }
                    }
                }
            }
            cx.notify();
            return;
        }
        match answer {
            "s" | "y" => {
                if self.pending_quit {
                    if let Err(e) = self.save_all_dirty(cx) {
                        self.set_status(e, cx);
                        return;
                    }
                    self.pending_quit = false;
                    cx.quit();
                } else {
                    // kill-buffer with save: save target, remove buffer.
                    let target = self
                        .pending_kill_buffer
                        .take()
                        .unwrap_or_else(|| self.focused_buffer_idx());
                    if target < self.editors.len() {
                        let ed = self.editors[target].clone();
                        let _ = ed.update(cx, |e, _| e.save());
                        self.remove_buffer(target, cx);
                    }
                    self.focus_editor_view(window, cx);
                }
            }
            "d" | "n" => {
                if self.pending_quit {
                    self.pending_quit = false;
                    cx.quit();
                } else {
                    let target = self
                        .pending_kill_buffer
                        .take()
                        .unwrap_or_else(|| self.focused_buffer_idx());
                    self.remove_buffer(target, cx);
                    self.focus_editor_view(window, cx);
                }
            }
            _ => {
                self.pending_quit = false;
                self.pending_kill_buffer = None;
            }
        }
        return;
    }

    /// C-h explanation panel for the external-change confirmation
    /// (Emacs save-buffer conflict help text), which-key style.
    pub(super) fn render_confirm_help(&self) -> gpui::AnyElement {
        if !self.confirm_help
            || !matches!(
                self.pending_confirm,
                Some(ConfirmKind::SaveAnyway { .. } | ConfirmKind::EditAnyway { .. })
            )
        {
            return div().into_any_element();
        }
        let t = self.theme;
        let lines = [
            "You want to modify a buffer whose disk file has changed",
            "since you last read it in or saved it with this buffer.",
            "",
            "If you say y to go ahead and modify this buffer,",
            "you risk ruining the work of whoever rewrote the file.",
            "If you say r to revert, the contents of the buffer are refreshed",
            "from the file on disk.",
            "If you say n, the change you started to make will be aborted.",
            "",
            "Usually, you should type r to get the latest version of the",
            "file, then make the change again.",
        ];
        let mut panel = div()
            .absolute()
            .bottom(px(150.0))
            .left(px(12.0))
            .w(px(520.0))
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .p(px(space(3.0)))
            .text_size(px(12.0));
        for line in lines {
            panel = panel.child(div().text_color(t.muted).child(if line.is_empty() {
                " ".to_string()
            } else {
                line.to_string()
            }));
        }
        panel.into_any_element()
    }
}
