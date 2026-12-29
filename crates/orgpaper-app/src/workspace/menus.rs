use super::*;
/// One agenda context-menu action (GUI facade over `AgendaCommand`).
#[derive(Debug, Clone, PartialEq)]
pub(super) enum AgendaMenuAction {
    Open,
    OpenKeepPanel,
    SetTodo(Option<String>),
    Schedule,
    Deadline,
    ClockIn,
    ClockOut,
    CopyLink,
    FilterByTag(String),
    Refile,
    Archive,
    Kill,
    ClosePanel,
}

#[derive(Debug, Clone)]
pub(super) enum AgendaMenuItem {
    Action {
        label: String,
        action: AgendaMenuAction,
    },
    Separator,
    Submenu {
        label: String,
        items: Vec<(String, AgendaMenuAction)>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorMenuAction {
    Wrap(&'static str),
    InsertHeading,
    InsertHeadingAbove,
    InsertHeadingBelow,
    InsertSubheading,
    InsertTask,
    InsertTodoHeading,
    InsertCheckbox,
    InsertListItem,
    InsertLink,
    InsertTimestamp,
    InsertInactiveTimestamp,
    InsertHr,
    InsertSrc,
    InsertQuote,
    InsertComment,
    InsertFootnote,
    InsertDrawer,
    InsertPropertyDrawer,
    InsertTable,
    CycleTodo,
    PromoteSubtree,
    DemoteSubtree,
    MoveSubtreeUp,
    MoveSubtreeDown,
    OpenLink,
    CopyLinkAddress,
    /// Context menu on a `#+transclude:` block: open the target
    /// (init.org splits right, Org replaces the buffer, anything else
    /// opens externally).
    TranscludeOpen(PathBuf),
    /// Context menu on a `#+transclude:` block: copy the active
    /// selection when it sits in the block, otherwise the whole block.
    TranscludeCopy(usize),
    TableRecalc,
    TableRecalcRow,
    TableRecalcLine,
    TableInsertRow,
    TableInsertRowAbove,
    TableDeleteRow,
    TableInsertColumn,
    TableInsertColumnLeft,
    TableDeleteColumn,
    Cut,
    Copy,
    Paste,
    /// Replace the misspelling at the caret with this correction.
    SpellReplace(String),
    /// Add the misspelling at the caret to `lang`'s personal set.
    SpellAddWord(LanguageId),
    /// Open the spell-language chooser for the current buffer.
    SpellManageDictionaries,
    /// Spell submenu / modeline: toggle spellcheck for the buffer
    /// (or open the chooser when no dictionary is available).
    SpellToggle,
    /// Modeline menu: Change languages…
    SpellChangeLanguages,
    /// Modeline menu: open init.org.
    SpellOpenSettings,
}

/// One row of the editor context menu. `ClipRow` renders as three
/// separate Cut / Copy / Paste rows (disabled rows are inert).
#[derive(Debug, Clone)]
pub(super) enum EditorMenuItem {
    Action {
        label: String,
        action: EditorMenuAction,
    },
    Separator,
    ClipRow {
        cut: bool,
        copy: bool,
        paste: bool,
    },
    Submenu {
        label: String,
        items: Vec<(String, EditorMenuAction)>,
    },
}

/// Where a Files-style context menu was opened from: the two
/// surfaces share one menu model, but the Buffers variant carries
/// an "Open in Files" item (reveal the buffer's folder) that makes
/// no sense inside the Files tree itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FilesMenuOrigin {
    Files,
    Buffers,
}

/// Files context-menu actions (also executed from the popup menu).
#[derive(Debug, Clone, PartialEq)]
pub(super) enum FilesMenuAction {
    Open,
    OpenExternally,
    SplitBelow,
    SplitRight,
    ContainingFolder,
    New,
    Rename,
    Cut,
    Copy,
    Duplicate,
    Paste(PathBuf),
    CopyPath,
    Trash,
    OpenInFiles,
    OpenInFileManager,
}

#[derive(Debug, Clone)]
pub(super) enum FilesMenuItem {
    Action {
        label: String,
        action: FilesMenuAction,
        enabled: bool,
    },
    ClipRow {
        paste_dest: PathBuf,
        paste_enabled: bool,
        duplicate: bool,
    },
}

/// One selectable row of a context menu, flattened for keyboard
/// navigation (arrow keys): separators and disabled rows are
/// skipped. `Submenu(idx)` refers to the item index in the base
/// item list whose submenu page to drill into.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum FlatMenuAction {
    Editor(EditorMenuAction),
    Agenda(AgendaMenuAction),
    Files(FilesMenuAction, PathBuf),
    Submenu(usize),
}

/// Wrap-around selection move over `len` selectable rows.
pub(super) fn menu_move_selected(sel: usize, delta: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let len = len as i32;
    (sel as i32 + delta).rem_euclid(len) as usize
}

/// Selection move from a possibly-unselected state: menus open
/// with nothing active — the first Down selects the first row,
/// the first Up the last row. Once selected, moves wrap around.
pub(super) fn menu_move_from(sel: Option<usize>, delta: i32, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    Some(match sel {
        Some(s) => menu_move_selected(s.min(len - 1), delta, len),
        None => {
            if delta > 0 {
                0
            } else {
                len - 1
            }
        }
    })
}

/// Selectable rows of an editor menu page: the drilled submenu's
/// actions when `drilled` is set, else the base items (clipboard
/// rows expand to their enabled segments).
pub(super) fn flatten_editor_items(
    items: &[EditorMenuItem],
    drilled: Option<usize>,
) -> Vec<FlatMenuAction> {
    if let Some(idx) = drilled {
        if let Some(EditorMenuItem::Submenu { items: sub, .. }) = items.get(idx) {
            return sub
                .iter()
                .map(|(_, a)| FlatMenuAction::Editor(a.clone()))
                .collect();
        }
        return Vec::new();
    }
    let mut out = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        match item {
            EditorMenuItem::Separator => {}
            EditorMenuItem::Action { action, .. } => {
                out.push(FlatMenuAction::Editor(action.clone()))
            }
            EditorMenuItem::Submenu { .. } => out.push(FlatMenuAction::Submenu(idx)),
            EditorMenuItem::ClipRow { cut, copy, paste } => {
                if *cut {
                    out.push(FlatMenuAction::Editor(EditorMenuAction::Cut));
                }
                if *copy {
                    out.push(FlatMenuAction::Editor(EditorMenuAction::Copy));
                }
                if *paste {
                    out.push(FlatMenuAction::Editor(EditorMenuAction::Paste));
                }
            }
        }
    }
    out
}

/// Selectable rows of an agenda menu page (see
/// [`flatten_editor_items`]).
pub(super) fn flatten_agenda_items(
    items: &[AgendaMenuItem],
    drilled: Option<usize>,
) -> Vec<FlatMenuAction> {
    if let Some(idx) = drilled {
        if let Some(AgendaMenuItem::Submenu { items: sub, .. }) = items.get(idx) {
            return sub
                .iter()
                .map(|(_, a)| FlatMenuAction::Agenda(a.clone()))
                .collect();
        }
        return Vec::new();
    }
    let mut out = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        match item {
            AgendaMenuItem::Separator => {}
            AgendaMenuItem::Action { action, .. } => {
                out.push(FlatMenuAction::Agenda(action.clone()))
            }
            AgendaMenuItem::Submenu { .. } => out.push(FlatMenuAction::Submenu(idx)),
        }
    }
    out
}

/// Selectable rows of a Files menu (clipboard row expands to its
/// enabled Cut / Copy-or-Duplicate / Paste segments).
pub(super) fn flatten_files_items(items: &[FilesMenuItem], path: &Path) -> Vec<FlatMenuAction> {
    let mut out = Vec::new();
    for item in items {
        match item {
            FilesMenuItem::Action {
                action, enabled, ..
            } => {
                if *enabled {
                    out.push(FlatMenuAction::Files(action.clone(), path.to_path_buf()));
                }
            }
            FilesMenuItem::ClipRow {
                paste_dest,
                paste_enabled,
                duplicate,
            } => {
                out.push(FlatMenuAction::Files(
                    FilesMenuAction::Cut,
                    path.to_path_buf(),
                ));
                out.push(FlatMenuAction::Files(
                    if *duplicate {
                        FilesMenuAction::Duplicate
                    } else {
                        FilesMenuAction::Copy
                    },
                    path.to_path_buf(),
                ));
                if *paste_enabled {
                    out.push(FlatMenuAction::Files(
                        FilesMenuAction::Paste(paste_dest.clone()),
                        path.to_path_buf(),
                    ));
                }
            }
        }
    }
    out
}

/// Child index of selectable row `sel` in the rendered editor
/// fallback menu (for scroll-to-item): the drilled page is
/// header + rows; the base page counts every rendered child
/// (separators and disabled clipboard segments included).
fn editor_menu_child_ix(items: &[EditorMenuItem], drilled: Option<usize>, sel: usize) -> usize {
    if drilled.is_some() {
        return sel + 1;
    }
    let mut child = 0usize;
    let mut flat = 0usize;
    for item in items {
        match item {
            EditorMenuItem::Separator => child += 1,
            EditorMenuItem::ClipRow { cut, copy, paste } => {
                for enabled in [cut, copy, paste] {
                    if *enabled {
                        if flat == sel {
                            return child;
                        }
                        flat += 1;
                    }
                    child += 1;
                }
            }
            EditorMenuItem::Action { .. } | EditorMenuItem::Submenu { .. } => {
                if flat == sel {
                    return child;
                }
                flat += 1;
                child += 1;
            }
        }
    }
    child
}

/// Same child-index mirror for the agenda fallback menu.
fn agenda_menu_child_ix(items: &[AgendaMenuItem], drilled: Option<usize>, sel: usize) -> usize {
    if drilled.is_some() {
        return sel + 1;
    }
    let mut child = 0usize;
    let mut flat = 0usize;
    for item in items {
        match item {
            AgendaMenuItem::Separator => child += 1,
            AgendaMenuItem::Action { .. } | AgendaMenuItem::Submenu { .. } => {
                if flat == sel {
                    return child;
                }
                flat += 1;
                child += 1;
            }
        }
    }
    child
}

impl WorkspaceView {
    pub(super) fn close_agenda_menu(&mut self) {
        self.agenda_menu = None;
        self.agenda_menu_submenu = None;
        self.agenda_menu_selected = None;
    }

    /// Arrow-key navigation for the in-window fallback context
    /// menus (editor / agenda / Files): Up/Down move (wrapping),
    /// Enter/Space activates, Right drills into a submenu, Left
    /// goes back a page, Esc closes. Returns true when the key
    /// was consumed. The native popup window handles its own keys.
    pub(super) fn handle_context_menu_key(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.context_popup.is_some() {
            return false;
        }
        if self.editor_menu.is_some() {
            return self.editor_menu_key(ks, window, cx);
        }
        if self.agenda_menu.is_some() {
            return self.agenda_menu_key(ks, window, cx);
        }
        if self.context_menu.is_some() {
            return self.files_menu_key(ks, window, cx);
        }
        false
    }

    fn editor_menu_key(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, items)) = self.editor_menu.clone() else {
            return false;
        };
        let flat = flatten_editor_items(&items, self.editor_menu_submenu);
        match ks.key.as_str() {
            "escape" => {
                self.editor_menu = None;
                self.editor_menu_submenu = None;
                self.editor_menu_selected = None;
                cx.stop_propagation();
                cx.notify();
                true
            }
            "up" | "down" => {
                self.editor_menu_selected = menu_move_from(
                    self.editor_menu_selected,
                    if ks.key == "down" { 1 } else { -1 },
                    flat.len(),
                );
                if let Some(sel) = self.editor_menu_selected {
                    let ix = editor_menu_child_ix(&items, self.editor_menu_submenu, sel);
                    self.editor_menu_scroll.scroll_to_item(ix);
                }
                cx.stop_propagation();
                cx.notify();
                true
            }
            "left" => {
                if self.editor_menu_submenu.take().is_some() {
                    self.editor_menu_selected = None;
                }
                cx.stop_propagation();
                cx.notify();
                true
            }
            "enter" | "space" | "right" => {
                let Some(sel0) = self.editor_menu_selected else {
                    // Nothing active yet (no arrow pressed): Enter
                    // does not pick a row for the user.
                    cx.stop_propagation();
                    return true;
                };
                if flat.is_empty() {
                    cx.stop_propagation();
                    return true;
                }
                let sel = sel0.min(flat.len() - 1);
                self.editor_menu_selected = Some(sel);
                match flat[sel].clone() {
                    FlatMenuAction::Editor(action) => {
                        self.editor_menu_selected = None;
                        self.exec_editor_menu_action(action, window, cx);
                    }
                    FlatMenuAction::Submenu(idx) => {
                        self.editor_menu_submenu = Some(idx);
                        self.editor_menu_selected = None;
                    }
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
                true
            }
            _ => false,
        }
    }

    fn agenda_menu_key(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, items, _)) = self.agenda_menu.clone() else {
            return false;
        };
        let flat = flatten_agenda_items(&items, self.agenda_menu_submenu);
        match ks.key.as_str() {
            "escape" => {
                self.close_agenda_menu();
                cx.stop_propagation();
                cx.notify();
                true
            }
            "up" | "down" => {
                self.agenda_menu_selected = menu_move_from(
                    self.agenda_menu_selected,
                    if ks.key == "down" { 1 } else { -1 },
                    flat.len(),
                );
                if let Some(sel) = self.agenda_menu_selected {
                    let ix = agenda_menu_child_ix(&items, self.agenda_menu_submenu, sel);
                    self.agenda_menu_scroll.scroll_to_item(ix);
                }
                cx.stop_propagation();
                cx.notify();
                true
            }
            "left" => {
                if self.agenda_menu_submenu.take().is_some() {
                    self.agenda_menu_selected = None;
                }
                cx.stop_propagation();
                cx.notify();
                true
            }
            "enter" | "space" | "right" => {
                let Some(sel0) = self.agenda_menu_selected else {
                    cx.stop_propagation();
                    return true;
                };
                if flat.is_empty() {
                    cx.stop_propagation();
                    return true;
                }
                let sel = sel0.min(flat.len() - 1);
                self.agenda_menu_selected = Some(sel);
                match flat[sel].clone() {
                    FlatMenuAction::Agenda(action) => {
                        self.exec_agenda_menu_action(action, window, cx);
                    }
                    FlatMenuAction::Submenu(idx) => {
                        self.agenda_menu_submenu = Some(idx);
                        self.agenda_menu_selected = None;
                    }
                    _ => {}
                }
                cx.stop_propagation();
                cx.notify();
                true
            }
            _ => false,
        }
    }

    fn files_menu_key(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((path, _)) = self.context_menu.clone() else {
            return false;
        };
        let items =
            self.build_files_menu_items(&path, self.context_menu_shift, self.files_menu_origin);
        let flat = flatten_files_items(&items, &path);
        match ks.key.as_str() {
            "escape" => {
                self.context_menu = None;
                self.context_menu_selected = None;
                cx.stop_propagation();
                cx.notify();
                true
            }
            "up" | "down" => {
                self.context_menu_selected = menu_move_from(
                    self.context_menu_selected,
                    if ks.key == "down" { 1 } else { -1 },
                    flat.len(),
                );
                cx.stop_propagation();
                cx.notify();
                true
            }
            "enter" | "space" => {
                let Some(sel0) = self.context_menu_selected else {
                    cx.stop_propagation();
                    return true;
                };
                if flat.is_empty() {
                    cx.stop_propagation();
                    return true;
                }
                let sel = sel0.min(flat.len() - 1);
                self.context_menu_selected = None;
                if let FlatMenuAction::Files(action, p) = &flat[sel] {
                    self.context_menu = None;
                    self.exec_files_menu_action(action, p, window, cx);
                }
                cx.stop_propagation();
                cx.notify();
                true
            }
            // Files menus have no submenus; Left/Right are consumed
            // so they cannot move the editor caret behind the menu.
            "left" | "right" => {
                cx.stop_propagation();
                true
            }
            _ => false,
        }
    }

    /// Build the agenda row menu for `hit`. Unavailable items are
    /// omitted entirely (the menu stays short) — Clock in/out are
    /// shown only when the hit's clock state allows them.
    pub(super) fn build_agenda_menu_items(&self, hit: &AgendaHit) -> Vec<AgendaMenuItem> {
        let act = |label: &str, action: AgendaMenuAction| AgendaMenuItem::Action {
            label: label.to_string(),
            action,
        };
        let mut items = vec![
            act("Open", AgendaMenuAction::Open),
            act("Open and keep the panel", AgendaMenuAction::OpenKeepPanel),
        ];
        // TODO submenu from the entry's own file sequences.
        let seqs = self
            .service
            .file_todo_sequences(&hit.entry_ref.file)
            .unwrap_or_default();
        let mut todo_items: Vec<(String, AgendaMenuAction)> =
            vec![("(none)".to_string(), AgendaMenuAction::SetTodo(None))];
        for seq in &seqs {
            for kw in seq.all_keywords() {
                let _ = kw;
            }
        }
        let mut seen: HashSet<String> = HashSet::new();
        for seq in &seqs {
            for kw in seq.all_keywords() {
                if seen.insert(kw.to_ascii_lowercase()) {
                    todo_items.push((kw.clone(), AgendaMenuAction::SetTodo(Some(kw))));
                }
            }
        }
        if todo_items.len() > 1 {
            items.push(AgendaMenuItem::Submenu {
                label: "TODO state".to_string(),
                items: todo_items,
            });
        }
        items.push(act("Schedule…", AgendaMenuAction::Schedule));
        items.push(act("Deadline…", AgendaMenuAction::Deadline));
        let running = self
            .service
            .entry_has_running_clock(&hit.entry_ref.file, hit.entry_ref.start);
        if running {
            items.push(act("Clock out", AgendaMenuAction::ClockOut));
        } else {
            items.push(act("Clock in", AgendaMenuAction::ClockIn));
        }
        items.push(act("Copy as link", AgendaMenuAction::CopyLink));
        if !hit.tags.is_empty() {
            let tag_items: Vec<(String, AgendaMenuAction)> = hit
                .tags
                .iter()
                .map(|t| (format!(":{t}:"), AgendaMenuAction::FilterByTag(t.clone())))
                .collect();
            items.push(AgendaMenuItem::Submenu {
                label: "Filter by this tag".to_string(),
                items: tag_items,
            });
        }
        items.push(act("Refile…", AgendaMenuAction::Refile));
        items.push(act("Archive", AgendaMenuAction::Archive));
        items.push(act("Kill…", AgendaMenuAction::Kill));
        items.push(AgendaMenuItem::Separator);
        items.push(act("Close the panel", AgendaMenuAction::ClosePanel));
        items
    }

    pub(super) fn open_agenda_context_menu(
        &mut self,
        pos: Point<Pixels>,
        hit: AgendaHit,
        cx: &mut Context<Self>,
    ) {
        // Never over the minibuffer (one overlay at a time).
        if self.minibuffer.read(cx).is_open() {
            return;
        }
        self.context_popup_custom = false;
        self.agenda_menu_submenu = None;
        self.agenda_menu_ctx = Some((pos, hit.clone()));
        // The in-window fallback is armed only by `popup_fallback`
        // when the popup window cannot open; arming it here would
        // show two menus (fallback + popup window) at once.
        self.agenda_menu = None;
        // Try the native popup window first (same component family
        // as editor/files menus); the in-window fallback renders
        // `agenda_menu` when the popup cannot open.
        if self.service.native_menu_supported() {
            let items = self.build_agenda_menu_items(&hit);
            let mut actions: Vec<NativeAction> = Vec::new();
            let entries = Self::agenda_items_to_native(&items, &mut actions);
            if self.spawn_native_menu(entries, actions, cx) {
                self.agenda_menu = None;
                cx.notify();
                return;
            }
        }
        let items = self.build_agenda_menu_items(&hit);
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(1600.0), px(1200.0)),
        };
        self.try_open_context_popup(PopupModel::Agenda(items, hit), pos, bounds, cx);
        cx.notify();
    }

    pub(super) fn agenda_items_to_native(
        items: &[AgendaMenuItem],
        actions: &mut Vec<NativeAction>,
    ) -> Vec<orgpaper_platform::NativeMenuEntry> {
        use orgpaper_platform::NativeMenuEntry;
        let mut out = Vec::new();
        for item in items {
            match item {
                AgendaMenuItem::Separator => out.push(NativeMenuEntry::separator()),
                AgendaMenuItem::Action { label, action } => {
                    let tag = actions.len() as i32;
                    actions.push(NativeAction::Agenda(action.clone()));
                    out.push(NativeMenuEntry::new(label.clone(), tag));
                }
                AgendaMenuItem::Submenu { label, items: sub } => {
                    let mut children = Vec::new();
                    for (l, a) in sub {
                        let tag = actions.len() as i32;
                        actions.push(NativeAction::Agenda(a.clone()));
                        children.push(NativeMenuEntry::new(l.clone(), tag));
                    }
                    let mut e = NativeMenuEntry::new(label.clone(), -1);
                    e.submenu = Some(children);
                    out.push(e);
                }
            }
        }
        out
    }

    pub(super) fn exec_agenda_menu_action(
        &mut self,
        action: AgendaMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_agenda_menu();
        match action {
            AgendaMenuAction::Open => self.exec_agenda_command(AgendaCommand::SwitchTo, window, cx),
            AgendaMenuAction::OpenKeepPanel => {
                self.exec_agenda_command(AgendaCommand::Goto, window, cx)
            }
            AgendaMenuAction::SetTodo(state) => {
                if let Some(h) = self.agenda_selected_hit() {
                    self.agenda_after_todo_choice(&h, state, window, cx);
                }
            }
            AgendaMenuAction::Schedule => {
                self.exec_agenda_command(AgendaCommand::Schedule, window, cx)
            }
            AgendaMenuAction::Deadline => {
                self.exec_agenda_command(AgendaCommand::DeadlineCmd, window, cx)
            }
            AgendaMenuAction::ClockIn => {
                self.exec_agenda_command(AgendaCommand::ClockIn, window, cx)
            }
            AgendaMenuAction::ClockOut => {
                self.exec_agenda_command(AgendaCommand::ClockOut, window, cx)
            }
            AgendaMenuAction::CopyLink => {
                if let Some(h) = self.agenda_selected_hit() {
                    let link = if let Some(id) = &h.entry_ref.id {
                        format!("[[id:{id}][{}]]", h.title)
                    } else {
                        format!(
                            "[[file:{}::*{}][{}]]",
                            h.entry_ref.file.display(),
                            h.entry_ref.title_hash,
                            h.title
                        )
                    };
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(link));
                    self.set_status("Link copied", cx);
                }
            }
            AgendaMenuAction::FilterByTag(tag) => {
                self.agenda_apply_filter(&format!("+{tag}"), cx);
            }
            AgendaMenuAction::Refile => self.exec_agenda_command(AgendaCommand::Refile, window, cx),
            AgendaMenuAction::Archive => {
                self.exec_agenda_command(AgendaCommand::ArchiveCmd, window, cx)
            }
            AgendaMenuAction::Kill => self.exec_agenda_command(AgendaCommand::Kill, window, cx),
            AgendaMenuAction::ClosePanel => {
                self.exec_agenda_command(AgendaCommand::Quit, window, cx)
            }
        }
        cx.notify();
    }

    /// Editor context menu, built from the caret context (exactly one
    /// of: table / selection / heading / link / plain text). `shift`
    /// (from the right-click) selects the Shift variants of items.
    pub fn open_editor_context_menu(
        &mut self,
        pos: Point<Pixels>,
        buffer_id: usize,
        shift: bool,
        parent_bounds: gpui::Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(buf_idx) = self
            .editors
            .iter()
            .position(|e| e.read(cx).buffer.id == buffer_id)
        {
            if let Some(w) = self.window_of_buffer(buf_idx) {
                self.win_focus = w;
            }
        }
        self.context_popup_custom = false;
        self.editor_menu_ctx = Some((pos, buffer_id));
        if self.try_native_editor_menu(shift, cx) {
            cx.notify();
            return;
        }
        let items = self.build_editor_menu_items(shift, cx);
        self.editor_menu = None;
        self.try_open_context_popup(PopupModel::Editor(items), pos, parent_bounds, cx);
        cx.notify();
    }

    // -- native popup context menus ------------------------------------------

    /// Convert editor menu models (current + alternate Shift
    /// variants) into native entries; alternate pairs share a slot.
    pub(super) fn editor_items_to_native(
        cur: &[EditorMenuItem],
        alt: &[EditorMenuItem],
        actions: &mut Vec<NativeAction>,
    ) -> Vec<orgpaper_platform::NativeMenuEntry> {
        use orgpaper_platform::NativeMenuEntry;
        let mut out = Vec::new();
        for (i, item) in cur.iter().enumerate() {
            match item {
                EditorMenuItem::Separator => out.push(NativeMenuEntry::separator()),
                EditorMenuItem::ClipRow { cut, copy, paste } => {
                    for (label, enabled, act) in [
                        ("Cut", *cut, EditorMenuAction::Cut),
                        ("Copy", *copy, EditorMenuAction::Copy),
                        ("Paste", *paste, EditorMenuAction::Paste),
                    ] {
                        let tag = actions.len() as i32;
                        actions.push(NativeAction::Editor(act));
                        let mut e = NativeMenuEntry::new(label, tag);
                        e.enabled = enabled;
                        out.push(e);
                    }
                }
                EditorMenuItem::Action { label, action } => {
                    let tag = actions.len() as i32;
                    actions.push(NativeAction::Editor(action.clone()));
                    out.push(NativeMenuEntry::new(label.clone(), tag));
                    if let Some(EditorMenuItem::Action {
                        label: al,
                        action: aa,
                    }) = alt.get(i)
                    {
                        if al != label || aa != action {
                            let atag = actions.len() as i32;
                            actions.push(NativeAction::Editor(aa.clone()));
                            let mut ae = NativeMenuEntry::new(al.clone(), atag);
                            ae.alternate = true;
                            out.push(ae);
                        }
                    }
                }
                EditorMenuItem::Submenu { label, items } => {
                    let mut children = Vec::new();
                    for (l, a) in items {
                        let tag = actions.len() as i32;
                        actions.push(NativeAction::Editor(a.clone()));
                        children.push(NativeMenuEntry::new(l.clone(), tag));
                    }
                    let mut e = NativeMenuEntry::new(label.clone(), -1);
                    e.submenu = Some(children);
                    out.push(e);
                }
            }
        }
        out
    }

    /// Try the native OS menu for the editor context menu.
    /// True when handled (shown, chosen, or dismissed natively).
    pub(super) fn try_native_editor_menu(&mut self, shift: bool, cx: &mut Context<Self>) -> bool {
        // Building the item lists is the expensive part (spell
        // suggestions live inside); don't build cur+alt just to
        // discover the platform has no native popup.
        if !self.service.native_menu_supported() {
            return false;
        }
        let cur = self.build_editor_menu_items(shift, cx);
        let alt = self.build_editor_menu_items(!shift, cx);
        let mut actions: Vec<NativeAction> = Vec::new();
        let entries = Self::editor_items_to_native(&cur, &alt, &mut actions);
        self.spawn_native_menu(entries, actions, cx)
    }

    /// Native entries for the Files menu, with Shift alternates
    /// (Open/Open externally, Open in Files/File Manager,
    /// Copy/Duplicate) as AppKit alternate items.
    pub(super) fn native_files_entries(
        &self,
        path: &Path,
        origin: FilesMenuOrigin,
    ) -> (Vec<orgpaper_platform::NativeMenuEntry>, Vec<NativeAction>) {
        use orgpaper_platform::NativeMenuEntry;
        let mut entries = Vec::new();
        let mut actions: Vec<NativeAction> = Vec::new();
        let push = |label: &str,
                    action: FilesMenuAction,
                    alt: Option<(&str, FilesMenuAction)>,
                    entries: &mut Vec<NativeMenuEntry>,
                    actions: &mut Vec<NativeAction>| {
            let tag = actions.len() as i32;
            actions.push(NativeAction::Files(action, path.to_path_buf()));
            entries.push(NativeMenuEntry::new(label, tag));
            if let Some((al, aa)) = alt {
                let atag = actions.len() as i32;
                actions.push(NativeAction::Files(aa, path.to_path_buf()));
                let mut ae = NativeMenuEntry::new(al, atag);
                ae.alternate = true;
                entries.push(ae);
            }
        };
        let parent = path
            .parent()
            .map(|d| d.to_path_buf())
            .unwrap_or_else(|| path.to_path_buf());
        if path.is_dir() {
            push(
                "Open in Files",
                FilesMenuAction::OpenInFiles,
                Some(("Open in File Manager", FilesMenuAction::OpenInFileManager)),
                &mut entries,
                &mut actions,
            );
        } else {
            push(
                "Open",
                FilesMenuAction::Open,
                Some(("Open externally", FilesMenuAction::OpenExternally)),
                &mut entries,
                &mut actions,
            );
            push(
                "Open in split below",
                FilesMenuAction::SplitBelow,
                None,
                &mut entries,
                &mut actions,
            );
            push(
                "Open in split right",
                FilesMenuAction::SplitRight,
                None,
                &mut entries,
                &mut actions,
            );
            // Buffers only: inside the Files tree the containing
            // folder is already on screen, so the item is noise.
            if origin == FilesMenuOrigin::Buffers {
                push(
                    "Open in Files",
                    FilesMenuAction::ContainingFolder,
                    None,
                    &mut entries,
                    &mut actions,
                );
            }
        }
        push(
            "New file or directory…",
            FilesMenuAction::New,
            None,
            &mut entries,
            &mut actions,
        );
        push(
            "Rename…",
            FilesMenuAction::Rename,
            None,
            &mut entries,
            &mut actions,
        );
        push(
            "Cut",
            FilesMenuAction::Cut,
            None,
            &mut entries,
            &mut actions,
        );
        push(
            "Copy",
            FilesMenuAction::Copy,
            Some(("Duplicate", FilesMenuAction::Duplicate)),
            &mut entries,
            &mut actions,
        );
        {
            let tag = actions.len() as i32;
            let dest = if path.is_dir() {
                path.to_path_buf()
            } else {
                parent.clone()
            };
            actions.push(NativeAction::Files(
                FilesMenuAction::Paste(dest),
                path.to_path_buf(),
            ));
            let mut e = NativeMenuEntry::new("Paste", tag);
            e.enabled = self.file_clipboard.is_some();
            entries.push(e);
        }
        push(
            "Copy path",
            FilesMenuAction::CopyPath,
            None,
            &mut entries,
            &mut actions,
        );
        push(
            "Move to Trash",
            FilesMenuAction::Trash,
            None,
            &mut entries,
            &mut actions,
        );
        (entries, actions)
    }

    pub(super) fn try_native_files_menu(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
        if !self.service.native_menu_supported() {
            return false;
        }
        let (entries, actions) = self.native_files_entries(path, self.files_menu_origin);
        self.spawn_native_menu(entries, actions, cx)
    }

    /// Show the native menu from a foreground task, OUTSIDE GPUI
    /// event dispatch: NSMenu tracking pumps its own modal event
    /// loop, which must not re-enter GPUI's event handler.
    /// Returns false when native menus are unsupported here.
    pub(super) fn spawn_native_menu(
        &mut self,
        entries: Vec<orgpaper_platform::NativeMenuEntry>,
        actions: Vec<NativeAction>,
        cx: &mut Context<Self>,
    ) -> bool {
        // Probe support without showing: platform reports via the
        // outer Option of a zero-item call is wrong, so instead the
        // caller pre-checks support through `native_menu_supported`.
        if !self.service.native_menu_supported() {
            return false;
        }
        let svc = self.service.clone();
        let weak = cx.entity().downgrade();
        cx.spawn(
            async move |_this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                let result = svc.popup_menu(&entries);
                if let Some(Some(tag)) = result {
                    if let Some(act) = actions.get(tag.max(0) as usize).cloned() {
                        let _ = weak.update(cx, |ws, cx| ws.exec_native_action(act, cx));
                    }
                }
            },
        )
        .detach();
        true
    }

    /// Execute a native-menu selection on the main window (deferred
    /// to the next effect cycle: we are inside a right-click update).
    pub(super) fn exec_native_action(&mut self, act: NativeAction, cx: &mut Context<Self>) {
        let Some(main) = self.main_window_handle else {
            return;
        };
        let weak = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = main.update(cx, |view, win, cx| {
                if let Ok(ent) = view.downcast::<WorkspaceView>() {
                    ent.update(cx, |ws, cx| match &act {
                        NativeAction::Editor(a) => ws.exec_editor_menu_action(a.clone(), win, cx),
                        NativeAction::Files(a, p) => ws.exec_files_menu_action(a, p, win, cx),
                        NativeAction::Agenda(a) => ws.exec_agenda_menu_action(a.clone(), win, cx),
                    });
                }
            });
            let _ = &weak;
        });
    }

    pub(super) fn build_files_menu_items(
        &self,
        path: &Path,
        shift: bool,
        origin: FilesMenuOrigin,
    ) -> Vec<FilesMenuItem> {
        let parent = path
            .parent()
            .map(|d| d.to_path_buf())
            .unwrap_or_else(|| path.to_path_buf());
        let act = |label: &str, action: FilesMenuAction| FilesMenuItem::Action {
            label: label.to_string(),
            action,
            enabled: true,
        };
        let mut items = Vec::new();
        if path.is_dir() {
            if shift {
                items.push(act(
                    "Open in File Manager",
                    FilesMenuAction::OpenInFileManager,
                ));
            } else {
                items.push(act("Open in Files", FilesMenuAction::OpenInFiles));
            }
            items.push(act("New file or directory…", FilesMenuAction::New));
            items.push(act("Rename…", FilesMenuAction::Rename));
            items.push(FilesMenuItem::ClipRow {
                paste_dest: path.to_path_buf(),
                paste_enabled: self.file_clipboard.is_some(),
                duplicate: shift,
            });
        } else {
            if shift {
                items.push(act("Open externally", FilesMenuAction::OpenExternally));
            } else {
                items.push(act("Open", FilesMenuAction::Open));
            }
            items.push(act("Open in split below", FilesMenuAction::SplitBelow));
            items.push(act("Open in split right", FilesMenuAction::SplitRight));
            // Buffers only (see native_files_entries).
            if origin == FilesMenuOrigin::Buffers {
                items.push(act("Open in Files", FilesMenuAction::ContainingFolder));
            }
            items.push(act("New file or directory…", FilesMenuAction::New));
            items.push(act("Rename…", FilesMenuAction::Rename));
            items.push(FilesMenuItem::ClipRow {
                paste_dest: parent,
                paste_enabled: self.file_clipboard.is_some(),
                duplicate: shift,
            });
        }
        items.push(FilesMenuItem::Action {
            label: "Copy path".to_string(),
            action: FilesMenuAction::CopyPath,
            enabled: true,
        });
        items.push(FilesMenuItem::Action {
            label: "Move to Trash".to_string(),
            action: FilesMenuAction::Trash,
            enabled: true,
        });
        items
    }

    pub(super) fn exec_files_menu_action(
        &mut self,
        action: &FilesMenuAction,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parent = path
            .parent()
            .map(|d| d.to_path_buf())
            .unwrap_or_else(|| path.to_path_buf());
        match action {
            FilesMenuAction::Open => {
                self.open_file_replace(path, None, cx);
                self.focus_editor_view(window, cx);
            }
            FilesMenuAction::OpenExternally | FilesMenuAction::OpenInFileManager => {
                if let Err(e) = self.service.open_external(path) {
                    self.set_status(e, cx);
                }
            }
            FilesMenuAction::SplitBelow => self.open_in_split(path, false, cx),
            FilesMenuAction::SplitRight => self.open_in_split(path, true, cx),
            FilesMenuAction::ContainingFolder => self.show_dir_in_files(&parent, cx),
            FilesMenuAction::OpenInFiles => self.show_dir_in_files(path, cx),
            FilesMenuAction::New => {
                let dest = if path.is_dir() {
                    path.to_path_buf()
                } else {
                    parent
                };
                self.prompt_create_in(dest, window, cx);
            }
            FilesMenuAction::Rename => self.prompt_rename(path, window, cx),
            FilesMenuAction::Cut => self.files_cut(path, cx),
            FilesMenuAction::Copy => self.files_copy(path, cx),
            FilesMenuAction::Duplicate => self.files_duplicate(path, cx),
            FilesMenuAction::Paste(dest) => self.file_clipboard_paste(dest, cx),
            FilesMenuAction::CopyPath => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.display().to_string()));
                self.set_status("Path copied", cx);
            }
            FilesMenuAction::Trash => self.trash_sidebar_path(path, window, cx),
        }
    }

    pub(super) fn open_files_context_menu(
        &mut self,
        path: PathBuf,
        pos: Point<Pixels>,
        shift: bool,
        parent_bounds: gpui::Bounds<Pixels>,
        origin: FilesMenuOrigin,
        cx: &mut Context<Self>,
    ) {
        self.context_popup_custom = false;
        self.context_menu_selected = None;
        self.files_selected = Some(path.clone());
        self.files_menu_ctx = Some((path.clone(), pos));
        self.context_menu = Some((path.clone(), pos));
        self.context_menu_shift = shift;
        self.files_menu_origin = origin;
        if self.try_native_files_menu(&path.clone(), cx) {
            self.context_menu = None;
            cx.notify();
            return;
        }
        let items = self.build_files_menu_items(&path, shift, origin);
        let model = PopupModel::Files(items, path);
        self.try_open_context_popup(model, pos, parent_bounds, cx);
    }

    pub(super) fn build_editor_menu_items(
        &mut self,
        shift: bool,
        cx: &mut Context<Self>,
    ) -> Vec<EditorMenuItem> {
        let ed = self.focused_editor();
        let (sel_a, sel_b) = ed.read(cx).buffer.selection_range();
        let has_sel = sel_a < sel_b;
        let table_ctx = ed.update(cx, |e, _| e.table_context_at_caret());
        let in_table = matches!(
            table_ctx,
            Some(TableContext::Cell { .. } | TableContext::GridRow { .. })
        );
        let on_formula_line = matches!(table_ctx, Some(TableContext::FormulaLine { .. }));
        let in_heading = !in_table && ed.update(cx, |e, _| e.heading_line_at_caret()).is_some();
        let link = if in_table || has_sel || in_heading {
            None
        } else {
            ed.update(cx, |e, _| e.link_at_caret())
        };
        let paste_ok = cx
            .read_from_clipboard()
            .and_then(|i| i.text().map(|t| !t.is_empty()))
            .unwrap_or(false);
        let act = |label: &str, action: EditorMenuAction| EditorMenuItem::Action {
            label: label.to_string(),
            action,
        };
        // Right-click over a transclude block: a minimal Open/Copy
        // menu — the block content is display-only, and the caret
        // never sits there, so the caret-context items do not apply.
        if let Some((pos, bid)) = self.editor_menu_ctx
            && ed.read(cx).buffer.id == bid
            && let Some((anchor, path)) = ed.update(cx, |e, _| e.transclude_block_at(pos))
        {
            return vec![
                act("Open", EditorMenuAction::TranscludeOpen(path)),
                act("Copy", EditorMenuAction::TranscludeCopy(anchor)),
            ];
        }
        let mut items: Vec<EditorMenuItem> = Vec::new();
        if has_sel {
            // Operations on the selection only — the same menu in
            // plain text and inside table cells.
            items.push(EditorMenuItem::ClipRow {
                cut: true,
                copy: true,
                paste: paste_ok,
            });
            items.push(act("Link", EditorMenuAction::InsertLink));
            items.push(act("Bold", EditorMenuAction::Wrap("*")));
            items.push(act("Italic", EditorMenuAction::Wrap("/")));
            items.push(act("Underline", EditorMenuAction::Wrap("_")));
            items.push(act("Strikethrough", EditorMenuAction::Wrap("+")));
            items.push(act("Code", EditorMenuAction::Wrap("~")));
        } else if in_table {
            // No selection: table structure only.
            items.push(act(
                "Insert row above",
                EditorMenuAction::TableInsertRowAbove,
            ));
            items.push(act("Insert row below", EditorMenuAction::TableInsertRow));
            items.push(act("Delete row", EditorMenuAction::TableDeleteRow));
            items.push(EditorMenuItem::Separator);
            items.push(act(
                "Insert column left",
                EditorMenuAction::TableInsertColumnLeft,
            ));
            items.push(act(
                "Insert column right",
                EditorMenuAction::TableInsertColumn,
            ));
            items.push(act("Delete column", EditorMenuAction::TableDeleteColumn));
            items.push(EditorMenuItem::Separator);
            items.push(act("Recalculate row", EditorMenuAction::TableRecalcRow));
            items.push(act("Recalculate table", EditorMenuAction::TableRecalc));
        } else if on_formula_line {
            // Caret on a #+TBLFM: line: apply formulas only.
            items.push(act("Apply formulas", EditorMenuAction::TableRecalcLine));
            items.push(act("Recalculate table", EditorMenuAction::TableRecalc));
        } else if in_heading {
            items.push(act(
                "Insert heading above",
                EditorMenuAction::InsertHeadingAbove,
            ));
            items.push(act(
                "Insert heading below",
                EditorMenuAction::InsertHeadingBelow,
            ));
            items.push(act("Insert subheading", EditorMenuAction::InsertSubheading));
            items.push(act("Toggle TODO state", EditorMenuAction::CycleTodo));
            items.push(act("Promote subtree", EditorMenuAction::PromoteSubtree));
            items.push(act("Demote subtree", EditorMenuAction::DemoteSubtree));
            items.push(act("Move subtree up", EditorMenuAction::MoveSubtreeUp));
            items.push(act("Move subtree down", EditorMenuAction::MoveSubtreeDown));
        } else if link.is_some() {
            items.push(EditorMenuItem::ClipRow {
                cut: false,
                copy: false,
                paste: paste_ok,
            });
            items.push(act("Open Link", EditorMenuAction::OpenLink));
            items.push(act("Copy Link Address", EditorMenuAction::CopyLinkAddress));
        } else {
            items.push(EditorMenuItem::ClipRow {
                cut: false,
                copy: false,
                paste: paste_ok,
            });
            items.push(act("Heading", EditorMenuAction::InsertHeading));
            items.push(act("Task", EditorMenuAction::InsertTask));
            if shift {
                items.push(act("Checkbox item", EditorMenuAction::InsertCheckbox));
            } else {
                items.push(act("List item", EditorMenuAction::InsertListItem));
            }
            items.push(act("Link", EditorMenuAction::InsertLink));
            if shift {
                items.push(act(
                    "Inactive timestamp",
                    EditorMenuAction::InsertInactiveTimestamp,
                ));
            } else {
                items.push(act("Timestamp", EditorMenuAction::InsertTimestamp));
            }
            items.push(act("Source block", EditorMenuAction::InsertSrc));
            items.push(act("Table", EditorMenuAction::InsertTable));
            items.push(EditorMenuItem::Submenu {
                label: "Insert".into(),
                items: vec![
                    ("Blockquote".into(), EditorMenuAction::InsertQuote),
                    ("Comment".into(), EditorMenuAction::InsertComment),
                    ("Footnote".into(), EditorMenuAction::InsertFootnote),
                    (
                        "Property drawer".into(),
                        EditorMenuAction::InsertPropertyDrawer,
                    ),
                    ("Drawer".into(), EditorMenuAction::InsertDrawer),
                    ("Horizontal rule".into(), EditorMenuAction::InsertHr),
                ],
            });
        }
        // Spelling submenu on a misspelling (plain text and
        // headings; never inside tables/formulas/selections).
        if !has_sel && !in_table && !on_formula_line {
            if let Some(item) = self.spell_submenu_item(cx) {
                items.push(EditorMenuItem::Separator);
                items.push(item);
            }
        }
        items
    }

    /// `Spelling ›` submenu items for the misspelling at the
    /// caret: corrections (union across active dictionaries),
    /// dictionary management, and per-language add-word.
    pub(super) fn spell_submenu_item(&mut self, cx: &mut Context<Self>) -> Option<EditorMenuItem> {
        let ed = self.focused_editor();
        let m = ed.update(cx, |e, _| e.misspelling_at_caret())?;
        let st = self.ensure_spell_state(&ed, cx);
        if !st.enabled || !st.available() {
            return None;
        }
        let langs = st.resolved.active.clone();
        let sugg = self.service.spell_suggest(&m.word, &langs);
        let mut sub: Vec<(String, EditorMenuAction)> = Vec::new();
        for s in sugg.iter().take(7) {
            sub.push((s.clone(), EditorMenuAction::SpellReplace(s.clone())));
        }
        sub.push((
            "Manage dictionaries…".into(),
            EditorMenuAction::SpellManageDictionaries,
        ));
        for lang in &langs {
            sub.push((
                format!("Add to dictionary ({lang})"),
                EditorMenuAction::SpellAddWord(lang.clone()),
            ));
        }
        Some(EditorMenuItem::Submenu {
            label: "Spelling".into(),
            items: sub,
        })
    }

    pub(super) fn exec_editor_menu_action(
        &mut self,
        action: EditorMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor_menu = None;
        self.do_editor_action(action, window, cx);
    }

    /// org-open-at-point: follow the Org link at the caret.
    pub(crate) fn open_link_at_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_link_at_caret_inner(Some(window), cx);
    }

    /// In-window fallback for the agenda context menu (used when the
    /// native popup window cannot open): same quiet text rows as the
    /// editor menu, drilled submenus on click.
    pub(super) fn render_agenda_menu(
        &mut self,
        cx: &mut Context<Self>,
        viewport: gpui::Size<Pixels>,
    ) -> gpui::AnyElement {
        let Some((pos, items, _hit)) = self.agenda_menu.clone() else {
            return div().into_any_element();
        };
        let t = self.theme;
        let this = cx.entity();
        let drilled = self
            .agenda_menu_submenu
            .and_then(|idx| items.get(idx))
            .and_then(|it| match it {
                AgendaMenuItem::Submenu { label, items } => Some((label.clone(), items.clone())),
                _ => None,
            });
        let est_h = if let Some((_, sub)) = &drilled {
            (33.0 * sub.len() as f32 + 46.0).min(440.0)
        } else {
            (items
                .iter()
                .map(|it| match it {
                    AgendaMenuItem::Separator => 9.0,
                    _ => 33.0,
                })
                .sum::<f32>()
                + 10.0)
                .min(440.0)
        };
        let (menu_x, menu_y) = adjusted_menu_pos(pos, 232.0, est_h, viewport);
        fn act_row(
            t: Theme,
            label: String,
            action: AgendaMenuAction,
            ws: Entity<WorkspaceView>,
            highlighted: bool,
        ) -> gpui::Div {
            div()
                .px(px(space(3.0)))
                .py(px(space(1.0)))
                .rounded_sm()
                .text_size(px(13.0))
                .text_color(t.ink)
                .bg(if highlighted { t.selection } else { t.panel_bg })
                .cursor_pointer()
                .hover(|s| s.bg(t.selection))
                .on_mouse_down(
                    MouseButton::Left,
                    move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        let a = action.clone();
                        ws.update(cx, |ws, cx| {
                            ws.exec_agenda_menu_action(a, window, cx);
                        });
                        cx.stop_propagation();
                    },
                )
                .child(label)
        }
        let mut menu = div()
            .flex()
            .flex_col()
            .min_w(px(200.0))
            .max_h(px(440.0))
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .p(px(space(1.0)))
            .id("agenda-menu")
            .track_scroll(&self.agenda_menu_scroll)
            .overflow_y_scroll();
        // Keyboard selection counter, in flattened-row order.
        let mut sel_ix = 0usize;
        if let Some((sub_label, sub_items)) = drilled {
            let ent = this.clone();
            menu = menu.child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(space(3.0)))
                    .py(px(space(1.0)))
                    .child(
                        div()
                            .absolute()
                            .left(px(space(1.0)))
                            .w(px(24.0))
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_size(px(16.0))
                            .text_color(t.muted)
                            .hover(|s| s.bg(t.selection))
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                                    ent.update(cx, |ws, cx| {
                                        ws.agenda_menu_submenu = None;
                                        ws.agenda_menu_selected = None;
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                },
                            )
                            .child("‹"),
                    )
                    .child(div().text_size(px(13.0)).text_color(t.ink).child(sub_label)),
            );
            for (slabel, sact) in sub_items {
                let hl = Some(sel_ix) == self.agenda_menu_selected;
                sel_ix += 1;
                menu = menu.child(act_row(t, slabel, sact, this.clone(), hl));
            }
        } else {
            for (idx, item) in items.into_iter().enumerate() {
                match item {
                    AgendaMenuItem::Separator => {
                        menu = menu.child(
                            div()
                                .h(px(1.0))
                                .w_full()
                                .bg(t.border)
                                .mx(px(space(2.0)))
                                .my(px(space(1.0))),
                        );
                    }
                    AgendaMenuItem::Action { label, action } => {
                        let hl = Some(sel_ix) == self.agenda_menu_selected;
                        sel_ix += 1;
                        menu = menu.child(act_row(t, label, action, this.clone(), hl));
                    }
                    AgendaMenuItem::Submenu { label, .. } => {
                        let hl = Some(sel_ix) == self.agenda_menu_selected;
                        sel_ix += 1;
                        let ent = this.clone();
                        menu = menu.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .px(px(space(3.0)))
                                .py(px(space(1.0)))
                                .rounded_sm()
                                .text_size(px(13.0))
                                .text_color(t.ink)
                                .bg(if hl { t.selection } else { t.panel_bg })
                                .cursor_pointer()
                                .hover(|s| s.bg(t.selection))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    move |_ev: &MouseDownEvent,
                                          _window: &mut Window,
                                          cx: &mut App| {
                                        ent.update(cx, |ws, cx| {
                                            ws.agenda_menu_submenu = Some(idx);
                                            ws.agenda_menu_selected = None;
                                            cx.notify();
                                        });
                                        cx.stop_propagation();
                                    },
                                )
                                .child(label)
                                .child(div().text_color(t.faint).child("›")),
                        );
                    }
                }
            }
        }
        div()
            .absolute()
            .top(px(menu_y))
            .left(px(menu_x))
            .child(menu)
            .into_any_element()
    }

    pub(super) fn render_editor_menu(
        &mut self,
        cx: &mut Context<Self>,
        viewport: gpui::Size<Pixels>,
    ) -> gpui::AnyElement {
        let Some((pos, items)) = self.editor_menu.clone() else {
            return div().into_any_element();
        };
        let t = self.theme;
        let this = cx.entity();
        // Drilled-in submenu page, if any (click swaps menu content).
        let drilled = self
            .editor_menu_submenu
            .and_then(|idx| items.get(idx))
            .and_then(|it| match it {
                EditorMenuItem::Submenu { label, items } => Some((label.clone(), items.clone())),
                _ => None,
            });
        let est_h = if let Some((_, sub)) = &drilled {
            (33.0 * sub.len() as f32 + 46.0).min(440.0)
        } else {
            (items
                .iter()
                .map(|it| match it {
                    EditorMenuItem::Separator => 9.0,
                    EditorMenuItem::ClipRow { .. } => 99.0,
                    _ => 33.0,
                })
                .sum::<f32>()
                + 10.0)
                .min(440.0)
        };
        let (menu_x, menu_y) = adjusted_menu_pos(pos, 260.0, est_h, viewport);
        // One menu row (label -> action). Submenu rows drill in on click.
        fn action_row(
            t: Theme,
            label: String,
            action: EditorMenuAction,
            ws: Entity<WorkspaceView>,
            highlighted: bool,
        ) -> gpui::Div {
            div()
                .px(px(space(3.0)))
                .py(px(space(1.0)))
                .rounded_sm()
                .text_size(px(13.0))
                .text_color(t.ink)
                .bg(if highlighted { t.selection } else { t.panel_bg })
                .cursor_pointer()
                .hover(|s| s.bg(t.selection))
                .on_mouse_down(
                    MouseButton::Left,
                    move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        let a = action.clone();
                        ws.update(cx, |ws, cx| {
                            ws.exec_editor_menu_action(a, window, cx);
                        });
                        cx.stop_propagation();
                    },
                )
                .child(label)
        }
        let mut menu = div()
            .flex()
            .flex_col()
            .min_w(px(200.0))
            .max_h(px(440.0))
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .p(px(space(1.0)))
            .id("editor-menu")
            .track_scroll(&self.editor_menu_scroll)
            .overflow_y_scroll()
            .on_mouse_move({
                let this_p = this.clone();
                move |_ev: &MouseMoveEvent, _w: &mut Window, cx: &mut App| {
                    this_p.update(cx, |ws, cx| ws.poke_sb(SbKind::EditorMenu, cx));
                }
            });
        // Keyboard selection counter, in flattened-row order.
        let mut sel_ix = 0usize;
        if let Some((sub_label, sub_items)) = drilled {
            let ent = this.clone();
            menu = menu.child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(space(3.0)))
                    .py(px(space(1.0)))
                    .child(
                        div()
                            .absolute()
                            .left(px(space(1.0)))
                            .w(px(24.0))
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_size(px(16.0))
                            .text_color(t.muted)
                            .hover(|s| s.bg(t.selection))
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                                    ent.update(cx, |ws, cx| {
                                        ws.editor_menu_submenu = None;
                                        ws.editor_menu_selected = None;
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                },
                            )
                            .child("‹"),
                    )
                    .child(div().text_size(px(13.0)).text_color(t.ink).child(sub_label)),
            );
            for (slabel, sact) in sub_items {
                let hl = Some(sel_ix) == self.editor_menu_selected;
                sel_ix += 1;
                menu = menu.child(action_row(t, slabel, sact, this.clone(), hl));
            }
            let wrap = div()
                .absolute()
                .top(px(menu_y))
                .left(px(menu_x))
                .child(menu);
            return self
                .wrap_scroll(SbKind::EditorMenu, wrap, cx)
                .into_any_element();
        }
        for (idx, item) in items.into_iter().enumerate() {
            match item {
                EditorMenuItem::Separator => {
                    menu = menu.child(
                        div()
                            .h(px(1.0))
                            .w_full()
                            .bg(t.border)
                            .mx(px(space(2.0)))
                            .my(px(space(1.0))),
                    );
                }
                EditorMenuItem::ClipRow { cut, copy, paste } => {
                    let seg = |label: &'static str,
                               enabled: bool,
                               highlighted: bool,
                               action: EditorMenuAction,
                               ws: Entity<WorkspaceView>| {
                        let mut d = div()
                            .px(px(space(3.0)))
                            .py(px(space(1.0)))
                            .rounded_sm()
                            .text_size(px(13.0))
                            .bg(if highlighted { t.selection } else { t.panel_bg })
                            .text_color(if enabled { t.ink } else { t.faint });
                        if enabled {
                            d = d.cursor_pointer().hover(|s| s.bg(t.chip_bg)).on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                    let a = action.clone();
                                    ws.update(cx, |ws, cx| {
                                        ws.exec_editor_menu_action(a, window, cx)
                                    });
                                    cx.stop_propagation();
                                },
                            );
                        }
                        d.child(label)
                    };
                    macro_rules! seg_hl {
                        ($enabled:expr) => {{
                            let hl = $enabled && Some(sel_ix) == self.editor_menu_selected;
                            if $enabled {
                                sel_ix += 1;
                            }
                            hl
                        }};
                    }
                    menu = menu
                        .child(seg(
                            "Cut",
                            cut,
                            seg_hl!(cut),
                            EditorMenuAction::Cut,
                            this.clone(),
                        ))
                        .child(seg(
                            "Copy",
                            copy,
                            seg_hl!(copy),
                            EditorMenuAction::Copy,
                            this.clone(),
                        ))
                        .child(seg(
                            "Paste",
                            paste,
                            seg_hl!(paste),
                            EditorMenuAction::Paste,
                            this.clone(),
                        ));
                }
                EditorMenuItem::Action { label, action } => {
                    let hl = Some(sel_ix) == self.editor_menu_selected;
                    sel_ix += 1;
                    menu = menu.child(action_row(t, label, action, this.clone(), hl));
                }
                EditorMenuItem::Submenu { label, items: _sub } => {
                    let hl = Some(sel_ix) == self.editor_menu_selected;
                    sel_ix += 1;
                    let ent = this.clone();
                    menu = menu.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .px(px(space(3.0)))
                            .py(px(space(1.0)))
                            .rounded_sm()
                            .text_size(px(13.0))
                            .text_color(t.ink)
                            .bg(if hl { t.selection } else { t.panel_bg })
                            .cursor_pointer()
                            .hover(|s| s.bg(t.selection))
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                                    ent.update(cx, |ws, cx| {
                                        ws.editor_menu_submenu = Some(idx);
                                        ws.editor_menu_selected = None;
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                },
                            )
                            .child(label)
                            .child(div().text_color(t.faint).child("›")),
                    );
                }
            }
        }
        let wrap = div()
            .absolute()
            .top(px(menu_y))
            .left(px(menu_x))
            .child(menu);
        self.wrap_scroll(SbKind::EditorMenu, wrap, cx)
            .into_any_element()
    }
}

#[cfg(test)]
mod menu_flatten_tests {
    use super::*;

    #[test]
    fn flatten_skips_separators_and_disabled() {
        let items = vec![
            EditorMenuItem::ClipRow {
                cut: true,
                copy: false,
                paste: true,
            },
            EditorMenuItem::Separator,
            EditorMenuItem::Action {
                label: "Heading".into(),
                action: EditorMenuAction::InsertHeading,
            },
            EditorMenuItem::Submenu {
                label: "Insert".into(),
                items: vec![("Comment".into(), EditorMenuAction::InsertComment)],
            },
        ];
        assert_eq!(
            flatten_editor_items(&items, None),
            vec![
                FlatMenuAction::Editor(EditorMenuAction::Cut),
                FlatMenuAction::Editor(EditorMenuAction::Paste),
                FlatMenuAction::Editor(EditorMenuAction::InsertHeading),
                FlatMenuAction::Submenu(3),
            ]
        );
        // Drilled page: only the submenu's actions.
        assert_eq!(
            flatten_editor_items(&items, Some(3)),
            vec![FlatMenuAction::Editor(EditorMenuAction::InsertComment)]
        );
        assert!(flatten_editor_items(&items, Some(0)).is_empty());
    }

    #[test]
    fn flatten_files_clip_row() {
        let path = PathBuf::from("/d/a.org");
        let items = vec![
            FilesMenuItem::Action {
                label: "Open".into(),
                action: FilesMenuAction::Open,
                enabled: true,
            },
            FilesMenuItem::Action {
                label: "Off".into(),
                action: FilesMenuAction::Trash,
                enabled: false,
            },
            FilesMenuItem::ClipRow {
                paste_dest: PathBuf::from("/d"),
                paste_enabled: false,
                duplicate: true,
            },
        ];
        assert_eq!(
            flatten_files_items(&items, &path),
            vec![
                FlatMenuAction::Files(FilesMenuAction::Open, path.clone()),
                FlatMenuAction::Files(FilesMenuAction::Cut, path.clone()),
                FlatMenuAction::Files(FilesMenuAction::Duplicate, path),
            ]
        );
    }

    #[test]
    fn move_wraps_around() {
        assert_eq!(menu_move_selected(0, -1, 3), 2);
        assert_eq!(menu_move_selected(2, 1, 3), 0);
        assert_eq!(menu_move_selected(1, 1, 3), 2);
        assert_eq!(menu_move_selected(5, 1, 0), 0);
    }

    #[test]
    fn move_from_none_selects_first_or_last() {
        // Menus open with no active row: first Down -> first,
        // first Up -> last; empty menus stay unselected.
        assert_eq!(menu_move_from(None, 1, 3), Some(0));
        assert_eq!(menu_move_from(None, -1, 3), Some(2));
        assert_eq!(menu_move_from(None, 1, 0), None);
        assert_eq!(menu_move_from(Some(0), -1, 3), Some(2));
        assert_eq!(menu_move_from(Some(9), 1, 3), Some(0));
    }
}
