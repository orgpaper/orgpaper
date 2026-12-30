use super::*;

mod commands;
mod ops;
mod panel;
mod render;
mod search;

/// Map a global `Cmd` (M-x / palette) to the panel command it
/// names, so keys, context menu and M-x share one dispatch.
pub(crate) fn cmd_to_agenda_command(cmd: Cmd) -> Option<AgendaCommand> {
    Some(match cmd {
        Cmd::AgendaQuit => AgendaCommand::Quit,
        Cmd::AgendaRedo => AgendaCommand::Redo,
        Cmd::AgendaTodo => AgendaCommand::Todo,
        Cmd::AgendaClockIn => AgendaCommand::ClockIn,
        Cmd::AgendaClockOut => AgendaCommand::ClockOut,
        Cmd::AgendaClockCancel => AgendaCommand::ClockCancel,
        Cmd::AgendaSearchForward => AgendaCommand::SearchForward,
        Cmd::AgendaSearchBackward => AgendaCommand::SearchBackward,
        Cmd::AgendaLater => AgendaCommand::Later,
        Cmd::AgendaEarlier => AgendaCommand::Earlier,
        Cmd::AgendaGotoToday => AgendaCommand::GotoToday,
        Cmd::AgendaGotoDate => AgendaCommand::GotoDate,
        Cmd::AgendaDayView => AgendaCommand::DayView,
        Cmd::AgendaWeekView => AgendaCommand::WeekView,
        Cmd::AgendaFortnightView => AgendaCommand::FortnightView,
        Cmd::AgendaMonthView => AgendaCommand::MonthView,
        Cmd::AgendaYearView => AgendaCommand::YearView,
        Cmd::AgendaResetView => AgendaCommand::ResetView,
        Cmd::AgendaViewDispatch => AgendaCommand::ViewDispatch,
        Cmd::AgendaFilter => AgendaCommand::Filter,
        Cmd::AgendaFilterByTag => AgendaCommand::FilterByTag,
        Cmd::AgendaFilterByRegexp => AgendaCommand::FilterByRegexp,
        Cmd::AgendaFilterByEffort => AgendaCommand::FilterByEffort,
        Cmd::AgendaFilterByCategory => AgendaCommand::FilterByCategory,
        Cmd::AgendaFilterByTopHeadline => AgendaCommand::FilterByTopHeadline,
        Cmd::AgendaFilterRemoveAll => AgendaCommand::FilterRemoveAll,
        Cmd::AgendaRefile => AgendaCommand::Refile,
        Cmd::AgendaKill => AgendaCommand::Kill,
        Cmd::AgendaArchive => AgendaCommand::ArchiveCmd,
        Cmd::AgendaSchedule => AgendaCommand::Schedule,
        Cmd::AgendaDeadline => AgendaCommand::DeadlineCmd,
        Cmd::AgendaDatePrompt => AgendaCommand::DatePrompt,
        Cmd::AgendaPriorityUp => AgendaCommand::PriorityUp,
        Cmd::AgendaPriorityDown => AgendaCommand::PriorityDown,
        Cmd::AgendaSetPriority => AgendaCommand::SetPriority,
        Cmd::AgendaSetTags => AgendaCommand::SetTags,
        Cmd::AgendaSetEffort => AgendaCommand::SetEffort,
        Cmd::AgendaAddNote => AgendaCommand::AddNote,
        Cmd::AgendaShowEntry => AgendaCommand::ShowEntry,
        Cmd::AgendaRecenter => AgendaCommand::Recenter,
        Cmd::AgendaSaveAll => AgendaCommand::SaveAll,
        Cmd::AgendaFollowMode => AgendaCommand::FollowToggle,
        Cmd::AgendaLogMode => AgendaCommand::ToggleLog,
        Cmd::AgendaClockReportMode => AgendaCommand::ToggleClockReport,
        Cmd::AgendaAppendView => AgendaCommand::AppendView,
        Cmd::AgendaDeleteOtherWindows => AgendaCommand::DeleteOtherWindows,
        _ => return None,
    })
}

/// Built-in agenda views, chosen in the dispatcher (`a`/`t`/`n`
/// there — inside the panel those letters are agenda commands:
/// `t` is `org-agenda-todo`, `n` next-line, `a` archive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgendaTab {
    /// Week agenda (dispatcher `a`).
    Agenda,
    /// Global TODO list (dispatcher `t`).
    Todos,
    /// Week agenda + global TODO list (dispatcher `n`, Emacs's
    /// default custom command).
    Combined,
}

/// Which agenda command the panel currently shows.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AgendaSpecKey {
    Builtin(AgendaTab),
    Custom(String),
    Tags { raw: String, todo_only: bool },
    Search { raw: String, todo_only: bool },
    TodoSelect { keyword: String },
    Stuck { raw: String },
}

/// How one section's hits are produced.
#[derive(Debug, Clone)]
pub(crate) enum AgendaQueryKind {
    Core(Box<AgendaQuery>),
    SearchText { words: String, todo_only: bool },
    Stuck { matcher: AgendaMatcher },
}

/// One section template of the current command (before refresh).
#[derive(Debug, Clone)]
pub(crate) struct QuerySpec {
    kind: AgendaQueryKind,
    title: Option<String>,
    grouped_by_day: bool,
    span: Option<(Date, u32)>,
}

/// One rendered section of the panel.
#[derive(Debug, Clone)]
pub(crate) struct AgendaSection {
    pub(crate) title: Option<String>,
    pub(crate) hits: Vec<AgendaHit>,
    pub(crate) grouped_by_day: bool,
    pub(crate) span: Option<(Date, u32)>,
}

/// Identity of one agenda line for marks and selection restore.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct AgendaMark {
    entry_ref: EntryRef,
    kind: AgendaKind,
    date: Date,
}

impl From<&AgendaHit> for AgendaMark {
    fn from(h: &AgendaHit) -> AgendaMark {
        AgendaMark {
            entry_ref: h.entry_ref.clone(),
            kind: h.kind,
            date: h.date,
        }
    }
}

/// How opening an agenda hit treats focus/panel visibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgendaOpenMode {
    SwitchTo,
    Goto,
    Show,
    ShowRecenter,
}

/// Panel-local pending key prefix (`v` view dispatch, `B` bulk).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgendaPending {
    ViewDispatch,
    BulkAction,
}

/// All agenda panel state. The render path only reads it; every
/// mutation goes through `refresh_agenda_hits` / `exec_agenda_command`.
pub(crate) struct AgendaState {
    pub(crate) open: bool,
    pub(crate) height: f32,
    pub(crate) focused: bool,
    /// Built-in tab mirror (mouse tabs highlight); meaningful only
    /// when `spec_key` is `Builtin`.
    pub(crate) tab: AgendaTab,
    pub(crate) spec_key: AgendaSpecKey,
    /// Sections appended with `A` (`org-agenda` append view).
    pub(crate) extra_specs: Vec<QuerySpec>,
    pub(crate) sections: Vec<AgendaSection>,
    pub(crate) date: Date,
    /// Date the view was opened at (for ==>/<== markers).
    pub(crate) origin: Date,
    pub(crate) shifted: bool,
    pub(crate) span: AgendaSpan,
    /// Agenda log view toggle (`v l` / `v L`): `None` off,
    /// `ClosedClock` shows closed+clocked items, `All` also
    /// logged state changes.
    pub(crate) show_log: Option<LogScope>,
    /// Clock report toggle (`v R`), rendered as a table block
    /// after the sections.
    pub(crate) clock_report_on: bool,
    pub(crate) clock_report_rows: Vec<ClockReportRow>,
    pub(crate) selected: usize,
    pub(crate) matcher: Option<AgendaMatcher>,
    pub(crate) filter_raw: Option<String>,
    pub(crate) category_filter: Option<String>,
    pub(crate) marks: HashSet<AgendaMark>,
    pub(crate) pending: Option<AgendaPending>,
    pub(crate) digit_arg: Option<i64>,
    pub(crate) follow: bool,
    pub(crate) ensure_frames: u8,
    /// While ensuring the selection visible after upward motion,
    /// anchor on the day header above the row (so the header
    /// stays on screen); downward motion anchors on the row
    /// itself, otherwise GPUI's align-bottom would leave the row
    /// just below the viewport.
    pub(crate) ensure_up_anchor: bool,
    /// Date of the last `refresh_stats` (midnight re-query check).
    pub(crate) stats_date: Date,
    /// Shift+arrow session on one entry: (file, entry start, the
    /// timestamp date the session started from). The echo chip
    /// shows the cumulative shift from it, omitted back at zero.
    pub(crate) shift_base: Option<(PathBuf, usize, Date)>,
    /// Incremental search inside the panel (C-s / C-r): active
    /// while typing walks the rows, `search_origin` is the
    /// selection C-g restores, `search_last` repeats on the next
    /// C-s / C-r.
    pub(crate) search_active: bool,
    pub(crate) search_query: String,
    pub(crate) search_backward: bool,
    pub(crate) search_origin: usize,
    pub(crate) search_failed: bool,
    pub(crate) search_last: String,
    pub(crate) search_index: usize,
    pub(crate) search_total: usize,
}

/// Child index to scroll to for the selected row: the row
/// itself, or (after upward motion) its day-header anchor when
/// the row is a day's first.
pub(crate) fn agenda_scroll_target(
    row_child_ix: usize,
    header_ix: Option<usize>,
    up_anchor: bool,
) -> usize {
    if up_anchor {
        header_ix.unwrap_or(row_child_ix)
    } else {
        row_child_ix
    }
}

impl AgendaState {
    pub(crate) fn new(today: Date, span: AgendaSpan) -> AgendaState {
        AgendaState {
            open: false,
            height: 280.0,
            focused: false,
            tab: AgendaTab::Agenda,
            spec_key: AgendaSpecKey::Builtin(AgendaTab::Agenda),
            extra_specs: Vec::new(),
            sections: Vec::new(),
            date: today,
            origin: today,
            shifted: false,
            span,
            show_log: None,
            clock_report_on: false,
            clock_report_rows: Vec::new(),
            selected: 0,
            matcher: None,
            filter_raw: None,
            category_filter: None,
            marks: HashSet::new(),
            pending: None,
            digit_arg: None,
            follow: false,
            ensure_frames: 0,
            ensure_up_anchor: false,
            stats_date: today,
            shift_base: None,
            search_active: false,
            search_query: String::new(),
            search_backward: false,
            search_origin: 0,
            search_failed: false,
            search_last: String::new(),
            search_index: 0,
            search_total: 0,
        }
    }

    pub(crate) fn selectable_count(&self) -> usize {
        self.sections.iter().map(|s| s.hits.len()).sum()
    }

    pub(crate) fn flat_hit(&self, idx: usize) -> Option<AgendaHit> {
        let mut base = 0usize;
        for s in &self.sections {
            if idx < base + s.hits.len() {
                let _ = base;
                return s.hits.get(idx - base).cloned();
            }
            base += s.hits.len();
        }
        None
    }

    pub(crate) fn flat_hits(&self) -> Vec<AgendaHit> {
        self.sections
            .iter()
            .flat_map(|s| s.hits.iter().cloned())
            .collect()
    }

    pub(crate) fn flat_position(&self, mark: &AgendaMark) -> Option<usize> {
        let mut idx = 0usize;
        for s in &self.sections {
            for h in &s.hits {
                if AgendaMark::from(h) == *mark {
                    return Some(idx);
                }
                idx += 1;
            }
        }
        None
    }
}

/// C-u prefix-argument state: `C-u` repeats multiply by 4; digits
/// after an active prefix accumulate a numeric argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrefixArg {
    Universal(u32),
    Numeric(i64),
}

impl PrefixArg {
    /// One more `C-u`: the argument quadruples, saturating instead
    /// of overflowing (a long `C-u C-u …` run, or many digits,
    /// used to panic with a multiply overflow).
    pub(crate) fn times_four(self) -> PrefixArg {
        match self {
            PrefixArg::Universal(n) => PrefixArg::Universal(n.saturating_mul(4)),
            PrefixArg::Numeric(n) => PrefixArg::Numeric(n.saturating_mul(4)),
        }
    }

    /// Append one digit to a numeric argument (an active universal
    /// argument is replaced by the digit, as in Emacs), saturating.
    pub(crate) fn push_digit(self, d: i64) -> PrefixArg {
        match self {
            PrefixArg::Numeric(n) => PrefixArg::Numeric(n.saturating_mul(10).saturating_add(d)),
            PrefixArg::Universal(_) => PrefixArg::Numeric(d),
        }
    }
}

/// A minibuffer prompt in flight for an agenda action; the accept
/// handler branches on this before the generic paths.
pub(crate) enum PendingAgendaPrompt {
    GotoDate,
    FilterText,
    FilterRegexp,
    FilterEffort,
    TagsExpr {
        todo_only: bool,
    },
    SearchWords {
        todo_only: bool,
    },
    StuckExpr,
    TodoNote {
        hit: AgendaHit,
        state: Option<String>,
    },
    Planning {
        slot: orgpaper_service::PlanningSlot,
        hit: AgendaHit,
    },
    Priority {
        hit: AgendaHit,
    },
    Tags {
        hit: AgendaHit,
    },
    Effort {
        hit: AgendaHit,
    },
    DatePrompt {
        hit: AgendaHit,
    },
    AddNote {
        hit: AgendaHit,
    },
    BulkTodo,
    BulkSchedule {
        deadline: bool,
    },
    BulkRefile {
        hits: Vec<AgendaHit>,
    },
    BulkRegexpMark,
    IdGoto,
}

/// Which `org-id-*` command `exec_org_id` is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OrgIdMode {
    /// Legacy palette name `org-id-new`.
    New,
    /// `org-id-get-create`: create if absent, else echo the ID.
    GetCreate,
    /// `org-id-copy`: get-or-create, then copy to the kill ring.
    Copy,
}

/// Bulk-action kinds (`B` prompt second key).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BulkKind {
    Todo,
    Archive,
    Refile,
    Schedule,
    Deadline,
}

/// Panel commands: the single dispatch surface behind the agenda
/// keys, the context menu and M-x (`org-agenda-*` names).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AgendaCommand {
    Motion(i32),
    SwitchTo,
    Goto,
    ShowEntry,
    Recenter,
    Later,
    Earlier,
    GotoToday,
    GotoDate,
    DayView,
    WeekView,
    FortnightView,
    MonthView,
    YearView,
    ResetView,
    ViewDispatch,
    CancelPending,
    Redo,
    Todo,
    ClockIn,
    ClockOut,
    ClockCancel,
    SearchForward,
    SearchBackward,
    Refile,
    Kill,
    ArchiveCmd,
    Schedule,
    DeadlineCmd,
    DatePrompt,
    DateShift(i64),
    PriorityUp,
    PriorityDown,
    SetPriority,
    SetTags,
    SetEffort,
    AddNote,
    BulkMark,
    BulkMarkAll,
    BulkUnmark,
    BulkUnmarkAll,
    BulkMarkRegexp,
    BulkActionPending,
    BulkDo(BulkKind),
    Filter,
    FilterByTag,
    FilterByRegexp,
    FilterByEffort,
    FilterByCategory,
    FilterByTopHeadline,
    FilterRemoveAll,
    SaveAll,
    Quit,
    FollowToggle,
    ToggleLog,
    ToggleLogAll,
    ToggleClockReport,
    AppendView,
    DeleteOtherWindows,
    Digit(i64),
    UniversalArg,
    Undo,
    /// Redo of the shared history's last undone service operation
    /// (distinct from `Redo`, the org-agenda-redo view refresh).
    HistoryRedo,
}

/// Monday of the week containing `d` (ISO weeks start Monday).
fn monday_of(d: Date) -> Date {
    let wd = d.weekday();
    let offset = match wd {
        orgpaper_core::date::Weekday::Mon => 0,
        orgpaper_core::date::Weekday::Tue => 1,
        orgpaper_core::date::Weekday::Wed => 2,
        orgpaper_core::date::Weekday::Thu => 3,
        orgpaper_core::date::Weekday::Fri => 4,
        orgpaper_core::date::Weekday::Sat => 5,
        orgpaper_core::date::Weekday::Sun => 6,
    };
    d.add_days(-offset)
}

/// ISO week number (1-53) of the week containing `d`.
fn iso_week_number(d: Date) -> u32 {
    let dow = match monday_of(d).weekday() {
        _ => 0,
    };
    let _ = dow;
    let monday = monday_of(d);
    let thursday = monday.add_days(3);
    let jan1 = Date::new(thursday.year, 1, 1).unwrap_or(thursday);
    let first_monday = monday_of(jan1);
    ((thursday.to_days() - first_monday.to_days()) / 7 + 1) as u32
}

/// Absolute minutes of a `Now` (the unit clock elapsed uses).
pub(crate) fn now_minutes(now: &orgpaper_core::ops::Now) -> i64 {
    now.date.to_days() * 1440 + now.time.0 as i64 * 60 + now.time.1 as i64
}

/// Running-clock elapsed time as Org writes durations: `H:MM`.
pub(crate) fn format_clock_elapsed(minutes: i64) -> String {
    let m = minutes.max(0);
    format!("{}:{:02}", m / 60, m % 60)
}

#[cfg(test)]
mod agenda_key_tests {
    use super::search::*;
    use super::*;
    use gpui::{Keystroke, Modifiers};

    #[test]
    fn scroll_target_anchors_header_only_moving_up() {
        // Downward: the row itself (aligning its day header to
        // the viewport bottom left the row below the fold).
        assert_eq!(agenda_scroll_target(7, Some(6), false), 7);
        // Upward: keep the day header on screen.
        assert_eq!(agenda_scroll_target(7, Some(6), true), 6);
        // No header anchor: the row either way.
        assert_eq!(agenda_scroll_target(7, None, true), 7);
        assert_eq!(agenda_scroll_target(7, None, false), 7);
    }

    pub(crate) fn ks(key: &str) -> Keystroke {
        Keystroke {
            key: key.to_string(),
            key_char: None,
            modifiers: Modifiers::default(),
        }
    }
    pub(crate) fn shift(key: &str) -> Keystroke {
        // Realistic GPUI shape for a shifted key: lowercase `key`,
        // the produced character in `key_char`.
        let produced: String = key.chars().map(|c| c.to_ascii_uppercase()).collect();
        Keystroke {
            key: key.to_ascii_lowercase(),
            key_char: Some(produced),
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
        }
    }
    pub(crate) fn ctrl(key: &str) -> Keystroke {
        Keystroke {
            key: key.to_string(),
            key_char: None,
            modifiers: Modifiers {
                control: true,
                ..Default::default()
            },
        }
    }
    pub(crate) fn cmd_for(k: &Keystroke) -> Option<AgendaCommand> {
        WorkspaceView::agenda_key_command_for(None, None, false, k)
    }

    #[test]
    pub(crate) fn panel_letters_are_commands_not_tabs() {
        // The Phase-0 invariant: t/n/a are agenda commands now.
        assert_eq!(cmd_for(&ks("t")), Some(AgendaCommand::Todo));
        assert_eq!(cmd_for(&ks("n")), Some(AgendaCommand::Motion(1)));
        assert_eq!(cmd_for(&ks("p")), Some(AgendaCommand::Motion(-1)));
        assert_eq!(cmd_for(&ks("a")), Some(AgendaCommand::ArchiveCmd));
        assert_eq!(cmd_for(&ks("q")), Some(AgendaCommand::Quit));
        assert_eq!(cmd_for(&ks("x")), Some(AgendaCommand::Quit));
        assert_eq!(cmd_for(&ks("escape")), Some(AgendaCommand::CancelPending));
        assert_eq!(cmd_for(&ks("enter")), Some(AgendaCommand::SwitchTo));
        assert_eq!(cmd_for(&ks("tab")), Some(AgendaCommand::Goto));
        assert_eq!(cmd_for(&ks(" ")), Some(AgendaCommand::ShowEntry));
        // GPUI reports the spacebar as "space", never " ".
        assert_eq!(cmd_for(&ks("space")), Some(AgendaCommand::ShowEntry));
    }

    #[test]
    pub(crate) fn motion_clock_spans_and_filters() {
        assert_eq!(cmd_for(&ks("down")), Some(AgendaCommand::Motion(1)));
        assert_eq!(cmd_for(&ctrl("n")), Some(AgendaCommand::Motion(1)));
        assert_eq!(cmd_for(&ctrl("p")), Some(AgendaCommand::Motion(-1)));
        assert_eq!(cmd_for(&shift("I")), Some(AgendaCommand::ClockIn));
        assert_eq!(cmd_for(&shift("O")), Some(AgendaCommand::ClockOut));
        assert_eq!(cmd_for(&shift("X")), Some(AgendaCommand::ClockCancel));
        assert_eq!(cmd_for(&ks("f")), Some(AgendaCommand::Later));
        assert_eq!(cmd_for(&ks("b")), Some(AgendaCommand::Earlier));
        assert_eq!(cmd_for(&ks(".")), Some(AgendaCommand::GotoToday));
        assert_eq!(cmd_for(&ks("j")), Some(AgendaCommand::GotoDate));
        assert_eq!(cmd_for(&ks("r")), Some(AgendaCommand::Redo));
        assert_eq!(cmd_for(&ks("g")), Some(AgendaCommand::Redo));
        assert_eq!(cmd_for(&ks("/")), Some(AgendaCommand::Filter));
        assert_eq!(cmd_for(&ks("\\")), Some(AgendaCommand::FilterByTag));
        assert_eq!(cmd_for(&ks("=")), Some(AgendaCommand::FilterByRegexp));
        assert_eq!(cmd_for(&ks("m")), Some(AgendaCommand::BulkMark));
        assert_eq!(cmd_for(&ks("u")), Some(AgendaCommand::BulkUnmark));
        assert_eq!(cmd_for(&ctrl("w")), Some(AgendaCommand::Refile));
        assert_eq!(cmd_for(&ctrl("k")), Some(AgendaCommand::Kill));
        assert_eq!(cmd_for(&ctrl("u")), Some(AgendaCommand::UniversalArg));
        assert_eq!(cmd_for(&ctrl("_")), Some(AgendaCommand::Undo));
        assert_eq!(cmd_for(&ctrl("?")), Some(AgendaCommand::HistoryRedo));
        // C-s / C-r are incremental search in the panel, not
        // schedule (C-c C-s stays the global-trie schedule).
        assert_eq!(cmd_for(&ctrl("s")), Some(AgendaCommand::SearchForward));
        assert_eq!(cmd_for(&ctrl("r")), Some(AgendaCommand::SearchBackward));
        // Shifted commands arrive as lowercase key + key_char.
        assert_eq!(cmd_for(&shift("L")), Some(AgendaCommand::Recenter));
        assert_eq!(cmd_for(&shift("B")), Some(AgendaCommand::BulkActionPending));
        assert_eq!(cmd_for(&shift("U")), Some(AgendaCommand::BulkUnmarkAll));
        assert_eq!(cmd_for(&ks("_")), Some(AgendaCommand::FilterByEffort));
        assert_eq!(cmd_for(&shift("left")), Some(AgendaCommand::DateShift(-1)));
        assert_eq!(cmd_for(&shift("right")), Some(AgendaCommand::DateShift(1)));
        assert_eq!(cmd_for(&shift("up")), Some(AgendaCommand::PriorityUp));
        assert_eq!(cmd_for(&shift("down")), Some(AgendaCommand::PriorityDown));
        // macOS shape for Shift+-: unshifted key, "_" in key_char.
        let mac_underscore = Keystroke {
            key: "-".to_string(),
            key_char: Some("_".to_string()),
            modifiers: Modifiers {
                shift: true,
                ..Default::default()
            },
        };
        assert_eq!(
            cmd_for(&mac_underscore),
            Some(AgendaCommand::FilterByEffort)
        );
    }

    #[test]
    pub(crate) fn clock_elapsed_formats_duration() {
        assert_eq!(format_clock_elapsed(0), "0:00");
        assert_eq!(format_clock_elapsed(5), "0:05");
        assert_eq!(format_clock_elapsed(65), "1:05");
        assert_eq!(format_clock_elapsed(9 * 60 + 30), "9:30");
        assert_eq!(format_clock_elapsed(26 * 60), "26:00");
        // A clock stamped in the future clamps to zero.
        assert_eq!(format_clock_elapsed(-42), "0:00");
    }

    #[test]
    pub(crate) fn agenda_search_find_wraps_and_repeats() {
        let texts: Vec<String> = ["Alpha task", "Beta item", "alpha again", "Gamma"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let m = agenda_search_matches(&texts, "ALPHA");
        assert_eq!(m, vec![0, 2]);
        // Forward from origin 1 lands on 2; repeat steps past it
        // and wraps to 0.
        assert_eq!(agenda_search_find(&m, false, false, 1, 1), Some(2));
        assert_eq!(agenda_search_find(&m, false, true, 2, 0), Some(0));
        // Backward from origin 1 lands on 0; repeat wraps to 2.
        assert_eq!(agenda_search_find(&m, true, false, 1, 1), Some(0));
        assert_eq!(agenda_search_find(&m, true, true, 0, 0), Some(2));
        assert_eq!(agenda_search_find(&[], false, false, 0, 0), None);
        assert!(agenda_search_matches(&texts, "").is_empty());
    }

    #[test]
    pub(crate) fn pending_prefixes_and_fallthrough() {
        let v = Some(AgendaPending::ViewDispatch);
        assert_eq!(
            WorkspaceView::agenda_key_command_for(v, None, false, &ks("m")),
            Some(AgendaCommand::MonthView)
        );
        assert_eq!(
            WorkspaceView::agenda_key_command_for(v, None, false, &ks("space")),
            Some(AgendaCommand::ResetView)
        );
        let b = Some(AgendaPending::BulkAction);
        assert_eq!(
            WorkspaceView::agenda_key_command_for(b, None, false, &ks("t")),
            Some(AgendaCommand::BulkDo(BulkKind::Todo))
        );
        // Global sequences fall through: C-c a (dispatcher), M-x.
        assert_eq!(cmd_for(&ctrl("a")), None);
        let altx = Keystroke {
            key: "x".to_string(),
            key_char: None,
            modifiers: Modifiers {
                alt: true,
                ..Default::default()
            },
        };
        assert_eq!(cmd_for(&altx), None);
        // Digits accumulate after C-u / first digit.
        assert_eq!(
            WorkspaceView::agenda_key_command_for(None, None, true, &ks("3")),
            Some(AgendaCommand::Digit(3))
        );
        assert_eq!(
            WorkspaceView::agenda_key_command_for(None, Some(3), false, &ks("0")),
            Some(AgendaCommand::Digit(0))
        );
    }

    #[test]
    fn prefix_arg_saturates_instead_of_overflowing() {
        // Regression (crash-2026-12-25_19-46-23.log): many digits
        // or many C-u repeats multiplied past i64/u32 and panicked.
        let mut arg = PrefixArg::Universal(4);
        for _ in 0..40 {
            arg = arg.times_four();
        }
        assert_eq!(arg, PrefixArg::Universal(u32::MAX));
        let mut arg = PrefixArg::Numeric(4);
        for _ in 0..30 {
            arg = arg.push_digit(9);
        }
        assert_eq!(arg, PrefixArg::Numeric(i64::MAX));
        // Digit after a universal argument starts the numeric one.
        assert_eq!(
            PrefixArg::Universal(16).push_digit(3),
            PrefixArg::Numeric(3)
        );
        assert_eq!(
            PrefixArg::Numeric(i64::MAX).times_four(),
            PrefixArg::Numeric(i64::MAX)
        );
    }
}
