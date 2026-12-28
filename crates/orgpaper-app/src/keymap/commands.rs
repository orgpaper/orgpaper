use super::*;

/// Single command registry entry: id (Emacs name), description, and
/// the key chords that invoke it (from keymap/bindings.rs). This is the
/// single source of truth for command metadata; palette, which-key,
/// keymap and inspector all read from it.
#[derive(Clone, Copy)]
pub(crate) struct CmdEntry {
    pub(crate) cmd: Cmd,
    /// Emacs command name (used by M-x and the palette).
    pub(crate) name: &'static str,
    /// Short human description.
    pub(crate) description: &'static str,
    /// Key chords bound to this command (display only; the keymap trie
    /// owns the actual lookup).
    pub(crate) bindings: &'static [&'static str],
}

/// Canonical command registry. Every user-visible command appears here
/// exactly once. Commands without a keybinding still appear (for the
/// palette and inspector); commands that are profile-dependent list
/// their bindings under the profile that defines them.
pub(crate) const COMMAND_REGISTRY: &[CmdEntry] = &[
    CmdEntry {
        cmd: Cmd::OpenFile,
        name: "find-file",
        description: "Open file",
        bindings: &["C-x C-f"],
    },
    CmdEntry {
        cmd: Cmd::OpenDirectory,
        name: "dired",
        description: "Open directory in Files",
        bindings: &["C-x d"],
    },
    CmdEntry {
        cmd: Cmd::SwitchBuffer,
        name: "switch-to-buffer",
        description: "Switch to buffer",
        bindings: &["C-x b"],
    },
    CmdEntry {
        cmd: Cmd::KillBuffer,
        name: "kill-buffer",
        description: "Kill buffer",
        bindings: &["C-x k"],
    },
    CmdEntry {
        cmd: Cmd::Quit,
        name: "kill-emacs",
        description: "Save buffers and exit",
        bindings: &["C-x C-c"],
    },
    CmdEntry {
        cmd: Cmd::CommandPalette,
        name: "execute-extended-command",
        description: "Execute command by name",
        bindings: &["M-x"],
    },
    CmdEntry {
        cmd: Cmd::CycleTodo,
        name: "org-todo",
        description: "Cycle TODO state",
        bindings: &["C-c C-t"],
    },
    CmdEntry {
        cmd: Cmd::SetTodoState,
        name: "org-todo-set",
        description: "Set TODO state at point",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::SetPriority,
        name: "org-set-priority",
        description: "Set priority at point",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::ClockToggle,
        name: "org-clock-in-out",
        description: "Clock in/out",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::ClockIn,
        name: "org-clock-in",
        description: "Clock in",
        bindings: &["C-c C-x C-i"],
    },
    CmdEntry {
        cmd: Cmd::ClockOut,
        name: "org-clock-out",
        description: "Clock out",
        bindings: &["C-c C-x C-o"],
    },
    CmdEntry {
        cmd: Cmd::ClockInLast,
        name: "org-clock-in-last",
        description: "Clock in to last task",
        bindings: &["C-c C-x C-x"],
    },
    CmdEntry {
        cmd: Cmd::ClockCancel,
        name: "org-clock-cancel",
        description: "Cancel running clock",
        bindings: &["C-c C-x C-q"],
    },
    CmdEntry {
        cmd: Cmd::ClockGoto,
        name: "org-clock-goto",
        description: "Go to clocked task",
        bindings: &["C-c C-x C-j"],
    },
    CmdEntry {
        cmd: Cmd::InspectorScheduled,
        name: "org-schedule",
        description: "Set SCHEDULED date",
        bindings: &["C-c C-s"],
    },
    CmdEntry {
        cmd: Cmd::InspectorDeadline,
        name: "org-deadline",
        description: "Set DEADLINE date",
        bindings: &["C-c C-d"],
    },
    CmdEntry {
        cmd: Cmd::AgendaDispatch,
        name: "org-agenda",
        description: "Open agenda dispatcher",
        bindings: &["C-c a"],
    },
    CmdEntry {
        cmd: Cmd::AgendaQuit,
        name: "org-agenda-quit",
        description: "Quit agenda panel",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaRedo,
        name: "org-agenda-redo",
        description: "Rebuild agenda view",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaTodo,
        name: "org-agenda-todo",
        description: "Change TODO state in agenda",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaClockIn,
        name: "org-agenda-clock-in",
        description: "Clock in on agenda item",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaClockOut,
        name: "org-agenda-clock-out",
        description: "Clock out in agenda",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaClockCancel,
        name: "org-agenda-clock-cancel",
        description: "Cancel running clock",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaSearchForward,
        name: "org-agenda-search-forward",
        description: "Search agenda forward",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaSearchBackward,
        name: "org-agenda-search-backward",
        description: "Search agenda backward",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaLater,
        name: "org-agenda-later",
        description: "Agenda span forward",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaEarlier,
        name: "org-agenda-earlier",
        description: "Agenda span backward",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaGotoToday,
        name: "org-agenda-goto-today",
        description: "Go to today in agenda",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaGotoDate,
        name: "org-agenda-goto-date",
        description: "Go to date in agenda",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaDayView,
        name: "org-agenda-day-view",
        description: "Day view",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaWeekView,
        name: "org-agenda-week-view",
        description: "Week view",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaFortnightView,
        name: "org-agenda-fortnight-view",
        description: "Fortnight view",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaMonthView,
        name: "org-agenda-month-view",
        description: "Month view",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaYearView,
        name: "org-agenda-year-view",
        description: "Year view",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaResetView,
        name: "org-agenda-reset-view",
        description: "Reset agenda view span",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaViewDispatch,
        name: "org-agenda-view-mode-dispatch",
        description: "Call one of the view mode commands",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaFilter,
        name: "org-agenda-filter",
        description: "Filter agenda items",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaFilterByTag,
        name: "org-agenda-filter-by-tag",
        description: "Filter agenda by tag",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaFilterByRegexp,
        name: "org-agenda-filter-by-regexp",
        description: "Filter agenda by regexp",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaFilterByEffort,
        name: "org-agenda-filter-by-effort",
        description: "Filter agenda by effort",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaFilterByCategory,
        name: "org-agenda-filter-by-category",
        description: "Filter agenda by category",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaFilterByTopHeadline,
        name: "org-agenda-filter-by-top-headline",
        description: "Filter agenda by top headline",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaFilterRemoveAll,
        name: "org-agenda-filter-remove-all",
        description: "Remove all agenda filters",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaRefile,
        name: "org-agenda-refile",
        description: "Refile agenda item",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaKill,
        name: "org-agenda-kill",
        description: "Kill agenda item subtree",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaArchive,
        name: "org-agenda-archive",
        description: "Archive agenda item",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaSchedule,
        name: "org-agenda-schedule",
        description: "Schedule agenda item",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaDeadline,
        name: "org-agenda-deadline",
        description: "Set deadline on agenda item",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaDatePrompt,
        name: "org-agenda-date-prompt",
        description: "Change timestamp of agenda item",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaPriorityUp,
        name: "org-agenda-priority-up",
        description: "Raise priority in agenda",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaPriorityDown,
        name: "org-agenda-priority-down",
        description: "Lower priority in agenda",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaSetPriority,
        name: "org-agenda-priority",
        description: "Set priority in agenda",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaSetTags,
        name: "org-agenda-set-tags",
        description: "Set tags in agenda",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaSetEffort,
        name: "org-agenda-set-effort",
        description: "Set effort in agenda",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaAddNote,
        name: "org-agenda-add-note",
        description: "Add note in agenda",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaShowEntry,
        name: "org-agenda-show-and-scroll-up",
        description: "Show agenda entry",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaRecenter,
        name: "org-agenda-recenter",
        description: "Show and recenter agenda entry",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaSaveAll,
        name: "org-save-all-org-buffers",
        description: "Save all Org buffers",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaFollowMode,
        name: "org-agenda-follow-mode",
        description: "Toggle agenda follow mode",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaAppendView,
        name: "org-agenda-append-view",
        description: "Append agenda view",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaDeleteOtherWindows,
        name: "org-agenda-delete-other-windows",
        description: "Delete other windows from agenda",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::AgendaList,
        name: "org-agenda-list",
        description: "Agenda view",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::TodoList,
        name: "org-todo-list",
        description: "Global TODO list",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::TodoListSelect,
        name: "org-todo-list-select",
        description: "TODO list by keyword",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::TagsView,
        name: "org-tags-view",
        description: "Headlines matching tags",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::TagsTodoView,
        name: "org-tags-todo-view",
        description: "TODO headlines matching tags",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::SearchView,
        name: "org-search-view",
        description: "Search entries",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::SearchTodoView,
        name: "org-search-todo-view",
        description: "Search TODO entries",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::StuckProjects,
        name: "org-agenda-list-stuck-projects",
        description: "Stuck projects",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::OrgIdNew,
        name: "org-id-new",
        description: "Create ID for entry",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::OrgIdGetCreate,
        name: "org-id-get-create",
        description: "Create or return entry ID",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::OrgIdCopy,
        name: "org-id-copy",
        description: "Copy entry ID to clipboard",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::OrgIdGoto,
        name: "org-id-goto",
        description: "Go to entry by ID",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::SidebarToggle,
        name: "toggle-sidebar",
        description: "Toggle sidebar",
        bindings: &["C-c s"],
    },
    CmdEntry {
        cmd: Cmd::InspectorToggle,
        name: "toggle-inspector",
        description: "Toggle inspector",
        bindings: &["C-c i"],
    },
    CmdEntry {
        cmd: Cmd::AgendaToggle,
        name: "toggle-agenda",
        description: "Toggle agenda panel",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::SpellToggle,
        name: "toggle-spell",
        description: "Toggle spellcheck for this buffer",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::Save,
        name: "save-buffer",
        description: "Save buffer",
        bindings: &["C-s", "C-x C-s"],
    },
    CmdEntry {
        cmd: Cmd::SaveAs,
        name: "write-file",
        description: "Save to file",
        bindings: &["C-x C-w"],
    },
    CmdEntry {
        cmd: Cmd::Undo,
        name: "undo",
        description: "Undo",
        bindings: &["C-x u", "C-s", "C-/", "C-_"],
    },
    CmdEntry {
        cmd: Cmd::Redo,
        name: "undo-redo",
        description: "Redo",
        bindings: &["C-?"],
    },
    CmdEntry {
        cmd: Cmd::Abort,
        name: "keyboard-quit",
        description: "Cancel / quit",
        bindings: &["C-g"],
    },
    CmdEntry {
        cmd: Cmd::FocusToggle,
        name: "focus-mode",
        description: "Toggle focus mode",
        bindings: &["C-c f"],
    },
    CmdEntry {
        cmd: Cmd::NextBuffer,
        name: "next-buffer",
        description: "Switch to next buffer",
        bindings: &["C-x right"],
    },
    CmdEntry {
        cmd: Cmd::PrevBuffer,
        name: "previous-buffer",
        description: "Switch to previous buffer",
        bindings: &["C-x left"],
    },
    CmdEntry {
        cmd: Cmd::Capture,
        name: "org-capture",
        description: "Capture",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::Refile,
        name: "org-refile",
        description: "Refile entry",
        bindings: &["C-c C-w"],
    },
    CmdEntry {
        cmd: Cmd::Archive,
        name: "org-archive-subtree",
        description: "Archive subtree",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::SelectAll,
        name: "mark-whole-buffer",
        description: "Select whole buffer",
        bindings: &["C-x h"],
    },
    CmdEntry {
        cmd: Cmd::ExchangeMark,
        name: "exchange-point-and-mark",
        description: "Exchange point and mark",
        bindings: &["C-x C-x"],
    },
    CmdEntry {
        cmd: Cmd::DeleteOtherWindows,
        name: "delete-other-windows",
        description: "Enlarge focused window",
        bindings: &["C-x 1"],
    },
    CmdEntry {
        cmd: Cmd::DeleteWindow,
        name: "delete-window",
        description: "Delete focused window",
        bindings: &["C-x 0"],
    },
    CmdEntry {
        cmd: Cmd::OtherWindow,
        name: "other-window",
        description: "Focus other window",
        bindings: &["C-x o", "M-o"],
    },
    CmdEntry {
        cmd: Cmd::PrevWindow,
        name: "previous-window",
        description: "Focus previous window",
        bindings: &["C-x S-o"],
    },
    CmdEntry {
        cmd: Cmd::SplitWindowBelow,
        name: "split-window-below",
        description: "Split window below",
        bindings: &["C-x 2"],
    },
    CmdEntry {
        cmd: Cmd::SplitWindowRight,
        name: "split-window-right",
        description: "Split window right",
        bindings: &["C-x 3"],
    },
    CmdEntry {
        cmd: Cmd::EnlargeWindow,
        name: "enlarge-window",
        description: "Enlarge window height",
        bindings: &["C-x up"],
    },
    CmdEntry {
        cmd: Cmd::ShrinkWindow,
        name: "shrink-window",
        description: "Shrink window height",
        bindings: &["C-x down"],
    },
    CmdEntry {
        cmd: Cmd::EnlargeWindowHorizontally,
        name: "enlarge-window-horizontally",
        description: "Enlarge window width",
        bindings: &["C-x S-^"],
    },
    CmdEntry {
        cmd: Cmd::ShrinkWindowHorizontally,
        name: "shrink-window-horizontally",
        description: "Shrink window width",
        bindings: &["C-x S-{"],
    },
    CmdEntry {
        cmd: Cmd::BalanceWindows,
        name: "balance-windows",
        description: "Balance window sizes",
        bindings: &["C-x S-+"],
    },
    CmdEntry {
        cmd: Cmd::LineNumberMode,
        name: "line-number-mode",
        description: "Toggle line numbers in current window",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::GlobalLineNumberMode,
        name: "global-line-number-mode",
        description: "Toggle line numbers in all windows",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::ShowInitExample,
        name: "org-paper-show-init-example",
        description: "Show example settings (init.org) in a split",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::TableRecalculate,
        name: "org-table-recalculate",
        description: "Recalculate current row",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::CalcCurrentTblfm,
        name: "org-table-calc-current-TBLFM",
        description: "Apply this #+TBLFM line",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::ToggleHeading,
        name: "org-toggle-heading",
        description: "Toggle heading at point",
        bindings: &[],
    },
    CmdEntry {
        cmd: Cmd::OrgCtrlCCtrlC,
        name: "org-ctrl-c-ctrl-c",
        description: "Contextual command at point (with C-u: whole table)",
        bindings: &[],
    },
];

/// Look up a `Cmd` by its Emacs command name (or a legacy palette
/// alias). Returns `None` when the name is unknown.
pub(crate) fn cmd_by_name(name: &str) -> Option<Cmd> {
    COMMAND_REGISTRY
        .iter()
        .find(|e| e.name == name)
        .map(|e| e.cmd)
}

/// Look up the key chords bound to a command (for display purposes).
pub(crate) fn cmd_bindings(cmd: Cmd) -> &'static [&'static str] {
    COMMAND_REGISTRY
        .iter()
        .find(|e| e.cmd == cmd)
        .map(|e| e.bindings)
        .unwrap_or(&[])
}

/// Emacs command name + short description (for M-x and which-key).
pub fn cmd_info(cmd: Cmd) -> (&'static str, &'static str) {
    let entry = COMMAND_REGISTRY
        .iter()
        .find(|e| e.cmd == cmd)
        .expect("every Cmd has a registry entry");
    (entry.name, entry.description)
}
