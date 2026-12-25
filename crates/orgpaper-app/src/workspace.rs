//! Workspace shell: panes, sidebar, inspector, agenda panel, modeline,
//! minibuffer wiring, the Emacs keystroke interceptor and command routing.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyView, App, AppContext, AsyncApp, Context, DragMoveEvent, Entity, ExternalPaths, Focusable,
    FontWeight, InteractiveElement, IntoElement, KeyBinding, KeystrokeEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render,
    ScrollHandle, StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, actions,
    div, px, size,
};
use orgpaper_core::agenda::AgendaKind;
use orgpaper_core::agenda::AgendaView;
use orgpaper_core::capture::{CaptureCtx, CaptureLink, PromptKind, PromptRequest};
use orgpaper_core::config::{AgendaSpan, CoreConfig};
use orgpaper_core::date::Date;
use orgpaper_core::link::SearchOption;
use orgpaper_core::matcher::AgendaMatcher;
use orgpaper_core::model::{EntryRef, Priority, TimestampData};
use orgpaper_core::spell::{LanguageId, LanguageSource, ResolvedLanguages, resolve_requested};
use orgpaper_service::SpellSaveLanguages;
use orgpaper_service::service::{AgendaHit, AgendaQuery, FileEntry, ServiceEvent};
use orgpaper_service::{AppConfig, OrgService, ThemeChoice};

use crate::buffer::Buffer;
use crate::datefmt::{DateInput, DateLocale, parse_date_input, timestamp_chip, weekday_abbr};
use crate::editor::{EditorView, TableContext};
use crate::keymap::{
    Chord, Cmd, KeyOutcome, Keymap, KeymapProfile, chord_display_for, normalize_for,
};
use crate::minibuffer::{Candidate, MiniMode, MinibufferView, Payload};
use crate::scrollbar::ScrollbarVis;
use crate::theme::{Theme, space};

actions!(workspace_app, [QuitApp]);

/// Which overlay-scrollbar surface of the workspace a thumb/drag targets.
/// Sidebar/inspector deliberately have no thumb.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SbKind {
    Agenda,
    EditorMenu,
}

impl SbKind {
    fn idx(self) -> usize {
        match self {
            SbKind::Agenda => 0,
            SbKind::EditorMenu => 1,
        }
    }
}

fn make_keymap(service: &OrgService) -> Keymap {
    let cfg = service.config();
    // Opt-in keys only: an unset sidebar/inspector/agenda key means
    // no keybinding (modeline buttons and the palette still work).
    Keymap::new_for_profile(
        KeymapProfile::from_config(&cfg.keymap_profile),
        cfg.agenda_key
            .as_deref()
            .and_then(crate::keymap::parse_key_seq),
        cfg.sidebar_key
            .as_deref()
            .and_then(crate::keymap::parse_key_seq),
        cfg.inspector_key
            .as_deref()
            .and_then(crate::keymap::parse_key_seq),
    )
}

/// Contextual C-c sequences for which-key, by caret context, each
/// paired with the command it will actually run here: `C-c *` is
/// `org-toggle-heading` on a plain line, `org-table-recalculate`
/// in a table, and `org-table-calc-current-TBLFM` on a formula
/// line; `C-c C-c` is listed only on a formula line (the one
/// context where it does something — in a table its branch is
/// unimplemented, and elsewhere it can only report that it can
/// do nothing useful), running the same apply-the-line command.
fn contextual_c_c_completions(ctx: Option<TableContext>) -> Vec<(Vec<Chord>, Cmd)> {
    let star = Chord {
        ctrl: false,
        alt: false,
        cmd: false,
        shift: true,
        key: "*".into(),
    };
    match ctx {
        Some(TableContext::FormulaLine { .. }) => vec![
            (vec![Chord::ctrl("c"), star], Cmd::CalcCurrentTblfm),
            (
                vec![Chord::ctrl("c"), Chord::ctrl("c")],
                Cmd::CalcCurrentTblfm,
            ),
        ],
        Some(_) => vec![(vec![Chord::ctrl("c"), star], Cmd::TableRecalculate)],
        None => vec![(vec![Chord::ctrl("c"), star], Cmd::ToggleHeading)],
    }
}

/// Commands that always appear in the command palette even when
/// they have no keybinding (the line-number toggles never do; the
/// agenda/sidebar/inspector toggles only when explicitly configured
/// — in that case they already appear from the bindings list, with
/// their keys, and are filtered out here by `seen`). Archive has no
/// chord in either profile, so it comes from here. In the system
/// profile the Emacs-only chords (schedule/deadline/clock/refile,
/// mark exchange, window resizing, ...) are unbound, so they are
/// listed here too and drop out via `seen` whenever they are bound.
/// Key that toggles the explanation panel in confirm prompts:
/// `C-h` in the Emacs profile, `?` in the system profile.
fn confirm_help_key(profile: KeymapProfile) -> &'static str {
    if profile.is_emacs() { "C-h" } else { "?" }
}

/// Map a global `Cmd` (M-x / palette) to the panel command it
/// names, so keys, context menu and M-x share one dispatch.
fn cmd_to_agenda_command(cmd: Cmd) -> Option<AgendaCommand> {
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
        Cmd::AgendaAppendView => AgendaCommand::AppendView,
        Cmd::AgendaDeleteOtherWindows => AgendaCommand::DeleteOtherWindows,
        _ => return None,
    })
}

fn palette_always_commands(seen: &[Cmd], profile: KeymapProfile) -> Vec<Cmd> {
    let mut always = vec![
        Cmd::LineNumberMode,
        Cmd::GlobalLineNumberMode,
        Cmd::AgendaDispatch,
        Cmd::AgendaQuit,
        Cmd::AgendaRedo,
        Cmd::AgendaTodo,
        Cmd::AgendaClockIn,
        Cmd::AgendaClockOut,
        Cmd::AgendaClockCancel,
        Cmd::AgendaSearchForward,
        Cmd::AgendaSearchBackward,
        Cmd::AgendaLater,
        Cmd::AgendaEarlier,
        Cmd::AgendaGotoToday,
        Cmd::AgendaGotoDate,
        Cmd::AgendaDayView,
        Cmd::AgendaWeekView,
        Cmd::AgendaFortnightView,
        Cmd::AgendaMonthView,
        Cmd::AgendaYearView,
        Cmd::AgendaResetView,
        Cmd::AgendaViewDispatch,
        Cmd::AgendaFilter,
        Cmd::AgendaFilterByTag,
        Cmd::AgendaFilterByRegexp,
        Cmd::AgendaFilterByEffort,
        Cmd::AgendaFilterByCategory,
        Cmd::AgendaFilterByTopHeadline,
        Cmd::AgendaFilterRemoveAll,
        Cmd::AgendaRefile,
        Cmd::AgendaKill,
        Cmd::AgendaArchive,
        Cmd::AgendaSchedule,
        Cmd::AgendaDeadline,
        Cmd::AgendaDatePrompt,
        Cmd::AgendaPriorityUp,
        Cmd::AgendaPriorityDown,
        Cmd::AgendaSetPriority,
        Cmd::AgendaSetTags,
        Cmd::AgendaSetEffort,
        Cmd::AgendaAddNote,
        Cmd::AgendaShowEntry,
        Cmd::AgendaRecenter,
        Cmd::AgendaSaveAll,
        Cmd::AgendaFollowMode,
        Cmd::AgendaAppendView,
        Cmd::AgendaDeleteOtherWindows,
        Cmd::AgendaList,
        Cmd::TodoList,
        Cmd::TodoListSelect,
        Cmd::TagsView,
        Cmd::TagsTodoView,
        Cmd::SearchView,
        Cmd::SearchTodoView,
        Cmd::StuckProjects,
        Cmd::OrgIdNew,
        Cmd::OrgIdGetCreate,
        Cmd::OrgIdCopy,
        Cmd::OrgIdGoto,
        Cmd::SidebarToggle,
        Cmd::InspectorToggle,
        Cmd::Archive,
    ];
    if profile.is_system() {
        always.extend([
            Cmd::CycleTodo,
            Cmd::InspectorScheduled,
            Cmd::InspectorDeadline,
            Cmd::ClockToggle,
            Cmd::Refile,
            Cmd::KillBuffer,
            Cmd::ExchangeMark,
            Cmd::DeleteOtherWindows,
            Cmd::EnlargeWindow,
            Cmd::ShrinkWindow,
            Cmd::EnlargeWindowHorizontally,
            Cmd::ShrinkWindowHorizontally,
            Cmd::BalanceWindows,
            Cmd::Abort,
            Cmd::FocusToggle,
        ]);
    }
    always.into_iter().filter(|c| !seen.contains(c)).collect()
}

#[cfg(test)]
mod contextual_completions_tests {
    use super::*;

    fn second_displays(comps: &[(Vec<Chord>, Cmd)]) -> Vec<String> {
        comps
            .iter()
            .map(|(seq, _)| crate::keymap::chord_display(&seq[1]))
            .collect()
    }

    #[test]
    fn contextual_c_c_by_context() {
        // Plain line: only `*`, running org-toggle-heading.
        let plain = contextual_c_c_completions(None);
        assert_eq!(second_displays(&plain), ["*"]);
        assert!(matches!(plain[0].1, Cmd::ToggleHeading));
        assert_eq!(crate::keymap::cmd_info(plain[0].1).0, "org-toggle-heading");
        // Inside a table: only `*`, running org-table-recalculate;
        // C-c C-c there is the unimplemented branch, so it is not
        // advertised.
        let cell = contextual_c_c_completions(Some(TableContext::Cell {
            table_start: 0,
            addr_row: 2,
            col: 1,
        }));
        assert_eq!(second_displays(&cell), ["*"]);
        assert!(matches!(cell[0].1, Cmd::TableRecalculate));
        assert_eq!(
            crate::keymap::cmd_info(cell[0].1).0,
            "org-table-recalculate"
        );
        // On a formula line: both `*` and `C-c`, each running
        // org-table-calc-current-TBLFM.
        let formula = contextual_c_c_completions(Some(TableContext::FormulaLine {
            table_start: 0,
            line_start: 10,
        }));
        assert_eq!(second_displays(&formula), ["*", "C-c"]);
        assert!(
            formula
                .iter()
                .all(|(_, c)| matches!(c, Cmd::CalcCurrentTblfm))
        );
        assert_eq!(
            crate::keymap::cmd_info(formula[0].1).0,
            "org-table-calc-current-TBLFM"
        );
    }

    #[test]
    fn palette_always_lists_unbound_toggles() {
        // Nothing bound (no explicit *_key in init.org): all three
        // toggles still listed in the palette, without a keybinding.
        let cmds = palette_always_commands(&[], KeymapProfile::Emacs);
        for cmd in [
            Cmd::AgendaDispatch,
            Cmd::SidebarToggle,
            Cmd::InspectorToggle,
        ] {
            assert!(cmds.contains(&cmd), "{cmd:?} missing from palette");
        }
        // Archive has no chord in either profile: always listed.
        assert!(cmds.contains(&Cmd::Archive), "archive missing from palette");
        assert_eq!(
            crate::keymap::cmd_info(Cmd::Archive).0,
            "org-archive-subtree"
        );
        // One explicitly bound: it is already in the bindings list
        // (seen) and must not be duplicated; the rest remain.
        let cmds = palette_always_commands(&[Cmd::SidebarToggle], KeymapProfile::Emacs);
        assert!(!cmds.contains(&Cmd::SidebarToggle));
        assert!(cmds.contains(&Cmd::AgendaDispatch));
        assert!(cmds.contains(&Cmd::InspectorToggle));
        // All three toggles bound: none duplicated, line-numbers and
        // the always-listed agenda *commands* (M-x parity) remain.
        let cmds = palette_always_commands(
            &[
                Cmd::AgendaDispatch,
                Cmd::SidebarToggle,
                Cmd::InspectorToggle,
            ],
            KeymapProfile::Emacs,
        );
        assert!(!cmds.contains(&Cmd::AgendaDispatch));
        assert!(!cmds.contains(&Cmd::SidebarToggle));
        assert!(!cmds.contains(&Cmd::InspectorToggle));
        assert!(cmds.contains(&Cmd::LineNumberMode));
        assert!(cmds.contains(&Cmd::Archive));
        assert!(cmds.contains(&Cmd::AgendaTodo));
        assert!(cmds.contains(&Cmd::AgendaClockIn));
        assert!(cmds.contains(&Cmd::TagsView));
        assert!(cmds.contains(&Cmd::OrgIdNew));
        // System profile: the Emacs-only chords are unbound, so
        // their commands must still be listed; bound ones drop out.
        let cmds = palette_always_commands(&[], KeymapProfile::SystemOther);
        for cmd in [
            Cmd::CycleTodo,
            Cmd::InspectorScheduled,
            Cmd::InspectorDeadline,
            Cmd::ClockToggle,
            Cmd::Refile,
            Cmd::KillBuffer,
            Cmd::ExchangeMark,
            Cmd::DeleteOtherWindows,
            Cmd::Abort,
            Cmd::FocusToggle,
        ] {
            assert!(cmds.contains(&cmd), "{cmd:?} missing from system palette");
        }
        let cmds = palette_always_commands(&[Cmd::FocusToggle], KeymapProfile::SystemOther);
        assert!(
            !cmds.contains(&Cmd::FocusToggle),
            "F11-bound focus toggle must not be duplicated"
        );
    }
}

/// Build find-file candidates for one directory (dirs first,
/// hidden only when `partial` starts with a dot). Paths stay
/// lexical as listed (symlink spellings preserved).
pub fn build_find_candidates(service: &OrgService, dir: &Path, partial: &str) -> Vec<Candidate> {
    let include_hidden = partial.starts_with('.');
    let Ok(entries) = service.list_dir_entries(dir) else {
        return Vec::new();
    };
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
            out.push(Candidate::new(
                name,
                if e.is_org { "Org file" } else { "file" },
                Payload::FilePath(path),
            ));
        }
    }
    out
}

pub fn bind_app_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("cmd-q", QuitApp, None)]);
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
enum AgendaSpecKey {
    Builtin(AgendaTab),
    Custom(String),
    Tags { raw: String, todo_only: bool },
    Search { raw: String, todo_only: bool },
    TodoSelect { keyword: String },
    Stuck { raw: String },
}

/// How one section's hits are produced.
#[derive(Debug, Clone)]
enum AgendaQueryKind {
    Core(Box<AgendaQuery>),
    SearchText { words: String, todo_only: bool },
    Stuck { matcher: AgendaMatcher },
}

/// One section template of the current command (before refresh).
#[derive(Debug, Clone)]
struct QuerySpec {
    kind: AgendaQueryKind,
    title: Option<String>,
    grouped_by_day: bool,
    span: Option<(Date, u32)>,
}

/// One rendered section of the panel.
#[derive(Debug, Clone)]
struct AgendaSection {
    title: Option<String>,
    hits: Vec<AgendaHit>,
    grouped_by_day: bool,
    span: Option<(Date, u32)>,
}

/// Identity of one agenda line for marks and selection restore.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct AgendaMark {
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
enum AgendaOpenMode {
    SwitchTo,
    Goto,
    Show,
    ShowRecenter,
}

/// Panel-local pending key prefix (`v` view dispatch, `B` bulk).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgendaPending {
    ViewDispatch,
    BulkAction,
}

/// All agenda panel state. The render path only reads it; every
/// mutation goes through `refresh_agenda_hits` / `exec_agenda_command`.
struct AgendaState {
    open: bool,
    height: f32,
    focused: bool,
    /// Built-in tab mirror (mouse tabs highlight); meaningful only
    /// when `spec_key` is `Builtin`.
    tab: AgendaTab,
    spec_key: AgendaSpecKey,
    /// Sections appended with `A` (`org-agenda` append view).
    extra_specs: Vec<QuerySpec>,
    sections: Vec<AgendaSection>,
    date: Date,
    /// Date the view was opened at (for ==>/<== markers).
    origin: Date,
    shifted: bool,
    span: AgendaSpan,
    selected: usize,
    matcher: Option<AgendaMatcher>,
    filter_raw: Option<String>,
    category_filter: Option<String>,
    marks: HashSet<AgendaMark>,
    pending: Option<AgendaPending>,
    digit_arg: Option<i64>,
    follow: bool,
    ensure_frames: u8,
    /// Date of the last `refresh_stats` (midnight re-query check).
    stats_date: Date,
    /// Remote-edit undo stack: (file, before text, after text).
    undo_stack: Vec<(PathBuf, String, String)>,
    /// Shift+arrow session on one entry: (file, entry start, the
    /// timestamp date the session started from). The echo chip
    /// shows the cumulative shift from it, omitted back at zero.
    shift_base: Option<(PathBuf, usize, Date)>,
    /// Incremental search inside the panel (C-s / C-r): active
    /// while typing walks the rows, `search_origin` is the
    /// selection C-g restores, `search_last` repeats on the next
    /// C-s / C-r.
    search_active: bool,
    search_query: String,
    search_backward: bool,
    search_origin: usize,
    search_failed: bool,
    search_last: String,
    search_index: usize,
    search_total: usize,
}

impl AgendaState {
    fn new(today: Date, span: AgendaSpan) -> AgendaState {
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
            selected: 0,
            matcher: None,
            filter_raw: None,
            category_filter: None,
            marks: HashSet::new(),
            pending: None,
            digit_arg: None,
            follow: false,
            ensure_frames: 0,
            stats_date: today,
            undo_stack: Vec::new(),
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

    fn selectable_count(&self) -> usize {
        self.sections.iter().map(|s| s.hits.len()).sum()
    }

    fn flat_hit(&self, idx: usize) -> Option<AgendaHit> {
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

    fn flat_hits(&self) -> Vec<AgendaHit> {
        self.sections
            .iter()
            .flat_map(|s| s.hits.iter().cloned())
            .collect()
    }

    fn flat_position(&self, mark: &AgendaMark) -> Option<usize> {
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
enum PrefixArg {
    Universal(u32),
    Numeric(i64),
}

/// A minibuffer prompt in flight for an agenda action; the accept
/// handler branches on this before the generic paths.
enum PendingAgendaPrompt {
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
enum OrgIdMode {
    /// Legacy palette name `org-id-new`.
    New,
    /// `org-id-get-create`: create if absent, else echo the ID.
    GetCreate,
    /// `org-id-copy`: get-or-create, then copy to the kill ring.
    Copy,
}

/// Bulk-action kinds (`B` prompt second key).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BulkKind {
    Todo,
    Archive,
    Refile,
    Schedule,
    Deadline,
}

/// Panel commands: the single dispatch surface behind the agenda
/// keys, the context menu and M-x (`org-agenda-*` names).
#[derive(Debug, Clone, PartialEq)]
enum AgendaCommand {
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
    AppendView,
    DeleteOtherWindows,
    Digit(i64),
    UniversalArg,
    Undo,
}

/// One agenda context-menu action (GUI facade over `AgendaCommand`).
#[derive(Debug, Clone, PartialEq)]
enum AgendaMenuAction {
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
enum AgendaMenuItem {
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

/// Percent-decode a query component (`%XX`, `+` = space).
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            match u8::from_str_radix(hex, 16) {
                Ok(v) => {
                    out.push(v);
                    i += 3;
                }
                Err(_) => {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Display a path with the home directory collapsed to `~`.
fn tilde_display(path: &Path) -> String {
    let s = path.display().to_string();
    let home = dirs_home();
    let hs = home.display().to_string();
    if let Some(rest) = s.strip_prefix(&hs) {
        if rest.is_empty() {
            return "~".to_string();
        }
        if rest.starts_with('/') {
            return format!("~{rest}");
        }
    }
    s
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
enum EditorMenuItem {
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

/// Where a Files-style context menu was opened from: the two
/// surfaces share one menu model, but the Buffers variant carries
/// an "Open in Files" item (reveal the buffer's folder) that makes
/// no sense inside the Files tree itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilesMenuOrigin {
    Files,
    Buffers,
}

/// Files context-menu actions (also executed from the popup menu).
#[derive(Debug, Clone, PartialEq)]
enum FilesMenuAction {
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

/// Action selected from a native popup menu, to execute on return.
#[derive(Debug, Clone)]
enum NativeAction {
    Editor(EditorMenuAction),
    Files(FilesMenuAction, PathBuf),
    Agenda(AgendaMenuAction),
}

#[derive(Debug, Clone)]
enum FilesMenuItem {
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

/// Model rendered by the native popup context menu window.
#[derive(Debug, Clone)]
enum PopupModel {
    Editor(Vec<EditorMenuItem>),
    Files(Vec<FilesMenuItem>, PathBuf),
    Agenda(Vec<AgendaMenuItem>, AgendaHit),
}

fn popup_base_height(model: &PopupModel) -> f32 {
    // Exact content height: a 13px text row is py 6+6 + 21px line
    // (GPUI default line height is font_size * phi ≈ 21px) = 33px;
    // separator 9 (margins 4+4 + 1px rule); root padding+border 10.
    let mut h = 10.0f32;
    match model {
        PopupModel::Editor(items) => {
            for it in items {
                h += match it {
                    EditorMenuItem::Action { .. } | EditorMenuItem::Submenu { .. } => 33.0,
                    EditorMenuItem::Separator => 9.0,
                    EditorMenuItem::ClipRow { .. } => 99.0,
                };
            }
        }
        PopupModel::Files(items, _) => {
            for it in items {
                h += match it {
                    FilesMenuItem::Action { .. } => 33.0,
                    FilesMenuItem::ClipRow { .. } => 99.0,
                };
            }
        }
        PopupModel::Agenda(items, _) => {
            for it in items {
                h += match it {
                    AgendaMenuItem::Action { .. } | AgendaMenuItem::Submenu { .. } => 33.0,
                    AgendaMenuItem::Separator => 9.0,
                };
            }
        }
    }
    h
}

/// Height of a drilled-in submenu page: header row (36: py 12 +
/// 24px back button) + child rows.
fn popup_submenu_height(child_count: usize) -> f32 {
    10.0 + 36.0 + child_count as f32 * 33.0
}

/// Initial popup window height: tall enough for the base page
/// *and* every drilled-in submenu page, so no page ever overflows
/// the surface before its deferred resize lands. Drill-in/out
/// resizes are deferred to mouse-up (`pending_height`) — resizing
/// on mouse-down dismissed the grabbed popup (the drilled page
/// flashed, then the whole menu vanished).
fn popup_window_height(model: &PopupModel) -> f32 {
    let base = popup_base_height(model);
    match model {
        PopupModel::Editor(items) => items.iter().fold(base, |h, it| match it {
            EditorMenuItem::Submenu { items: sub, .. } => h.max(popup_submenu_height(sub.len())),
            _ => h,
        }),
        PopupModel::Files(_, _) => base,
        PopupModel::Agenda(items, _) => items.iter().fold(base, |h, it| match it {
            AgendaMenuItem::Submenu { items: sub, .. } => h.max(popup_submenu_height(sub.len())),
            _ => h,
        }),
    }
}

fn popup_model_width(model: &PopupModel) -> f32 {
    match model {
        PopupModel::Editor(_) => 248.0,
        PopupModel::Files(_, _) => 232.0,
        PopupModel::Agenda(_, _) => 232.0,
    }
}

/// Native popup-window context menu (AnchoredPopup, else PopUp,
/// else the in-window fallback in WorkspaceView).
struct ContextPopupView {
    focus_handle: gpui::FocusHandle,
    focused_once: bool,
    ws: WeakEntity<WorkspaceView>,
    model: PopupModel,
    theme: Theme,
    open_submenu: Option<usize>,
    /// Window height to apply on the next mouse-up after a
    /// drill-in/out page swap. Resizing on mouse-down dismissed
    /// the grabbed popup (page flashed, whole menu vanished);
    /// deferring to mouse-up keeps the grab intact.
    pending_height: Option<f32>,
    scroll: ScrollHandle,
    sb_vis: ScrollbarVis,
    sb_drag: Option<f32>,
    sb_seen_y: f32,
}

impl ContextPopupView {
    fn new(
        ws: WeakEntity<WorkspaceView>,
        model: PopupModel,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> ContextPopupView {
        ContextPopupView {
            focus_handle: cx.focus_handle(),
            focused_once: false,
            ws,
            model,
            theme,
            open_submenu: None,
            pending_height: None,
            scroll: ScrollHandle::new(),
            sb_vis: ScrollbarVis::default(),
            sb_drag: None,
            sb_seen_y: 0.0,
        }
    }

    fn poke_sb(&mut self, cx: &mut Context<Self>) {
        if self.sb_vis.poke() {
            crate::scrollbar::schedule_fade(cx, move |v| &mut v.sb_vis);
        }
    }

    fn sb_down(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(geo) = crate::scrollbar::from_handle(&self.scroll) else {
            return;
        };
        self.sb_drag = Some(f32::from(pos.y) - (geo.track_top + geo.top));
        self.sb_vis.set_dragging(true);
        self.poke_sb(cx);
        cx.notify();
    }

    fn sb_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(grab) = self.sb_drag else { return };
        let scroll = crate::scrollbar::drag_to_scroll(&self.scroll, f32::from(pos.y), grab);
        let off = self.scroll.offset();
        self.scroll.set_offset(gpui::point(off.x, px(-scroll)));
        self.poke_sb(cx);
        cx.notify();
    }

    fn sb_end(&mut self, cx: &mut Context<Self>) {
        if self.sb_drag.is_some() {
            self.sb_drag = None;
            self.sb_vis.set_dragging(false);
            self.poke_sb(cx);
            cx.notify();
        }
    }

    fn set_model(&mut self, model: PopupModel, cx: &mut Context<Self>) {
        self.model = model;
        self.open_submenu = None;
        self.pending_height = None;
        cx.notify();
    }

    fn exec(
        ws: WeakEntity<WorkspaceView>,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&mut WorkspaceView, &mut Window, &mut Context<WorkspaceView>),
    ) {
        let main = ws
            .upgrade()
            .and_then(|e| Some(e.read(cx).main_window_handle))
            .flatten();
        window.remove_window();
        if let Some(main) = main {
            let _ = main.update(cx, |view, win, cx| {
                if let Ok(ent) = view.downcast::<WorkspaceView>() {
                    ent.update(cx, |ws, cx| {
                        ws.context_popup = None;
                        ws.context_popup_handle = None;
                        ws.context_popup_gen = ws.context_popup_gen.wrapping_add(1);
                        f(ws, win, cx);
                    });
                }
            });
        }
    }

    /// Close the popup from its own window (Escape in its key
    /// handler): remove this window directly — we hold
    /// `&mut Window` here, unlike the workspace interceptor path
    /// whose handle update fails mid-dispatch — then clear the
    /// workspace-side state on the main window.
    fn close(ws: WeakEntity<WorkspaceView>, window: &mut Window, cx: &mut App) {
        let main = ws
            .upgrade()
            .and_then(|e| Some(e.read(cx).main_window_handle))
            .flatten();
        window.remove_window();
        if let Some(main) = main {
            let _ = main.update(cx, |view, _win, cx| {
                if let Ok(ent) = view.downcast::<WorkspaceView>() {
                    ent.update(cx, |ws, cx| {
                        ws.context_popup = None;
                        ws.context_popup_handle = None;
                        ws.context_popup_gen = ws.context_popup_gen.wrapping_add(1);
                        cx.notify();
                    });
                }
            });
        }
    }
}

impl Render for ContextPopupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused_once {
            self.focused_once = true;
            window.focus(&self.focus_handle, cx);
        }
        let t = self.theme;
        let ws = self.ws.clone();
        let model = self.model.clone();
        let model_w = popup_model_width(&model);
        let open_sub = self.open_submenu;
        let this = cx.entity();
        let mut root = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .text_color(t.ink)
            .p(px(space(1.0)))
            .id("context-popup")
            .track_focus(&self.focus_handle)
            .on_key_down({
                let ws_k = self.ws.clone();
                move |ev: &gpui::KeyDownEvent, window: &mut Window, cx: &mut App| {
                    if ev.keystroke.key == "escape" {
                        ContextPopupView::close(ws_k.clone(), window, cx);
                        cx.stop_propagation();
                    }
                }
            })
            .on_mouse_move({
                let ws_m = self.ws.clone();
                let this_m = this.clone();
                move |ev: &MouseMoveEvent, _w: &mut Window, cx: &mut App| {
                    let shift = ev.modifiers.shift;
                    let _ = ws_m.update(cx, |ws, cx| ws.set_shift_held(shift, cx));
                    this_m.update(cx, |v, cx| {
                        v.poke_sb(cx);
                        cx.notify();
                    });
                }
            })
            .on_modifiers_changed({
                let ws_m = self.ws.clone();
                move |ev: &gpui::ModifiersChangedEvent, _w: &mut Window, cx: &mut App| {
                    let shift = ev.modifiers.shift;
                    let _ = ws_m.update(cx, |ws, cx| ws.set_shift_held(shift, cx));
                }
            })
            .track_scroll(&self.scroll)
            .overflow_y_scroll();
        let row = |label: String,
                   enabled: bool,
                   ws: WeakEntity<WorkspaceView>,
                   exec: std::sync::Arc<
            dyn Fn(&mut WorkspaceView, &mut Window, &mut Context<WorkspaceView>) + Send + Sync,
        >| {
            let ws2 = ws.clone();
            let mut d = div()
                .id(format!("popup-row-{label}"))
                .px(px(space(3.0)))
                .py(px(space(1.5)))
                .text_size(px(13.0))
                .text_color(if enabled { t.ink } else { t.faint });
            if enabled {
                d = d
                    .cursor_pointer()
                    .hover(|s| s.bg(t.selection))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            let exec2 = exec.clone();
                            ContextPopupView::exec(ws2.clone(), window, cx, move |w, win, c| {
                                exec2(w, win, c)
                            });
                        },
                    );
            }
            d.child(label)
        };
        match model {
            PopupModel::Editor(items) => {
                // Drilled-in submenu page (GNOME/Nautilus style):
                // the submenu replaces the menu content, with a
                // back header; clicking a submenu row swaps pages.
                let drilled = open_sub
                    .and_then(|idx| items.get(idx))
                    .and_then(|it| match it {
                        EditorMenuItem::Submenu { label, items } => {
                            Some((label.clone(), items.clone()))
                        }
                        _ => None,
                    });
                if let Some((sub_label, sub_items)) = drilled {
                    let ent = this.clone();
                    root = root.child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(space(3.0)))
                            .py(px(space(1.5)))
                            .child(
                                div()
                                    .id("popup-submenu-back")
                                    .absolute()
                                    .left(px(space(2.0)))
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
                                        move |_ev: &MouseDownEvent,
                                              _window: &mut Window,
                                              cx: &mut App| {
                                            // Resize deferred to
                                            // mouse-up (pending_height):
                                            // resizing on mouse-down
                                            // dismissed the grabbed
                                            // popup.
                                            let ent2 = ent.clone();
                                            ent2.update(cx, |v, cx| {
                                                v.open_submenu = None;
                                                v.pending_height =
                                                    Some(popup_base_height(&v.model));
                                                cx.notify();
                                            });
                                            cx.stop_propagation();
                                        },
                                    )
                                    .child("‹"),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(t.ink)
                                    .child(sub_label),
                            ),
                    );
                    for (slabel, sact) in sub_items {
                        let sact2 = sact.clone();
                        root = root.child(row(
                            slabel,
                            true,
                            ws.clone(),
                            std::sync::Arc::new(move |w, win, c| {
                                w.exec_editor_menu_action(sact2.clone(), win, c)
                            }),
                        ));
                    }
                } else {
                    for (idx, item) in items.into_iter().enumerate() {
                        match item {
                            EditorMenuItem::Separator => {
                                root = root.child(
                                    div()
                                        .h(px(1.0))
                                        .w_full()
                                        .bg(t.border)
                                        .mx(px(space(2.0)))
                                        .my(px(space(1.0))),
                                );
                            }
                            EditorMenuItem::ClipRow { cut, copy, paste } => {
                                // Three full rows, like every other menu
                                // item (and like macOS/Nautilus menus).
                                let seg =
                                    |label: &'static str,
                                     enabled: bool,
                                     action: EditorMenuAction| {
                                        let action2 = action.clone();
                                        row(
                                            label.to_string(),
                                            enabled,
                                            ws.clone(),
                                            std::sync::Arc::new(move |w, win, c| {
                                                w.exec_editor_menu_action(action2.clone(), win, c)
                                            }),
                                        )
                                    };
                                root = root
                                    .child(seg("Cut", cut, EditorMenuAction::Cut))
                                    .child(seg("Copy", copy, EditorMenuAction::Copy))
                                    .child(seg("Paste", paste, EditorMenuAction::Paste));
                            }
                            EditorMenuItem::Action { label, action } => {
                                let action2 = action.clone();
                                root = root.child(row(
                                    label,
                                    true,
                                    ws.clone(),
                                    std::sync::Arc::new(move |w, win, c| {
                                        w.exec_editor_menu_action(action2.clone(), win, c)
                                    }),
                                ));
                            }
                            EditorMenuItem::Submenu {
                                label,
                                items: sub_items,
                            } => {
                                // Click drills in: the submenu replaces the
                                // menu content (see the drilled branch above).
                                let ent = this.clone();
                                let n = sub_items.len();
                                root = root.child(
                                    div()
                                        .id(format!("popup-submenu-row-{idx}"))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .px(px(space(3.0)))
                                        .py(px(space(1.5)))
                                        .rounded_sm()
                                        .text_size(px(13.0))
                                        .text_color(t.ink)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.selection))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |_ev: &MouseDownEvent,
                                                  _window: &mut Window,
                                                  cx: &mut App| {
                                                // Resize deferred to
                                                // mouse-up (pending_height):
                                                // resizing on mouse-down
                                                // dismissed the grabbed
                                                // popup (page flashed,
                                                // then the menu vanished).
                                                let ent2 = ent.clone();
                                                ent2.update(cx, |v, cx| {
                                                    v.open_submenu = Some(idx);
                                                    v.pending_height =
                                                        Some(popup_submenu_height(n));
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
            }
            PopupModel::Agenda(items, _hit) => {
                let drilled = open_sub
                    .and_then(|idx| items.get(idx))
                    .and_then(|it| match it {
                        AgendaMenuItem::Submenu { label, items } => {
                            Some((label.clone(), items.clone()))
                        }
                        _ => None,
                    });
                if let Some((sub_label, sub_items)) = drilled {
                    let ent = this.clone();
                    root = root.child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .justify_center()
                            .px(px(space(3.0)))
                            .py(px(space(1.5)))
                            .child(
                                div()
                                    .id("popup-agenda-submenu-back")
                                    .absolute()
                                    .left(px(space(2.0)))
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
                                        move |_ev: &MouseDownEvent,
                                              _window: &mut Window,
                                              cx: &mut App| {
                                            let ent2 = ent.clone();
                                            ent2.update(cx, |v, cx| {
                                                v.open_submenu = None;
                                                let model = v.model.clone();
                                                v.pending_height =
                                                    Some(popup_base_height(&model));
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
                        root = root.child(row(
                            slabel,
                            true,
                            ws.clone(),
                            std::sync::Arc::new(move |w, win, c| {
                                w.exec_agenda_menu_action(sact.clone(), win, c)
                            }),
                        ));
                    }
                } else {
                    for (idx, item) in items.into_iter().enumerate() {
                        match item {
                            AgendaMenuItem::Separator => {
                                root = root.child(
                                    div()
                                        .h(px(1.0))
                                        .w_full()
                                        .bg(t.border)
                                        .mx(px(space(2.0)))
                                        .my(px(space(1.0))),
                                );
                            }
                            AgendaMenuItem::Action { label, action } => {
                                root = root.child(row(
                                    label,
                                    true,
                                    ws.clone(),
                                    std::sync::Arc::new(move |w, win, c| {
                                        w.exec_agenda_menu_action(action.clone(), win, c)
                                    }),
                                ));
                            }
                            AgendaMenuItem::Submenu { label, items: sub } => {
                                let n = sub.len() as f32 * 33.0 + 36.0;
                                let ent3 = this.clone();
                                root = root.child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .px(px(space(3.0)))
                                        .py(px(space(1.5)))
                                        .rounded_sm()
                                        .text_size(px(13.0))
                                        .text_color(t.ink)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.selection))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |_ev: &MouseDownEvent,
                                                  _window: &mut Window,
                                                  cx: &mut App| {
                                                ent3.update(cx, |v, cx| {
                                                    v.open_submenu = Some(idx);
                                                    v.pending_height = Some(n + 10.0);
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
            }
            PopupModel::Files(items, path) => {
                for item in items {
                    match item {
                        FilesMenuItem::Action {
                            label,
                            action,
                            enabled,
                        } => {
                            let p2 = path.clone();
                            root = root.child(row(
                                label,
                                enabled,
                                ws.clone(),
                                std::sync::Arc::new(move |w, win, c| {
                                    w.exec_files_menu_action(&action, &p2, win, c)
                                }),
                            ));
                        }
                        FilesMenuItem::ClipRow {
                            paste_dest,
                            paste_enabled,
                            duplicate,
                        } => {
                            let p_cut = path.clone();
                            let p_mid = path.clone();
                            root = root
                                .child(row(
                                    "Cut".into(),
                                    true,
                                    ws.clone(),
                                    std::sync::Arc::new(move |w, _win, c| w.files_cut(&p_cut, c)),
                                ))
                                .child(row(
                                    if duplicate { "Duplicate" } else { "Copy" }.into(),
                                    true,
                                    ws.clone(),
                                    std::sync::Arc::new(move |w, _win, c| {
                                        if duplicate {
                                            w.files_duplicate(&p_mid, c)
                                        } else {
                                            w.files_copy(&p_mid, c)
                                        }
                                    }),
                                ))
                                .child(row(
                                    "Paste".into(),
                                    paste_enabled,
                                    ws.clone(),
                                    std::sync::Arc::new(move |w, _win, c| {
                                        w.file_clipboard_paste(&paste_dest, c)
                                    }),
                                ));
                        }
                    }
                }
            }
        }
        // Overlay thumb, like the workspace surfaces: a relative wrapper
        // carries the absolute segment and the drag handlers, while the
        // popup root itself stays the scroll container.
        let off_y = f32::from(self.scroll.offset().y);
        if self.sb_seen_y != off_y {
            self.sb_seen_y = off_y;
            self.poke_sb(cx);
        }
        let this_wrap = this.clone();
        let this_up = this.clone();
        let this_out = this.clone();
        let mut wrap = div()
            .relative()
            .size_full()
            .child(root)
            .on_mouse_move(move |ev: &MouseMoveEvent, _w: &mut Window, cx: &mut App| {
                let pos = ev.position;
                this_wrap.update(cx, |v, cx| v.sb_move(pos, cx));
            })
            .on_mouse_up(
                MouseButton::Left,
                move |_ev: &MouseUpEvent, window: &mut Window, cx: &mut App| {
                    // Apply a deferred drill-in/out resize now that
                    // the click is complete (see pending_height).
                    let pending = this_up.update(cx, |v, cx| {
                        v.sb_end(cx);
                        v.pending_height.take()
                    });
                    if let Some(h) = pending {
                        window.resize(size(px(model_w), px(h)));
                    }
                },
            )
            .on_mouse_up_out(
                MouseButton::Left,
                move |_ev: &MouseUpEvent, _w: &mut Window, cx: &mut App| {
                    this_out.update(cx, |v, cx| {
                        v.sb_end(cx);
                        v.pending_height = None;
                    });
                },
            );
        let now = Instant::now();
        if self.sb_vis.is_visible(now)
            && let Some(geo) = crate::scrollbar::from_handle(&self.scroll)
        {
            let color = self.sb_vis.color(self.theme.faint, now);
            let this_down = this.clone();
            wrap = wrap.child(
                crate::scrollbar::thumb_segment(geo.top, geo.len, color).on_mouse_down(
                    MouseButton::Left,
                    move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        let pos = ev.position;
                        this_down.update(cx, |v, cx| v.sb_down(pos, cx));
                        cx.stop_propagation();
                    },
                ),
            );
        }
        wrap.into_any_element()
    }
}

/// Which Emacs repeat map is active in repeat-mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepeatKind {
    /// resize-window-repeat-map: ^ } { - v
    Resize,
    /// other-window-repeat-map: o O
    OtherWindow,
}

/// Where the current drag would land (Zed ProjectPanel pattern).
#[derive(Debug, Clone, PartialEq)]
enum DragTarget {
    /// A folder row is highlighted (for file rows: their parent).
    EntryDir(PathBuf),
    /// The Files background: drop into the displayed root.
    Background,
}

#[derive(Debug, Clone, PartialEq)]
enum FilesRowKind {
    Dir(PathBuf),
    File(PathBuf),
    /// Synthetic ".." row, painted only while a Files drag (internal
    /// or external) hovers the sidebar: dropping here lands in the
    /// parent of the displayed root.
    Parent(PathBuf),
}

#[derive(Debug, Clone, PartialEq)]
enum DragSource {
    Files(PathBuf),
    Buffer(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragKind {
    Sidebar,
    Inspector,
    Agenda,
}

#[derive(Debug, Clone)]
struct PendingCapture {
    key: String,
    ctx: CaptureCtx,
    prompts: std::collections::VecDeque<PromptRequest>,
}

/// Pending y/n confirmation (save-overwrite prompts etc.).
#[derive(Debug, Clone)]
enum ConfirmKind {
    /// Buffer changed on disk since visited/saved: save anyway?
    SaveAnyway { bid: usize },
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum WhichPlanning {
    Scheduled,
    Deadline,
}

#[derive(Debug, Clone)]
enum SidebarRow {
    Dir(PathBuf, usize),
    File(PathBuf, usize, bool),
}

/// Which root the Files tree shows: the configured `org_dir` ("org")
/// or a free-standing external directory ("external").
/// Internal Files drag payload (12.3).
#[derive(Debug, Clone)]
struct FileDragPayload(PathBuf);

/// Internal Buffers drag payload (12.4): buffer id.
#[derive(Debug, Clone)]
struct BufferDragPayload(usize);

/// Chip preview rendered while dragging files/buffers.
struct DragChipView {
    label: String,
    theme: Theme,
    /// 0 = plain, 1 = folder, 2 = document, 3 = buffer.
    icon: u8,
}

impl Render for DragChipView {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(space(1.5)))
            .px(px(space(2.0)))
            .py(px(2.0))
            .rounded_sm()
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.accent)
            .text_size(px(12.0))
            .text_color(t.ink)
            .child(match self.icon {
                1 => folder_icon(t),
                2 => document_icon(t),
                _ => buffers_icon(t),
            })
            .child(self.label.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FilesMode {
    Org,
    External,
}

/// Window tree (Emacs frame model): leaves are windows showing a
/// buffer (the same buffer may appear in several leaves), internal
/// nodes split side-by-side (`horizontal`) or stacked. Sizes are
/// flex-grow weights.
#[derive(Debug, Clone)]
enum WinNode {
    Leaf {
        id: usize,
        buf: usize,
    },
    Split {
        horizontal: bool,
        children: Vec<(WinNode, f32)>,
    },
}

fn collect_leaves(node: &WinNode, out: &mut Vec<(usize, usize)>) {
    match node {
        WinNode::Leaf { id, buf } => out.push((*id, *buf)),
        WinNode::Split { children, .. } => {
            for (child, _) in children {
                collect_leaves(child, out);
            }
        }
    }
}

fn find_leaf_buf_mut<'a>(node: &'a mut WinNode, id: usize) -> Option<&'a mut usize> {
    match node {
        WinNode::Leaf { id: lid, buf } if *lid == id => Some(buf),
        WinNode::Leaf { .. } => None,
        WinNode::Split { children, .. } => children
            .iter_mut()
            .find_map(|(child, _)| find_leaf_buf_mut(child, id)),
    }
}

fn leaf_buf_of(node: &WinNode, id: usize) -> Option<usize> {
    match node {
        WinNode::Leaf { id: lid, buf } if *lid == id => Some(*buf),
        WinNode::Leaf { .. } => None,
        WinNode::Split { children, .. } => children.iter().find_map(|(c, _)| leaf_buf_of(c, id)),
    }
}

fn for_each_leaf_mut(node: &mut WinNode, f: &mut dyn FnMut(&mut usize)) {
    match node {
        WinNode::Leaf { buf, .. } => f(buf),
        WinNode::Split { children, .. } => {
            for (child, _) in children {
                for_each_leaf_mut(child, f);
            }
        }
    }
}

/// Replace leaf `id` with a split of (old leaf, new leaf showing
/// `new_buf`). Flattens into a parent split of the same orientation.
fn split_leaf(
    node: &mut WinNode,
    id: usize,
    horizontal: bool,
    new_buf: usize,
    new_id: usize,
) -> bool {
    match node {
        WinNode::Leaf { id: lid, buf } if *lid == id => {
            let old = WinNode::Leaf {
                id: *lid,
                buf: *buf,
            };
            let new_leaf = WinNode::Leaf {
                id: new_id,
                buf: new_buf,
            };
            *node = WinNode::Split {
                horizontal,
                children: vec![(old, 1.0), (new_leaf, 1.0)],
            };
            true
        }
        WinNode::Leaf { .. } => false,
        WinNode::Split {
            horizontal: h,
            children,
        } => {
            if *h == horizontal {
                for i in 0..children.len() {
                    if let WinNode::Leaf { id: lid, buf: lb } = children[i].0 {
                        if lid == id {
                            let w = children[i].1;
                            let old = WinNode::Leaf { id: lid, buf: lb };
                            children[i] = (old, w / 2.0);
                            children.insert(
                                i + 1,
                                (
                                    WinNode::Leaf {
                                        id: new_id,
                                        buf: new_buf,
                                    },
                                    w / 2.0,
                                ),
                            );
                            return true;
                        }
                    }
                }
            }
            children
                .iter_mut()
                .any(|(child, _)| split_leaf(child, id, horizontal, new_buf, new_id))
        }
    }
}

/// Remove leaf `id`; collapses splits that drop to one child.
fn remove_leaf(node: &mut WinNode, id: usize) -> bool {
    match node {
        WinNode::Leaf { .. } => false,
        WinNode::Split { children, .. } => {
            if let Some(pos) = children
                .iter()
                .position(|(c, _)| matches!(c, WinNode::Leaf { id: lid, .. } if *lid == id))
            {
                children.remove(pos);
            } else if !children.iter_mut().any(|(c, _)| remove_leaf(c, id)) {
                return false;
            }
            if children.len() == 1 {
                let (only, _) = children[0].clone();
                *node = only;
            }
            true
        }
    }
}

fn balance_node(node: &mut WinNode) {
    if let WinNode::Split { children, .. } = node {
        for (child, w) in children.iter_mut() {
            *w = 1.0;
            balance_node(child);
        }
    }
}

/// Children of the split at `path` (child indices from the root),
/// for mouse-dragging a divider.
fn split_children_mut<'a>(
    node: &'a mut WinNode,
    path: &[usize],
) -> Option<&'a mut Vec<(WinNode, f32)>> {
    if path.is_empty() {
        return match node {
            WinNode::Split { children, .. } => Some(children),
            WinNode::Leaf { .. } => None,
        };
    }
    match node {
        WinNode::Split { children, .. } => {
            let (child, _) = children.get_mut(path[0])?;
            split_children_mut(child, &path[1..])
        }
        WinNode::Leaf { .. } => None,
    }
}

/// New weight of the left/top pair member after dragging a divider
/// by `delta_w` (in flex-weight units), keeping the pair sum and a
/// minimum weight on both sides (same floor as `resize_path`).
fn dragged_prev_weight(w_prev: f32, w_next: f32, delta_w: f32) -> f32 {
    let lo = 0.12;
    let hi = (w_prev + w_next - lo).max(lo);
    (w_prev + delta_w).clamp(lo, hi)
}

#[cfg(test)]
mod agenda_key_tests {
    use super::*;
    use gpui::{Keystroke, Modifiers};

    fn ks(key: &str) -> Keystroke {
        Keystroke {
            key: key.to_string(),
            key_char: None,
            modifiers: Modifiers::default(),
        }
    }
    fn shift(key: &str) -> Keystroke {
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
    fn ctrl(key: &str) -> Keystroke {
        Keystroke {
            key: key.to_string(),
            key_char: None,
            modifiers: Modifiers {
                control: true,
                ..Default::default()
            },
        }
    }
    fn cmd_for(k: &Keystroke) -> Option<AgendaCommand> {
        WorkspaceView::agenda_key_command_for(None, None, false, k)
    }

    #[test]
    fn panel_letters_are_commands_not_tabs() {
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
    fn motion_clock_spans_and_filters() {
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
    fn clock_elapsed_formats_duration() {
        assert_eq!(format_clock_elapsed(0), "0:00");
        assert_eq!(format_clock_elapsed(5), "0:05");
        assert_eq!(format_clock_elapsed(65), "1:05");
        assert_eq!(format_clock_elapsed(9 * 60 + 30), "9:30");
        assert_eq!(format_clock_elapsed(26 * 60), "26:00");
        // A clock stamped in the future clamps to zero.
        assert_eq!(format_clock_elapsed(-42), "0:00");
    }

    #[test]
    fn agenda_search_find_wraps_and_repeats() {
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
    fn pending_prefixes_and_fallthrough() {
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
}

#[cfg(test)]
mod buffer_cycle_tests {
    use super::*;

    #[test]
    fn next_buffer_index_wraps_both_ways() {
        assert_eq!(next_buffer_index(0, 3, 1), Some(1));
        assert_eq!(next_buffer_index(2, 3, 1), Some(0));
        assert_eq!(next_buffer_index(0, 3, -1), Some(2));
        assert_eq!(next_buffer_index(1, 3, -1), Some(0));
        assert_eq!(next_buffer_index(0, 1, 1), Some(0));
        assert_eq!(next_buffer_index(0, 0, 1), None);
    }
}

#[cfg(test)]
mod split_drag_tests {
    use super::*;

    fn leaf(id: usize) -> WinNode {
        WinNode::Leaf { id, buf: id }
    }

    #[test]
    fn dragged_prev_weight_moves_and_clamps() {
        // Pair (1, 1): no move, grow prev, shrink prev.
        assert_eq!(dragged_prev_weight(1.0, 1.0, 0.0), 1.0);
        assert_eq!(dragged_prev_weight(1.0, 1.0, 0.5), 1.5);
        assert_eq!(dragged_prev_weight(1.0, 1.0, -0.5), 0.5);
        // Clamped at the 0.12 floor on both sides, pair sum kept.
        assert_eq!(dragged_prev_weight(1.0, 1.0, -10.0), 0.12);
        assert_eq!(dragged_prev_weight(1.0, 1.0, 10.0), 1.88);
        // Tiny pair: floor collapses to the midpoint-ish max.
        assert_eq!(dragged_prev_weight(0.1, 0.1, 5.0), 0.12);
    }

    #[test]
    fn split_children_mut_follows_path() {
        let mut tree = WinNode::Split {
            horizontal: true,
            children: vec![
                (leaf(0), 1.0),
                (
                    WinNode::Split {
                        horizontal: false,
                        children: vec![(leaf(1), 2.0), (leaf(2), 3.0)],
                    },
                    1.0,
                ),
            ],
        };
        // Root path.
        let root = split_children_mut(&mut tree, &[]).unwrap();
        assert_eq!(root.len(), 2);
        root[0].1 = 4.0;
        // Nested path [1] reaches the inner split.
        let inner = split_children_mut(&mut tree, &[1]).unwrap();
        assert_eq!(inner.len(), 2);
        inner[1].1 = 5.0;
        // Out-of-range and leaf paths miss.
        assert!(split_children_mut(&mut tree, &[2]).is_none());
        assert!(split_children_mut(&mut tree, &[0]).is_none());
        // Sibling weights untouched by the inner edit.
        match &tree {
            WinNode::Split { children, .. } => {
                assert_eq!(children[0].1, 4.0);
                match &children[1].0 {
                    WinNode::Split {
                        children: inner, ..
                    } => {
                        assert_eq!(inner[0].1, 2.0);
                        assert_eq!(inner[1].1, 5.0);
                    }
                    _ => panic!("inner split expected"),
                }
            }
            _ => panic!("root split expected"),
        }
    }
}

/// In-progress mouse drag of a split divider.
#[derive(Debug, Clone)]
struct SplitDrag {
    /// Child-index path of the split node being resized.
    path: Vec<usize>,
    /// Divider between children `index - 1` and `index`.
    index: usize,
    /// Side-by-side split (divider dragged along x)?
    horizontal: bool,
    /// Pointer coordinate along the split axis at drag start.
    start: f32,
    /// Pair weights at drag start.
    w_prev: f32,
    w_next: f32,
    /// Sum of all child weights at drag start (px ↔ weight scale).
    total_weight: f32,
    /// Split container length along the axis, in px, at drag start.
    container_len: f32,
}

/// Adjust the weight of the child on the path to leaf `id`, at the
/// nearest ancestor split with the target orientation.
fn resize_path(node: &mut WinNode, id: usize, horizontal: bool, delta: f32) -> bool {
    match node {
        WinNode::Leaf { .. } => false,
        WinNode::Split {
            horizontal: h,
            children,
        } => {
            if *h == horizontal {
                for (child, w) in children.iter_mut() {
                    let mut leaves = Vec::new();
                    collect_leaves(child, &mut leaves);
                    if leaves.iter().any(|(lid, _)| *lid == id) {
                        *w = (*w + delta).clamp(0.12, 6.0);
                        return true;
                    }
                }
                false
            } else {
                children
                    .iter_mut()
                    .any(|(c, _)| resize_path(c, id, horizontal, delta))
            }
        }
    }
}

pub struct WorkspaceView {
    service: Arc<OrgService>,
    theme: Theme,
    theme_choice: ThemeChoice,
    editors: Vec<Entity<EditorView>>,
    /// Window tree (Emacs model: buffers outlive windows; the same
    /// buffer may be shown by several leaves). `win_focus` is a
    /// window (leaf) id.
    win_tree: WinNode,
    win_focus: usize,
    next_window_id: usize,
    /// Duplicate pane editors for windows showing a buffer that is
    /// already shown by an earlier leaf (keyed by window id). Text
    /// edits are mirrored between panes of the same buffer.
    pane_editors: HashMap<usize, Entity<EditorView>>,
    /// Emacs repeat-mode state (resize / other-window commands).
    repeat_mode: bool,
    repeat_cmd: Option<Cmd>,
    repeat_kind: Option<RepeatKind>,
    /// When the current key prefix started (which-key popup delay).
    which_since: Option<Instant>,
    which_gen: u64,
    /// which-key paging state (C-h n / C-h p).
    which_page: usize,
    which_prefix: Vec<Chord>,
    /// C-h pressed while a prefix is pending, awaiting n/p.
    which_wait: bool,
    /// global-line-number-mode (all windows).
    line_numbers_global: bool,
    /// line-number-mode per window id (in addition to global).
    line_numbers_local: HashMap<usize, bool>,
    pending_kill_buffer: Option<usize>,
    pending_confirm: Option<ConfirmKind>,
    /// C-x pressed while the minibuffer is open, awaiting the
    /// next key (C-x h selects the whole minibuffer input).
    minibuffer_ctrl_x_pending: bool,
    confirm_help: bool,
    editor_menu_ctx: Option<(Point<Pixels>, usize)>,
    agenda_menu_ctx: Option<(Point<Pixels>, AgendaHit)>,
    files_menu_ctx: Option<(PathBuf, Point<Pixels>)>,
    main_window_handle: Option<gpui::AnyWindowHandle>,
    context_popup: Option<Entity<ContextPopupView>>,
    context_popup_handle: Option<gpui::AnyWindowHandle>,
    /// Generation of the current context-popup open attempt:
    /// bumped on every close/open so a late async completion can
    /// tell it was superseded and remove its window instead of
    /// resurrecting a stale menu.
    context_popup_gen: u64,
    pending_rename: Option<PathBuf>,
    /// `M-x make-directory` text prompt is collecting a directory name.
    pending_make_directory: bool,
    pending_structure_template: bool,
    pending_emphasize: bool,
    /// Files internal clipboard: (path, is_cut).
    file_clipboard: Option<(PathBuf, bool)>,
    /// Files drop target while a drag hovers a folder/root.
    hover_copy: bool,
    /// Buffers insertion index while dragging a buffer row.
    click_guard_file: Option<(PathBuf, Instant)>,
    click_guard_buffer: Option<(usize, Instant)>,
    drag_target: Option<DragTarget>,
    drag_source: Option<DragSource>,
    /// A Files drag (internal payload or external paths) is hovering
    /// the sidebar: paint the synthetic ".." parent row at the top
    /// of the list. Not set for Buffers drags.
    files_drag_active: bool,
    hover_scroll_task: Option<gpui::Task<()>>,
    hover_scroll_dir: i32,
    hover_expand_task: Option<gpui::Task<()>>,
    /// Bounds of buffer rows from the last paint (visual order),
    /// used to compute drag targets centrally.
    buffer_row_bounds: std::rc::Rc<std::cell::RefCell<Vec<gpui::Bounds<Pixels>>>>,
    files_row_bounds: std::rc::Rc<std::cell::RefCell<Vec<gpui::Bounds<Pixels>>>>,
    files_visual_rows: Vec<FilesRowKind>,
    /// Split-container bounds by window-tree path, from the last
    /// paint; converts divider drags from px to flex weights.
    split_bounds: std::rc::Rc<
        std::cell::RefCell<std::collections::HashMap<Vec<usize>, gpui::Bounds<Pixels>>>,
    >,
    /// Active split-divider mouse drag, if any.
    split_drag: Option<SplitDrag>,
    next_buffer_id: usize,
    sidebar_open: bool,
    sidebar_width: f32,
    inspector_open: bool,
    inspector_width: f32,
    /// Priority dropdown expanded in the inspector (wide ranges).
    inspector_priority_open: bool,
    agenda: AgendaState,
    /// Prompt in flight for an agenda action (todo note, date jump,
    /// filter expression, planning, bulk target, …).
    pending_agenda_prompt: Option<PendingAgendaPrompt>,
    /// Dispatcher picker currently opening in append mode (`A`).
    pending_agenda_append: bool,
    /// Floating single-key agenda dispatcher popup is showing.
    agenda_dispatcher_open: bool,
    agenda_dispatcher_selected: usize,
    /// C-u universal-argument state (consumed by the next command).
    prefix_arg: Option<PrefixArg>,
    /// Open agenda context menu (right-click): position + fallback
    /// items + the hit it was built for.
    agenda_menu: Option<(Point<Pixels>, Vec<AgendaMenuItem>, AgendaHit)>,
    agenda_menu_submenu: Option<usize>,
    today_count: usize,
    overdue_count: usize,
    /// Running clocks across the indexed files (indexed CLOCK
    /// lines, so they survive reload) for the modeline chip.
    running_clocks: Vec<orgpaper_service::RunningClock>,
    last_clock_tick: Instant,
    focus_mode: bool,
    source_mode: bool,
    minibuffer: Entity<MinibufferView>,
    keymap: Keymap,
    /// Per-buffer spellcheck state by buffer id.
    spell_states: HashMap<usize, BufferSpellState>,
    /// The open context popup is the modeline spell menu (its
    /// items are not rebuilt from the editor context on refresh).
    context_popup_custom: bool,
    status: Option<String>,
    /// Optional chip rendered at the right of the echo message
    /// (e.g. the timestamp result of a Shift+arrow date shift).
    status_chip: Option<String>,
    /// Echo rendering tone: errors in `t.error`, plain notes muted.
    status_error: bool,
    /// Generation counter for the status toast auto-dismiss timer.
    status_gen: u64,
    status_since: Option<Instant>,
    /// Incremental search (C-s/C-r) state.
    search_active: bool,
    search_query: String,
    search_backward: bool,
    search_origin: usize,
    search_match: Option<(usize, usize)>,
    search_failed: bool,
    /// 1-based index of `search_match` among all matches (echo area).
    search_index: usize,
    search_total: usize,
    last_search: String,
    files: Vec<FileEntry>,
    sidebar_rows: Vec<SidebarRow>,
    expanded_dirs: HashSet<PathBuf>,
    /// Files tree root mode (org vs external dir toggle).
    files_mode: FilesMode,
    /// The directory shown in "external" mode. Set at startup
    /// (from the launched file, else $HOME) and only changed by
    /// explicit navigation — never by switching buffers.
    current_dir: PathBuf,
    /// Inline ancestor-navigation panel under the Files path line.
    files_nav_open: bool,
    /// Brief pulse on the Files header after opening a directory
    /// via find-file (visual attention cue, no layout shift).
    files_pulse_until: Option<Instant>,
    /// Last clicked/right-clicked Files path (M-x files context).
    files_selected: Option<PathBuf>,
    /// Base directory for relative find-file input at open time
    /// (updated as the user enters directories).
    find_base_dir: PathBuf,
    find_base_shared: Arc<std::sync::Mutex<PathBuf>>,
    /// Displayed root in Org mode (org_dir or a subdir of it).
    org_display_root: PathBuf,
    pinned: Vec<PathBuf>,
    recent: Vec<PathBuf>,
    buffers_open: bool,
    tags_open: bool,
    recent_open: bool,
    context_menu: Option<(PathBuf, Point<Pixels>)>,
    /// Shift state when the Files context menu was opened (drives
    /// Open/Open-externally and Copy/Duplicate variants).
    context_menu_shift: bool,
    /// Origin of the current Files-style menu (Files tree vs
    /// Buffers list); drives the Buffers-only "Open in Files" item.
    files_menu_origin: FilesMenuOrigin,
    editor_menu: Option<(Point<Pixels>, Vec<EditorMenuItem>)>,
    /// Drilled-in submenu page of the in-window fallback editor
    /// menu (item index); reset when the fallback menu opens.
    editor_menu_submenu: Option<usize>,
    last_window_title: String,
    /// Shift currently held (drives the titlebar Undo -> Redo swap;
    /// refreshed on every root mouse move and shift keydown).
    titlebar_shift: bool,
    drag: Option<DragKind>,
    drag_start: Option<Point<Pixels>>,
    drag_moved: bool,
    pending_inspector: Option<WhichPlanning>,
    /// Parent directory for a pending "new file/folder" prompt.
    pending_create: Option<PathBuf>,
    pending_refile: Option<(PathBuf, usize, PathBuf)>,
    /// Capture in flight: template key + ctx + remaining prompts
    /// (%^{...} / %^t) being asked via the minibuffer.
    pending_capture: Option<PendingCapture>,
    pending_quit: bool,
    sidebar_scroll: ScrollHandle,
    inspector_scroll: ScrollHandle,
    agenda_scroll: ScrollHandle,
    editor_menu_scroll: ScrollHandle,
    /// Overlay-scrollbar visibility state per `SbKind` surface.
    /// (Sidebar/inspector deliberately have no thumb.)
    agenda_sb: ScrollbarVis,
    editor_menu_sb: ScrollbarVis,
    /// Active thumb drag: (surface, grab offset in px from the thumb top).
    sb_drag: Option<(SbKind, f32)>,
    /// Last-seen scroll offset y per `SbKind`, to wake the thumb when the
    /// offset changes without any mouse movement (wheel, keyboard).
    sb_seen_y: [f32; 2],
    _subscriptions: Vec<Subscription>,
}

/// Character budget for a duplicate-name parent label
/// (`CHANGELOG.org | orgpaper-core`): what is left of the sidebar
/// row after the file name and `reserve_px` of row chrome, at
/// roughly 6.5px per 13px character, clamped so the label stays a
/// hint rather than the row.
fn duplicate_parent_budget(sidebar_width: f32, name: &str, reserve_px: f32) -> usize {
    let total = ((sidebar_width - reserve_px) / 6.5).max(8.0) as i32;
    (total - name.chars().count() as i32).clamp(6, 32) as usize
}

/// Buffer index `delta` steps from `cur` in a list of `count`
/// buffers (wraps both ways); `None` when there are no buffers.
fn next_buffer_index(cur: usize, count: usize, delta: i32) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let n = count as i32;
    Some((cur as i32 + delta).rem_euclid(n) as usize)
}

impl WorkspaceView {
    /// `initial_file` is a path passed at launch (file association /
    /// argv): it seeds both the first buffer and the Files mode —
    /// inside `org_dir` shows "org", anywhere else "external".
    pub fn new_with_initial(
        service: Arc<OrgService>,
        initial_file: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> WorkspaceView {
        let theme_choice = service.config().theme;
        let theme = Theme::resolve(theme_choice, false);
        let core_cfg = service.core_config().clone();
        let startup_path: Option<PathBuf> = initial_file
            .clone()
            .or_else(|| service.config().startup_doc.clone())
            // First run (this launch created init.org): open the
            // pinned welcome document instead of the scratch buffer.
            .or_else(|| service.first_run_welcome());
        let scratch = match &startup_path {
            Some(p) if p.is_file() => match service.read_file(p) {
                Ok((text, hash)) => Buffer::from_file(0, canon_or(p.clone()), text, hash),
                Err(_) => Buffer::new_scratch(0),
            },
            _ => Buffer::new_scratch(0),
        };
        // Initial Files mode + external dir (explicit navigation only
        // changes these afterwards).
        let org_root = canon_or(service.config().org_dir.clone());
        let org_lex = lex_abs(&service.config().org_dir);
        // Display spelling of a path: through the configured org_dir
        // when inside the org tree (symlinks preserved), else lexical.
        let display_of = |p: &Path| -> PathBuf {
            let pc = canon_or(p.to_path_buf());
            match pc.strip_prefix(&org_root) {
                Ok(rel) => org_lex.join(rel),
                Err(_) => lex_abs(p),
            }
        };
        let (files_mode, current_dir) = match &startup_path {
            Some(p) => {
                let pc = canon_or(p.clone());
                let parent_raw = if p.is_dir() {
                    p.clone()
                } else {
                    p.parent()
                        .map(|d| d.to_path_buf())
                        .unwrap_or_else(dirs_home)
                };
                let parent = display_of(&parent_raw);
                let mode = if pc.starts_with(&org_root) && !pc.is_dir() {
                    FilesMode::Org
                } else {
                    FilesMode::External
                };
                (mode, parent)
            }
            None => (FilesMode::Org, dirs_home()),
        };
        let init_core_cfg = match scratch.path.as_deref() {
            Some(p) => service.effective_core_config(p, &scratch.text),
            None => core_cfg.clone(),
        };
        let init_aliases = service.config().syntax_aliases.clone();
        let editor = cx.new(|ec| {
            let mut e = EditorView::new(scratch, service.clone(), theme, ec);
            e.set_core_config(init_core_cfg);
            e.set_syntax_aliases(init_aliases);
            e
        });
        let minibuffer = cx.new(|mc| MinibufferView::new(theme, mc));
        let files = service.list_files();
        let mut ws = WorkspaceView {
            service: service.clone(),
            theme,
            theme_choice,
            editors: vec![editor],
            win_tree: WinNode::Leaf { id: 0, buf: 0 },
            win_focus: 0,
            next_window_id: 1,
            pane_editors: HashMap::new(),
            repeat_mode: false,
            repeat_cmd: None,
            repeat_kind: None,
            which_since: None,
            which_gen: 0,
            which_page: 0,
            which_prefix: Vec::new(),
            which_wait: false,
            line_numbers_global: service.config().line_numbers,
            line_numbers_local: HashMap::new(),
            pending_kill_buffer: None,
            pending_confirm: None,
            minibuffer_ctrl_x_pending: false,
            confirm_help: false,
            editor_menu_ctx: None,
            agenda_menu_ctx: None,
            files_menu_ctx: None,
            main_window_handle: None,
            context_popup: None,
            context_popup_handle: None,
            context_popup_gen: 0,
            pending_rename: None,
            pending_make_directory: false,
            pending_structure_template: false,
            pending_emphasize: false,
            file_clipboard: None,
            hover_copy: false,
            click_guard_file: None,
            click_guard_buffer: None,
            drag_target: None,
            drag_source: None,
            files_drag_active: false,
            hover_scroll_task: None,
            hover_scroll_dir: 0,
            hover_expand_task: None,
            buffer_row_bounds: Default::default(),
            files_row_bounds: Default::default(),
            files_visual_rows: Vec::new(),
            split_bounds: Default::default(),
            split_drag: None,
            next_buffer_id: 1,
            sidebar_open: true,
            sidebar_width: 264.0,
            inspector_open: false,
            inspector_width: 288.0,
            inspector_priority_open: false,
            agenda: AgendaState::new(service.today(), service.core_config().agenda_span),
            pending_agenda_prompt: None,
            pending_agenda_append: false,
            agenda_dispatcher_open: false,
            agenda_dispatcher_selected: 0,
            prefix_arg: None,
            agenda_menu: None,
            agenda_menu_submenu: None,
            today_count: 0,
            overdue_count: 0,
            running_clocks: Vec::new(),
            last_clock_tick: Instant::now(),
            focus_mode: false,
            source_mode: false,
            minibuffer,
            keymap: make_keymap(&service),
            spell_states: HashMap::new(),
            context_popup_custom: false,
            status: None,
            status_chip: None,
            status_error: false,
            status_gen: 0,
            status_since: None,
            search_active: false,
            search_query: String::new(),
            search_backward: false,
            search_origin: 0,
            search_match: None,
            search_failed: false,
            search_index: 0,
            search_total: 0,
            last_search: String::new(),
            files,
            sidebar_rows: Vec::new(),
            expanded_dirs: HashSet::new(),
            files_mode,
            current_dir,
            files_nav_open: false,
            files_pulse_until: None,
            files_selected: None,
            find_base_dir: dirs_home(),
            find_base_shared: Arc::new(std::sync::Mutex::new(dirs_home())),
            org_display_root: lex_abs(&service.config().org_dir),
            // Effective pins: init.org list merged with pinned.txt.
            pinned: service.pinned_docs(),
            recent: Vec::new(),
            // Buffers (like Pinned) start expanded.
            buffers_open: true,
            tags_open: false,
            recent_open: false,
            context_menu: None,
            context_menu_shift: false,
            files_menu_origin: FilesMenuOrigin::Files,
            editor_menu: None,
            editor_menu_submenu: None,
            last_window_title: "Org Paper".to_string(),
            titlebar_shift: false,
            drag: None,
            drag_start: None,
            drag_moved: false,
            pending_inspector: None,
            pending_create: None,
            pending_refile: None,
            pending_capture: None,
            pending_quit: false,
            sidebar_scroll: ScrollHandle::new(),
            inspector_scroll: ScrollHandle::new(),
            agenda_scroll: ScrollHandle::new(),
            editor_menu_scroll: ScrollHandle::new(),
            agenda_sb: ScrollbarVis::default(),
            editor_menu_sb: ScrollbarVis::default(),
            sb_drag: None,
            sb_seen_y: [0.0; 2],
            _subscriptions: Vec::new(),
        };
        {
            let shared = ws.find_base_shared.clone();
            let svc = service.clone();
            let weak_ws = cx.weak_entity();
            ws.minibuffer.update(cx, |mb, _mcx| {
                let weak2 = weak_ws.clone();
                mb.set_accept_callback(std::sync::Arc::new(move |window, cx| {
                    let _ = weak2.update(cx, |ws, cx| {
                        ws.handle_minibuffer_accept(window, cx);
                    });
                }));
                let svc2 = svc.clone();
                mb.set_search_provider(std::sync::Arc::new(move |input: &str| {
                    if let Some(q) = input.strip_prefix("b:") {
                        let q = q.trim();
                        if q.is_empty() {
                            return Vec::new();
                        }
                        return svc2
                            .search_body(q)
                            .into_iter()
                            .map(|h| {
                                Candidate::new(
                                    h.entry.title.clone(),
                                    h.snippet.clone(),
                                    Payload::SearchEntry(h.entry.file.clone(), h.offset),
                                )
                            })
                            .collect();
                    }
                    svc2.search_entries(input)
                        .iter()
                        .take(500)
                        .map(|e| {
                            Candidate::new(
                                e.title.clone(),
                                e.file
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default(),
                                Payload::SearchEntry(e.file.clone(), e.start),
                            )
                        })
                        .collect()
                }));
                mb.set_find_provider(std::sync::Arc::new(move |input: &str| {
                    let base = shared
                        .lock()
                        .map(|b| b.clone())
                        .unwrap_or_else(|_| dirs_home());
                    let (dir_part, partial) = crate::nav::split_input_path(input);
                    let dir = crate::nav::resolve_dir_part(&dir_part, &base, &dirs_home());
                    build_find_candidates(&svc, &dir, &partial)
                }));
            });
        }
        ws.wire_all_editors(cx);
        ws.apply_line_numbers(cx);
        ws.rebuild_sidebar_rows();
        ws.refresh_stats();
        ws.echo_spell_diagnostics(cx);
        // Service event bridge: poll the watcher on a timer.
        let svc = service.clone();
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    let events = svc.poll_events();
                    let today = svc.today();
                    let protocol_urls = svc.poll_protocol();
                    let _ = this.update(cx, |ws, cx| {
                        for url in &protocol_urls {
                            ws.handle_protocol_url(url, cx);
                        }
                        // Midnight freshness: the wall-clock date
                        // moved since the last stats refresh, so
                        // counters and the open week re-query even
                        // without any file event.
                        if ws.agenda.stats_date != today {
                            ws.refresh_stats();
                        }
                        // Running-clock tick: while any clock runs
                        // (modeline list or a clocked agenda row),
                        // re-read the running clocks at a steady
                        // cadence so the chip tracks clock in/out
                        // from any path (agenda, editor, save) and
                        // disappears as soon as the clock stops.
                        let any_clock =
                            !ws.running_clocks.is_empty()
                                || ws.agenda.sections.iter().any(|s| {
                                    s.hits.iter().any(|h| h.clock_started_minutes.is_some())
                                });
                        if any_clock && ws.last_clock_tick.elapsed() >= Duration::from_millis(700) {
                            ws.last_clock_tick = Instant::now();
                            ws.running_clocks = ws.service.running_clocks();
                            cx.notify();
                        }
                        if !events.is_empty() {
                            ws.on_service_events(events, cx);
                        }
                    });
                }
            },
        )
        .detach();
        ws
    }

    pub fn apply_system_appearance(&mut self, dark: bool, cx: &mut Context<Self>) {
        if self.theme_choice == ThemeChoice::System {
            self.theme = Theme::resolve(ThemeChoice::System, dark);
            for ed in self.all_editor_entities() {
                ed.update(cx, |e, ecx| {
                    e.set_theme(self.theme);
                    ecx.notify();
                });
            }
            self.minibuffer.update(cx, |mb, mcx| {
                mb.set_theme(self.theme);
                mcx.notify();
            });
        }
        cx.notify();
    }

    pub fn focus_focused_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_editor_view(window, cx);
    }

    pub fn install_interceptor(entity: WeakEntity<WorkspaceView>, cx: &mut App) {
        cx.intercept_keystrokes(move |event, window, cx| {
            let _ = entity.update(cx, |ws, cx| ws.handle_keystroke(event, window, cx));
            // handle_keystroke called stop_propagation when consumed via
            // `cx` (App) — see method.
        })
        .detach();
    }

    fn leaves(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        collect_leaves(&self.win_tree, &mut out);
        out
    }

    fn focused_leaf(&self) -> usize {
        let leaves = self.leaves();
        if leaves.iter().any(|(id, _)| *id == self.win_focus) {
            self.win_focus
        } else {
            leaves.first().map(|(id, _)| *id).unwrap_or(0)
        }
    }

    fn focused_editor(&self) -> Entity<EditorView> {
        self.pane_editor_for(self.focused_leaf())
    }

    fn focused_buffer_idx(&self) -> usize {
        leaf_buf_of(&self.win_tree, self.focused_leaf())
            .unwrap_or(0)
            .min(self.editors.len().saturating_sub(1))
    }

    /// First window id showing buffer `buf_idx`, if any.
    fn window_of_buffer(&self, buf_idx: usize) -> Option<usize> {
        self.leaves()
            .iter()
            .find(|(_, b)| *b == buf_idx)
            .map(|(id, _)| *id)
    }

    /// Editor entity for a window: the primary buffer editor for the
    /// first leaf showing a buffer, its pane duplicate afterwards.
    fn pane_editor_for(&self, win_id: usize) -> Entity<EditorView> {
        let buf = leaf_buf_of(&self.win_tree, win_id)
            .unwrap_or(0)
            .min(self.editors.len().saturating_sub(1));
        if let Some(entity) = self.pane_editors.get(&win_id) {
            return entity.clone();
        }
        self.editors[buf].clone()
    }

    fn all_editor_entities(&self) -> Vec<Entity<EditorView>> {
        let mut out = self.editors.clone();
        out.extend(self.pane_editors.values().cloned());
        out
    }

    /// Create/remove pane duplicates so every non-primary leaf has
    /// one (a leaf is primary for its buffer when it is the first
    /// leaf, in tree order, showing that buffer).
    fn ensure_pane_editors(&mut self, cx: &mut Context<Self>) {
        let leaves = self.leaves();
        let mut primary_seen: HashSet<usize> = HashSet::new();
        let mut needed: HashSet<usize> = HashSet::new();
        for (win_id, buf) in &leaves {
            if primary_seen.insert(*buf) && self.editors.get(*buf).is_some() {
                continue;
            }
            needed.insert(*win_id);
        }
        self.pane_editors.retain(|win, _| needed.contains(win));
        for win_id in needed {
            let buf = leaf_buf_of(&self.win_tree, win_id).unwrap_or(0);
            let Some(primary) = self.editors.get(buf) else {
                continue;
            };
            let primary_id = primary.read(cx).buffer.id;
            let stale = self
                .pane_editors
                .get(&win_id)
                .map(|e| e.read(cx).buffer.id != primary_id)
                .unwrap_or(false);
            if stale {
                self.pane_editors.remove(&win_id);
            }
            if !self.pane_editors.contains_key(&win_id) {
                let clone = primary.read(cx).buffer.clone();
                let entity = self.make_editor(clone, cx);
                self.pane_editors.insert(win_id, entity);
            }
        }
    }

    /// Mirror a text edit to every pane showing the same buffer
    /// (called from EditorView via a deferred update).
    pub fn sync_buffer_text(&mut self, buffer_id: usize, text: String, cx: &mut Context<Self>) {
        for ed in self.all_editor_entities() {
            if ed.read(cx).buffer.id == buffer_id {
                ed.update(cx, |e, ecx| e.sync_text_from_peer(text.clone(), ecx));
            }
        }
    }

    /// Push effective line-number visibility (global OR per-window
    /// local) into every pane editor. Called on toggles and from
    /// render_panes so splits/buffer changes pick it up.
    fn apply_line_numbers(&mut self, cx: &mut Context<Self>) {
        let global = self.line_numbers_global;
        for (win, _) in self.leaves() {
            let on = global || self.line_numbers_local.get(&win).copied().unwrap_or(false);
            let ed = self.pane_editor_for(win);
            ed.update(cx, |e, ecx| e.set_line_numbers(on, ecx));
        }
    }

    pub fn sync_buffer_saved(&mut self, buffer_id: usize, hash: u64, cx: &mut Context<Self>) {
        for ed in self.all_editor_entities() {
            if ed.read(cx).buffer.id == buffer_id {
                ed.update(cx, |e, _| e.sync_saved_from_peer(hash));
            }
        }
    }

    pub fn wire_all_editors(&mut self, cx: &mut Context<Self>) {
        let weak = cx.weak_entity();
        for ed in self.all_editor_entities() {
            let weak2 = weak.clone();
            ed.update(cx, |e, _| {
                e.context_menu_target = Some(weak2);
            });
        }
    }

    fn make_editor(&self, buffer: Buffer, cx: &mut Context<Self>) -> Entity<EditorView> {
        let service = self.service.clone();
        let theme = self.theme;
        // Setup-file aware: the buffer's effective config (its
        // setup's `#+TODO:` vocabulary included), not just global.
        let core_cfg = match buffer.path.as_deref() {
            Some(p) => self.service.effective_core_config(p, &buffer.text),
            None => self.service.core_config().clone(),
        };
        let aliases = self.service.config().syntax_aliases.clone();
        let source = self.source_mode;
        let entity = cx.new(|ec| {
            let mut e = EditorView::new(buffer, service, theme, ec);
            e.set_core_config(core_cfg);
            e.set_syntax_aliases(aliases);
            e.source_mode = source;
            e
        });
        let weak = cx.weak_entity();
        entity.update(cx, |e, _| {
            e.context_menu_target = Some(weak);
        });
        entity
    }

    // -- incremental search (C-s / C-r) --------------------------------------

    fn start_search(&mut self, backward: bool, cx: &mut Context<Self>) {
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
    fn set_search_highlight_all(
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

    fn finish_search(&mut self, cx: &mut Context<Self>) {
        if !self.search_query.is_empty() {
            self.last_search = self.search_query.clone();
        }
        self.search_active = false;
        self.search_total = 0;
        self.search_index = 0;
        let hl = None;
        self.set_search_highlight_all(hl, cx);
    }

    fn search_jump(&mut self, repeat: bool, cx: &mut Context<Self>) {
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
    fn handle_search_key(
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

    // -- incremental search inside the agenda panel (C-s / C-r) ----

    fn agenda_search_texts(&self) -> Vec<String> {
        self.agenda
            .flat_hits()
            .iter()
            .map(agenda_hit_search_text)
            .collect()
    }

    fn start_agenda_search(&mut self, backward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.agenda.search_active {
            self.agenda.search_origin = self.agenda.selected;
            self.agenda.search_query = String::new();
            self.agenda.search_failed = false;
            self.agenda.search_index = 0;
            self.agenda.search_total = 0;
        }
        self.agenda.search_backward = backward;
        self.agenda.search_active = true;
        if self.agenda.search_query.is_empty() && !self.agenda.search_last.is_empty() {
            self.agenda.search_query = self.agenda.search_last.clone();
            self.agenda_search_jump(false, window, cx);
        }
        cx.notify();
    }

    fn finish_agenda_search(&mut self) {
        if !self.agenda.search_query.is_empty() {
            self.agenda.search_last = self.agenda.search_query.clone();
        }
        self.agenda.search_active = false;
        self.agenda.search_index = 0;
        self.agenda.search_total = 0;
    }

    fn agenda_search_jump(&mut self, repeat: bool, window: &mut Window, cx: &mut Context<Self>) {
        let query = if self.agenda.search_query.is_empty() {
            self.agenda.search_last.clone()
        } else {
            self.agenda.search_query.clone()
        };
        if query.is_empty() {
            return;
        }
        let matches = agenda_search_matches(&self.agenda_search_texts(), &query);
        self.agenda.search_total = matches.len();
        let found = agenda_search_find(
            &matches,
            self.agenda.search_backward,
            repeat,
            self.agenda.selected,
            self.agenda.search_origin,
        );
        match found {
            Some(pos) => {
                self.agenda.search_failed = false;
                self.agenda.search_index = matches
                    .iter()
                    .position(|m| *m == pos)
                    .map(|i| i + 1)
                    .unwrap_or(0);
                if pos != self.agenda.selected {
                    self.agenda.selected = pos;
                    self.agenda.ensure_frames = 2;
                    if self.agenda.follow
                        && let Some(hit) = self.agenda_selected_hit()
                    {
                        self.agenda_open_hit(&hit, AgendaOpenMode::Show, window, cx);
                        self.agenda.focused = true;
                    }
                }
            }
            None => {
                self.agenda.search_failed = true;
                self.agenda.search_index = 0;
            }
        }
        cx.notify();
    }

    /// Returns true when the keystroke was consumed by the panel
    /// search. C-g aborts back to the origin row; RET / Esc keep
    /// the row the search landed on; any other key ends the
    /// search and is processed normally.
    fn handle_agenda_search_key(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.agenda.search_active {
            return false;
        }
        if ks.modifiers.control && !ks.modifiers.alt && ks.key == "g" {
            let origin = self.agenda.search_origin;
            self.finish_agenda_search();
            let n = self.agenda.selectable_count();
            if n > 0 {
                self.agenda.selected = origin.min(n - 1);
            }
            self.agenda.ensure_frames = 2;
            cx.notify();
            return true;
        }
        if ks.key == "escape" || ks.key == "enter" {
            self.finish_agenda_search();
            cx.notify();
            return true;
        }
        if ks.modifiers.control && !ks.modifiers.platform && ks.key == "s" {
            self.agenda.search_backward = false;
            self.agenda_search_jump(true, window, cx);
            return true;
        }
        if ks.modifiers.control && !ks.modifiers.platform && ks.key == "r" {
            self.agenda.search_backward = true;
            self.agenda_search_jump(true, window, cx);
            return true;
        }
        if ks.key == "backspace" {
            self.agenda.search_query.pop();
            self.agenda.selected = self.agenda.search_origin;
            if self.agenda.search_query.is_empty() {
                self.agenda.search_failed = false;
                self.agenda.search_index = 0;
                self.agenda.search_total = 0;
            } else {
                self.agenda_search_jump(false, window, cx);
            }
            cx.notify();
            return true;
        }
        if let Some(ch) = ks.key_char.as_deref()
            && ch.chars().count() == 1
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
        {
            self.agenda.search_query.push_str(ch);
            self.agenda.selected = self.agenda.search_origin;
            self.agenda_search_jump(false, window, cx);
            return true;
        }
        self.finish_agenda_search();
        false
    }

    /// Record when a key prefix (C-x …) started and schedule the
    /// which-key popup repaint after the idle delay.
    fn clear_which_state(&mut self) {
        self.which_since = None;
        self.which_gen += 1;
        self.which_page = 0;
        self.which_prefix.clear();
        self.which_wait = false;
    }

    fn note_pending_started(&mut self, cx: &mut Context<Self>) {
        let pending_now = self.keymap.pending_chords();
        if pending_now != self.which_prefix {
            self.which_prefix = pending_now;
            self.which_page = 0;
        }
        if self.which_since.is_none() {
            self.which_since = Some(Instant::now());
        }
        self.which_gen += 1;
        let generation = self.which_gen;
        let pending = self.keymap.pending_chords();
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(650))
                    .await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.which_gen == generation
                        && ws.keymap.pending_chords() == pending
                        && !pending.is_empty()
                    {
                        cx.notify();
                    }
                });
            },
        )
        .detach();
        cx.notify();
    }

    /// Echo-area message entry point for editor-originated notices
    /// (End/Beginning of buffer).
    pub fn echo_message(&mut self, msg: &str, cx: &mut Context<Self>) {
        self.set_status(msg.to_string(), cx);
    }

    fn set_status(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.set_status_tone(msg, false, cx);
    }

    /// Echo-area message in the error tone (dictionary problems,
    /// failed saves of language choices).
    fn set_status_error(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.set_status_tone(msg, true, cx);
    }

    fn set_status_tone(&mut self, msg: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        self.status_error = error;
        self.status_chip = None;
        self.status = Some(msg.into());
        self.status_gen += 1;
        let generation = self.status_gen;
        self.status_since = Some(Instant::now());
        // Auto-dismiss: readable for ~6.5s, then fade out over ~2s
        // (periodic notify ticks drive the opacity in render), then
        // clear. A newer status supersedes via the generation check.
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(6500))
                    .await;
                for _ in 0..16 {
                    let alive = this
                        .update(cx, |ws, cx| {
                            if ws.status_gen == generation && ws.status.is_some() {
                                cx.notify();
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if !alive {
                        return;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(125))
                        .await;
                }
                let _ = this.update(cx, |ws, cx| {
                    if ws.status_gen == generation {
                        ws.status = None;
                        ws.status_chip = None;
                        ws.status_since = None;
                        cx.notify();
                    }
                });
            },
        )
        .detach();
        cx.notify();
    }

    /// Status message with a chip at the right of the echo area.
    fn set_status_with_chip(
        &mut self,
        msg: impl Into<String>,
        chip: String,
        cx: &mut Context<Self>,
    ) {
        self.set_status_tone(msg, false, cx);
        self.status_chip = Some(chip);
    }

    // -- spellcheck state ----------------------------------------------------

    fn build_spell_state(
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

    fn spell_editor_for_buffer(
        &self,
        bid: usize,
        cx: &mut Context<Self>,
    ) -> Option<Entity<EditorView>> {
        self.all_editor_entities()
            .into_iter()
            .find(|e| e.read(cx).buffer.id == bid)
    }

    fn sync_spell_to_editors(&self, bid: usize, cx: &mut Context<Self>, st: &BufferSpellState) {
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
    fn ensure_spell_state(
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
    fn refresh_spell_state(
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

    fn refresh_spell_for_buffer(
        &mut self,
        bid: usize,
        cx: &mut Context<Self>,
        drop_override_if_file: bool,
    ) {
        if let Some(ed) = self.spell_editor_for_buffer(bid, cx) {
            self.refresh_spell_state(&ed, cx, drop_override_if_file);
        }
    }

    /// Re-resolve every known buffer (init.org changed the user
    /// defaults / dictionaries).
    fn refresh_all_spell_states(&mut self, cx: &mut Context<Self>) {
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
    fn sync_all_spell_states(&mut self, cx: &mut Context<Self>) {
        for ed in self.all_editor_entities() {
            self.ensure_spell_state(&ed, cx);
        }
    }

    /// Echo dictionary problems (bad explicit `spell_path`, load
    /// failures) in the error tone. No-op when all is well.
    fn echo_spell_diagnostics(&mut self, cx: &mut Context<Self>) {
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

    fn toggle_spellcheck(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    fn spell_candidate_rows(&self, st: &BufferSpellState) -> Vec<Candidate> {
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
    fn open_change_languages(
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
    fn spell_languages_apply_from_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                        format!("{id}: no dictionary found. See init.org spell_path.")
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
    fn apply_spell_languages(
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

    fn save_spell_languages_to_file(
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
    fn open_modeline_spell_menu(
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

    /// Pin/unpin one file. The change is persisted in `pinned.txt`
    /// (one path per line, merged after the `pinned_docs` list from
    /// `init.org`, which is never rewritten by pinning), so pins
    /// survive restarts.
    fn toggle_pin(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let pinned = !self.pinned.contains(&path);
        match self.service.set_pin(&path, pinned) {
            Ok(effective) => {
                self.pinned = effective;
                cx.notify();
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    fn saved_path_is_init(&self, path: &Path) -> bool {
        canon_or(path.to_path_buf()) == canon_or(self.service.locations().init_file.clone())
    }

    /// When the saved buffer is the settings file, reload config and
    /// re-apply theme/core/pinned live. For any other file, re-resolve
    /// that buffer's spell languages from its (now saved) header.
    fn after_saved_path(&mut self, path: Option<&Path>, cx: &mut Context<Self>) {
        let Some(path) = path else { return };
        if !self.saved_path_is_init(path) {
            let canon = canon_or(path.to_path_buf());
            let bid = self
                .editors
                .iter()
                .find(|e| {
                    e.read(cx)
                        .buffer
                        .path
                        .as_deref()
                        .map(|p| canon_or(p.to_path_buf()) == canon)
                        .unwrap_or(false)
                })
                .map(|e| e.read(cx).buffer.id);
            if let Some(bid) = bid {
                self.refresh_spell_for_buffer(bid, cx, true);
            }
            // The save already reindexed the file; refresh the
            // agenda hits and counters now, or the panel keeps
            // addressing entries by their pre-edit byte offsets
            // (a length-changing edit above a heading moves it).
            self.refresh_stats();
            return;
        }
        match self.service.reload_config() {
            Ok(cfg) => {
                self.theme_choice = cfg.theme;
                if cfg.theme != ThemeChoice::System {
                    self.theme = Theme::resolve(cfg.theme, false);
                }
                let theme = self.theme;
                let core = cfg.core.clone();
                let aliases = cfg.syntax_aliases.clone();
                for ed in self.all_editor_entities() {
                    let (path, text) = {
                        let e = ed.read(cx);
                        (e.buffer.path.clone(), e.buffer.text.clone())
                    };
                    let eff = match path.as_deref() {
                        Some(p) => self.service.effective_core_config(p, &text),
                        None => core.clone(),
                    };
                    ed.update(cx, |e, _| {
                        e.set_theme(theme);
                        e.set_core_config(eff);
                        e.set_syntax_aliases(aliases.clone());
                    });
                }
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.set_theme(theme);
                    mcx.notify();
                });
                self.pinned = self.service.pinned_docs();
                self.line_numbers_global = cfg.line_numbers;
                self.apply_line_numbers(cx);
                self.keymap = make_keymap(&self.service);
                self.refresh_files();
                self.refresh_stats();
                self.set_status("Settings applied", cx);
                // New defaults/dictionaries apply to every buffer;
                // bad spell_path entries echo in the error tone.
                self.refresh_all_spell_states(cx);
                self.echo_spell_diagnostics(cx);
            }
            Err(e) => self.set_status(format!("Settings error: {e}"), cx),
        }
    }

    // -- files / buffers -------------------------------------------------------

    /// Canonical org root (the "." org_dir").
    fn org_root(&self) -> PathBuf {
        canon_or(self.service.config().org_dir.clone())
    }

    fn org_root_lex(&self) -> PathBuf {
        lex_abs(&self.service.config().org_dir)
    }

    /// Map any path to its Files-tree display spelling: inside the
    /// org tree it is spelled through the configured org_dir
    /// (symlinks preserved), elsewhere lexically absolute.
    fn tree_display_path(&self, path: &Path) -> PathBuf {
        let org_canon = self.org_root();
        let pc = canon_or(path.to_path_buf());
        if let Ok(rel) = pc.strip_prefix(&org_canon) {
            return self.org_root_lex().join(rel);
        }
        lex_abs(path)
    }

    /// Root directory currently shown by the Files tree (lexical,
    /// unresolved — symlink spellings are preserved for display).
    fn files_root(&self) -> PathBuf {
        match self.files_mode {
            FilesMode::Org => lex_abs(&self.org_display_root),
            FilesMode::External => lex_abs(&self.current_dir),
        }
    }

    /// Navigate Files to `dir`, respecting the mode rule: inside
    /// org -> Org mode rooted there; outside -> External mode.
    fn navigate_files_to(&mut self, dir: &Path) {
        let dir = self.tree_display_path(dir);
        let org_lex = self.org_root_lex();
        if dir.starts_with(&org_lex) {
            self.files_mode = FilesMode::Org;
            self.org_display_root = dir;
        } else {
            self.files_mode = FilesMode::External;
            self.current_dir = dir;
        }
        self.files_nav_open = false;
        self.refresh_files();
    }

    /// Point Files at an explicit directory ("external" mode),
    /// expanding it in the tree. Used by find-file-on-a-directory,
    /// the Files context menu and the path-line navigation.
    fn show_dir_in_files(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let dir = self.tree_display_path(dir);
        self.navigate_files_to(&dir);
        self.expanded_dirs.insert(dir);
        self.pulse_files_header(cx);
    }

    /// Like [`Self::show_dir_in_files`], but always roots Files in
    /// external mode — even inside the org tree (`C-x d` / `M-x
    /// dired`). The configured org root is left untouched, so
    /// switching the Files mode back to Org restores it.
    fn show_dir_in_files_external(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let dir = self.tree_display_path(dir);
        self.files_mode = FilesMode::External;
        self.current_dir = dir.clone();
        self.files_nav_open = false;
        self.refresh_files();
        self.expanded_dirs.insert(dir);
        self.pulse_files_header(cx);
    }

    /// Brief, shift-free pulse on the Files header.
    fn pulse_files_header(&mut self, cx: &mut Context<Self>) {
        self.files_pulse_until = Some(Instant::now() + Duration::from_millis(950));
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(950))
                    .await;
                let _ = this.update(cx, |ws, cx| {
                    ws.files_pulse_until = None;
                    cx.notify();
                });
            },
        )
        .detach();
        cx.notify();
    }

    /// "=" button under Files: jump back to the active buffer's folder.
    fn goto_active_buffer_dir(&mut self, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        match ed.read(cx).buffer.path.clone() {
            Some(p) => {
                let parent = p
                    .parent()
                    .map(|d| d.to_path_buf())
                    .unwrap_or_else(|| p.clone());
                self.show_dir_in_files(&parent, cx);
            }
            None => self.set_status("Active buffer has no file", cx),
        }
    }

    fn ancestors_expanded(&self, path: &Path) -> bool {
        let root = self.files_root();
        let path = lex_abs(path);
        let Ok(rel) = path.strip_prefix(&root) else {
            return true;
        };
        let comps: Vec<_> = rel.components().collect();
        let mut cur = root;
        for comp in &comps[..comps.len().saturating_sub(1)] {
            cur.push(comp.as_os_str());
            if !self.expanded_dirs.contains(&cur) {
                return false;
            }
        }
        true
    }

    /// Lazily (re)build the Files rows for the current root: only the
    /// root level plus expanded directories are scanned, so a large
    /// "external" (e.g. $HOME) never triggers a full recursive walk.
    fn rebuild_sidebar_rows(&mut self) {
        fn walk(
            service: &OrgService,
            dir: &Path,
            depth: usize,
            expanded: &HashSet<PathBuf>,
            rows: &mut Vec<SidebarRow>,
            files: &mut Vec<FileEntry>,
        ) {
            let Ok(mut entries) = service.list_dir_entries(dir) else {
                return;
            };
            entries.retain(|e| {
                !e.path
                    .file_name()
                    .map(|n| n.to_string_lossy().starts_with('.'))
                    .unwrap_or(false)
            });
            // Service order is directories first, then files.
            for e in entries {
                let path = e.path.clone();
                if e.is_dir {
                    rows.push(SidebarRow::Dir(path.clone(), depth));
                    if expanded.contains(&path) {
                        walk(service, &path, depth + 1, expanded, rows, files);
                    }
                } else {
                    files.push(FileEntry {
                        is_org: e.is_org,
                        path: path.clone(),
                    });
                    rows.push(SidebarRow::File(path, depth, e.is_org));
                }
            }
        }
        let root = self.files_root();
        let mut rows = Vec::new();
        let mut files = Vec::new();
        walk(
            &self.service,
            &root,
            0,
            &self.expanded_dirs,
            &mut rows,
            &mut files,
        );
        self.sidebar_rows = rows;
        self.files = files;
    }

    fn refresh_files(&mut self) {
        self.rebuild_sidebar_rows();
    }

    fn refresh_stats(&mut self) {
        let today = self.service.today();
        let hits = self.service.agenda(AgendaView::Today, today);
        self.today_count = hits.len();
        self.overdue_count = hits.iter().filter(|h| h.date < today).count();
        self.agenda.stats_date = today;
        self.running_clocks = self.service.running_clocks();
        self.last_clock_tick = Instant::now();
        self.refresh_agenda_hits();
    }

    /// The section templates for the current command (+ appended
    /// sections), with the live filter layered over core queries.
    fn agenda_specs(&self) -> Vec<QuerySpec> {
        let mut specs = self.agenda_specs_for_key(&self.agenda.spec_key);
        specs.extend(self.agenda.extra_specs.iter().cloned());
        if let Some(f) = &self.agenda.matcher {
            for spec in &mut specs {
                if let AgendaQueryKind::Core(q) = &mut spec.kind {
                    q.matcher = Some(match q.matcher.take() {
                        Some(m) => m.and(f),
                        None => f.clone(),
                    });
                }
            }
        }
        specs
    }

    fn agenda_specs_for_key(&self, key: &AgendaSpecKey) -> Vec<QuerySpec> {
        let date = self.agenda.date;
        let span = self.agenda.span;
        let core = |view: AgendaView,
                    title: Option<String>,
                    grouped: bool,
                    span: Option<(Date, u32)>| QuerySpec {
            kind: AgendaQueryKind::Core(Box::new(AgendaQuery::new(view))),
            title,
            grouped_by_day: grouped,
            span,
        };
        let span_spec = |span: AgendaSpan, title: Option<String>| {
            let (start, days) = span.anchored(date);
            core(
                AgendaView::Span { start, days },
                title,
                true,
                Some((start, days)),
            )
        };
        match key {
            AgendaSpecKey::Builtin(AgendaTab::Agenda) => vec![span_spec(span, None)],
            AgendaSpecKey::Builtin(AgendaTab::Todos) => {
                vec![core(
                    AgendaView::All,
                    Some("Global list of TODO items of type: ALL".to_string()),
                    false,
                    None,
                )]
            }
            AgendaSpecKey::Builtin(AgendaTab::Combined) => vec![
                span_spec(span, None),
                core(
                    AgendaView::All,
                    Some("Global list of TODO items of type: ALL".to_string()),
                    false,
                    None,
                ),
            ],
            AgendaSpecKey::TodoSelect { keyword } => vec![{
                let mut q = AgendaQuery::new(AgendaView::All);
                q.matcher =
                    AgendaMatcher::compile(&format!("TODO=\"{}\"", keyword.replace('"', ""))).ok();
                QuerySpec {
                    kind: AgendaQueryKind::Core(Box::new(q)),
                    title: Some(format!("Global list of TODO items of type: {keyword}")),
                    grouped_by_day: false,
                    span: None,
                }
            }],
            AgendaSpecKey::Tags { raw, todo_only } => vec![{
                let mut q = AgendaQuery::new(AgendaView::Search {
                    todo_only: *todo_only,
                    show_done: false,
                });
                q.matcher = AgendaMatcher::compile(raw).ok();
                QuerySpec {
                    kind: AgendaQueryKind::Core(Box::new(q)),
                    title: Some(format!(
                        "Headlines matching {raw} in {}",
                        tilde_display(&self.service.config().org_dir)
                    )),
                    grouped_by_day: false,
                    span: None,
                }
            }],
            AgendaSpecKey::Search { raw, todo_only } => vec![QuerySpec {
                kind: AgendaQueryKind::SearchText {
                    words: raw.clone(),
                    todo_only: *todo_only,
                },
                title: Some(format!(
                    "Search: {raw} in {}",
                    tilde_display(&self.service.config().org_dir)
                )),
                grouped_by_day: false,
                span: None,
            }],
            AgendaSpecKey::Stuck { raw } => vec![QuerySpec {
                kind: AgendaQueryKind::Stuck {
                    matcher: AgendaMatcher::compile(raw).unwrap_or_else(|_| AgendaMatcher::all()),
                },
                title: Some("Stuck projects".to_string()),
                grouped_by_day: false,
                span: None,
            }],
            AgendaSpecKey::Custom(k) => {
                let found = self
                    .service
                    .config()
                    .agenda_commands
                    .iter()
                    .find(|c| &c.key == k)
                    .cloned();
                match found {
                    Some(cmd) => self.agenda_specs_for_command(&cmd),
                    None => Vec::new(),
                }
            }
        }
    }

    fn agenda_specs_for_command(&self, cmd: &orgpaper_service::AgendaCommandCfg) -> Vec<QuerySpec> {
        let date = self.agenda.date;
        let title = Some(cmd.display_name());
        let settings_apply = |q: &mut AgendaQuery, cmd: &orgpaper_service::AgendaCommandCfg| {
            if let Some(s) = &cmd.settings {
                q.warning_days = s.warning_days;
                q.dedup = s.dedup;
                q.future_repeats = s.future_repeats.as_deref().map(|v| match v {
                    "next" => orgpaper_core::config::FutureRepeats::Next,
                    "none" => orgpaper_core::config::FutureRepeats::None,
                    _ => orgpaper_core::config::FutureRepeats::All,
                });
            }
        };
        let show_done = |cmd: &orgpaper_service::AgendaCommandCfg| {
            cmd.settings
                .as_ref()
                .and_then(|s| s.show_done)
                .unwrap_or(false)
        };
        let core_spec = |view: AgendaView,
                         c: &orgpaper_service::AgendaCommandCfg,
                         title: Option<String>,
                         grouped: bool,
                         span: Option<(Date, u32)>| {
            let mut q = AgendaQuery::new(view);
            settings_apply(&mut q, c);
            QuerySpec {
                kind: AgendaQueryKind::Core(Box::new(q)),
                title,
                grouped_by_day: grouped,
                span,
            }
        };
        match cmd.typ.as_str() {
            "block" => cmd
                .parts
                .iter()
                .flat_map(|p| self.agenda_specs_for_command(p))
                .collect(),
            "agenda" => {
                let span = cmd
                    .span
                    .unwrap_or_else(|| self.service.core_config().agenda_span);
                let start = match cmd.start_day.as_deref() {
                    Some("today") => date,
                    _ => span.align(date),
                };
                let days = span.days(start);
                vec![core_spec(
                    AgendaView::Span { start, days },
                    cmd,
                    title,
                    true,
                    Some((start, days)),
                )]
            }
            "todo" => {
                let mut spec = core_spec(AgendaView::All, cmd, title, false, None);
                if let AgendaQueryKind::Core(q) = &mut spec.kind {
                    let kws: Vec<&str> = cmd
                        .match_
                        .split('|')
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if !kws.is_empty() {
                        q.matcher =
                            AgendaMatcher::compile(&format!("TODO=\"{}\"", kws.join("|"))).ok();
                    }
                }
                vec![spec]
            }
            "alltodo" => vec![core_spec(AgendaView::All, cmd, title, false, None)],
            "upcoming" => {
                let days = cmd.span.map(|s| s.days(date)).unwrap_or(30);
                vec![core_spec(
                    AgendaView::Upcoming { days },
                    cmd,
                    title,
                    false,
                    None,
                )]
            }
            "tags" | "tags-todo" => {
                let mut spec = core_spec(
                    AgendaView::Search {
                        todo_only: cmd.typ == "tags-todo",
                        show_done: show_done(cmd),
                    },
                    cmd,
                    title,
                    false,
                    None,
                );
                if let AgendaQueryKind::Core(q) = &mut spec.kind {
                    q.matcher = AgendaMatcher::compile(&cmd.match_).ok();
                }
                vec![spec]
            }
            "search" => vec![QuerySpec {
                kind: AgendaQueryKind::SearchText {
                    words: cmd.match_.clone(),
                    todo_only: false,
                },
                title,
                grouped_by_day: false,
                span: None,
            }],
            "stuck" => vec![QuerySpec {
                kind: AgendaQueryKind::Stuck {
                    matcher: {
                        let expr = if cmd.match_.is_empty() {
                            self.service.core_config().stuck_match.clone()
                        } else {
                            cmd.match_.clone()
                        };
                        AgendaMatcher::compile(&expr).unwrap_or_else(|_| AgendaMatcher::all())
                    },
                },
                title,
                grouped_by_day: false,
                span: None,
            }],
            _ => Vec::new(),
        }
    }

    fn refresh_agenda_hits(&mut self) {
        self.refresh_agenda_hits_inner(None);
    }

    fn refresh_agenda_hits_inner(&mut self, restore: Option<AgendaMark>) {
        let today = self.service.today();
        let specs = self.agenda_specs();
        let mut sections: Vec<AgendaSection> = Vec::new();
        for spec in &specs {
            let mut hits = match &spec.kind {
                AgendaQueryKind::Core(q) => self.service.agenda_query(q, today),
                AgendaQueryKind::SearchText { words, todo_only } => {
                    self.service.search_hits(words, *todo_only, false, today)
                }
                AgendaQueryKind::Stuck { matcher } => self.service.agenda_stuck(matcher, today),
            };
            if let Some(cat) = &self.agenda.category_filter {
                let cat = cat.clone();
                hits.retain(|h| h.category.eq_ignore_ascii_case(&cat));
            }
            // Invariant: every selectable hit is rendered exactly
            // once. Grouped sections render only the span days, so
            // a hit dated outside the span would be a selectable
            // invisible row (motion could walk onto rows that are
            // not on screen). Drop such hits here as a guard; the
            // core span queries already stay inside their span.
            if spec.grouped_by_day
                && let Some((start, days)) = spec.span
            {
                let end = start.add_days(days as i64 - 1);
                hits.retain(|h| h.date >= start && h.date <= end);
            }
            sections.push(AgendaSection {
                title: spec.title.clone(),
                hits,
                grouped_by_day: spec.grouped_by_day,
                span: spec.span,
            });
        }
        self.agenda.sections = sections;
        let n = self.agenda.selectable_count();
        let mut moved = false;
        if let Some(mark) = &restore {
            if let Some(pos) = self.agenda.flat_position(mark) {
                moved = pos != self.agenda.selected;
                self.agenda.selected = pos;
            }
        }
        if self.agenda.selected >= n {
            let clamped = n.saturating_sub(1);
            moved |= clamped != self.agenda.selected;
            self.agenda.selected = clamped;
        }
        if moved && n > 0 {
            self.agenda.ensure_frames = 2;
        }
    }

    fn agenda_selected_hit(&self) -> Option<AgendaHit> {
        self.agenda.flat_hit(self.agenda.selected)
    }

    /// RET/TAB/SPC on an agenda line: open its entry in the focused
    /// editor window. `SwitchTo` hides the panel and moves focus;
    /// `Goto` keeps the panel and moves focus; `Show` keeps both
    /// the panel and panel focus (preview), optionally recentering.
    fn agenda_open_hit(
        &mut self,
        hit: &AgendaHit,
        mode: AgendaOpenMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_replace(&hit.entry_ref.file, None, cx);
        let start = hit.entry_ref.start;
        let ed = self.focused_editor();
        let recenter = mode == AgendaOpenMode::ShowRecenter;
        ed.update(cx, |e, ecx| {
            e.buffer.collapse(start.min(e.buffer.text.len()));
            if recenter {
                // The cached layout still describes the previous
                // buffer; center after the next paint instead.
                e.center_caret_deferred(ecx);
            }
            ecx.notify();
        });
        match mode {
            AgendaOpenMode::SwitchTo => {
                self.agenda.open = false;
                self.agenda.focused = false;
                self.focus_editor_view(window, cx);
            }
            AgendaOpenMode::Goto => {
                self.agenda.focused = false;
                self.focus_editor_view(window, cx);
            }
            AgendaOpenMode::Show | AgendaOpenMode::ShowRecenter => {
                self.agenda.focused = true;
            }
        }
        cx.notify();
    }

    fn agenda_open_selected(
        &mut self,
        hide_agenda: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hit) = self.agenda_selected_hit() else {
            return;
        };
        let mode = if hide_agenda {
            AgendaOpenMode::SwitchTo
        } else {
            AgendaOpenMode::Goto
        };
        self.agenda_open_hit(&hit, mode, window, cx);
    }

    fn on_service_events(&mut self, events: Vec<ServiceEvent>, cx: &mut Context<Self>) {
        for ev in events {
            match ev {
                ServiceEvent::ExternalChange(path) => {
                    // Reload clean buffers; flag dirty ones.
                    let mut msg = None;
                    let mut syncs: Vec<(usize, String)> = Vec::new();
                    for ed in &self.editors {
                        let needs = ed.read(cx).buffer.path.as_deref() == Some(path.as_path());
                        if needs {
                            let dirty = ed.read(cx).buffer.is_dirty();
                            if !dirty {
                                if let Ok((text, hash)) = self.service.read_file(&path) {
                                    let bid = ed.read(cx).buffer.id;
                                    let text_clone = text.clone();
                                    ed.update(cx, |e, ecx| {
                                        e.buffer.reload(text, hash);
                                        ecx.notify();
                                    });
                                    syncs.push((bid, text_clone));
                                    msg = Some(format!("Reloaded {}", path.display()));
                                }
                            } else {
                                msg = Some(format!(
                                    "{} changed on disk (buffer has unsaved changes)",
                                    path.display()
                                ));
                            }
                        }
                    }
                    for (bid, text) in syncs {
                        self.sync_buffer_text(bid, text, cx);
                    }
                    if let Some(m) = msg {
                        self.set_status(m, cx);
                    }
                }
                ServiceEvent::Removed(path) => {
                    self.set_status(format!("Removed {}", path.display()), cx);
                }
                ServiceEvent::Rescanned => {}
            }
        }
        self.refresh_files();
        self.refresh_stats();
        cx.notify();
    }

    fn find_or_create_buffer(
        &mut self,
        canon: &Path,
        cx: &mut Context<Self>,
    ) -> Result<usize, String> {
        if let Some(idx) = self
            .editors
            .iter()
            .position(|e| e.read(cx).buffer.path.as_deref() == Some(canon))
        {
            return Ok(idx);
        }
        if canon.is_dir() {
            return Err(format!("{} is a directory", canon.display()));
        }
        let (text, hash) = if canon.exists() {
            self.service.read_file(canon)?
        } else {
            // find-file on a new path: empty buffer, file written on save.
            (String::new(), orgpaper_service::fsio::hash_text(""))
        };
        let id = self.next_buffer_id;
        self.next_buffer_id += 1;
        let buffer = Buffer::from_file(id, canon.to_path_buf(), text, hash);
        let entity = self.make_editor(buffer, cx);
        self.editors.push(entity);
        Ok(self.editors.len() - 1)
    }

    /// Set the buffer shown by window `win_id` (no-op if unknown).
    fn set_leaf_buffer(&mut self, win_id: usize, buf_idx: usize) {
        if let Some(buf) = find_leaf_buf_mut(&mut self.win_tree, win_id) {
            *buf = buf_idx;
        }
    }

    /// Split the focused window, showing `buf_idx` in the new window
    /// (same buffer when `buf_idx` is the focused window's buffer).
    /// Returns the new window id.
    fn split_focused_with(
        &mut self,
        horizontal: bool,
        buf_idx: usize,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        // No fixed window count limit: refuse only when the new pane
        // would be too small to work in (roughly <15 columns wide
        // for side-by-side, <~4 lines tall for stacked splits).
        if let Some((pw, ph)) = self.focused_editor().read(cx).pane_size() {
            if horizontal && pw / 2.0 < 124.0 {
                self.set_status("Window too narrow to split right", cx);
                return None;
            }
            if !horizontal && ph / 2.0 < 110.0 {
                self.set_status("Window too short to split below", cx);
                return None;
            }
        }
        let focused = self.focused_leaf();
        let new_id = self.next_window_id;
        self.next_window_id += 1;
        if split_leaf(&mut self.win_tree, focused, horizontal, buf_idx, new_id) {
            self.win_focus = new_id;
            self.ensure_pane_editors(cx);
            Some(new_id)
        } else {
            None
        }
    }

    /// Show a buffer in a window: focus its window if shown, replace
    /// a lone scratch window, else split the focused window to the
    /// right. The buffer list keeps every opened buffer (Emacs model).
    fn display_buffer(&mut self, buf_idx: usize, cx: &mut Context<Self>) {
        if let Some(w) = self.window_of_buffer(buf_idx) {
            self.win_focus = w;
            self.ensure_pane_editors(cx);
            return;
        }
        let leaves = self.leaves();
        if leaves.len() == 1 {
            let sole_buf = leaves[0].1;
            if self.editors[sole_buf].read(cx).buffer.is_scratch() {
                let win = leaves[0].0;
                self.set_leaf_buffer(win, buf_idx);
                self.win_focus = win;
                self.ensure_pane_editors(cx);
                return;
            }
        }
        if self.split_focused_with(true, buf_idx, cx).is_none() {
            let win = self.focused_leaf();
            self.set_leaf_buffer(win, buf_idx);
            self.win_focus = win;
            self.ensure_pane_editors(cx);
        }
    }

    pub fn open_file(&mut self, path: &Path, search: Option<SearchOption>, cx: &mut Context<Self>) {
        let canon = canon_or(path.to_path_buf());
        if canon.is_dir() {
            self.show_dir_in_files(&canon, cx);
            return;
        }
        let buf_idx = match self.find_or_create_buffer(&canon, cx) {
            Ok(i) => i,
            Err(e) => {
                self.set_status(e, cx);
                return;
            }
        };
        self.display_buffer(buf_idx, cx);
        self.jump_to_search(&search, cx);
        self.expand_dirs_to(&canon);
        self.touch_recent(canon);
        self.refresh_stats();
        cx.notify();
    }

    fn jump_to_search(&mut self, search: &Option<SearchOption>, cx: &mut Context<Self>) {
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

    /// Open a file by replacing the focused window's buffer (plain click /
    /// FindFile semantics). The replaced buffer stays in the buffer list
    /// (dirty or not), so replacing never loses unsaved edits — the user
    /// reaches it again via Buffers / switch-to-buffer. Splits happen
    /// only on explicit request (menu, M-x, window hotkeys).
    pub fn open_file_replace(
        &mut self,
        path: &Path,
        search: Option<SearchOption>,
        cx: &mut Context<Self>,
    ) {
        let canon = canon_or(path.to_path_buf());
        if canon.is_dir() {
            self.show_dir_in_files(&canon, cx);
            return;
        }
        let buf_idx = match self.find_or_create_buffer(&canon, cx) {
            Ok(i) => i,
            Err(e) => {
                self.set_status(e, cx);
                return;
            }
        };
        if let Some(w) = self.window_of_buffer(buf_idx) {
            self.win_focus = w;
            self.ensure_pane_editors(cx);
            self.jump_to_search(&search, cx);
            cx.notify();
            return;
        }
        let win = self.focused_leaf();
        self.set_leaf_buffer(win, buf_idx);
        self.win_focus = win;
        self.ensure_pane_editors(cx);
        self.jump_to_search(&search, cx);
        self.expand_dirs_to(&canon);
        self.touch_recent(canon);
        self.refresh_stats();
        cx.notify();
    }

    fn expand_dirs_to(&mut self, path: &Path) {
        // Only within the currently shown Files root: opening a file
        // elsewhere must not silently switch the Files directory.
        let root = self.files_root();
        let path = self.tree_display_path(path);
        let mut cur = root.clone();
        if let Ok(rel) = path.strip_prefix(&root) {
            for comp in rel
                .components()
                .take(rel.components().count().saturating_sub(1))
            {
                cur.push(comp.as_os_str());
                self.expanded_dirs.insert(cur.clone());
            }
        }
    }

    fn touch_recent(&mut self, path: PathBuf) {
        self.recent.retain(|p| p != &path);
        self.recent.insert(0, path);
        self.recent.truncate(10);
    }

    /// Open `path` in a new window split from the focused one:
    /// `horizontal=true` splits to the right, `false` below.
    fn open_in_split(&mut self, path: &Path, horizontal: bool, cx: &mut Context<Self>) {
        let canon = canon_or(path.to_path_buf());
        if canon.is_dir() {
            self.show_dir_in_files(&canon, cx);
            return;
        }
        let buf_idx = match self.find_or_create_buffer(&canon, cx) {
            Ok(i) => i,
            Err(e) => {
                self.set_status(e, cx);
                return;
            }
        };
        if self.focused_editor().read(cx).buffer.is_scratch() {
            let win = self.focused_leaf();
            self.set_leaf_buffer(win, buf_idx);
            self.ensure_pane_editors(cx);
            return;
        }
        if self.split_focused_with(horizontal, buf_idx, cx).is_none() {
            let win = self.focused_leaf();
            self.set_leaf_buffer(win, buf_idx);
            self.ensure_pane_editors(cx);
        }
    }

    fn focus_pane(&mut self, win_id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if leaf_buf_of(&self.win_tree, win_id).is_none() {
            return;
        }
        self.agenda.focused = false;
        self.win_focus = win_id;
        self.ensure_pane_editors(cx);
        let handle = self.pane_editor_for(win_id).read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Focus the leaf `delta` positions after the focused one (wraps).
    fn focus_window_by(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        let leaves = self.leaves();
        if leaves.is_empty() {
            return;
        }
        let cur = leaves
            .iter()
            .position(|(id, _)| *id == self.focused_leaf())
            .unwrap_or(0);
        let n = leaves.len() as i32;
        let next = leaves[(cur as i32 + delta).rem_euclid(n) as usize].0;
        self.focus_pane(next, window, cx);
    }

    /// next-buffer / previous-buffer (C-x <right>/<left>): switch
    /// the focused window to the next/previous buffer in the
    /// buffer list (Emacs `next-buffer` semantics — buffers, not
    /// windows; `other-window` on C-x o covers panes). The buffer
    /// changes in the current window only: when the target buffer
    /// is already shown in another window, focus stays here and
    /// this window shows it too (explicit switch-to-buffer is the
    /// command that jumps to the window showing a buffer).
    fn cycle_buffer(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = next_buffer_index(self.focused_buffer_idx(), self.editors.len(), delta)
        else {
            return;
        };
        if idx == self.focused_buffer_idx() {
            return;
        }
        self.agenda.focused = false;
        let win = self.focused_leaf();
        self.set_leaf_buffer(win, idx);
        self.win_focus = win;
        self.ensure_pane_editors(cx);
        self.focus_editor_view(window, cx);
        cx.notify();
    }

    fn switch_to_buffer(&mut self, buf_idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(w) = self.window_of_buffer(buf_idx) {
            self.focus_pane(w, window, cx);
            return;
        }
        let win = self.focused_leaf();
        self.set_leaf_buffer(win, buf_idx);
        self.win_focus = win;
        self.ensure_pane_editors(cx);
        self.focus_editor_view(window, cx);
        cx.notify();
    }

    fn focus_editor_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.focused_editor().read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn kill_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let buf_idx = self.focused_buffer_idx();
        self.kill_buffer_by_index(buf_idx, window, cx);
    }

    fn kill_buffer_by_index(
        &mut self,
        buf_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if buf_idx >= self.editors.len() {
            return;
        }
        let (is_scratch, dirty) = {
            let b = &self.editors[buf_idx].read(cx).buffer;
            (b.is_scratch(), b.is_dirty())
        };
        if !is_scratch && dirty {
            self.pending_kill_buffer = Some(buf_idx);
            self.open_confirm(
                "Save modified buffer? (s)ave (d)iscard (c)ancel",
                "kill-buffer",
                window,
                cx,
            );
            return;
        }
        self.remove_buffer(buf_idx, cx);
        self.focus_editor_view(window, cx);
    }

    fn remove_buffer(&mut self, buf_idx: usize, cx: &mut Context<Self>) {
        if buf_idx >= self.editors.len() {
            return;
        }
        let dead_id = self.editors[buf_idx].read(cx).buffer.id;
        self.editors.remove(buf_idx);
        if self.editors.is_empty() {
            let id = self.next_buffer_id;
            self.next_buffer_id += 1;
            let scratch = Buffer::new_scratch(id);
            let entity = self.make_editor(scratch, cx);
            self.editors.push(entity);
            let win = self.leaves().first().map(|(w, _)| *w).unwrap_or(0);
            self.win_tree = WinNode::Leaf { id: win, buf: 0 };
            self.win_focus = win;
            self.pane_editors.clear();
            return;
        }
        let replacement = buf_idx.min(self.editors.len() - 1);
        for_each_leaf_mut(&mut self.win_tree, &mut |buf| {
            if *buf > buf_idx {
                *buf -= 1;
            } else if *buf == buf_idx {
                *buf = replacement;
            }
        });
        self.pane_editors
            .retain(|_, e| e.read(cx).buffer.id != dead_id);
        let leaves = self.leaves();
        if !leaves.iter().any(|(id, _)| *id == self.win_focus) {
            self.win_focus = leaves.first().map(|(id, _)| *id).unwrap_or(0);
        }
        self.ensure_pane_editors(cx);
    }

    /// Remove a window only; its buffer stays in the buffer list.
    /// Focus moves to the next window in traversal order.
    fn close_pane(&mut self, win_id: usize, cx: &mut Context<Self>) {
        let leaves = self.leaves();
        if leaves.len() <= 1 {
            return;
        }
        let Some(idx) = leaves.iter().position(|(id, _)| *id == win_id) else {
            return;
        };
        let was_focused = self.focused_leaf() == win_id;
        if !remove_leaf(&mut self.win_tree, win_id) {
            return;
        }
        self.pane_editors.remove(&win_id);
        self.line_numbers_local.remove(&win_id);
        if was_focused {
            let now = self.leaves();
            let next = now.get(idx).or_else(|| now.last()).map(|(id, _)| *id);
            if let Some(next) = next {
                self.win_focus = next;
            }
        }
        self.ensure_pane_editors(cx);
        cx.notify();
    }

    fn any_dirty_file_buffer(&self, cx: &Context<Self>) -> bool {
        self.editors
            .iter()
            .any(|e| !e.read(cx).buffer.is_scratch() && e.read(cx).buffer.is_dirty())
    }

    fn save_all_dirty(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        for ed in self.editors.clone() {
            let needs = !ed.read(cx).buffer.is_scratch() && ed.read(cx).buffer.is_dirty();
            if needs {
                let bid = ed.read(cx).buffer.id;
                let hash = ed.update(cx, |e, _| e.save())?;
                if let Some(h) = hash {
                    self.sync_buffer_saved(bid, h, cx);
                }
            }
        }
        Ok(())
    }

    /// Start dragging the divider between children `index - 1` and
    /// `index` of the split at `path`. Weights and the container's
    /// pixel length are snapshotted from the last paint so the drag
    /// math stays stable while the layout moves under the pointer.
    #[allow(clippy::too_many_arguments)]
    fn begin_split_drag(
        &mut self,
        path: Vec<usize>,
        index: usize,
        horizontal: bool,
        w_prev: f32,
        w_next: f32,
        total_weight: f32,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let bounds = self.split_bounds.borrow().get(&path).cloned();
        let Some(bounds) = bounds else { return };
        let (start, container_len) = if horizontal {
            (f32::from(pos.x), f32::from(bounds.size.width))
        } else {
            (f32::from(pos.y), f32::from(bounds.size.height))
        };
        if container_len <= 0.0 {
            return;
        }
        self.split_drag = Some(SplitDrag {
            path,
            index,
            horizontal,
            start,
            w_prev,
            w_next,
            total_weight,
            container_len,
        });
        cx.notify();
    }

    fn resize_focused(&mut self, vertical: bool, delta: i32, cx: &mut Context<Self>) {
        // Height resize adjusts stacked (non-horizontal) splits;
        // width resize adjusts side-by-side splits. One step is
        // roughly one line of height / a few columns of width.
        let step = if vertical { 0.08 } else { 0.04 } * delta as f32;
        let focused = self.focused_leaf();
        if resize_path(&mut self.win_tree, focused, !vertical, step) {
            cx.notify();
        } else {
            self.set_status("No split to resize", cx);
        }
    }

    fn balance_windows(&mut self, cx: &mut Context<Self>) {
        balance_node(&mut self.win_tree);
        cx.notify();
    }

    /// True when the file changed on disk since it was visited or
    /// last saved (external edit), for the buffer behind `ed`.
    fn buffer_changed_on_disk(&self, path: &Path, saved_hash: Option<u64>) -> bool {
        match saved_hash {
            Some(h) => path.is_file() && self.service.disk_hash(path) != Some(h),
            None => false,
        }
    }

    fn save_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        if ed.read(cx).buffer.path.is_none() {
            self.open_find_file(MiniMode::SaveAs, "Write file: ", window, cx);
            return;
        }
        let bid = ed.read(cx).buffer.id;
        self.save_buffer_by_id(bid, window, cx);
    }

    /// Save one buffer by id, with the external-change y/r/n prompt
    /// (regardless of dirty state).
    fn save_buffer_by_id(&mut self, bid: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = self
            .editors
            .iter()
            .find(|e| e.read(cx).buffer.id == bid)
            .cloned()
        else {
            self.set_status("Buffer gone", cx);
            return;
        };
        if ed.read(cx).buffer.path.is_none() {
            self.open_find_file(MiniMode::SaveAs, "Write file: ", window, cx);
            return;
        }
        let (saved_path, name, changed) = {
            let b = &ed.read(cx).buffer;
            (
                b.path.clone(),
                b.display_name(),
                b.path
                    .as_deref()
                    .map(|p| self.buffer_changed_on_disk(p, b.saved_hash))
                    .unwrap_or(false),
            )
        };
        // Missing parent directory (e.g. C-x C-f on a new file in a
        // directory that does not exist yet): offer to create it
        // instead of failing the save with an io error (Emacs
        // `basic-save-buffer` does the same).
        if let Some(dir) = saved_path
            .as_deref()
            .and_then(|p| self.service.missing_parent_dir(p))
        {
            self.pending_confirm = Some(ConfirmKind::CreateDirForSave { bid });
            self.open_confirm_yn(
                &format!(
                    "Directory {} does not exist; create it? (y or n) ",
                    dir.display()
                ),
                window,
                cx,
            );
            return;
        }
        // External-change confirmation (never silently overwrite),
        // whether or not this buffer has unsaved edits.
        if changed {
            self.pending_confirm = Some(ConfirmKind::SaveAnyway { bid });
            self.open_confirm_yn(
                &format!(
                    "{name} changed on disk; really edit the buffer? (y, n, r or {}) ",
                    confirm_help_key(self.keymap.profile())
                ),
                window,
                cx,
            );
            return;
        }
        match ed.update(cx, |e, _| e.save()) {
            Ok(hash) => {
                if let Some(h) = hash {
                    self.sync_buffer_saved(bid, h, cx);
                }
                // Re-resolve spell languages from the now-saved header
                // (and reload config when the saved file is init.org,
                // which sets its own status).
                let is_init = saved_path
                    .as_deref()
                    .map(|p| self.saved_path_is_init(p))
                    .unwrap_or(false);
                self.after_saved_path(saved_path.as_deref(), cx);
                if !is_init {
                    self.set_status("Saved", cx);
                }
            }
            Err(e) => {
                self.set_status(e, cx);
            }
        }
    }

    /// y/n(/r) confirmation prompt: no candidate list — answers are
    /// single keypresses (y/n/r, help on C-h), Emacs read-key style.
    fn open_confirm_yn(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm_help = false;
        self.open_minibuffer(MiniMode::Confirm, prompt, Vec::new(), window, cx);
    }

    /// Write buffer `bid` to `path` and adopt it as the buffer's file
    /// (write-file completion). Errors are echoed, never swallowed.
    fn write_buffer_to(&mut self, bid: usize, path: &Path, cx: &mut Context<Self>) {
        let canon = canon_or(path.to_path_buf());
        let Some(ed) = self
            .editors
            .iter()
            .find(|e| e.read(cx).buffer.id == bid)
            .cloned()
        else {
            self.set_status("Buffer gone", cx);
            return;
        };
        let text = ed.read(cx).buffer.text.clone();
        match self.service.write_file(&canon, &text, None) {
            Ok(hash) => {
                let p2 = canon.clone();
                ed.update(cx, |e, ecx| {
                    e.buffer.path = Some(p2);
                    e.buffer.mark_saved(hash);
                    ecx.notify();
                });
                self.sync_buffer_saved(bid, hash, cx);
                self.touch_recent(canon.clone());
                self.refresh_files();
                // Re-resolve spell languages from the saved header
                // (init.org reload inside sets its own status).
                let is_init = self.saved_path_is_init(&canon);
                self.after_saved_path(Some(&canon), cx);
                if !is_init {
                    self.set_status(format!("Saved {}", canon.display()), cx);
                }
            }
            Err(err) => self.set_status(err.to_string(), cx),
        }
    }

    // -- minibuffer ------------------------------------------------------------

    fn open_minibuffer(
        &mut self,
        mode: MiniMode,
        prompt: &str,
        candidates: Vec<Candidate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Opening the minibuffer consumes any key prefix: a stale
        // `C-c` pending chord would otherwise repaint the which-key
        // popup over the minibuffer after the idle delay.
        self.keymap.reset();
        self.clear_which_state();
        let frecency = self.service.frecency_snapshot();
        self.minibuffer.update(cx, |mb, mcx| {
            mb.set_frecency(frecency);
            mb.open(mode, prompt.to_string(), candidates, window, mcx);
        });
    }

    /// Open a text prompt that resolves dates, with the live
    /// timestamp chip enabled (schedule/deadline/goto prompts).
    fn open_date_text_prompt(&mut self, prompt: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_minibuffer(MiniMode::TextPrompt, prompt, Vec::new(), window, cx);
        let today = self.service.today();
        self.minibuffer
            .update(cx, |mb, mcx| mb.set_date_today(Some(today), mcx));
    }

    /// `SCHEDULED Date+time [2026-12-16]: ` prompt label; the
    /// bracket shows the slot's current date when one exists.
    fn planning_prompt_label(slot: &str, current: Option<&str>) -> String {
        match current {
            Some(d) => format!("{slot} Date+time [{d}]: "),
            None => format!("{slot} Date+time: "),
        }
    }

    /// Current SCHEDULED/DEADLINE date (`YYYY-MM-DD`) of the entry
    /// at the editor caret, for the planning prompt label.
    fn editor_planning_date(&self, which: &WhichPlanning, cx: &App) -> Option<String> {
        let ed = self.focused_editor();
        let (text, caret, path) = {
            let e = ed.read(cx);
            (
                e.buffer.text.clone(),
                e.buffer.cursor(),
                e.buffer
                    .path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("scratch.org")),
            )
        };
        let eff_cfg = self.service.effective_core_config(&path, &text);
        let entries = orgpaper_core::model::parse_entries(&text, &path, &eff_cfg);
        let entry = entries.iter().rfind(|e| e.start <= caret)?;
        let ts = match which {
            WhichPlanning::Scheduled => &entry.scheduled,
            WhichPlanning::Deadline => &entry.deadline,
        };
        ts.as_ref().map(|t| t.date.clone())
    }

    fn close_minibuffer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.minibuffer.update(cx, |mb, mcx| mb.close(mcx));
        self.pending_inspector = None;
        self.pending_create = None;
        self.pending_make_directory = false;
        self.pending_structure_template = false;
        self.pending_emphasize = false;
        self.minibuffer_ctrl_x_pending = false;
        self.confirm_help = false;
        self.focus_editor_view(window, cx);
    }

    /// Ask for a new file/folder name inside `parent` (trailing `/`
    /// creates a folder). Used by the Files `+` hover button and the
    /// context-menu "New file or folder…" item.
    fn prompt_create_in(&mut self, parent: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_create = Some(parent.clone());
        let label = parent
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| parent.display().to_string());
        self.open_minibuffer(
            MiniMode::TextPrompt,
            &format!("New in {label}/ (end with / for folder): "),
            Vec::new(),
            window,
            cx,
        );
    }

    /// Move a sidebar path to the trash, closing its buffer first when
    /// one is open (dirty buffers are refused with a status hint).
    fn trash_sidebar_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let canon = canon_or(path.to_path_buf());
        if let Some(idx) = self
            .editors
            .iter()
            .position(|e| e.read(cx).buffer.path.as_deref() == Some(canon.as_path()))
        {
            if self.editors[idx].read(cx).buffer.is_dirty() {
                self.set_status("Close the modified buffer before deleting", cx);
                return;
            }
            self.kill_buffer_by_index(idx, window, cx);
        }
        match self.service.trash(path) {
            Ok(()) => {
                self.set_status(format!("Moved to trash: {}", path.display()), cx);
                self.refresh_files();
                cx.notify();
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    /// Expand `dir` and every ancestor up to the Files root.
    fn expand_dir_chain(&mut self, dir: &Path) {
        let root = self.files_root();
        let mut cur = self.tree_display_path(dir);
        loop {
            self.expanded_dirs.insert(cur.clone());
            if cur == root {
                break;
            }
            match cur.parent() {
                Some(p) if p.starts_with(&root) => cur = p.to_path_buf(),
                _ => break,
            }
        }
    }

    fn open_confirm(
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

    fn find_candidates_in(&self, dir: &Path, partial: &str) -> Vec<Candidate> {
        build_find_candidates(&self.service, dir, partial)
    }

    /// Backwards-compatible alias used by older call sites.
    fn file_candidates(&self, dir: &Path) -> Vec<Candidate> {
        self.find_candidates_in(dir, "")
    }

    /// Starting directory for C-x C-f: the active buffer's folder, or
    /// the configured `find_file_dir` (default $HOME) for buffers
    /// without a file path.
    fn set_find_base(&mut self, dir: PathBuf) {
        self.find_base_dir = dir.clone();
        if let Ok(mut g) = self.find_base_shared.lock() {
            *g = dir;
        }
    }

    fn find_start_dir(&self, cx: &Context<Self>) -> PathBuf {
        let ed = self.focused_editor();
        if let Some(p) = ed.read(cx).buffer.path.clone() {
            if let Some(parent) = p.parent() {
                return self.tree_display_path(parent);
            }
        }
        lex_abs(&self.service.config().find_file_dir)
    }

    fn find_input_for_dir(dir: &Path) -> String {
        let disp = crate::nav::display_home_path(dir, &dirs_home());
        if disp.ends_with('/') {
            disp
        } else {
            format!("{disp}/")
        }
    }

    fn open_find_file(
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
    fn refresh_find_candidates_now(&mut self, cx: &mut Context<Self>) {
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
    fn enter_find_dir(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let dir = lex_abs(dir);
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
    fn find_file_tab(&mut self, cx: &mut Context<Self>) {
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
    fn find_file_kill_component(&mut self, cx: &mut Context<Self>) {
        let input = self.minibuffer.read(cx).state.input.clone();
        let new_input = crate::nav::kill_path_component(&input);
        self.minibuffer.update(cx, |mb, mcx| {
            mb.set_input_text(new_input, false);
            mcx.notify();
        });
        self.refresh_find_candidates_now(cx);
    }

    /// `M-x org-paper-show-init-example`: show a freshly rendered
    /// example settings document in a split to the right. The example
    /// is the default config, not the user's current values: the real
    /// init.org is opened from the modeline menu. It is a scratch-like
    /// buffer with no file: saving it prompts for a file
    /// (write-file), like any other scratch buffer.
    fn show_init_example(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = orgpaper_service::config::render_init_org(&AppConfig::default());
        let id = self.next_buffer_id;
        self.next_buffer_id += 1;
        let buffer = Buffer::new_named_scratch(id, "init.org (example)".to_string(), text);
        let entity = self.make_editor(buffer, cx);
        self.editors.push(entity);
        let idx = self.editors.len() - 1;
        if self.split_focused_with(true, idx, cx).is_none() {
            let win = self.focused_leaf();
            self.set_leaf_buffer(win, idx);
            self.win_focus = win;
            self.ensure_pane_editors(cx);
        }
        self.focus_editor_view(window, cx);
        cx.notify();
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Title is the command name (find-file), the annotation
        // carries the description; matching considers both (like
        // Emacs `M-x`), in either profile.
        use crate::keymap::cmd_info;
        let profile = self.keymap.profile();
        let mut seen: Vec<Cmd> = Vec::new();
        let mut cands: Vec<Candidate> = Vec::new();
        for (seq, cmd) in self.keymap.bindings_list() {
            if seen.contains(&cmd) {
                continue;
            }
            seen.push(cmd);
            let keys = seq
                .iter()
                .map(|c| chord_display_for(c, profile))
                .collect::<Vec<_>>()
                .join(" ");
            let (name, desc) = cmd_info(cmd);
            cands.push(Candidate::new(
                format!("{name} ({keys})"),
                desc,
                Payload::Command(name.to_string()),
            ));
        }
        cands.push(Candidate::new(
            "rename-file",
            "Rename this buffer's file (disk + buffer)",
            Payload::Command("rename-file".into()),
        ));
        cands.push(Candidate::new(
            "make-directory",
            "Create directory (including parents)",
            Payload::Command("make-directory".into()),
        ));
        for (name, desc) in [
            ("org-insert-heading", "Insert heading"),
            ("org-insert-subheading", "Insert subheading"),
            ("org-insert-todo-heading", "Insert TODO heading"),
            ("org-promote-subtree", "Promote subtree"),
            ("org-demote-subtree", "Demote subtree"),
            ("org-move-subtree-up", "Move subtree up"),
            ("org-move-subtree-down", "Move subtree down"),
            ("org-insert-item", "Insert list item"),
            ("org-insert-link", "Insert link"),
            ("org-time-stamp", "Insert active timestamp"),
            ("org-time-stamp-inactive", "Insert inactive timestamp"),
            (
                "org-insert-structure-template",
                "Insert structure template (src/quote/comment)",
            ),
            (
                "org-table-create-or-convert-from-region",
                "Create/convert table",
            ),
            ("org-footnote-new", "New footnote"),
            ("org-insert-drawer", "Insert drawer"),
            ("org-emphasize", "Emphasize region/word"),
            ("org-table-insert-row", "Insert table row"),
            ("org-table-kill-row", "Delete table row"),
            ("org-table-insert-column", "Insert table column"),
            ("org-table-delete-column", "Delete table column"),
            ("org-table-recalculate", "Recalculate current row"),
            ("org-table-calc-current-TBLFM", "Apply this #+TBLFM line"),
            ("org-ctrl-c-ctrl-c", "Contextual command at point"),
            ("org-ctrl-c-star", "Recalculate row or toggle heading"),
            ("org-toggle-heading", "Toggle heading at point"),
            ("org-capture", "Capture"),
            ("org-open-at-point", "Open link at point"),
            ("org-copy-link-address", "Copy link address"),
            ("org-cycle", "Fold/unfold at point (TAB)"),
            (
                "spell-change-languages",
                "Change spellcheck languages for this buffer",
            ),
            ("spell-toggle", "Toggle spellcheck for this buffer"),
            ("files-open", "Open file in editor"),
            ("files-open-externally", "Open file externally"),
            ("files-open-in-split-below", "Open file in split below"),
            ("files-open-in-split-right", "Open file in split right"),
            ("files-open-in-files", "Open folder in Files"),
            ("files-open-in-file-manager", "Reveal in file manager"),
            ("files-new", "New file or directory"),
            ("files-cut", "Cut file"),
            ("files-copy", "Copy file"),
            ("files-paste", "Paste file"),
            ("files-duplicate", "Duplicate file"),
            ("files-copy-path", "Copy path"),
            ("files-move-to-trash", "Move to trash"),
        ] {
            cands.push(Candidate::new(
                name,
                desc,
                Payload::Command(name.to_string()),
            ));
        }
        cands.push(Candidate::new(
            "search-entries",
            "Search entries by heading",
            Payload::Command("search-entries".to_string()),
        ));
        cands.push(Candidate::new(
            "org-paper-show-init-example",
            "Show example settings (init.org) in a split",
            Payload::Command("org-paper-show-init-example".to_string()),
        ));
        // Commands with no keybinding still belong in M-x: the
        // line-number toggles never have one, and the
        // agenda/sidebar/inspector toggles have one only when the
        // user set agenda_key/sidebar_key/inspector_key explicitly
        // (then they already appear above, with their keys, and are
        // not duplicated here).
        for cmd in palette_always_commands(&seen, profile) {
            let (name, desc) = cmd_info(cmd);
            cands.push(Candidate::new(
                name,
                desc,
                Payload::Command(name.to_string()),
            ));
        }
        cands.sort_by(|a, b| a.title.cmp(&b.title));
        self.open_minibuffer(
            MiniMode::Palette,
            profile.palette_prompt(),
            cands,
            window,
            cx,
        );
    }

    fn open_buffer_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cands: Vec<Candidate> = self
            .editors
            .iter()
            .enumerate()
            .map(|(_i, e)| {
                let b = &e.read(cx).buffer;
                Candidate::new(
                    b.display_name(),
                    if b.is_dirty() { "modified" } else { "" },
                    Payload::BufferId(b.id),
                )
            })
            .collect();
        let _ = cands.len();
        self.open_minibuffer(MiniMode::Buffers, "Switch to buffer: ", cands, window, cx);
    }

    fn open_search_entries(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Candidates are driven live by the search provider (title
        // search, or FTS body search for `b:` queries).
        let cands: Vec<Candidate> = self
            .service
            .search_entries("")
            .iter()
            .take(500)
            .map(|e| {
                Candidate::new(
                    e.title.clone(),
                    e.file
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    Payload::SearchEntry(e.file.clone(), e.start),
                )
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

    fn open_capture_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cands: Vec<Candidate> = self
            .service
            .config()
            .capture_templates
            .iter()
            .map(|t| {
                // No key hints: the template keys are not C-c
                // chords in this app, so annotating them as such
                // would only mislead.
                Candidate::new(t.name.clone(), "", Payload::CaptureKey(t.key.clone()))
            })
            .collect();
        if cands.is_empty() {
            self.set_status("No capture templates configured (see init.org)", cx);
            return;
        }
        self.open_minibuffer(MiniMode::Capture, "Capture: ", cands, window, cx);
    }

    fn capture_ctx(&self, cx: &mut Context<Self>) -> CaptureCtx {
        let ed = self.focused_editor();
        let (a, b) = ed.read(cx).buffer.selection_range();
        let initial = ed.read(cx).buffer.text[a..b].to_string();
        let file = ed.read(cx).buffer.path.clone();
        let base_dir = file
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()));
        // Link-at-point context (the GUI subset of org-store-link).
        let link = ed.update(cx, |e, _| e.link_context_at_caret()).map(|lc| {
            let desc = lc.description.clone().unwrap_or_default();
            let annotation = if desc.is_empty() {
                format!("[[{}]]", lc.raw_target)
            } else {
                format!("[[{}][{}]]", lc.raw_target, desc)
            };
            CaptureLink {
                content: if desc.is_empty() {
                    lc.raw_target.clone()
                } else {
                    desc.clone()
                },
                literal: annotation.clone(),
                annotation,
                raw_target: lc.raw_target,
                description: desc,
            }
        });
        let mut link_keywords: HashMap<String, String> = HashMap::new();
        if let Some(l) = &link {
            link_keywords.insert("link".into(), l.raw_target.clone());
            link_keywords.insert("description".into(), l.description.clone());
            link_keywords.insert("annotation".into(), l.annotation.clone());
        }
        // Kill-ring head + system clipboard snapshots, taken once.
        let kill_ring_head = ed.update(cx, |e, ecx| e.kill_ring_head(ecx));
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        // Property names in this buffer, for `%^{PROP}p` completions.
        let mut property_completions: Vec<String> = Vec::new();
        for line in ed.read(cx).buffer.text.lines() {
            let t = line.trim_start();
            if let Some(rest) = t.strip_prefix(':') {
                if let Some(key) = rest.split(':').next() {
                    let key = key.trim();
                    if !key.is_empty()
                        && key
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ' ')
                        && !property_completions.iter().any(|k| k == key)
                    {
                        property_completions.push(key.to_string());
                    }
                }
            }
        }
        CaptureCtx {
            now: Some(self.service.now_datetime()),
            initial,
            file,
            user: std::env::var("USER").unwrap_or_default(),
            prompt_answers: Default::default(),
            files: Default::default(),
            link,
            kill_ring_head,
            clipboard,
            link_keywords,
            property_completions,
            base_dir,
        }
    }

    fn capture_prompt_label(prompt: &PromptRequest) -> String {
        if matches!(prompt.kind, PromptKind::Date { .. }) {
            "Date (YYYY-MM-DD): ".to_string()
        } else {
            format!("{}: ", prompt.label)
        }
    }

    fn do_capture(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let ctx = self.capture_ctx(cx);
        match self.service.capture_expand(key, &ctx) {
            Ok(expanded) if !expanded.prompts.is_empty() => {
                let first = expanded.prompts[0].clone();
                self.pending_capture = Some(PendingCapture {
                    key: key.to_string(),
                    ctx,
                    prompts: expanded.prompts.into_iter().collect(),
                });
                self.open_minibuffer(
                    MiniMode::TextPrompt,
                    &Self::capture_prompt_label(&first),
                    Vec::new(),
                    window,
                    cx,
                );
            }
            Ok(_) => self.finish_capture(key, ctx, window, cx),
            Err(e) => self.set_status(e, cx),
        }
    }

    fn finish_capture(
        &mut self,
        key: &str,
        ctx: CaptureCtx,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.service.capture_add(Some(key), None, None, None, ctx) {
            Ok((path, cursor)) => {
                self.open_file(&path, None, cx);
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| {
                    e.buffer.collapse(cursor.min(e.buffer.text.len()));
                    ecx.notify();
                });
                self.focus_editor_view(window, cx);
                self.set_status(format!("Captured into {}", path.display()), cx);
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    fn do_archive(&mut self, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        let Some(path) = ed.read(cx).buffer.path.clone() else {
            self.set_status("Cannot archive the scratch buffer", cx);
            return;
        };
        let caret = ed.read(cx).buffer.cursor();
        // Save first so the archive sees the current text.
        if ed.read(cx).buffer.is_dirty() {
            if let Err(e) = ed.update(cx, |e, _| e.save()) {
                self.set_status(e, cx);
                return;
            }
        }
        let entries = self.service.all_entries();
        let Some(entry) = entries
            .iter()
            .rev()
            .find(|e| e.file == crate::workspace::canon_or(path.clone()) && e.start <= caret)
            .cloned()
        else {
            // Fall back: parse the buffer text directly.
            let text = ed.read(cx).buffer.text.clone();
            let parsed =
                orgpaper_core::model::parse_entries(&text, &path, &self.service.core_config());
            match parsed.iter().rfind(|e| e.start <= caret) {
                Some(e) => {
                    let _ = e.start;
                }
                None => {
                    self.set_status("No entry at point", cx);
                    return;
                }
            }
            self.set_status("Use a saved file buffer for archive", cx);
            return;
        };
        match self
            .service
            .archive_entry(&path, entry.start, self.service.now())
        {
            Ok(archive) => {
                self.set_status(format!("Archived to {}", archive.display()), cx);
                if let Ok((text, hash)) = self.service.read_file(&path) {
                    let bid = ed.read(cx).buffer.id;
                    let text_clone = text.clone();
                    ed.update(cx, |e, ecx| {
                        e.buffer.reload(text, hash);
                        ecx.notify();
                    });
                    self.sync_buffer_text(bid, text_clone, cx);
                }
                self.refresh_stats();
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    fn do_refile_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        let Some(path) = ed.read(cx).buffer.path.clone() else {
            self.set_status("Cannot refile the scratch buffer", cx);
            return;
        };
        let caret = ed.read(cx).buffer.cursor();
        let text = ed.read(cx).buffer.text.clone();
        let parsed = orgpaper_core::model::parse_entries(&text, &path, &self.service.core_config());
        let Some(entry) = parsed.iter().rfind(|e| e.start <= caret) else {
            self.set_status("No entry at point", cx);
            return;
        };
        if ed.read(cx).buffer.is_dirty() {
            if let Err(e) = ed.update(cx, |e, _| e.save()) {
                self.set_status(e, cx);
                return;
            }
        }
        self.pending_refile = Some((path.clone(), entry.start, PathBuf::new()));
        self.pending_inspector = None;
        self.open_find_file(MiniMode::FindFile, "Refile to file: ", window, cx);
    }

    /// Second refile stage: choose the target heading from the
    /// destination file's headlines (fuzzy list), or type a name
    /// (empty = end of file).
    fn open_refile_heading_picker(
        &mut self,
        dest: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut cands = vec![Candidate::new(
            "(end of file)",
            dest.display().to_string(),
            Payload::RefileHeading(String::new()),
        )];
        let dest_c = canon_or(dest.to_path_buf());
        for e in self.service.all_entries() {
            if e.file == dest_c {
                let stars = "*".repeat(e.level.max(1));
                cands.push(Candidate::new(
                    format!("{stars} {}", e.title),
                    dest.display().to_string(),
                    Payload::RefileHeading(e.title.clone()),
                ));
            }
        }
        self.open_minibuffer(
            MiniMode::Palette,
            "Refile under heading: ",
            cands,
            window,
            cx,
        );
    }

    fn do_refile_finish(
        &mut self,
        dest: PathBuf,
        headline: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some((src, start, _)) = self.pending_refile.take() else {
            return;
        };
        match self
            .service
            .refile_entry(&src, start, &dest, headline.as_deref(), self.service.now())
        {
            Ok(()) => {
                self.set_status(format!("Refiled to {}", dest.display()), cx);
                for ed in self.editors.clone() {
                    let p = ed.read(cx).buffer.path.clone();
                    if p.as_deref() == Some(src.as_path()) || p.as_deref() == Some(dest.as_path()) {
                        if let Ok((text, hash)) = self.service.read_file(p.as_ref().unwrap()) {
                            let bid = ed.read(cx).buffer.id;
                            let text_clone = text.clone();
                            ed.update(cx, |e, ecx| {
                                e.buffer.reload(text, hash);
                                ecx.notify();
                            });
                            self.sync_buffer_text(bid, text_clone, cx);
                        }
                    }
                }
                self.refresh_stats();
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    fn apply_inspector_planning(
        &mut self,
        which: WhichPlanning,
        value: &str,
        cx: &mut Context<Self>,
    ) {
        let ed = self.focused_editor();
        let path = ed
            .read(cx)
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        let text = ed.read(cx).buffer.text.clone();
        let caret = ed.read(cx).buffer.cursor();
        let eff_cfg = self.service.effective_core_config(&path, &text);
        let entries = orgpaper_core::model::parse_entries(&text, &path, &eff_cfg);
        let Some(entry) = entries.iter().rfind(|e| e.start <= caret) else {
            self.set_status("No entry at point", cx);
            return;
        };
        let start = entry.start;
        let parsed_date = parse_date_input(value, self.service.today());
        let slot = match &parsed_date {
            DateInput::Date(d) => Slot::Set(TimestampData::simple(*d)),
            DateInput::Clear => Slot::Clear,
            DateInput::Invalid => {
                self.set_status(format!("Cannot parse date {value:?}"), cx);
                return;
            }
        };
        use orgcst::SlotPatch;
        let (sched, dead, closed) = match which {
            WhichPlanning::Scheduled => (slot, SlotPatch::Keep, SlotPatch::Keep),
            WhichPlanning::Deadline => (SlotPatch::Keep, slot, SlotPatch::Keep),
        };
        match orgpaper_core::ops::set_planning(&text, &eff_cfg, start, sched, dead, closed) {
            Ok(e) => {
                ed.update(cx, |e2, ecx| {
                    e2.buffer.apply_edited(&e, crate::buffer::Group::New);
                    ecx.notify();
                });
            }
            Err(e) => self.set_status(e.to_string(), cx),
        }
    }

    /// Quit flow shared by C-x C-c and the titlebar close button:
    /// confirm when file buffers are dirty, else quit. (Never call
    /// window.remove_window() from a mouse handler: removing the
    /// window mid-dispatch crashes GPUI.)
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.any_dirty_file_buffer(cx) {
            self.pending_quit = true;
            self.open_confirm(
                "Save modified buffers? (s)ave all (d)iscard (c)ancel",
                "quit",
                window,
                cx,
            );
        } else {
            cx.quit();
        }
    }

    fn exec_command(&mut self, cmd: Cmd, window: &mut Window, cx: &mut Context<Self>) {
        match cmd {
            Cmd::OpenFile => self.open_find_file(MiniMode::FindFile, "Find file: ", window, cx),
            Cmd::OpenDirectory => {
                self.open_find_file(MiniMode::FindDir, "Open directory: ", window, cx)
            }
            Cmd::SwitchBuffer => self.open_buffer_switcher(window, cx),
            Cmd::KillBuffer => self.kill_focused(window, cx),
            Cmd::Quit => self.request_quit(window, cx),
            Cmd::CommandPalette => self.open_palette(window, cx),
            Cmd::CycleTodo => {
                if self.agenda.focused && self.agenda.open {
                    self.exec_agenda_command(AgendaCommand::Todo, window, cx);
                } else if self.prefix_arg.is_some() {
                    // C-u C-c C-t: cycle with a forced note prompt.
                    self.prefix_arg = None;
                    self.cycle_todo_with_note_prompt(window, cx);
                } else {
                    let ed = self.focused_editor();
                    ed.update(cx, |e, ecx| e.cycle_todo_at_caret(ecx));
                    self.refresh_stats();
                }
            }
            Cmd::ClockToggle => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.clock_toggle_at_caret(ecx));
            }
            Cmd::InspectorScheduled => {
                if self.agenda.focused && self.agenda.open {
                    self.exec_agenda_command(AgendaCommand::Schedule, window, cx);
                    return;
                }
                self.pending_inspector = Some(WhichPlanning::Scheduled);
                let current = self.editor_planning_date(&WhichPlanning::Scheduled, cx);
                let label = Self::planning_prompt_label("SCHEDULED", current.as_deref());
                self.open_date_text_prompt(&label, window, cx);
            }
            Cmd::InspectorDeadline => {
                if self.agenda.focused && self.agenda.open {
                    self.exec_agenda_command(AgendaCommand::DeadlineCmd, window, cx);
                    return;
                }
                self.pending_inspector = Some(WhichPlanning::Deadline);
                let current = self.editor_planning_date(&WhichPlanning::Deadline, cx);
                let label = Self::planning_prompt_label("DEADLINE", current.as_deref());
                self.open_date_text_prompt(&label, window, cx);
            }
            Cmd::AgendaDispatch => {
                self.open_agenda_dispatcher(false, window, cx);
            }
            Cmd::AgendaList => self.open_agenda_view_key("a", false, window, cx),
            Cmd::TodoList => self.open_agenda_view_key("t", false, window, cx),
            Cmd::TodoListSelect => self.open_agenda_view_key("T", false, window, cx),
            Cmd::TagsView => self.open_agenda_view_key("m", false, window, cx),
            Cmd::TagsTodoView => self.open_agenda_view_key("M", false, window, cx),
            Cmd::SearchView => self.open_agenda_view_key("s", false, window, cx),
            Cmd::SearchTodoView => self.open_agenda_view_key("S", false, window, cx),
            Cmd::StuckProjects => self.open_agenda_view_key("#", false, window, cx),
            Cmd::OrgIdNew => self.exec_org_id_new(window, cx),
            Cmd::OrgIdGetCreate => self.exec_org_id(OrgIdMode::GetCreate, window, cx),
            Cmd::OrgIdCopy => self.exec_org_id(OrgIdMode::Copy, window, cx),
            Cmd::OrgIdGoto => self.exec_org_id_goto(window, cx),
            _ if cmd_to_agenda_command(cmd).is_some() => {
                let acmd = cmd_to_agenda_command(cmd).expect("checked");
                if self.agenda.open {
                    if !self.agenda.focused {
                        self.agenda.focused = true;
                    }
                    self.exec_agenda_command(acmd, window, cx);
                } else {
                    self.set_status("Agenda is not open", cx);
                }
            }
            Cmd::SidebarToggle => {
                self.sidebar_open = !self.sidebar_open;
                cx.notify();
            }
            Cmd::InspectorToggle => {
                self.inspector_open = !self.inspector_open;
                cx.notify();
            }
            Cmd::Save => self.save_focused(window, cx),
            Cmd::SaveAs => self.open_find_file(MiniMode::SaveAs, "Write file: ", window, cx),
            Cmd::Undo => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.do_undo(ecx));
            }
            Cmd::Redo => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.do_redo(ecx));
            }
            Cmd::Abort => {
                if self.agenda_menu.is_some() {
                    // C-g/Esc closes the context menu only.
                    self.close_agenda_menu();
                    cx.notify();
                } else if self.agenda.focused && self.agenda.open {
                    // C-g cancels a pending panel prefix; it never
                    // closes the panel (q/x do). Idle: no-op.
                    self.agenda.pending = None;
                    self.agenda.digit_arg = None;
                    cx.notify();
                } else if self.search_active {
                    // C-g during isearch: restore the starting point.
                    let origin = self.search_origin;
                    self.finish_search(cx);
                    let ed = self.focused_editor();
                    ed.update(cx, |e, ecx| {
                        e.buffer.collapse(origin);
                        e.clear_mark(ecx);
                    });
                    cx.notify();
                } else if self.minibuffer.read(cx).is_open() {
                    // Cancelling a prompt cancels its pending action too.
                    self.pending_confirm = None;
                    self.close_minibuffer(window, cx);
                } else {
                    let ed = self.focused_editor();
                    ed.update(cx, |e, ecx| {
                        e.table_exit(ecx);
                        if e.mark_active() {
                            e.clear_mark(ecx);
                        }
                    });
                    self.keymap.reset();
                    cx.notify();
                }
            }
            Cmd::FocusToggle => {
                self.focus_mode = !self.focus_mode;
                cx.notify();
            }
            Cmd::NextBuffer => {
                self.cycle_buffer(1, window, cx);
            }
            Cmd::PrevBuffer => {
                self.cycle_buffer(-1, window, cx);
            }
            Cmd::Capture => self.open_capture_picker(window, cx),
            Cmd::Refile => {
                if self.agenda.focused && self.agenda.open {
                    self.exec_agenda_command(AgendaCommand::Refile, window, cx);
                } else {
                    self.do_refile_start(window, cx);
                }
            }
            Cmd::Archive => {
                if self.agenda.focused && self.agenda.open {
                    self.exec_agenda_command(AgendaCommand::ArchiveCmd, window, cx);
                } else {
                    self.do_archive(cx);
                }
            }
            Cmd::SelectAll => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.select_all_cmd(ecx));
            }
            Cmd::ExchangeMark => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.exchange_mark(ecx));
            }
            Cmd::OtherWindow => {
                self.focus_window_by(1, window, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::OtherWindow);
            }
            Cmd::PrevWindow => {
                self.focus_window_by(-1, window, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::OtherWindow);
            }
            Cmd::DeleteOtherWindows => {
                let buf = self.focused_buffer_idx();
                let win = self.focused_leaf();
                self.win_tree = WinNode::Leaf { id: win, buf };
                self.win_focus = win;
                self.pane_editors.clear();
                self.focus_editor_view(window, cx);
                cx.notify();
            }
            Cmd::DeleteWindow => {
                if self.leaves().len() <= 1 {
                    self.set_status("Only one window", cx);
                } else {
                    let win = self.focused_leaf();
                    self.close_pane(win, cx);
                    let next = self.focused_leaf();
                    self.focus_pane(next, window, cx);
                }
            }
            Cmd::EnlargeWindow => {
                self.resize_focused(true, 1, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::Resize);
            }
            Cmd::ShrinkWindow => {
                self.resize_focused(true, -1, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::Resize);
            }
            Cmd::EnlargeWindowHorizontally => {
                self.resize_focused(false, 1, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::Resize);
            }
            Cmd::ShrinkWindowHorizontally => {
                self.resize_focused(false, -1, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::Resize);
            }
            Cmd::BalanceWindows => {
                self.balance_windows(cx);
                // Not repeatable (Emacs repeat map has no +).
                self.repeat_mode = false;
                self.repeat_cmd = None;
                self.repeat_kind = None;
            }
            Cmd::ShowInitExample => self.show_init_example(window, cx),
            Cmd::LineNumberMode => {
                let win = self.focused_leaf();
                let cur = self.line_numbers_local.get(&win).copied().unwrap_or(false);
                self.line_numbers_local.insert(win, !cur);
                self.apply_line_numbers(cx);
                cx.notify();
            }
            Cmd::GlobalLineNumberMode => {
                self.line_numbers_global = !self.line_numbers_global;
                self.apply_line_numbers(cx);
                cx.notify();
            }
            // Not trie bindings (contextual intercepts run first);
            // these name the actions the contextual sequences run
            // per context. Dispatched only if reached directly.
            Cmd::TableRecalculate => self.recalc_row_from_context(cx),
            Cmd::CalcCurrentTblfm => self.recalc_line_from_context(cx),
            Cmd::ToggleHeading => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.toggle_heading_at_caret(ecx));
            }
            Cmd::SplitWindowBelow => {
                // Same buffer in both windows (Emacs split-window-below);
                // the user then opens another buffer there via C-x C-f
                // or the Files sidebar.
                let buf = self.focused_buffer_idx();
                if self.split_focused_with(false, buf, cx).is_some() {
                    self.focus_editor_view(window, cx);
                }
                cx.notify();
            }
            Cmd::SplitWindowRight => {
                let buf = self.focused_buffer_idx();
                if self.split_focused_with(true, buf, cx).is_some() {
                    self.focus_editor_view(window, cx);
                }
                cx.notify();
            }
            _ => {}
        }
    }

    fn command_by_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Emacs command names (see `cmd_info` in keymap) plus legacy
        // palette ids as aliases.
        let cmd = match name {
            "find-file" | "open-file" => Some(Cmd::OpenFile),
            "dired" => Some(Cmd::OpenDirectory),
            "switch-to-buffer" | "switch-buffer" => Some(Cmd::SwitchBuffer),
            "kill-buffer" => Some(Cmd::KillBuffer),
            "kill-emacs" | "quit" => Some(Cmd::Quit),
            "execute-extended-command" => Some(Cmd::CommandPalette),
            "org-todo" | "cycle-todo" => Some(Cmd::CycleTodo),
            "org-clock-in-out" | "clock" => Some(Cmd::ClockToggle),
            "org-schedule" => Some(Cmd::InspectorScheduled),
            "org-deadline" => Some(Cmd::InspectorDeadline),
            "org-agenda" | "agenda" => Some(Cmd::AgendaDispatch),
            "org-agenda-quit" => Some(Cmd::AgendaQuit),
            "org-agenda-redo" | "org-agenda-redo-all" => Some(Cmd::AgendaRedo),
            "org-agenda-todo" => Some(Cmd::AgendaTodo),
            "org-agenda-clock-in" => Some(Cmd::AgendaClockIn),
            "org-agenda-clock-out" => Some(Cmd::AgendaClockOut),
            "org-agenda-clock-cancel" => Some(Cmd::AgendaClockCancel),
            "org-agenda-search-forward" => Some(Cmd::AgendaSearchForward),
            "org-agenda-search-backward" => Some(Cmd::AgendaSearchBackward),
            "org-agenda-later" => Some(Cmd::AgendaLater),
            "org-agenda-earlier" => Some(Cmd::AgendaEarlier),
            "org-agenda-goto-today" => Some(Cmd::AgendaGotoToday),
            "org-agenda-goto-date" => Some(Cmd::AgendaGotoDate),
            "org-agenda-day-view" => Some(Cmd::AgendaDayView),
            "org-agenda-week-view" => Some(Cmd::AgendaWeekView),
            "org-agenda-fortnight-view" => Some(Cmd::AgendaFortnightView),
            "org-agenda-month-view" => Some(Cmd::AgendaMonthView),
            "org-agenda-year-view" => Some(Cmd::AgendaYearView),
            "org-agenda-reset-view" => Some(Cmd::AgendaResetView),
            "org-agenda-view-mode-dispatch" => Some(Cmd::AgendaViewDispatch),
            "org-agenda-filter" => Some(Cmd::AgendaFilter),
            "org-agenda-filter-by-tag" => Some(Cmd::AgendaFilterByTag),
            "org-agenda-filter-by-regexp" => Some(Cmd::AgendaFilterByRegexp),
            "org-agenda-filter-by-effort" => Some(Cmd::AgendaFilterByEffort),
            "org-agenda-filter-by-category" => Some(Cmd::AgendaFilterByCategory),
            "org-agenda-filter-by-top-headline" => Some(Cmd::AgendaFilterByTopHeadline),
            "org-agenda-filter-remove-all" => Some(Cmd::AgendaFilterRemoveAll),
            "org-agenda-refile" => Some(Cmd::AgendaRefile),
            "org-agenda-kill" => Some(Cmd::AgendaKill),
            "org-agenda-archive" => Some(Cmd::AgendaArchive),
            "org-agenda-schedule" => Some(Cmd::AgendaSchedule),
            "org-agenda-deadline" => Some(Cmd::AgendaDeadline),
            "org-agenda-date-prompt" => Some(Cmd::AgendaDatePrompt),
            "org-agenda-priority-up" => Some(Cmd::AgendaPriorityUp),
            "org-agenda-priority-down" => Some(Cmd::AgendaPriorityDown),
            "org-agenda-priority" => Some(Cmd::AgendaSetPriority),
            "org-agenda-set-tags" => Some(Cmd::AgendaSetTags),
            "org-agenda-set-effort" => Some(Cmd::AgendaSetEffort),
            "org-agenda-add-note" => Some(Cmd::AgendaAddNote),
            "org-agenda-show-and-scroll-up" => Some(Cmd::AgendaShowEntry),
            "org-agenda-recenter" => Some(Cmd::AgendaRecenter),
            "org-save-all-org-buffers" => Some(Cmd::AgendaSaveAll),
            "org-agenda-follow-mode" => Some(Cmd::AgendaFollowMode),
            "org-agenda-list" => Some(Cmd::AgendaList),
            "org-todo-list" => Some(Cmd::TodoList),
            "org-tags-view" => Some(Cmd::TagsView),
            "org-search-view" => Some(Cmd::SearchView),
            "org-agenda-list-stuck-projects" => Some(Cmd::StuckProjects),
            "org-id-new" => Some(Cmd::OrgIdNew),
            "org-id-get-create" => Some(Cmd::OrgIdGetCreate),
            "org-id-copy" => Some(Cmd::OrgIdCopy),
            "org-id-goto" => Some(Cmd::OrgIdGoto),
            "toggle-sidebar" => Some(Cmd::SidebarToggle),
            "toggle-inspector" => Some(Cmd::InspectorToggle),
            "save-buffer" | "save" => Some(Cmd::Save),
            "write-file" => Some(Cmd::SaveAs),
            "undo" => Some(Cmd::Undo),
            "undo-redo" | "redo" => Some(Cmd::Redo),
            "keyboard-quit" => Some(Cmd::Abort),
            "focus-mode" | "focus" => Some(Cmd::FocusToggle),
            "other-window" => Some(Cmd::OtherWindow),
            "previous-window" => Some(Cmd::PrevWindow),
            "next-buffer" => Some(Cmd::NextBuffer),
            "previous-buffer" => Some(Cmd::PrevBuffer),
            "org-capture" | "capture" => Some(Cmd::Capture),
            "org-archive-subtree" | "archive" => Some(Cmd::Archive),
            "org-refile" | "refile" => Some(Cmd::Refile),
            "mark-whole-buffer" => Some(Cmd::SelectAll),
            "exchange-point-and-mark" => Some(Cmd::ExchangeMark),
            "delete-other-windows" => Some(Cmd::DeleteOtherWindows),
            "delete-window" => Some(Cmd::DeleteWindow),
            "split-window-below" => Some(Cmd::SplitWindowBelow),
            "split-window-right" => Some(Cmd::SplitWindowRight),
            "enlarge-window" => Some(Cmd::EnlargeWindow),
            "shrink-window" => Some(Cmd::ShrinkWindow),
            "enlarge-window-horizontally" => Some(Cmd::EnlargeWindowHorizontally),
            "shrink-window-horizontally" => Some(Cmd::ShrinkWindowHorizontally),
            "balance-windows" => Some(Cmd::BalanceWindows),
            "org-paper-show-init-example" | "org-paper-show-example" => Some(Cmd::ShowInitExample),
            "line-number-mode" => Some(Cmd::LineNumberMode),
            "global-line-number-mode" => Some(Cmd::GlobalLineNumberMode),
            "rename-file" => {
                let ed = self.focused_editor();
                match ed.read(cx).buffer.path.clone() {
                    Some(p) => self.prompt_rename(&p, window, cx),
                    None => self.set_status("Buffer has no file to rename", cx),
                }
                None
            }
            "make-directory" => {
                self.prompt_make_directory(window, cx);
                None
            }
            // Editor/menu commands (org-*): same cores as context menus.
            "org-insert-heading" => {
                self.do_editor_action(EditorMenuAction::InsertHeading, window, cx);
                None
            }
            "org-insert-subheading" => {
                self.do_editor_action(EditorMenuAction::InsertSubheading, window, cx);
                None
            }
            "org-insert-todo-heading" => {
                self.do_editor_action(EditorMenuAction::InsertTodoHeading, window, cx);
                None
            }
            "org-promote-subtree" => {
                self.do_editor_action(EditorMenuAction::PromoteSubtree, window, cx);
                None
            }
            "org-demote-subtree" => {
                self.do_editor_action(EditorMenuAction::DemoteSubtree, window, cx);
                None
            }
            "org-move-subtree-up" => {
                self.do_editor_action(EditorMenuAction::MoveSubtreeUp, window, cx);
                None
            }
            "org-move-subtree-down" => {
                self.do_editor_action(EditorMenuAction::MoveSubtreeDown, window, cx);
                None
            }
            "org-insert-item" => {
                self.do_editor_action(EditorMenuAction::InsertListItem, window, cx);
                None
            }
            "org-insert-link" => {
                self.do_editor_action(EditorMenuAction::InsertLink, window, cx);
                None
            }
            "org-time-stamp" => {
                self.do_editor_action(EditorMenuAction::InsertTimestamp, window, cx);
                None
            }
            "org-time-stamp-inactive" => {
                self.do_editor_action(EditorMenuAction::InsertInactiveTimestamp, window, cx);
                None
            }
            "org-insert-structure-template" => {
                self.pending_structure_template = true;
                self.open_minibuffer(
                    MiniMode::TextPrompt,
                    "Structure template (src/quote/comment): ",
                    Vec::new(),
                    window,
                    cx,
                );
                None
            }
            "org-table-create-or-convert-from-region" => {
                self.do_editor_action(EditorMenuAction::InsertTable, window, cx);
                None
            }
            "org-footnote-new" => {
                self.do_editor_action(EditorMenuAction::InsertFootnote, window, cx);
                None
            }
            "org-insert-drawer" => {
                self.do_editor_action(EditorMenuAction::InsertDrawer, window, cx);
                None
            }
            "org-emphasize" => {
                self.pending_emphasize = true;
                self.open_minibuffer(
                    MiniMode::TextPrompt,
                    "Emphasize with (*, /, _, +, ~): ",
                    Vec::new(),
                    window,
                    cx,
                );
                None
            }
            "org-table-insert-row" => {
                self.do_editor_action(EditorMenuAction::TableInsertRow, window, cx);
                None
            }
            "org-table-kill-row" => {
                self.do_editor_action(EditorMenuAction::TableDeleteRow, window, cx);
                None
            }
            "org-table-insert-column" => {
                self.do_editor_action(EditorMenuAction::TableInsertColumn, window, cx);
                None
            }
            "org-table-delete-column" => {
                self.do_editor_action(EditorMenuAction::TableDeleteColumn, window, cx);
                None
            }
            "org-table-recalculate" => {
                self.do_editor_action(EditorMenuAction::TableRecalcRow, window, cx);
                None
            }
            "org-table-calc-current-TBLFM" => {
                self.do_editor_action(EditorMenuAction::TableRecalcLine, window, cx);
                None
            }
            "org-ctrl-c-ctrl-c" => {
                self.org_ctrl_c_ctrl_c(cx);
                None
            }
            "org-ctrl-c-star" => {
                self.org_ctrl_c_star(cx);
                None
            }
            "org-toggle-heading" => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.toggle_heading_at_caret(ecx));
                None
            }
            "org-open-at-point" => {
                self.do_editor_action(EditorMenuAction::OpenLink, window, cx);
                None
            }
            "org-copy-link-address" => {
                self.do_editor_action(EditorMenuAction::CopyLinkAddress, window, cx);
                None
            }
            "org-cycle" => {
                let ed = self.focused_editor();
                let _ = ed.update(cx, |e, ecx| e.org_cycle(ecx));
                None
            }
            // Spellcheck commands: same cores as the modeline
            // spell button (left-click toggle, right-click menu).
            "spell-change-languages" => {
                let ed = self.focused_editor();
                self.open_change_languages(&ed, window, cx);
                None
            }
            "spell-toggle" => {
                self.toggle_spellcheck(window, cx);
                None
            }
            // Files commands (files-*): context = files_selected or
            // the focused buffer's file (never a random object).
            "files-open" => {
                match self.files_command_target(cx) {
                    Some(p) if p.is_dir() => self.show_dir_in_files(&p, cx),
                    Some(p) if is_org_path(&p) => {
                        self.open_file_replace(&p, None, cx);
                        self.focus_editor_view(window, cx);
                    }
                    Some(p) => {
                        if let Err(e) = self.service.open_external(&p) {
                            self.set_status(e, cx);
                        }
                    }
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-open-externally" => {
                match self.files_command_target(cx) {
                    Some(p) => {
                        if let Err(e) = self.service.open_external(&p) {
                            self.set_status(e, cx);
                        }
                    }
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-open-in-split-below" => {
                match self.files_command_target(cx) {
                    Some(p) => self.open_in_split(&p, false, cx),
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-open-in-split-right" => {
                match self.files_command_target(cx) {
                    Some(p) => self.open_in_split(&p, true, cx),
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-open-in-files" => {
                match self.files_command_target(cx) {
                    Some(p) => {
                        let dir = if p.is_dir() {
                            p.clone()
                        } else {
                            p.parent()
                                .map(|d| d.to_path_buf())
                                .unwrap_or_else(|| p.clone())
                        };
                        self.show_dir_in_files(&dir, cx);
                    }
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-open-in-file-manager" => {
                match self.files_command_target(cx) {
                    Some(p) => {
                        if let Err(e) = self.service.reveal(&p) {
                            self.set_status(e, cx);
                        }
                    }
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-new" => {
                match self.files_command_target(cx) {
                    Some(p) => {
                        let parent = if p.is_dir() {
                            p.clone()
                        } else {
                            p.parent()
                                .map(|d| d.to_path_buf())
                                .unwrap_or_else(|| self.files_root())
                        };
                        self.prompt_create_in(parent, window, cx);
                    }
                    None => {
                        let root = self.files_root();
                        self.prompt_create_in(root, window, cx);
                    }
                }
                None
            }
            "files-cut" => {
                match self.files_command_target(cx) {
                    Some(p) => self.files_cut(&p, cx),
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-copy" => {
                match self.files_command_target(cx) {
                    Some(p) => self.files_copy(&p, cx),
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-paste" => {
                let dest = match self.files_command_target(cx) {
                    Some(p) if p.is_dir() => p.clone(),
                    Some(p) => p
                        .parent()
                        .map(|d| d.to_path_buf())
                        .unwrap_or_else(|| self.files_root()),
                    None => self.files_root(),
                };
                self.file_clipboard_paste(&dest, cx);
                None
            }
            "files-duplicate" => {
                match self.files_command_target(cx) {
                    Some(p) => self.files_duplicate(&p, cx),
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-copy-path" => {
                match self.files_command_target(cx) {
                    Some(p) => {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                            p.display().to_string(),
                        ));
                        self.set_status("Path copied", cx);
                    }
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "files-move-to-trash" => {
                match self.files_command_target(cx) {
                    Some(p) => self.trash_sidebar_path(&p, window, cx),
                    None => self.set_status("No file selected in Files", cx),
                }
                None
            }
            "search-entries" => {
                self.open_search_entries(window, cx);
                None
            }
            _ => None,
        };
        if let Some(c) = cmd {
            self.exec_command(c, window, cx);
        }
    }

    /// Create `path`'s parent directory (and parents) when it is
    /// missing; a no-op when it already exists.
    fn create_missing_parent_dir(&self, path: &Path) -> Result<(), String> {
        match self.service.missing_parent_dir(path) {
            Some(dir) => self.service.make_directory(&dir).map(|_| ()),
            None => Ok(()),
        }
    }

    /// Revert buffer `bid` from disk (confirm "r").
    fn revert_buffer(&mut self, bid: usize, cx: &mut Context<Self>) {
        let Some(ed) = self
            .editors
            .iter()
            .find(|e| e.read(cx).buffer.id == bid)
            .cloned()
        else {
            self.set_status("Buffer gone", cx);
            return;
        };
        let Some(path) = ed.read(cx).buffer.path.clone() else {
            self.set_status("Buffer has no file", cx);
            return;
        };
        match self.service.read_file(&path) {
            Ok((text, hash)) => {
                let text_clone = text.clone();
                ed.update(cx, |e, ecx| {
                    e.buffer.reload(text, hash);
                    ecx.notify();
                });
                self.sync_buffer_text(bid, text_clone, cx);
                self.refresh_spell_for_buffer(bid, cx, true);
                self.set_status(format!("Reverted {}", path.display()), cx);
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    /// Execute a confirmation answer ("y"/"n"/"r"/"s"/"d"/"c").
    fn dispatch_confirm_answer(
        &mut self,
        answer: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                                // now-saved header (init.org reload
                                // inside sets its own status).
                                let is_init = saved_path
                                    .as_deref()
                                    .map(|p| self.saved_path_is_init(p))
                                    .unwrap_or(false);
                                self.after_saved_path(saved_path.as_deref(), cx);
                                if !is_init {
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
                        self.agenda_apply_op(&hit, window, cx, move |svc, path, s| {
                            svc.op_kill_entry(path, s)
                        });
                    }
                }
                ConfirmKind::AgendaArchive { hit } => {
                    if yes {
                        let file = hit.entry_ref.file.clone();
                        match self.service.archive_entry(
                            &file,
                            hit.entry_ref.start,
                            self.service.now(),
                        ) {
                            Ok(p) => {
                                self.set_status(format!("Archived to {}", p.display()), cx);
                                self.reload_buffers_of(&file, cx);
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

    /// Finish `C-x d` / `M-x dired`: resolve `path` to a directory
    /// (itself, or its containing directory for a file) and show
    /// it in Files as the external root. A missing/unreadable
    /// directory is echoed and the minibuffer stays open so the
    /// typed path can be fixed (mirrors find-file on a directory).
    fn finish_open_directory(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = crate::nav::dired_target_dir(path) else {
            self.set_status(format!("No directory for {}", path.display()), cx);
            return;
        };
        if let Err(e) = self.service.list_dir_entries(&dir) {
            self.set_status(e, cx);
            return;
        }
        self.close_minibuffer(window, cx);
        self.show_dir_in_files_external(&dir, cx);
    }

    /// Record one completed minibuffer choice in the frecency
    /// stats (prescient-style): the selected command/file/dir or
    /// buffer, or the typed path for find-file/dired accepts with
    /// the input row selected. Keys match `payload_frecency_key`.
    fn record_minibuffer_use(&mut self, mode: MiniMode, input: &str, cx: &mut Context<Self>) {
        let (payload, input_selected) = {
            let mb = self.minibuffer.read(cx);
            (mb.state.accept(), mb.state.input_selected)
        };
        let dir_key = |p: &Path| {
            let dir = if p.is_dir() {
                Some(p.to_path_buf())
            } else {
                p.parent().map(|d| d.to_path_buf())
            };
            dir.map(|d| format!("dir:{}", d.display()))
        };
        let key = match &payload {
            Some(Payload::Command(name)) => Some(format!("cmd:{name}")),
            Some(Payload::FilePath(p)) if mode == MiniMode::FindDir => dir_key(p),
            Some(Payload::FilePath(p)) => Some(format!("file:{}", p.display())),
            Some(Payload::DirPath(p)) => Some(format!("dir:{}", p.display())),
            Some(Payload::BufferId(id)) => {
                let id = *id;
                self.editors
                    .iter()
                    .find(|e| e.read(cx).buffer.id == id)
                    .and_then(|e| e.read(cx).buffer.path.clone())
                    .map(|p| format!("file:{}", p.display()))
            }
            _ if mode == MiniMode::FindDir => {
                let p = crate::nav::resolve_typed_path(
                    input,
                    &self.find_base_dir.clone(),
                    &dirs_home(),
                );
                dir_key(&p)
            }
            _ if matches!(mode, MiniMode::FindFile | MiniMode::SaveAs)
                && (input_selected || payload.is_none()) =>
            {
                let p = crate::nav::resolve_typed_path(
                    input,
                    &self.find_base_dir.clone(),
                    &dirs_home(),
                );
                Some(if p.is_dir() {
                    format!("dir:{}", p.display())
                } else {
                    format!("file:{}", p.display())
                })
            }
            _ => None,
        };
        if let Some(key) = key {
            self.service.record_frecency(&key);
        }
    }

    // -- agenda commands ---------------------------------------------------

    fn agenda_repeat(&mut self) -> i64 {
        match self.prefix_arg.take() {
            Some(PrefixArg::Numeric(n)) => n,
            _ => 1,
        }
    }

    fn agenda_ensure_open(&mut self) {
        if !self.agenda.open {
            self.agenda.open = true;
            self.agenda.origin = self.service.today();
            self.agenda.date = self.agenda.origin;
        }
        self.agenda.focused = true;
    }

    /// Show the panel exactly as it was hidden (modeline
    /// toggle): same view, date, span, filter and selection. The
    /// first show populates the default week agenda view, because
    /// `AgendaState::new` starts there with no sections yet.
    fn agenda_show(&mut self, cx: &mut Context<Self>) {
        self.agenda.open = true;
        self.agenda.focused = true;
        // Refresh (files may have changed while hidden) keeping
        // the selected entry by identity, not just by index.
        let mark = self.agenda_selected_hit().map(|h| AgendaMark::from(&h));
        self.refresh_agenda_hits_inner(mark);
        self.agenda.ensure_frames = 2;
        cx.notify();
    }

    /// C-u `org-todo` in the editor: determine the cycled state,
    /// then prompt for a note before applying it to the buffer.
    fn cycle_todo_with_note_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        let text = ed.read(cx).buffer.text.clone();
        let path = ed
            .read(cx)
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        let caret = ed.read(cx).buffer.cursor();
        let cfg = self.service.core_config();
        let entries = orgpaper_core::model::parse_entries(&text, &path, &cfg);
        let Some(entry) = entries.iter().rfind(|e| e.start <= caret).cloned() else {
            self.set_status("No entry at point", cx);
            return;
        };
        // Learn the cycled keyword by running the pure op.
        let cycled = match orgpaper_core::ops::cycle_todo(
            &text,
            &path,
            &cfg,
            entry.start,
            self.service.now(),
        ) {
            Ok(edited) => {
                let parsed = orgpaper_core::model::parse_entries(&edited.text, &path, &cfg);
                parsed
                    .iter()
                    .find(|e| e.start == entry.start)
                    .and_then(|e| e.todo.clone())
            }
            Err(e) => {
                self.set_status(e.to_string(), cx);
                return;
            }
        };
        let hit = AgendaHit {
            entry_ref: orgpaper_core::model::EntryRef::from_entry(&entry),
            title: entry.title.clone(),
            todo: entry.todo.clone(),
            is_done: entry.is_done,
            priority_cookie: entry.priority.map(|p| p.cookie()),
            kind: AgendaKind::Todo,
            date: self.service.today(),
            category: String::new(),
            tags: entry.tags_all.clone(),
            time_label: None,
            label: String::new(),
            effort: entry.effective_effort().map(|s| s.to_string()),
            top_headline: String::new(),
            clock_started_minutes: entry
                .running_clock
                .as_ref()
                .and_then(|t| t.absolute_minutes()),
        };
        self.pending_agenda_prompt = Some(PendingAgendaPrompt::TodoNote { hit, state: cycled });
        self.open_minibuffer(
            MiniMode::TextPrompt,
            "Note (empty = timestamp only): ",
            Vec::new(),
            window,
            cx,
        );
    }

    /// org-protocol capture: `org-protocol://capture?template=l&url=…&title=…&body=…`.
    /// Routed into the existing capture pipeline with the browser
    /// selection as the annotation (template `p` placeholders).
    fn handle_protocol_url(&mut self, url: &str, cx: &mut Context<Self>) {
        let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
        let get = |k: &str| -> String {
            for part in query.split('&') {
                if let Some((kk, vv)) = part.split_once('=') {
                    if kk == k {
                        return percent_decode(vv);
                    }
                }
            }
            String::new()
        };
        let template = {
            let t = get("template");
            let cfg = self.service.config();
            if !t.is_empty() && cfg.capture_templates.iter().any(|c| c.key == t) {
                t
            } else if cfg.capture_templates.iter().any(|c| c.key == "l") {
                "l".to_string()
            } else {
                cfg.capture_templates
                    .first()
                    .map(|c| c.key.clone())
                    .unwrap_or_else(|| "l".to_string())
            }
        };
        let page_url = get("url");
        let title = get("title");
        let body = get("body");
        let annotation = if body.is_empty() {
            title.clone()
        } else {
            format!("{title}\n{body}")
        };
        let raw = if page_url.is_empty() {
            title.clone()
        } else if title.is_empty() {
            page_url.clone()
        } else {
            format!("{page_url}")
        };
        let mut keywords: HashMap<String, String> = HashMap::new();
        keywords.insert("link".to_string(), page_url.clone());
        keywords.insert("description".to_string(), title.clone());
        keywords.insert("annotation".to_string(), annotation.clone());
        let ctx = CaptureCtx {
            now: Some(self.service.now_datetime()),
            link: Some(orgpaper_core::capture::CaptureLink {
                raw_target: page_url.clone(),
                description: title.clone(),
                annotation: annotation.clone(),
                literal: format!("[[{raw}][{title}]]"),
                content: if title.is_empty() {
                    raw.clone()
                } else {
                    title.clone()
                },
            }),
            link_keywords: keywords,
            ..Default::default()
        };
        match self
            .service
            .capture_add(Some(&template), None, None, None, ctx)
        {
            Ok((file, _)) => {
                self.set_status(format!("Captured to {}", file.display()), cx);
                self.refresh_stats();
            }
            Err(e) => self.set_status(format!("org-protocol capture failed: {e}"), cx),
        }
    }

    fn agenda_apply_op<F>(
        &mut self,
        hit: &AgendaHit,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: F,
    ) -> bool
    where
        F: FnOnce(&OrgService, &Path, usize) -> Result<orgpaper_core::ops::Edited, String>,
    {
        // Save-first for an open dirty buffer of the same file, so
        // the on-disk op sees the buffer's text (archive/refile
        // precedent in this workspace).
        let file = hit.entry_ref.file.clone();
        for ed in self.editors.clone() {
            if ed.read(cx).buffer.path.as_deref() == Some(file.as_path())
                && ed.read(cx).buffer.is_dirty()
            {
                if let Err(e) = ed.update(cx, |e2, _| e2.save()) {
                    self.set_status(e, cx);
                    return false;
                }
                self.sync_buffer_saved(ed.read(cx).buffer.id, 0, cx);
            }
        }
        let before = match self.service.read_file(&file) {
            Ok((t, _)) => t,
            Err(e) => {
                self.set_status(e, cx);
                return false;
            }
        };
        // Resolve the hit against the text as it is now: an edit
        // above the entry that changes its byte length (for
        // example a rewritten `#+PRIORITIES:` line) moves every
        // heading below it, so the offset captured when the hit
        // was built may no longer name this entry.
        let core = self.service.effective_core_config(&file, &before);
        let entries_now = orgpaper_core::model::parse_entries(&before, &file, &core);
        let Some(resolved) = hit.entry_ref.resolve(&entries_now) else {
            self.set_status(format!("Entry \"{}\" no longer exists", hit.title), cx);
            return false;
        };
        let resolved_start = resolved.start;
        let mark = AgendaMark {
            entry_ref: orgpaper_core::model::EntryRef::from_entry(resolved),
            kind: hit.kind,
            date: hit.date,
        };
        let ok = match f(&self.service, &file, resolved_start) {
            Ok(edited) => {
                if edited.text != before {
                    self.agenda
                        .undo_stack
                        .push((file.clone(), before, edited.text.clone()));
                    if self.agenda.undo_stack.len() > 32 {
                        self.agenda.undo_stack.remove(0);
                    }
                }
                // Reload open buffers of the file.
                self.reload_buffers_of(&file, cx);
                self.refresh_agenda_hits_inner(Some(mark));
                // Clock in/out/cancel change the running-clock set:
                // refresh it now so the modeline chip appears or
                // disappears with this operation, not at the next
                // agenda toggle.
                self.running_clocks = self.service.running_clocks();
                self.last_clock_tick = Instant::now();
                cx.notify();
                true
            }
            Err(e) => {
                self.set_status(e, cx);
                false
            }
        };
        let _ = window;
        ok
    }

    fn reload_buffers_of(&mut self, file: &Path, cx: &mut Context<Self>) {
        if let Ok((text, hash)) = self.service.read_file(file) {
            for ed in self.editors.clone() {
                if ed.read(cx).buffer.path.as_deref() == Some(file) {
                    let bid = ed.read(cx).buffer.id;
                    let text_clone = text.clone();
                    ed.update(cx, |e, ecx| {
                        e.buffer.reload(text.clone(), hash);
                        ecx.notify();
                    });
                    self.sync_buffer_text(bid, text_clone, cx);
                }
            }
        }
    }

    fn agenda_hit_todo_prompt(
        &mut self,
        hit: &AgendaHit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file = hit.entry_ref.file.clone();
        let seqs = match self.service.file_todo_sequences(&file) {
            Ok(s) => s,
            Err(e) => {
                self.set_status(e, cx);
                return;
            }
        };
        let mut cands = vec![Candidate::new(
            "(none)",
            "no TODO keyword",
            Payload::AgendaTodo(None),
        )];
        for seq in &seqs {
            for kw in seq.all_keywords() {
                let done = seq.done.contains(&kw);
                cands.push(Candidate::new(
                    kw.clone(),
                    if done { "done state" } else { "active state" },
                    Payload::AgendaTodo(Some(kw)),
                ));
            }
        }
        self.pending_agenda_prompt = Some(PendingAgendaPrompt::TodoNote {
            hit: hit.clone(),
            state: None,
        });
        self.open_minibuffer(MiniMode::Palette, "TODO state: ", cands, window, cx);
    }

    fn agenda_after_todo_choice(
        &mut self,
        hit: &AgendaHit,
        state: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let file = hit.entry_ref.file.clone();
        let start = hit.entry_ref.start;
        let needs = self
            .service
            .todo_note_requirement(&file, start, state.as_deref());
        match needs {
            Some(_) => {
                self.pending_agenda_prompt = Some(PendingAgendaPrompt::TodoNote {
                    hit: hit.clone(),
                    state: state.clone(),
                });
                self.open_minibuffer(
                    MiniMode::TextPrompt,
                    "Note (empty = timestamp only): ",
                    Vec::new(),
                    window,
                    cx,
                );
            }
            None => {
                let now = self.service.now();
                let st = state.clone();
                self.agenda_apply_op(hit, window, cx, move |svc, path, s| {
                    svc.op_set_todo_with_note(path, s, st.as_deref(), None, now)
                });
            }
        }
    }

    fn agenda_planning_prompt(
        &mut self,
        hit: &AgendaHit,
        slot: orgpaper_service::PlanningSlot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_agenda_prompt = Some(PendingAgendaPrompt::Planning {
            slot,
            hit: hit.clone(),
        });
        let label = match slot {
            orgpaper_service::PlanningSlot::Scheduled => "SCHEDULED",
            orgpaper_service::PlanningSlot::Deadline => "DEADLINE",
        };
        let current = self.hit_planning_date(hit, slot);
        let prompt = Self::planning_prompt_label(label, current.as_deref());
        self.open_date_text_prompt(&prompt, window, cx);
    }

    /// Current planning-slot date of a hit's entry, if any.
    fn hit_planning_date(
        &self,
        hit: &AgendaHit,
        slot: orgpaper_service::PlanningSlot,
    ) -> Option<String> {
        self.service
            .all_entries()
            .iter()
            .find(|e| e.file == hit.entry_ref.file && e.start == hit.entry_ref.start)
            .and_then(|e| match slot {
                orgpaper_service::PlanningSlot::Scheduled => e.scheduled.as_ref(),
                orgpaper_service::PlanningSlot::Deadline => e.deadline.as_ref(),
            })
            .map(|t| t.date.clone())
    }

    fn agenda_prompt_text(
        &mut self,
        prompt: &str,
        pending: PendingAgendaPrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_agenda_prompt = Some(pending);
        self.open_minibuffer(MiniMode::TextPrompt, prompt, Vec::new(), window, cx);
    }

    /// Like `agenda_prompt_text`, with the live date chip enabled.
    fn agenda_date_prompt_text(
        &mut self,
        prompt: &str,
        pending: PendingAgendaPrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_agenda_prompt = Some(pending);
        self.open_date_text_prompt(prompt, window, cx);
    }

    fn agenda_prompt_list(
        &mut self,
        prompt: &str,
        pending: PendingAgendaPrompt,
        cands: Vec<Candidate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_agenda_prompt = Some(pending);
        self.open_minibuffer(MiniMode::Palette, prompt, cands, window, cx);
    }

    /// Search-the-files prompt for `b:`/body-aware search entry.
    fn agenda_search_prompt_entry(
        &mut self,
        todo_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_agenda_prompt = Some(PendingAgendaPrompt::SearchWords { todo_only });
        self.open_minibuffer(
            MiniMode::TextPrompt,
            "Search (words, or b:words for body): ",
            Vec::new(),
            window,
            cx,
        );
    }

    fn agenda_set_spec(
        &mut self,
        key: AgendaSpecKey,
        append: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if append {
            let specs = self.agenda_specs_for_key(&key);
            self.agenda.extra_specs.extend(specs);
        } else {
            self.agenda.spec_key = key.clone();
            self.agenda.extra_specs.clear();
            if let AgendaSpecKey::Builtin(t) = key {
                self.agenda.tab = t;
            }
            self.agenda.selected = 0;
        }
        self.agenda_ensure_open();
        self.agenda.ensure_frames = 2;
        self.refresh_agenda_hits();
        cx.notify();
        let _ = window;
    }

    /// (key, title, annotation) rows of the agenda dispatcher:
    /// the built-in views first, then every custom
    /// `[[agenda_command]]`.
    fn agenda_dispatcher_entries(&self) -> Vec<(String, String, String)> {
        let builtins: [(&str, &str, &str); 9] = [
            ("a", "Agenda", "calendar week view"),
            ("t", "All TODOs", "global TODO list"),
            ("T", "TODOs by keyword", "choose a TODO keyword"),
            ("n", "Agenda + all TODOs", "week plus global list"),
            ("m", "Tags view", "headlines matching tags/properties"),
            ("M", "Tags visit TODOs", "TODO headlines matching"),
            ("s", "Search view", "title/tag/body search"),
            ("S", "Search TODOs", "TODO entries only"),
            ("#", "Stuck projects", "projects without a next action"),
        ];
        let mut out: Vec<(String, String, String)> = builtins
            .into_iter()
            .map(|(k, t, a)| (k.to_string(), t.to_string(), a.to_string()))
            .collect();
        for cmd in self.service.config().agenda_commands.clone() {
            out.push((
                cmd.key.clone(),
                cmd.display_name(),
                format!("custom: {}", cmd.typ),
            ));
        }
        out
    }

    /// Open the agenda dispatcher as a floating single-key popup
    /// (like Emacs' dispatcher buffer): one keypress runs the
    /// view. It is deliberately not a minibuffer prompt — the
    /// minibuffer is a text input and cannot do single-key dispatch.
    fn open_agenda_dispatcher(
        &mut self,
        append: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.minibuffer.read(cx).is_open() {
            self.close_minibuffer(window, cx);
        }
        self.pending_agenda_append = append;
        self.agenda_dispatcher_selected = 0;
        self.agenda_dispatcher_open = true;
        self.keymap.reset();
        self.clear_which_state();
        cx.notify();
    }

    /// Run the dispatcher entry for `key` and close the popup.
    fn agenda_dispatcher_choose(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.agenda_dispatcher_open = false;
        let append = self.pending_agenda_append;
        self.open_agenda_view_key(key, append, window, cx);
        // Direct views consumed `append`; views that now wait on a
        // prompt/picker keep it in `pending_agenda_append` for
        // their accept handlers (which clear it).
        let prompting = self.pending_agenda_prompt.is_some() || self.minibuffer.read(cx).is_open();
        if !prompting {
            self.pending_agenda_append = false;
        }
    }

    /// Key handling while the dispatcher popup is open. Returns
    /// true when the key was consumed.
    fn handle_agenda_dispatcher_key(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.agenda_dispatcher_open {
            return false;
        }
        let m = &ks.modifiers;
        let entries = self.agenda_dispatcher_entries();
        let plain = !m.control && !m.alt && !m.platform;
        // The character this keystroke produces, GPUI-style:
        // "space" for the spacebar, lowercase key + uppercase
        // `key_char` for shifted letters.
        let ch: Option<char> = if ks.key == "space" {
            Some(' ')
        } else if m.shift {
            ks.key_char
                .as_deref()
                .filter(|c| c.chars().count() == 1)
                .and_then(|c| c.chars().next())
        } else if ks.key.chars().count() == 1 {
            ks.key.chars().next()
        } else {
            None
        };
        if ks.key == "escape" || (m.control && ks.key == "g") {
            self.agenda_dispatcher_open = false;
            cx.stop_propagation();
            cx.notify();
            return true;
        }
        if ks.key == "down" || (m.control && ks.key == "n") {
            if !entries.is_empty() {
                let n = entries.len();
                self.agenda_dispatcher_selected = (self.agenda_dispatcher_selected + 1) % n;
            }
            cx.stop_propagation();
            cx.notify();
            return true;
        }
        if ks.key == "up" || (m.control && ks.key == "p") {
            if !entries.is_empty() {
                let n = entries.len();
                self.agenda_dispatcher_selected = (self.agenda_dispatcher_selected + n - 1) % n;
            }
            cx.stop_propagation();
            cx.notify();
            return true;
        }
        if ks.key == "enter" {
            if let Some((key, _, _)) = entries.get(self.agenda_dispatcher_selected).cloned() {
                self.agenda_dispatcher_choose(&key, window, cx);
            }
            cx.stop_propagation();
            return true;
        }
        if plain {
            if let Some(c) = ch {
                let key_str = c.to_string();
                if entries.iter().any(|(k, _, _)| *k == key_str) {
                    self.agenda_dispatcher_choose(&key_str, window, cx);
                    cx.stop_propagation();
                    return true;
                }
                if c == 'q' {
                    self.agenda_dispatcher_open = false;
                    cx.stop_propagation();
                    cx.notify();
                    return true;
                }
            }
        }
        // Swallow everything else while the popup is up: keys must
        // not leak into the editor behind it.
        cx.stop_propagation();
        true
    }

    fn open_agenda_view_key(
        &mut self,
        key: &str,
        append: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key {
            "a" => self.agenda_set_spec(
                AgendaSpecKey::Builtin(AgendaTab::Agenda),
                append,
                window,
                cx,
            ),
            "t" => {
                self.agenda_set_spec(AgendaSpecKey::Builtin(AgendaTab::Todos), append, window, cx)
            }
            "n" => self.agenda_set_spec(
                AgendaSpecKey::Builtin(AgendaTab::Combined),
                append,
                window,
                cx,
            ),
            "T" => {
                // TODO-keyword picker over every keyword the
                // agenda files know (global + setup-file vocab).
                let mut cands = Vec::new();
                for kw in self.service.all_todo_keywords() {
                    cands.push(Candidate::new(
                        kw.clone(),
                        "TODO keyword",
                        Payload::AgendaTodoKeyword(kw),
                    ));
                }
                self.pending_agenda_append = append;
                self.open_minibuffer(MiniMode::Palette, "TODO keyword: ", cands, window, cx);
            }
            "m" => {
                self.pending_agenda_append = append;
                self.agenda_prompt_text(
                    "Tags/property match: ",
                    PendingAgendaPrompt::TagsExpr { todo_only: false },
                    window,
                    cx,
                );
            }
            "M" => {
                self.pending_agenda_append = append;
                self.agenda_prompt_text(
                    "Tags/property match (TODO only): ",
                    PendingAgendaPrompt::TagsExpr { todo_only: true },
                    window,
                    cx,
                );
            }
            "s" => {
                self.pending_agenda_append = append;
                self.agenda_search_prompt_entry(false, window, cx);
            }
            "S" => {
                self.pending_agenda_append = append;
                self.agenda_search_prompt_entry(true, window, cx);
            }
            "#" => {
                self.pending_agenda_append = append;
                let def = self.service.core_config().stuck_match.clone();
                self.agenda_prompt_text(
                    "Stuck projects match: ",
                    PendingAgendaPrompt::StuckExpr,
                    window,
                    cx,
                );
                // Pre-fill with the configured expression, caret
                // at the end so RET accepts it as-is and typing
                // extends it.
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.prefill(def);
                    mcx.notify();
                });
            }
            other => {
                if self
                    .service
                    .config()
                    .agenda_commands
                    .iter()
                    .any(|c| c.key == other)
                {
                    self.agenda_set_spec(
                        AgendaSpecKey::Custom(other.to_string()),
                        append,
                        window,
                        cx,
                    );
                } else {
                    self.set_status(format!("No agenda command {other:?}"), cx);
                }
            }
        }
    }

    fn agenda_set_span(&mut self, span: AgendaSpan, cx: &mut Context<Self>) {
        self.agenda.span = span;
        self.agenda.pending = None;
        // `date` is a reference day inside the span (today, or the
        // day `f`/`b` shifted to), never the span start: assigning
        // the aligned start here would poison every later view
        // switch (`v m` then `v d` would anchor on the 1st).
        self.agenda.shifted = self.agenda.date != self.agenda.origin;
        self.agenda.ensure_frames = 2;
        self.refresh_agenda_hits();
        cx.notify();
    }

    fn agenda_shift_span(&mut self, dir: i64, cx: &mut Context<Self>) {
        let rep = self.agenda_repeat();
        let days = self.agenda.span.days(self.agenda.date) as i64;
        self.agenda.date = self.agenda.date.add_days(dir * days * rep);
        self.agenda.shifted = self.agenda.date != self.agenda.origin;
        self.agenda.ensure_frames = 2;
        self.refresh_agenda_hits();
        cx.notify();
    }

    fn agenda_apply_filter(&mut self, raw: &str, cx: &mut Context<Self>) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.agenda.matcher = None;
            self.agenda.filter_raw = None;
        } else {
            match AgendaMatcher::compile(trimmed) {
                Ok(m) => {
                    if let Some(w) = &m.warning {
                        self.set_status(format!("Filter: {w}"), cx);
                    }
                    self.agenda.filter_raw = Some(trimmed.to_string());
                    self.agenda.matcher = Some(m);
                }
                Err(e) => {
                    self.set_status(format!("Bad filter: {e}"), cx);
                    return;
                }
            }
        }
        self.agenda.selected = 0;
        self.agenda.ensure_frames = 2;
        self.refresh_agenda_hits();
        cx.notify();
    }

    fn agenda_bulk_hits(&self) -> Vec<AgendaHit> {
        if self.agenda.marks.is_empty() {
            return self.agenda_selected_hit().into_iter().collect();
        }
        self.agenda
            .flat_hits()
            .into_iter()
            .filter(|h| self.agenda.marks.contains(&AgendaMark::from(h)))
            .collect()
    }

    fn agenda_bulk_todo(
        &mut self,
        hits: &[AgendaHit],
        state: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let now = self.service.now();
        // Save-first any open dirty buffers in the target files.
        let files: HashSet<PathBuf> = hits.iter().map(|h| h.entry_ref.file.clone()).collect();
        for ed in self.editors.clone() {
            let p = ed.read(cx).buffer.path.clone();
            if let Some(p) = &p {
                if files.contains(p) && ed.read(cx).buffer.is_dirty() {
                    let _ = ed.update(cx, |e, _| e.save());
                }
            }
        }
        // Descending order per file so offsets stay valid while we
        // rewrite each file from its latest text.
        let mut by_file: HashMap<PathBuf, Vec<AgendaHit>> = HashMap::new();
        for h in hits {
            by_file
                .entry(h.entry_ref.file.clone())
                .or_default()
                .push(h.clone());
        }
        let mut failures = 0usize;
        for (file, hs) in by_file {
            let mut text = match self.service.read_file(&file) {
                Ok((t, _)) => t,
                Err(_) => {
                    failures += hs.len();
                    continue;
                }
            };
            let before_file = text.clone();
            let core = self.service.effective_core_config(&file, &before_file);
            // Resolve each hit against the current text first (a
            // length-changing edit above an entry moves it), then
            // apply in descending offset order.
            let entries_now = orgpaper_core::model::parse_entries(&before_file, &file, &core);
            let mut resolved: Vec<(AgendaHit, usize)> = hs
                .iter()
                .map(|h| {
                    let start = h
                        .entry_ref
                        .resolve(&entries_now)
                        .map(|e| e.start)
                        .unwrap_or(h.entry_ref.start);
                    (h.clone(), start)
                })
                .collect();
            resolved.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
            for (_h, start) in &resolved {
                match orgpaper_core::ops::set_todo_with_note(
                    &text,
                    &file,
                    &core,
                    *start,
                    state.as_deref(),
                    None,
                    now,
                ) {
                    Ok(e) => text = e.text,
                    Err(_) => failures += 1,
                }
            }
            if text != before_file {
                if let Ok((cur, hash)) = self.service.read_file(&file) {
                    if cur == before_file {
                        let _ = self.service.write_file(&file, &text, Some(hash));
                        self.agenda
                            .undo_stack
                            .push((file.clone(), before_file, text.clone()));
                    }
                }
            }
        }
        self.reload_buffers_of(
            &hits
                .first()
                .map(|h| h.entry_ref.file.clone())
                .unwrap_or_default(),
            cx,
        );
        for f in hits
            .iter()
            .map(|h| h.entry_ref.file.clone())
            .collect::<HashSet<_>>()
        {
            self.reload_buffers_of(&f, cx);
        }
        self.refresh_agenda_hits();
        if failures > 0 {
            self.set_status(format!("{failures} entries unchanged (errors)"), cx);
        } else if !hits.is_empty() {
            let label = state.as_deref().unwrap_or("(none)");
            self.set_status(format!("Bulk: {} entries -> {label}", hits.len()), cx);
        }
        cx.notify();
    }

    fn agenda_bulk_archive(&mut self, hits: &[AgendaHit], cx: &mut Context<Self>) {
        let mut last_file: Option<PathBuf> = None;
        let mut archived = 0usize;
        for h in hits {
            let file = h.entry_ref.file.clone();
            let before = self
                .service
                .read_file(&file)
                .map(|(t, _)| t)
                .unwrap_or_default();
            match self
                .service
                .archive_entry(&file, h.entry_ref.start, self.service.now())
            {
                Ok(_) => {
                    archived += 1;
                    if let Ok((after, _)) = self.service.read_file(&file) {
                        self.agenda.undo_stack.push((file.clone(), before, after));
                    }
                    last_file = Some(file);
                }
                Err(e) => {
                    self.set_status(e, cx);
                    break;
                }
            }
        }
        if let Some(f) = &last_file {
            self.reload_buffers_of(f, cx);
        }
        self.refresh_agenda_hits();
        if archived > 0 && archived == hits.len() {
            self.set_status(format!("Bulk: {archived} entries archived"), cx);
        }
        cx.notify();
    }

    // -- agenda execution ----------------------------------------------------

    fn exec_agenda_command(
        &mut self,
        cmd: AgendaCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Any command other than a timestamp shift ends the
        // Shift+arrow session (its base date is forgotten).
        if !matches!(cmd, AgendaCommand::DateShift(_)) {
            self.agenda.shift_base = None;
        }
        // Digit argument and C-u are consumed here for repeated
        // commands; plain commands reset them.
        match &cmd {
            AgendaCommand::Motion(d) => {
                let rep = self.agenda_repeat();
                let n = self.agenda.selectable_count();
                if n > 0 {
                    let cur = self.agenda.selected as i64;
                    let next = (cur + (*d as i64) * rep).clamp(0, n as i64 - 1) as usize;
                    if next != self.agenda.selected {
                        self.agenda.selected = next;
                        self.agenda.ensure_frames = 2;
                        if self.agenda.follow {
                            if let Some(hit) = self.agenda_selected_hit() {
                                self.agenda_open_hit(&hit, AgendaOpenMode::Show, window, cx);
                                self.agenda.focused = true;
                            }
                        }
                    }
                }
                self.agenda.digit_arg = None;
                cx.notify();
                return;
            }
            AgendaCommand::Digit(d) => {
                let cur = self.agenda.digit_arg.unwrap_or(0);
                self.agenda.digit_arg = Some(cur * 10 + d);
                self.prefix_arg = Some(PrefixArg::Numeric(self.agenda.digit_arg.unwrap()));
                cx.notify();
                return;
            }
            AgendaCommand::UniversalArg => {
                let next = match self.prefix_arg {
                    Some(PrefixArg::Universal(n)) => PrefixArg::Universal(n * 4),
                    Some(PrefixArg::Numeric(n)) => PrefixArg::Numeric(n * 4),
                    None => PrefixArg::Universal(4),
                };
                self.prefix_arg = Some(next);
                cx.notify();
                return;
            }
            AgendaCommand::SearchForward => {
                self.start_agenda_search(false, window, cx);
                return;
            }
            AgendaCommand::SearchBackward => {
                self.start_agenda_search(true, window, cx);
                return;
            }
            _ => {}
        }
        let hit = self.agenda_selected_hit();
        match cmd {
            AgendaCommand::SwitchTo => {
                if let Some(h) = hit {
                    self.agenda_open_hit(&h, AgendaOpenMode::SwitchTo, window, cx);
                }
            }
            AgendaCommand::Goto => {
                if let Some(h) = hit {
                    self.agenda_open_hit(&h, AgendaOpenMode::Goto, window, cx);
                }
            }
            AgendaCommand::ShowEntry => {
                if let Some(h) = hit {
                    self.agenda_open_hit(&h, AgendaOpenMode::Show, window, cx);
                }
            }
            AgendaCommand::Recenter => {
                if let Some(h) = hit {
                    self.agenda_open_hit(&h, AgendaOpenMode::ShowRecenter, window, cx);
                }
            }
            AgendaCommand::Later => self.agenda_shift_span(1, cx),
            AgendaCommand::Earlier => self.agenda_shift_span(-1, cx),
            AgendaCommand::GotoToday => {
                let today = self.service.today();
                self.agenda.origin = today;
                self.agenda.date = today;
                self.agenda.shifted = false;
                self.agenda.ensure_frames = 2;
                self.refresh_agenda_hits();
                cx.notify();
            }
            AgendaCommand::GotoDate => {
                self.agenda_date_prompt_text("Date: ", PendingAgendaPrompt::GotoDate, window, cx);
            }
            AgendaCommand::DayView => self.agenda_set_span(AgendaSpan::Day, cx),
            AgendaCommand::WeekView => self.agenda_set_span(AgendaSpan::Week, cx),
            AgendaCommand::FortnightView => self.agenda_set_span(AgendaSpan::Fortnight, cx),
            AgendaCommand::MonthView => self.agenda_set_span(AgendaSpan::Month, cx),
            AgendaCommand::YearView => self.agenda_set_span(AgendaSpan::Year, cx),
            AgendaCommand::ResetView => {
                // Back to the configured span anchored at the
                // origin (today), undoing any `f`/`b` shift.
                let span = self.service.core_config().agenda_span;
                self.agenda.date = self.agenda.origin;
                self.agenda.shifted = false;
                self.agenda_set_span(span, cx);
            }
            AgendaCommand::ViewDispatch => self.agenda_pending_view(cx),
            AgendaCommand::CancelPending => {
                self.agenda.pending = None;
                self.agenda.digit_arg = None;
                self.prefix_arg = None;
                self.clear_which_state();
                cx.notify();
            }
            AgendaCommand::Redo => {
                self.refresh_stats();
                cx.notify();
            }
            AgendaCommand::Todo => {
                if let Some(h) = hit {
                    self.agenda_hit_todo_prompt(&h, window, cx);
                }
            }
            AgendaCommand::ClockIn => {
                if let Some(h) = hit {
                    let now = self.service.now();
                    self.agenda_apply_op(&h, window, cx, move |svc, path, s| {
                        svc.op_clock_in(path, s, now)
                    });
                }
            }
            AgendaCommand::ClockOut => {
                if let Some(h) = hit {
                    let now = self.service.now();
                    self.agenda_apply_op(&h, window, cx, move |svc, path, s| {
                        svc.op_clock_out(path, s, now)
                    });
                }
            }
            AgendaCommand::ClockCancel => {
                if let Some(h) = hit {
                    self.agenda_apply_op(&h, window, cx, move |svc, path, s| {
                        svc.op_clock_cancel(path, s)
                    });
                }
            }
            AgendaCommand::Refile => {
                if let Some(h) = hit {
                    let file = h.entry_ref.file.clone();
                    // Save-first so the refile sees the buffer text.
                    for ed in self.editors.clone() {
                        if ed.read(cx).buffer.path.as_deref() == Some(file.as_path())
                            && ed.read(cx).buffer.is_dirty()
                        {
                            let _ = ed.update(cx, |e, _| e.save());
                        }
                    }
                    self.pending_refile = Some((file, h.entry_ref.start, PathBuf::new()));
                    self.pending_inspector = None;
                    self.open_find_file(MiniMode::FindFile, "Refile to file: ", window, cx);
                }
            }
            AgendaCommand::Kill => {
                if let Some(h) = hit {
                    self.pending_confirm = Some(ConfirmKind::AgendaKill { hit: h.clone() });
                    self.open_confirm_yn(&format!("Kill \"{}\"? (y)es (n)o", h.title), window, cx);
                }
            }
            AgendaCommand::ArchiveCmd => {
                if let Some(h) = hit {
                    self.pending_confirm = Some(ConfirmKind::AgendaArchive { hit: h.clone() });
                    self.open_confirm_yn(
                        &format!("Archive \"{}\"? (y)es (n)o", h.title),
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::Schedule => {
                if let Some(h) = hit {
                    self.agenda_planning_prompt(
                        &h,
                        orgpaper_service::PlanningSlot::Scheduled,
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::DeadlineCmd => {
                if let Some(h) = hit {
                    self.agenda_planning_prompt(
                        &h,
                        orgpaper_service::PlanningSlot::Deadline,
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::DatePrompt => {
                if let Some(h) = hit {
                    let slot = match h.kind {
                        AgendaKind::Deadline => orgpaper_service::PlanningSlot::Deadline,
                        _ => orgpaper_service::PlanningSlot::Scheduled,
                    };
                    let label = match slot {
                        orgpaper_service::PlanningSlot::Scheduled => "SCHEDULED",
                        orgpaper_service::PlanningSlot::Deadline => "DEADLINE",
                    };
                    let current = self.hit_planning_date(&h, slot);
                    let prompt = Self::planning_prompt_label(label, current.as_deref());
                    self.agenda_date_prompt_text(
                        &prompt,
                        PendingAgendaPrompt::DatePrompt { hit: h.clone() },
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::DateShift(delta) => {
                if let Some(h) = hit {
                    let rep = self.agenda_repeat();
                    let slot = match h.kind {
                        AgendaKind::Deadline => orgpaper_service::PlanningSlot::Deadline,
                        _ => orgpaper_service::PlanningSlot::Scheduled,
                    };
                    let d = delta * rep;
                    let base = self
                        .hit_planning_date(&h, slot)
                        .and_then(|s| Date::parse(&s))
                        .unwrap_or(h.date);
                    // Cumulative shift from the date this entry's
                    // Shift+arrow session started at; back at that
                    // date the chip carries no delta suffix.
                    let origin = match &self.agenda.shift_base {
                        Some((f, s, b)) if *f == h.entry_ref.file && *s == h.entry_ref.start => *b,
                        _ => base,
                    };
                    let shifted = base.add_days(d);
                    let ok = self.agenda_apply_op(&h, window, cx, move |svc, path, s| {
                        svc.op_shift_planning(path, s, slot, d)
                    });
                    if ok {
                        self.agenda.shift_base =
                            Some((h.entry_ref.file.clone(), h.entry_ref.start, origin));
                        let cumulative = shifted.to_days() - origin.to_days();
                        let chip = if cumulative != 0 {
                            format!("=> {} {cumulative:+}d", timestamp_chip(shifted))
                        } else {
                            format!("=> {}", timestamp_chip(shifted))
                        };
                        self.set_status_with_chip("Timestamp changed", chip, cx);
                    }
                }
            }
            AgendaCommand::PriorityUp => {
                if let Some(h) = hit {
                    self.agenda_apply_op(&h, window, cx, move |svc, path, s| {
                        svc.op_cycle_priority(path, s, false)
                    });
                }
            }
            AgendaCommand::PriorityDown => {
                if let Some(h) = hit {
                    self.agenda_apply_op(&h, window, cx, move |svc, path, s| {
                        svc.op_cycle_priority(path, s, true)
                    });
                }
            }
            AgendaCommand::SetPriority => {
                if let Some(h) = hit {
                    self.agenda_prompt_text(
                        "Priority (A-C, 0-9, or empty clears): ",
                        PendingAgendaPrompt::Priority { hit: h.clone() },
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::SetTags => {
                if let Some(h) = hit {
                    self.agenda_prompt_text(
                        "Tags (space-separated): ",
                        PendingAgendaPrompt::Tags { hit: h.clone() },
                        window,
                        cx,
                    );
                    let init = h.tags.join(" ");
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.prefill(init);
                        mcx.notify();
                    });
                }
            }
            AgendaCommand::SetEffort => {
                if let Some(h) = hit {
                    self.agenda_prompt_text(
                        "Effort (e.g. 1:30, empty clears): ",
                        PendingAgendaPrompt::Effort { hit: h.clone() },
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::AddNote => {
                if let Some(h) = hit {
                    self.agenda_prompt_text(
                        "Note: ",
                        PendingAgendaPrompt::AddNote { hit: h.clone() },
                        window,
                        cx,
                    );
                }
            }
            AgendaCommand::BulkMark => {
                if let Some(h) = hit {
                    for _ in 0..self.agenda_repeat() {
                        self.agenda.marks.insert(AgendaMark::from(&h));
                        let n = self.agenda.selectable_count();
                        if self.agenda.selected + 1 < n {
                            self.agenda.selected += 1;
                        }
                    }
                    cx.notify();
                }
            }
            AgendaCommand::BulkMarkAll => {
                self.agenda.marks = self
                    .agenda
                    .flat_hits()
                    .iter()
                    .map(AgendaMark::from)
                    .collect();
                cx.notify();
            }
            AgendaCommand::BulkUnmark => {
                if let Some(h) = hit {
                    self.agenda.marks.remove(&AgendaMark::from(&h));
                    cx.notify();
                }
            }
            AgendaCommand::BulkUnmarkAll => {
                self.agenda.marks.clear();
                cx.notify();
            }
            AgendaCommand::BulkMarkRegexp => {
                self.agenda_prompt_text(
                    "Mark lines matching regexp: ",
                    PendingAgendaPrompt::BulkRegexpMark,
                    window,
                    cx,
                );
            }
            AgendaCommand::BulkActionPending => self.agenda_pending_bulk(cx),
            AgendaCommand::BulkDo(kind) => self.agenda_bulk_do(kind, window, cx),
            AgendaCommand::Filter => {
                self.agenda_prompt_text(
                    "Filter (+tag -tag KEY=val /regexp/): ",
                    PendingAgendaPrompt::FilterText,
                    window,
                    cx,
                );
                if let Some(raw) = &self.agenda.filter_raw {
                    let raw = raw.clone();
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.prefill(raw);
                        mcx.notify();
                    });
                }
            }
            AgendaCommand::FilterByTag => {
                let mut seen: Vec<String> = Vec::new();
                for h in self.agenda.flat_hits() {
                    for t in h.tags {
                        let t = t.trim_start_matches('@').to_string();
                        if !seen.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
                            seen.push(t);
                        }
                    }
                }
                seen.sort();
                let cands: Vec<Candidate> = seen
                    .into_iter()
                    .map(|t| Candidate::new(format!(":{t}:"), "tag", Payload::AgendaFilterTag(t)))
                    .collect();
                self.agenda_prompt_list(
                    "Filter by tag: ",
                    PendingAgendaPrompt::FilterText,
                    cands,
                    window,
                    cx,
                );
            }
            AgendaCommand::FilterByRegexp => {
                self.agenda_prompt_text(
                    "Filter by headline regexp: ",
                    PendingAgendaPrompt::FilterRegexp,
                    window,
                    cx,
                );
            }
            AgendaCommand::FilterByEffort => {
                self.agenda_prompt_text(
                    "Filter by effort (<0:10, >1:00, =1:00): ",
                    PendingAgendaPrompt::FilterEffort,
                    window,
                    cx,
                );
            }
            AgendaCommand::FilterByCategory => {
                if let Some(h) = hit {
                    self.agenda.category_filter = Some(h.category.clone());
                    self.agenda.selected = 0;
                    self.agenda.ensure_frames = 2;
                    self.refresh_agenda_hits();
                }
                cx.notify();
            }
            AgendaCommand::FilterByTopHeadline => {
                if let Some(h) = hit {
                    let title = h.top_headline.clone();
                    let m = orgpaper_core::matcher::top_headline_matcher(&title);
                    self.agenda.filter_raw = Some(format!("^{title}"));
                    self.agenda.matcher = Some(m);
                    self.agenda.selected = 0;
                    self.agenda.ensure_frames = 2;
                    self.refresh_agenda_hits();
                }
                cx.notify();
            }
            AgendaCommand::FilterRemoveAll => {
                self.agenda.matcher = None;
                self.agenda.filter_raw = None;
                self.agenda.category_filter = None;
                self.agenda.selected = 0;
                self.agenda.ensure_frames = 2;
                self.refresh_agenda_hits();
                cx.notify();
            }
            AgendaCommand::SaveAll => {
                for ed in self.editors.clone() {
                    if ed.read(cx).buffer.is_dirty() {
                        if let Err(e) = ed.update(cx, |e, _| e.save()) {
                            self.set_status(e, cx);
                        }
                    }
                }
                self.refresh_stats();
                cx.notify();
            }
            AgendaCommand::Quit => {
                self.agenda.open = false;
                self.agenda.focused = false;
                self.agenda.pending = None;
                self.prefix_arg = None;
                self.close_agenda_menu();
                self.focus_editor_view(window, cx);
                cx.notify();
            }
            AgendaCommand::FollowToggle => {
                self.agenda.follow = !self.agenda.follow;
                self.set_status(
                    if self.agenda.follow {
                        "Follow mode on"
                    } else {
                        "Follow mode off"
                    },
                    cx,
                );
                if self.agenda.follow {
                    if let Some(h) = hit {
                        self.agenda_open_hit(&h, AgendaOpenMode::Show, window, cx);
                        self.agenda.focused = true;
                        cx.notify();
                    }
                }
            }
            AgendaCommand::AppendView => {
                self.open_agenda_dispatcher(true, window, cx);
            }
            AgendaCommand::DeleteOtherWindows => {
                if let Some(h) = hit {
                    self.agenda_open_hit(&h, AgendaOpenMode::SwitchTo, window, cx);
                }
            }
            AgendaCommand::Undo => {
                if let Some((file, before, _after)) = self.agenda.undo_stack.pop() {
                    match self.service.read_file(&file) {
                        Ok((_, hash)) => {
                            match self.service.write_file(&file, &before, Some(hash)) {
                                Ok(_) => {
                                    self.reload_buffers_of(&file, cx);
                                    self.refresh_agenda_hits();
                                }
                                Err(e) => self.set_status(e.to_string(), cx),
                            }
                        }
                        Err(e) => self.set_status(e, cx),
                    }
                } else {
                    self.set_status("Nothing to undo in agenda", cx);
                }
                cx.notify();
            }
            AgendaCommand::Motion(_)
            | AgendaCommand::Digit(_)
            | AgendaCommand::UniversalArg
            | AgendaCommand::SearchForward
            | AgendaCommand::SearchBackward => {
                unreachable!()
            }
        }
        self.prefix_arg = None;
        self.agenda.digit_arg = None;
    }

    fn agenda_pending_view(&mut self, cx: &mut Context<Self>) {
        self.agenda.pending = Some(AgendaPending::ViewDispatch);
        self.which_prefix = vec![];
        self.which_since = Some(Instant::now());
        self.which_gen += 1;
        self.which_page = 0;
        self.which_wait = false;
        self.spawn_agenda_which_wakeup(cx);
        cx.notify();
    }

    fn agenda_pending_bulk(&mut self, cx: &mut Context<Self>) {
        self.agenda.pending = Some(AgendaPending::BulkAction);
        self.which_prefix = vec![];
        self.which_since = Some(Instant::now());
        self.which_gen += 1;
        self.which_page = 0;
        self.which_wait = false;
        self.spawn_agenda_which_wakeup(cx);
        cx.notify();
    }

    /// Repaint once the which-key delay elapses (the global-trie
    /// path gets this from `note_pending_started`; agenda pending
    /// prefixes set `which_since` directly and need their own
    /// wakeup, or the table renders only on an unrelated repaint).
    fn spawn_agenda_which_wakeup(&mut self, cx: &mut Context<Self>) {
        let generation = self.which_gen;
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(650))
                    .await;
                let _ = this.update(cx, |ws, cx| {
                    if ws.which_gen == generation && ws.agenda.pending.is_some() {
                        cx.notify();
                    }
                });
            },
        )
        .detach();
    }

    fn agenda_bulk_do(&mut self, kind: BulkKind, window: &mut Window, cx: &mut Context<Self>) {
        self.agenda.pending = None;
        let hits = self.agenda_bulk_hits();
        if hits.is_empty() {
            self.set_status(
                if self.agenda.marks.is_empty() {
                    "No entry marked"
                } else {
                    "Marked entries not visible"
                },
                cx,
            );
            return;
        }
        match kind {
            BulkKind::Todo => {
                let file = hits[0].entry_ref.file.clone();
                let seqs = self.service.file_todo_sequences(&file).unwrap_or_default();
                let mut cands = vec![Candidate::new(
                    "(none)",
                    "no keyword",
                    Payload::AgendaTodo(None),
                )];
                for seq in &seqs {
                    for kw in seq.all_keywords() {
                        cands.push(Candidate::new(
                            kw.clone(),
                            "bulk TODO",
                            Payload::AgendaTodo(Some(kw)),
                        ));
                    }
                }
                self.agenda_prompt_list(
                    "Bulk TODO state: ",
                    PendingAgendaPrompt::BulkTodo,
                    cands,
                    window,
                    cx,
                );
            }
            BulkKind::Archive => {
                self.agenda_bulk_archive(&hits, cx);
                self.agenda.marks.clear();
            }
            BulkKind::Refile => {
                self.agenda_prompt_text(
                    "Refile to file: ",
                    PendingAgendaPrompt::BulkRefile { hits },
                    window,
                    cx,
                );
            }
            BulkKind::Schedule => {
                self.agenda_date_prompt_text(
                    "Schedule all on: ",
                    PendingAgendaPrompt::BulkSchedule { deadline: false },
                    window,
                    cx,
                );
            }
            BulkKind::Deadline => {
                self.agenda_date_prompt_text(
                    "Deadline all on: ",
                    PendingAgendaPrompt::BulkSchedule { deadline: true },
                    window,
                    cx,
                );
            }
        }
    }

    fn exec_org_id_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.exec_org_id(OrgIdMode::New, window, cx);
    }

    /// Emacs `org-id-get-create` / `org-id-copy` core: return the
    /// entry's `:ID:`, creating and stamping one first when it has
    /// none. `New` is the legacy `org-id-new` palette name, kept
    /// as an alias (in Emacs `org-id-new` is the non-interactive
    /// generator; the interactive command is `org-id-get-create`).
    fn exec_org_id(&mut self, mode: OrgIdMode, window: &mut Window, cx: &mut Context<Self>) {
        // Echo / copy the outcome for an id that already exists.
        let existing = |ws: &mut Self, id: &str, cx: &mut Context<Self>| match mode {
            OrgIdMode::New => ws.set_status("Entry already has an ID", cx),
            OrgIdMode::GetCreate => ws.set_status(format!("ID: {id}"), cx),
            OrgIdMode::Copy => {
                crate::editor::copy_to_kill_ring(cx, id);
                ws.set_status(format!("Copied ID {id}"), cx);
            }
        };
        let created = |ws: &mut Self, id: &str, cx: &mut Context<Self>| match mode {
            OrgIdMode::Copy => {
                crate::editor::copy_to_kill_ring(cx, id);
                ws.set_status(format!("Copied ID {id}"), cx);
            }
            _ => ws.set_status(format!("Created ID {id}"), cx),
        };
        if self.agenda.focused && self.agenda.open {
            if let Some(h) = self.agenda_selected_hit() {
                if let Some(id) = &h.entry_ref.id {
                    let id = id.clone();
                    existing(self, &id, cx);
                    return;
                }
                let id = OrgService::new_uuid();
                let id_for_op = id.clone();
                if self.agenda_apply_op(&h, window, cx, move |svc, path, s| {
                    svc.op_set_property(path, s, "ID", Some(&id_for_op))
                }) {
                    created(self, &id, cx);
                }
                return;
            }
        }
        let ed = self.focused_editor();
        let path = match ed.read(cx).buffer.path.clone() {
            Some(p) => p,
            None => {
                self.set_status("No file for this buffer", cx);
                return;
            }
        };
        let text = ed.read(cx).buffer.text.clone();
        let caret = ed.read(cx).buffer.cursor();
        let entries =
            orgpaper_core::model::parse_entries(&text, &path, &self.service.core_config());
        let Some(entry) = entries.iter().rfind(|e| e.start <= caret) else {
            self.set_status("No entry at point", cx);
            return;
        };
        if let Some(id) = &entry.id {
            let id = id.clone();
            existing(self, &id, cx);
            return;
        }
        let start = entry.start;
        let id = OrgService::new_uuid();
        match orgpaper_core::ops::set_property(
            &text,
            &self.service.core_config(),
            start,
            "ID",
            Some(&id),
        ) {
            Ok(edited) => {
                ed.update(cx, |e, ecx| {
                    e.buffer.apply_edited(&edited, crate::buffer::Group::New);
                    ecx.notify();
                });
                created(self, &id, cx);
            }
            Err(e) => self.set_status(e.to_string(), cx),
        }
    }

    /// `M-x org-id-goto`: ask for an ID and jump to its entry in
    /// the index (no id-location file to maintain here).
    fn exec_org_id_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_agenda_prompt = Some(PendingAgendaPrompt::IdGoto);
        self.open_minibuffer(MiniMode::TextPrompt, "ID: ", Vec::new(), window, cx);
    }

    fn close_agenda_menu(&mut self) {
        self.agenda_menu = None;
        self.agenda_menu_submenu = None;
    }

    /// Build the agenda row menu for `hit`. Unavailable items are
    /// omitted entirely (the menu stays short) — Clock in/out are
    /// shown only when the hit's clock state allows them.
    fn build_agenda_menu_items(&self, hit: &AgendaHit) -> Vec<AgendaMenuItem> {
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

    fn open_agenda_context_menu(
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

    fn agenda_items_to_native(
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

    fn exec_agenda_menu_action(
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

    /// Map a keystroke in the focused panel to an agenda command.
    /// Pure with respect to `ks` + `self.agenda.pending` (the unit
    /// test covers the table); both profiles use the same map.
    fn agenda_key_command(&self, ks: &gpui::Keystroke) -> Option<AgendaCommand> {
        Self::agenda_key_command_for(
            self.agenda.pending,
            self.agenda.digit_arg,
            self.prefix_arg.is_some(),
            ks,
        )
    }

    /// Pure panel key table (see `WorkspaceView::agenda_key_command`);
    /// factored out so the mapping is unit-testable without a view
    /// instance (called as `WorkspaceView::agenda_key_command_for`).
    fn agenda_key_command_for(
        pending: Option<AgendaPending>,
        digit_arg: Option<i64>,
        prefix_active: bool,
        ks: &gpui::Keystroke,
    ) -> Option<AgendaCommand> {
        let m = &ks.modifiers;
        // GPUI delivers the spacebar as "space" and shifted letters
        // as the lowercase key with shift held and the uppercase
        // character in `key_char` — normalize both to the character
        // the tables below match on.
        let key_owned: String = if ks.key == "space" {
            " ".to_string()
        } else if m.shift {
            match ks.key_char.as_deref() {
                Some(c) if c.chars().count() == 1 => c.to_string(),
                _ => ks.key.clone(),
            }
        } else {
            ks.key.clone()
        };
        let key = key_owned.as_str();
        // C-u universal argument; digits accumulate after it (and
        // after a previous digit). Plain digits start an argument
        // only in the panel (Emacs digit-argument).
        if m.control && !m.alt && !m.platform && key == "u" {
            return Some(AgendaCommand::UniversalArg);
        }
        if prefix_active && !m.control && !m.alt && !m.platform {
            if key.len() == 1 && key.chars().all(|c| c.is_ascii_digit()) {
                if let Ok(d) = key.parse::<i64>() {
                    return Some(AgendaCommand::Digit(d));
                }
            }
        }
        if !m.control
            && !m.alt
            && !m.platform
            && !m.shift
            && key.len() == 1
            && key.chars().all(|c| c.is_ascii_digit())
            && digit_arg.is_some()
        {
            if let Ok(d) = key.parse::<i64>() {
                return Some(AgendaCommand::Digit(d));
            }
        }
        // C-_ undo (in the panel; falls through otherwise so the
        // editor's own undo keeps working outside).
        if m.control && !m.alt && !m.platform && key == "_" {
            return Some(AgendaCommand::Undo);
        }
        // Pending prefixes first.
        match pending {
            Some(AgendaPending::ViewDispatch) => {
                if m.control || m.alt || m.platform {
                    return None;
                }
                return match key {
                    "d" => Some(AgendaCommand::DayView),
                    "w" => Some(AgendaCommand::WeekView),
                    "t" => Some(AgendaCommand::FortnightView),
                    "m" => Some(AgendaCommand::MonthView),
                    "y" => Some(AgendaCommand::YearView),
                    " " => Some(AgendaCommand::ResetView),
                    "q" | "escape" => Some(AgendaCommand::CancelPending),
                    _ => Some(AgendaCommand::CancelPending),
                };
            }
            Some(AgendaPending::BulkAction) => {
                if m.control || m.alt || m.platform {
                    return None;
                }
                return match key {
                    "t" => Some(AgendaCommand::BulkDo(BulkKind::Todo)),
                    "$" => Some(AgendaCommand::BulkDo(BulkKind::Archive)),
                    "r" => Some(AgendaCommand::BulkDo(BulkKind::Refile)),
                    "s" => Some(AgendaCommand::BulkDo(BulkKind::Schedule)),
                    "d" => Some(AgendaCommand::BulkDo(BulkKind::Deadline)),
                    "q" | "escape" => Some(AgendaCommand::CancelPending),
                    _ => Some(AgendaCommand::CancelPending),
                };
            }
            None => {}
        }

        // Shift+arrows move the entry's timestamp / priority, not
        // the selection (they must win over the plain arrow arms
        // below and over the control block).
        if m.shift && !m.alt && !m.platform {
            match key {
                "left" => return Some(AgendaCommand::DateShift(-1)),
                "right" => return Some(AgendaCommand::DateShift(1)),
                "up" => return Some(AgendaCommand::PriorityUp),
                "down" => return Some(AgendaCommand::PriorityDown),
                _ => {}
            }
        }
        let plain = !m.control && !m.alt && !m.platform;
        // C-c sequences belong to the global keymap / contextual
        // handling below; C-w is agenda refile when focused.
        if m.control && !m.alt && !m.platform {
            return match key {
                "n" => Some(AgendaCommand::Motion(1)),
                "p" => Some(AgendaCommand::Motion(-1)),
                "w" => Some(AgendaCommand::Refile),
                "k" => Some(AgendaCommand::Kill),
                // C-s / C-r: incremental search over the panel
                // rows (Emacs isearch in the agenda buffer).
                // Scheduling stays C-c C-s via the global trie.
                "s" => Some(AgendaCommand::SearchForward),
                "r" => Some(AgendaCommand::SearchBackward),
                "d" => Some(AgendaCommand::DeadlineCmd),
                // No C-x arm: C-x starts a global prefix sequence
                // (C-x C-s save, …) even in the focused panel.
                "h" | "e" => None,
                _ => None,
            };
        }
        if !plain {
            return match (key, m.shift) {
                ("left", true) => Some(AgendaCommand::DateShift(-1)),
                ("right", true) => Some(AgendaCommand::DateShift(1)),
                ("up", true) => Some(AgendaCommand::PriorityUp),
                ("down", true) => Some(AgendaCommand::PriorityDown),
                _ => None,
            };
        }
        if m.shift && key.len() == 1 {
            // Shifted letters/symbols are commands too (I/O, SPC…).
            return Some(match key {
                "I" => AgendaCommand::ClockIn,
                "O" => AgendaCommand::ClockOut,
                "X" => AgendaCommand::ClockCancel,
                "L" => AgendaCommand::Recenter,
                "F" => AgendaCommand::FollowToggle,
                "A" => AgendaCommand::AppendView,
                "B" => AgendaCommand::BulkActionPending,
                "U" => AgendaCommand::BulkUnmarkAll,
                "T" => AgendaCommand::SetTags,
                "+" => AgendaCommand::PriorityUp,
                "-" => AgendaCommand::PriorityDown,
                "*" => AgendaCommand::BulkMarkAll,
                "%" => AgendaCommand::BulkMarkRegexp,
                "$" => AgendaCommand::BulkDo(BulkKind::Archive),
                "|" => AgendaCommand::FilterRemoveAll,
                " " => AgendaCommand::ShowEntry,
                // Shifted symbols reach here with shift held on
                // some platforms (e.g. macOS Shift+- is `-`+`_`).
                "_" => AgendaCommand::FilterByEffort,
                ">" => AgendaCommand::DatePrompt,
                "<" => AgendaCommand::FilterByCategory,
                "^" => AgendaCommand::FilterByTopHeadline,
                "," => AgendaCommand::SetPriority,
                ":" => AgendaCommand::SetTags,
                "/" => AgendaCommand::Filter,
                "\\" => AgendaCommand::FilterByTag,
                "=" => AgendaCommand::FilterByRegexp,
                _ => AgendaCommand::CancelPending,
            });
        }
        match key {
            "enter" => Some(AgendaCommand::SwitchTo),
            "tab" => Some(AgendaCommand::Goto),
            "escape" => Some(AgendaCommand::CancelPending),
            "down" | "right" => Some(AgendaCommand::Motion(1)),
            "up" | "left" => Some(AgendaCommand::Motion(-1)),
            "n" => Some(AgendaCommand::Motion(1)),
            "p" => Some(AgendaCommand::Motion(-1)),
            "q" | "x" => Some(AgendaCommand::Quit),
            " " => Some(AgendaCommand::ShowEntry),
            "r" | "g" => Some(AgendaCommand::Redo),
            "t" => Some(AgendaCommand::Todo),
            "o" => Some(AgendaCommand::DeleteOtherWindows),
            "a" => Some(AgendaCommand::ArchiveCmd),
            "e" => Some(AgendaCommand::SetEffort),
            "z" => Some(AgendaCommand::AddNote),
            "s" => Some(AgendaCommand::SaveAll),
            "j" => Some(AgendaCommand::GotoDate),
            "." => Some(AgendaCommand::GotoToday),
            "f" => Some(AgendaCommand::Later),
            "b" => Some(AgendaCommand::Earlier),
            "v" => Some(AgendaCommand::ViewDispatch),
            "d" => Some(AgendaCommand::DayView),
            "w" => Some(AgendaCommand::WeekView),
            "y" => Some(AgendaCommand::YearView),
            "m" => Some(AgendaCommand::BulkMark),
            "u" => Some(AgendaCommand::BulkUnmark),
            "B" => Some(AgendaCommand::BulkActionPending),
            ">" => Some(AgendaCommand::DatePrompt),
            "," => Some(AgendaCommand::SetPriority),
            ":" => Some(AgendaCommand::SetTags),
            "/" => Some(AgendaCommand::Filter),
            "\\" => Some(AgendaCommand::FilterByTag),
            "=" => Some(AgendaCommand::FilterByRegexp),
            "_" => Some(AgendaCommand::FilterByEffort),
            "<" => Some(AgendaCommand::FilterByCategory),
            "^" => Some(AgendaCommand::FilterByTopHeadline),
            "|" => Some(AgendaCommand::FilterRemoveAll),
            "+" => Some(AgendaCommand::PriorityUp),
            "-" => Some(AgendaCommand::PriorityDown),
            "*" => Some(AgendaCommand::BulkMarkAll),
            "%" => Some(AgendaCommand::BulkMarkRegexp),
            "$" => Some(AgendaCommand::BulkDo(BulkKind::Archive)),
            _ => {
                if key.len() == 1 && key.chars().all(|c| c.is_ascii_digit()) {
                    key.parse::<i64>().ok().map(AgendaCommand::Digit)
                } else {
                    None
                }
            }
        }
    }

    fn handle_agenda_prompt_accept(
        &mut self,
        pending: PendingAgendaPrompt,
        input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = input.trim();
        match pending {
            PendingAgendaPrompt::GotoDate => match parse_date_input(text, self.service.today()) {
                DateInput::Date(d) => {
                    self.agenda.origin = self.service.today();
                    self.agenda.date = d;
                    self.agenda.shifted = d != self.agenda.origin;
                    self.agenda.ensure_frames = 2;
                    self.refresh_agenda_hits();
                }
                DateInput::Clear => {}
                DateInput::Invalid => self.set_status(format!("Cannot parse date {text:?}"), cx),
            },
            PendingAgendaPrompt::IdGoto => {
                if text.is_empty() {
                    self.set_status("Empty ID", cx);
                } else {
                    match self.service.entry_by_id(text) {
                        Some(entry) => {
                            self.open_file(&entry.file, None, cx);
                            let start = entry.start;
                            let ed = self.focused_editor();
                            ed.update(cx, |e, ecx| {
                                e.buffer.collapse(start.min(e.buffer.text.len()));
                                ecx.notify();
                            });
                            self.agenda.focused = false;
                            self.focus_editor_view(window, cx);
                        }
                        None => self.set_status(format!("No entry with ID {text}"), cx),
                    }
                }
            }
            PendingAgendaPrompt::FilterText => {
                let f = if let Some(prev) = &self.agenda.filter_raw {
                    if let Some(rest) = text.strip_prefix('+') {
                        if !rest.starts_with('+') {
                            format!("{prev}{text}")
                        } else {
                            text.to_string()
                        }
                    } else {
                        text.to_string()
                    }
                } else {
                    text.to_string()
                };
                self.agenda_apply_filter(&f, cx);
            }
            PendingAgendaPrompt::FilterRegexp => {
                let expr = format!("/{text}/");
                self.agenda_apply_filter(&expr, cx);
            }
            PendingAgendaPrompt::FilterEffort => {
                let expr = format!("Effort{text}");
                self.agenda_apply_filter(&expr, cx);
            }
            PendingAgendaPrompt::TagsExpr { todo_only } => {
                let append = self.pending_agenda_append;
                self.pending_agenda_append = false;
                if text.is_empty() {
                    self.set_status("Empty match", cx);
                } else {
                    self.agenda_set_spec(
                        AgendaSpecKey::Tags {
                            raw: text.to_string(),
                            todo_only,
                        },
                        append,
                        window,
                        cx,
                    );
                }
            }
            PendingAgendaPrompt::SearchWords { todo_only } => {
                let append = self.pending_agenda_append;
                self.pending_agenda_append = false;
                let (body_only, words) = match text.strip_prefix("b:") {
                    Some(w) => (true, w.trim()),
                    None => (false, text),
                };
                if words.is_empty() {
                    self.set_status("Empty search", cx);
                } else if body_only {
                    let hits = self.service.search_body(words);
                    let today = self.service.today();
                    self.agenda.spec_key = AgendaSpecKey::Search {
                        raw: words.to_string(),
                        todo_only,
                    };
                    let mut section_hits: Vec<AgendaHit> = Vec::new();
                    for h in hits {
                        let e = &h.entry;
                        if todo_only && e.todo.is_none() {
                            continue;
                        }
                        if e.is_done {
                            continue;
                        }
                        section_hits.push(AgendaHit {
                            entry_ref: orgpaper_core::model::EntryRef::from_entry(e),
                            title: e.title.clone(),
                            todo: e.todo.clone(),
                            is_done: e.is_done,
                            priority_cookie: e.priority.map(|p| p.cookie()),
                            kind: AgendaKind::Search,
                            date: today,
                            category: e
                                .file
                                .file_stem()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "General".to_string()),
                            tags: e.tags_all.clone(),
                            time_label: None,
                            label: String::new(),
                            effort: e.effective_effort().map(|s| s.to_string()),
                            top_headline: String::new(),
                            clock_started_minutes: e
                                .running_clock
                                .as_ref()
                                .and_then(|t| t.absolute_minutes()),
                        });
                    }
                    self.agenda.sections = vec![AgendaSection {
                        title: Some(format!("Search: {words}")),
                        hits: section_hits,
                        grouped_by_day: false,
                        span: None,
                    }];
                    self.agenda.selected = 0;
                    self.agenda.ensure_frames = 2;
                    self.agenda.open = true;
                    self.agenda.focused = true;
                } else {
                    self.agenda_set_spec(
                        AgendaSpecKey::Search {
                            raw: words.to_string(),
                            todo_only,
                        },
                        append,
                        window,
                        cx,
                    );
                }
            }
            PendingAgendaPrompt::StuckExpr => {
                let append = self.pending_agenda_append;
                self.pending_agenda_append = false;
                let raw = if text.is_empty() {
                    self.service.core_config().stuck_match.clone()
                } else {
                    text.to_string()
                };
                self.agenda_set_spec(AgendaSpecKey::Stuck { raw }, append, window, cx);
            }
            PendingAgendaPrompt::TodoNote { hit, state } => {
                let note = if text.is_empty() {
                    None
                } else {
                    Some(text.to_string())
                };
                let now = self.service.now();
                let st = state.clone();
                self.agenda_apply_op(&hit, window, cx, move |svc, path, s| {
                    svc.op_set_todo_with_note(path, s, st.as_deref(), note.as_deref(), now)
                });
            }
            PendingAgendaPrompt::Planning { slot, hit } => {
                match parse_date_input(text, self.service.today()) {
                    DateInput::Date(d) => {
                        let _ = d;
                        self.agenda_apply_op(&hit, window, cx, move |svc, path, s| {
                            svc.op_set_planning_date(path, s, slot, Some(d))
                        });
                    }
                    DateInput::Clear => {
                        self.agenda_apply_op(&hit, window, cx, move |svc, path, s| {
                            svc.op_set_planning_date(path, s, slot, None)
                        });
                    }
                    DateInput::Invalid => {
                        self.set_status(format!("Cannot parse date {text:?}"), cx)
                    }
                }
            }
            PendingAgendaPrompt::DatePrompt { hit } => {
                let slot = match hit.kind {
                    AgendaKind::Deadline => orgpaper_service::PlanningSlot::Deadline,
                    _ => orgpaper_service::PlanningSlot::Scheduled,
                };
                match parse_date_input(text, self.service.today()) {
                    DateInput::Date(d) => {
                        self.agenda_apply_op(&hit, window, cx, move |svc, path, s| {
                            svc.op_set_planning_date(path, s, slot, Some(d))
                        });
                    }
                    DateInput::Clear => {
                        self.set_status("Timestamp kept (empty answer)", cx);
                    }
                    DateInput::Invalid => {
                        self.set_status(format!("Cannot parse date {text:?}"), cx)
                    }
                }
            }
            PendingAgendaPrompt::Priority { hit } => {
                let value = if text.is_empty() {
                    None
                } else {
                    match Priority::parse(text) {
                        Some(p) => Some(p),
                        None => {
                            self.set_status(format!("Cannot parse priority {text:?}"), cx);
                            return;
                        }
                    }
                };
                self.agenda_apply_op(&hit, window, cx, move |svc, path, s| {
                    svc.op_set_priority(path, s, value)
                });
            }
            PendingAgendaPrompt::Tags { hit } => {
                let tags: Vec<String> = text
                    .split_whitespace()
                    .map(|t| t.trim_matches(':').to_string())
                    .filter(|t| !t.is_empty())
                    .collect();
                self.agenda_apply_op(&hit, window, cx, move |svc, path, s| {
                    svc.op_set_tags(path, s, &tags)
                });
            }
            PendingAgendaPrompt::Effort { hit } => {
                let value = if text.is_empty() {
                    None
                } else {
                    Some(text.to_string())
                };
                self.agenda_apply_op(&hit, window, cx, move |svc, path, s| {
                    svc.op_set_property(path, s, "Effort", value.as_deref())
                });
            }
            PendingAgendaPrompt::AddNote { hit } => {
                if text.is_empty() {
                    self.set_status("Empty note, nothing written", cx);
                } else {
                    let now = self.service.now();
                    let note = text.to_string();
                    self.agenda_apply_op(&hit, window, cx, move |svc, path, s| {
                        svc.op_add_note(path, s, &note, now)
                    });
                }
            }
            PendingAgendaPrompt::BulkTodo => {
                // The state choice arrived via the payload branch;
                // a bare text answer names the keyword directly.
                let state = if text.is_empty() {
                    None
                } else {
                    Some(text.to_string())
                };
                let hits = self.agenda_bulk_hits();
                self.agenda_bulk_todo(&hits, state, cx);
                self.agenda.marks.clear();
            }
            PendingAgendaPrompt::BulkSchedule { deadline } => {
                let hits = self.agenda_bulk_hits();
                match parse_date_input(text, self.service.today()) {
                    DateInput::Date(d) => {
                        let slot = if deadline {
                            orgpaper_service::PlanningSlot::Deadline
                        } else {
                            orgpaper_service::PlanningSlot::Scheduled
                        };
                        let now = self.service.now();
                        let _ = now;
                        for h in &hits {
                            let _ = self.service.op_set_planning_date(
                                &h.entry_ref.file,
                                h.entry_ref.start,
                                slot,
                                Some(d),
                            );
                            self.reload_buffers_of(&h.entry_ref.file.clone(), cx);
                        }
                        self.agenda.marks.clear();
                        self.refresh_agenda_hits();
                    }
                    _ => self.set_status(format!("Cannot parse date {text:?}"), cx),
                }
            }
            PendingAgendaPrompt::BulkRefile { hits } => {
                // Typed paths resolve like elsewhere: `~/` expands,
                // relative paths are under the org directory. A
                // missing destination file is created by refile.
                let raw_dest = PathBuf::from(text);
                let dest = if raw_dest.is_absolute() {
                    raw_dest
                } else if let Some(rest) = text.strip_prefix("~/") {
                    dirs_home().join(rest)
                } else {
                    self.service.config().org_dir.join(raw_dest)
                };
                let now = self.service.now();
                // Descending offsets per file keep the remaining
                // hits' starts valid as entries are removed.
                let mut ordered = hits.clone();
                ordered.sort_by(|a, b| {
                    a.entry_ref
                        .file
                        .cmp(&b.entry_ref.file)
                        .then_with(|| b.entry_ref.start.cmp(&a.entry_ref.start))
                });
                let mut moved = 0usize;
                for h in &ordered {
                    if let Err(e) = self.service.refile_entry(
                        &h.entry_ref.file,
                        h.entry_ref.start,
                        &dest,
                        None,
                        now,
                    ) {
                        self.set_status(e, cx);
                        break;
                    }
                    moved += 1;
                }
                if moved == ordered.len() && moved > 0 {
                    self.set_status(format!("Bulk: {moved} entries refiled"), cx);
                }
                for f in hits
                    .iter()
                    .map(|h| h.entry_ref.file.clone())
                    .collect::<HashSet<_>>()
                {
                    self.reload_buffers_of(&f, cx);
                }
                let dest_abs = canon_or(dest.clone());
                self.reload_buffers_of(&dest_abs, cx);
                self.agenda.marks.clear();
                self.refresh_agenda_hits();
                cx.notify();
            }
            PendingAgendaPrompt::BulkRegexpMark => {
                let re = orgpaper_core::regexp::EmacsRegexp::new(text);
                for h in self.agenda.flat_hits() {
                    if re.is_match(&h.title) || h.tags.iter().any(|t| re.is_match(t)) {
                        self.agenda.marks.insert(AgendaMark::from(&h));
                    }
                }
                cx.notify();
            }
        }
    }

    fn handle_minibuffer_accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.minibuffer.read(cx).state.mode;
        let input = self.minibuffer.read(cx).state.input.clone();
        // Confirm mode: single-key answers (also immediate y/n/r keys).
        if mode == MiniMode::Confirm {
            let ch = input.trim().to_lowercase();
            let answer = if ["s", "d", "c", "y", "n", "r"].contains(&ch.as_str()) {
                ch.clone()
            } else {
                "c".to_string()
            };
            self.dispatch_confirm_answer(&answer, window, cx);
            return;
        }
        if mode == MiniMode::SpellLanguages {
            // RET confirms the whole comma-separated line.
            self.spell_languages_apply_from_input(window, cx);
            return;
        }
        if mode == MiniMode::SpellLanguagesSave {
            let (chosen, bid, payload) = {
                let mb = self.minibuffer.read(cx);
                (
                    mb.state.spell_chosen.clone(),
                    mb.state.spell_buffer_id,
                    mb.state.accept(),
                )
            };
            self.close_minibuffer(window, cx);
            match (payload, bid) {
                (Some(Payload::SpellSaveToFile), Some(bid)) => {
                    self.save_spell_languages_to_file(bid, &chosen, cx)
                }
                _ => self.set_status("Spell languages set for this buffer", cx),
            }
            return;
        }
        // Text prompts for agenda actions resolve here. List
        // pickers (TODO state, bulk TODO) also set a pending prompt
        // but resolve through their payloads in the Palette branch.
        if self.pending_agenda_prompt.is_some() && mode != MiniMode::Palette {
            let pending = self.pending_agenda_prompt.take();
            self.close_minibuffer(window, cx);
            self.handle_agenda_prompt_accept(pending.expect("checked"), &input, window, cx);
            return;
        }
        if mode == MiniMode::Palette {
            // Typed free-text fallbacks for list pickers.
            if self.minibuffer.read(cx).state.accept().is_none() {
                if self.pending_refile.is_some() {
                    let dest = self
                        .pending_refile
                        .as_ref()
                        .map(|(_, _, d)| d.clone())
                        .unwrap_or_default();
                    self.close_minibuffer(window, cx);
                    let h = input.trim();
                    let heading = if h.is_empty() {
                        None
                    } else {
                        Some(h.to_string())
                    };
                    self.do_refile_finish(dest, heading, cx);
                    return;
                }
                if self.pending_agenda_prompt.is_some() {
                    let pending = self.pending_agenda_prompt.take();
                    self.close_minibuffer(window, cx);
                    self.handle_agenda_prompt_accept(pending.expect("checked"), &input, window, cx);
                    return;
                }
            }
            if let Some(payload) = self.minibuffer.read(cx).state.accept() {
                match payload {
                    Payload::AgendaTodo(state) => {
                        self.close_minibuffer(window, cx);
                        match self.pending_agenda_prompt.take() {
                            Some(PendingAgendaPrompt::TodoNote { hit, .. }) => {
                                self.agenda_after_todo_choice(&hit, state, window, cx);
                            }
                            Some(PendingAgendaPrompt::BulkTodo) => {
                                let hits = self.agenda_bulk_hits();
                                self.agenda_bulk_todo(&hits, state, cx);
                                self.agenda.marks.clear();
                            }
                            _ => {}
                        }
                        return;
                    }
                    Payload::AgendaTodoKeyword(kw) => {
                        let append = self.pending_agenda_append;
                        self.pending_agenda_append = false;
                        self.close_minibuffer(window, cx);
                        self.agenda_set_spec(
                            AgendaSpecKey::TodoSelect { keyword: kw },
                            append,
                            window,
                            cx,
                        );
                        return;
                    }
                    Payload::AgendaFilterTag(tag) => {
                        self.close_minibuffer(window, cx);
                        self.agenda_apply_filter(&format!("+{tag}"), cx);
                        return;
                    }
                    Payload::RefileHeading(heading) => {
                        self.close_minibuffer(window, cx);
                        if let Some((_, _, dest)) = self.pending_refile.clone() {
                            let h = if heading.is_empty() {
                                None
                            } else {
                                Some(heading)
                            };
                            self.do_refile_finish(dest, h, cx);
                        }
                        return;
                    }
                    _ => {}
                }
            }
        }
        if mode == MiniMode::TextPrompt {
            // Take pending-create before close clears it.
            let create_parent = self.pending_create.take();
            let rename_old = self.pending_rename.take();
            let make_directory_prompt = std::mem::take(&mut self.pending_make_directory);
            let structure_prompt = std::mem::take(&mut self.pending_structure_template);
            let emphasize_prompt = std::mem::take(&mut self.pending_emphasize);
            self.close_minibuffer(window, cx);
            if let Some(parent) = create_parent {
                let name = input.trim().trim_end_matches('/').to_string();
                let is_folder = input.trim().ends_with('/');
                if !name.is_empty() {
                    // Sanitize: keep the entry inside the parent.
                    let rel = Path::new(&name);
                    let safe: PathBuf = rel
                        .components()
                        .filter(|c| matches!(c, std::path::Component::Normal(_)))
                        .map(|c| c.as_os_str().to_os_string())
                        .collect();
                    if !safe.as_os_str().is_empty() {
                        let target = parent.join(&safe);
                        let result = if is_folder {
                            self.service.create_dir(&target)
                        } else {
                            self.service.create_file(&target)
                        };
                        match result {
                            Ok(()) => {
                                self.expand_dir_chain(&parent);
                                self.refresh_files();
                                if is_folder {
                                    self.set_status(
                                        format!("Created folder {}", target.display()),
                                        cx,
                                    );
                                } else {
                                    self.open_file_replace(&target, None, cx);
                                    self.focus_editor_view(window, cx);
                                }
                            }
                            Err(e) => self.set_status(e, cx),
                        }
                    }
                }
                return;
            }
            if structure_prompt {
                let action = match input.trim().to_lowercase().as_str() {
                    "src" => Some(EditorMenuAction::InsertSrc),
                    "quote" => Some(EditorMenuAction::InsertQuote),
                    "comment" => Some(EditorMenuAction::InsertComment),
                    _ => None,
                };
                match action {
                    Some(a) => self.do_editor_action(a, window, cx),
                    None => {
                        self.set_status("Structure template type must be src, quote or comment", cx)
                    }
                }
                return;
            }
            if emphasize_prompt {
                let marker: Option<&'static str> = match input.trim() {
                    "*" => Some("*"),
                    "/" => Some("/"),
                    "_" => Some("_"),
                    "+" => Some("+"),
                    "~" => Some("~"),
                    "=" => Some("="),
                    _ => None,
                };
                match marker {
                    Some(m) => self.do_editor_action(EditorMenuAction::Wrap(m), window, cx),
                    None => self.set_status("Emphasis marker must be one of * / _ + ~ =", cx),
                }
                return;
            }
            if let Some(old) = rename_old {
                self.finish_rename(&old, &input, window, cx);
                return;
            }
            if make_directory_prompt {
                self.finish_make_directory(&input, cx);
                return;
            }
            if let Some(mut pc) = self.pending_capture.take() {
                let prompt = pc.prompts.pop_front().unwrap_or(PromptRequest {
                    key: String::new(),
                    label: String::new(),
                    default: String::new(),
                    completions: Vec::new(),
                    kind: PromptKind::Text,
                });
                let mut answer = input.trim().to_string();
                if matches!(prompt.kind, PromptKind::Date { .. }) && !answer.is_empty() {
                    // %^t answers are dates; expand to an active stamp.
                    match parse_date_input(&answer, self.service.today()) {
                        DateInput::Date(d) => {
                            answer = format!(
                                "<{:04}-{:02}-{:02} {}>",
                                d.year,
                                d.month,
                                d.day,
                                weekday_abbr(d)
                            );
                        }
                        DateInput::Clear => answer.clear(),
                        DateInput::Invalid => {}
                    }
                }
                if !answer.is_empty() {
                    pc.ctx.prompt_answers.insert(prompt.key.clone(), answer);
                }
                if let Some(next) = pc.prompts.front().cloned() {
                    self.pending_capture = Some(pc);
                    self.open_minibuffer(
                        MiniMode::TextPrompt,
                        &Self::capture_prompt_label(&next),
                        Vec::new(),
                        window,
                        cx,
                    );
                } else {
                    self.finish_capture(&pc.key.clone(), pc.ctx, window, cx);
                }
                return;
            }
            if let Some(which) = self.pending_inspector.take() {
                self.apply_inspector_planning(which, input.trim(), cx);
                return;
            }
            if let Some((src, start, dest)) = self.pending_refile.take() {
                let headline = {
                    let t = input.trim();
                    if t.is_empty() {
                        None
                    } else {
                        Some(t.to_string())
                    }
                };
                self.pending_refile = Some((src, start, dest.clone()));
                self.do_refile_finish(dest, headline, cx);
            }
            return;
        }
        // Frecency: record the choice before the branches below
        // consume/close the minibuffer (typed paths included).
        self.record_minibuffer_use(mode, &input, cx);
        // C-x d (`dired`): same minibuffer/completion/navigation
        // as find-file, but RET always lands on a directory shown
        // in Files (external root) — the typed/selected directory
        // itself, or a file's containing directory. Never a buffer.
        if mode == MiniMode::FindDir {
            let payload = self.minibuffer.read(cx).state.accept();
            let chosen = match payload {
                Some(Payload::DirPath(p) | Payload::FilePath(p)) => Some(p),
                _ => None,
            };
            let base = self.find_base_dir.clone();
            let path = chosen
                .unwrap_or_else(|| crate::nav::resolve_typed_path(&input, &base, &dirs_home()));
            self.finish_open_directory(&path, window, cx);
            return;
        }
        // Find-file/save-as with the input row selected (or no
        // candidate): RET acts on the typed path itself. A directory
        // is entered (never opened as a buffer); a file is opened
        // (created as an empty buffer when it does not exist yet).
        if matches!(mode, MiniMode::FindFile | MiniMode::SaveAs) {
            let st = self.minibuffer.read(cx).state.clone();
            if st.input_selected || st.selected_candidate().is_none() {
                let resolved = crate::nav::resolve_typed_path(
                    &input,
                    &self.find_base_dir.clone(),
                    &dirs_home(),
                );
                if resolved.is_dir() {
                    // Permission problems surface as an empty list;
                    // match on read access explicitly for a clear echo.
                    if let Err(e) = self.service.list_dir_entries(&resolved) {
                        self.set_status(e, cx);
                        return;
                    }
                    if mode == MiniMode::FindFile && self.pending_refile.is_none() {
                        // RET on a directory finishes: show it in Files.
                        self.close_minibuffer(window, cx);
                        self.show_dir_in_files(&resolved, cx);
                    } else {
                        self.enter_find_dir(&resolved, cx);
                    }
                    return;
                }
                self.close_minibuffer(window, cx);
                if mode == MiniMode::SaveAs {
                    self.do_save_as(&resolved, window, cx);
                } else if self.pending_refile.is_some() {
                    let (src, start, _) = self.pending_refile.take().unwrap();
                    self.pending_refile = Some((src, start, resolved.clone()));
                    self.open_refile_heading_picker(&resolved, window, cx);
                } else {
                    self.open_file_replace(&resolved, None, cx);
                    self.focus_editor_view(window, cx);
                }
                return;
            }
        }
        // File/directory payloads get path-completion behavior.
        let payload = self.minibuffer.read(cx).state.accept();
        match payload {
            Some(Payload::DirPath(dir)) => {
                if mode == MiniMode::FindFile && self.pending_refile.is_none() {
                    self.close_minibuffer(window, cx);
                    self.show_dir_in_files(&dir, cx);
                } else if matches!(mode, MiniMode::FindFile | MiniMode::SaveAs) {
                    self.enter_find_dir(&dir, cx);
                } else {
                    let cands = self.file_candidates(&dir);
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.open(
                            mode,
                            format!("Find file: {}", dir.display()),
                            cands,
                            window,
                            mcx,
                        );
                    });
                }
            }
            Some(Payload::FilePath(path)) => {
                if path.is_dir() {
                    // A directory is navigation, never a buffer.
                    self.show_dir_in_files(&path, cx);
                    self.close_minibuffer(window, cx);
                    return;
                }
                self.close_minibuffer(window, cx);
                if mode == MiniMode::SaveAs {
                    self.do_save_as(&path, window, cx);
                } else if self.pending_refile.is_some() {
                    if let Some((src, start, _)) = self.pending_refile.take() {
                        self.pending_refile = Some((src, start, path.clone()));
                        self.open_refile_heading_picker(&path, window, cx);
                    }
                } else if crate::workspace::is_org_path(&path) || mode == MiniMode::FindFile {
                    self.open_file_replace(&path, None, cx);
                    self.focus_editor_view(window, cx);
                } else {
                    match self.service.open_external(&path) {
                        Ok(()) => {}
                        Err(e) => self.set_status(e, cx),
                    }
                }
            }
            Some(Payload::BufferId(id)) => {
                self.close_minibuffer(window, cx);
                if let Some(idx) = self.editors.iter().position(|e| e.read(cx).buffer.id == id) {
                    self.switch_to_buffer(idx, window, cx);
                }
            }
            Some(Payload::Command(name)) => {
                self.close_minibuffer(window, cx);
                self.command_by_name(&name, window, cx);
            }
            Some(Payload::CaptureKey(key)) => {
                self.close_minibuffer(window, cx);
                self.do_capture(&key, window, cx);
            }
            Some(Payload::SearchEntry(file, start)) => {
                self.close_minibuffer(window, cx);
                self.open_file(&file, None, cx);
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| {
                    e.buffer.collapse(start.min(e.buffer.text.len()));
                    ecx.notify();
                });
                self.focus_editor_view(window, cx);
            }
            Some(Payload::TextInput) => {
                self.close_minibuffer(window, cx);
            }
            Some(
                Payload::AgendaTodo(_)
                | Payload::AgendaTodoKeyword(_)
                | Payload::AgendaFilterTag(_)
                | Payload::RefileHeading(_),
            ) => {
                // Handled in the Palette branch above; stale here.
                self.close_minibuffer(window, cx);
            }
            Some(
                Payload::SpellLanguage(_)
                | Payload::SpellUnavailable(_)
                | Payload::SpellBufferOnly
                | Payload::SpellSaveToFile,
            ) => {
                // Handled by the SpellLanguages modes above; reaching
                // here means a stale minibuffer — just close it.
                self.close_minibuffer(window, cx);
            }
            None => {
                // Typed a path manually.
                let typed = input.trim().to_string();
                if !typed.is_empty() {
                    let p = expand_home(&typed);
                    let p = if p.is_absolute() {
                        p
                    } else {
                        self.service.config().org_dir.join(p)
                    };
                    if p.is_dir() {
                        let cands = self.file_candidates(&p);
                        self.minibuffer.update(cx, |mb, mcx| {
                            mb.open(
                                MiniMode::FindFile,
                                format!("Find file: {}", p.display()),
                                cands,
                                window,
                                mcx,
                            );
                        });
                        return;
                    }
                    self.close_minibuffer(window, cx);
                    if mode == MiniMode::SaveAs {
                        self.do_save_as(&p, window, cx);
                    } else {
                        self.open_file_replace(&p, None, cx);
                        self.focus_editor_view(window, cx);
                    }
                }
            }
        }
    }

    /// Prompt for a new name/path for `old` (rename-file). The
    /// initial input is the current file name, editable in place.
    fn prompt_rename(&mut self, old: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let old_c = canon_or(old.to_path_buf());
        self.pending_rename = Some(old_c.clone());
        let name = old_c
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| old_c.display().to_string());
        let caret_pos = name.rfind('.').filter(|i| *i > 0).unwrap_or(name.len());
        self.minibuffer.update(cx, |mb, mcx| {
            mb.open_with_input(
                MiniMode::TextPrompt,
                format!("Rename {name} to: "),
                name,
                Vec::new(),
                false,
                window,
                mcx,
            );
            mb.set_caret(caret_pos);
        });
    }

    /// `M-x make-directory`: prompt for a directory to create. Like
    /// Emacs, the initial input is the current buffer's directory
    /// (its file's parent — the missing directory itself when the
    /// buffer visits a new file there), so RET RET creates it and
    /// its parents; the text stays editable for any other path.
    fn prompt_make_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_make_directory = true;
        let start = self.find_start_dir(cx);
        let input = Self::find_input_for_dir(&start);
        self.minibuffer.update(cx, |mb, mcx| {
            mb.open_with_input(
                MiniMode::TextPrompt,
                "Make directory: ",
                input,
                Vec::new(),
                false,
                window,
                mcx,
            );
        });
    }

    /// Create the directory named in the `make-directory` prompt
    /// (parents included, Emacs-style). Relative names resolve
    /// against the focused buffer's directory.
    fn finish_make_directory(&mut self, input: &str, cx: &mut Context<Self>) {
        let typed = input.trim();
        if typed.is_empty() {
            return;
        }
        let base = self.find_start_dir(cx);
        let dir = crate::nav::resolve_typed_path(typed, &base, &dirs_home());
        match self.service.make_directory(&dir) {
            Ok(already) => {
                self.expand_dir_chain(&dir);
                self.refresh_files();
                if already {
                    self.set_status(format!("Directory already exists: {}", dir.display()), cx);
                } else {
                    self.set_status(format!("Created directory {}", dir.display()), cx);
                }
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    fn finish_rename(
        &mut self,
        old: &Path,
        input: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = input.trim();
        if typed.is_empty() {
            return;
        }
        let old_c = canon_or(old.to_path_buf());
        let parent = old_c
            .parent()
            .map(|d| d.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let new = if typed.starts_with("~/") || typed == "~" || typed.starts_with('/') {
            crate::nav::resolve_typed_path(typed, &parent, &dirs_home())
        } else {
            crate::nav::normalize_lexical(&parent.join(typed))
        };
        let new_c = join_canon(parent.clone(), &new);
        if new_c == old_c {
            self.set_status("Name unchanged", cx);
            return;
        }
        if new_c.is_dir() {
            self.set_status(
                format!("Cannot rename to a directory: {}", new_c.display()),
                cx,
            );
            return;
        }
        // Buffer-backed source changed (or vanished) on disk?
        let changed = self.editors.iter().any(|e| {
            let b = &e.read(cx).buffer;
            b.path.as_deref() == Some(old_c.as_path())
                && match b.saved_hash {
                    Some(h) => !old_c.is_file() || self.service.disk_hash(&old_c) != Some(h),
                    None => false,
                }
        });
        if changed {
            self.pending_confirm = Some(ConfirmKind::RenameChanged {
                old: old_c.clone(),
                new: new_c.clone(),
            });
            let name = old_c
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.open_confirm_yn(
                &format!(
                    "{name} has changed on disk since visited or saved. Rename anyway? (y or n) "
                ),
                window,
                cx,
            );
            return;
        }
        if new_c.exists() {
            self.pending_confirm = Some(ConfirmKind::RenameOverwrite {
                old: old_c.clone(),
                new: new_c.clone(),
            });
            let fname = new_c
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.open_confirm_yn(
                &format!("{fname} already exists. Overwrite? (y or n) "),
                window,
                cx,
            );
            return;
        }
        self.perform_rename(&old_c, &new_c, false, cx);
    }

    /// Perform the rename: disk first (symlink itself moves), then
    /// every buffer showing `old` adopts `new` keeping its text,
    /// saved hash and dirty state.
    fn perform_rename(&mut self, old: &Path, new: &Path, overwrite: bool, cx: &mut Context<Self>) {
        let old_c = canon_or(old.to_path_buf());
        let new_c = canon_or(new.to_path_buf());
        let has_buffer = self
            .editors
            .iter()
            .any(|e| e.read(cx).buffer.path.as_deref() == Some(old_c.as_path()));
        let on_disk = old_c.exists() || old_c.symlink_metadata().is_ok();
        if on_disk {
            if new_c.exists() && !overwrite {
                self.set_status(format!("{} already exists", new_c.display()), cx);
                return;
            }
            if let Err(e) = self.service.rename_path(&old_c, &new_c) {
                self.set_status(e, cx);
                return;
            }
        } else if !has_buffer {
            self.set_status(format!("No such file: {}", old_c.display()), cx);
            return;
        }
        // Buffer(s) follow; dirty state and saved hash are preserved.
        for ed in self.all_editor_entities() {
            let p2 = new_c.clone();
            ed.update(cx, |e, ecx| {
                if e.buffer.path.as_deref() == Some(old_c.as_path()) {
                    e.buffer.path = Some(p2);
                }
                ecx.notify();
            });
        }
        // Sidebar bookkeeping follows a directory rename too.
        let replace_prefix = |p: &Path| -> PathBuf {
            if p == old_c {
                new_c.clone()
            } else if let Ok(rest) = p.strip_prefix(&old_c) {
                new_c.join(rest)
            } else {
                p.to_path_buf()
            }
        };
        self.pinned = self.pinned.iter().map(|p| replace_prefix(p)).collect();
        self.recent = self.recent.iter().map(|p| replace_prefix(p)).collect();
        self.current_dir = replace_prefix(&self.current_dir.clone());
        let expanded: HashSet<PathBuf> = self
            .expanded_dirs
            .iter()
            .map(|p| replace_prefix(p))
            .collect();
        self.expanded_dirs = expanded;
        if let Some(sel) = self.files_selected.clone() {
            self.files_selected = Some(replace_prefix(&sel));
        }
        let _ = overwrite;
        self.refresh_files();
        self.refresh_stats();
        self.set_status(
            format!("Renamed {} -> {}", old_c.display(), new_c.display()),
            cx,
        );
        cx.notify();
    }

    // -- Files clipboard / commands (context menu + M-x files-*) -----------

    /// Target for files-* commands: last clicked Files entry, else
    /// the focused buffer's file.
    fn files_command_target(&self, cx: &Context<Self>) -> Option<PathBuf> {
        self.files_selected
            .clone()
            .or_else(|| self.focused_editor().read(cx).buffer.path.clone())
    }

    fn files_cut(&mut self, path: &Path, cx: &mut Context<Self>) {
        let p = canon_or(path.to_path_buf());
        self.file_clipboard = Some((p.clone(), true));
        self.set_status(
            format!(
                "Cut {}",
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ),
            cx,
        );
        cx.notify();
    }

    fn files_copy(&mut self, path: &Path, cx: &mut Context<Self>) {
        let p = canon_or(path.to_path_buf());
        self.file_clipboard = Some((p.clone(), false));
        self.set_status(
            format!(
                "Copied {}",
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ),
            cx,
        );
        cx.notify();
    }

    fn files_duplicate(&mut self, path: &Path, cx: &mut Context<Self>) {
        match self.service.duplicate_path(path) {
            Ok(new) => {
                self.set_status(format!("Duplicated to {}", new.display()), cx);
                self.refresh_files();
            }
            Err(e) => self.set_status(e, cx),
        }
        cx.notify();
    }

    /// Paste the Files clipboard into `dest_dir` (move for cut,
    /// copy otherwise). Conflicts are reported, never overwritten.
    fn file_clipboard_paste(&mut self, dest_dir: &Path, cx: &mut Context<Self>) {
        let Some((src, is_cut)) = self.file_clipboard.clone() else {
            self.set_status("Nothing to paste", cx);
            return;
        };
        let dest_dir = canon_or(dest_dir.to_path_buf());
        let name = match src.file_name() {
            Some(n) => n.to_os_string(),
            None => {
                self.set_status("Cannot paste this path", cx);
                return;
            }
        };
        let dest = dest_dir.join(&name);
        if dest == src {
            self.set_status("Source and destination are the same", cx);
            return;
        }
        if src.is_dir() && dest_dir.starts_with(&src) {
            self.set_status("Cannot move/copy a directory into itself", cx);
            return;
        }
        if dest.exists() || dest.symlink_metadata().is_ok() {
            self.set_status(format!("{} already exists", dest.display()), cx);
            return;
        }
        let result = if is_cut {
            self.service.move_path(&src, &dest)
        } else {
            self.service.copy_path(&src, &dest)
        };
        match result {
            Ok(()) => {
                if is_cut {
                    self.file_clipboard = None;
                }
                self.expanded_dirs.insert(dest_dir.clone());
                self.refresh_files();
                self.set_status(
                    format!(
                        "{} {}",
                        if is_cut { "Moved" } else { "Copied" },
                        dest.display()
                    ),
                    cx,
                );
            }
            Err(e) => self.set_status(e, cx),
        }
        cx.notify();
    }

    // -- Drag-and-drop (12) ---------------------------------------------------

    /// True (once) if a drag just ended on this file: suppresses
    /// the synthetic click that would open it after releasing.
    fn take_file_click_guard(&mut self, path: &Path) -> bool {
        match &self.click_guard_file {
            Some((p, until)) if p == path && Instant::now() < *until => {
                self.click_guard_file = None;
                true
            }
            _ => false,
        }
    }

    fn take_buffer_click_guard(&mut self, bid: usize) -> bool {
        match &self.click_guard_buffer {
            Some((b, until)) if *b == bid && Instant::now() < *until => {
                self.click_guard_buffer = None;
                true
            }
            _ => false,
        }
    }

    /// Clear all drag state (Zed ProjectPanel::clear_drag_state).
    pub fn clear_drag_state(&mut self, cx: &mut Context<Self>) {
        let had = self.drag_target.take().is_some()
            | self.drag_source.take().is_some()
            | self.hover_scroll_task.take().is_some()
            | self.hover_expand_task.take().is_some()
            | self.files_drag_active;
        self.files_drag_active = false;
        self.hover_scroll_dir = 0;
        if had {
            cx.notify();
        }
    }

    fn files_source_is(&self, path: &Path) -> bool {
        matches!(&self.drag_source, Some(DragSource::Files(p)) if p == path)
    }

    /// Edge-proximity autoscroll loop (Zed hover_scroll_task pattern).
    fn kick_hover_scroll(
        &mut self,
        pos: Point<Pixels>,
        bounds: gpui::Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let y = f32::from(pos.y);
        let top = f32::from(bounds.top());
        let bottom = f32::from(bounds.bottom());
        let dir = if y < top + 28.0 {
            1
        } else if y > bottom - 28.0 {
            -1
        } else {
            0
        };
        if dir == 0 {
            self.hover_scroll_task.take();
            self.hover_scroll_dir = 0;
            return;
        }
        if self.hover_scroll_dir == dir && self.hover_scroll_task.is_some() {
            return;
        }
        self.hover_scroll_task.take();
        self.hover_scroll_dir = dir;
        self.hover_scroll_task = Some(cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                loop {
                    let cont = this
                        .update(cx, |ws, cx| {
                            if ws.hover_scroll_task.is_none() || ws.hover_scroll_dir == 0 {
                                return false;
                            }
                            let dir = ws.hover_scroll_dir;
                            let cur = ws.sidebar_scroll.offset();
                            let max = f32::from(ws.sidebar_scroll.max_offset().y);
                            let next = if dir > 0 {
                                (f32::from(cur.y) + 10.0).min(0.0)
                            } else {
                                (f32::from(cur.y) - 10.0).max(-max)
                            };
                            ws.sidebar_scroll.set_offset(gpui::point(cur.x, px(next)));
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if !cont {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                }
            },
        ));
    }

    /// Expand a collapsed folder hovered for 500ms during a drag
    /// (Zed hover_expand_task pattern).
    fn kick_hover_expand(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        // The synthetic ".." parent row is outside the displayed
        // tree: hovering it never expands anything.
        if self.files_root().parent() == Some(dir.as_path()) {
            return;
        }
        if self.expanded_dirs.contains(&dir) || self.hover_expand_task.is_some() {
            return;
        }
        let weak = cx.entity().downgrade();
        self.hover_expand_task = Some(cx.spawn(
            async move |_this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let _ = weak.update(cx, |ws, cx| {
                    if matches!(&ws.drag_target, Some(DragTarget::EntryDir(p)) if p == &dir)
                        && !ws.expanded_dirs.contains(&dir)
                    {
                        ws.expanded_dirs.insert(dir.clone());
                        ws.refresh_files();
                        ws.hover_expand_task = None;
                        cx.notify();
                    }
                });
            },
        ));
    }

    /// Central Files drag-target computation from painted row
    /// bounds (mirrors the Buffers approach): dir row -> itself,
    /// ".." row -> parent of the displayed root, file row -> parent
    /// folder, header/gap zones -> root.
    fn files_target_at(&self, pos: Point<Pixels>) -> Option<DragTarget> {
        let rows = self.files_row_bounds.borrow();
        if rows.is_empty() || self.files_visual_rows.is_empty() {
            return None;
        }
        let root = self.files_root();
        let kind_target = |kind: &FilesRowKind| -> DragTarget {
            match kind {
                FilesRowKind::Dir(d) | FilesRowKind::Parent(d) => DragTarget::EntryDir(d.clone()),
                FilesRowKind::File(f) => {
                    let parent = f
                        .parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| root.clone());
                    if parent == root {
                        DragTarget::Background
                    } else {
                        DragTarget::EntryDir(parent)
                    }
                }
            }
        };
        let first_top = rows.first().unwrap().top();
        if pos.y < first_top - px(130.0) {
            return None;
        }
        if pos.y < first_top {
            return Some(DragTarget::Background);
        }
        for (i, b) in rows.iter().enumerate() {
            if pos.y < b.bottom() {
                let kind = if pos.y < b.top() && i > 0 {
                    &self.files_visual_rows[i - 1]
                } else {
                    &self.files_visual_rows[i.min(self.files_visual_rows.len() - 1)]
                };
                return Some(kind_target(kind));
            }
        }
        let last_bottom = rows.last().unwrap().bottom();
        if pos.y < last_bottom + px(80.0) {
            Some(DragTarget::Background)
        } else {
            None
        }
    }

    /// External files dropped on Files (folder row -> into it,
    /// elsewhere -> current root). Same-filesystem drops move,
    /// cross-device drops copy; conflicts never overwrite.
    fn handle_external_files_drop(
        &mut self,
        paths: &[PathBuf],
        dest_dir: &Path,
        copy: bool,
        cx: &mut Context<Self>,
    ) {
        self.clear_drag_state(cx);
        let dest_dir = canon_or(dest_dir.to_path_buf());
        let mut ok = 0usize;
        for src in paths {
            let Some(name) = src.file_name() else {
                continue;
            };
            let dest = dest_dir.join(name);
            let src_c = canon_or(src.to_path_buf());
            if dest == src_c {
                continue;
            }
            if src.is_dir() && dest_dir.starts_with(&src_c) {
                self.set_status("Cannot drop a directory into itself", cx);
                continue;
            }
            if dest.exists() || dest.symlink_metadata().is_ok() {
                self.set_status(format!("{} already exists", dest.display()), cx);
                continue;
            }
            let result = if copy || !self.service.same_filesystem(src, &dest_dir) {
                self.service.copy_path(src, &dest)
            } else {
                self.service.move_path(src, &dest)
            };
            match result {
                Ok(()) => ok += 1,
                Err(e) => self.set_status(e, cx),
            }
        }
        if ok > 0 {
            self.expanded_dirs.insert(dest_dir.clone());
            self.refresh_files();
            self.set_status(
                format!("Dropped {ok} item(s) into {}", dest_dir.display()),
                cx,
            );
        }
        cx.notify();
    }

    /// Internal Files drag: move `src` into `dest_dir`.
    fn handle_internal_files_drop(
        &mut self,
        src: &Path,
        dest_dir: &Path,
        copy: bool,
        cx: &mut Context<Self>,
    ) {
        self.clear_drag_state(cx);
        let dest_dir = canon_or(dest_dir.to_path_buf());
        let src_c = canon_or(src.to_path_buf());
        let Some(name) = src.file_name() else { return };
        let dest = dest_dir.join(name);
        if dest == src_c || dest_dir == src_c.parent().unwrap_or(&dest_dir) && dest == src_c {
            cx.notify();
            return;
        }
        if src_c.is_dir() && dest_dir.starts_with(&src_c) {
            self.set_status("Cannot move a directory into itself or a child", cx);
            cx.notify();
            return;
        }
        if dest.exists() || dest.symlink_metadata().is_ok() {
            self.set_status(format!("{} already exists", dest.display()), cx);
            cx.notify();
            return;
        }
        // Dropping on the current parent is a no-op, not an error.
        if src_c.parent() == Some(dest_dir.as_path()) {
            cx.notify();
            return;
        }
        let result = if copy {
            self.service.copy_path(src, &dest)
        } else {
            self.service.move_path(src, &dest)
        };
        match result {
            Ok(()) => {
                self.expanded_dirs.insert(dest_dir.clone());
                self.refresh_files();
                self.set_status(
                    format!(
                        "{} to {}",
                        if copy { "Copied" } else { "Moved" },
                        dest.display()
                    ),
                    cx,
                );
            }
            Err(e) => self.set_status(e, cx),
        }
        cx.notify();
    }

    /// Live-reorder a buffer during drag: the row itself moves to
    /// the target slot immediately, other rows shift around it.
    fn move_buffer_live(&mut self, from_id: usize, to_index: usize, cx: &mut Context<Self>) {
        let Some(from) = self
            .editors
            .iter()
            .position(|e| e.read(cx).buffer.id == from_id)
        else {
            cx.notify();
            return;
        };
        let to_index = to_index.min(self.editors.len());
        if from == to_index || from + 1 == to_index {
            cx.notify();
            return;
        }
        let old_ids: Vec<usize> = self.editors.iter().map(|e| e.read(cx).buffer.id).collect();
        let item = self.editors.remove(from);
        let insert_at = if to_index > from {
            to_index - 1
        } else {
            to_index
        };
        self.editors.insert(insert_at, item);
        let new_ids: Vec<usize> = self.editors.iter().map(|e| e.read(cx).buffer.id).collect();
        let mut remap: HashMap<usize, usize> = HashMap::new();
        for (old_idx, id) in old_ids.iter().enumerate() {
            if let Some(new_idx) = new_ids.iter().position(|n| n == id) {
                remap.insert(old_idx, new_idx);
            }
        }
        for_each_leaf_mut(&mut self.win_tree, &mut |buf| {
            if let Some(n) = remap.get(buf) {
                *buf = *n;
            }
        });
        self.ensure_pane_editors(cx);
        cx.notify();
    }

    fn do_save_as(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let canon = canon_or(path.to_path_buf());
        if canon.is_dir() {
            self.set_status(
                format!("Cannot save to a directory: {}", canon.display()),
                cx,
            );
            return;
        }
        let ed = self.focused_editor();
        let (bid, current, name) = {
            let b = &ed.read(cx).buffer;
            (b.id, b.path.clone(), b.display_name())
        };
        // Missing parent directory: offer to create it (and
        // parents), then retry write-file — same as save-buffer.
        if let Some(dir) = self.service.missing_parent_dir(&canon) {
            self.pending_confirm = Some(ConfirmKind::CreateDirForSaveAs {
                path: canon.clone(),
            });
            self.open_confirm_yn(
                &format!(
                    "Directory {} does not exist; create it? (y or n) ",
                    dir.display()
                ),
                window,
                cx,
            );
            return;
        }
        // Overwriting a *different* existing file: confirm first.
        if canon.exists() && current.as_deref() != Some(canon.as_path()) {
            self.pending_confirm = Some(ConfirmKind::SaveAsOverwrite {
                bid,
                path: canon.clone(),
            });
            let fname = canon
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| canon.display().to_string());
            self.open_confirm_yn(
                &format!("{fname} already exists. Overwrite? (y or n) "),
                window,
                cx,
            );
            return;
        }
        // Same path, but the file changed on disk: ask like save-buffer.
        if current.as_deref() == Some(canon.as_path()) {
            let changed = {
                let b = &ed.read(cx).buffer;
                b.is_dirty() && self.buffer_changed_on_disk(&canon, b.saved_hash)
            };
            if changed {
                self.pending_confirm = Some(ConfirmKind::SaveAnyway { bid });
                self.open_confirm_yn(
                    &format!(
                        "{name} changed on disk; really edit the buffer? (y, n, r or {}) ",
                        confirm_help_key(self.keymap.profile())
                    ),
                    window,
                    cx,
                );
                return;
            }
        }
        self.write_buffer_to(bid, &canon, cx);
    }

    pub fn toggle_source_mode(&mut self, cx: &mut Context<Self>) {
        self.source_mode = !self.source_mode;
        let on = self.source_mode;
        for ed in self.all_editor_entities() {
            ed.update(cx, |e, ecx| e.set_source_mode(on, ecx));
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
    fn editor_items_to_native(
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
    fn try_native_editor_menu(&mut self, shift: bool, cx: &mut Context<Self>) -> bool {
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
    fn native_files_entries(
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

    fn try_native_files_menu(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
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
    fn spawn_native_menu(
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
    fn exec_native_action(&mut self, act: NativeAction, cx: &mut Context<Self>) {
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

    fn build_files_menu_items(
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

    fn exec_files_menu_action(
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

    fn open_files_context_menu(
        &mut self,
        path: PathBuf,
        pos: Point<Pixels>,
        shift: bool,
        parent_bounds: gpui::Bounds<Pixels>,
        origin: FilesMenuOrigin,
        cx: &mut Context<Self>,
    ) {
        self.context_popup_custom = false;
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

    fn popup_fallback(&mut self, model: PopupModel) {
        match model {
            PopupModel::Editor(items) => {
                if let Some((pos, _)) = self.editor_menu_ctx {
                    self.editor_menu_submenu = None;
                    self.editor_menu = Some((pos, items));
                }
            }
            PopupModel::Files(_, path) => {
                if let Some((_, pos)) = self.files_menu_ctx.clone() {
                    self.context_menu = Some((path, pos));
                }
            }
            PopupModel::Agenda(items, hit) => {
                if let Some((pos, _)) = &self.agenda_menu_ctx {
                    self.agenda_menu_submenu = None;
                    self.agenda_menu = Some((*pos, items, hit));
                }
            }
        }
    }

    fn close_context_popup(&mut self, cx: &mut Context<Self>) {
        // Invalidate any in-flight open: its completion must not
        // resurrect (or overwrite) a menu after this close.
        self.context_popup_gen = self.context_popup_gen.wrapping_add(1);
        self.context_popup = None;
        if let Some(handle) = self.context_popup_handle.take() {
            // `update` fails while the popup window itself is
            // mid-dispatch (GPUI takes it out of the windows map
            // then — e.g. ESC reaching this via the workspace
            // interceptor during the popup's own key dispatch).
            // Retrying in a defer lands after dispatch, when the
            // removal succeeds. Losing the handle instead would
            // leave a live grabbed popup with no owner, and the
            // next popup's grab is a Wayland protocol error
            // (compositor disconnects: broken pipe on flush).
            if handle
                .update(cx, |_, window, _| window.remove_window())
                .is_err()
            {
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                });
            }
        }
    }

    fn refresh_context_popup(&mut self, cx: &mut Context<Self>) {
        if self.context_popup_custom {
            return;
        }
        let Some(ent) = self.context_popup.clone() else {
            return;
        };
        let current = ent.read(cx).model.clone();
        let model = match &current {
            PopupModel::Editor(_) => {
                if self.editor_menu_ctx.is_none() {
                    return;
                }
                PopupModel::Editor(self.build_editor_menu_items(self.titlebar_shift, cx))
            }
            PopupModel::Files(_, path) => {
                let items =
                    self.build_files_menu_items(path, self.titlebar_shift, self.files_menu_origin);
                PopupModel::Files(items, path.clone())
            }
            PopupModel::Agenda(_, hit) => {
                PopupModel::Agenda(self.build_agenda_menu_items(hit), hit.clone())
            }
        };
        ent.update(cx, |v, vcx| v.set_model(model, vcx));
    }

    #[allow(clippy::too_many_arguments)]
    fn try_open_context_popup(
        &mut self,
        model: PopupModel,
        pos: Point<Pixels>,
        parent_bounds: gpui::Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(parent) = self.main_window_handle else {
            eprintln!("orgpaper: context popup: no parent window handle, using in-window fallback");
            self.popup_fallback(model);
            return;
        };
        // A previous popup must not linger.
        self.close_context_popup(cx);
        let popup_gen = self.context_popup_gen;
        let (w, h) = (popup_model_width(&model), popup_window_height(&model));
        // Screen-space origin for the plain PopUp attempt (macOS):
        // flip/clamp against the display so it stays on-screen but
        // may extend beyond the parent window.
        let display = cx
            .displays()
            .first()
            .map(|d| d.bounds())
            .unwrap_or_else(|| {
                gpui::Bounds::new(gpui::point(px(0.0), px(0.0)), size(px(4000.0), px(4000.0)))
            });
        let mut ox = parent_bounds.origin.x + pos.x;
        let mut oy = parent_bounds.origin.y + pos.y;
        if ox + px(w) > display.right() {
            ox = (display.right() - px(w)).max(display.left());
        }
        if oy + px(h) > display.bottom() {
            oy = (parent_bounds.origin.y + pos.y - px(h)).max(display.top());
        }
        let ws_weak = cx.entity().downgrade();
        let theme = self.theme;
        let cell_a: std::rc::Rc<std::cell::RefCell<Option<Entity<ContextPopupView>>>> =
            Default::default();
        let cell_b: std::rc::Rc<std::cell::RefCell<Option<Entity<ContextPopupView>>>> =
            Default::default();
        let model_a = model.clone();
        let model_b = model.clone();
        let anchored_opts = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                gpui::point(px(0.0), px(0.0)),
                size(px(w), px(h)),
            ))),
            kind: gpui::WindowKind::AnchoredPopup(gpui::popup::PopupOptions {
                parent,
                anchor_rect: gpui::Bounds::new(pos, size(px(1.0), px(1.0))),
                anchor: gpui::popup::PopupAnchor::TopLeft,
                gravity: gpui::popup::PopupGravity::BottomRight,
                constraint_adjustment: gpui::popup::PopupConstraintAdjustment::SLIDE_X
                    | gpui::popup::PopupConstraintAdjustment::SLIDE_Y
                    | gpui::popup::PopupConstraintAdjustment::FLIP_X
                    | gpui::popup::PopupConstraintAdjustment::FLIP_Y
                    | gpui::popup::PopupConstraintAdjustment::RESIZE_X
                    | gpui::popup::PopupConstraintAdjustment::RESIZE_Y,
                offset: gpui::point(px(0.0), px(0.0)),
                // Menus grab: GPUI requires a grabbing popup to be
                // opened from the triggering press (its serial is
                // still the most recent press when the deferred
                // spawn runs), and compositors dismiss non-grab
                // popups created after the press instead of keeping
                // them as menus.
                grab: true,
            }),
            ..Default::default()
        };
        let popup_opts = gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                gpui::point(ox, oy),
                size(px(w), px(h)),
            ))),
            kind: gpui::WindowKind::PopUp,
            // Borderless menu panel: transparent titlebar, no traffic
            // lights (macOS PopUp path; ignored elsewhere).
            titlebar: Some(gpui::TitlebarOptions {
                title: None,
                appears_transparent: true,
                traffic_light_position: Some(gpui::point(px(-100.0), px(-100.0))),
            }),
            ..Default::default()
        };
        let cell_a2 = cell_a.clone();
        let cell_b2 = cell_b.clone();
        cx.spawn(
            async move |_this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                let ws1 = ws_weak.clone();
                let first = cx.open_window(anchored_opts, move |_window, cx| {
                    let v = cx.new(|ec| ContextPopupView::new(ws1, model_a.clone(), theme, ec));
                    *cell_a2.borrow_mut() = Some(v.clone());
                    v
                });
                match first.await {
                    Ok(handle) => {
                        if let Some(ent) = cell_a.borrow_mut().take() {
                            let any_handle: gpui::AnyWindowHandle = handle.into();
                            // Superseded by a close or a newer open
                            // while this spawn was in flight: remove
                            // the just-opened window instead of
                            // resurrecting a stale grabbed popup.
                            let stale = ws_weak
                                .update(cx, |ws, _cx| ws.context_popup_gen != popup_gen)
                                .unwrap_or(true);
                            if stale {
                                let _ = any_handle.update(cx, |_, window, _| {
                                    window.remove_window();
                                });
                            } else {
                                let _ = ws_weak.update(cx, |ws, cx| {
                                    ws.context_popup = Some(ent);
                                    ws.context_popup_handle = Some(any_handle);
                                    ws.context_menu = None;
                                    ws.editor_menu = None;
                                    ws.agenda_menu = None;
                                    ws.agenda_menu_submenu = None;
                                    cx.notify();
                                });
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!(
                            "orgpaper: context popup AnchoredPopup failed ({e:#}); trying PopUp"
                        );
                        let ws2 = ws_weak.clone();
                        let second = cx.open_window(popup_opts, move |_window, cx| {
                            let v =
                                cx.new(|ec| ContextPopupView::new(ws2, model_b.clone(), theme, ec));
                            *cell_b2.borrow_mut() = Some(v.clone());
                            v
                        });
                        match second.await {
                            Ok(handle) => {
                                if let Some(ent) = cell_b.borrow_mut().take() {
                                    let any_handle: gpui::AnyWindowHandle = handle.into();
                                    let stale = ws_weak
                                        .update(cx, |ws, _cx| ws.context_popup_gen != popup_gen)
                                        .unwrap_or(true);
                                    if stale {
                                        let _ = any_handle.update(cx, |_, window, _| {
                                            window.remove_window();
                                        });
                                    } else {
                                        let _ = ws_weak.update(cx, |ws, cx| {
                                            ws.context_popup = Some(ent);
                                            ws.context_popup_handle = Some(any_handle);
                                            ws.context_menu = None;
                                            ws.editor_menu = None;
                                    ws.agenda_menu = None;
                                    ws.agenda_menu_submenu = None;
                                            cx.notify();
                                        });
                                    }
                                }
                            }
                            Err(e) => {
                                eprintln!(
                                    "orgpaper: context popup PopUp failed ({e:#}); using in-window fallback"
                                );
                                let _ = ws_weak.update(cx, |ws, _cx| {
                                    if ws.context_popup_gen == popup_gen {
                                        ws.popup_fallback(model);
                                    }
                                });
                            }
                        }
                    }
                }
            },
        )
        .detach();
    }

    fn build_editor_menu_items(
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
    fn spell_submenu_item(&mut self, cx: &mut Context<Self>) -> Option<EditorMenuItem> {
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

    fn exec_editor_menu_action(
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

    fn open_link_at_caret_inner(
        &mut self,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let ed = self.focused_editor();
        let Some(link_ctx) = ed.update(cx, |e, _| e.link_context_at_caret()) else {
            // Caret on a footnote reference/definition jumps between them.
            if let Some(target) = ed.update(cx, |e, _| e.footnote_target_at_caret()) {
                ed.update(cx, |e, ecx| {
                    e.buffer.collapse(target.min(e.buffer.text.len()));
                    ecx.notify();
                });
                if let Some(w) = window.as_deref_mut() {
                    self.focus_editor_view(w, cx);
                }
                return;
            }
            // Radio target: occurrence -> definition, definition ->
            // first occurrence (Emacs org-open-at-point semantics).
            if let Some(target) = ed.update(cx, |e, _| e.radio_target_at_caret()) {
                ed.update(cx, |e, ecx| {
                    e.buffer.collapse(target.min(e.buffer.text.len()));
                    ecx.notify();
                });
                if let Some(w) = window.as_deref_mut() {
                    self.focus_editor_view(w, cx);
                }
                return;
            }
            self.set_status("No link at point", cx);
            return;
        };
        let source = ed
            .read(cx)
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        match self.service.resolve_classified_with_abbrevs(
            &source,
            &link_ctx.classified,
            &link_ctx.abbrevs,
        ) {
            orgpaper_core::link::Resolution::File { path, search } => {
                if path.is_dir() {
                    self.show_dir_in_files(&path, cx);
                } else if is_org_path(&path) {
                    self.open_file_replace(&path, search, cx);
                    if let Some(w) = window.as_deref_mut() {
                        self.focus_editor_view(w, cx);
                    }
                } else if let Err(e) = self.service.open_external(&path) {
                    self.set_status(e, cx);
                }
            }
            orgpaper_core::link::Resolution::External(url) => {
                if let Err(e) = self.service.open_url(&url) {
                    self.set_status(e, cx);
                }
            }
            orgpaper_core::link::Resolution::Id(id) => match self.service.entry_by_id(&id) {
                Some(entry) => {
                    self.open_file(&entry.file, None, cx);
                    let ed2 = self.focused_editor();
                    let start = entry.start;
                    ed2.update(cx, |e, ecx| {
                        e.buffer.collapse(start.min(e.buffer.text.len()));
                        ecx.notify();
                    });
                    if let Some(w) = window.as_deref_mut() {
                        self.focus_editor_view(w, cx);
                    }
                }
                None => self.set_status(format!("No entry with ID {id}"), cx),
            },
            orgpaper_core::link::Resolution::Fuzzy(heading) => {
                let text = ed.read(cx).buffer.text.clone();
                let doc = orgcst::parse_with(&text, &self.service.config().core.parse_config());
                match orgpaper_core::link::find_heading(&doc, &heading) {
                    Some(off) => {
                        ed.update(cx, |e, ecx| {
                            e.buffer.collapse(off);
                            ecx.notify();
                        });
                        if let Some(w) = window.as_deref_mut() {
                            self.focus_editor_view(w, cx);
                        }
                    }
                    None => {
                        // Emacs also searches the agenda files; fall
                        // back to the index with an exact normalized
                        // title match, then to any open buffer (live
                        // text, unsaved content counts). Files outside
                        // org_dir that were never opened are invisible
                        // to both fallbacks, like `id:` links.
                        let want =
                            orgpaper_core::link::normalize_title(heading.trim_start_matches('*'));
                        let mut hits: Vec<_> = self
                            .service
                            .search_entries(&heading)
                            .into_iter()
                            .filter(|e| {
                                !e.commented
                                    && orgpaper_core::link::normalize_title(&e.title) == want
                            })
                            .collect();
                        if hits.is_empty() {
                            let mut buffer_hit: Option<(PathBuf, usize)> = None;
                            for cand in &self.editors {
                                let (btext, bpath) = {
                                    let b = &cand.read(cx).buffer;
                                    (b.text.clone(), b.path.clone())
                                };
                                let Some(bpath) = bpath else { continue };
                                let bdoc = orgcst::parse_with(
                                    &btext,
                                    &self.service.config().core.parse_config(),
                                );
                                if let Some(off) =
                                    orgpaper_core::link::find_heading(&bdoc, &heading)
                                {
                                    buffer_hit = Some((bpath, off));
                                    break;
                                }
                            }
                            match buffer_hit {
                                Some((p, off)) => {
                                    self.open_file(&p, None, cx);
                                    let ed2 = self.focused_editor();
                                    ed2.update(cx, |e, ecx| {
                                        e.reveal_offset(off);
                                        e.buffer.collapse(off.min(e.buffer.text.len()));
                                        ecx.notify();
                                    });
                                    if let Some(w) = window.as_deref_mut() {
                                        self.focus_editor_view(w, cx);
                                    }
                                }
                                None => self.set_status(format!("No heading {heading:?}"), cx),
                            }
                        } else {
                            let first = hits.remove(0);
                            let ambiguous = !hits.is_empty();
                            self.open_file(&first.file, None, cx);
                            let ed2 = self.focused_editor();
                            let start = first.start;
                            ed2.update(cx, |e, ecx| {
                                e.buffer.collapse(start.min(e.buffer.text.len()));
                                ecx.notify();
                            });
                            if let Some(w) = window.as_deref_mut() {
                                self.focus_editor_view(w, cx);
                            }
                            if ambiguous {
                                self.set_status(
                                    "Multiple headings with that title; opened the first",
                                    cx,
                                );
                            }
                        }
                    }
                }
            }
            orgpaper_core::link::Resolution::CustomId(id) => {
                let text = ed.read(cx).buffer.text.clone();
                let doc = orgcst::parse_with(&text, &self.service.config().core.parse_config());
                match orgpaper_core::link::find_custom_id(&doc, &id) {
                    Some(off) => {
                        ed.update(cx, |e, ecx| {
                            e.buffer.collapse(off);
                            ecx.notify();
                        });
                        if let Some(w) = window.as_deref_mut() {
                            self.focus_editor_view(w, cx);
                        }
                    }
                    None => self.set_status(format!("No heading with CUSTOM_ID {id}"), cx),
                }
            }
            orgpaper_core::link::Resolution::Coderef(label) => {
                let text = ed.read(cx).buffer.text.clone();
                // Skip the coderef link's own "(label)" spelling:
                // a bare find would land on the link itself and the
                // jump would look like nothing happened.
                let needle = format!("({label})");
                let mut found_off: Option<usize> = None;
                let mut from = 0usize;
                while let Some(i) = text[from..].find(&needle) {
                    let s = from + i;
                    let e = s + needle.len();
                    if s >= link_ctx.end || e <= link_ctx.start {
                        found_off = Some(s);
                        break;
                    }
                    from = s + 1;
                }
                match found_off {
                    Some(off) => {
                        ed.update(cx, |e, ecx| {
                            e.buffer.collapse(off);
                            ecx.notify();
                        });
                        if let Some(w) = window.as_deref_mut() {
                            self.focus_editor_view(w, cx);
                        }
                    }
                    None => self.set_status(format!("Coderef not resolved: ({label})"), cx),
                }
            }
            orgpaper_core::link::Resolution::Unsupported(msg) => self.set_status(msg, cx),
        }
    }

    /// Copy the address of the link at the caret to the clipboard.
    fn copy_link_at_caret(&mut self, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        let Some(link_ctx) = ed.update(cx, |e, _| e.link_context_at_caret()) else {
            self.set_status("No link at point", cx);
            return;
        };
        let source = ed
            .read(cx)
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        let raw = link_ctx.raw_target.clone();
        let addr = match self.service.resolve_classified_with_abbrevs(
            &source,
            &link_ctx.classified,
            &link_ctx.abbrevs,
        ) {
            orgpaper_core::link::Resolution::File { path, .. } => path.display().to_string(),
            orgpaper_core::link::Resolution::External(url) => url,
            orgpaper_core::link::Resolution::Id(id) => format!("id:{id}"),
            _ => raw.clone(),
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(addr));
        self.set_status("Link address copied", cx);
    }

    /// The focused editor's caret table context, if any.
    fn caret_table_context(&mut self, cx: &mut Context<Self>) -> Option<TableContext> {
        let ed = self.focused_editor();
        ed.update(cx, |e, _| e.table_context_at_caret())
    }

    /// Contextual completions for `prefix` (which-key): the C-c
    /// sequences the caret context actually offers right now.
    fn contextual_completions(
        &mut self,
        prefix: &[Chord],
        cx: &mut Context<Self>,
    ) -> Vec<(Vec<Chord>, Cmd)> {
        // The C-c sequences exist only in the Emacs profile.
        if !self.keymap.profile().is_emacs() || prefix != [Chord::ctrl("c")] {
            return Vec::new();
        }
        let ctx = self.caret_table_context(cx);
        contextual_c_c_completions(ctx)
    }

    /// Run the one shared recalculation path and report its outcome
    /// in the status line. Every entry point (button, C-c C-c / C-c *,
    /// context menu, M-x) funnels here through the editor method.
    fn apply_table_recalc(
        &mut self,
        table_start: usize,
        scope: orgpaper_core::table::RecalcScope,
        cx: &mut Context<Self>,
    ) {
        let ed = self.focused_editor();
        match ed.update(cx, |e, ecx| e.recalc_table(table_start, scope, ecx)) {
            Ok(out) => {
                if !out.had_formulas {
                    let msg = match scope {
                        orgpaper_core::table::RecalcScope::Row(_) => "No formulas for this row",
                        orgpaper_core::table::RecalcScope::FormulaLine(_) => {
                            "No formulas in this line"
                        }
                        orgpaper_core::table::RecalcScope::Table => "No formulas in this table",
                    };
                    self.set_status(msg, cx);
                } else if !out.warnings.is_empty() {
                    let msg = out.warnings.join("; ");
                    self.set_status(msg, cx);
                }
            }
            Err(e) => self.set_status(e, cx),
        }
    }

    /// Whole-table recalculation for the table at the caret.
    fn recalc_table_from_context(&mut self, cx: &mut Context<Self>) {
        use orgpaper_core::table::RecalcScope;
        match self.caret_table_context(cx) {
            Some(ctx) => {
                let ts = ctx.table_start();
                self.apply_table_recalc(ts, RecalcScope::Table, cx);
            }
            None => self.set_status("No table at point", cx),
        }
    }

    /// Current-row recalculation (a formula line applies its own line).
    fn recalc_row_from_context(&mut self, cx: &mut Context<Self>) {
        use orgpaper_core::table::RecalcScope;
        match self.caret_table_context(cx) {
            Some(TableContext::FormulaLine {
                table_start,
                line_start,
            }) => self.apply_table_recalc(table_start, RecalcScope::FormulaLine(line_start), cx),
            Some(ctx) => {
                let ts = ctx.table_start();
                let row = ctx.addr_row().unwrap_or(0);
                self.apply_table_recalc(ts, RecalcScope::Row(row), cx);
            }
            None => self.set_status("No table at point", cx),
        }
    }

    /// Apply the `#+TBLFM:` line at the caret (Emacs
    /// `org-table-calc-current-TBLFM`).
    fn recalc_line_from_context(&mut self, cx: &mut Context<Self>) {
        use orgpaper_core::table::RecalcScope;
        match self.caret_table_context(cx) {
            Some(TableContext::FormulaLine {
                table_start,
                line_start,
            }) => self.apply_table_recalc(table_start, RecalcScope::FormulaLine(line_start), cx),
            _ => self.set_status("No #+TBLFM at point", cx),
        }
    }

    /// Emacs `org-ctrl-c-ctrl-c` (C-c C-c): on a `#+TBLFM:` line,
    /// apply that line; inside a table, align and recalculate the
    /// current row; elsewhere there is nothing useful to do.
    pub fn org_ctrl_c_ctrl_c(&mut self, cx: &mut Context<Self>) {
        match self.caret_table_context(cx) {
            Some(TableContext::FormulaLine { .. }) => self.recalc_line_from_context(cx),
            Some(_) => {
                // C-u C-c C-c: recalculate the whole table.
                if self.prefix_arg.take().is_some() {
                    self.recalc_table_from_context(cx);
                } else {
                    self.recalc_row_from_context(cx)
                }
            }
            None => {
                let what = if self.keymap.profile().is_emacs() {
                    "C-c C-c"
                } else {
                    "org-ctrl-c-ctrl-c"
                };
                self.set_status(format!("{what} can do nothing useful here"), cx)
            }
        }
        cx.notify();
    }

    /// Emacs `org-ctrl-c-star` (C-c *): in a table, recalculate the
    /// current row (on a formula line, that line); anywhere else,
    /// toggle the current line's heading status.
    pub fn org_ctrl_c_star(&mut self, cx: &mut Context<Self>) {
        match self.caret_table_context(cx) {
            Some(TableContext::FormulaLine { .. }) => self.recalc_line_from_context(cx),
            Some(_) => {
                if self.prefix_arg.take().is_some() {
                    self.recalc_table_from_context(cx);
                } else {
                    self.recalc_row_from_context(cx)
                }
            }
            None => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.toggle_heading_at_caret(ecx));
            }
        }
        cx.notify();
    }

    /// Execute an editor-menu/M-x action without menu bookkeeping.
    fn do_editor_action(
        &mut self,
        action: EditorMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ed = self.focused_editor();
        match action {
            EditorMenuAction::Wrap(m) => {
                ed.update(cx, |e, ecx| {
                    let (a, b) = e.buffer.selection_range();
                    if a < b {
                        let text = e.buffer.text.clone();
                        let sel = text[a..b].to_string();
                        let ml = m.len();
                        // Already emphasized? Unwrap instead of doubling.
                        let outside = a >= ml && text[a - ml..a] == *m && text[b..].starts_with(m);
                        let inside = sel.len() > 2 * ml && sel.starts_with(m) && sel.ends_with(m);
                        if outside {
                            e.buffer
                                .replace_range(a - ml, b + ml, &sel, crate::buffer::Group::New);
                            e.buffer.anchor = a - ml;
                            e.buffer.head = b - ml;
                        } else if inside {
                            let inner = sel[ml..sel.len() - ml].to_string();
                            e.buffer
                                .replace_range(a, b, &inner, crate::buffer::Group::New);
                            e.buffer.anchor = a;
                            e.buffer.head = a + inner.len();
                        } else {
                            e.buffer.replace_range(
                                a,
                                b,
                                &format!("{m}{sel}{m}"),
                                crate::buffer::Group::New,
                            );
                            e.buffer.anchor = a + ml;
                            e.buffer.head = b + ml;
                        }
                    }
                    ecx.notify();
                });
            }
            EditorMenuAction::InsertHeading
            | EditorMenuAction::InsertTodoHeading
            | EditorMenuAction::InsertInactiveTimestamp
            | EditorMenuAction::InsertQuote
            | EditorMenuAction::InsertComment
            | EditorMenuAction::InsertDrawer
            | EditorMenuAction::InsertPropertyDrawer
            | EditorMenuAction::InsertTask
            | EditorMenuAction::InsertCheckbox
            | EditorMenuAction::InsertListItem
            | EditorMenuAction::InsertLink
            | EditorMenuAction::InsertTimestamp
            | EditorMenuAction::InsertHr
            | EditorMenuAction::InsertSrc
            | EditorMenuAction::InsertTable => {
                let now = self.service.now();
                ed.update(cx, |e, ecx| {
                    let (a, b) = e.buffer.selection_range();
                    let caret = e.buffer.cursor();
                    let at_line_start = e.buffer.text[..caret].ends_with('\n') || caret == 0;
                    let insert = |e: &mut EditorView,
                                  text: &str,
                                  caret_after: usize,
                                  group: crate::buffer::Group| {
                        let start = a;
                        e.buffer.replace_range(a, b, text, group);
                        e.buffer.collapse(start + caret_after);
                    };
                    match action {
                        EditorMenuAction::InsertHeading => {
                            if at_line_start {
                                insert(e, "* ", 2, crate::buffer::Group::New);
                            } else {
                                insert(e, "\n* ", 3, crate::buffer::Group::New);
                            }
                        }
                        EditorMenuAction::InsertTask => {
                            if at_line_start {
                                insert(e, "* TODO ", 7, crate::buffer::Group::New);
                            } else {
                                insert(e, "\n* TODO ", 8, crate::buffer::Group::New);
                            }
                        }
                        EditorMenuAction::InsertListItem => {
                            if at_line_start {
                                insert(e, "- ", 2, crate::buffer::Group::New);
                            } else {
                                insert(e, "\n- ", 3, crate::buffer::Group::New);
                            }
                        }
                        EditorMenuAction::InsertCheckbox => {
                            if at_line_start {
                                insert(e, "- [ ] ", 6, crate::buffer::Group::New);
                            } else {
                                insert(e, "\n- [ ] ", 7, crate::buffer::Group::New);
                            }
                        }
                        EditorMenuAction::InsertTodoHeading => {
                            if at_line_start {
                                insert(e, "* TODO ", 7, crate::buffer::Group::New);
                            } else {
                                insert(e, "\n* TODO ", 8, crate::buffer::Group::New);
                            }
                        }
                        EditorMenuAction::InsertLink => {
                            if e.table_at_caret().is_some() {
                                // Inside a table cell the plain
                                // placeholder would contain a raw `|`
                                // and split the cell; use a proper
                                // `[[file:][desc]]` skeleton (no pipe
                                // char) and escape pipes in the
                                // description. Caret lands after
                                // `file:` for typing the path.
                                let escaped = e.buffer.text[a..b].replace('|', "\\vert{}");
                                if a < b {
                                    insert(
                                        e,
                                        &format!("[[file:][{escaped}]]"),
                                        7,
                                        crate::buffer::Group::New,
                                    );
                                } else {
                                    insert(e, "[[file:]]", 7, crate::buffer::Group::New);
                                }
                            } else if a < b {
                                // Selected text becomes the description;
                                // caret lands inside the target brackets.
                                let sel = e.buffer.text[a..b].to_string();
                                insert(e, &format!("[[|{sel}]]"), 2, crate::buffer::Group::New);
                            } else {
                                insert(e, "[[]]", 2, crate::buffer::Group::New);
                            }
                        }
                        EditorMenuAction::InsertTimestamp => {
                            let stamp = now.stamp(true);
                            insert(e, &stamp, stamp.len(), crate::buffer::Group::New);
                        }
                        EditorMenuAction::InsertInactiveTimestamp => {
                            let stamp = now.stamp(false);
                            insert(e, &stamp, stamp.len(), crate::buffer::Group::New);
                        }
                        EditorMenuAction::InsertQuote => {
                            insert(
                                e,
                                "#+begin_quote\n\n#+end_quote\n",
                                14,
                                crate::buffer::Group::New,
                            );
                        }
                        EditorMenuAction::InsertComment => {
                            insert(
                                e,
                                "#+begin_comment\n\n#+end_comment\n",
                                16,
                                crate::buffer::Group::New,
                            );
                        }
                        EditorMenuAction::InsertDrawer => {
                            insert(e, ":DRAWER:\n\n:END:\n", 1, crate::buffer::Group::New);
                        }
                        EditorMenuAction::InsertPropertyDrawer => {
                            insert(e, ":PROPERTIES:\n\n:END:\n", 13, crate::buffer::Group::New);
                        }
                        EditorMenuAction::InsertHr => {
                            insert(e, "\n\n-----\n\n", 7, crate::buffer::Group::New);
                        }
                        EditorMenuAction::InsertSrc => {
                            insert(
                                e,
                                "#+begin_src \n\n#+end_src\n",
                                12,
                                crate::buffer::Group::New,
                            );
                        }
                        EditorMenuAction::InsertTable => {
                            let sel_text = e.buffer.text[a..b].to_string();
                            if sel_text.contains('\n') && !sel_text.trim().is_empty() {
                                // org-table-create-or-convert-from-region:
                                // whitespace-separated columns per line.
                                let rows: Vec<String> = sel_text
                                    .lines()
                                    .filter(|l| !l.trim().is_empty())
                                    .map(|l| {
                                        format!(
                                            "| {} |",
                                            l.split_whitespace().collect::<Vec<_>>().join(" | ")
                                        )
                                    })
                                    .collect();
                                let table = format!("{}\n", rows.join("\n"));
                                insert(e, &table, 1, crate::buffer::Group::New);
                            } else {
                                insert(
                                    e,
                                    "\n|  |  |\n|---+---|\n|  |  |\n",
                                    4,
                                    crate::buffer::Group::New,
                                );
                            }
                        }
                        _ => unreachable!(),
                    }
                    ecx.notify();
                });
            }
            EditorMenuAction::InsertHeadingAbove => {
                ed.update(cx, |e, ecx| e.insert_heading_above(ecx));
            }
            EditorMenuAction::InsertHeadingBelow => {
                ed.update(cx, |e, ecx| e.insert_heading_after_subtree(ecx));
            }
            EditorMenuAction::InsertSubheading => {
                ed.update(cx, |e, ecx| e.insert_subheading_at_caret(ecx));
            }
            EditorMenuAction::InsertFootnote => {
                ed.update(cx, |e, ecx| e.insert_footnote(ecx));
            }
            EditorMenuAction::PromoteSubtree => {
                ed.update(cx, |e, ecx| e.promote_demote_subtree(-1, ecx));
            }
            EditorMenuAction::DemoteSubtree => {
                ed.update(cx, |e, ecx| e.promote_demote_subtree(1, ecx));
            }
            EditorMenuAction::MoveSubtreeUp => {
                ed.update(cx, |e, ecx| e.move_subtree(false, ecx));
            }
            EditorMenuAction::MoveSubtreeDown => {
                ed.update(cx, |e, ecx| e.move_subtree(true, ecx));
            }
            EditorMenuAction::OpenLink => self.open_link_at_caret(window, cx),
            EditorMenuAction::CopyLinkAddress => self.copy_link_at_caret(cx),
            EditorMenuAction::CycleTodo => {
                ed.update(cx, |e, ecx| e.cycle_todo_at_caret(ecx));
                self.refresh_stats();
            }
            EditorMenuAction::TableRecalc => self.recalc_table_from_context(cx),
            EditorMenuAction::TableRecalcRow => self.recalc_row_from_context(cx),
            EditorMenuAction::TableRecalcLine => self.recalc_line_from_context(cx),
            EditorMenuAction::TableInsertRow
            | EditorMenuAction::TableInsertRowAbove
            | EditorMenuAction::TableDeleteRow
            | EditorMenuAction::TableInsertColumn
            | EditorMenuAction::TableInsertColumnLeft
            | EditorMenuAction::TableDeleteColumn => {
                let found = ed.update(cx, |e, _| e.table_at_caret());
                if let Some((table_start, row)) = found {
                    let cfg = self.service.core_config().clone();
                    let text = ed.read(cx).buffer.text.clone();
                    let result = match action {
                        EditorMenuAction::TableInsertColumn
                        | EditorMenuAction::TableInsertColumnLeft
                        | EditorMenuAction::TableDeleteColumn => {
                            let col = ed
                                .update(cx, |e, _| e.table_cell_at_caret())
                                .map(|(_, _, c, _)| c)
                                .unwrap_or(0);
                            let r = match action {
                                EditorMenuAction::TableInsertColumn => {
                                    orgpaper_core::table::insert_column(
                                        &text,
                                        &cfg,
                                        table_start,
                                        col + 1,
                                    )
                                }
                                EditorMenuAction::TableInsertColumnLeft => {
                                    orgpaper_core::table::insert_column(
                                        &text,
                                        &cfg,
                                        table_start,
                                        col,
                                    )
                                }
                                _ => orgpaper_core::table::delete_column(
                                    &text,
                                    &cfg,
                                    table_start,
                                    col,
                                ),
                            };
                            r.map(|e| e.text).map_err(|e| e.to_string())
                        }
                        // Recalculation variants are handled above,
                        // before this structural-operations block.
                        EditorMenuAction::TableRecalc
                        | EditorMenuAction::TableRecalcRow
                        | EditorMenuAction::TableRecalcLine => unreachable!(),
                        EditorMenuAction::TableInsertRow
                        | EditorMenuAction::TableInsertRowAbove => {
                            let cols = ed.update(cx, |e, _| {
                                e.table_grid_pub(table_start).map(|g| g.cols).unwrap_or(2)
                            });
                            let after = if matches!(action, EditorMenuAction::TableInsertRowAbove) {
                                row.checked_sub(1)
                            } else {
                                Some(row)
                            };
                            orgpaper_core::table::insert_row(
                                &text,
                                &cfg,
                                table_start,
                                after,
                                vec![String::new(); cols],
                            )
                            .map(|e| e.text)
                            .map_err(|e| e.to_string())
                        }
                        _ => orgpaper_core::table::delete_row(&text, &cfg, table_start, row)
                            .map(|e| e.text)
                            .map_err(|e| e.to_string()),
                    };
                    match result {
                        Ok(new_text) => {
                            let edited = orgpaper_core::ops::Edited::from_texts(&text, new_text);
                            ed.update(cx, |e, ecx| e.apply_core_edited(edited, ecx));
                        }
                        Err(msg) => self.set_status(msg, cx),
                    }
                }
            }
            EditorMenuAction::Cut => ed.update(cx, |e, ecx| e.cut_selection(window, ecx)),
            EditorMenuAction::Copy => ed.update(cx, |e, ecx| e.copy_selection(window, ecx)),
            EditorMenuAction::Paste => ed.update(cx, |e, ecx| e.paste_from_clipboard(window, ecx)),
            EditorMenuAction::SpellReplace(replacement) => {
                let replacement = replacement.clone();
                ed.update(cx, |e, ecx| {
                    if let Some(m) = e.misspelling_at_caret() {
                        e.replace_misspelling(&m, &replacement, ecx);
                    }
                    ecx.notify();
                });
            }
            EditorMenuAction::SpellAddWord(lang) => {
                let lang = lang.clone();
                let word = ed.update(cx, |e, _| e.misspelling_at_caret().map(|m| m.word));
                match word {
                    Some(word) => match self.service.spell_add_word(&word, &lang) {
                        Ok(true) => {
                            ed.update(cx, |e, ecx| {
                                e.force_spell_recheck();
                                ecx.notify();
                            });
                            self.set_status(format!("Added {word} to dictionary ({lang})"), cx);
                        }
                        Ok(false) => {
                            self.set_status(format!("{word} is already in dictionary ({lang})"), cx)
                        }
                        Err(e) => self.set_status_error(e, cx),
                    },
                    None => self.set_status("No misspelling at point", cx),
                }
            }
            EditorMenuAction::SpellManageDictionaries | EditorMenuAction::SpellChangeLanguages => {
                let ed2 = ed.clone();
                self.open_change_languages(&ed2, window, cx);
            }
            EditorMenuAction::SpellToggle => self.toggle_spellcheck(window, cx),
            EditorMenuAction::SpellOpenSettings => {
                let init = self.service.locations().init_file.clone();
                self.open_file_replace(&init, None, cx);
                self.focus_editor_view(window, cx);
            }
        }
        cx.notify();
    }

    /// Global keystroke handling (registered as a GPUI interceptor).
    pub fn handle_keystroke(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let profile = self.keymap.profile();
        if ks.key == "shift" {
            self.set_shift_held(true, cx);
        }
        // The floating agenda dispatcher captures keys while open
        // (single-key dispatch; the minibuffer is never open then).
        if self.handle_agenda_dispatcher_key(ks, window, cx) {
            return;
        }
        // Minibuffer keys first.
        if self.minibuffer.read(cx).is_open() {
            // Confirm prompts answer on a single keypress (y/n/r/s/d/c);
            // C-h (Emacs) or ? (system) toggles the explanation panel.
            if self.minibuffer.read(cx).state.mode == MiniMode::Confirm {
                if profile.is_emacs()
                    && ks.modifiers.control
                    && !ks.modifiers.alt
                    && (ks.key == "h" || ks.key == "backspace")
                {
                    self.confirm_help = !self.confirm_help;
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if profile.is_system()
                    && !ks.modifiers.control
                    && !ks.modifiers.alt
                    && !ks.modifiers.platform
                    && (ks.key == "?" || ks.key_char.as_deref() == Some("?"))
                {
                    self.confirm_help = !self.confirm_help;
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if !ks.modifiers.control
                    && !ks.modifiers.alt
                    && !ks.modifiers.platform
                    && ks.key.len() == 1
                {
                    let a = ks.key.to_lowercase();
                    if ["y", "n", "r", "s", "d", "c"].contains(&a.as_str()) {
                        self.dispatch_confirm_answer(&a, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                }
            }
            let is_file = self.minibuffer.read(cx).state.is_file_mode();
            let is_date_prompt = self.minibuffer.read(cx).state.date_today.is_some();
            let is_spell_lang = self.minibuffer.read(cx).state.mode == MiniMode::SpellLanguages;
            let move_sel = |ws: &mut Self, delta: i32, cx: &mut Context<Self>| {
                ws.minibuffer.update(cx, |mb, mcx| {
                    if mb.state.is_file_mode() {
                        mb.state.move_selection_file(delta);
                    } else {
                        mb.state.move_selection(delta);
                    }
                    mcx.notify();
                });
            };
            match ks.key.as_str() {
                "escape" => {
                    self.pending_confirm = None;
                    self.close_minibuffer(window, cx);
                    cx.stop_propagation();
                    return;
                }
                "enter" => {
                    self.handle_minibuffer_accept(window, cx);
                    cx.stop_propagation();
                    return;
                }
                "up" => {
                    move_sel(self, -1, cx);
                    cx.stop_propagation();
                    return;
                }
                "down" => {
                    move_sel(self, 1, cx);
                    cx.stop_propagation();
                    return;
                }
                // Shift+Left/Right in a date prompt moves the date
                // by a day (repeated presses accumulate; the chip
                // after the input shows the result).
                "left"
                    if is_date_prompt
                        && ks.modifiers.shift
                        && !ks.modifiers.control
                        && !ks.modifiers.alt =>
                {
                    self.minibuffer
                        .update(cx, |mb, mcx| mb.shift_date_input(-1, mcx));
                    cx.stop_propagation();
                    return;
                }
                "right"
                    if is_date_prompt
                        && ks.modifiers.shift
                        && !ks.modifiers.control
                        && !ks.modifiers.alt =>
                {
                    self.minibuffer
                        .update(cx, |mb, mcx| mb.shift_date_input(1, mcx));
                    cx.stop_propagation();
                    return;
                }
                // Shift+motion extends the input region from the
                // anchor (mark), like the editor's mark mode.
                "left"
                    if !is_date_prompt
                        && ks.modifiers.shift
                        && !ks.modifiers.control
                        && !ks.modifiers.alt =>
                {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.extend_left();
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                "right"
                    if !is_date_prompt
                        && ks.modifiers.shift
                        && !ks.modifiers.control
                        && !ks.modifiers.alt =>
                {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.extend_right();
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                "home" if ks.modifiers.shift && !ks.modifiers.control && !ks.modifiers.alt => {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.extend_home();
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                "end" if ks.modifiers.shift && !ks.modifiers.control && !ks.modifiers.alt => {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.extend_end();
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                "tab" if is_spell_lang && !ks.modifiers.control && !ks.modifiers.alt => {
                    // Complete the segment being typed with the
                    // highlighted language (RET then applies the
                    // whole line).
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.spell_complete_selected();
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                "tab" if is_file && !ks.modifiers.control && !ks.modifiers.alt => {
                    self.find_file_tab(cx);
                    cx.stop_propagation();
                    return;
                }
                "backspace"
                    if is_file
                        && ks.modifiers.control
                        && !ks.modifiers.alt
                        && !profile.is_system_mac() =>
                {
                    // C-Backspace is the C-w alias in find-file (on
                    // macOS system it stays plain word deletion).
                    self.find_file_kill_component(cx);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
            // C-x h in the minibuffer: select the whole input.
            // The C-x prefix was recorded on the previous
            // keystroke (below); any other key drops it and is
            // then processed normally.
            if profile.is_emacs() && self.minibuffer_ctrl_x_pending {
                self.minibuffer_ctrl_x_pending = false;
                if ks.key == "h"
                    && !ks.modifiers.control
                    && !ks.modifiers.alt
                    && !ks.modifiers.platform
                {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.select_all();
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
            }
            if let Some(chord) = normalize_for(ks, profile) {
                // C-Space (set-mark, as in the editor): anchor the
                // region at the caret; motion then extends it.
                if profile.is_emacs()
                    && ks.modifiers.control
                    && !ks.modifiers.alt
                    && !ks.modifiers.platform
                    && (ks.key == "space" || ks.key == " " || ks.key == "@")
                {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.set_mark();
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                if profile.is_emacs() && chord == Chord::ctrl("x") {
                    self.minibuffer_ctrl_x_pending = true;
                    cx.stop_propagation();
                    return;
                }
                if profile.is_emacs() && chord == Chord::ctrl("g") {
                    self.pending_confirm = None;
                    self.close_minibuffer(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if chord == Chord::ctrl("n") {
                    move_sel(self, 1, cx);
                    cx.stop_propagation();
                    return;
                }
                if chord == Chord::ctrl("p") {
                    move_sel(self, -1, cx);
                    cx.stop_propagation();
                    return;
                }
                // C-a/C-e/C-b/C-f move the input caret (without
                // these they fell through to the editor section
                // below and moved the hidden editor caret).
                if profile.is_emacs() && chord == Chord::ctrl("a") {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.go_to_start();
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                if profile.is_emacs() && chord == Chord::ctrl("e") {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.go_to_end();
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                if profile.is_emacs() && chord == Chord::ctrl("b") {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.move_left();
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                if profile.is_emacs() && chord == Chord::ctrl("f") {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.move_right();
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                if is_file && chord == Chord::ctrl("w") {
                    self.find_file_kill_component(cx);
                    cx.stop_propagation();
                    return;
                }
                // Emacs clipboard keys over the input text (the
                // editor's M-w/C-w/C-y, via the shared kill ring +
                // system clipboard). No platform Ctrl/Cmd-C/X/V in
                // the Emacs profile, mirroring the editor.
                if profile.is_emacs() && chord == Chord::alt("w") {
                    // M-w: copy the region, then deactivate it
                    // (collapse to the caret), like editor copy-region.
                    self.minibuffer.update(cx, |mb, mcx| {
                        if let Some(text) = mb.selected_text() {
                            crate::editor::copy_to_kill_ring(mcx, &text);
                            mb.collapse_selection();
                        }
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                if profile.is_emacs() && chord == Chord::ctrl("w") {
                    // C-w: kill the region (file modes handled above).
                    self.minibuffer.update(cx, |mb, mcx| {
                        if let Some(killed) = mb.cut_selection(window) {
                            crate::editor::copy_to_kill_ring(mcx, &killed);
                        }
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                if profile.is_emacs() && chord == Chord::ctrl("y") {
                    // C-y: yank the kill-ring head (synced from the
                    // system clipboard), replacing the region.
                    self.minibuffer.update(cx, |mb, mcx| {
                        if let Some(text) = crate::editor::yank_head(mcx) {
                            mb.paste_text(window, &text);
                        }
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                // System profile clipboard/caret keys over the input
                // text: primary (Cmd macOS / Ctrl elsewhere) + A/C/X/V,
                // Cmd+Left/Right to the line ends on macOS, and
                // words via Option (macOS) / Alt. C-n/C-p above keep
                // working in every profile, alongside Up/Down.
                if profile.is_system() {
                    let mac = profile.is_system_mac();
                    let primary = if mac { chord.cmd } else { chord.ctrl };
                    let handled = if primary && !chord.alt && !chord.shift {
                        match chord.key.as_str() {
                            "a" => {
                                self.minibuffer.update(cx, |mb, mcx| {
                                    mb.select_all();
                                    mcx.notify();
                                });
                                true
                            }
                            "c" => {
                                self.minibuffer.update(cx, |mb, mcx| {
                                    if let Some(text) = mb.selected_text() {
                                        crate::editor::copy_to_kill_ring(mcx, &text);
                                    }
                                    mcx.notify();
                                });
                                true
                            }
                            "x" => {
                                self.minibuffer.update(cx, |mb, mcx| {
                                    if let Some(killed) = mb.cut_selection(window) {
                                        crate::editor::copy_to_kill_ring(mcx, &killed);
                                    }
                                    mcx.notify();
                                });
                                true
                            }
                            "v" => {
                                self.minibuffer.update(cx, |mb, mcx| {
                                    if let Some(text) = crate::editor::yank_head(mcx) {
                                        mb.paste_text(window, &text);
                                    }
                                    mcx.notify();
                                });
                                true
                            }
                            "left" if mac => {
                                self.minibuffer.update(cx, |mb, mcx| {
                                    mb.go_to_start();
                                    mcx.notify();
                                });
                                true
                            }
                            "right" if mac => {
                                self.minibuffer.update(cx, |mb, mcx| {
                                    mb.go_to_end();
                                    mcx.notify();
                                });
                                true
                            }
                            _ => false,
                        }
                    } else if chord.alt && !chord.ctrl && !chord.cmd {
                        match chord.key.as_str() {
                            "left" if mac && chord.shift => {
                                self.minibuffer.update(cx, |mb, mcx| {
                                    mb.extend_word_left();
                                    mcx.notify();
                                });
                                true
                            }
                            "right" if mac && chord.shift => {
                                self.minibuffer.update(cx, |mb, mcx| {
                                    mb.extend_word_right();
                                    mcx.notify();
                                });
                                true
                            }
                            "left" if mac => {
                                self.minibuffer.update(cx, |mb, mcx| {
                                    mb.move_word_left();
                                    mcx.notify();
                                });
                                true
                            }
                            "right" if mac => {
                                self.minibuffer.update(cx, |mb, mcx| {
                                    mb.move_word_right();
                                    mcx.notify();
                                });
                                true
                            }
                            "backspace" => {
                                self.minibuffer.update(cx, |mb, mcx| {
                                    mb.delete_word_backward(window);
                                    mcx.notify();
                                });
                                true
                            }
                            "delete" => {
                                self.minibuffer.update(cx, |mb, mcx| {
                                    mb.delete_word_forward(window);
                                    mcx.notify();
                                });
                                true
                            }
                            _ => false,
                        }
                    } else {
                        false
                    };
                    if handled {
                        cx.stop_propagation();
                        return;
                    }
                }
            }
            return;
        }

        // Incremental search inside the agenda panel consumes
        // keys while active (C-s / C-r), ahead of the panel map.
        if self.agenda.search_active && self.handle_agenda_search_key(ks, window, cx) {
            cx.stop_propagation();
            return;
        }

        // Incremental search consumes keys while active.
        if self.search_active && self.handle_search_key(ks, window, cx) {
            cx.stop_propagation();
            return;
        }

        // Agenda-focused keys (read-only panel, Emacs
        // `org-agenda-mode-map`): letter commands, digit argument,
        // C-u, pending prefixes (`v`, `B`). View selection lives in
        // the dispatcher, not the panel, so `a`/`t`/`n` are commands.
        // A pending global prefix (C-c …, C-x …) takes precedence:
        // the next chord belongs to the trie below (C-c a is the
        // dispatcher, not archive), so the panel only sees plain
        // keys when explicitly pressed with no prefix pending.
        if self.agenda.focused && self.agenda.open && self.keymap.pending_len() == 0 {
            if let Some(cmd) = self.agenda_key_command(ks) {
                // Agenda commands run ahead of the global key trie;
                // drop any global prefix (e.g. the `C-c` of
                // `C-c C-w`) so which-key does not linger.
                self.keymap.reset();
                self.clear_which_state();
                // A second key completes (and clears) any panel
                // pending prefix; the command that sets a fresh
                // pending (`v`, `B`) runs with `pending == None`.
                self.agenda.pending = None;
                self.exec_agenda_command(cmd, window, cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
            let plain = !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform;
            let falls_through = ks.modifiers.platform
                || (ks.modifiers.alt && ks.key != "m")
                || (ks.modifiers.control
                    && matches!(
                        ks.key.as_str(),
                        "c" | "x"
                            | "s"
                            | "w"
                            | "f"
                            | "g"
                            | "h"
                            | "e"
                            | "d"
                            | "l"
                            | "a"
                            | "_"
                            | "/"
                            | "?"
                            | "t"
                    ));
            if !falls_through && plain && ks.key.len() == 1 {
                // Read-only buffer: swallow plain typing.
                cx.stop_propagation();
                return;
            }
            if !falls_through && ks.key.len() == 1 {
                cx.stop_propagation();
                return;
            }
        }

        // Emacs repeat-mode with repeat MAPS (not just the last key):
        // after any resize command, ^ } { - v all resize; after
        // other-window, o/O cycle. Any other key exits repeat-mode
        // and is processed normally. System-profile commands repeat
        // by simply pressing their chord again, so stale repeat
        // state (set by exec_command) is dropped here.
        if !profile.is_emacs() && self.repeat_mode {
            self.repeat_mode = false;
            self.repeat_cmd = None;
            self.repeat_kind = None;
        }
        if profile.is_emacs() && self.repeat_mode && self.keymap.pending_len() == 0 {
            let raw = crate::keymap::raw_chord(ks);
            let repeated = if !raw.ctrl && !raw.alt {
                match self.repeat_kind {
                    Some(RepeatKind::Resize) => match raw.key.as_str() {
                        "^" => Some(Cmd::EnlargeWindow),
                        "-" => Some(Cmd::ShrinkWindow),
                        "v" => Some(Cmd::ShrinkWindow),
                        "}" => Some(Cmd::EnlargeWindowHorizontally),
                        "{" => Some(Cmd::ShrinkWindowHorizontally),
                        _ => None,
                    },
                    Some(RepeatKind::OtherWindow) => {
                        if raw.key == "o" && raw.shift {
                            Some(Cmd::PrevWindow)
                        } else if raw.key == "o" {
                            Some(Cmd::OtherWindow)
                        } else {
                            None
                        }
                    }
                    None => None,
                }
            } else {
                None
            };
            if let Some(cmd) = repeated {
                self.exec_command(cmd, window, cx);
                cx.stop_propagation();
                return;
            }
            self.repeat_mode = false;
            self.repeat_cmd = None;
            self.repeat_kind = None;
        }

        // which-key paging: while a prefix is pending and the popup
        // is up, C-h n / C-h p turn its pages (the prefix stays live).
        if self.keymap.pending_len() > 0 {
            let raw = crate::keymap::raw_chord(ks);
            if self.which_wait {
                if !raw.ctrl && !raw.alt && (raw.key == "n" || raw.key == "p") {
                    let prefix = self.keymap.pending_chords();
                    let total = self.keymap.completions(&prefix).len()
                        + self.contextual_completions(&prefix, cx).len();
                    let pages = total.div_ceil(12).max(1);
                    if raw.key == "n" {
                        self.which_page = (self.which_page + 1).min(pages - 1);
                    } else {
                        self.which_page = self.which_page.saturating_sub(1);
                    }
                    self.which_wait = false;
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                self.which_wait = false;
            } else if profile.is_emacs() && raw == Chord::ctrl("h") {
                self.which_wait = true;
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }

        // Emacs single-chord editor keys. Skipped while a C-x/C-c
        // prefix is pending (those sequences belong to the keymap
        // trie below — e.g. C-x C-s is Save, not search).
        if profile.is_emacs() && self.keymap.pending_len() == 0 {
            if ks.modifiers.control
                && !ks.modifiers.alt
                && !ks.modifiers.platform
                && (ks.key == "space" || ks.key == " " || ks.key == "@")
            {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.set_mark(ecx));
                cx.stop_propagation();
                return;
            }
            if ks.modifiers.control && !ks.modifiers.platform && !ks.modifiers.alt && ks.key == "s"
            {
                self.start_search(false, cx);
                cx.stop_propagation();
                return;
            }
            if ks.modifiers.control && !ks.modifiers.platform && !ks.modifiers.alt && ks.key == "r"
            {
                self.start_search(true, cx);
                cx.stop_propagation();
                return;
            }
            // M-o / M-O: other / previous window (common non-Emacs-
            // default bindings). Detected on the raw keystroke so
            // shift (M-O) survives layouts that lowercase `key`.
            if ks.modifiers.alt
                && !ks.modifiers.control
                && !ks.modifiers.platform
                && ks.key.eq_ignore_ascii_case("o")
            {
                if ks.modifiers.shift || ks.key == "O" {
                    self.focus_window_by(-1, window, cx);
                    self.repeat_cmd = Some(Cmd::PrevWindow);
                } else {
                    self.focus_window_by(1, window, cx);
                    self.repeat_cmd = Some(Cmd::OtherWindow);
                }
                self.repeat_mode = true;
                self.repeat_kind = Some(RepeatKind::OtherWindow);
                cx.stop_propagation();
                return;
            }
            if let Some(chord) = normalize_for(ks, profile) {
                let ed = self.focused_editor();
                let handled = match chord {
                    c if c == Chord::ctrl("f") => {
                        ed.update(cx, |e, ecx| e.cmd_right(window, ecx));
                        true
                    }
                    c if c == Chord::ctrl("b") => {
                        ed.update(cx, |e, ecx| e.cmd_left(window, ecx));
                        true
                    }
                    c if c == Chord::ctrl("n") => {
                        ed.update(cx, |e, ecx| e.cmd_down(window, ecx));
                        true
                    }
                    c if c == Chord::ctrl("p") => {
                        ed.update(cx, |e, ecx| e.cmd_up(window, ecx));
                        true
                    }
                    c if c == Chord::ctrl("a") => {
                        ed.update(cx, |e, ecx| e.cmd_home(window, ecx));
                        true
                    }
                    c if c == Chord::ctrl("e") => {
                        ed.update(cx, |e, ecx| e.cmd_end(window, ecx));
                        true
                    }
                    c if c == Chord::ctrl("d") => {
                        ed.update(cx, |e, ecx| e.cmd_delete_forward(ecx));
                        true
                    }
                    c if c == Chord::ctrl("v") => {
                        ed.update(cx, |e, ecx| e.cmd_page_down(window, ecx));
                        true
                    }
                    c if c == Chord::alt("v") => {
                        ed.update(cx, |e, ecx| e.cmd_page_up(window, ecx));
                        true
                    }
                    c if c == Chord::ctrl("l") => {
                        ed.update(cx, |e, ecx| e.center_caret(ecx));
                        true
                    }
                    c if c == Chord::ctrl("k") => {
                        ed.update(cx, |e, ecx| e.kill_line(ecx));
                        true
                    }
                    c if c == Chord::ctrl("w") => {
                        ed.update(cx, |e, ecx| e.kill_region(ecx));
                        true
                    }
                    c if c == Chord::alt("w") => {
                        ed.update(cx, |e, ecx| e.copy_region(ecx));
                        true
                    }
                    c if c == Chord::ctrl("y") => {
                        ed.update(cx, |e, ecx| e.yank(ecx));
                        true
                    }
                    c if c == Chord::alt("y") => {
                        ed.update(cx, |e, ecx| e.yank_pop(ecx));
                        true
                    }
                    c if c == Chord::alt("d") => {
                        ed.update(cx, |e, ecx| e.kill_word(true, ecx));
                        true
                    }
                    c if c == Chord::alt("backspace") => {
                        ed.update(cx, |e, ecx| e.kill_word(false, ecx));
                        true
                    }
                    c if c == Chord::alt("f") => {
                        ed.update(cx, |e, ecx| e.move_word(true, ecx));
                        true
                    }
                    c if c == Chord::alt("b") => {
                        ed.update(cx, |e, ecx| e.move_word(false, ecx));
                        true
                    }
                    c if c == Chord::ctrl("t") => {
                        ed.update(cx, |e, ecx| e.transpose_chars(ecx));
                        true
                    }
                    c if c == Chord::alt("t") => {
                        ed.update(cx, |e, ecx| e.transpose_words(ecx));
                        true
                    }
                    c if c == Chord::alt("q") => {
                        ed.update(cx, |e, ecx| e.fill_paragraph(ecx));
                        true
                    }
                    // M-< / M-> (also via macOS Option-composed ¬ / ≥)
                    c if c
                        == Chord {
                            ctrl: false,
                            alt: true,
                            cmd: false,
                            shift: true,
                            key: "<".to_string(),
                        }
                        || c == Chord {
                            ctrl: false,
                            alt: true,
                            cmd: false,
                            shift: true,
                            key: "¬".to_string(),
                        } =>
                    {
                        ed.update(cx, |e, ecx| e.move_to_buffer_start(ecx));
                        true
                    }
                    c if c
                        == Chord {
                            ctrl: false,
                            alt: true,
                            cmd: false,
                            shift: true,
                            key: ">".to_string(),
                        }
                        || c == Chord {
                            ctrl: false,
                            alt: true,
                            cmd: false,
                            shift: true,
                            key: "≥".to_string(),
                        } =>
                    {
                        ed.update(cx, |e, ecx| e.move_to_buffer_end(ecx));
                        true
                    }
                    _ => false,
                };
                if handled {
                    cx.stop_propagation();
                    return;
                }
            }
        }

        // System-profile editor keys, handled here (not via GPUI
        // KeyBindings) so switching `keymap_profile` in `init.org`
        // takes effect without rebinding at startup: clipboard and
        // select-all on the primary modifier, Cmd+Left/Right to the
        // line ends on macOS, and word/paragraph motion plus word
        // deletion on Alt (everywhere; Ctrl+arrows on Linux ride the
        // editor GPUI bindings). Emacs motions (C-f/C-b/..., kill
        // line/region, yank) are deliberately absent here.
        if profile.is_system() && self.keymap.pending_len() == 0 {
            let mac = profile.is_system_mac();
            let primary_down = if mac {
                ks.modifiers.platform && !ks.modifiers.alt
            } else {
                ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform
            };
            if primary_down && !ks.modifiers.shift && ks.key == "f" {
                self.start_search(false, cx);
                cx.stop_propagation();
                return;
            }
            if let Some(chord) = normalize_for(ks, profile) {
                let primary = if mac { chord.cmd } else { chord.ctrl };
                let ed = self.focused_editor();
                let handled = if primary && !chord.alt && !chord.shift {
                    match chord.key.as_str() {
                        "c" => {
                            ed.update(cx, |e, ecx| e.copy_selection(window, ecx));
                            true
                        }
                        "x" => {
                            ed.update(cx, |e, ecx| e.cut_selection(window, ecx));
                            true
                        }
                        "v" => {
                            ed.update(cx, |e, ecx| e.paste_from_clipboard(window, ecx));
                            true
                        }
                        "a" => {
                            ed.update(cx, |e, ecx| e.select_all_cmd(ecx));
                            true
                        }
                        "left" if mac => {
                            ed.update(cx, |e, ecx| e.cmd_home(window, ecx));
                            true
                        }
                        "right" if mac => {
                            ed.update(cx, |e, ecx| e.cmd_end(window, ecx));
                            true
                        }
                        _ => false,
                    }
                } else if chord.alt && !chord.ctrl && !chord.cmd {
                    match (chord.key.as_str(), chord.shift) {
                        ("left", shift) => {
                            ed.update(cx, |e, ecx| e.move_word_extend(false, shift, ecx));
                            true
                        }
                        ("right", shift) => {
                            ed.update(cx, |e, ecx| e.move_word_extend(true, shift, ecx));
                            true
                        }
                        ("up", shift) => {
                            ed.update(cx, |e, ecx| e.move_paragraph(false, shift, ecx));
                            true
                        }
                        ("down", shift) => {
                            ed.update(cx, |e, ecx| e.move_paragraph(true, shift, ecx));
                            true
                        }
                        ("backspace", _) => {
                            ed.update(cx, |e, ecx| e.kill_word(false, ecx));
                            true
                        }
                        ("delete", _) => {
                            ed.update(cx, |e, ecx| e.kill_word(true, ecx));
                            true
                        }
                        _ => false,
                    }
                } else {
                    false
                };
                if handled {
                    cx.stop_propagation();
                    return;
                }
            }
        }

        // Shift+arrows on a heading line (no selection): cycle TODO /
        // priority instead of extending the selection (Emacs-style).
        if ks.modifiers.shift
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
            && matches!(ks.key.as_str(), "left" | "right" | "up" | "down")
        {
            let ed = self.focused_editor();
            let no_selection = {
                let b = &ed.read(cx).buffer;
                b.anchor == b.head
            };
            // With an active mark (C-Space), Shift+arrows extend the
            // region even on heading lines instead of cycling TODO.
            let mark_on = ed.read(cx).mark_active();
            if no_selection && !mark_on {
                let on_heading = ed.update(cx, |e, _| e.heading_line_at_caret()).is_some();
                if on_heading {
                    match ks.key.as_str() {
                        "left" => ed.update(cx, |e, ecx| e.cycle_todo_dir(true, ecx)),
                        "right" => ed.update(cx, |e, ecx| e.cycle_todo_dir(false, ecx)),
                        "up" => ed.update(cx, |e, ecx| e.cycle_priority(false, ecx)),
                        _ => ed.update(cx, |e, ecx| e.cycle_priority(true, ecx)),
                    }
                    self.refresh_stats();
                    cx.stop_propagation();
                    return;
                }
            }
        }

        if ks.key == "escape"
            && (self.editor_menu.is_some()
                || self.agenda_menu.is_some()
                || self.context_popup.is_some())
        {
            self.editor_menu = None;
            self.agenda_menu = None;
            self.agenda_menu_submenu = None;
            self.close_context_popup(cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // Primary+RET: new heading after the current subtree (Emacs
        // `org-insert-heading-respect-content`, C-<return>; Cmd+RET
        // in the macOS system profile, Ctrl+RET elsewhere).
        // Alt+RET: next list item (`org-meta-return` on an item).
        let heading_key = if profile.is_system_mac() {
            ks.modifiers.platform && !ks.modifiers.alt && !ks.modifiers.control
        } else {
            ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform
        };
        if ks.key == "enter" && heading_key {
            let ed = self.focused_editor();
            ed.update(cx, |e, ecx| e.insert_heading_after_subtree(ecx));
            cx.stop_propagation();
            return;
        }
        if ks.key == "enter" && ks.modifiers.alt && !ks.modifiers.control && !ks.modifiers.platform
        {
            let ed = self.focused_editor();
            let _ = ed.update(cx, |e, ecx| e.insert_next_list_item(ecx));
            cx.stop_propagation();
            return;
        }
        // Table + fold keys. In source mode the live table widget
        // rules (cell navigation on Tab/RET/Esc) do not apply to
        // raw table lines; everything else keeps its bindings.
        let ed = self.focused_editor();
        let in_table = !self.source_mode
            && (ed.read(cx).table_nav.is_some()
                || ed.update(cx, |e, _| e.table_at_caret()).is_some());
        let in_raw_table = self.source_mode && ed.update(cx, |e, _| e.table_at_caret()).is_some();
        if ks.key == "tab" && !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform {
            if in_raw_table {
                // Raw table line in source mode: plain text Tab.
                ed.update(cx, |e, ecx| e.insert_tab_at_caret(ecx));
            } else if in_table && ks.modifiers.shift {
                ed.update(cx, |e, ecx| e.table_tab_prev(ecx));
            } else if in_table {
                ed.update(cx, |e, ecx| e.table_tab(ecx));
            } else {
                // TAB / S-TAB: org-cycle, but folding toggles only
                // from a fold's header line (heading, #+begin_…,
                // drawer opener). Anywhere else the keystroke is
                // left unstopped for other uses.
                let handled = ed.update(cx, |e, ecx| e.org_cycle(ecx));
                if !handled {
                    return;
                }
            }
            cx.stop_propagation();
            return;
        }
        if ks.key == "enter" && !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform
        {
            if in_table {
                ed.update(cx, |e, ecx| e.table_ret(ecx));
                cx.stop_propagation();
                return;
            }
            return;
        }
        if ks.key == "escape" {
            // Live table: Esc first drops a whole-cell selection
            // (from Tab) back to a caret; with none selected it
            // falls through to the ordinary Esc handling below.
            if in_table && ed.update(cx, |e, ecx| e.escape_table_selection(ecx)) {
                cx.stop_propagation();
                return;
            }
            if ed.read(cx).mark_active() {
                ed.update(cx, |e, ecx| e.clear_mark(ecx));
                cx.stop_propagation();
                return;
            }
            if self.context_menu.is_some() {
                self.context_menu = None;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            // Esc does not leave focus mode — the modeline Focus
            // button (or its profile keybinding) toggles it.
            return;
        }

        // Contextual C-c sequences (Emacs org-ctrl-c-ctrl-c /
        // org-ctrl-c-star): intercepted before the global trie, like
        // the TAB/RET table keys above, because their meaning
        // depends on the caret — they are not global bindings.
        // Emacs profile only; system users reach the same actions
        // from the palette and context menus.
        if profile.is_emacs()
            && self.keymap.pending_len() == 1
            && self.keymap.pending_chords() == vec![Chord::ctrl("c")]
        {
            let raw = crate::keymap::raw_chord(ks);
            // C-c *'s second chord is the bare `*` key (the prefix
            // Ctrl is already released); accept a held Ctrl too,
            // and a Shift+8 that GPUI reports as `8` with a missing
            // shift flag (key_char still says `*`).
            let is_star = crate::keymap::is_star_chord(&raw)
                || (raw.key == "8" && ks.key_char.as_deref() == Some("*"));
            let contextual = if raw == Chord::ctrl("c") {
                Some(true)
            } else if is_star {
                Some(false)
            } else {
                None
            };
            if let Some(is_ctrl_c_ctrl_c) = contextual {
                self.keymap.reset();
                self.clear_which_state();
                self.repeat_mode = false;
                self.repeat_cmd = None;
                if is_ctrl_c_ctrl_c {
                    self.org_ctrl_c_ctrl_c(cx);
                } else {
                    self.org_ctrl_c_star(cx);
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }

        // C-u universal argument (Emacs profile): consumed by the
        // next command (org-todo note forcing, agenda repeats).
        // Digits accumulate while it is active.
        if profile.is_emacs()
            && ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
            && ks.key == "u"
            && self.keymap.pending_len() == 0
        {
            self.prefix_arg = Some(match self.prefix_arg {
                Some(PrefixArg::Universal(n)) => PrefixArg::Universal(n * 4),
                Some(PrefixArg::Numeric(n)) => PrefixArg::Numeric(n * 4),
                None => PrefixArg::Universal(4),
            });
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if profile.is_emacs()
            && self.prefix_arg.is_some()
            && !ks.modifiers.control
            && !ks.modifiers.alt
            && !ks.modifiers.platform
            && ks.key.len() == 1
            && ks.key.chars().all(|c| c.is_ascii_digit())
            && self.keymap.pending_len() == 0
        {
            // Digit argument: the editor's own insert is swallowed
            // (Emacs semantics); the next command consumes it.
            if let Ok(d) = ks.key.parse::<i64>() {
                let cur = match self.prefix_arg {
                    Some(PrefixArg::Numeric(n)) => n,
                    _ => 0,
                };
                self.prefix_arg = Some(PrefixArg::Numeric(cur * 10 + d));
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }

        // When a prefix chord is pending (C-x …, C-c …), the next key
        // must reach the trie even when it carries no modifiers
        // (plain `b`, `1`, …) — normalize() drops those, which made
        // every two-chord sequence unusable. Build the chord raw.
        let chord_opt = if self.keymap.pending_len() > 0 {
            Some(crate::keymap::raw_chord(ks))
        } else {
            normalize_for(ks, profile)
        };
        if let Some(chord) = chord_opt {
            // M-x via bare Option-char (normalize covers alt + key_char).
            match self.keymap.feed(chord.clone()) {
                KeyOutcome::Command(cmd) => {
                    self.clear_which_state();
                    // Enter repeat-mode (with its repeat map) for
                    // repeatable commands. exec_command also sets
                    // this for command-palette invocations.
                    let kind = match cmd {
                        Cmd::EnlargeWindow
                        | Cmd::ShrinkWindow
                        | Cmd::EnlargeWindowHorizontally
                        | Cmd::ShrinkWindowHorizontally => Some(RepeatKind::Resize),
                        Cmd::OtherWindow | Cmd::PrevWindow | Cmd::NextBuffer | Cmd::PrevBuffer => {
                            Some(RepeatKind::OtherWindow)
                        }
                        _ => None,
                    };
                    if let Some(kind) = kind {
                        self.repeat_mode = true;
                        self.repeat_cmd = Some(cmd);
                        self.repeat_kind = Some(kind);
                    } else {
                        self.repeat_mode = false;
                        self.repeat_cmd = None;
                        self.repeat_kind = None;
                    }
                    self.exec_command(cmd, window, cx);
                    cx.stop_propagation();
                }
                KeyOutcome::Pending => {
                    self.note_pending_started(cx);
                    cx.stop_propagation();
                }
                KeyOutcome::Unhandled => {
                    self.clear_which_state();
                    // In the focused (read-only) agenda panel an
                    // unbound completion must not leak into the
                    // editor buffer behind the panel.
                    if self.agenda.focused && self.agenda.open {
                        cx.stop_propagation();
                        return;
                    }
                }
            }
        }
    }

    // -- drag handling ------------------------------------------------------------

    /// Central Shift tracking: titlebar Undo/Redo swap plus dynamic
    /// context-menu variants (Files labels and editor items rebuild).
    fn set_shift_held(&mut self, shift: bool, cx: &mut Context<Self>) {
        if shift == self.titlebar_shift {
            return;
        }
        self.titlebar_shift = shift;
        self.context_menu_shift = shift;
        if self.context_popup.is_some() {
            self.refresh_context_popup(cx);
            cx.notify();
            return;
        }
        if self.editor_menu.is_some() {
            if let Some((pos, _buf)) = self.editor_menu_ctx {
                let items = self.build_editor_menu_items(shift, cx);
                self.editor_menu = Some((pos, items));
            }
        }
        cx.notify();
    }

    fn on_modifiers_changed(
        &mut self,
        ev: &gpui::ModifiersChangedEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_shift_held(ev.modifiers.shift, cx);
    }

    // -- overlay scrollbars (sidebar / inspector / agenda / editor menu) ----

    fn sb_vis(&mut self, kind: SbKind) -> &mut ScrollbarVis {
        match kind {
            SbKind::Agenda => &mut self.agenda_sb,
            SbKind::EditorMenu => &mut self.editor_menu_sb,
        }
    }

    fn sb_vis_ref(&self, kind: SbKind) -> &ScrollbarVis {
        match kind {
            SbKind::Agenda => &self.agenda_sb,
            SbKind::EditorMenu => &self.editor_menu_sb,
        }
    }

    fn sb_handle(&self, kind: SbKind) -> &ScrollHandle {
        match kind {
            SbKind::Agenda => &self.agenda_scroll,
            SbKind::EditorMenu => &self.editor_menu_scroll,
        }
    }

    fn sb_handle_mut(&mut self, kind: SbKind) -> &mut ScrollHandle {
        match kind {
            SbKind::Agenda => &mut self.agenda_scroll,
            SbKind::EditorMenu => &mut self.editor_menu_scroll,
        }
    }

    fn poke_sb(&mut self, kind: SbKind, cx: &mut Context<Self>) {
        if self.sb_vis(kind).poke() {
            crate::scrollbar::schedule_fade(cx, move |ws| ws.sb_vis(kind));
        }
    }

    fn sb_thumb_down(&mut self, kind: SbKind, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(geo) = crate::scrollbar::from_handle(self.sb_handle(kind)) else {
            return;
        };
        let grab = f32::from(pos.y) - (geo.track_top + geo.top);
        self.sb_drag = Some((kind, grab));
        self.sb_vis(kind).set_dragging(true);
        if kind == SbKind::Agenda {
            self.agenda.focused = true;
        }
        self.poke_sb(kind, cx);
        cx.notify();
    }

    fn sb_drag_move(&mut self, kind: SbKind, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((drag_kind, grab)) = self.sb_drag else {
            return;
        };
        if drag_kind != kind {
            return;
        }
        let scroll = crate::scrollbar::drag_to_scroll(self.sb_handle(kind), f32::from(pos.y), grab);
        let handle = self.sb_handle_mut(kind);
        let off = handle.offset();
        handle.set_offset(gpui::point(off.x, px(-scroll)));
        self.poke_sb(kind, cx);
        cx.notify();
    }

    fn sb_drag_end(&mut self, kind: SbKind, cx: &mut Context<Self>) {
        if matches!(self.sb_drag, Some((k, _)) if k == kind) {
            self.sb_drag = None;
            self.sb_vis(kind).set_dragging(false);
            self.poke_sb(kind, cx);
            cx.notify();
        }
    }

    /// Wrap a scroll surface in a relative container carrying its overlay
    /// thumb (when visible) plus the thumb-drag mouse handlers. A scroll
    /// offset change since the last frame (wheel with a stationary
    /// pointer, keyboard) wakes the thumb even without mouse movement.
    fn wrap_scroll(&mut self, kind: SbKind, wrap: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        let off_y = f32::from(self.sb_handle(kind).offset().y);
        let seen = &mut self.sb_seen_y[kind.idx()];
        if *seen != off_y {
            *seen = off_y;
            self.poke_sb(kind, cx);
        }

        let this = cx.entity();
        let this_mv = this.clone();
        let this_up = this.clone();
        let this_out = this.clone();
        let mut wrap = wrap
            .on_mouse_move(move |ev: &MouseMoveEvent, _w: &mut Window, cx: &mut App| {
                let pos = ev.position;
                this_mv.update(cx, |ws, cx| ws.sb_drag_move(kind, pos, cx));
            })
            .on_mouse_up(
                MouseButton::Left,
                move |_ev: &MouseUpEvent, _w: &mut Window, cx: &mut App| {
                    this_up.update(cx, |ws, cx| ws.sb_drag_end(kind, cx));
                },
            )
            .on_mouse_up_out(
                MouseButton::Left,
                move |_ev: &MouseUpEvent, _w: &mut Window, cx: &mut App| {
                    this_out.update(cx, |ws, cx| ws.sb_drag_end(kind, cx));
                },
            );
        let now = Instant::now();
        if self.sb_vis_ref(kind).is_visible(now)
            && let Some(geo) = crate::scrollbar::from_handle(self.sb_handle(kind))
        {
            let color = self.sb_vis_ref(kind).color(self.theme.faint, now);
            let this_down = this.clone();
            wrap = wrap.child(
                crate::scrollbar::thumb_segment(geo.top, geo.len, color).on_mouse_down(
                    MouseButton::Left,
                    move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        let pos = ev.position;
                        this_down.update(cx, |ws, cx| ws.sb_thumb_down(kind, pos, cx));
                        cx.stop_propagation();
                    },
                ),
            );
        }
        wrap
    }

    fn on_sidebar_mouse_move(
        &mut self,
        _ev: &MouseMoveEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Force a repaint so .hover styles inside the scroll container
        // update without waiting for a scroll event.
        cx.notify();
    }

    fn on_root_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_shift_held(ev.modifiers.shift, cx);
        // Split-divider drag (mouse equivalent of the resize
        // hotkeys/repeat-map): convert pointer px to flex weights
        // against the container length snapshot from drag start.
        if let Some(sd) = self.split_drag.clone() {
            let pos = if sd.horizontal {
                f32::from(ev.position.x)
            } else {
                f32::from(ev.position.y)
            };
            let delta_w = (pos - sd.start) / sd.container_len * sd.total_weight;
            let new_prev = dragged_prev_weight(sd.w_prev, sd.w_next, delta_w);
            let pair = sd.w_prev + sd.w_next;
            if let Some(children) = split_children_mut(&mut self.win_tree, &sd.path)
                && sd.index >= 1
                && sd.index < children.len()
            {
                children[sd.index - 1].1 = new_prev;
                children[sd.index].1 = pair - new_prev;
            }
            cx.notify();
            return;
        }
        let Some(drag) = self.drag else { return };
        let pos = ev.position;
        if let Some(start) = self.drag_start {
            let dx = f32::from(pos.x) - f32::from(start.x);
            let dy = f32::from(pos.y) - f32::from(start.y);
            if dx.abs() > 4.0 || dy.abs() > 4.0 {
                self.drag_moved = true;
            }
        }
        if !self.drag_moved {
            return;
        }
        match drag {
            DragKind::Sidebar => {
                self.sidebar_width = f32::from(pos.x).clamp(180.0, 460.0);
            }
            DragKind::Inspector => {
                let w = window.viewport_size();
                let total = f32::from(w.width);
                let x = f32::from(pos.x);
                self.inspector_width = (total - x).clamp(200.0, 520.0);
            }
            DragKind::Agenda => {
                let h = window.viewport_size();
                let total = f32::from(h.height);
                let y = f32::from(pos.y);
                // Modeline (30px) + echo area (26px) at the bottom.
                self.agenda.height = (total - y - 56.0).clamp(140.0, 620.0);
                // Dragging up from the closed strip opens the panel.
                self.agenda.open = true;
            }
        }
        cx.notify();
    }

    fn on_root_mouse_up(&mut self, _: &MouseUpEvent, _w: &mut Window, cx: &mut Context<Self>) {
        self.split_drag = None;
        if !self.drag_moved {
            match self.drag {
                Some(DragKind::Sidebar) => self.sidebar_open = !self.sidebar_open,
                Some(DragKind::Inspector) => self.inspector_open = !self.inspector_open,
                Some(DragKind::Agenda) => {
                    if self.agenda.open {
                        self.agenda.open = false;
                        self.agenda.focused = false;
                    } else {
                        self.agenda_show(cx);
                    }
                }
                _ => {}
            }
        }
        self.drag = None;
        self.drag_start = None;
        self.drag_moved = false;
        if self.drag_source.is_some() {
            self.clear_drag_state(cx);
        }
        cx.notify();
    }

    // -- render -------------------------------------------------------------------

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        // An open context menu owns hover: sidebar rows under it
        // must not light up at the same time (8.8).
        let menu_open = self.context_menu.is_some()
            || self.editor_menu.is_some()
            || self.context_popup.is_some();
        let this = cx.entity();
        let mut col = div()
            .flex()
            .flex_col()
            .w(px(self.sidebar_width))
            .h_full()
            .bg(t.sidebar_bg)
            .p(px(space(2.0)))
            .gap(px(space(1.0)))
            .id("sidebar-scroll")
            .track_scroll(&self.sidebar_scroll)
            .overflow_y_scroll()
            .on_mouse_move(cx.listener(Self::on_sidebar_mouse_move))
            .on_mouse_up(MouseButton::Left, {
                let this_up = this.clone();
                move |_ev: &MouseUpEvent, _w: &mut Window, cx: &mut App| {
                    this_up.update(cx, |ws, cx| {
                        if ws.drag_source.is_some() {
                            ws.clear_drag_state(cx);
                        }
                    });
                }
            })
            .on_drag_move::<ExternalPaths>({
                let this_dm = this.clone();
                move |ev: &DragMoveEvent<ExternalPaths>, _w: &mut Window, cx: &mut App| {
                    let pos = ev.event.position;
                    let bounds = ev.bounds;
                    let first = ev.drag(cx).paths().first().cloned();
                    let copy_mod = is_copy_modifier(&ev.event.modifiers);
                    this_dm.update(cx, |ws, cx| {
                        if !bounds.contains(&pos) {
                            ws.clear_drag_state(cx);
                            return;
                        }
                        ws.files_drag_active = true;
                        ws.kick_hover_scroll(pos, bounds, cx);
                        let target = ws.files_target_at(pos);
                        let target_dir = match &target {
                            Some(DragTarget::EntryDir(p)) => Some(p.clone()),
                            Some(DragTarget::Background) => Some(ws.files_root()),
                            _ => None,
                        };
                        ws.hover_copy = copy_mod
                            || target_dir.as_ref().is_some_and(|d| {
                                first
                                    .as_ref()
                                    .is_some_and(|f| !ws.service.same_filesystem(f, d))
                            });
                        ws.drag_target = target;
                        if let Some(DragTarget::EntryDir(d)) = &ws.drag_target.clone() {
                            let d = d.clone();
                            ws.kick_hover_expand(d, cx);
                        }
                        cx.notify();
                    });
                }
            })
            .on_drag_move::<FileDragPayload>({
                let this_dm = this.clone();
                move |ev: &DragMoveEvent<FileDragPayload>, _w: &mut Window, cx: &mut App| {
                    let pos = ev.event.position;
                    let bounds = ev.bounds;
                    let src = ev.drag(cx).0.clone();
                    let copy_mod = is_copy_modifier(&ev.event.modifiers);
                    this_dm.update(cx, |ws, cx| {
                        if !bounds.contains(&pos) {
                            ws.clear_drag_state(cx);
                            return;
                        }
                        ws.files_drag_active = true;
                        ws.hover_copy = copy_mod;
                        ws.kick_hover_scroll(pos, bounds, cx);
                        ws.drag_source = Some(DragSource::Files(src.clone()));
                        ws.click_guard_file =
                            Some((src, Instant::now() + Duration::from_millis(700)));
                        ws.drag_target = ws.files_target_at(pos);
                        if let Some(DragTarget::EntryDir(d)) = &ws.drag_target.clone() {
                            let d = d.clone();
                            ws.kick_hover_expand(d, cx);
                        }
                        cx.notify();
                    });
                }
            })
            .on_drag_move::<BufferDragPayload>({
                let this_dm = this.clone();
                move |ev: &DragMoveEvent<BufferDragPayload>, _w: &mut Window, cx: &mut App| {
                    let pos = ev.event.position;
                    let bounds = ev.bounds;
                    let dragged = ev.drag(cx).0;
                    this_dm.update(cx, |ws, cx| {
                        if !bounds.contains(&pos) {
                            ws.clear_drag_state(cx);
                            return;
                        }
                        ws.kick_hover_scroll(pos, bounds, cx);
                        ws.drag_source = Some(DragSource::Buffer(dragged));
                        ws.click_guard_buffer =
                            Some((dragged, Instant::now() + Duration::from_millis(700)));
                        // Central target computation from painted row
                        // bounds (visual order, source row included at
                        // its live position): slot walks smoothly in
                        // both directions, no dead zones.
                        let rows: Vec<gpui::Bounds<Pixels>> = ws.buffer_row_bounds.borrow().clone();
                        if rows.is_empty() {
                            return;
                        }
                        let src_ix = ws
                            .editors
                            .iter()
                            .position(|e| e.read(cx).buffer.id == dragged);
                        let Some(src_ix) = src_ix else { return };
                        let mut slot = rows.len();
                        for (v, b) in rows.iter().enumerate() {
                            if pos.y < b.top() {
                                slot = v;
                                break;
                            }
                            if pos.y < b.bottom() {
                                let mid = b.top() + (b.bottom() - b.top()) / 2.0;
                                slot = if pos.y < mid { v } else { v + 1 };
                                break;
                            }
                        }
                        if slot != src_ix && slot != src_ix + 1 {
                            ws.move_buffer_live(dragged, slot, cx);
                        }
                    });
                }
            })
            .on_drop::<ExternalPaths>({
                let this_drop = this.clone();
                let root_drop = self.files_root();
                move |paths: &ExternalPaths, window: &mut Window, cx: &mut App| {
                    let copy = is_copy_modifier(&window.modifiers());
                    let list: Vec<PathBuf> = paths.paths().to_vec();
                    this_drop.update(cx, |ws, cx| {
                        ws.handle_external_files_drop(&list, &root_drop, copy, cx)
                    });
                    cx.stop_propagation();
                }
            })
            .on_mouse_exit({
                let this_exit = this.clone();
                move |_ev: &gpui::MouseExitEvent, _w: &mut Window, cx: &mut App| {
                    this_exit.update(cx, |ws, cx| ws.clear_drag_state(cx));
                }
            })
            .on_file_drop_exit({
                let this_exit = this.clone();
                move |_ev: &gpui::FileDropEvent, _w: &mut Window, cx: &mut App| {
                    this_exit.update(cx, |ws, cx| ws.clear_drag_state(cx));
                }
            });

        // Pinned (only rendered when something is pinned; Capture and
        // Search live in the modeline now).
        if !self.pinned.is_empty() {
            col = col.child(section_header(
                "Pinned",
                true,
                t,
                "pinned",
                pin_icon(t, false),
                menu_open,
                {
                    let this = this.clone();
                    move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        this.update(cx, |ws, cx| {
                            ws.set_status("Pinned docs are managed via right-click on a file", cx);
                        });
                    }
                },
            ));
            let dup_pin_names =
                crate::nav::duplicated_file_names(self.pinned.iter().map(PathBuf::as_path));
            for (pi, p) in self.pinned.clone().iter().enumerate() {
                let this2 = this.clone();
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string());
                // Same file name pinned from two directories:
                // append the parent directory, muted, truncated.
                let parent_label = crate::nav::duplicate_parent_label(
                    p,
                    &dup_pin_names,
                    duplicate_parent_budget(self.sidebar_width, &name, 64.0),
                );
                let group = format!("pinned-row-{pi}");
                let p_open = p.clone();
                let p_unpin = p.clone();
                let this_unpin = this.clone();
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .w_full()
                        .min_w(px(0.0))
                        .px(px(space(2.0)))
                        .py(px(3.0))
                        .rounded_sm()
                        .text_size(px(13.0))
                        .cursor_pointer()
                        .group(group.clone())
                        .id(format!("pinned-open-{pi}"))
                        .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                this2.update(cx, |ws, cx| {
                                    ws.open_file_replace(&p_open, None, cx);
                                    ws.focus_editor_view(window, cx);
                                });
                            },
                        )
                        .child({
                            let mut cell = div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(space(1.0)))
                                .truncate()
                                .child(div().truncate().child(name));
                            if let Some(parent) = parent_label {
                                cell = cell.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(13.0))
                                        .text_color(t.muted)
                                        .child(format!("| {parent}")),
                                );
                            }
                            cell
                        })
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .px(px(space(1.0)))
                                .py(px(2.0))
                                .rounded_sm()
                                .hover(|s| s.bg(t.selection))
                                .invisible()
                                .group_hover(group, |s| s.visible())
                                .cursor_pointer()
                                .id(format!("pinned-unpin-{pi}"))
                                .tooltip(tip("Unpin", t))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                        this_unpin.update(cx, |ws, cx| {
                                            ws.toggle_pin(p_unpin.clone(), cx);
                                        });
                                        cx.stop_propagation();
                                    },
                                )
                                .child(pin_icon(t, true)),
                        ),
                );
            }
        }

        // Buffers
        col = col.child(section_header(
            "Buffers",
            self.buffers_open,
            t,
            "buffers",
            buffers_icon(t),
            menu_open,
            {
                let this = this.clone();
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this.update(cx, |ws, cx| {
                        ws.buffers_open = !ws.buffers_open;
                        cx.notify();
                    });
                }
            },
        ));
        let mut rows_col = div().flex().flex_col().gap(px(space(1.0)));
        if self.buffers_open {
            let dup_buffer_names = {
                let paths: Vec<Option<PathBuf>> = self
                    .editors
                    .iter()
                    .map(|ed| ed.read(cx).buffer.path.clone())
                    .collect();
                crate::nav::duplicated_file_names(paths.iter().flatten().map(PathBuf::as_path))
            };
            for (i, ed) in self.editors.clone().iter().enumerate() {
                let (name, dirty, is_focused, buf_path, buf_bid) = {
                    let b = &ed.read(cx).buffer;
                    (
                        b.display_name(),
                        b.is_dirty(),
                        self.focused_buffer_idx() == i,
                        b.path.clone(),
                        b.id,
                    )
                };
                let this2 = this.clone();
                let group = format!("buffer-row-{i}");
                // Same file name open from two directories: append
                // the parent directory, muted, truncated with "..".
                let parent_label = buf_path.as_ref().and_then(|p| {
                    crate::nav::duplicate_parent_label(
                        p,
                        &dup_buffer_names,
                        duplicate_parent_budget(self.sidebar_width, &name, 84.0),
                    )
                });
                let buf_name_drag = name.clone();
                let this_bufdrop = this.clone();
                rows_col = rows_col.child(
                    div()
                        .flex()
                        .flex_row()
                        .w_full()
                        .min_w(px(0.0))
                        .justify_between()
                        .items_center()
                        .px(px(space(2.0)))
                        .py(px(3.0))
                        .rounded_sm()
                        .cursor_pointer()
                        .group(group.clone())
                        .id(format!("buffer-drag-{i}"))
                        .bg(if is_focused { t.selection } else { t.sidebar_bg })
                        .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                        .on_drag(
                            BufferDragPayload(buf_bid),
                            move |_payload: &BufferDragPayload, _pos, _w, cx| {
                                cx.new(|_| DragChipView {
                                    label: buf_name_drag.clone(),
                                    theme: t,
                                    icon: 3,
                                })
                            },
                        )
                        .on_drop::<BufferDragPayload>({
                            let this_d = this_bufdrop.clone();
                            move |_payload: &BufferDragPayload,
                                  _w: &mut Window,
                                  cx: &mut App| {
                                this_d.update(cx, |ws, cx| ws.clear_drag_state(cx));
                                cx.stop_propagation();
                            }
                        })
                        .on_click({
                            let this3 = this2.clone();
                            move |_ev: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                                this3.update(cx, |ws, cx| {
                                    if !ws.take_buffer_click_guard(buf_bid) {
                                        ws.switch_to_buffer(i, window, cx)
                                    }
                                });
                            }
                        })
                        .on_mouse_down(MouseButton::Right, {
                            let this_r = this2.clone();
                            move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this_r.update(cx, |ws, cx| {
                                    if let Some(p) = &buf_path {
                                        let pb = _w.bounds();
                                        ws.open_files_context_menu(
                                            p.clone(),
                                            ev.position,
                                            ev.modifiers.shift,
                                            pb,
                                            FilesMenuOrigin::Buffers,
                                            cx,
                                        );
                                    }
                                });
                                cx.stop_propagation();
                            }
                        })
                        .child({
                            let mut cell = div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(space(1.0)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_size(px(13.0))
                                        .truncate()
                                        .child(name.clone()),
                                );
                            if let Some(parent) = parent_label {
                                cell = cell.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(13.0))
                                        .text_color(t.muted)
                                        .child(format!("| {parent}")),
                                );
                            }
                            cell
                        })
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_row()
                                .gap(px(space(1.0)))
                                .child({
                                    // Save shows only on row hover (also
                                    // for the active buffer).
                                    let this4 = this2.clone();
                                    div()
                                        .flex()
                                        .items_center()
                                        .px(px(space(1.0)))
                                        .py(px(2.0))
                                        .rounded_sm()
                                        .hover(|s| s.bg(t.selection))
                                        .cursor_pointer()
                                        .id(format!("buffer-save-{i}"))
                                        .tooltip(tip("Save buffer", t))
                                        .invisible()
                                        .group_hover(group.clone(), |s| s.visible())
                                        .on_mouse_down(MouseButton::Left, move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                            this4.update(cx, |ws, cx| {
                                                ws.save_buffer_by_id(buf_bid, window, cx);
                                            });
                                            cx.stop_propagation();
                                        })
                                        .child(save_icon(t))
                                })
                                .child({
                                    // Close slot: fixed 20px box shared by
                                    // the unsaved dot and the close ×, so
                                    // hovering swaps dot↔× in place with no
                                    // layout shift. The dot is purely
                                    // visual (no handler; clicks land on
                                    // the row): shown at rest when dirty,
                                    // replaced by × on row hover. The ×
                                    // itself shows on hover only, for
                                    // every buffer; clean slots rest empty.
                                    let this5 = this2;
                                    let close_btn = div()
                                        .text_size(px(13.0))
                                        .text_color(t.muted)
                                        .px(px(4.0))
                                        .py(px(2.0))
                                        .rounded_sm()
                                        .hover(|s| s.bg(t.selection))
                                        .cursor_pointer()
                                        .id(format!("buffer-close-{i}"))
                                        .tooltip(tip("Close buffer", t))
                                        .on_mouse_down(MouseButton::Left, move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                            this5.update(cx, |ws, cx| {
                                                ws.kill_buffer_by_index(i, window, cx);
                                            });
                                            cx.stop_propagation();
                                        })
                                        .invisible()
                                        .group_hover(group.clone(), |s| s.visible())
                                        .child("×");
                                    let mut slot = div()
                                        .relative()
                                        .flex_none()
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(close_btn);
                                    if dirty {
                                        // Unsaved dot in the heading-star
                                        // (faint) color, centered over the
                                        // slot; hidden while hovered (the
                                        // × shows instead).
                                        slot = slot.child(
                                            div()
                                                .absolute()
                                                .top(px(0.0))
                                                .left(px(0.0))
                                                .w_full()
                                                .h_full()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(10.0))
                                                .text_color(t.faint)
                                                .group_hover(group.clone(), |s| s.invisible())
                                                .child("●"),
                                        );
                                    }
                                    slot
                                }),
                        ),
                );
            }
        }

        let mut files_col = div().flex().flex_col().gap(px(space(1.0)));
        // Files — visually set apart from the other sections with a
        // divider and extra breathing room above. The header does not
        // collapse; right-clicking it opens the root menu. A toggle
        // switches the tree root between the configured org dir and
        // a free-standing external dir; below it, the (width-shortened)
        // root path with navigation buttons.
        {
            let bounds_cell = self.buffer_row_bounds.clone();
            col = col.child(rows_col.on_children_prepainted(move |bounds, _w, _cx| {
                *bounds_cell.borrow_mut() = bounds;
            }));
        }
        // Bottom zone for buffer dragging: hovering it moves the
        // dragged row to the end live.
        if matches!(self.drag_source, Some(DragSource::Buffer(_))) {
            let this_end2 = this.clone();
            col = col.child(div().h(px(14.0)).w_full().on_drop::<BufferDragPayload>({
                let this_d = this_end2.clone();
                move |_payload: &BufferDragPayload, _w: &mut Window, cx: &mut App| {
                    this_d.update(cx, |ws, cx| ws.clear_drag_state(cx));
                    cx.stop_propagation();
                }
            }));
        }

        files_col = files_col.child(div().h(px(1.0)).w_full().bg(t.border).mt(px(space(3.0))));
        {
            let pulse_bg = self.files_pulse_until.and_then(|until| {
                let now = Instant::now();
                if now < until {
                    let frac = (until - now).as_secs_f32() / 0.95;
                    let mut c = t.accent;
                    c.a = 0.22 * frac.clamp(0.0, 1.0);
                    Some(c)
                } else {
                    None
                }
            });
            let seg = |label: &'static str,
                       active: bool,
                       this: Entity<WorkspaceView>,
                       mode: FilesMode| {
                let mut s = div()
                    .px(px(space(1.5)))
                    .py(px(2.0))
                    .rounded_sm()
                    .text_size(px(11.0))
                    .cursor_pointer()
                    .id(format!("files-mode-{label}"))
                    .tooltip(tip(
                        if mode == FilesMode::Org {
                            "Show the org directory"
                        } else {
                            "Show the external directory"
                        },
                        t,
                    ))
                    .text_color(if active { t.ink } else { t.faint })
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this.update(cx, |ws, cx| {
                                if ws.files_mode != mode {
                                    ws.files_mode = mode;
                                    ws.refresh_files();
                                    cx.notify();
                                }
                            });
                            cx.stop_propagation();
                        },
                    );
                if active {
                    s = s.bg(t.chip_bg);
                } else {
                    s = s.hover(|st| st.bg(t.chip_bg));
                }
                s.child(label)
            };
            let mut header = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(space(1.0)))
                .px(px(space(2.0)))
                .py(px(space(1.5)))
                .rounded_sm()
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .child(folder_icon(t)),
                )
                .child(div().text_size(px(12.0)).text_color(t.muted).child("Files"))
                .child(div().flex_1())
                .child(seg(
                    "org",
                    self.files_mode == FilesMode::Org,
                    this.clone(),
                    FilesMode::Org,
                ))
                .child(div().text_size(px(11.0)).text_color(t.faint).child("|"))
                .child(seg(
                    "external",
                    self.files_mode == FilesMode::External,
                    this.clone(),
                    FilesMode::External,
                ))
                .on_mouse_down(MouseButton::Right, {
                    let this = this.clone();
                    let root = self.files_root();
                    move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        this.update(cx, |ws, cx| {
                            ws.open_files_context_menu(
                                root.clone(),
                                ev.position,
                                ev.modifiers.shift,
                                window.bounds(),
                                FilesMenuOrigin::Files,
                                cx,
                            );
                        });
                        cx.stop_propagation();
                    }
                });
            if let Some(c) = pulse_bg {
                header = header.bg(c);
            }
            files_col = files_col.child(header);

            // Shortened current-root path + navigation buttons. The
            // shortening budget follows the live sidebar width and
            // always reserves room for the three nav buttons, which
            // are full hover-sized boxes. (Drag-and-drop one level
            // up uses the synthetic ".." row at the top of the list
            // instead of this button.)
            let root = self.files_root();
            let home = dirs_home();
            let full_display = crate::nav::display_home_path(&root, &home);
            let max_chars = ((self.sidebar_width - 134.0) / 6.0).clamp(10.0, 60.0) as usize;
            let short_display = crate::nav::shorten_path_for_width(&full_display, max_chars);
            let this_up = this.clone();
            let this_eq = this.clone();
            let this_home = this.clone();
            let root_for_up = root.clone();
            files_col = files_col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(space(1.0)))
                    .pl(px(space(2.0) + 14.0))
                    .pr(px(space(2.0)))
                    .pb(px(space(1.0)))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(t.faint)
                            .id("files-path")
                            .tooltip(tip(&full_display, t))
                            .child(short_display),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(28.0))
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.muted)
                            .id("files-nav-up")
                            .tooltip(tip("Go to parent folder (..)", t))
                            .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                    this_up.update(cx, |ws, cx| {
                                        if let Some(parent) = root_for_up.parent() {
                                            let parent = parent.to_path_buf();
                                            ws.navigate_files_to(&parent);
                                            cx.notify();
                                        }
                                    });
                                    cx.stop_propagation();
                                },
                            )
                            .child(".."),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(24.0))
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.muted)
                            .id("files-nav-eq")
                            .tooltip(tip("Go to active buffer's folder", t))
                            .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                    this_eq.update(cx, |ws, cx| ws.goto_active_buffer_dir(cx));
                                    cx.stop_propagation();
                                },
                            )
                            .child("="),
                    )
                    .child(
                        div()
                            .flex_none()
                            .w(px(28.0))
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_size(px(13.0))
                            .text_color(t.muted)
                            .id("files-nav-home")
                            .tooltip(tip("Go to org root (or $HOME in external mode)", t))
                            .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                    this_home.update(cx, |ws, cx| {
                                        match ws.files_mode {
                                            FilesMode::Org => {
                                                ws.org_display_root = ws.org_root_lex();
                                            }
                                            FilesMode::External => {
                                                ws.current_dir = dirs_home();
                                            }
                                        }
                                        ws.refresh_files();
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                },
                            )
                            .child(root_icon(t)),
                    ),
            );
            if let Some(target) = &self.drag_target {
                let target_dir = match target {
                    DragTarget::EntryDir(p) => Some(p.clone()),
                    DragTarget::Background => Some(self.files_root()),
                };
                if let Some(target_dir) = target_dir {
                    let label = format!(
                        "{} to {}",
                        if self.hover_copy { "Copy" } else { "Move" },
                        crate::nav::display_home_path(&target_dir, &home)
                    );
                    files_col = files_col.child(
                        div()
                            .pl(px(space(2.0) + 14.0))
                            .pb(px(space(1.0)))
                            .text_size(px(11.0))
                            .text_color(t.accent)
                            .child(label),
                    );
                }
            }
        }
        let mut files_rows_col = div().flex().flex_col().gap(px(space(1.0)));
        let mut files_visual: Vec<FilesRowKind> = Vec::new();
        {
            // Synthetic ".." row: painted only while a Files drag
            // (internal or external) hovers the sidebar, as the
            // first row and with a folder icon like other directory
            // rows. Dropping here throws the item one level up,
            // into the parent of the displayed root (hidden at the
            // filesystem root, which has no parent).
            if self.files_drag_active {
                if let Some(parent) = self.files_root().parent().map(|p| p.to_path_buf()) {
                    files_visual.push(FilesRowKind::Parent(parent.clone()));
                    let is_drop_target =
                        matches!(&self.drag_target, Some(DragTarget::EntryDir(p)) if p == &parent);
                    let this_parent_ext = this.clone();
                    let parent_ext = parent.clone();
                    let this_parent_int = this.clone();
                    let parent_int = parent.clone();
                    files_rows_col = files_rows_col.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .w_full()
                            .min_w(px(0.0))
                            .pl(px(space(2.0)))
                            .pr(px(space(2.0)))
                            .py(px(3.0))
                            .rounded_sm()
                            .text_size(px(13.0))
                            .cursor_pointer()
                            .relative()
                            .border_1()
                            .border_color(if is_drop_target {
                                t.accent
                            } else {
                                gpui::Hsla::transparent_black()
                            })
                            .bg(if is_drop_target {
                                t.selection
                            } else {
                                t.sidebar_bg
                            })
                            .id("files-parent-row")
                            .on_click(
                                move |_ev: &gpui::ClickEvent, _w: &mut Window, cx: &mut App| {
                                    // Only a drop target: never
                                    // navigate on the synthetic
                                    // click that follows a drag.
                                    cx.stop_propagation();
                                },
                            )
                            .on_drop::<ExternalPaths>({
                                let this_d = this_parent_ext.clone();
                                move |paths: &ExternalPaths, window: &mut Window, cx: &mut App| {
                                    let copy = is_copy_modifier(&window.modifiers());
                                    let list: Vec<PathBuf> = paths.paths().to_vec();
                                    this_d.update(cx, |ws, cx| {
                                        ws.handle_external_files_drop(&list, &parent_ext, copy, cx)
                                    });
                                    cx.stop_propagation();
                                }
                            })
                            .on_drop::<FileDragPayload>({
                                let this_d = this_parent_int.clone();
                                move |payload: &FileDragPayload,
                                      window: &mut Window,
                                      cx: &mut App| {
                                    let copy = is_copy_modifier(&window.modifiers());
                                    let src = payload.0.clone();
                                    this_d.update(cx, |ws, cx| {
                                        ws.handle_internal_files_drop(&src, &parent_int, copy, cx)
                                    });
                                    cx.stop_propagation();
                                }
                            })
                            .child(div().w(px(3.0)).h(px(14.0)).rounded_full().flex_none().bg(
                                if is_drop_target {
                                    t.accent
                                } else {
                                    gpui::Hsla::transparent_black()
                                },
                            ))
                            // Same width as the directory triangle
                            // button, so the folder icon shares the
                            // column with the rows below.
                            .child(div().w(px(16.0)).flex_none())
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .pr(px(space(1.0)))
                                    .child(folder_icon(t)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_color(t.muted)
                                    .child(".."),
                            ),
                    );
                }
            }
            for row in self.sidebar_rows.clone() {
                match row {
                    SidebarRow::Dir(dir, depth) => {
                        if !self.ancestors_expanded(&dir) {
                            continue;
                        }
                        files_visual.push(FilesRowKind::Dir(dir.clone()));
                        let expanded = self.expanded_dirs.contains(&dir);
                        // Directories carry a trailing slash (`dev/`).
                        let name = format!(
                            "{}/",
                            dir.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default()
                        );
                        let group = format!("dir-row-{}", dir.display());
                        let dir_id = format!("dir-new-{}", dir.display());
                        let dir_menu = dir.clone();
                        let this_menu = this.clone();
                        let dir_plus = dir.clone();
                        let this_plus = this.clone();
                        let is_drop_target =
                            matches!(&self.drag_target, Some(DragTarget::EntryDir(p)) if p == &dir);
                        let dir_drag = dir.clone();
                        let dir_ext = dir.clone();
                        let this_ext = this.clone();
                        let dir_int = dir.clone();
                        let this_int = this.clone();
                        let dir_toggle = dir.clone();
                        let this_toggle = this.clone();
                        let dir_nav = dir.clone();
                        let this_nav_row = this.clone();
                        files_rows_col = files_rows_col.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .w_full()
                                .min_w(px(0.0))
                                .pl(px(space(2.0) + depth as f32 * 14.0))
                                .pr(px(space(2.0)))
                                .py(px(3.0))
                                .rounded_sm()
                                .text_size(px(13.0))
                                .cursor_pointer()
                                .relative()
                                .border_1()
                                .border_color(if is_drop_target {
                                    t.accent
                                } else {
                                    gpui::Hsla::transparent_black()
                                })
                                .bg(if is_drop_target {
                                    t.selection
                                } else {
                                    t.sidebar_bg
                                })
                                .group(group.clone())
                                .id(format!("dir-drag-{}", dir.display()))
                                .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                                .on_click(
                                    move |_ev: &gpui::ClickEvent, _w: &mut Window, cx: &mut App| {
                                        this_nav_row.update(cx, |ws, cx| {
                                            if !ws.take_file_click_guard(&dir_nav) {
                                                ws.navigate_files_to(&dir_nav);
                                                cx.notify();
                                            }
                                        });
                                    },
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                        this_menu.update(cx, |ws, cx| {
                                            ws.open_files_context_menu(
                                                dir_menu.clone(),
                                                ev.position,
                                                ev.modifiers.shift,
                                                window.bounds(),
                                                FilesMenuOrigin::Files,
                                                cx,
                                            );
                                        });
                                        cx.stop_propagation();
                                    },
                                )
                                .on_drag(
                                    FileDragPayload(dir_drag.clone()),
                                    move |payload: &FileDragPayload, _pos, _w, cx| {
                                        cx.new(|_| DragChipView {
                                            label: payload
                                                .0
                                                .file_name()
                                                .map(|n| n.to_string_lossy().into_owned())
                                                .unwrap_or_default(),
                                            theme: t,
                                            icon: if payload.0.is_dir() { 1 } else { 2 },
                                        })
                                    },
                                )
                                .on_drop::<FileDragPayload>({
                                    let this_d = this_int.clone();
                                    move |payload: &FileDragPayload,
                                          window: &mut Window,
                                          cx: &mut App| {
                                        let copy = is_copy_modifier(&window.modifiers());
                                        let src = payload.0.clone();
                                        this_d.update(cx, |ws, cx| {
                                            ws.handle_internal_files_drop(
                                                &src, &dir_int, copy, cx,
                                            )
                                        });
                                        cx.stop_propagation();
                                    }
                                })
                                .on_drop::<ExternalPaths>({
                                    let this_d = this_ext.clone();
                                    move |paths: &ExternalPaths,
                                          window: &mut Window,
                                          cx: &mut App| {
                                        let copy = is_copy_modifier(&window.modifiers());
                                        let list: Vec<PathBuf> = paths.paths().to_vec();
                                        this_d.update(cx, |ws, cx| {
                                            ws.handle_external_files_drop(
                                                &list, &dir_ext, copy, cx,
                                            )
                                        });
                                        cx.stop_propagation();
                                    }
                                })
                                .child(
                                    div()
                                        .w(px(3.0))
                                        .h(px(14.0))
                                        .rounded_full()
                                        .flex_none()
                                        .bg(if is_drop_target {
                                            t.accent
                                        } else {
                                            gpui::Hsla::transparent_black()
                                        }),
                                )
                                .child({
                                    // Expand/collapse triangle: its own
                                    // button left of the folder icon
                                    // (Pin-style hover reveal; always
                                    // visible while expanded).
                                    let mut tri = div()
                                        .w(px(16.0))
                                        .h(px(18.0))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .text_size(px(10.0))
                                        .text_color(t.faint)
                                        .id(format!("dir-toggle-{}", dir_toggle.display()))
                                        .tooltip(tip(
                                            if expanded {
                                                "Collapse folder"
                                            } else {
                                                "Expand folder"
                                            },
                                            t,
                                        ))
                                        // Nested in a row whose own hover
                                        // is chip_bg: `selection`
                                        // (#e3d3ae in Paper) stays visible
                                        // on top of it (chip_bg would not).
                                        .hover(|s| s.bg(t.selection))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |_ev: &MouseDownEvent,
                                                  _w: &mut Window,
                                                  cx: &mut App| {
                                                this_toggle.update(cx, |ws, cx| {
                                                    if ws.expanded_dirs.contains(&dir_toggle) {
                                                        ws.expanded_dirs.remove(&dir_toggle);
                                                    } else {
                                                        ws.expanded_dirs
                                                            .insert(dir_toggle.clone());
                                                    }
                                                    ws.refresh_files();
                                                    cx.notify();
                                                });
                                                cx.stop_propagation();
                                            },
                                        )
                                        .child(if expanded { "\u{25BE}" } else { "\u{25B8}" });
                                    if !expanded {
                                        tri = tri
                                            .invisible()
                                            .group_hover(group.clone(), |s| s.visible());
                                    }
                                    tri
                                })
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .pr(px(space(1.0)))
                                        .child(folder_icon(t)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .id(format!("dir-name-{}", dir.display()))
                                        .tooltip(tip(&name, t))
                                        .text_color(if self.files_source_is(&dir) { t.faint } else { t.muted })
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(14.0))
                                        .text_color(t.accent)
                                        .px(px(space(1.0)))
                                        .py(px(2.0))
                                        .rounded_sm()
                                        .hover(|s| s.bg(t.selection))
                                        .invisible()
                                        .group_hover(group, |s| s.visible())
                                        .cursor_pointer()
                                        .id(dir_id)
                                        .tooltip(tip("New file or folder…", t))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            move |_ev: &MouseDownEvent,
                                                  window: &mut Window,
                                                  cx: &mut App| {
                                                this_plus.update(cx, |ws, cx| {
                                                    ws.prompt_create_in(
                                                        dir_plus.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                });
                                                cx.stop_propagation();
                                            },
                                        )
                                        .child("+"),
                                ),
                        );
                    }
                    SidebarRow::File(path, depth, is_org) => {
                        if !self.ancestors_expanded(&path) {
                            continue;
                        }
                        files_visual.push(FilesRowKind::File(path.clone()));
                        let this2 = this.clone();
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        let this3 = this.clone();
                        let path_for_menu = path.clone();
                        let group = format!("file-row-{}", path.display());
                        let is_pinned = self.pinned.contains(&path);
                        let this_pin = this.clone();
                        let path_pin = path.clone();
                        let file_drag = path.clone();
                        let this_filedrag = this.clone();
                        let row_parent = path
                            .parent()
                            .map(|d| d.to_path_buf())
                            .unwrap_or_else(|| path.clone());
                        files_rows_col = files_rows_col.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .w_full()
                                .min_w(px(0.0))
                                .pr(px(space(2.0)))
                                .py(px(3.0))
                                .pl(px(space(2.0) + (depth as f32) * 14.0))
                                .rounded_sm()
                                .text_size(px(13.0))
                                .cursor_pointer()
                                .border_1()
                                .border_color(gpui::Hsla::transparent_black())
                                .group(group.clone())
                                .id(format!("file-drag-{}", path.display()))
                                .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                                .on_drag(
                                    FileDragPayload(file_drag.clone()),
                                    move |payload: &FileDragPayload, _pos, _w, cx| {
                                        cx.new(|_| DragChipView {
                                            label: payload
                                                .0
                                                .file_name()
                                                .map(|n| n.to_string_lossy().into_owned())
                                                .unwrap_or_default(),
                                            theme: t,
                                            icon: if payload.0.is_dir() { 1 } else { 2 },
                                        })
                                    },
                                )
                                .on_drop::<ExternalPaths>({
                                    let this_c = this_filedrag.clone();
                                    let parent_c = row_parent.clone();
                                    move |paths: &ExternalPaths,
                                          window: &mut Window,
                                          cx: &mut App| {
                                        let copy = is_copy_modifier(&window.modifiers());
                                        let list: Vec<PathBuf> = paths.paths().to_vec();
                                        this_c.update(cx, |ws, cx| {
                                            ws.handle_external_files_drop(
                                                &list, &parent_c, copy, cx,
                                            )
                                        });
                                        cx.stop_propagation();
                                    }
                                })
                                .on_drop::<FileDragPayload>({
                                    let this_c = this_filedrag.clone();
                                    let parent_c = row_parent.clone();
                                    move |payload: &FileDragPayload,
                                          window: &mut Window,
                                          cx: &mut App| {
                                        let copy = is_copy_modifier(&window.modifiers());
                                        let src = payload.0.clone();
                                        this_c.update(cx, |ws, cx| {
                                            ws.handle_internal_files_drop(
                                                &src, &parent_c, copy, cx,
                                            )
                                        });
                                        cx.stop_propagation();
                                    }
                                })
                                .on_click({
                                    let this4 = this2.clone();
                                    let path_c = path.clone();
                                    move |ev: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                                        this4.update(cx, |ws, cx| {
                                            if ws.take_file_click_guard(&path_c) {
                                                return;
                                            }
                                            if crate::workspace::is_org_path(&path_c) {
                                                if ev.modifiers().platform || ev.modifiers().control {
                                                    ws.open_in_split(&path_c, true, cx);
                                                } else {
                                                    ws.open_file_replace(&path_c, None, cx);
                                                }
                                                ws.focus_editor_view(window, cx);
                                            } else if let Err(e) = ws.service.open_external(&path_c)
                                            {
                                                ws.set_status(e, cx);
                                            }
                                            ws.context_menu = None;
                                        });
                                    }
                                })
                                .on_mouse_down(MouseButton::Right, {
                                    let this5 = this3;
                                    move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                        this5.update(cx, |ws, cx| {
                                            ws.open_files_context_menu(
                                                path_for_menu.clone(),
                                                ev.position,
                                                ev.modifiers.shift,
                                                window.bounds(),
                                                FilesMenuOrigin::Files,
                                                cx,
                                            );
                                        });
                                    }
                                })
                                .child(
                                    div()
                                        .w(px(3.0))
                                        .h(px(14.0))
                                        .flex_none()
                                        .bg(gpui::Hsla::transparent_black()),
                                )
                                // Same width as the directory triangle
                                // button, so folder and document icons
                                // share one column.
                                .child(div().w(px(16.0)).flex_none())
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .pr(px(space(1.0)))
                                        .child(document_icon(t)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .id(format!("file-name-{}", path.display()))
                                        .tooltip(tip(&name, t))
                                        .text_color(if self.file_clipboard.as_ref().map(|(p, cut)| *cut && p == &path).unwrap_or(false) || self.files_source_is(&path) { t.faint } else if is_org { t.ink } else { t.muted })
                                        .child(
                                            div()
                                                .truncate()
                                                .child(split_name_ext(&name).0),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_color(t.faint)
                                                .child(split_name_ext(&name).1),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .invisible()
                                        .group_hover(group, |s| s.visible())
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .px(px(space(1.0)))
                                                .py(px(2.0))
                                                .rounded_sm()
                                                .hover(|s| s.bg(t.selection))
                                                .cursor_pointer()
                                                .id(format!("file-pin-{}", path.display()))
                                                .tooltip(tip(
                                                    if is_pinned { "Unpin" } else { "Pin" },
                                                    t,
                                                ))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    move |_ev: &MouseDownEvent,
                                                          _w: &mut Window,
                                                          cx: &mut App| {
                                                        this_pin.update(cx, |ws, cx| {
                                                            ws.toggle_pin(path_pin.clone(), cx);
                                                        });
                                                        cx.stop_propagation();
                                                    },
                                                )
                                                .child(pin_icon(t, is_pinned)),
                                        ),
                                ),
                        );
                    }
                }
            }
        }

        self.files_visual_rows = files_visual;
        {
            let bounds_cell = self.files_row_bounds.clone();
            files_col = files_col.child(files_rows_col.on_children_prepainted(
                move |bounds, _w, _cx| {
                    *bounds_cell.borrow_mut() = bounds;
                },
            ));
        }
        col = col.child(files_col);
        // Browse: divider + quiet subheader above Tags/Recent.
        col = col.child(div().h(px(1.0)).w_full().bg(t.border).mt(px(space(3.0))));
        col = col.child(
            div()
                .px(px(space(2.0)))
                .py(px(space(1.5)))
                .text_size(px(11.0))
                .text_color(t.faint)
                .child("Browse"),
        );

        // Tags
        col = col.child(section_header(
            "Tags",
            self.tags_open,
            t,
            "tags",
            tag_icon(t),
            menu_open,
            {
                let this = this.clone();
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this.update(cx, |ws, cx| {
                        ws.tags_open = !ws.tags_open;
                        cx.notify();
                    });
                }
            },
        ));
        if self.tags_open {
            let mut counts: HashMap<String, usize> = HashMap::new();
            for e in self.service.all_entries() {
                for tag in &e.tags_all {
                    *counts.entry(tag.clone()).or_default() += 1;
                }
            }
            let mut tags: Vec<(String, usize)> = counts.into_iter().collect();
            tags.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            for (tag, n) in tags.into_iter().take(40) {
                let tag2 = tag.clone();
                let this2 = this.clone();
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .px(px(space(2.0)))
                        .py(px(3.0))
                        .rounded_sm()
                        .text_size(px(13.0))
                        .cursor_pointer()
                        .id(format!("tag-row-{tag}"))
                        .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this2.update(cx, |ws, cx| {
                                    ws.agenda_set_spec(
                                        AgendaSpecKey::Builtin(AgendaTab::Todos),
                                        false,
                                        _w,
                                        cx,
                                    );
                                    ws.agenda_apply_filter(&format!("+{tag2}"), cx);
                                    ws.agenda.open = true;
                                    ws.agenda.ensure_frames = 2;
                                    cx.notify();
                                });
                            },
                        )
                        .child(div().flex_1().min_w(px(0.0)).truncate().child(tag.clone()))
                        .child(div().flex_none().text_color(t.faint).child(n.to_string())),
                );
            }
        }

        // Recent
        col = col.child(section_header(
            "Recent",
            self.recent_open,
            t,
            "recent",
            clock_icon(t.muted),
            menu_open,
            {
                let this = this.clone();
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this.update(cx, |ws, cx| {
                        ws.recent_open = !ws.recent_open;
                        cx.notify();
                    });
                }
            },
        ));
        if self.recent_open {
            for p in self.recent.clone() {
                let this2 = this.clone();
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                col = col.child(sidebar_button(
                    &name,
                    t,
                    move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        this2.update(cx, |ws, cx| {
                            ws.open_file_replace(&p, None, cx);
                            ws.focus_editor_view(window, cx);
                        });
                    },
                ));
            }
        }

        col.into_any_element()
    }

    fn render_inspector(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let ed = self.focused_editor();
        let (text, path) = {
            let b = &ed.read(cx).buffer;
            (
                b.text.clone(),
                b.path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("scratch.org")),
            )
        };
        let caret = ed.read(cx).buffer.cursor();
        let entries =
            orgpaper_core::model::parse_entries(&text, &path, &self.service.core_config());
        let Some(entry) = entries.iter().rfind(|e| e.start <= caret).cloned() else {
            return div()
                .p(px(space(3.0)))
                .text_color(t.muted)
                .child("No entry at point")
                .into_any_element();
        };
        let this = cx.entity();
        let mut col = div()
            .flex()
            .flex_col()
            .w(px(self.inspector_width))
            .h_full()
            .bg(t.panel_bg)
            .p(px(space(3.0)))
            .gap(px(space(2.0)))
            .id("inspector-scroll")
            .track_scroll(&self.inspector_scroll)
            .overflow_y_scroll()
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.muted)
                    .child("INSPECTOR"),
            )
            .child(div().text_size(px(16.0)).child(entry.title.clone()));

        // TODO chips
        let seqs = CoreConfig::sequences_from_orgcst(
            orgcst::parse_with(&text, &self.service.core_config().parse_config())
                .config()
                .todo_sequences(),
        );
        let seq = entry
            .todo
            .as_deref()
            .and_then(|kw| CoreConfig::sequence_of(&seqs, kw).map(|(_, s)| s.clone()))
            .or_else(|| seqs.first().cloned());
        if let Some(seq) = seq {
            let this2 = this.clone();
            let mut row = div().flex().flex_row().gap(px(space(1.0))).flex_wrap();
            for kw in seq.all_keywords() {
                let active = entry.todo.as_deref() == Some(kw.as_str());
                let done_kw = seq.done.contains(&kw);
                let this3 = this2.clone();
                let kw_c = kw.clone();
                let start = entry.start;
                let path_c = path.clone();
                row = row.child(
                    div()
                        .px(px(space(2.0)))
                        .py(px(2.0))
                        .rounded_sm()
                        .text_size(px(12.0))
                        .cursor_pointer()
                        .bg(if active {
                            if done_kw { t.todo_done } else { t.accent }
                        } else {
                            t.chip_bg
                        })
                        .text_color(if active { t.accent_contrast } else { t.ink })
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this3.update(cx, |ws, cx| {
                                    let ed = ws.focused_editor();
                                    let text_now = ed.read(cx).buffer.text.clone();
                                    if let Ok(e) = orgpaper_core::ops::set_todo(
                                        &text_now,
                                        &path_c,
                                        &ws.service.core_config(),
                                        start,
                                        Some(&kw_c),
                                        ws.service.now(),
                                    ) {
                                        ed.update(cx, |e2, ecx| {
                                            e2.buffer.apply_edited(&e, crate::buffer::Group::New);
                                            ecx.notify();
                                        });
                                        ws.refresh_stats();
                                    }
                                });
                            },
                        )
                        .child(kw),
                );
            }
            col = col.child(row);
        }

        // Priority
        {
            let this2 = this.clone();
            let start = entry.start;
            let mut row = div()
                .flex()
                .flex_row()
                .gap(px(space(1.0)))
                .items_center()
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.muted)
                        .child("Priority"),
                );
            // Document-aware range (`#+PRIORITIES:`), else A..C.
            let (values, _default) =
                orgpaper_core::ops::priority_range_values(&text, &self.service.core_config());
            let mut options: Vec<(String, Option<Priority>)> =
                values.iter().map(|v| (v.label(), Some(*v))).collect();
            options.push(("—".to_string(), None));
            if options.len() > 6 {
                // Wide ranges (e.g. numeric 1..9) do not fit as
                // inline chips: one button showing the current
                // value, expanding to a vertical list on click.
                let cur = entry
                    .priority
                    .map(|p| p.label())
                    .unwrap_or_else(|| "—".to_string());
                let this3 = this2.clone();
                row = row.child(
                    div()
                        .px(px(space(2.0)))
                        .py(px(2.0))
                        .rounded_sm()
                        .text_size(px(12.0))
                        .cursor_pointer()
                        .bg(t.chip_bg)
                        .text_color(t.ink)
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this3.update(cx, |ws, cx| {
                                    ws.inspector_priority_open = !ws.inspector_priority_open;
                                    cx.notify();
                                });
                            },
                        )
                        .child(format!("{cur} ▾")),
                );
                col = col.child(row);
                if self.inspector_priority_open {
                    let mut list = div()
                        .flex()
                        .flex_col()
                        .gap(px(space(1.0)))
                        .mt(px(space(1.0)));
                    for (label, val) in options {
                        let active = entry.priority == val;
                        let this3 = this2.clone();
                        list = list.child(
                            div()
                                .px(px(space(2.0)))
                                .py(px(2.0))
                                .rounded_sm()
                                .text_size(px(12.0))
                                .cursor_pointer()
                                .bg(if active { t.accent } else { t.chip_bg })
                                .text_color(if active { t.accent_contrast } else { t.ink })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                        this3.update(cx, |ws, cx| {
                                            let ed = ws.focused_editor();
                                            let text_now = ed.read(cx).buffer.text.clone();
                                            if let Ok(e) = orgpaper_core::ops::set_priority(
                                                text_now.as_str(),
                                                &ws.service.core_config(),
                                                start,
                                                val,
                                            ) {
                                                ed.update(cx, |e2, ecx| {
                                                    e2.buffer.apply_edited(
                                                        &e,
                                                        crate::buffer::Group::New,
                                                    );
                                                    ecx.notify();
                                                });
                                            }
                                            ws.inspector_priority_open = false;
                                            cx.notify();
                                        });
                                    },
                                )
                                .child(label),
                        );
                    }
                    col = col.child(list);
                }
            } else {
                for (label, val) in options {
                    let active = entry.priority == val;
                    let this3 = this2.clone();
                    row = row.child(
                        div()
                            .px(px(space(2.0)))
                            .py(px(2.0))
                            .rounded_sm()
                            .text_size(px(12.0))
                            .cursor_pointer()
                            .bg(if active { t.accent } else { t.chip_bg })
                            .text_color(if active { t.accent_contrast } else { t.ink })
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                    this3.update(cx, |ws, cx| {
                                        let ed = ws.focused_editor();
                                        let text_now = ed.read(cx).buffer.text.clone();
                                        if let Ok(e) = orgpaper_core::ops::set_priority(
                                            text_now.as_str(),
                                            &ws.service.core_config(),
                                            start,
                                            val,
                                        ) {
                                            ed.update(cx, |e2, ecx| {
                                                e2.buffer
                                                    .apply_edited(&e, crate::buffer::Group::New);
                                                ecx.notify();
                                            });
                                        }
                                    });
                                },
                            )
                            .child(label.to_string()),
                    );
                }
                col = col.child(row);
            }
        }

        // Planning rows
        for (label, ts, which) in [
            ("Scheduled", &entry.scheduled, WhichPlanning::Scheduled),
            ("Deadline", &entry.deadline, WhichPlanning::Deadline),
        ] {
            let this2 = this.clone();
            let display = ts
                .as_ref()
                .map(|t| format!("{} {}", t.date, t.time.clone().unwrap_or_default()))
                .unwrap_or_else(|| "not set".to_string());
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .child(div().text_size(px(12.0)).text_color(t.muted).child(label.to_string()))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(space(1.0)))
                            .child(div().text_size(px(13.0)).child(display))
                            .child({
                                let this3 = this2.clone();
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.accent)
                                    .cursor_pointer()
                                    .on_mouse_down(MouseButton::Left, move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                        this3.update(cx, |ws, cx| {
                                            ws.exec_command(
                                                match which {
                                                    WhichPlanning::Scheduled => Cmd::InspectorScheduled,
                                                    WhichPlanning::Deadline => Cmd::InspectorDeadline,
                                                },
                                                window,
                                                cx,
                                            );
                                        });
                                    })
                                    .child("edit")
                            }),
                    ),
            );
        }

        // Tags (own)
        if !entry.tags_own.is_empty() {
            col = col.child(div().text_size(px(12.0)).text_color(t.muted).child("Tags"));
            let mut row = div().flex().flex_row().gap(px(space(1.0))).flex_wrap();
            for tag in &entry.tags_own {
                row = row.child(
                    div()
                        .px(px(space(2.0)))
                        .py(px(1.0))
                        .rounded_sm()
                        .bg(t.chip_bg)
                        .text_size(px(12.0))
                        .child(tag.clone()),
                );
            }
            col = col.child(row);
        }

        // Properties
        if !entry.properties.is_empty() {
            col = col.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.muted)
                    .child("Properties"),
            );
            for (k, v) in &entry.properties {
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(space(2.0)))
                        .text_size(px(12.0))
                        .child(div().text_color(t.muted).child(k.clone()))
                        .child(div().child(v.clone())),
                );
            }
        }

        // Actions
        let this2 = this.clone();
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap(px(space(1.0)))
                .child(sidebar_button("Clock in/out", t, {
                    let this3 = this2.clone();
                    move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        this3.update(cx, |ws, cx| ws.exec_command(Cmd::ClockToggle, window, cx));
                    }
                }))
                .child(sidebar_button("Archive entry", t, {
                    let this3 = this.clone();
                    move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        this3.update(cx, |ws, cx| ws.do_archive(cx));
                    }
                }))
                .child(sidebar_button("Refile entry", t, {
                    let this3 = this.clone();
                    move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        this3.update(cx, |ws, cx| ws.do_refile_start(window, cx));
                    }
                })),
        );

        col.into_any_element()
    }

    /// Persistent panel header: (main text, quiet meta segments).
    /// Span views show the date range as the main text with the
    /// ISO week and any `f`/`b` shift as meta segments
    /// (`December 28, 2026 - January 3, 2027`, `W53`, `+7d`);
    /// other views show their first section title.
    fn agenda_header_segments(&self, locale: &DateLocale) -> (String, Vec<String>) {
        let shift_days = self.agenda.date.to_days() - self.agenda.origin.to_days();
        if let Some(section) = self
            .agenda
            .sections
            .iter()
            .find(|s| s.span.is_some() && s.grouped_by_day)
        {
            let (start, days) = section.span.unwrap_or((self.agenda.date, 1));
            let end = start.add_days(days.saturating_sub(1) as i64);
            let main = if days <= 1 {
                locale.long_date(start)
            } else {
                format!("{} - {}", locale.long_date(start), locale.long_date(end))
            };
            let mut meta: Vec<String> = Vec::new();
            if days > 1 {
                meta.push(format!("W{}", iso_week_number(start)));
            }
            if shift_days != 0 {
                meta.push(format!("{shift_days:+}d"));
            }
            if matches!(
                self.agenda.spec_key,
                AgendaSpecKey::Builtin(AgendaTab::Combined)
            ) {
                meta.push("+ TODOs".to_string());
            }
            return (main, meta);
        }
        let main = self
            .agenda
            .sections
            .iter()
            .filter_map(|s| s.title.clone())
            .next()
            .unwrap_or_else(|| match &self.agenda.spec_key {
                AgendaSpecKey::Builtin(AgendaTab::Agenda) => "Agenda".to_string(),
                AgendaSpecKey::Builtin(AgendaTab::Todos) => "All TODOs".to_string(),
                AgendaSpecKey::Builtin(AgendaTab::Combined) => "Agenda + TODOs".to_string(),
                AgendaSpecKey::Custom(k) => k.clone(),
                AgendaSpecKey::Tags { raw, .. } => format!("Headlines matching {raw}"),
                AgendaSpecKey::Search { raw, .. } => format!("Search: {raw}"),
                AgendaSpecKey::TodoSelect { keyword } => {
                    format!("TODOs of type: {keyword}")
                }
                AgendaSpecKey::Stuck { .. } => "Stuck projects".to_string(),
            });
        (main, Vec::new())
    }

    fn render_agenda(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let locale = DateLocale::from_id(&self.service.locale_id());
        let this = cx.entity();
        // Persistent header naming the current view (range and
        // shift for span views, the section title otherwise);
        // view switching lives in the dispatcher (modeline
        // right-click / `M-x org-agenda`), not in tab buttons.
        let mut tabs = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(space(1.0)))
            .px(px(space(2.0)))
            .py(px(space(1.5)));
        // Title voice matches the day rows below (same inherited
        // size, semibold ink); week/shift meta stays quiet faint.
        let (header_main, header_meta) = self.agenda_header_segments(&locale);
        tabs = tabs.child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(space(2.0)))
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .child(
                    div()
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink)
                        .child(header_main),
                ),
        );
        for meta in header_meta {
            tabs = tabs.child(
                div()
                    .flex_none()
                    .text_size(px(12.0))
                    .text_color(t.faint)
                    .child(meta),
            );
        }
        tabs = tabs.child(div().flex_1());
        if self.agenda.follow {
            tabs = tabs.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.accent)
                    .child("Follow"),
            );
        }
        if let Some(arg) = self.prefix_arg.as_ref().map(|p| match p {
            PrefixArg::Universal(n) => format!("C-u ×{n}"),
            PrefixArg::Numeric(n) => format!("arg {n}"),
        }) {
            tabs = tabs.child(div().text_size(px(12.0)).text_color(t.accent).child(arg));
        }
        if let Some(raw) = &self.agenda.filter_raw {
            let raw = raw.clone();
            let this2 = cx.entity();
            tabs = tabs.child(
                div()
                    .px(px(space(2.0)))
                    .py(px(2.0))
                    .rounded_sm()
                    .bg(t.selection)
                    .text_size(px(13.0))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.agenda.matcher = None;
                                ws.agenda.filter_raw = None;
                                ws.agenda.ensure_frames = 2;
                                ws.refresh_agenda_hits();
                                cx.notify();
                            });
                        },
                    )
                    .child(format!("Filter {raw} ×")),
            );
        }
        if let Some(cat) = &self.agenda.category_filter {
            let cat = cat.clone();
            let this2 = cx.entity();
            tabs = tabs.child(
                div()
                    .px(px(space(2.0)))
                    .py(px(2.0))
                    .rounded_sm()
                    .bg(t.selection)
                    .text_size(px(13.0))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.agenda.category_filter = None;
                                ws.agenda.ensure_frames = 2;
                                ws.refresh_agenda_hits();
                                cx.notify();
                            });
                        },
                    )
                    .child(format!("Category {cat} ×")),
            );
        }

        let mut list = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .id("agenda-list")
            .track_scroll(&self.agenda_scroll)
            .overflow_y_scroll()
            .on_mouse_move({
                let this_p = this.clone();
                move |_ev: &MouseMoveEvent, _w: &mut Window, cx: &mut App| {
                    this_p.update(cx, |ws, cx| ws.poke_sb(SbKind::Agenda, cx));
                }
            })
            .px(px(space(2.0)))
            .pb(px(space(3.0)));
        let mut sel_idx = 0usize;
        let mut child_ix = 0usize;
        let mut scroll_target: Option<usize> = None;
        let today = self.service.today();
        // Clock elapsed is measured against the wall clock at
        // render time, never a cached tick value (the poll tick
        // repaints while a clock runs, so it counts up live).
        let clock_now = now_minutes(&self.service.now());

        // One entry row (columns: category | time | label | todo |
        // priority | title | tags | date-chip on the selected row).
        // The two-argument form anchors the ensure-visible scroll
        // on an earlier child (the day header above the day's
        // first row), so moving up to that row keeps its header on
        // screen instead of aligning the row to the very top.
        macro_rules! entry_row {
            ($hit:expr) => {
                entry_row!(@inner $hit, None)
            };
            ($hit:expr, $anchor:expr) => {
                entry_row!(@inner $hit, Some($anchor))
            };
            (@inner $hit:expr, $scroll_anchor:expr) => {{
                let hit: &AgendaHit = $hit;
                let selected = sel_idx == self.agenda.selected;
                let this2 = this.clone();
                let row_idx = sel_idx;
                if selected && scroll_target.is_none() {
                    let anchor: Option<usize> = $scroll_anchor;
                    scroll_target = Some(anchor.unwrap_or(child_ix));
                }
                child_ix += 1;
                let marked = self.agenda.marks.contains(&AgendaMark::from(hit));
                let hit_c = hit.clone();
                sel_idx += 1;
                let label_color = match hit.kind {
                    AgendaKind::Deadline => t.error,
                    AgendaKind::Scheduled => t.accent,
                    _ => t.muted,
                };
                let row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(space(2.0)))
                    .px(px(space(2.0)))
                    .py(px(3.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if selected { t.selection } else { t.bg })
                    .child(div().w(px(10.0)).flex_none().text_size(px(12.0)).text_color(t.accent).child(if marked { ">" } else { "" }))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.agenda.focused = true;
                                ws.agenda.selected = row_idx;
                                ws.agenda.pending = None;
                                ws.clear_which_state();
                                if ev.click_count >= 2 {
                                    ws.agenda_open_selected(true, window, cx);
                                } else {
                                    cx.notify();
                                }
                            });
                        },
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        {
                            let this3 = this.clone();
                            move |ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                            let hit_c2 = hit_c.clone();
                            let pos = ev.position;
                            this3.update(cx, |ws, cx| {
                                ws.agenda.focused = true;
                                ws.agenda.selected = row_idx;
                                ws.open_agenda_context_menu(pos, hit_c2, cx);
                                cx.notify();
                            });
                            }
                        },
                    )
                    .child(
                        div()
                            .w(px(84.0))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .text_size(px(12.0))
                            .text_color(if hit.is_done { t.faint } else { t.muted })
                            .child(
                                div()
                                    .truncate()
                                    .child(format!("{}:", hit.category)),
                            ),
                    )
                    .child(
                        div()
                            .w(px(76.0))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .text_size(px(12.0))
                            .text_color(t.muted)
                            .child(hit.time_label.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .w(px(84.0))
                            .flex_none()
                            .text_size(px(12.0))
                            .text_color(label_color)
                            .child(hit.label.clone()),
                    );
                let row = if let Some(kw) = &hit.todo {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(px(12.0))
                            .text_color(if hit.is_done { t.todo_done } else { t.accent })
                            .child(kw.clone()),
                    )
                } else {
                    row
                };
                let row = if let Some(p) = &hit.priority_cookie {
                    row.child(
                        div()
                            .flex_none()
                            .px(px(3.0))
                            .rounded_sm()
                            .text_size(px(11.0))
                            .bg(t.accent)
                            .text_color(t.accent_contrast)
                            .child(p.clone()),
                    )
                } else {
                    row
                };
                let mut row = row.child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(if hit.is_done { t.faint } else { t.ink })
                        .child(hit.title.clone()),
                );
                if !hit.tags.is_empty() {
                    row = row.child(
                        div()
                            .flex_none()
                            .text_size(px(12.0))
                            .text_color(t.muted)
                            .child(format!(
                                ":{}:",
                                hit.tags
                                    .iter()
                                    .map(|tg| tg.trim_start_matches('@'))
                                    .collect::<Vec<_>>()
                                    .join("::")
                            )),
                    );
                }
                if let Some(eff) = &hit.effort {
                    row = row.child(
                        div()
                            .flex_none()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded_sm()
                            .text_size(px(11.0))
                            .bg(t.chip_bg)
                            .text_color(t.muted)
                            .child(format!("{eff}")),
                    );
                }
                // Running clock: accent clock face and elapsed
                // time, so a clocked row reads at a glance.
                if let Some(started) = hit.clock_started_minutes {
                    let elapsed = format_clock_elapsed(clock_now - started);
                    row = row.child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(space(1.0)))
                            .text_size(px(12.0))
                            .text_color(t.accent)
                            .child(clock_icon(t.accent))
                            .child(
                                div()
                                    .font_family(crate::theme::MONO_FONT)
                                    .child(elapsed),
                            ),
                    );
                }
                row
            }};
        }

        for (si, section) in self.agenda.sections.clone().into_iter().enumerate() {
            if si > 0 {
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(space(2.0)))
                        .px(px(space(2.0)))
                        .py(px(space(2.0)))
                        .child(div().flex_1().h(px(1.0)).bg(t.border))
                        .child(div().text_color(t.faint).child("\u{2550}".repeat(24)))
                        .child(div().flex_1().h(px(1.0)).bg(t.border)),
                );
                child_ix += 1;
            }
            if let Some(title) = &section.title {
                list = list.child(
                    div()
                        .px(px(space(2.0)))
                        .pt(px(space(2.0)))
                        .pb(px(space(1.0)))
                        .text_size(px(12.0))
                        .text_color(t.muted)
                        .child(title.clone()),
                );
                child_ix += 1;
            }
            if section.grouped_by_day {
                let (span_start, span_days) = section.span.unwrap_or((self.agenda.date, 1));
                let wk = iso_week_number(span_start);
                for off in 0..span_days {
                    let day = span_start.add_days(off as i64);
                    let header_ix = child_ix;
                    list = list.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .gap(px(space(3.0)))
                            .px(px(space(2.0)))
                            .pt(px(space(2.0)))
                            .child(
                                div()
                                    .w(px(112.0))
                                    .flex_none()
                                    .truncate()
                                    .text_color(t.ink)
                                    .child(day.weekday().long().to_string()),
                            )
                            .child(div().text_color(t.muted).child(locale.long_date(day)))
                            .child(if off == 0 {
                                div().text_color(t.faint).child(format!("W{wk}"))
                            } else {
                                div()
                            })
                            .child(div().text_color(t.faint).child(if day == today {
                                "(today)"
                            } else if day.to_days() == today.to_days() - 1 {
                                "(yesterday)"
                            } else if day.to_days() == today.to_days() + 1 {
                                "(tomorrow)"
                            } else {
                                ""
                            })),
                    );
                    child_ix += 1;
                    let day_hits: Vec<AgendaHit> = section
                        .hits
                        .iter()
                        .filter(|h| h.date == day)
                        .cloned()
                        .collect();
                    for (hi, hit) in day_hits.iter().enumerate() {
                        // The day's first row anchors ensure-visible
                        // scrolling on the day header, so moving up
                        // to it keeps "Monday, December 21" visible.
                        if hi == 0 {
                            list = list.child(entry_row!(hit, header_ix));
                        } else {
                            list = list.child(entry_row!(hit));
                        }
                    }
                }
            } else {
                // Flat sections keep their global order.
                for hit in section.hits.clone() {
                    list = list.child(entry_row!(&hit));
                }
            }
        }
        if sel_idx == 0 {
            list = list.child(
                div()
                    .p(px(space(3.0)))
                    .text_color(t.muted)
                    .child("Nothing here"),
            );
        }

        // Keep the selected row scrolled into view after a
        // programmatic selection change — but only then (re-asserting
        // on every render would fight mouse-wheel scrolling). The
        // target child index was recorded while building the list
        // above, so no second walk over the hit lists is needed.
        if self.agenda.ensure_frames > 0 {
            self.agenda.ensure_frames -= 1;
            if let Some(ix) = scroll_target {
                self.agenda_scroll.scroll_to_item(ix);
            }
        }

        let list_wrap = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .relative()
            .child(list);
        let list_wrap = self.wrap_scroll(SbKind::Agenda, list_wrap, cx);

        let this_focus = this.clone();
        div()
            .flex()
            .flex_col()
            .h(px(self.agenda.height))
            .bg(t.panel_bg)
            .border_t_1()
            .border_color(t.border)
            .on_mouse_down(
                MouseButton::Left,
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this_focus.update(cx, |ws, cx| {
                        ws.agenda.focused = true;
                        cx.notify();
                    });
                },
            )
            .child({
                // Splitter strip INSIDE the panel (like the Sidebar
                // strip): faint pill at rest, accent pill on hover;
                // click closes, drag resizes.
                let this_strip = this.clone();
                div()
                    .h(px(12.0))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .cursor_ns_resize()
                    .group("agenda-strip")
                    .hover(|s| s.bg(t.selection))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this_strip.update(cx, |ws, cx| {
                                ws.drag = Some(DragKind::Agenda);
                                ws.drag_start = Some(ev.position);
                                ws.drag_moved = false;
                                cx.notify();
                            });
                        },
                    )
                    .child(
                        div()
                            .w(px(28.0))
                            .h(px(2.0))
                            .rounded_full()
                            .bg(t.faint)
                            .group_hover("agenda-strip", |s| s.bg(t.accent).w(px(48.0)).h(px(4.0))),
                    )
            })
            .child(tabs)
            .child(list_wrap)
            .into_any_element()
    }

    /// Small status messages ("Saved", config paths, errors) as a
    /// quiet centered pill floating above the modeline, so the bar
    /// itself stays layout-stable (agenda counters are centered).
    /// Echo area (below the modeline): transient messages, the
    /// pending key sequence, and I-search status. Priority:
    /// I-search > pending prefix > status message.
    fn render_echo_area(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        // The minibuffer IS the expanded echo area: when it is open
        // it replaces this one-line zone below the modeline.
        if self.minibuffer.read(cx).is_open() {
            return div().into_any_element();
        }
        let t = self.theme;
        let this = cx.entity();
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(space(2.0)))
            .h(px(26.0))
            .px(px(space(3.0)))
            .bg(t.sidebar_bg)
            .rounded_b(px(crate::minibuffer::corner_radius(cx)))
            .border_t_1()
            .border_color(t.border)
            .text_size(px(12.0));
        if self.agenda.search_active {
            let dir = if self.agenda.search_backward {
                "I-search backward"
            } else {
                "I-search forward"
            };
            let query = if self.agenda.search_query.is_empty() {
                self.agenda.search_last.clone()
            } else {
                self.agenda.search_query.clone()
            };
            row = row
                .child(div().text_color(t.faint).child(format!(
                    "{}/{}",
                    self.agenda.search_index, self.agenda.search_total
                )))
                .child(div().text_color(t.muted).child(format!("{dir}:")))
                .child(div().text_color(t.accent).child(query));
            if self.agenda.search_failed {
                row = row.child(div().text_color(t.error).child("(failed)"));
            }
        } else if self.search_active {
            let dir = if self.search_backward {
                "I-search backward"
            } else {
                "I-search forward"
            };
            let query = if self.search_query.is_empty() {
                self.last_search.clone()
            } else {
                self.search_query.clone()
            };
            row = row
                .child(
                    div()
                        .text_color(t.faint)
                        .child(format!("{}/{}", self.search_index, self.search_total)),
                )
                .child(div().text_color(t.muted).child(format!("{dir}:")))
                .child(div().text_color(t.accent).child(query));
            if self.search_failed {
                row = row.child(div().text_color(t.error).child("(failed)"));
            }
        } else if self.keymap.pending_len() > 0 {
            let profile = self.keymap.profile();
            let mut seq = self
                .keymap
                .pending_chords()
                .iter()
                .map(|c| chord_display_for(c, profile))
                .collect::<Vec<_>>()
                .join(" ");
            if self.which_wait {
                seq.push_str(" C-h");
            }
            row = row
                .child(div().text_color(t.accent).child(seq))
                .child(div().text_color(t.faint).child("…"));
        } else if let Some(msg) = &self.status {
            row = row.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_color(if self.status_error { t.error } else { t.muted })
                    .child(msg.clone()),
            );
            if let Some(chip) = &self.status_chip {
                row = row.child(
                    div()
                        .flex_none()
                        .px(px(space(1.5)))
                        .py(px(1.0))
                        .rounded_sm()
                        .bg(t.chip_bg)
                        .text_color(t.ink)
                        .child(chip.clone()),
                );
            }
            row = row.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(space(1.0)))
                    .child(
                        div()
                            .px(px(space(1.0)))
                            .cursor_pointer()
                            .text_color(t.faint)
                            .hover(|s| s.text_color(t.ink))
                            .id("echo-dismiss")
                            .tooltip(tip("Dismiss", t))
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                    this.update(cx, |ws, cx| {
                                        ws.status_gen += 1;
                                        ws.status = None;
                                        ws.status_chip = None;
                                        ws.status_error = false;
                                        ws.status_since = None;
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                },
                            )
                            .child("×"),
                    ),
            );
            return row.into_any_element();
        }
        // Right-aligned faint indicators (mark / repeat mode).
        let mut right = div()
            .flex()
            .flex_row()
            .gap(px(space(2.0)))
            .text_size(px(11.0));
        let ed = self.focused_editor();
        if ed.read(cx).mark_active() {
            right = right.child(div().text_color(t.faint).child("Mark"));
        }
        if self.repeat_mode {
            right = right.child(div().text_color(t.faint).child("Repeat"));
        }
        row.child(div().flex_1()).child(right).into_any_element()
    }

    /// which-key popup: after a short idle delay while a key prefix
    /// is pending, list the completions above the echo area.
    /// C-h explanation panel for the external-change confirmation
    /// (Emacs save-buffer conflict help text), which-key style.
    fn render_confirm_help(&self) -> gpui::AnyElement {
        if !self.confirm_help
            || !matches!(self.pending_confirm, Some(ConfirmKind::SaveAnyway { .. }))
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

    /// Floating agenda dispatcher popup: one row per view (built-in
    /// and custom), single-key dispatch via
    /// `handle_agenda_dispatcher_key`, click/hover via mouse.
    /// Clicking outside the panel dismisses it.
    fn render_agenda_dispatcher(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if !self.agenda_dispatcher_open {
            return div().into_any_element();
        }
        let t = self.theme;
        let entries = self.agenda_dispatcher_entries();
        let selected = self
            .agenda_dispatcher_selected
            .min(entries.len().saturating_sub(1));
        let this = cx.entity();
        let mut panel = div()
            .flex()
            .flex_col()
            .min_w(px(300.0))
            .max_w(px(460.0))
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .p(px(space(2.0)))
            .on_mouse_down(
                MouseButton::Left,
                |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                    cx.stop_propagation();
                },
            );
        panel = panel.child(
            div()
                .text_size(px(12.0))
                .text_color(t.muted)
                .px(px(space(2.0)))
                .pb(px(space(1.0)))
                .child(if self.pending_agenda_append {
                    "Append agenda view — press a key:"
                } else {
                    "Agenda dispatcher — press a key:"
                }),
        );
        for (idx, (key, title, ann)) in entries.into_iter().enumerate() {
            let ent_click = this.clone();
            let ent_hover = this.clone();
            let key_click = key.clone();
            let mut row = div()
                .id(format!("agenda-dispatch-{idx}"))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(space(3.0)))
                .px(px(space(2.0)))
                .py(px(2.0))
                .rounded_sm()
                .cursor_pointer()
                .on_mouse_move(
                    move |_ev: &MouseMoveEvent, _window: &mut Window, cx: &mut App| {
                        ent_hover.update(cx, |ws, cx| {
                            if ws.agenda_dispatcher_selected != idx {
                                ws.agenda_dispatcher_selected = idx;
                                cx.notify();
                            }
                        });
                    },
                )
                .on_mouse_down(
                    MouseButton::Left,
                    move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        ent_click.update(cx, |ws, cx| {
                            ws.agenda_dispatcher_choose(&key_click, window, cx);
                        });
                        cx.stop_propagation();
                    },
                )
                .child(
                    div()
                        .w(px(28.0))
                        .flex_none()
                        .text_size(px(13.0))
                        .text_color(t.accent)
                        .child(key),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.0))
                        .text_color(t.ink)
                        .child(title),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.0))
                        .text_color(t.faint)
                        .child(ann),
                );
            if idx == selected {
                row = row.bg(t.selection);
            }
            panel = panel.child(row);
        }
        let ent_wrap = this.clone();
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                move |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                    ent_wrap.update(cx, |ws, cx| {
                        ws.agenda_dispatcher_open = false;
                        cx.notify();
                    });
                    cx.stop_propagation();
                },
            )
            .child(panel)
            .into_any_element()
    }

    fn render_which_key(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.minibuffer.read(cx).is_open() {
            return div().into_any_element();
        }
        let t = self.theme;
        // Agenda pending prefixes (`v`, `B`) are not global-trie
        // prefixes; render their tables here with the same delay.
        if self.agenda.pending.is_some() && self.keymap.pending_len() == 0 {
            let Some(since) = self.which_since else {
                return div().into_any_element();
            };
            if since.elapsed() < Duration::from_millis(650) {
                return div().into_any_element();
            }
            let (title, rows): (&str, Vec<(&str, &str)>) = match self.agenda.pending {
                Some(AgendaPending::ViewDispatch) => (
                    "View",
                    vec![
                        ("d", "org-agenda-day-view"),
                        ("w", "org-agenda-week-view"),
                        ("t", "org-agenda-fortnight-view"),
                        ("m", "org-agenda-month-view"),
                        ("y", "org-agenda-year-view"),
                        ("SPC", "org-agenda-reset-view"),
                        ("q", "abort"),
                    ],
                ),
                Some(AgendaPending::BulkAction) => (
                    "Bulk action",
                    vec![
                        ("t", "org-agenda-bulk-todo"),
                        ("$", "org-agenda-bulk-archive"),
                        ("r", "org-agenda-bulk-refile"),
                        ("s", "org-agenda-bulk-schedule"),
                        ("d", "org-agenda-bulk-deadline"),
                        ("q", "abort"),
                    ],
                ),
                None => return div().into_any_element(),
            };
            let mut panel = div()
                .absolute()
                .bottom(px(64.0))
                .left(px(12.0))
                .flex()
                .flex_col()
                .min_w(px(240.0))
                .max_w(px(420.0))
                .bg(t.panel_bg)
                .border_1()
                .border_color(t.border)
                .rounded_md()
                .p(px(space(2.0)));
            panel = panel.child(
                div()
                    .text_size(px(12.0))
                    .text_color(t.muted)
                    .px(px(space(2.0)))
                    .pb(px(space(1.0)))
                    .child(title.to_string()),
            );
            for (key, label) in rows {
                panel = panel.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(space(3.0)))
                        .px(px(space(2.0)))
                        .py(px(2.0))
                        .child(
                            div()
                                .w(px(44.0))
                                .flex_none()
                                .text_size(px(12.0))
                                .text_color(t.accent)
                                .child(key.to_string()),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.ink)
                                .child(label.to_string()),
                        ),
                );
            }
            return panel.into_any_element();
        }
        if self.keymap.pending_len() == 0 {
            return div().into_any_element();
        }
        let Some(since) = self.which_since else {
            return div().into_any_element();
        };
        if since.elapsed() < Duration::from_millis(650) {
            return div().into_any_element();
        }
        let prefix = self.keymap.pending_chords();
        let profile = self.keymap.profile();
        // Trie bindings plus the contextual C-c sequences the
        // current caret context offers.
        let mut comps = self.keymap.completions(&prefix);
        comps.extend(self.contextual_completions(&prefix, cx));
        comps.sort_by_key(|(seq, _)| {
            seq.iter()
                .map(|c| chord_display_for(c, profile))
                .collect::<Vec<_>>()
                .join(" ")
        });
        if comps.is_empty() {
            return div().into_any_element();
        }
        // One row per distinct next chord: the key, plus the name
        // of the command it runs (for contextual sequences, the
        // command resolved for this caret context). Deeper
        // sequences show "+prefix" like Emacs which-key.
        let mut rows: Vec<(String, String)> = Vec::new();
        for (seq, cmd) in &comps {
            let next = &seq[prefix.len()];
            let key = chord_display_for(next, profile);
            if rows.iter().any(|(k, _)| *k == key) {
                continue;
            }
            let label = if seq.len() > prefix.len() + 1 {
                "+prefix".to_string()
            } else {
                crate::keymap::cmd_info(*cmd).0.to_string()
            };
            rows.push((key, label));
        }
        let total = rows.len();
        const PAGE_SIZE: usize = 12;
        let pages = total.div_ceil(PAGE_SIZE).max(1);
        let page = self.which_page.min(pages - 1);
        let page_rows: Vec<(String, String)> = rows
            .into_iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .collect();
        let seq_disp = prefix
            .iter()
            .map(|c| chord_display_for(c, profile))
            .collect::<Vec<_>>()
            .join(" ");
        let mut panel = div()
            .absolute()
            .bottom(px(64.0))
            .left(px(12.0))
            .flex()
            .flex_col()
            .min_w(px(240.0))
            .max_w(px(420.0))
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .p(px(space(2.0)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(space(2.0)))
                    .text_size(px(12.0))
                    .pb(px(space(1.0)))
                    .child(div().text_color(t.accent).child(format!("{seq_disp} …")))
                    .child(if pages > 1 {
                        div()
                            .text_color(t.muted)
                            .child(format!("({}/{})", page + 1, pages))
                    } else {
                        div()
                    }),
            );
        for (key, label) in page_rows {
            panel = panel.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(space(3.0)))
                    .text_size(px(12.0))
                    .py(px(1.0))
                    .child(div().w(px(64.0)).flex_none().text_color(t.muted).child(key))
                    .child(div().text_color(t.ink).child(label)),
            );
        }
        if pages > 1 {
            panel = panel.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(space(2.0)))
                    .text_size(px(11.0))
                    .text_color(t.faint)
                    .pt(px(space(1.0)))
                    .child(div().child(if page + 1 < pages {
                        "C-h n next page".to_string()
                    } else {
                        "C-h p prev page".to_string()
                    }))
                    .child(div().child(format!("· {} total", total))),
            );
        }
        panel.into_any_element()
    }

    fn render_modeline(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let ed = self.focused_editor();
        let (name, dirty, line, col) = {
            let b = &ed.read(cx).buffer;
            let (l, c) = b.line_col();
            (b.display_name(), b.is_dirty(), l, c)
        };
        let this = cx.entity();
        let btn = |label: String,
                   tip_text: &str,
                   enabled: bool,
                   this: Entity<WorkspaceView>,
                   f: fn(&mut WorkspaceView, &mut Window, &mut Context<Self>)| {
            div()
                .px(px(space(2.0)))
                .py(px(2.0))
                .rounded_sm()
                .text_size(px(12.0))
                .cursor_pointer()
                .id(label.clone())
                .tooltip(tip(tip_text, t))
                .text_color(if enabled { t.ink } else { t.faint })
                .hover(|s| s.bg(t.chip_bg))
                .on_mouse_down(
                    MouseButton::Left,
                    move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                        this.update(cx, |ws, cx| f(ws, window, cx));
                    },
                )
                .child(label)
        };
        let mut bar = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(30.0))
            .bg(t.sidebar_bg)
            .border_t_1()
            .border_color(t.border)
            .px(px(space(2.0)))
            .gap(px(space(1.0)))
            .text_size(px(12.0));
        // Agenda button first in the bar (label only; the today /
        // overdue counters are centered text further right).
        // Left-click shows/hides the panel as it was left;
        // right-click opens the dispatcher.
        {
            let this_agenda = this.clone();
            let this_dispatch = this.clone();
            bar = bar.child(
                div()
                    .px(px(space(2.0)))
                    .py(px(2.0))
                    .rounded_sm()
                    .cursor_pointer()
                    // The id is load-bearing: without it GPUI never
                    // notifies on hover transitions, so the hover
                    // style only shows up at the next unrelated
                    // repaint (looks like there is no hover at all).
                    .id("agenda-btn")
                    // At rest with the panel closed the button has
                    // the bar background, exactly like Capture;
                    // the selection tint only marks the open panel.
                    .bg(if self.agenda.open {
                        t.selection
                    } else {
                        t.sidebar_bg
                    })
                    .hover(|s| s.bg(t.selection))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this_agenda.update(cx, |ws, cx| {
                                if ws.agenda.open {
                                    ws.agenda.open = false;
                                    ws.agenda.focused = false;
                                    ws.close_agenda_menu();
                                    ws.focus_editor_view(window, cx);
                                } else {
                                    ws.agenda_show(cx);
                                }
                                cx.notify();
                            });
                        },
                    )
                    .on_mouse_down(MouseButton::Right, {
                        let this3 = this_dispatch;
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this3.update(cx, |ws, cx| {
                                ws.open_agenda_dispatcher(false, window, cx);
                                cx.notify();
                            });
                        }
                    })
                    .tooltip(tip(
                        "Agenda — left-click: show/hide panel; right-click: choose view",
                        t,
                    ))
                    .child("Agenda"),
            );
        }
        bar = bar.child(btn(
            "Capture".into(),
            "Capture",
            true,
            this.clone(),
            |ws, window, cx| {
                ws.open_capture_picker(window, cx);
            },
        ));
        // Focused file (icon like the Files tree, muted extension)
        // with the dirty dot, then caret position.
        {
            let (stem, ext) = split_name_ext(&name);
            bar = bar
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(space(1.0)))
                        .ml(px(space(2.0)))
                        .min_w(px(0.0))
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .child(document_icon(t)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .min_w(px(0.0))
                                .truncate()
                                .child(div().truncate().child(stem))
                                .child(div().flex_none().text_color(t.faint).child(ext)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(10.0))
                                .text_color(t.faint)
                                .child(if dirty { "●" } else { "" }),
                        ),
                )
                .child(
                    div()
                        .text_color(t.muted)
                        .child(format!("Ln {line}, Col {col}")),
                );
            // Running clock chip immediately after the caret
            // position: clock icon with the oldest running clock's
            // truncated title and elapsed time (against the wall
            // clock now; the poll tick repaints while a clock
            // runs), with every running clock in the tooltip.
            // Indexed CLOCK lines, so it survives reload and shows
            // clocks from files that are not open.
            if !self.running_clocks.is_empty() {
                let now_min = now_minutes(&self.service.now());
                let first = &self.running_clocks[0];
                let elapsed = format_clock_elapsed(now_min - first.started_minutes);
                let mut title: String = first.title.chars().take(27).collect();
                if first.title.chars().count() > 27 {
                    title.push('…');
                }
                let mut tip_lines = vec!["Running clock".to_string()];
                for c in &self.running_clocks {
                    tip_lines.push(format!(
                        "{} — {}",
                        c.title,
                        format_clock_elapsed(now_min - c.started_minutes)
                    ));
                }
                let tip_text = tip_lines.join("\n");
                let extra = self.running_clocks.len().saturating_sub(1);
                bar = bar.child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(space(1.0)))
                        .ml(px(space(2.0)))
                        .px(px(space(2.0)))
                        .py(px(2.0))
                        .rounded_sm()
                        .bg(t.chip_bg)
                        .id("running-clock-chip")
                        .tooltip(tip(&tip_text, t))
                        .child(clock_icon(t.accent))
                        .child(
                            div()
                                .max_w(px(180.0))
                                .truncate()
                                .text_color(t.ink)
                                .child(title),
                        )
                        .child(
                            div()
                                .font_family(crate::theme::MONO_FONT)
                                .text_color(t.accent)
                                .child(elapsed),
                        )
                        .child(if extra > 0 {
                            div().text_color(t.muted).child(format!("+{extra}"))
                        } else {
                            div()
                        }),
                );
            }
        }
        bar = bar.child(div().flex_1());
        // Agenda counters, centered as plain text (the Agenda
        // button itself is first in the bar now).
        bar = bar.child(div().flex_none().text_color(t.muted).child(format!(
            "{} today \u{00b7} {} overdue",
            self.today_count, self.overdue_count
        )));
        bar = bar.child(div().flex_1());
        // Spell button: check glyph + mono language codes of the
        // focused buffer. Left-click toggles (or opens the language
        // chooser when no dictionary is available); right-click
        // opens its menu. Quiet in all states — unavailable is not
        // an error and gets no red, no slash, no exclamation.
        let spell_st = self.ensure_spell_state(&ed, cx);
        let spell_errors = if spell_st.enabled {
            ed.read(cx).spell_error_count()
        } else {
            0
        };
        let spell_available = spell_st.available();
        let spell_on = spell_st.enabled && spell_available;
        let display_langs: Vec<LanguageId> = if spell_available {
            spell_st.resolved.active.clone()
        } else {
            spell_st.resolved.requested.clone()
        };
        let mut langs_label = display_langs
            .iter()
            .take(2)
            .map(|l| l.as_str().to_string())
            .collect::<Vec<_>>()
            .join(" · ");
        let spell_extra = display_langs.len().saturating_sub(2);
        if spell_extra > 0 {
            langs_label.push_str(&format!(" · +{spell_extra}"));
        }
        let spell_tip = if !spell_available {
            let mut lines = vec!["Spell checking unavailable".to_string()];
            if spell_st.resolved.requested.is_empty()
                && spell_st.resolved.missing.is_empty()
                && spell_st.resolved.ambiguous.is_empty()
            {
                lines.push("No dictionaries configured.".to_string());
            }
            for m in &spell_st.resolved.missing {
                lines.push(format!("{m} — no dictionary found"));
            }
            for a in &spell_st.resolved.ambiguous {
                lines.push(format!("{a} — multiple dictionaries, pick one above"));
            }
            lines.push("Right-click to configure.".to_string());
            lines.join("\n")
        } else {
            let mut lines = vec![if spell_st.enabled {
                "Spellcheck on".to_string()
            } else {
                "Spellcheck off".to_string()
            }];
            let requested = if spell_st.resolved.requested.is_empty() {
                "none configured".to_string()
            } else {
                spell_st
                    .resolved
                    .requested
                    .iter()
                    .map(|l| l.as_str().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            lines.push(format!(
                "Languages: {requested} · {}",
                spell_st.resolved.source.label()
            ));
            for m in &spell_st.resolved.missing {
                lines.push(format!("{m} — no dictionary found"));
            }
            for a in &spell_st.resolved.ambiguous {
                lines.push(format!("{a} — multiple dictionaries, pick one above"));
            }
            if spell_errors == 1 {
                lines.push("1 misspelling".to_string());
            } else if spell_errors > 1 {
                lines.push(format!("{spell_errors} misspellings"));
            }
            lines.push(if spell_st.enabled {
                "Left-click to turn off · right-click for options".to_string()
            } else {
                "Left-click to turn on · right-click for options".to_string()
            });
            lines.join("\n")
        };
        let spell_color = if spell_on { t.muted } else { t.faint };
        let this_spell = this.clone();
        let this_spell_r = this.clone();
        let spell_btn = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(space(2.0)))
            .px(px(space(2.0)))
            .py(px(2.0))
            .rounded_sm()
            .cursor_pointer()
            .id("spell-btn")
            .tooltip(tip(&spell_tip, t))
            .hover(|s| s.bg(t.chip_bg))
            .on_mouse_down(
                MouseButton::Left,
                move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                    this_spell.update(cx, |ws, cx| ws.toggle_spellcheck(window, cx));
                    cx.stop_propagation();
                },
            )
            .on_mouse_down(
                MouseButton::Right,
                move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                    let pos = ev.position;
                    let bounds = window.bounds();
                    this_spell_r.update(cx, |ws, cx| ws.open_modeline_spell_menu(pos, bounds, cx));
                    cx.stop_propagation();
                },
            )
            .child(spell_icon(spell_color))
            .child(if spell_available {
                div()
                    .font_family(crate::theme::MONO_FONT)
                    .text_color(spell_color)
                    .child(langs_label)
            } else {
                div().text_color(spell_color).child("Spell")
            })
            .child(if spell_on && spell_errors > 0 {
                div().text_color(t.error).child(format!("· {spell_errors}"))
            } else {
                div()
            });
        bar = bar
            .child(div())
            // Org/|live| ↔ Org/|raw|: file type + source toggle in one.
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .cursor_pointer()
                    .id("org-mode-toggle")
                    .tooltip(tip(
                        if self.source_mode {
                            "Raw source — click for live preview (</>)"
                        } else {
                            "Live preview — click for raw source (</>)"
                        },
                        t,
                    ))
                    .on_mouse_down(MouseButton::Left, {
                        let this_mode = this.clone();
                        move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this_mode.update(cx, |ws, cx| ws.toggle_source_mode(cx));
                        }
                    })
                    .child(div().text_color(t.muted).child("Org/"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .rounded_sm()
                            // Id so hover transitions notify (and
                            // repaint) immediately; without it the
                            // hover lagged until the next repaint,
                            // e.g. the tooltip timer.
                            .id("org-mode-pill")
                            .bg(if self.source_mode {
                                t.selection
                            } else {
                                t.sidebar_bg
                            })
                            .hover(|s| s.bg(t.chip_bg))
                            .child(div().w(px(1.0)).h(px(10.0)).bg(t.faint))
                            .child(
                                div()
                                    .px(px(3.0))
                                    .text_color(if self.source_mode { t.ink } else { t.accent })
                                    .child(if self.source_mode { "raw" } else { "live" }),
                            )
                            .child(div().w(px(1.0)).h(px(10.0)).bg(t.faint)),
                    ),
            )
            .child(spell_btn)
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(space(2.0)))
                    .py(px(2.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .id("line-numbers-btn")
                    .tooltip(tip("Toggle line numbers (global-line-number-mode)", t))
                    .bg(if self.line_numbers_global {
                        t.selection
                    } else {
                        t.sidebar_bg
                    })
                    .hover(|s| s.bg(t.chip_bg))
                    .on_mouse_down(MouseButton::Left, {
                        let this_ln = this.clone();
                        move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this_ln.update(cx, |ws, cx| {
                                ws.line_numbers_global = !ws.line_numbers_global;
                                ws.apply_line_numbers(cx);
                                cx.notify();
                            });
                        }
                    })
                    .child(line_numbers_icon(t, self.line_numbers_global)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(space(2.0)))
                    .py(px(2.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .id("settings-btn")
                    .tooltip(tip("Open settings (init.org)", t))
                    .hover(|s| s.bg(t.chip_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this.update(cx, |ws, cx| {
                                let init = ws.service.locations().init_file.clone();
                                ws.open_file_replace(&init, None, cx);
                                ws.focus_editor_view(window, cx);
                            });
                        },
                    )
                    .child(sliders_icon(t)),
            );
        bar.into_any_element()
    }

    fn render_panes(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.ensure_pane_editors(cx);
        self.sync_all_spell_states(cx);
        self.apply_line_numbers(cx);
        // Refreshed by prepaint below during this frame's paint.
        self.split_bounds.borrow_mut().clear();
        let tree = self.win_tree.clone();
        self.render_win_node(&tree, &[], cx)
    }

    fn render_win_node(
        &self,
        node: &WinNode,
        path: &[usize],
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let t = self.theme;
        match node {
            WinNode::Leaf { id, .. } => {
                let win_id = *id;
                let ed = self.pane_editor_for(win_id);
                let this = cx.entity();
                // Focused window gets a soft accent frame — only
                // when several windows are open (a lone window needs
                // no marker). The 2px border is always reserved so
                // focus switches don't shift content.
                let focused = win_id == self.focused_leaf() && self.leaves().len() > 1;
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .min_w(px(0.0))
                    .relative()
                    .border_2()
                    .border_color(if focused {
                        let mut c = t.accent;
                        c.a = 0.5;
                        c
                    } else {
                        gpui::Hsla::transparent_black()
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this.update(cx, |ws, cx| ws.focus_pane(win_id, window, cx));
                        },
                    )
                    .child(ed)
                    .into_any_element()
            }
            WinNode::Split {
                horizontal,
                children,
            } => {
                let mut container = if *horizontal {
                    div()
                        .flex()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                } else {
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                };
                // Container bounds (union of child bounds) for
                // divider-drag px→weight conversion.
                let bounds_cell = self.split_bounds.clone();
                let path_prepaint = path.to_vec();
                container = container.on_children_prepainted(move |bounds, _w, _cx| {
                    if let Some(first) = bounds.first() {
                        let (mut min_x, mut min_y) = (first.origin.x, first.origin.y);
                        let (mut max_x, mut max_y) = (
                            first.origin.x + first.size.width,
                            first.origin.y + first.size.height,
                        );
                        for b in &bounds[1..] {
                            min_x = min_x.min(b.origin.x);
                            min_y = min_y.min(b.origin.y);
                            max_x = max_x.max(b.origin.x + b.size.width);
                            max_y = max_y.max(b.origin.y + b.size.height);
                        }
                        let union = gpui::Bounds::from_corners(
                            gpui::point(min_x, min_y),
                            gpui::point(max_x, max_y),
                        );
                        bounds_cell
                            .borrow_mut()
                            .insert(path_prepaint.clone(), union);
                    }
                });
                let total_weight: f32 = children.iter().map(|(_, w)| *w).sum();
                let this = cx.entity();
                for (i, (child, weight)) in children.iter().enumerate() {
                    if i > 0 {
                        // Draggable divider: a 9px hit strip with
                        // negative margins (net 1px layout) around
                        // the visible 1px rule; hover accents it.
                        let group = format!("split-divider-{path:?}-{i}");
                        let div_path = path.to_vec();
                        let w_prev = children[i - 1].1;
                        let w_next = *weight;
                        let horiz = *horizontal;
                        let on_down = {
                            let this_d = this.clone();
                            move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this_d.update(cx, |ws, cx| {
                                    ws.begin_split_drag(
                                        div_path.clone(),
                                        i,
                                        horiz,
                                        w_prev,
                                        w_next,
                                        total_weight,
                                        ev.position,
                                        cx,
                                    )
                                });
                            }
                        };
                        let strip = if horiz {
                            div()
                                .w(px(9.0))
                                .mx(px(-4.0))
                                .flex_none()
                                .cursor_ew_resize()
                                .group(group.clone())
                                .hover(|s| s.bg(t.chip_bg))
                                .on_mouse_down(MouseButton::Left, on_down)
                                .child(
                                    div()
                                        .w(px(1.0))
                                        .h_full()
                                        .ml(px(4.0))
                                        .bg(t.border)
                                        .group_hover(group.clone(), |s| s.bg(t.accent)),
                                )
                        } else {
                            div()
                                .h(px(9.0))
                                .my(px(-4.0))
                                .flex_none()
                                .cursor_ns_resize()
                                .group(group.clone())
                                .hover(|s| s.bg(t.chip_bg))
                                .on_mouse_down(MouseButton::Left, on_down)
                                .child(
                                    div()
                                        .h(px(1.0))
                                        .w_full()
                                        .mt(px(4.0))
                                        .bg(t.border)
                                        .group_hover(group.clone(), |s| s.bg(t.accent)),
                                )
                        };
                        container = container.child(strip);
                    }
                    let mut child_path = path.to_vec();
                    child_path.push(i);
                    container = container.child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_grow(*weight)
                            .flex_basis(px(0.0))
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .child(self.render_win_node(child, &child_path, cx)),
                    );
                }
                container.into_any_element()
            }
        }
    }

    /// In-window fallback for the agenda context menu (used when the
    /// native popup window cannot open): same quiet text rows as the
    /// editor menu, drilled submenus on click.
    fn render_agenda_menu(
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
        ) -> gpui::Div {
            div()
                .px(px(space(3.0)))
                .py(px(space(1.0)))
                .rounded_sm()
                .text_size(px(13.0))
                .text_color(t.ink)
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
            .p(px(space(1.0)));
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
                menu = menu.child(act_row(t, slabel, sact, this.clone()));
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
                        menu = menu.child(act_row(t, label, action, this.clone()));
                    }
                    AgendaMenuItem::Submenu { label, .. } => {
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
                                .cursor_pointer()
                                .hover(|s| s.bg(t.selection))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    move |_ev: &MouseDownEvent,
                                          _window: &mut Window,
                                          cx: &mut App| {
                                        ent.update(cx, |ws, cx| {
                                            ws.agenda_menu_submenu = Some(idx);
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

    fn render_editor_menu(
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
        ) -> gpui::Div {
            div()
                .px(px(space(3.0)))
                .py(px(space(1.0)))
                .rounded_sm()
                .text_size(px(13.0))
                .text_color(t.ink)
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
                menu = menu.child(action_row(t, slabel, sact, this.clone()));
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
                               action: EditorMenuAction,
                               ws: Entity<WorkspaceView>| {
                        let mut d = div()
                            .px(px(space(3.0)))
                            .py(px(space(1.0)))
                            .rounded_sm()
                            .text_size(px(13.0))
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
                    menu = menu
                        .child(seg("Cut", cut, EditorMenuAction::Cut, this.clone()))
                        .child(seg("Copy", copy, EditorMenuAction::Copy, this.clone()))
                        .child(seg("Paste", paste, EditorMenuAction::Paste, this.clone()));
                }
                EditorMenuItem::Action { label, action } => {
                    menu = menu.child(action_row(t, label, action, this.clone()));
                }
                EditorMenuItem::Submenu { label, items: _sub } => {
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
                            .cursor_pointer()
                            .hover(|s| s.bg(t.selection))
                            .on_mouse_down(
                                MouseButton::Left,
                                move |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                                    ent.update(cx, |ws, cx| {
                                        ws.editor_menu_submenu = Some(idx);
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

    fn render_context_menu(
        &mut self,
        cx: &mut Context<Self>,
        viewport: gpui::Size<Pixels>,
    ) -> gpui::AnyElement {
        let Some((path, pos)) = self.context_menu.clone() else {
            return div().into_any_element();
        };
        let is_dir = path.is_dir();
        // Flip near edges so the menu never opens half off-window.
        // The Buffers variant carries one extra row ("Open in Files").
        let est_h = if is_dir {
            274.0
        } else if self.files_menu_origin == FilesMenuOrigin::Buffers {
            373.0
        } else {
            340.0
        };
        let (menu_x, menu_y) = adjusted_menu_pos(pos, 240.0, est_h, viewport);
        let shift = self.context_menu_shift;
        let t = self.theme;
        let this = cx.entity();
        // Menu item with optional disabled state (faint, inert).
        let item =
            |label: String,
             enabled: bool,
             this: Entity<WorkspaceView>,
             f: fn(&mut WorkspaceView, &PathBuf, &mut Window, &mut Context<Self>)| {
                let this2 = this.clone();
                let path_c = path.clone();
                let mut d = div()
                    .px(px(space(3.0)))
                    .py(px(space(1.5)))
                    .text_size(px(13.0))
                    .text_color(if enabled { t.ink } else { t.faint });
                if enabled {
                    d = d.cursor_pointer().hover(|s| s.bg(t.chip_bg)).on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.context_menu = None;
                                f(ws, &path_c, window, cx);
                            });
                            cx.stop_propagation();
                        },
                    );
                }
                d.child(label)
            };
        // Cut / Copy / Paste as three full rows. With Shift held,
        // Copy becomes Duplicate. Paste is inert without a clipboard
        // entry; its destination is `paste_dest`.
        let clip_row = |paste_dest: PathBuf, this: Entity<WorkspaceView>| {
            let seg =
                |label: &'static str,
                 enabled: bool,
                 this: Entity<WorkspaceView>,
                 f: Box<dyn Fn(&mut WorkspaceView, &mut Context<Self>)>| {
                    let mut d = div()
                        .px(px(space(3.0)))
                        .py(px(space(1.5)))
                        .rounded_sm()
                        .text_size(px(13.0))
                        .text_color(if enabled { t.ink } else { t.faint });
                    if enabled {
                        d = d.cursor_pointer().hover(|s| s.bg(t.chip_bg)).on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this.update(cx, |ws, cx| {
                                    ws.context_menu = None;
                                    f(ws, cx);
                                });
                                cx.stop_propagation();
                            },
                        );
                    }
                    d.child(label)
                };
            let path_c = path.clone();
            let dest_c = paste_dest.clone();
            let paste_enabled = self.file_clipboard.is_some();
            vec![
                seg(
                    "Cut",
                    true,
                    this.clone(),
                    Box::new({
                        let pc = path_c.clone();
                        move |ws: &mut WorkspaceView, cx: &mut Context<Self>| ws.files_cut(&pc, cx)
                    }),
                ),
                if shift {
                    seg(
                        "Duplicate",
                        true,
                        this.clone(),
                        Box::new({
                            let pc = path_c.clone();
                            move |ws: &mut WorkspaceView, cx: &mut Context<Self>| {
                                ws.files_duplicate(&pc, cx)
                            }
                        }),
                    )
                } else {
                    seg(
                        "Copy",
                        true,
                        this.clone(),
                        Box::new({
                            let pc = path_c.clone();
                            move |ws: &mut WorkspaceView, cx: &mut Context<Self>| {
                                ws.files_copy(&pc, cx)
                            }
                        }),
                    )
                },
                seg(
                    "Paste",
                    paste_enabled,
                    this,
                    Box::new({
                        move |ws: &mut WorkspaceView, cx: &mut Context<Self>| {
                            ws.file_clipboard_paste(&dest_c, cx)
                        }
                    }),
                ),
            ]
        };
        let parent_of = |p: &Path| {
            p.parent()
                .map(|d| d.to_path_buf())
                .unwrap_or_else(|| p.to_path_buf())
        };
        let mut menu = div()
            .absolute()
            .top(px(menu_y))
            .left(px(menu_x))
            .flex()
            .flex_col()
            .min_w(px(200.0))
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .p(px(space(1.0)));
        if is_dir {
            if shift {
                menu = menu.child(item(
                    "Open in File Manager".into(),
                    true,
                    this.clone(),
                    |ws, p, _w, cx| {
                        if let Err(e) = ws.service.open_external(p) {
                            ws.set_status(e, cx);
                        }
                    },
                ));
            } else {
                menu = menu.child(item(
                    "Open in Files".into(),
                    true,
                    this.clone(),
                    |ws, p, _w, cx| ws.show_dir_in_files(p, cx),
                ));
            }
            menu = menu
                .child(item(
                    "New file or directory…".into(),
                    true,
                    this.clone(),
                    |ws, p, window, cx| ws.prompt_create_in(p.clone(), window, cx),
                ))
                .child(item(
                    "Rename…".into(),
                    true,
                    this.clone(),
                    |ws, p, window, cx| ws.prompt_rename(p, window, cx),
                ))
                .children(clip_row(path.clone(), this.clone()))
                .child(item(
                    "Copy path".into(),
                    true,
                    this.clone(),
                    |ws, p, _w, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                            p.display().to_string(),
                        ));
                        ws.set_status("Path copied", cx);
                    },
                ))
                .child(item(
                    "Move to Trash".into(),
                    true,
                    this.clone(),
                    |ws, p, window, cx| ws.trash_sidebar_path(p, window, cx),
                ));
        } else {
            if shift {
                menu = menu.child(item(
                    "Open externally".into(),
                    true,
                    this.clone(),
                    |ws, p, _w, cx| {
                        if let Err(e) = ws.service.open_external(p) {
                            ws.set_status(e, cx);
                        }
                    },
                ));
            } else {
                menu = menu.child(item(
                    "Open".into(),
                    true,
                    this.clone(),
                    |ws, p, window, cx| {
                        ws.open_file_replace(p, None, cx);
                        ws.focus_editor_view(window, cx);
                    },
                ));
            }
            menu = menu
                .child(item(
                    "Open in split below".into(),
                    true,
                    this.clone(),
                    |ws, p, _w, cx| ws.open_in_split(p, false, cx),
                ))
                .child(item(
                    "Open in split right".into(),
                    true,
                    this.clone(),
                    |ws, p, _w, cx| ws.open_in_split(p, true, cx),
                ));
            // Buffers only (see build_files_menu_items).
            if self.files_menu_origin == FilesMenuOrigin::Buffers {
                menu = menu.child(item(
                    "Open in Files".into(),
                    true,
                    this.clone(),
                    |ws, p, _w, cx| {
                        let parent = p
                            .parent()
                            .map(|d| d.to_path_buf())
                            .unwrap_or_else(|| p.to_path_buf());
                        ws.show_dir_in_files(&parent, cx);
                    },
                ));
            }
            menu = menu
                .child(item(
                    "New file or directory…".into(),
                    true,
                    this.clone(),
                    |ws, p, window, cx| {
                        let parent = p
                            .parent()
                            .map(|d| d.to_path_buf())
                            .unwrap_or_else(|| p.to_path_buf());
                        ws.prompt_create_in(parent, window, cx);
                    },
                ))
                .child(item(
                    "Rename…".into(),
                    true,
                    this.clone(),
                    |ws, p, window, cx| ws.prompt_rename(p, window, cx),
                ))
                .children(clip_row(parent_of(&path), this.clone()))
                .child(item(
                    "Copy path".into(),
                    true,
                    this.clone(),
                    |ws, p, _w, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                            p.display().to_string(),
                        ));
                        ws.set_status("Path copied", cx);
                    },
                ))
                .child(item(
                    "Move to Trash".into(),
                    true,
                    this.clone(),
                    |ws, p, window, cx| ws.trash_sidebar_path(p, window, cx),
                ));
        }
        menu.into_any_element()
    }
}

/// Adjust a context-menu anchor so a menu of the estimated size
/// stays on screen: flip up/left near the bottom/right edges.
fn adjusted_menu_pos(
    pos: Point<Pixels>,
    est_w: f32,
    est_h: f32,
    viewport: gpui::Size<Pixels>,
) -> (f32, f32) {
    let vw = f32::from(viewport.width);
    let vh = f32::from(viewport.height);
    let mut x = f32::from(pos.x);
    let mut y = f32::from(pos.y);
    if x + est_w > vw - 8.0 {
        x = (vw - est_w - 8.0).max(8.0);
    }
    if y + est_h > vh - 8.0 {
        y = (y - est_h).max(8.0);
    }
    (x, y)
}

/// Zed copy modifier: Alt on macOS, Ctrl elsewhere.
fn is_copy_modifier(m: &gpui::Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.alt
    } else {
        m.control
    }
}

fn canon_or(p: PathBuf) -> PathBuf {
    orgpaper_service::service::canon_path(&p)
}

/// Lexical absolute path (no symlink resolution): display paths
/// stay as configured/typed (`~/org` stays `~/org`).
fn lex_abs(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(p)
    };
    crate::nav::normalize_lexical(&abs)
}

/// Canonical-parent join for a not-yet-existing rename target.
fn join_canon(parent: PathBuf, new: &Path) -> PathBuf {
    if new.is_absolute() {
        new.to_path_buf()
    } else {
        canon_or(parent).join(new)
    }
}

fn is_org_path(p: &Path) -> bool {
    // `.org_archive` files are ordinary Org buffers (standard
    // archive target naming: `file.org_archive`).
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.ends_with(".org") || name.ends_with(".org_archive")
}

/// Split a file name into (stem, extension incl. dot) for muted
/// extension rendering; `.org_archive` counts as one extension.
fn split_name_ext(name: &str) -> (String, String) {
    let lower = name.to_lowercase();
    if lower.ends_with(".org_archive") {
        let cut = name.len() - ".org_archive".len();
        return (name[..cut].to_string(), name[cut..].to_string());
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

fn expand_home(s: &str) -> PathBuf {
    if let Some(rest) = s.strip_prefix("~/") {
        dirs_home().join(rest)
    } else if s == "~" {
        dirs_home()
    } else {
        PathBuf::from(s)
    }
}

fn dirs_home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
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

/// Absolute minutes of a `Now` (the unit clock elapsed uses).
fn now_minutes(now: &orgpaper_core::ops::Now) -> i64 {
    now.date.to_days() * 1440 + now.time.0 as i64 * 60 + now.time.1 as i64
}

/// Running-clock elapsed time as Org writes durations: `H:MM`.
fn format_clock_elapsed(minutes: i64) -> String {
    let m = minutes.max(0);
    format!("{}:{:02}", m / 60, m % 60)
}

/// Searchable text of one agenda row: date, time, label, TODO
/// keyword, priority, title, tags, category and effort, so a
/// panel C-s search can find rows by any visible field.
fn agenda_hit_search_text(hit: &AgendaHit) -> String {
    let mut s = format!("{} {} ", hit.date.format(), hit.date.weekday().short());
    if let Some(t) = &hit.time_label {
        s.push_str(t);
        s.push(' ');
    }
    s.push_str(&hit.label);
    s.push(' ');
    if let Some(kw) = &hit.todo {
        s.push_str(kw);
        s.push(' ');
    }
    if let Some(p) = &hit.priority_cookie {
        s.push_str(p);
        s.push(' ');
    }
    s.push_str(&hit.title);
    if !hit.tags.is_empty() {
        s.push(' ');
        s.push_str(&hit.tags.join(" "));
    }
    s.push(' ');
    s.push_str(&hit.category);
    if let Some(eff) = &hit.effort {
        s.push(' ');
        s.push_str(eff);
    }
    s
}

/// Row indices whose text contains `query` (case-insensitive).
fn agenda_search_matches(texts: &[String], query: &str) -> Vec<usize> {
    let q = query.to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    texts
        .iter()
        .enumerate()
        .filter(|(_, t)| t.to_lowercase().contains(&q))
        .map(|(i, _)| i)
        .collect()
}

/// Next matching row: non-repeat searches from the origin row
/// (at-or-after forward, strictly-before backward), repeat
/// (C-s / C-r again) steps past the current row; both wrap.
fn agenda_search_find(
    matches: &[usize],
    backward: bool,
    repeat: bool,
    current: usize,
    origin: usize,
) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    if backward {
        if repeat {
            if let Some(h) = matches.iter().rev().find(|m| **m < current) {
                return Some(*h);
            }
        } else if let Some(h) = matches.iter().rev().find(|m| **m < origin) {
            return Some(*h);
        }
        matches.last().copied()
    } else {
        if repeat {
            if let Some(h) = matches.iter().find(|m| **m > current) {
                return Some(*h);
            }
        } else if let Some(h) = matches.iter().find(|m| **m >= origin) {
            return Some(*h);
        }
        matches.first().copied()
    }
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

type Slot<T> = orgcst::SlotPatch<T>;

fn sidebar_button<F>(label: &str, t: Theme, on_click: F) -> gpui::Stateful<gpui::Div>
where
    F: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
{
    div()
        .w_full()
        .min_w(px(0.0))
        .px(px(space(2.0)))
        // Same row height as the buffer/file/tag rows.
        .py(px(3.0))
        .rounded_sm()
        .text_size(px(13.0))
        // Long names shrink with an ellipsis instead of overflowing.
        .truncate()
        .cursor_pointer()
        .id(format!("sidebar-btn-{label}"))
        .hover(|s| s.bg(t.chip_bg))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(label.to_string())
}

/// Plain text tooltip view (GPUI tooltips are views, not elements).
struct TextTooltip {
    text: String,
    theme: Theme,
}

impl Render for TextTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let mut col = div()
            .flex()
            .flex_col()
            .px(px(space(2.0)))
            .py(px(2.0))
            .rounded_sm()
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .text_size(px(11.0))
            .text_color(t.ink);
        for line in self.text.lines() {
            col = col.child(div().child(line.to_string()));
        }
        if self.text.is_empty() {
            col = col.child(div().child(String::new()));
        }
        col
    }
}

/// GPUI tooltip builder closure showing `text` after a short hover.
fn tip(text: &str, t: Theme) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.to_string();
    move |_window, cx| {
        cx.new(|_| TextTooltip {
            text: text.clone(),
            theme: t,
        })
        .into()
    }
}

/// Spellcheck glyph (16×16), stroked on a canvas like `root_icon`:
/// a capital A over a wavy underline, with a check at lower right —
/// the conventional spellcheck mark, drawn as clean line strokes.
fn spell_icon(col: gpui::Hsla) -> gpui::Canvas<()> {
    gpui::canvas(
        |_bounds, _window, _cx| {},
        move |bounds, (), window, _cx| {
            let o = bounds.origin;
            let pts = |x: f32, y: f32| gpui::point(o.x + px(x), o.y + px(y));
            let mut pb = gpui::PathBuilder::stroke(px(1.4));
            // Capital A: two legs and the crossbar.
            pb.move_to(pts(5.5, 3.0));
            pb.line_to(pts(2.5, 12.5));
            pb.move_to(pts(5.5, 3.0));
            pb.line_to(pts(8.5, 12.5));
            pb.move_to(pts(4.0, 9.5));
            pb.line_to(pts(7.0, 9.5));
            // Check at lower right.
            pb.move_to(pts(9.5, 11.0));
            pb.line_to(pts(11.5, 13.0));
            pb.line_to(pts(15.0, 7.0));
            // Wavy underline beneath the A.
            pb.move_to(pts(2.5, 14.8));
            pb.line_to(pts(4.5, 14.0));
            pb.line_to(pts(6.5, 14.8));
            pb.line_to(pts(8.5, 14.0));
            pb.line_to(pts(10.5, 14.8));
            if let Ok(path) = pb.build() {
                let _ = window.paint_path(path, col);
            }
        },
    )
    .w(px(16.0))
    .h(px(16.0))
    .flex_none()
}

/// Sliders icon for Settings: three rails with knobs (16×12).
/// "123" style line-numbers icon: a digit column plus text lines.
fn line_numbers_icon(t: Theme, active: bool) -> gpui::Div {
    let col = if active { t.accent } else { t.muted };
    let mut icon = div().flex().flex_col().gap(px(3.0)).w(px(18.0)).py(px(1.0));
    for _ in 0..3 {
        icon = icon.child(
            div()
                .flex()
                .flex_row()
                .gap(px(3.0))
                .items_center()
                .child(div().w(px(5.0)).h(px(2.0)).rounded_full().bg(col))
                .child(div().flex_1().h(px(2.0)).rounded_full().bg(t.faint)),
        );
    }
    icon
}

#[derive(Clone, Copy)]
enum TitleAction {
    Focus,
    Search,
    UndoRedo,
}

/// Titlebar icon/text button (Focus, Search, Undo/Redo). Disabled
/// buttons are faint with no hover and no pointer cursor. The
/// Undo/Redo button keeps one fixed box: holding Shift swaps the
/// glyph to Redo in place (handled by the caller passing the
/// redo-preview state); a Shift+click performs Redo.
#[allow(clippy::too_many_arguments)]
fn titlebar_button(
    t: Theme,
    label: String,
    tip_text: &str,
    enabled: bool,
    fixed_w: Option<f32>,
    action: TitleAction,
    ws: Entity<WorkspaceView>,
) -> gpui::Stateful<gpui::Div> {
    let mut btn = div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(26.0))
        .px(px(space(2.0)))
        .rounded_sm()
        // Icon-only boxes (fixed width: search, undo/redo) carry a
        // larger glyph than the 12px text labels (Focus/Unfocus).
        .text_size(px(if fixed_w.is_some() { 14.0 } else { 12.0 }))
        .text_color(if enabled { t.ink } else { t.faint })
        .id(format!("titlebar-{label}"))
        .tooltip(tip(tip_text, t));
    if let Some(w) = fixed_w {
        btn = btn.w(px(w)).flex_none();
    }
    if enabled {
        btn = btn
            .cursor_pointer()
            .hover(|s| s.bg(t.chip_bg))
            .on_mouse_down(
                MouseButton::Left,
                move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                    let shift = ev.modifiers.shift;
                    ws.update(cx, |ws, cx| match action {
                        TitleAction::Focus => {
                            ws.focus_mode = !ws.focus_mode;
                            cx.notify();
                        }
                        TitleAction::Search => ws.open_search_entries(window, cx),
                        TitleAction::UndoRedo => {
                            let ed = ws.focused_editor();
                            let (can_undo, can_redo) = {
                                let b = &ed.read(cx).buffer;
                                (b.can_undo(), b.can_redo())
                            };
                            if shift && can_redo {
                                ed.update(cx, |e, ecx| e.do_redo(ecx));
                            } else if !shift && can_undo {
                                ed.update(cx, |e, ecx| e.do_undo(ecx));
                            }
                        }
                    });
                    cx.stop_propagation();
                },
            );
    }
    btn.child(label)
}

/// Invisible window-edge resize strip (Linux client decorations):
/// hands the drag to the compositor via `start_window_resize`.
#[allow(clippy::too_many_arguments)]
fn resize_strip(
    edge: gpui::ResizeEdge,
    cursor: gpui::CursorStyle,
    top: Option<f32>,
    left: Option<f32>,
    right: Option<f32>,
    bottom: Option<f32>,
    w: f32,
    h: f32,
) -> gpui::Div {
    let mut d = div()
        .absolute()
        .w(px(w))
        .h(px(h))
        .cursor(cursor)
        .on_mouse_down(
            MouseButton::Left,
            move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                window.start_window_resize(edge);
                cx.stop_propagation();
            },
        );
    if let Some(v) = top {
        d = d.top(px(v));
    }
    if let Some(v) = left {
        d = d.left(px(v));
    }
    if let Some(v) = right {
        d = d.right(px(v));
    }
    if let Some(v) = bottom {
        d = d.bottom(px(v));
    }
    d
}

#[derive(Clone, Copy)]
enum TrafficKind {
    Close,
    Minimize,
    Zoom,
}

/// Custom traffic-light button (always visible, glyph on hover).
/// Clicks are handled directly: nested WindowControlAreas under the
/// titlebar Drag area didn't fire reliably.
fn traffic_light(
    t: Theme,
    kind: TrafficKind,
    color: gpui::Hsla,
    glyph: &'static str,
    group: &'static str,
    ws: Entity<WorkspaceView>,
) -> gpui::Div {
    div()
        .w(px(12.0))
        .h(px(12.0))
        .rounded_full()
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .group(group)
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                match kind {
                    TrafficKind::Close => {
                        ws.update(cx, move |ws, cx| ws.request_quit(window, cx));
                    }
                    TrafficKind::Minimize => window.minimize_window(),
                    TrafficKind::Zoom => window.zoom_window(),
                }
                cx.stop_propagation();
            },
        )
        .child(
            div()
                .invisible()
                .group_hover(group, |s| s.visible())
                .text_size(px(9.0))
                .text_color(t.bg)
                .child(glyph),
        )
}

/// Linux headerbar window button (Adwaita-style: flat circular
/// button, symbolic icon drawn from divs so it does not depend on
/// font glyphs). Sits at the end (right in LTR) of the headerbar.
/// Which buttons appear is the caller's DE call: GNOME shows close
/// only (minimize/maximize are not headerbar buttons there); KDE
/// and other environments show minimize, zoom/restore, close.
/// Clicks are direct handlers, as with the macOS traffic lights.
fn header_window_button(
    t: Theme,
    kind: TrafficKind,
    maximized: bool,
    group: &'static str,
    ws: Entity<WorkspaceView>,
) -> gpui::Div {
    let icon: gpui::Div = match kind {
        TrafficKind::Minimize => div()
            .w(px(12.0))
            .h(px(2.0))
            .rounded_full()
            .bg(t.muted)
            .group_hover(group, |s| s.bg(t.ink)),
        TrafficKind::Zoom if maximized => div()
            .relative()
            .w(px(12.0))
            .h(px(12.0))
            .child(
                div()
                    .absolute()
                    .top(px(0.0))
                    .right(px(0.0))
                    .w(px(8.0))
                    .h(px(8.0))
                    .border_1()
                    .border_color(t.muted)
                    .rounded(px(2.0))
                    .group_hover(group, |s| s.border_color(t.ink)),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(0.0))
                    .left(px(0.0))
                    .w(px(8.0))
                    .h(px(8.0))
                    .border_1()
                    .border_color(t.muted)
                    .rounded(px(2.0))
                    .group_hover(group, |s| s.border_color(t.ink)),
            ),
        TrafficKind::Zoom => div()
            .w(px(11.0))
            .h(px(11.0))
            .border_1()
            .border_color(t.muted)
            .rounded(px(2.0))
            .group_hover(group, |s| s.border_color(t.ink)),
        TrafficKind::Close => div()
            .text_size(px(16.0))
            .text_color(t.muted)
            .group_hover(group, |s| s.text_color(t.bg))
            .child("×"),
    };

    let button = div()
        .w(px(32.0))
        .h(px(32.0))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .group(group)
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                match kind {
                    TrafficKind::Close => {
                        ws.update(cx, move |ws, cx| ws.request_quit(window, cx));
                    }
                    TrafficKind::Minimize => window.minimize_window(),
                    TrafficKind::Zoom => window.zoom_window(),
                }
                cx.stop_propagation();
            },
        )
        .child(icon);
    // Adwaita: close is the only button that fills on hover.
    if matches!(kind, TrafficKind::Close) {
        button.hover(|s| s.bg(t.error))
    } else {
        button.hover(|s| s.bg(t.chip_bg))
    }
}

fn sliders_icon(t: Theme) -> gpui::Div {
    fn rail(top: f32, knob_left: f32, t: Theme) -> gpui::Div {
        div()
            .absolute()
            .left(px(0.0))
            .top(px(top))
            .w(px(16.0))
            .h(px(1.5))
            .rounded_full()
            .bg(t.muted)
            .child(
                div()
                    .absolute()
                    .left(px(knob_left))
                    .top(px(-1.0))
                    .w(px(3.5))
                    .h(px(3.5))
                    .rounded_full()
                    .bg(t.sidebar_bg)
                    .border_1()
                    .border_color(t.muted),
            )
    }
    div()
        .relative()
        .w(px(16.0))
        .h(px(12.0))
        .child(rail(1.0, 3.0, t))
        .child(rail(5.25, 10.0, t))
        .child(rail(9.5, 6.0, t))
}

/// Small floppy-disk save icon drawn from boxes (no emoji/font glyph).
fn save_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(12.0))
        .h(px(12.0))
        .border_1()
        .border_color(t.muted)
        .rounded(px(1.5))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .right(px(1.5))
                .w(px(5.0))
                .h(px(4.0))
                .bg(t.muted),
        )
        .child(
            div()
                .absolute()
                .bottom(px(1.0))
                .left(px(2.5))
                .w(px(5.0))
                .h(px(5.0))
                .border_1()
                .border_color(t.muted),
        )
}

/// Pushpin icon (head + stem); filled in accent when `filled`.
fn pin_icon(t: Theme, filled: bool) -> gpui::Div {
    let color = if filled { t.accent } else { t.muted };
    let mut head = div()
        .absolute()
        .top(px(0.0))
        .left(px(2.5))
        .w(px(7.0))
        .h(px(7.0))
        .rounded_full()
        .border_1()
        .border_color(color);
    if filled {
        head = head.bg(t.accent);
    }
    div().relative().w(px(12.0)).h(px(12.0)).child(head).child(
        div()
            .absolute()
            .top(px(6.0))
            .left(px(5.5))
            .w(px(1.5))
            .h(px(6.0))
            .bg(color),
    )
}

/// Stacked-rectangles icon for Buffers.
fn buffers_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(13.0))
        .h(px(13.0))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .w(px(9.0))
                .h(px(9.0))
                .border_1()
                .border_color(t.muted)
                .rounded(px(1.0)),
        )
        .child(
            div()
                .absolute()
                .bottom(px(0.0))
                .left(px(0.0))
                .w(px(9.0))
                .h(px(9.0))
                .border_1()
                .border_color(t.muted)
                .rounded(px(1.0))
                .bg(t.sidebar_bg),
        )
}

/// Tag icon (body + hole).
fn tag_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(13.0))
        .h(px(12.0))
        .child(
            div()
                .absolute()
                .left(px(1.0))
                .top(px(2.0))
                .w(px(10.0))
                .h(px(7.0))
                .border_1()
                .border_color(t.muted)
                .rounded(px(1.0)),
        )
        .child(
            div()
                .absolute()
                .right(px(2.0))
                .top(px(4.0))
                .w(px(3.0))
                .h(px(3.0))
                .rounded_full()
                .border_1()
                .border_color(t.muted),
        )
}

/// Small clock face (Recent header in muted, a running clock
/// in the accent).
fn clock_icon(col: gpui::Hsla) -> gpui::Div {
    div()
        .relative()
        .w(px(12.0))
        .h(px(12.0))
        .rounded_full()
        .border_1()
        .border_color(col)
        .child(
            div()
                .absolute()
                .left(px(5.5))
                .top(px(1.5))
                .w(px(1.0))
                .h(px(4.0))
                .bg(col),
        )
        .child(
            div()
                .absolute()
                .left(px(5.5))
                .top(px(5.0))
                .w(px(3.5))
                .h(px(1.0))
                .bg(col),
        )
}

/// Folder icon (tab + body).
fn folder_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(14.0))
        .h(px(12.0))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .w(px(6.0))
                .h(px(4.0))
                .border_1()
                .border_color(t.muted)
                .border_b_0()
                .rounded_t(px(2.0)),
        )
        .child(
            div()
                .absolute()
                .bottom(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .h(px(8.0))
                .border_1()
                .border_color(t.muted)
                .rounded(px(1.5)),
        )
}

/// Document icon (page outline, folded corner, text lines).
fn document_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(11.0))
        .h(px(13.0))
        .border_1()
        .border_color(t.muted)
        .rounded(px(1.5))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .w(px(4.0))
                .h(px(4.0))
                .border_l_1()
                .border_b_1()
                .border_color(t.muted),
        )
        .child(
            div()
                .absolute()
                .left(px(2.0))
                .top(px(5.0))
                .w(px(6.0))
                .h(px(1.0))
                .bg(t.faint),
        )
        .child(
            div()
                .absolute()
                .left(px(2.0))
                .top(px(8.0))
                .w(px(6.0))
                .h(px(1.0))
                .bg(t.faint),
        )
}

/// Jump-to-root icon for the Files nav row: an up arrow into a
/// top bar — the root of the tree, as opposed to `..` (one level
/// up). Deliberately just three open strokes at text-glyph weight,
/// so it sits quietly next to the plain `..` and `=` glyphs
/// instead of reading as a dense little drawing. 16px box.
fn root_icon(t: Theme) -> gpui::Canvas<()> {
    let color = t.muted;
    gpui::canvas(
        |_bounds, _window, _cx| {},
        move |bounds, (), window, _cx| {
            let o = bounds.origin;
            let mut pb = gpui::PathBuilder::stroke(px(1.1));
            // Root bar at the top.
            pb.move_to(gpui::point(o.x + px(3.0), o.y + px(2.5)));
            pb.line_to(gpui::point(o.x + px(13.0), o.y + px(2.5)));
            // Arrowhead pointing up at the bar.
            pb.move_to(gpui::point(o.x + px(4.0), o.y + px(9.0)));
            pb.line_to(gpui::point(o.x + px(8.0), o.y + px(4.5)));
            pb.line_to(gpui::point(o.x + px(12.0), o.y + px(9.0)));
            // Shaft.
            pb.move_to(gpui::point(o.x + px(8.0), o.y + px(4.5)));
            pb.line_to(gpui::point(o.x + px(8.0), o.y + px(14.0)));
            if let Ok(path) = pb.build() {
                let _ = window.paint_path(path, color);
            }
        },
    )
    .w(px(16.0))
    .h(px(16.0))
}

fn section_header<F>(
    label: &str,
    expanded: bool,
    t: Theme,
    id: &str,
    icon: gpui::Div,
    menu_open: bool,
    on_click: F,
) -> gpui::Stateful<gpui::Div>
where
    F: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
{
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(space(1.0)))
        .px(px(space(2.0)))
        .py(px(space(1.5)))
        .rounded_sm()
        .cursor_pointer()
        // Stateful id: hover transitions notify + repaint at once.
        .id(id.to_string())
        .hover(|s| if menu_open { s } else { s.bg(t.chip_bg) })
        .on_mouse_down(MouseButton::Left, on_click)
        .child(div().flex_none().flex().items_center().child(icon))
        .child(
            div()
                .text_color(t.faint)
                .text_size(px(11.0))
                .child(if expanded { "▾" } else { "▸" }.to_string()),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(t.muted)
                .child(label.to_string()),
        )
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.main_window_handle = Some(window.window_handle());
        let t = self.theme;
        // Title bar text: "<buffer name> — Org Paper" (middle-truncated
        // to the available width; the OS window title stays full).
        let buffer_name = {
            let ed = self.focused_editor();
            ed.read(cx).buffer.display_name()
        };
        let window_title = format!("{buffer_name} — Org Paper");
        if window_title != self.last_window_title {
            window.set_window_title(&window_title);
            self.last_window_title = window_title.clone();
        }
        let viewport_w = f32::from(window.viewport_size().width);
        let title_max_chars = ((viewport_w - 2.0 * 150.0 - 32.0) / 7.5).clamp(24.0, 90.0) as usize;
        let drawn_title = crate::nav::middle_truncate_title(&buffer_name, title_max_chars);
        let viewport = window.viewport_size();
        let this = cx.entity();
        let traffic_ws = this.clone();

        // Headerbar leading/trailing boxes are platform-shaped:
        // macOS keeps the custom traffic lights at the start;
        // Linux follows the GNOME headerbar convention — empty start
        // box, centered (semibold) title, window controls at the end.
        // The leading box matches the trailing width so the title
        // stays truly centered on Linux.
        let on_linux = cfg!(target_os = "linux");
        // Window corner radius by Linux DE convention (GNOME 15px,
        // KDE 5px, others square), square when maximized/fullscreen.
        // Published to platform effects and to the minibuffer (the
        // bottom-most bar while open) every frame; the root, header
        // and echo/minibuffer backgrounds round with the same value
        // so no square bar pokes out of a rounded corner.
        let de = orgpaper_platform::desktop_environment();
        let maximized = window.is_maximized();
        // A maximized or fullscreen window cannot be resized, so
        // the resize strips below must not render either (they
        // would show resize cursors and start drags the WM
        // ignores).
        let window_fixed = maximized || window.is_fullscreen();
        let corner_radius = if on_linux {
            orgpaper_platform::window_corner_radius_px(de, window_fixed)
        } else {
            0.0
        };
        if on_linux {
            window.set_client_corner_radii(gpui::Corners::all(px(corner_radius)));
        }
        cx.set_global(crate::minibuffer::WindowCornerRadius(corner_radius));
        // Focus / Search / Undo-Redo live in the title bar. Their side
        // follows the OS window-control position: right on macOS,
        // left on Linux. Both header side boxes share one width so
        // the centered title stays centered. Undo swaps to Redo
        // while Shift is held (fixed box, no animation).
        let (can_undo, can_redo) = {
            let b = &self.focused_editor().read(cx).buffer;
            (b.can_undo(), b.can_redo())
        };
        let redo_preview = self.titlebar_shift;
        let undo_enabled = if redo_preview { can_redo } else { can_undo };
        let titlebar_actions = |ws_ent: Entity<WorkspaceView>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(space(1.0)))
                .child(titlebar_button(
                    t,
                    if self.focus_mode {
                        "Unfocus".into()
                    } else {
                        "Focus".into()
                    },
                    match self.keymap.profile() {
                        KeymapProfile::Emacs => "Toggle focus mode (C-c C-f)",
                        KeymapProfile::SystemMac => "Toggle focus mode",
                        KeymapProfile::SystemOther => "Toggle focus mode (F11)",
                    },
                    true,
                    None,
                    TitleAction::Focus,
                    ws_ent.clone(),
                ))
                .child(titlebar_button(
                    t,
                    "⌕".into(),
                    "Search entries",
                    true,
                    Some(28.0),
                    TitleAction::Search,
                    ws_ent.clone(),
                ))
                .child(titlebar_button(
                    t,
                    if redo_preview {
                        "↪".into()
                    } else {
                        "↩".into()
                    },
                    if redo_preview {
                        "Redo"
                    } else {
                        "Undo (hold Shift for Redo)"
                    },
                    undo_enabled,
                    Some(28.0),
                    TitleAction::UndoRedo,
                    ws_ent,
                ))
        };
        let header_leading: gpui::Div = if on_linux {
            div()
                .flex()
                .flex_row()
                .items_center()
                .pl(px(8.0))
                .w(px(150.0))
                .flex_none()
                .child(titlebar_actions(traffic_ws.clone()))
        } else {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .pl(px(16.0))
                .w(px(150.0))
                .flex_none()
                .child(traffic_light(
                    t,
                    TrafficKind::Close,
                    t.error,
                    "×",
                    "traffic-close",
                    traffic_ws.clone(),
                ))
                .child(traffic_light(
                    t,
                    TrafficKind::Minimize,
                    t.accent,
                    "−",
                    "traffic-min",
                    traffic_ws.clone(),
                ))
                .child(traffic_light(
                    t,
                    TrafficKind::Zoom,
                    t.todo_done,
                    "+",
                    "traffic-zoom",
                    traffic_ws.clone(),
                ))
        };
        let header_trailing: gpui::Div = if on_linux {
            // GNOME headerbars carry no minimize/maximize buttons
            // (close only, at the end); KDE and other environments
            // show all three. The fixed trailing box keeps the
            // centered title centered either way.
            let mut trailing = div()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(px(space(1.0)))
                .pr(px(space(2.0)))
                .w(px(150.0))
                .flex_none();
            if de != orgpaper_platform::DesktopEnvironment::Gnome {
                trailing = trailing
                    .child(header_window_button(
                        t,
                        TrafficKind::Minimize,
                        maximized,
                        "win-min",
                        traffic_ws.clone(),
                    ))
                    .child(header_window_button(
                        t,
                        TrafficKind::Zoom,
                        maximized,
                        "win-zoom",
                        traffic_ws.clone(),
                    ));
            }
            trailing.child(header_window_button(
                t,
                TrafficKind::Close,
                maximized,
                "win-close",
                traffic_ws.clone(),
            ))
        } else {
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .pr(px(8.0))
                .w(px(150.0))
                .flex_none()
                .child(titlebar_actions(traffic_ws.clone()))
        };

        // Edge strips (click to toggle the same panel). Only the
        // direction chevron shows at rest; the whole strip lights up
        // in the accent color on hover, so the affordance is
        // discoverable without chrome.
        let sidebar_strip = {
            let this2 = this.clone();
            let chevron = if self.sidebar_open { "‹" } else { "›" };
            div()
                .w(px(12.0))
                .h_full()
                .bg(t.sidebar_bg)
                .border_r_1()
                .border_color(t.border)
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .pb(px(space(3.0)))
                .cursor_ew_resize()
                .group("sidebar-strip")
                .id("sidebar-strip-tip")
                .tooltip(tip("Toggle sidebar — drag to resize", t))
                .hover(|s| s.bg(t.chip_bg).border_color(t.accent))
                .on_mouse_down(
                    MouseButton::Left,
                    move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        this2.update(cx, |ws, cx| {
                            ws.drag = Some(DragKind::Sidebar);
                            ws.drag_start = Some(ev.position);
                            ws.drag_moved = false;
                            cx.notify();
                        });
                    },
                )
                .child(
                    div()
                        .mt(px(2.0))
                        .text_size(px(11.0))
                        .text_color(t.faint)
                        .group_hover("sidebar-strip", |s| s.text_color(t.accent))
                        .child(chevron),
                )
        };
        let inspector_strip = {
            let this2 = this.clone();
            let chevron = if self.inspector_open { "›" } else { "‹" };
            div()
                .w(px(12.0))
                .h_full()
                .bg(t.panel_bg)
                .border_l_1()
                .border_color(t.border)
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .pb(px(space(3.0)))
                .cursor_ew_resize()
                .group("inspector-strip")
                .id("inspector-strip-tip")
                .tooltip(tip("Toggle inspector — drag to resize", t))
                .hover(|s| s.bg(t.chip_bg).border_color(t.accent))
                .on_mouse_down(
                    MouseButton::Left,
                    move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        this2.update(cx, |ws, cx| {
                            ws.drag = Some(DragKind::Inspector);
                            ws.drag_start = Some(ev.position);
                            ws.drag_moved = false;
                            cx.notify();
                        });
                    },
                )
                .child(
                    div()
                        .mt(px(2.0))
                        .text_size(px(11.0))
                        .text_color(t.faint)
                        .group_hover("inspector-strip", |s| s.text_color(t.accent))
                        .child(chevron),
                )
        };

        let mut main_col = div().flex().flex_col().flex_1().min_w(px(0.0)).relative();
        main_col = main_col.child(self.render_panes(cx));
        if self.agenda.open && !self.focus_mode {
            main_col = main_col.child(self.render_agenda(cx));
        } else if !self.focus_mode {
            // Closed-agenda strip at the bottom of the screen
            // area, like the closed sidebar/inspector edge strips:
            // click opens the panel, drag up opens and resizes.
            let this_strip = this.clone();
            main_col = main_col.child(
                div()
                    .h(px(12.0))
                    .flex_none()
                    .w_full()
                    .bg(t.panel_bg)
                    .border_t_1()
                    .border_color(t.border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .cursor_ns_resize()
                    .group("agenda-strip")
                    .id("agenda-closed-strip-tip")
                    .tooltip(tip("Open agenda — drag to resize", t))
                    .hover(|s| s.bg(t.selection))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this_strip.update(cx, |ws, cx| {
                                ws.drag = Some(DragKind::Agenda);
                                ws.drag_start = Some(ev.position);
                                ws.drag_moved = false;
                                cx.notify();
                            });
                        },
                    )
                    .child(
                        div()
                            .w(px(28.0))
                            .h(px(2.0))
                            .rounded_full()
                            .bg(t.faint)
                            .group_hover("agenda-strip", |s| s.bg(t.accent).w(px(48.0)).h(px(4.0))),
                    ),
            );
        }
        let mut middle = div().flex().flex_row().flex_1().min_h(px(0.0));
        if !self.focus_mode {
            if self.sidebar_open {
                middle = middle.child(self.render_sidebar(cx)).child(sidebar_strip);
            } else {
                middle = middle.child(sidebar_strip);
            }
        }
        middle = middle.child(main_col);
        if !self.focus_mode {
            if self.inspector_open {
                middle = middle
                    .child(inspector_strip)
                    .child(self.render_inspector(cx));
            } else {
                middle = middle.child(inspector_strip);
            }
        }

        let root = div()
            .flex()
            .flex_col()
            .size_full()
            .relative()
            .bg(t.bg)
            .rounded(px(corner_radius))
            .text_color(t.ink)
            .font_family(crate::theme::UI_FONT)
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .on_mouse_down(
                MouseButton::Left,
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this.update(cx, |ws, cx| {
                        ws.context_menu = None;
                        ws.editor_menu = None;
                        ws.agenda_menu = None;
                        ws.agenda_menu_submenu = None;
                        ws.close_context_popup(cx);
                        // A mouse press cancels a pending minibuffer
                        // C-x prefix (typing h afterwards inserts).
                        ws.minibuffer_ctrl_x_pending = false;
                        cx.notify();
                    });
                },
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .h(px(if on_linux { 44.0 } else { 38.0 }))
                    .bg(t.sidebar_bg)
                    .rounded_t(px(corner_radius))
                    .border_b_1()
                    .border_color(t.border)
                    .window_control_area(gpui::WindowControlArea::Drag)
                    .on_mouse_down(
                        MouseButton::Left,
                        |ev: &MouseDownEvent, window: &mut Window, _cx: &mut App| {
                            if ev.click_count >= 2 {
                                window.zoom_window();
                            } else if cfg!(target_os = "linux") {
                                // Linux/Wayland: GPUI Drag areas alone do
                                // not move the window — hand the gesture
                                // to the compositor. Interactive titlebar
                                // buttons stop propagation, so they never
                                // start a move.
                                window.start_window_move();
                            }
                        },
                    )
                    .child(header_leading)
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .justify_center()
                            .text_color(if on_linux { t.ink } else { t.muted })
                            .font_weight(if on_linux {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_size(px(13.0))
                            .child(drawn_title.clone()),
                    )
                    .child(header_trailing),
            )
            .child(middle)
            .child(self.render_context_menu(cx, viewport))
            .child(self.render_editor_menu(cx, viewport))
            .child(self.render_agenda_menu(cx, viewport))
            .child({
                let _ = window;
                self.render_modeline(cx)
            })
            .child(self.render_echo_area(cx))
            .child(self.minibuffer.clone())
            .child(self.render_which_key(cx))
            .child(self.render_agenda_dispatcher(cx))
            .child(self.render_confirm_help())
            .children(if cfg!(target_os = "linux") && !window_fixed {
                use gpui::CursorStyle as CS;
                use gpui::ResizeEdge as E;
                vec![
                    resize_strip(
                        E::Left,
                        CS::ResizeLeftRight,
                        Some(0.0),
                        Some(0.0),
                        None,
                        None,
                        6.0,
                        f32::from(viewport.height),
                    ),
                    resize_strip(
                        E::Right,
                        CS::ResizeLeftRight,
                        Some(0.0),
                        None,
                        Some(0.0),
                        None,
                        6.0,
                        f32::from(viewport.height),
                    ),
                    resize_strip(
                        E::Top,
                        CS::ResizeUpDown,
                        Some(0.0),
                        Some(0.0),
                        None,
                        None,
                        f32::from(viewport.width),
                        6.0,
                    ),
                    resize_strip(
                        E::Bottom,
                        CS::ResizeUpDown,
                        None,
                        Some(0.0),
                        None,
                        Some(0.0),
                        f32::from(viewport.width),
                        6.0,
                    ),
                    resize_strip(
                        E::TopLeft,
                        CS::ResizeUpLeftDownRight,
                        Some(0.0),
                        Some(0.0),
                        None,
                        None,
                        12.0,
                        12.0,
                    ),
                    resize_strip(
                        E::TopRight,
                        CS::ResizeUpRightDownLeft,
                        Some(0.0),
                        None,
                        Some(0.0),
                        None,
                        12.0,
                        12.0,
                    ),
                    resize_strip(
                        E::BottomLeft,
                        CS::ResizeUpRightDownLeft,
                        None,
                        Some(0.0),
                        None,
                        Some(0.0),
                        12.0,
                        12.0,
                    ),
                    resize_strip(
                        E::BottomRight,
                        CS::ResizeUpLeftDownRight,
                        None,
                        None,
                        Some(0.0),
                        Some(0.0),
                        12.0,
                        12.0,
                    ),
                ]
            } else {
                Vec::new()
            });

        root
    }
}
