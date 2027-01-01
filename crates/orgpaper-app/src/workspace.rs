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
mod commands;
pub use commands::bind_app_keys;
use commands::*;
mod editor_actions;
mod files;
use files::*;
mod inspector;
mod keystrokes;
mod menus;
use menus::*;
mod popup;
use popup::*;
mod prompts;
use prompts::WhichPlanning;
mod render;
use render::*;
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

use std::collections::{HashMap, HashSet, VecDeque};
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
use orgpaper_service::service::{
    AgendaHit, AgendaQuery, ClockReportRow, FileEntry, LogScope, ServiceEvent,
};
use orgpaper_service::{OrgService, ThemeChoice, WindowState};

use crate::buffer::Buffer;
use crate::datefmt::{DateInput, DateLocale, parse_date_input, timestamp_chip, weekday_abbr};
use crate::editor::{EditorView, TableContext};
use crate::keymap::{
    Chord, Cmd, CmdArg, KeyOutcome, KeybindingReport, Keymap, KeymapProfile, chord_display_for,
    normalize_for,
};
use crate::minibuffer::{Candidate, MiniMode, MinibufferView, Payload};
use crate::scrollbar::ScrollbarVis;
use crate::theme::{Theme, space};

actions!(workspace_app, [QuitApp]);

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

/// Which Emacs repeat map is active in repeat-mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepeatKind {
    /// resize-window-repeat-map: ^ } { - v
    Resize,
    /// other-window-repeat-map: o O
    OtherWindow,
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
    /// Per-file undo histories by canonical path; survive buffer
    /// close so agenda operations on closed files stay undoable.
    histories: HashMap<PathBuf, crate::undo::HistoryHandle>,
    history_order: Vec<PathBuf>,
    /// Last seen (mtime, len) per open file for the poll fallback
    /// that catches external changes outside the watcher root.
    open_file_stats: HashMap<PathBuf, (std::time::SystemTime, u64)>,
    /// Disk hashes already reported as external changes, per path,
    /// so watcher + poll fallback report each change once.
    external_reported: HashMap<PathBuf, u64>,
    /// Buffer ids with a pending changed-on-disk confirmation
    /// (dirty buffer whose file changed externally), opened one
    /// at a time as the minibuffer frees up.
    external_prompt_queue: VecDeque<usize>,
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
    /// Keyboard selection (arrow keys) in the fallback menus:
    /// index into the flattened selectable rows of the current
    /// page, or `None` before the first arrow key (no row is
    /// active when the menu opens).
    agenda_menu_selected: Option<usize>,
    editor_menu_selected: Option<usize>,
    context_menu_selected: Option<usize>,
    today_count: usize,
    overdue_count: usize,
    /// Deferred refresh requests, flushed at the top of render:
    /// counts, agenda panel hits, and running clocks are only
    /// re-queried when something marked them dirty.
    stats_dirty: bool,
    clocks_dirty: bool,
    agenda_dirty: bool,
    /// Running clocks across the indexed files (indexed CLOCK
    /// lines, so they survive reload) for the modeline chip.
    running_clocks: Vec<orgpaper_service::RunningClock>,
    /// Entry last clocked into this session (`org-clock-in-last`
    /// target; Emacs keeps the equivalent marker in memory).
    last_clocked: Option<orgpaper_core::model::EntryRef>,
    /// Wall-clock minute last painted on the clock chip, so the
    /// housekeeping tick repaints only when its text ages.
    last_chip_minute: Option<i64>,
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
    /// Full text behind a summarized status (e.g. the multi-line
    /// TOML diagnostic behind a settings parse error), shown as the
    /// echo message's tooltip.
    status_detail: Option<String>,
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
    /// A buffer effort prompt (`org-set-effort`) is awaiting its
    /// answer in the minibuffer.
    pending_set_effort: bool,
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
    agenda_menu_scroll: ScrollHandle,
    /// Overlay-scrollbar visibility state per `SbKind` surface.
    /// (Sidebar/inspector deliberately have no thumb.)
    agenda_sb: ScrollbarVis,
    editor_menu_sb: ScrollbarVis,
    /// Active thumb drag: (surface, grab offset in px from the thumb top).
    sb_drag: Option<(SbKind, f32)>,
    /// Last-seen scroll offset y per `SbKind`, to wake the thumb when the
    /// offset changes without any mouse movement (wheel, keyboard).
    sb_seen_y: [f32; 2],
    /// Latest main-window size observed via the bounds observer,
    /// not yet persisted. Resize events arrive per configure tick
    /// during a drag, so writes are deferred to the poll loop (and
    /// app quit) instead of hitting disk on every tick.
    pending_window_state: Option<WindowState>,
    /// Last window state known to be persisted, so the poll loop
    /// does not rewrite the same size every tick. Seeded from the
    /// state this launch restored its window from.
    saved_window_state: Option<WindowState>,
    _subscriptions: Vec<Subscription>,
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
            .or_else(|| service.config().startup_doc.clone());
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
            Some(p) => service.effective_core_config(p, &scratch.snapshot()),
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
        // A bad [[keybinding]] entry leaves the trie on the profile
        // defaults; the report echoes as a diagnostic below.
        let (keymap, keybinding_report) = make_keymap(&service);
        let mut ws = WorkspaceView {
            service: service.clone(),
            theme,
            theme_choice,
            editors: vec![editor],
            win_tree: WinNode::Leaf { id: 0, buf: 0 },
            win_focus: 0,
            next_window_id: 1,
            pane_editors: HashMap::new(),
            histories: HashMap::new(),
            history_order: Vec::new(),
            open_file_stats: HashMap::new(),
            external_reported: HashMap::new(),
            external_prompt_queue: VecDeque::new(),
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
            agenda_menu_selected: None,
            editor_menu_selected: None,
            context_menu_selected: None,
            today_count: 0,
            overdue_count: 0,
            stats_dirty: true,
            clocks_dirty: true,
            agenda_dirty: true,
            running_clocks: Vec::new(),
            last_clocked: None,
            last_chip_minute: None,
            focus_mode: false,
            source_mode: false,
            minibuffer,
            keymap,
            spell_states: HashMap::new(),
            context_popup_custom: false,
            status: None,
            status_chip: None,
            status_error: false,
            status_detail: None,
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
            // Effective pins: sidebar.toml list merged with pinned.txt.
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
            pending_set_effort: false,
            pending_create: None,
            pending_refile: None,
            pending_capture: None,
            pending_quit: false,
            sidebar_scroll: ScrollHandle::new(),
            inspector_scroll: ScrollHandle::new(),
            agenda_scroll: ScrollHandle::new(),
            editor_menu_scroll: ScrollHandle::new(),
            agenda_menu_scroll: ScrollHandle::new(),
            agenda_sb: ScrollbarVis::default(),
            editor_menu_sb: ScrollbarVis::default(),
            sb_drag: None,
            sb_seen_y: [0.0; 2],
            pending_window_state: None,
            saved_window_state: service.window_state(),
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
                        let hits = svc2.search_body(q);
                        let files: Vec<PathBuf> =
                            hits.iter().map(|h| h.entry.file.clone()).collect();
                        let titles = svc2.file_titles(&files);
                        return hits
                            .iter()
                            .zip(titles.iter())
                            .map(|(h, t)| {
                                Candidate::new(
                                    h.entry.title.clone(),
                                    h.snippet.clone(),
                                    Payload::SearchEntry(h.entry.file.clone(), h.offset),
                                )
                                .with_aux(t.clone().unwrap_or_default())
                            })
                            .collect();
                    }
                    let hits = svc2.search_entries(input);
                    let files: Vec<PathBuf> = hits.iter().map(|e| e.file.clone()).collect();
                    let titles = svc2.file_titles(&files);
                    hits.iter()
                        .take(500)
                        .zip(titles.iter())
                        .map(|(e, t)| {
                            Candidate::new(
                                e.title.clone(),
                                e.file
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default(),
                                Payload::SearchEntry(e.file.clone(), e.start),
                            )
                            .with_aux(t.clone().unwrap_or_default())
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
        ws.refresh_stats(cx);
        ws.echo_spell_diagnostics(cx);
        ws.echo_keybinding_report(&keybinding_report, cx);
        // Service event bridge: the service pushes typed events
        // (watcher pump classification, rescan batches, clock
        // changes, protocol URLs) and this task forwards each
        // drained batch to the view. No polling timer is involved
        // in event delivery.
        let event_rx = service.subscribe_events();
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                while let Ok(first) = event_rx.recv().await {
                    let mut batch = vec![first];
                    while let Ok(ev) = event_rx.try_recv() {
                        batch.push(ev);
                    }
                    let _ = this.update(cx, |ws, cx| ws.on_service_events(batch, cx));
                }
            },
        )
        .detach();
        // Housekeeping tick (1s): the jobs the push bus cannot do.
        // Open files outside the watcher root (org_dir) are stat-
        // polled; midnight is a real wall-clock event; the clock
        // chip text ages once a minute (a repaint only — clock
        // state arrives via clocks_dirty and service events);
        // window-state flush piggybacks here and on app quit.
        let svc = service.clone();
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_secs(1))
                        .await;
                    let today = svc.today();
                    // Fallback drain: normally empty (live events
                    // arrive via the bus spawn above); anything a
                    // dead subscription missed is forwarded here.
                    let drained = svc.poll_events();
                    let _ = this.update(cx, |ws, cx| {
                        ws.flush_pending_window_state();
                        // Midnight freshness: the wall-clock date
                        // moved since the last stats refresh, so
                        // counters and the open week re-query even
                        // without any file event.
                        if ws.agenda.stats_date != today {
                            ws.mark_stats_dirty(cx);
                        }
                        // Clock-chip aging: the chip text is
                        // minute-granular and derived at render
                        // time from the stored start, so a repaint
                        // is due only when the wall-clock minute
                        // flips. Clock state itself arrives via
                        // clocks_dirty (editor/agenda paths and
                        // service events), never via this tick.
                        let any_clock =
                            !ws.running_clocks.is_empty()
                                || ws.agenda.sections.iter().any(|s| {
                                    s.hits.iter().any(|h| h.clock_started_minutes.is_some())
                                });
                        if any_clock {
                            let now_min = now_minutes(&ws.service.now());
                            if ws.last_chip_minute != Some(now_min) {
                                ws.last_chip_minute = Some(now_min);
                                cx.notify();
                            }
                        }
                        if !drained.is_empty() {
                            ws.on_service_events(drained, cx);
                        }
                        // Poll fallback for open files outside the
                        // watcher root (org_dir): cheap stat check,
                        // hash verified only when mtime/len changed.
                        ws.poll_open_buffer_files(cx);
                    });
                }
            },
        )
        .detach();
        // Flush a resize that happened within the last poll tick
        // before quitting, so the next launch restores it even when
        // the quit follows the drag immediately.
        let quit_sub = cx.on_app_quit(|ws, _cx| {
            ws.flush_pending_window_state();
            async {}
        });
        ws._subscriptions.push(quit_sub);
        ws
    }

    /// Observe main-window resizes (registered from `main` once the
    /// window exists): each new size becomes the pending state the
    /// housekeeping tick and app quit persist. The subscription
    /// lives in `_subscriptions` for the view's lifetime.
    pub fn install_window_bounds_observer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let sub = cx.observe_window_bounds(window, |ws, window, _cx| {
            ws.note_window_bounds(window);
        });
        self._subscriptions.push(sub);
    }

    /// Record the window's current size as pending. Uses
    /// `window_bounds()` (the bounds a reopen should use): while
    /// maximized/fullscreen it reports the restore size with the
    /// mode as the variant, so a maximized window round-trips as
    /// maximized instead of as a screen-sized windowed one, and a
    /// fullscreen window reopens windowed at its restore size.
    /// Implausible sizes (zero/non-finite, e.g. a minimized report)
    /// are ignored so they cannot replace the last real size.
    fn note_window_bounds(&mut self, window: &Window) {
        let bounds = window.window_bounds();
        let size = bounds.get_bounds().size;
        let state = WindowState {
            width: f32::from(size.width),
            height: f32::from(size.height),
            maximized: matches!(bounds, gpui::WindowBounds::Maximized(_)),
        };
        if state.is_valid() {
            self.pending_window_state = Some(state);
        }
    }

    /// Write the pending window size if it differs from the last
    /// persisted one.
    fn flush_pending_window_state(&mut self) {
        if let Some(state) = self.pending_window_state.take()
            && self.saved_window_state.as_ref() != Some(&state)
        {
            self.service.save_window_state(&state);
            self.saved_window_state = Some(state);
        }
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

    /// Handle one batch of service events with targeted
    /// invalidation: buffers only for paths actually open, the
    /// Files tree only when a created/removed path is visible in
    /// it (one rebuild per batch), stats/agenda/clocks only via
    /// the render-flush dirty flags. A single external change no
    /// longer re-queries the agenda behind a closed panel.
    fn on_service_events(&mut self, events: Vec<ServiceEvent>, cx: &mut Context<Self>) {
        let mut changed: HashSet<PathBuf> = HashSet::new();
        let mut created_or_removed: Vec<PathBuf> = Vec::new();
        let mut removed: Vec<PathBuf> = Vec::new();
        let mut rescanned = false;
        let mut clock_changed = false;
        let mut protocol_urls: Vec<String> = Vec::new();
        for ev in events {
            match ev {
                ServiceEvent::Created(path) => {
                    created_or_removed.push(path.clone());
                    changed.insert(path);
                }
                ServiceEvent::ExternalChange(path) => {
                    changed.insert(path);
                }
                ServiceEvent::Removed(path) => {
                    created_or_removed.push(path.clone());
                    removed.push(path);
                }
                ServiceEvent::ClockChanged(_path) => clock_changed = true,
                ServiceEvent::ProtocolOpen(url) => protocol_urls.push(url),
                ServiceEvent::Rescanned => rescanned = true,
            }
        }
        let mut touched = false;
        // Protocol URLs first, as the old poll tick handled them
        // before file events (a capture may write files itself).
        for url in &protocol_urls {
            self.handle_protocol_url(url, cx);
            touched = true;
        }
        // Buffers: only paths that are actually open (the common
        // case for a rescan backlog is none of them).
        if !changed.is_empty() {
            let mut open: HashSet<PathBuf> = HashSet::new();
            for ed in self.editors.clone() {
                if let Some(p) = ed.read(cx).buffer.path.clone() {
                    open.insert(canon_or(p));
                }
            }
            for path in &changed {
                if open.contains(&canon_or(path.clone())) {
                    self.on_external_change(path, cx);
                    touched = true;
                }
            }
        }
        // Removed status only when the path had a sidebar row.
        for path in &removed {
            let had_row = self.sidebar_rows.iter().any(|row| match row {
                SidebarRow::File(p, _, _) | SidebarRow::Dir(p, _) => {
                    canon_or(p.clone()) == canon_or(path.clone())
                }
            });
            if had_row {
                self.set_status(format!("Removed {}", path.display()), cx);
                touched = true;
            }
        }
        // Files tree: one rebuild per batch, only when a
        // created/removed path is visible under the Org root, or a
        // full rescan happened. ExternalChange never alters the
        // listing. Collapsed directories show no row to update.
        let sidebar_hit = rescanned
            || created_or_removed
                .iter()
                .any(|p| self.sidebar_visible_path(p));
        if sidebar_hit && self.files_mode == FilesMode::Org {
            self.refresh_files();
            touched = true;
        }
        // Index-affecting paths dirty the counters, the panel and
        // the clocks; a clock change only the clocks.
        let org_hit = rescanned
            || changed.iter().chain(removed.iter()).any(|p| event_path_is_org(p));
        if org_hit {
            self.stats_dirty = true;
            self.agenda_dirty = true;
            self.clocks_dirty = true;
            touched = true;
        }
        if clock_changed {
            self.clocks_dirty = true;
            touched = true;
        }
        if touched {
            cx.notify();
        }
    }

    /// Whether `path` would currently have a row in the Org-mode
    /// Files tree: under the root with every ancestor directory
    /// expanded (root-level entries always qualify).
    fn sidebar_visible_path(&self, path: &Path) -> bool {
        if self.files_mode != FilesMode::Org {
            return false;
        }
        let root = canon_or(self.files_root());
        let p = canon_or(path.to_path_buf());
        if !p.starts_with(&root) {
            return false;
        }
        let mut cur = p.parent().map(|d| d.to_path_buf());
        while let Some(dir) = cur {
            if dir == root {
                return true;
            }
            if !self
                .expanded_dirs
                .iter()
                .any(|d| canon_or(d.clone()) == dir)
            {
                return false;
            }
            cur = dir.parent().map(|d| d.to_path_buf());
        }
        false
    }
}

/// Mirror of the service-side Org suffix test, for deciding
/// whether a path event can affect index-driven views.
fn event_path_is_org(p: &Path) -> bool {
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    name.ends_with(".org") || name.ends_with(".org_archive")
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
