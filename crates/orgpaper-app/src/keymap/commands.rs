use super::*;

/// Single command registry entry: id (Emacs name) and description.
/// This is the single source of truth for command metadata; palette,
/// which-key and inspector all read from it. Key chords are *not*
/// listed here: the live keymap trie owns the actual lookup and
/// already knows the profile and the user's `[[keybinding]]` entries,
/// so a static table would only drift away from it.
#[derive(Clone, Copy)]
pub(crate) struct CmdEntry {
    pub(crate) cmd: Cmd,
    /// Emacs command name (used by M-x and the palette).
    pub(crate) name: &'static str,
    /// Short human description.
    pub(crate) description: &'static str,
}

/// Canonical command registry. Every user-visible command appears
/// here exactly once. Commands without a keybinding still appear
/// (for the palette and inspector).
pub(crate) const COMMAND_REGISTRY: &[CmdEntry] = &[
    CmdEntry {
        cmd: Cmd::OpenFile,
        name: "find-file",
        description: "Open file",
    },
    CmdEntry {
        cmd: Cmd::OpenDirectory,
        name: "dired",
        description: "Open directory in Files",
    },
    CmdEntry {
        cmd: Cmd::SwitchBuffer,
        name: "switch-to-buffer",
        description: "Switch to buffer",
    },
    CmdEntry {
        cmd: Cmd::KillBuffer,
        name: "kill-buffer",
        description: "Kill buffer",
    },
    CmdEntry {
        cmd: Cmd::Quit,
        name: "kill-emacs",
        description: "Save buffers and exit",
    },
    CmdEntry {
        cmd: Cmd::CommandPalette,
        name: "execute-extended-command",
        description: "Execute command by name",
    },
    CmdEntry {
        cmd: Cmd::CycleTodo,
        name: "org-todo",
        description: "Cycle TODO state",
    },
    CmdEntry {
        cmd: Cmd::SetTodoState,
        name: "org-todo-set",
        description: "Set TODO state at point",
    },
    CmdEntry {
        cmd: Cmd::SetPriority,
        name: "org-set-priority",
        description: "Set priority at point",
    },
    CmdEntry {
        cmd: Cmd::ClockToggle,
        name: "org-clock-in-out",
        description: "Clock in/out",
    },
    CmdEntry {
        cmd: Cmd::ClockIn,
        name: "org-clock-in",
        description: "Clock in",
    },
    CmdEntry {
        cmd: Cmd::ClockOut,
        name: "org-clock-out",
        description: "Clock out",
    },
    CmdEntry {
        cmd: Cmd::ClockInLast,
        name: "org-clock-in-last",
        description: "Clock in to last task",
    },
    CmdEntry {
        cmd: Cmd::ClockCancel,
        name: "org-clock-cancel",
        description: "Cancel running clock",
    },
    CmdEntry {
        cmd: Cmd::ClockGoto,
        name: "org-clock-goto",
        description: "Go to clocked task",
    },
    CmdEntry {
        cmd: Cmd::InspectorScheduled,
        name: "org-schedule",
        description: "Set SCHEDULED date",
    },
    CmdEntry {
        cmd: Cmd::InspectorDeadline,
        name: "org-deadline",
        description: "Set DEADLINE date",
    },
    CmdEntry {
        cmd: Cmd::AgendaDispatch,
        name: "org-agenda",
        description: "Open agenda dispatcher",
    },
    CmdEntry {
        cmd: Cmd::AgendaQuit,
        name: "org-agenda-quit",
        description: "Quit agenda panel",
    },
    CmdEntry {
        cmd: Cmd::AgendaRedo,
        name: "org-agenda-redo",
        description: "Rebuild agenda view",
    },
    CmdEntry {
        cmd: Cmd::AgendaTodo,
        name: "org-agenda-todo",
        description: "Change TODO state in agenda",
    },
    CmdEntry {
        cmd: Cmd::AgendaClockIn,
        name: "org-agenda-clock-in",
        description: "Clock in on agenda item",
    },
    CmdEntry {
        cmd: Cmd::AgendaClockOut,
        name: "org-agenda-clock-out",
        description: "Clock out in agenda",
    },
    CmdEntry {
        cmd: Cmd::AgendaClockCancel,
        name: "org-agenda-clock-cancel",
        description: "Cancel running clock",
    },
    CmdEntry {
        cmd: Cmd::AgendaSearchForward,
        name: "org-agenda-search-forward",
        description: "Search agenda forward",
    },
    CmdEntry {
        cmd: Cmd::AgendaSearchBackward,
        name: "org-agenda-search-backward",
        description: "Search agenda backward",
    },
    CmdEntry {
        cmd: Cmd::AgendaLater,
        name: "org-agenda-later",
        description: "Agenda span forward",
    },
    CmdEntry {
        cmd: Cmd::AgendaEarlier,
        name: "org-agenda-earlier",
        description: "Agenda span backward",
    },
    CmdEntry {
        cmd: Cmd::AgendaGotoToday,
        name: "org-agenda-goto-today",
        description: "Go to today in agenda",
    },
    CmdEntry {
        cmd: Cmd::AgendaGotoDate,
        name: "org-agenda-goto-date",
        description: "Go to date in agenda",
    },
    CmdEntry {
        cmd: Cmd::AgendaDayView,
        name: "org-agenda-day-view",
        description: "Day view",
    },
    CmdEntry {
        cmd: Cmd::AgendaWeekView,
        name: "org-agenda-week-view",
        description: "Week view",
    },
    CmdEntry {
        cmd: Cmd::AgendaFortnightView,
        name: "org-agenda-fortnight-view",
        description: "Fortnight view",
    },
    CmdEntry {
        cmd: Cmd::AgendaMonthView,
        name: "org-agenda-month-view",
        description: "Month view",
    },
    CmdEntry {
        cmd: Cmd::AgendaYearView,
        name: "org-agenda-year-view",
        description: "Year view",
    },
    CmdEntry {
        cmd: Cmd::AgendaResetView,
        name: "org-agenda-reset-view",
        description: "Reset agenda view span",
    },
    CmdEntry {
        cmd: Cmd::AgendaViewDispatch,
        name: "org-agenda-view-mode-dispatch",
        description: "Call one of the view mode commands",
    },
    CmdEntry {
        cmd: Cmd::AgendaFilter,
        name: "org-agenda-filter",
        description: "Filter agenda items",
    },
    CmdEntry {
        cmd: Cmd::AgendaFilterByTag,
        name: "org-agenda-filter-by-tag",
        description: "Filter agenda by tag",
    },
    CmdEntry {
        cmd: Cmd::AgendaFilterByRegexp,
        name: "org-agenda-filter-by-regexp",
        description: "Filter agenda by regexp",
    },
    CmdEntry {
        cmd: Cmd::AgendaFilterByEffort,
        name: "org-agenda-filter-by-effort",
        description: "Filter agenda by effort",
    },
    CmdEntry {
        cmd: Cmd::AgendaFilterByCategory,
        name: "org-agenda-filter-by-category",
        description: "Filter agenda by category",
    },
    CmdEntry {
        cmd: Cmd::AgendaFilterByTopHeadline,
        name: "org-agenda-filter-by-top-headline",
        description: "Filter agenda by top headline",
    },
    CmdEntry {
        cmd: Cmd::AgendaFilterRemoveAll,
        name: "org-agenda-filter-remove-all",
        description: "Remove all agenda filters",
    },
    CmdEntry {
        cmd: Cmd::AgendaRefile,
        name: "org-agenda-refile",
        description: "Refile agenda item",
    },
    CmdEntry {
        cmd: Cmd::AgendaKill,
        name: "org-agenda-kill",
        description: "Kill agenda item subtree",
    },
    CmdEntry {
        cmd: Cmd::AgendaArchive,
        name: "org-agenda-archive",
        description: "Archive agenda item",
    },
    CmdEntry {
        cmd: Cmd::AgendaSchedule,
        name: "org-agenda-schedule",
        description: "Schedule agenda item",
    },
    CmdEntry {
        cmd: Cmd::AgendaDeadline,
        name: "org-agenda-deadline",
        description: "Set deadline on agenda item",
    },
    CmdEntry {
        cmd: Cmd::AgendaDatePrompt,
        name: "org-agenda-date-prompt",
        description: "Change timestamp of agenda item",
    },
    CmdEntry {
        cmd: Cmd::AgendaPriorityUp,
        name: "org-agenda-priority-up",
        description: "Raise priority in agenda",
    },
    CmdEntry {
        cmd: Cmd::AgendaPriorityDown,
        name: "org-agenda-priority-down",
        description: "Lower priority in agenda",
    },
    CmdEntry {
        cmd: Cmd::AgendaSetPriority,
        name: "org-agenda-priority",
        description: "Set priority in agenda",
    },
    CmdEntry {
        cmd: Cmd::AgendaSetTags,
        name: "org-agenda-set-tags",
        description: "Set tags in agenda",
    },
    CmdEntry {
        cmd: Cmd::AgendaSetEffort,
        name: "org-agenda-set-effort",
        description: "Set effort in agenda",
    },
    CmdEntry {
        cmd: Cmd::OrgSetEffort,
        name: "org-set-effort",
        description: "Set effort estimate at point",
    },
    CmdEntry {
        cmd: Cmd::AgendaAddNote,
        name: "org-agenda-add-note",
        description: "Add note in agenda",
    },
    CmdEntry {
        cmd: Cmd::AgendaShowEntry,
        name: "org-agenda-show-and-scroll-up",
        description: "Show agenda entry",
    },
    CmdEntry {
        cmd: Cmd::AgendaRecenter,
        name: "org-agenda-recenter",
        description: "Show and recenter agenda entry",
    },
    CmdEntry {
        cmd: Cmd::AgendaSaveAll,
        name: "org-save-all-org-buffers",
        description: "Save all Org buffers",
    },
    CmdEntry {
        cmd: Cmd::AgendaFollowMode,
        name: "org-agenda-follow-mode",
        description: "Toggle agenda follow mode",
    },
    CmdEntry {
        cmd: Cmd::AgendaLogMode,
        name: "org-agenda-log-mode",
        description: "Toggle agenda log mode",
    },
    CmdEntry {
        cmd: Cmd::AgendaClockReportMode,
        name: "org-agenda-clockreport-mode",
        description: "Toggle agenda clock report",
    },
    CmdEntry {
        cmd: Cmd::AgendaAppendView,
        name: "org-agenda-append-view",
        description: "Append agenda view",
    },
    CmdEntry {
        cmd: Cmd::AgendaDeleteOtherWindows,
        name: "org-agenda-delete-other-windows",
        description: "Delete other windows from agenda",
    },
    CmdEntry {
        cmd: Cmd::AgendaList,
        name: "org-agenda-list",
        description: "Agenda view",
    },
    CmdEntry {
        cmd: Cmd::TodoList,
        name: "org-todo-list",
        description: "Global TODO list",
    },
    CmdEntry {
        cmd: Cmd::TodoListSelect,
        name: "org-todo-list-select",
        description: "TODO list by keyword",
    },
    CmdEntry {
        cmd: Cmd::TagsView,
        name: "org-tags-view",
        description: "Headlines matching tags",
    },
    CmdEntry {
        cmd: Cmd::TagsTodoView,
        name: "org-tags-todo-view",
        description: "TODO headlines matching tags",
    },
    CmdEntry {
        cmd: Cmd::SearchView,
        name: "org-search-view",
        description: "Search entries",
    },
    CmdEntry {
        cmd: Cmd::SearchTodoView,
        name: "org-search-todo-view",
        description: "Search TODO entries",
    },
    CmdEntry {
        cmd: Cmd::StuckProjects,
        name: "org-agenda-list-stuck-projects",
        description: "Stuck projects",
    },
    CmdEntry {
        cmd: Cmd::OrgIdNew,
        name: "org-id-new",
        description: "Create ID for entry",
    },
    CmdEntry {
        cmd: Cmd::OrgIdGetCreate,
        name: "org-id-get-create",
        description: "Create or return entry ID",
    },
    CmdEntry {
        cmd: Cmd::OrgIdCopy,
        name: "org-id-copy",
        description: "Copy entry ID to clipboard",
    },
    CmdEntry {
        cmd: Cmd::OrgIdGoto,
        name: "org-id-goto",
        description: "Go to entry by ID",
    },
    CmdEntry {
        cmd: Cmd::SidebarToggle,
        name: "toggle-sidebar",
        description: "Toggle sidebar",
    },
    CmdEntry {
        cmd: Cmd::InspectorToggle,
        name: "toggle-inspector",
        description: "Toggle inspector",
    },
    CmdEntry {
        cmd: Cmd::AgendaToggle,
        name: "toggle-agenda",
        description: "Toggle agenda panel",
    },
    CmdEntry {
        cmd: Cmd::SpellToggle,
        name: "toggle-spell",
        description: "Toggle spellcheck for this buffer",
    },
    CmdEntry {
        cmd: Cmd::Save,
        name: "save-buffer",
        description: "Save buffer",
    },
    CmdEntry {
        cmd: Cmd::SaveAs,
        name: "write-file",
        description: "Save to file",
    },
    CmdEntry {
        cmd: Cmd::Undo,
        name: "undo",
        description: "Undo",
    },
    CmdEntry {
        cmd: Cmd::Redo,
        name: "undo-redo",
        description: "Redo",
    },
    CmdEntry {
        cmd: Cmd::Abort,
        name: "keyboard-quit",
        description: "Cancel / quit",
    },
    CmdEntry {
        cmd: Cmd::FocusToggle,
        name: "focus-mode",
        description: "Toggle focus mode",
    },
    CmdEntry {
        cmd: Cmd::NextBuffer,
        name: "next-buffer",
        description: "Switch to next buffer",
    },
    CmdEntry {
        cmd: Cmd::PrevBuffer,
        name: "previous-buffer",
        description: "Switch to previous buffer",
    },
    CmdEntry {
        cmd: Cmd::Capture,
        name: "org-capture",
        description: "Capture",
    },
    CmdEntry {
        cmd: Cmd::Refile,
        name: "org-refile",
        description: "Refile entry",
    },
    CmdEntry {
        cmd: Cmd::Archive,
        name: "org-archive-subtree",
        description: "Archive subtree",
    },
    CmdEntry {
        cmd: Cmd::SelectAll,
        name: "mark-whole-buffer",
        description: "Select whole buffer",
    },
    CmdEntry {
        cmd: Cmd::ExchangeMark,
        name: "exchange-point-and-mark",
        description: "Exchange point and mark",
    },
    CmdEntry {
        cmd: Cmd::DeleteOtherWindows,
        name: "delete-other-windows",
        description: "Enlarge focused window",
    },
    CmdEntry {
        cmd: Cmd::DeleteWindow,
        name: "delete-window",
        description: "Delete focused window",
    },
    CmdEntry {
        cmd: Cmd::OtherWindow,
        name: "other-window",
        description: "Focus other window",
    },
    CmdEntry {
        cmd: Cmd::PrevWindow,
        name: "previous-window",
        description: "Focus previous window",
    },
    CmdEntry {
        cmd: Cmd::SplitWindowBelow,
        name: "split-window-below",
        description: "Split window below",
    },
    CmdEntry {
        cmd: Cmd::SplitWindowRight,
        name: "split-window-right",
        description: "Split window right",
    },
    CmdEntry {
        cmd: Cmd::EnlargeWindow,
        name: "enlarge-window",
        description: "Enlarge window height",
    },
    CmdEntry {
        cmd: Cmd::ShrinkWindow,
        name: "shrink-window",
        description: "Shrink window height",
    },
    CmdEntry {
        cmd: Cmd::EnlargeWindowHorizontally,
        name: "enlarge-window-horizontally",
        description: "Enlarge window width",
    },
    CmdEntry {
        cmd: Cmd::ShrinkWindowHorizontally,
        name: "shrink-window-horizontally",
        description: "Shrink window width",
    },
    CmdEntry {
        cmd: Cmd::BalanceWindows,
        name: "balance-windows",
        description: "Balance window sizes",
    },
    CmdEntry {
        cmd: Cmd::LineNumberMode,
        name: "line-number-mode",
        description: "Toggle line numbers in current window",
    },
    CmdEntry {
        cmd: Cmd::GlobalLineNumberMode,
        name: "global-line-number-mode",
        description: "Toggle line numbers in all windows",
    },
    CmdEntry {
        cmd: Cmd::TableRecalculate,
        name: "org-table-recalculate",
        description: "Recalculate current row",
    },
    CmdEntry {
        cmd: Cmd::CalcCurrentTblfm,
        name: "org-table-calc-current-TBLFM",
        description: "Apply this #+TBLFM line",
    },
    CmdEntry {
        cmd: Cmd::TableIterate,
        name: "org-table-iterate",
        description: "Recalculate table until stable",
    },
    CmdEntry {
        cmd: Cmd::ToggleHeading,
        name: "org-toggle-heading",
        description: "Toggle heading at point",
    },
    CmdEntry {
        cmd: Cmd::OrgCtrlCCtrlC,
        name: "org-ctrl-c-ctrl-c",
        description: "Contextual command at point (with C-u: whole table)",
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

/// Emacs command name + short description (for M-x and which-key).
pub fn cmd_info(cmd: Cmd) -> (&'static str, &'static str) {
    let entry = COMMAND_REGISTRY
        .iter()
        .find(|e| e.cmd == cmd)
        .expect("every Cmd has a registry entry");
    (entry.name, entry.description)
}
