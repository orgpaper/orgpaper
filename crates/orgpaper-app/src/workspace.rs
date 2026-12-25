//! Workspace shell: panes, sidebar, inspector, agenda panel, modeline,
//! minibuffer wiring, the Emacs keystroke interceptor and command routing.

mod confirm;
use confirm::*;
mod drag;
use drag::*;
mod agenda;
use agenda::*;
mod buffers;
mod capture;
use capture::PendingCapture;
mod files;
use files::*;
mod inspector;
mod menus;
use menus::*;
mod popup;
use popup::*;
mod search;
use search::*;
mod sidebar;
mod statusbar;
use statusbar::SbKind;
mod spell;
use spell::*;
mod which_key;
mod windows;
use windows::*;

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

/// Map a global `Cmd` (M-x / palette) to the panel command it
/// names, so keys, context menu and M-x share one dispatch.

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

pub fn bind_app_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("cmd-q", QuitApp, None)]);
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

/// Which Emacs repeat map is active in repeat-mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepeatKind {
    /// resize-window-repeat-map: ^ } { - v
    Resize,
    /// other-window-repeat-map: o O
    OtherWindow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WhichPlanning {
    Scheduled,
    Deadline,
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

    // -- agenda execution ----------------------------------------------------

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

    // -- Drag-and-drop (12) ---------------------------------------------------

    /// True (once) if a drag just ended on this file: suppresses
    /// the synthetic click that would open it after releasing.

    pub fn toggle_source_mode(&mut self, cx: &mut Context<Self>) {
        self.source_mode = !self.source_mode;
        let on = self.source_mode;
        for ed in self.all_editor_entities() {
            ed.update(cx, |e, ecx| e.set_source_mode(on, ecx));
        }
        cx.notify();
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
