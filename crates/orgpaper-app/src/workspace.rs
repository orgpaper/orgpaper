//! Workspace shell: panes, sidebar, inspector, agenda panel, modeline,
//! minibuffer wiring, the Emacs keystroke interceptor and command routing.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    AnyView, App, AppContext, AsyncApp, Context, Entity, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyBinding, KeystrokeEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, Render, ScrollHandle, StatefulInteractiveElement,
    Styled, Subscription, WeakEntity, Window, actions, div, px,
};
use orgpaper_core::agenda::AgendaView;
use orgpaper_core::capture::CaptureCtx;
use orgpaper_core::config::CoreConfig;
use orgpaper_core::date::Date;
use orgpaper_core::link::SearchOption;
use orgpaper_core::model::{Priority, TimestampData};
use orgpaper_core::agenda::AgendaKind;
use orgpaper_service::service::{AgendaHit, FileEntry, ServiceEvent};
use orgpaper_service::{OrgService, ThemeChoice};

use crate::buffer::Buffer;
use crate::editor::EditorView;
use crate::keymap::{Chord, Cmd, KeyOutcome, Keymap, normalize};
use crate::minibuffer::{Candidate, MiniMode, MinibufferView, Payload};
use crate::theme::{Theme, space};

actions!(workspace_app, [QuitApp]);

pub fn bind_app_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("cmd-q", QuitApp, None)]);
}

/// Agenda panel tabs (keys a / t / n while focused).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgendaTab {
    /// Week agenda (`a`).
    Agenda,
    /// Global TODO list (`t`).
    Todos,
    /// Week agenda + global TODO list (`n`).
    Combined,
}

impl AgendaTab {
    fn label(self) -> &'static str {
        match self {
            AgendaTab::Agenda => "Agenda",
            AgendaTab::Todos => "TODOs",
            AgendaTab::Combined => "Agenda + TODOs",
        }
    }

    fn key(self) -> &'static str {
        match self {
            AgendaTab::Agenda => "a",
            AgendaTab::Todos => "t",
            AgendaTab::Combined => "n",
        }
    }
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

fn weekday_name(d: Date) -> &'static str {
    match d.weekday() {
        orgpaper_core::date::Weekday::Mon => "Monday",
        orgpaper_core::date::Weekday::Tue => "Tuesday",
        orgpaper_core::date::Weekday::Wed => "Wednesday",
        orgpaper_core::date::Weekday::Thu => "Thursday",
        orgpaper_core::date::Weekday::Fri => "Friday",
        orgpaper_core::date::Weekday::Sat => "Saturday",
        orgpaper_core::date::Weekday::Sun => "Sunday",
    }
}

fn weekday_abbr(d: Date) -> &'static str {
    match d.weekday() {
        orgpaper_core::date::Weekday::Mon => "Mon",
        orgpaper_core::date::Weekday::Tue => "Tue",
        orgpaper_core::date::Weekday::Wed => "Wed",
        orgpaper_core::date::Weekday::Thu => "Thu",
        orgpaper_core::date::Weekday::Fri => "Fri",
        orgpaper_core::date::Weekday::Sat => "Sat",
        orgpaper_core::date::Weekday::Sun => "Sun",
    }
}

const MONTH_NAMES: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorMenuAction {
    Wrap(&'static str),
    InsertHeading,
    InsertTask,
    InsertCheckbox,
    InsertListItem,
    InsertLink,
    InsertTimestamp,
    InsertHr,
    InsertSrc,
    InsertTable,
    CycleTodo,
    ClockToggle,
    FoldToggle,
    TableRecalc,
    TableInsertRow,
    TableDeleteRow,
    TableInsertColumn,
    TableDeleteColumn,
    Cut,
    Copy,
    Paste,
    SourceToggle,
}

/// Which Emacs repeat map is active in repeat-mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepeatKind {
    /// resize-window-repeat-map: ^ } { - v
    Resize,
    /// other-window-repeat-map: o O
    OtherWindow,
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
    prompts: std::collections::VecDeque<String>,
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

/// Window tree (Emacs frame model): leaves are windows showing a
/// buffer (the same buffer may appear in several leaves), internal
/// nodes split side-by-side (`horizontal`) or stacked. Sizes are
/// flex-grow weights.
#[derive(Debug, Clone)]
enum WinNode {
    Leaf { id: usize, buf: usize },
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
        WinNode::Split { children, .. } => {
            children.iter().find_map(|(c, _)| leaf_buf_of(c, id))
        }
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
fn split_leaf(node: &mut WinNode, id: usize, horizontal: bool, new_buf: usize, new_id: usize) -> bool {
    match node {
        WinNode::Leaf { id: lid, buf } if *lid == id => {
            let old = WinNode::Leaf { id: *lid, buf: *buf };
            let new_leaf = WinNode::Leaf { id: new_id, buf: new_buf };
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
                    if let WinNode::Leaf {
                        id: lid,
                        buf: lb,
                    } = children[i].0
                    {
                        if lid == id {
                            let w = children[i].1;
                            let old = WinNode::Leaf { id: lid, buf: lb };
                            children[i] = (old, w / 2.0);
                            children.insert(
                                i + 1,
                                (WinNode::Leaf { id: new_id, buf: new_buf }, w / 2.0),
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
            if let Some(pos) = children.iter().position(|(c, _)| {
                matches!(c, WinNode::Leaf { id: lid, .. } if *lid == id)
            }) {
                children.remove(pos);
            } else if !children
                .iter_mut()
                .any(|(c, _)| remove_leaf(c, id))
            {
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
    next_buffer_id: usize,
    sidebar_open: bool,
    sidebar_width: f32,
    inspector_open: bool,
    inspector_width: f32,
    agenda_open: bool,
    agenda_height: f32,
    agenda_tab: AgendaTab,
    agenda_date: Date,
    /// Date the agenda view was opened at (for ==>/ <== / == marks).
    agenda_origin: Date,
    agenda_shifted: bool,
    agenda_selected: usize,
    agenda_focused: bool,
    agenda_tag_filter: Option<String>,
    agenda_week_hits: Vec<AgendaHit>,
    agenda_todo_hits: Vec<AgendaHit>,
    today_count: usize,
    overdue_count: usize,
    focus_mode: bool,
    source_mode: bool,
    minibuffer: Entity<MinibufferView>,
    keymap: Keymap,
    status: Option<String>,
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
    pinned: Vec<PathBuf>,
    recent: Vec<PathBuf>,
    buffers_open: bool,
    tags_open: bool,
    recent_open: bool,
    context_menu: Option<(PathBuf, Point<Pixels>)>,
    editor_menu: Option<(Point<Pixels>, Vec<(String, EditorMenuAction)>)>,
    last_window_title: String,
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
    _subscriptions: Vec<Subscription>,
}

impl WorkspaceView {
    pub fn new(service: Arc<OrgService>, cx: &mut Context<Self>) -> WorkspaceView {
        let theme_choice = service.config().theme;
        let theme = Theme::resolve(theme_choice, false);
        let core_cfg = service.core_config().clone();
        let scratch = match &service.config().startup_doc {
            Some(p) => match service.read_file(p) {
                Ok((text, hash)) => Buffer::from_file(0, canon_or(p.clone()), text, hash),
                Err(_) => Buffer::new_scratch(0),
            },
            None => Buffer::new_scratch(0),
        };
        let editor = cx.new(|ec| {
            let mut e = EditorView::new(scratch, service.clone(), theme, ec);
            e.set_core_config(core_cfg.clone());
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
            next_buffer_id: 1,
            sidebar_open: true,
            sidebar_width: 264.0,
            inspector_open: false,
            inspector_width: 288.0,
            agenda_open: false,
            agenda_height: 260.0,
            agenda_tab: AgendaTab::Agenda,
            agenda_date: service.today(),
            agenda_origin: service.today(),
            agenda_shifted: false,
            agenda_selected: 0,
            agenda_focused: false,
            agenda_tag_filter: None,
            agenda_week_hits: Vec::new(),
            agenda_todo_hits: Vec::new(),
            today_count: 0,
            overdue_count: 0,
            focus_mode: false,
            source_mode: false,
            minibuffer,
            keymap: Keymap::new_with_agenda_key(crate::keymap::parse_key_seq(
                &service.config().agenda_key,
            )),
            status: None,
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
            pinned: service.config().pinned_docs.clone(),
            recent: Vec::new(),
            // Buffers (like Pinned) start expanded.
            buffers_open: true,
            tags_open: false,
            recent_open: false,
            context_menu: None,
            editor_menu: None,
            last_window_title: "Org Paper".to_string(),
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
            _subscriptions: Vec::new(),
        };
        ws.wire_all_editors(cx);
        ws.apply_line_numbers(cx);
        ws.rebuild_sidebar_rows();
        ws.refresh_stats();
        // Service event bridge: poll the watcher on a timer.
        let svc = service.clone();
        cx.spawn(
            async move |this: WeakEntity<WorkspaceView>, cx: &mut AsyncApp| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    let events = svc.poll_events();
                    if events.is_empty() {
                        continue;
                    }
                    let _ = this.update(cx, |ws, cx| ws.on_service_events(events, cx));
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
            let on = global
                || self.line_numbers_local.get(&win).copied().unwrap_or(false);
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
        let core_cfg = self.service.core_config().clone();
        let source = self.source_mode;
        let entity = cx.new(|ec| {
            let mut e = EditorView::new(buffer, service, theme, ec);
            e.set_core_config(core_cfg);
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
        if ks.modifiers.control && !ks.modifiers.alt && ks.key == "g" {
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
                        ws.status_since = None;
                        cx.notify();
                    }
                });
            },
        )
        .detach();
        cx.notify();
    }

    fn saved_path_is_init(&self, path: &Path) -> bool {
        canon_or(path.to_path_buf()) == canon_or(self.service.locations().init_file.clone())
    }

    /// When the saved buffer is the settings file, reload config and
    /// re-apply theme/core/pinned live. Other paths are a no-op here.
    fn after_saved_path(&mut self, path: Option<&Path>, cx: &mut Context<Self>) {
        let Some(path) = path else { return };
        if !self.saved_path_is_init(path) {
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
                for ed in self.all_editor_entities() {
                    ed.update(cx, |e, _| {
                        e.set_theme(theme);
                        e.set_core_config(core.clone());
                    });
                }
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.set_theme(theme);
                    mcx.notify();
                });
                self.pinned = cfg.pinned_docs.clone();
                self.line_numbers_global = cfg.line_numbers;
                self.apply_line_numbers(cx);
                self.keymap = Keymap::new_with_agenda_key(crate::keymap::parse_key_seq(
                    &cfg.agenda_key,
                ));
                self.refresh_files();
                self.refresh_stats();
                self.set_status("Settings applied", cx);
            }
            Err(e) => self.set_status(format!("Settings error: {e}"), cx),
        }
    }

    // -- files / buffers -------------------------------------------------------

    fn ancestors_expanded(&self, path: &Path) -> bool {
        let org_dir = canon_or(self.service.config().org_dir.clone());
        let path = canon_or(path.to_path_buf());
        let Ok(rel) = path.strip_prefix(&org_dir) else {
            return true;
        };
        let comps: Vec<_> = rel.components().collect();
        let mut cur = org_dir;
        for comp in &comps[..comps.len().saturating_sub(1)] {
            cur.push(comp.as_os_str());
            if !self.expanded_dirs.contains(&cur) {
                return false;
            }
        }
        true
    }

    fn rebuild_sidebar_rows(&mut self) {
        let org_dir = crate::workspace::canon_or(self.service.config().org_dir.clone());
        // Merge files and (possibly empty) directories in path order so
        // parents always precede their children.
        let mut entries: Vec<(PathBuf, bool)> = Vec::new(); // (path, is_file)
        for f in &self.files {
            entries.push((canon_or(f.path.clone()), true));
        }
        for d in self.service.list_dirs() {
            entries.push((canon_or(d), false));
        }
        // Files may imply intermediate dirs not reported separately;
        // add those too.
        let mut implied: HashSet<PathBuf> = HashSet::new();
        for (p, is_file) in &entries {
            if !is_file {
                continue;
            }
            if let Ok(rel) = p.strip_prefix(&org_dir) {
                let mut cur = org_dir.clone();
                let parts: Vec<_> = rel.components().collect();
                for comp in &parts[..parts.len().saturating_sub(1)] {
                    cur.push(comp.as_os_str());
                    implied.insert(cur.clone());
                }
            }
        }
        for d in implied {
            entries.push((d, false));
        }
        entries.sort();
        entries.dedup();
        let mut rows: Vec<SidebarRow> = Vec::new();
        let mut seen_dirs: HashSet<PathBuf> = HashSet::new();
        for (path, is_file) in entries {
            let relative = path.strip_prefix(&org_dir).unwrap_or(&path);
            let n = relative.components().count();
            if is_file {
                let is_org = is_org_path(&path);
                rows.push(SidebarRow::File(path, n.saturating_sub(1), is_org));
            } else if seen_dirs.insert(path.clone()) {
                rows.push(SidebarRow::Dir(path, n.saturating_sub(1)));
            }
        }
        self.sidebar_rows = rows;
    }

    fn refresh_files(&mut self) {
        self.files = self.service.list_files();
        self.rebuild_sidebar_rows();
    }

    fn refresh_stats(&mut self) {
        let today = self.service.today();
        let hits = self.service.agenda(AgendaView::Today, today);
        self.today_count = hits.len();
        self.overdue_count = hits.iter().filter(|h| h.date < today).count();
        self.refresh_agenda_hits();
    }

    fn refresh_agenda_hits(&mut self) {
        let today = self.service.today();
        let monday = monday_of(self.agenda_date);
        let mut week = self
            .service
            .agenda(AgendaView::Week { start: monday }, today);
        let mut todos = self.service.agenda(AgendaView::All, today);
        if let Some(tag) = &self.agenda_tag_filter {
            let keep = |h: &AgendaHit| {
                h.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
            };
            week.retain(keep);
            todos.retain(keep);
        }
        self.agenda_week_hits = week;
        self.agenda_todo_hits = todos;
        let n = self.agenda_selectable_count();
        if self.agenda_selected >= n {
            self.agenda_selected = n.saturating_sub(1);
        }
    }

    /// Number of selectable entry lines in the current tab.
    fn agenda_selectable_count(&self) -> usize {
        match self.agenda_tab {
            AgendaTab::Agenda => self.agenda_week_hits.len(),
            AgendaTab::Todos => self.agenda_todo_hits.len(),
            AgendaTab::Combined => {
                self.agenda_week_hits.len() + self.agenda_todo_hits.len()
            }
        }
    }

    fn agenda_selected_hit(&self) -> Option<AgendaHit> {
        let idx = self.agenda_selected;
        match self.agenda_tab {
            AgendaTab::Agenda => self.agenda_week_hits.get(idx).cloned(),
            AgendaTab::Todos => self.agenda_todo_hits.get(idx).cloned(),
            AgendaTab::Combined => {
                let w = self.agenda_week_hits.len();
                if idx < w {
                    self.agenda_week_hits.get(idx).cloned()
                } else {
                    self.agenda_todo_hits.get(idx - w).cloned()
                }
            }
        }
    }

    /// RET/TAB on the selected agenda line: open its entry in the
    /// focused editor window. RET hides the agenda; TAB keeps it.
    fn agenda_open_selected(
        &mut self,
        hide_agenda: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hit) = self.agenda_selected_hit() else {
            return;
        };
        self.open_file_replace(&hit.entry_ref.file, None, cx);
        let start = hit.entry_ref.start;
        let ed = self.focused_editor();
        ed.update(cx, |e, ecx| {
            e.buffer.collapse(start.min(e.buffer.text.len()));
            ecx.notify();
        });
        if hide_agenda {
            self.agenda_open = false;
        }
        self.agenda_focused = false;
        self.focus_editor_view(window, cx);
        cx.notify();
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
        let (text, hash) = self.service.read_file(canon)?;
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
    fn split_focused_with(&mut self, horizontal: bool, buf_idx: usize, cx: &mut Context<Self>) -> Option<usize> {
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
        if let Some(off) = target {
            self.focused_editor().update(cx, |e, ecx| {
                e.buffer.collapse(off);
                ecx.notify();
            });
        }
    }

    /// Open a file by replacing the focused window's buffer (plain click /
    /// FindFile semantics). The replaced buffer stays in the buffer list.
    /// Falls back to a new window when the focused buffer is dirty.
    pub fn open_file_replace(
        &mut self,
        path: &Path,
        search: Option<SearchOption>,
        cx: &mut Context<Self>,
    ) {
        let canon = canon_or(path.to_path_buf());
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
        let focused_dirty = {
            let b = &self.editors[self.focused_buffer_idx()].read(cx).buffer;
            b.is_dirty() && !b.is_scratch()
        };
        if focused_dirty {
            self.display_buffer(buf_idx, cx);
        } else {
            let win = self.focused_leaf();
            self.set_leaf_buffer(win, buf_idx);
            self.win_focus = win;
            self.ensure_pane_editors(cx);
        }
        self.jump_to_search(&search, cx);
        self.expand_dirs_to(&canon);
        self.touch_recent(canon);
        self.refresh_stats();
        cx.notify();
    }

    fn expand_dirs_to(&mut self, path: &Path) {
        let org_dir = canon_or(self.service.config().org_dir.clone());
        let path = canon_or(path.to_path_buf());
        let mut cur = org_dir.clone();
        if let Ok(rel) = path.strip_prefix(&org_dir) {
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
        self.agenda_focused = false;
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

    fn save_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        if ed.read(cx).buffer.path.is_none() {
            self.open_find_file(MiniMode::SaveAs, "Save to file: ", window, cx);
            return;
        }
        let saved_path = ed.read(cx).buffer.path.clone();
        let saved_bid = ed.read(cx).buffer.id;
        match ed.update(cx, |e, _| e.save()) {
            Ok(hash) => {
                if let Some(h) = hash {
                    self.sync_buffer_saved(saved_bid, h, cx);
                }
                if saved_path
                    .as_deref()
                    .map(|p| self.saved_path_is_init(p))
                    .unwrap_or(false)
                {
                    self.after_saved_path(saved_path.as_deref(), cx);
                } else {
                    self.set_status("Saved", cx);
                }
            }
            Err(e) => {
                self.set_status(e, cx);
            }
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
        self.minibuffer.update(cx, |mb, mcx| {
            mb.open(mode, prompt.to_string(), candidates, window, mcx);
        });
    }

    fn close_minibuffer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.minibuffer.update(cx, |mb, mcx| mb.close(mcx));
        self.pending_inspector = None;
        self.pending_create = None;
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

    /// Expand `dir` and every ancestor up to the org root in the tree.
    fn expand_dir_chain(&mut self, dir: &Path) {
        let org_dir = canon_or(self.service.config().org_dir.clone());
        let mut cur = canon_or(dir.to_path_buf());
        loop {
            self.expanded_dirs.insert(cur.clone());
            if cur == org_dir {
                break;
            }
            match cur.parent() {
                Some(p) if p.starts_with(&org_dir) => cur = p.to_path_buf(),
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
        let cands = vec![
            Candidate::new(
                "(s)ave",
                "save modified buffers",
                Payload::Confirm("s".into()),
            ),
            Candidate::new("(d)iscard", "discard changes", Payload::Confirm("d".into())),
            Candidate::new("(c)ancel", "cancel", Payload::Confirm("c".into())),
        ];
        let _ = action;
        self.open_minibuffer(MiniMode::Confirm, prompt, cands, window, cx);
    }

    fn file_candidates(&self, dir: &Path) -> Vec<Candidate> {
        // Index paths are canonical while config paths may go through
        // symlinks (~/org -> ~/Cloud/Dropbox/org): compare canonical.
        let dir = canon_or(dir.to_path_buf());
        let org_dir = canon_or(self.service.config().org_dir.clone());
        let mut out = Vec::new();
        let mut subdirs: HashSet<PathBuf> = HashSet::new();
        for f in &self.files {
            let fpath = canon_or(f.path.clone());
            if fpath.parent() == Some(dir.as_path()) {
                let rel = fpath
                    .strip_prefix(&org_dir)
                    .unwrap_or(&fpath)
                    .display()
                    .to_string();
                // "path · #+TITLE:" — fuzzy filtering matches both.
                let rel = match self.service.file_title(&fpath) {
                    Some(title) => format!("{rel} · {title}"),
                    None => rel,
                };
                out.push(Candidate::new(
                    rel,
                    if f.is_org {
                        "Org file".to_string()
                    } else {
                        "external".to_string()
                    },
                    Payload::FilePath(fpath.clone()),
                ));
            }
            if fpath.starts_with(&dir) {
                if let Ok(rel) = fpath.strip_prefix(&dir) {
                    if let Some(first) = rel.components().next() {
                        if rel.components().count() > 1 {
                            subdirs.insert(dir.join(first.as_os_str()));
                        }
                    }
                }
            }
        }
        // Empty directories (no files inside) from the service listing.
        for d in self.service.list_dirs() {
            let d = canon_or(d);
            if d.parent() == Some(dir.as_path()) {
                subdirs.insert(d);
            }
        }
        for d in subdirs {
            let name = format!(
                "{}/",
                d.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            );
            out.push(Candidate::new(name, "directory", Payload::DirPath(d)));
        }
        // Parent directory (".." jumps up, like Emacs complete-path).
        let org_root = canon_or(org_dir.clone());
        let dir_c = canon_or(dir.to_path_buf());
        if dir_c != org_root {
            if let Some(parent) = dir_c.parent() {
                out.push(Candidate::new(
                    "../",
                    "parent directory",
                    Payload::DirPath(parent.to_path_buf()),
                ));
            }
        }
        out.sort_by(|a, b| a.title.cmp(&b.title));
        out
    }

    fn open_find_file(
        &mut self,
        mode: MiniMode,
        prompt: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let org_dir = self.service.config().org_dir.clone();
        let cands = self.file_candidates(&org_dir);
        self.open_minibuffer(mode, prompt, cands, window, cx);
    }

    fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Emacs-style: title is the command name (find-file), the
        // annotation carries the description and its keybinding.
        use crate::keymap::{chord_display, cmd_info};
        let mut seen: Vec<Cmd> = Vec::new();
        let mut cands: Vec<Candidate> = Vec::new();
        for (seq, cmd) in self.keymap.bindings_list() {
            if seen.contains(&cmd) {
                continue;
            }
            seen.push(cmd);
            let keys = seq
                .iter()
                .map(chord_display)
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
            "search-entries",
            "Search entries by heading",
            Payload::Command("search-entries".to_string()),
        ));
        for cmd in [Cmd::LineNumberMode, Cmd::GlobalLineNumberMode] {
            let (name, desc) = cmd_info(cmd);
            cands.push(Candidate::new(
                name,
                desc,
                Payload::Command(name.to_string()),
            ));
        }
        cands.sort_by(|a, b| a.title.cmp(&b.title));
        self.open_minibuffer(MiniMode::Palette, "M-x ", cands, window, cx);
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
        let entries = self.service.all_entries();
        let cands: Vec<Candidate> = entries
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
            "Search entries: ",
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
                Candidate::new(
                    t.name.clone(),
                    format!("C-c {}", t.key),
                    Payload::CaptureKey(t.key.clone()),
                )
            })
            .collect();
        if cands.is_empty() {
            self.set_status(
                "No capture templates configured (see init.org)",
                cx,
            );
            return;
        }
        self.open_minibuffer(MiniMode::Capture, "Capture: ", cands, window, cx);
    }

    fn capture_ctx(&self, cx: &mut Context<Self>) -> CaptureCtx {
        let ed = self.focused_editor();
        let (a, b) = ed.read(cx).buffer.selection_range();
        CaptureCtx {
            now: Some(self.service.now_datetime()),
            initial: ed.read(cx).buffer.text[a..b].to_string(),
            annotation: String::new(),
            link: None,
            file: ed.read(cx).buffer.path.clone(),
            user: std::env::var("USER").unwrap_or_default(),
            clocked_title: None,
            kill_ring_head: None,
            clipboard: None,
            prompt_answers: Default::default(),
        }
    }

    fn capture_prompt_label(prompt: &str) -> String {
        if prompt == "Date" {
            "Date (YYYY-MM-DD): ".to_string()
        } else {
            format!("{prompt}: ")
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
        let entries = orgpaper_core::model::parse_entries(&text, &path, &self.service.core_config());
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
                self.set_status(
                    format!("Cannot parse date {value:?} (use YYYY-MM-DD, today, +1w, or empty)"),
                    cx,
                );
                return;
            }
        };
        use orgcst::SlotPatch;
        let (sched, dead, closed) = match which {
            WhichPlanning::Scheduled => (slot, SlotPatch::Keep, SlotPatch::Keep),
            WhichPlanning::Deadline => (SlotPatch::Keep, slot, SlotPatch::Keep),
        };
        match orgpaper_core::ops::set_planning(
            &text,
            &self.service.core_config(),
            start,
            sched,
            dead,
            closed,
        ) {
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
            Cmd::SwitchBuffer => self.open_buffer_switcher(window, cx),
            Cmd::KillBuffer => self.kill_focused(window, cx),
            Cmd::Quit => self.request_quit(window, cx),
            Cmd::CommandPalette => self.open_palette(window, cx),
            Cmd::CycleTodo => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.cycle_todo_at_caret(ecx));
                self.refresh_stats();
            }
            Cmd::ClockToggle => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.clock_toggle_at_caret(ecx));
            }
            Cmd::InspectorScheduled => {
                self.pending_inspector = Some(WhichPlanning::Scheduled);
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.open(
                        MiniMode::TextPrompt,
                        "Scheduled (YYYY-MM-DD / today / +1w / empty clears): ",
                        Vec::new(),
                        window,
                        mcx,
                    );
                });
            }
            Cmd::InspectorDeadline => {
                self.pending_inspector = Some(WhichPlanning::Deadline);
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.open(
                        MiniMode::TextPrompt,
                        "Deadline (YYYY-MM-DD / today / +1w / empty clears): ",
                        Vec::new(),
                        window,
                        mcx,
                    );
                });
            }
            Cmd::AgendaToggle => {
                self.agenda_open = !self.agenda_open;
                if self.agenda_open {
                    self.agenda_focused = true;
                    self.agenda_origin = self.service.today();
                    self.agenda_date = self.agenda_origin;
                    self.agenda_shifted = false;
                    self.refresh_stats();
                } else {
                    self.agenda_focused = false;
                    self.focus_editor_view(window, cx);
                }
                cx.notify();
            }
            Cmd::Save => self.save_focused(window, cx),
            Cmd::Undo => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.do_undo(ecx));
            }
            Cmd::Redo => {
                let ed = self.focused_editor();
                ed.update(cx, |e, ecx| e.do_redo(ecx));
            }
            Cmd::Abort => {
                if self.agenda_focused && self.agenda_open {
                    self.agenda_open = false;
                    self.agenda_focused = false;
                    self.focus_editor_view(window, cx);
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
                self.focus_window_by(1, window, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::OtherWindow);
            }
            Cmd::PrevBuffer => {
                self.focus_window_by(-1, window, cx);
                self.repeat_mode = true;
                self.repeat_cmd = Some(cmd);
                self.repeat_kind = Some(RepeatKind::OtherWindow);
            }
            Cmd::Capture => self.open_capture_picker(window, cx),
            Cmd::Refile => self.do_refile_start(window, cx),
            Cmd::Archive => self.do_archive(cx),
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
        }
    }

    fn command_by_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Emacs command names (see `cmd_info` in keymap) plus legacy
        // palette ids as aliases.
        let cmd = match name {
            "find-file" | "open-file" => Some(Cmd::OpenFile),
            "switch-to-buffer" | "switch-buffer" => Some(Cmd::SwitchBuffer),
            "kill-buffer" => Some(Cmd::KillBuffer),
            "kill-emacs" | "quit" => Some(Cmd::Quit),
            "execute-extended-command" => Some(Cmd::CommandPalette),
            "org-todo" | "cycle-todo" => Some(Cmd::CycleTodo),
            "org-clock-in-out" | "clock" => Some(Cmd::ClockToggle),
            "org-schedule" => Some(Cmd::InspectorScheduled),
            "org-deadline" => Some(Cmd::InspectorDeadline),
            "org-agenda" | "agenda" => Some(Cmd::AgendaToggle),
            "save-buffer" | "save" => Some(Cmd::Save),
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
            "line-number-mode" => Some(Cmd::LineNumberMode),
            "global-line-number-mode" => Some(Cmd::GlobalLineNumberMode),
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

    fn handle_minibuffer_accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.minibuffer.read(cx).state.mode;
        let input = self.minibuffer.read(cx).state.input.clone();
        // Confirm mode: single-key answers.
        if mode == MiniMode::Confirm {
            let ch = input.trim().to_lowercase();
            let answer = if ["s", "d", "c", "y", "n"].contains(&ch.as_str()) {
                ch.clone()
            } else {
                match self.minibuffer.read(cx).state.selected_candidate() {
                    Some(c) => match &c.payload {
                        Payload::Confirm(s) => s.clone(),
                        _ => "c".to_string(),
                    },
                    None => "c".to_string(),
                }
            };
            self.close_minibuffer(window, cx);
            match answer.as_str() {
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
        if mode == MiniMode::TextPrompt {
            // Take pending-create before close clears it.
            let create_parent = self.pending_create.take();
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
            if let Some(mut pc) = self.pending_capture.take() {
                let prompt = pc.prompts.pop_front().unwrap_or_default();
                let mut answer = input.trim().to_string();
                if prompt == "Date" && !answer.is_empty() {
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
                    pc.ctx.prompt_answers.insert(prompt, answer);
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
        // File/directory payloads get path-completion behavior.
        let payload = self.minibuffer.read(cx).state.accept();
        match payload {
            Some(Payload::DirPath(dir)) => {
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
            Some(Payload::FilePath(path)) => {
                self.close_minibuffer(window, cx);
                if mode == MiniMode::SaveAs {
                    self.do_save_as(&path, cx);
                } else if self.pending_refile.is_some() {
                    if let Some((src, start, _)) = self.pending_refile.take() {
                        self.pending_refile = Some((src, start, path.clone()));
                        self.minibuffer.update(cx, |mb, mcx| {
                            mb.open(
                                MiniMode::TextPrompt,
                                "Refile under heading (empty = end of file): ",
                                Vec::new(),
                                window,
                                mcx,
                            );
                        });
                    }
                } else if path.is_dir() {
                    self.open_find_file(MiniMode::FindFile, "Find file: ", window, cx);
                } else if crate::workspace::is_org_path(&path) {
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
            Some(Payload::Confirm(_)) => {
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
                        self.do_save_as(&p, cx);
                    } else {
                        self.open_file_replace(&p, None, cx);
                        self.focus_editor_view(window, cx);
                    }
                }
            }
        }
    }

    fn do_save_as(&mut self, path: &Path, cx: &mut Context<Self>) {
        let ed = self.focused_editor();
        ed.update(cx, |e, ecx| {
            let text = e.buffer.text.clone();
            match self.service.write_file(path, &text, None) {
                Ok(hash) => {
                    e.buffer.path = Some(crate::workspace::canon_or(path.to_path_buf()));
                    e.buffer.mark_saved(hash);
                }
                Err(err) => {
                    self.status = Some(err.to_string());
                }
            }
            ecx.notify();
        });
        self.touch_recent(crate::workspace::canon_or(path.to_path_buf()));
        self.refresh_files();
        self.set_status(format!("Saved {}", path.display()), cx);
    }

    pub fn toggle_source_mode(&mut self, cx: &mut Context<Self>) {
        self.source_mode = !self.source_mode;
        let on = self.source_mode;
        for ed in self.all_editor_entities() {
            ed.update(cx, |e, ecx| e.set_source_mode(on, ecx));
        }
        cx.notify();
    }

    pub fn open_editor_context_menu(
        &mut self,
        pos: Point<Pixels>,
        buffer_id: usize,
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
        let ed = self.focused_editor();
        let (sel_a, sel_b) = ed.read(cx).buffer.selection_range();
        let has_sel = sel_a < sel_b;
        let caret = ed.read(cx).buffer.cursor();
        let mut items: Vec<(String, EditorMenuAction)> = Vec::new();
        if has_sel {
            for m in ["*", "/", "_", "+", "~", "="] {
                items.push((format!("Wrap in {m}…{m}"), EditorMenuAction::Wrap(m)));
            }
        }
        // Inside a table the document insert items would corrupt the
        // grid — offer table operations only.
        let in_table = ed.update(cx, |e, _| e.table_at_caret()).is_some();
        if !in_table {
            items.push(("Heading".into(), EditorMenuAction::InsertHeading));
            items.push(("Task".into(), EditorMenuAction::InsertTask));
            items.push(("List item".into(), EditorMenuAction::InsertListItem));
            items.push(("Checkbox item".into(), EditorMenuAction::InsertCheckbox));
            items.push(("Link".into(), EditorMenuAction::InsertLink));
            items.push(("Timestamp".into(), EditorMenuAction::InsertTimestamp));
            items.push(("Horizontal rule".into(), EditorMenuAction::InsertHr));
            items.push(("Source block".into(), EditorMenuAction::InsertSrc));
            items.push(("Table".into(), EditorMenuAction::InsertTable));
            if ed.update(cx, |e, _| e.entry_start_at(caret)).is_some() {
                items.push(("Cycle TODO".into(), EditorMenuAction::CycleTodo));
                items.push(("Clock in/out".into(), EditorMenuAction::ClockToggle));
                items.push(("Fold/unfold".into(), EditorMenuAction::FoldToggle));
            }
        }
        if in_table {
            // No explicit align item: structural edits auto-align.
            items.push(("Table: recalculate".into(), EditorMenuAction::TableRecalc));
            items.push((
                "Table: insert row below".into(),
                EditorMenuAction::TableInsertRow,
            ));
            items.push(("Table: delete row".into(), EditorMenuAction::TableDeleteRow));
            items.push((
                "Table: insert column right".into(),
                EditorMenuAction::TableInsertColumn,
            ));
            items.push((
                "Table: delete column".into(),
                EditorMenuAction::TableDeleteColumn,
            ));
        }
        if has_sel {
            items.push(("Cut".into(), EditorMenuAction::Cut));
            items.push(("Copy".into(), EditorMenuAction::Copy));
        }
        items.push(("Paste".into(), EditorMenuAction::Paste));
        items.push((
            if self.source_mode {
                "Preview (hide markup)".into()
            } else {
                "Source (show markup)".into()
            },
            EditorMenuAction::SourceToggle,
        ));
        self.editor_menu = Some((pos, items));
        cx.notify();
    }

    fn exec_editor_menu_action(
        &mut self,
        action: EditorMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor_menu = None;
        let ed = self.focused_editor();
        match action {
            EditorMenuAction::Wrap(m) => {
                ed.update(cx, |e, ecx| {
                    let (a, b) = e.buffer.selection_range();
                    if a < b {
                        let sel = e.buffer.text[a..b].to_string();
                        e.buffer.replace_range(
                            a,
                            b,
                            &format!("{m}{sel}{m}"),
                            crate::buffer::Group::New,
                        );
                        e.buffer.anchor = a + m.len();
                        e.buffer.head = b + m.len();
                    }
                    ecx.notify();
                });
            }
            EditorMenuAction::InsertHeading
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
                        EditorMenuAction::InsertLink => {
                            insert(e, "[[]]", 2, crate::buffer::Group::New);
                        }
                        EditorMenuAction::InsertTimestamp => {
                            let stamp = now.stamp(true);
                            insert(e, &stamp, stamp.len(), crate::buffer::Group::New);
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
                            insert(
                                e,
                                "\n|  |  |\n|---+---|\n|  |  |\n",
                                4,
                                crate::buffer::Group::New,
                            );
                        }
                        _ => unreachable!(),
                    }
                    ecx.notify();
                });
            }
            EditorMenuAction::CycleTodo => {
                ed.update(cx, |e, ecx| e.cycle_todo_at_caret(ecx));
                self.refresh_stats();
            }
            EditorMenuAction::ClockToggle => {
                ed.update(cx, |e, ecx| e.clock_toggle_at_caret(ecx));
            }
            EditorMenuAction::FoldToggle => {
                ed.update(cx, |e, ecx| e.toggle_fold_at_caret(ecx));
            }
            EditorMenuAction::TableRecalc
            | EditorMenuAction::TableInsertRow
            | EditorMenuAction::TableDeleteRow
            | EditorMenuAction::TableInsertColumn
            | EditorMenuAction::TableDeleteColumn => {
                let found = ed.update(cx, |e, _| e.table_at_caret());
                if let Some((table_start, row)) = found {
                    let cfg = self.service.core_config().clone();
                    let text = ed.read(cx).buffer.text.clone();
                    let result = match action {
                        EditorMenuAction::TableInsertColumn
                        | EditorMenuAction::TableDeleteColumn => {
                            let col = ed
                                .update(cx, |e, _| e.table_cell_at_caret())
                                .map(|(_, _, c, _)| c)
                                .unwrap_or(0);
                            let r = if matches!(action, EditorMenuAction::TableInsertColumn) {
                                orgpaper_core::table::insert_column(&text, &cfg, table_start, col + 1)
                            } else {
                                orgpaper_core::table::delete_column(&text, &cfg, table_start, col)
                            };
                            r.map(|e| e.text).map_err(|e| e.to_string())
                        }
                        EditorMenuAction::TableRecalc => {
                            match orgpaper_core::table::recalc_table(&text, &cfg, table_start) {
                                Ok(out) => {
                                    if !out.warnings.is_empty() {
                                        self.status = Some(out.warnings.join("; "));
                                    }
                                    Ok(out.edited.text)
                                }
                                Err(e) => Err(e.to_string()),
                            }
                        }
                        EditorMenuAction::TableInsertRow => {
                            let cols = ed.update(cx, |e, _| {
                                e.table_grid_pub(table_start).map(|g| g.cols).unwrap_or(2)
                            });
                            orgpaper_core::table::insert_row(
                                &text,
                                &cfg,
                                table_start,
                                Some(row),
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
            EditorMenuAction::SourceToggle => self.toggle_source_mode(cx),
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
        // Minibuffer keys first.
        if self.minibuffer.read(cx).is_open() {
            let mode = self.minibuffer.read(cx).state.mode;
            match ks.key.as_str() {
                "escape" => {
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
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.state.move_selection(-1);
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                "down" => {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.state.move_selection(1);
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
            if let Some(chord) = normalize(ks) {
                if chord == Chord::ctrl("g") {
                    self.close_minibuffer(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if chord == Chord::ctrl("n") {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.state.move_selection(1);
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                if chord == Chord::ctrl("p") {
                    self.minibuffer.update(cx, |mb, mcx| {
                        mb.state.move_selection(-1);
                        mcx.notify();
                    });
                    cx.stop_propagation();
                    return;
                }
                let _ = mode;
            }
            return;
        }

        // Incremental search consumes keys while active.
        if self.search_active && self.handle_search_key(ks, window, cx) {
            cx.stop_propagation();
            return;
        }

        // Agenda-focused keys (read-only panel): a/t/n tabs, arrows
        // move the selection, Shift+Left/Right shift the date,
        // RET opens (hides agenda), TAB opens keeping it, q/Esc close.
        if self.agenda_focused && self.agenda_open {
            let plain = !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform;
            let shift_only = ks.modifiers.shift && plain;
            let handled = if plain && !ks.modifiers.shift && ks.key.len() == 1 {
                match ks.key.as_str() {
                    "a" => Some(AgendaTab::Agenda),
                    "t" => Some(AgendaTab::Todos),
                    "n" => Some(AgendaTab::Combined),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(tab) = handled {
                self.agenda_tab = tab;
                self.agenda_selected = 0;
                self.refresh_agenda_hits();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if ks.key == "enter" && plain {
                self.agenda_open_selected(true, window, cx);
                cx.stop_propagation();
                return;
            }
            if ks.key == "tab" && plain && !ks.modifiers.shift {
                self.agenda_open_selected(false, window, cx);
                cx.stop_propagation();
                return;
            }
            if plain && !ks.modifiers.shift && (ks.key == "q" || ks.key == "escape") {
                self.agenda_open = false;
                self.agenda_focused = false;
                self.focus_editor_view(window, cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if shift_only && (ks.key == "left" || ks.key == "right") {
                let delta = if ks.key == "left" { -1 } else { 1 };
                self.agenda_date = self.agenda_date.add_days(delta);
                self.agenda_shifted = true;
                self.refresh_agenda_hits();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            let move_delta: Option<i32> = if ks.key == "down" || ks.key == "right" {
                Some(1)
            } else if ks.key == "up" || ks.key == "left" {
                Some(-1)
            } else if ks.modifiers.control && ks.key == "n" {
                Some(1)
            } else if ks.modifiers.control && ks.key == "p" {
                Some(-1)
            } else {
                None
            };
            if let Some(delta) = move_delta {
                if plain || ks.modifiers.control {
                    let n = self.agenda_selectable_count();
                    if n > 0 {
                        let cur = self.agenda_selected as i32;
                        self.agenda_selected =
                            (cur + delta).clamp(0, n as i32 - 1) as usize;
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
            }
            // Other plain typing is ignored (read-only buffer).
            if plain && ks.key.len() == 1 {
                cx.stop_propagation();
                return;
            }
        }

        // Emacs repeat-mode with repeat MAPS (not just the last key):
        // after any resize command, ^ } { - v all resize; after
        // other-window, o/O cycle. Any other key exits repeat-mode
        // and is processed normally.
        if self.repeat_mode && self.keymap.pending_len() == 0 {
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
                    let total = self.keymap.completions(&self.keymap.pending_chords()).len();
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
            } else if raw == Chord::ctrl("h") {
                self.which_wait = true;
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }

        // Emacs single-chord editor keys. Skipped while a C-x/C-c
        // prefix is pending (those sequences belong to the keymap
        // trie below — e.g. C-x C-s is Save, not search).
        if self.keymap.pending_len() == 0 {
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
            if let Some(chord) = normalize(ks) {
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
                            shift: true,
                            key: "<".to_string(),
                        }
                        || c == Chord {
                            ctrl: false,
                            alt: true,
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
                            shift: true,
                            key: ">".to_string(),
                        }
                        || c == Chord {
                            ctrl: false,
                            alt: true,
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

        if ks.key == "escape" && self.editor_menu.is_some() {
            self.editor_menu = None;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        // Ctrl+RET: new heading after the current subtree (Emacs
        // `org-insert-heading-respect-content`, bound to C-<return>).
        // Alt+RET: next list item (`org-meta-return` on an item).
        if ks.key == "enter" && ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform
        {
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
        // Table + fold keys.
        let ed = self.focused_editor();
        let in_table =
            ed.read(cx).table_nav.is_some() || ed.update(cx, |e, _| e.table_at_caret()).is_some();
        if ks.key == "tab" && !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform {
            if in_table && ks.modifiers.shift {
                ed.update(cx, |e, ecx| e.table_tab_prev(ecx));
            } else if in_table {
                ed.update(cx, |e, ecx| e.table_tab(ecx));
            } else {
                ed.update(cx, |e, ecx| e.toggle_fold_at_caret(ecx));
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
            if in_table {
                ed.update(cx, |e, ecx| e.table_exit(ecx));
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
            // button (or C-c f) toggles it.
            return;
        }

        // When a prefix chord is pending (C-x …, C-c …), the next key
        // must reach the trie even when it carries no modifiers
        // (plain `b`, `1`, …) — normalize() drops those, which made
        // every two-chord sequence unusable. Build the chord raw.
        let chord_opt = if self.keymap.pending_len() > 0 {
            Some(crate::keymap::raw_chord(ks))
        } else {
            normalize(ks)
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
                        Cmd::OtherWindow
                        | Cmd::PrevWindow
                        | Cmd::NextBuffer
                        | Cmd::PrevBuffer => Some(RepeatKind::OtherWindow),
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
                }
            }
        }
    }

    // -- drag handling ------------------------------------------------------------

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
                self.agenda_height = (total - y - 56.0).clamp(140.0, 620.0);
            }
        }
        cx.notify();
    }

    fn on_root_mouse_up(&mut self, _: &MouseUpEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if !self.drag_moved {
            match self.drag {
                Some(DragKind::Sidebar) => self.sidebar_open = !self.sidebar_open,
                Some(DragKind::Inspector) => self.inspector_open = !self.inspector_open,
                _ => {}
            }
        }
        self.drag = None;
        self.drag_start = None;
        self.drag_moved = false;
        cx.notify();
    }

    // -- render -------------------------------------------------------------------

    fn render_sidebar(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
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
            .on_mouse_move(cx.listener(Self::on_sidebar_mouse_move));

        // Pinned (only rendered when something is pinned; Capture and
        // Search live in the modeline now).
        if !self.pinned.is_empty() {
            col = col.child(section_header(
                "Pinned",
                true,
                t,
                "pinned",
                pin_icon(t, false),
                {
                    let this = this.clone();
                    move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        this.update(cx, |ws, cx| {
                            ws.set_status("Pinned docs are managed via right-click on a file", cx);
                        });
                    }
                },
            ));
            for (pi, p) in self.pinned.clone().iter().enumerate() {
                let this2 = this.clone();
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string());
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
                        .py(px(space(1.5)))
                        .rounded_sm()
                        .text_size(px(13.0))
                        .cursor_pointer()
                        .group(group.clone())
                        .hover(|s| s.bg(t.chip_bg))
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                this2.update(cx, |ws, cx| {
                                    ws.open_file_replace(&p_open, None, cx);
                                    ws.focus_editor_view(window, cx);
                                });
                            },
                        )
                        .child(div().flex_1().min_w(px(0.0)).truncate().child(name))
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .px(px(space(1.0)))
                                .invisible()
                                .group_hover(group, |s| s.visible())
                                .cursor_pointer()
                                .id(format!("pinned-unpin-{pi}"))
                                .tooltip(tip("Unpin", t))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                        this_unpin.update(cx, |ws, cx| {
                                            ws.pinned.retain(|x| x != &p_unpin);
                                            cx.notify();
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
        if self.buffers_open {
            for (i, ed) in self.editors.clone().iter().enumerate() {
                let (name, dirty, is_focused) = {
                    let b = &ed.read(cx).buffer;
                    (
                        b.display_name(),
                        b.is_dirty(),
                        self.focused_buffer_idx() == i,
                    )
                };
                let this2 = this.clone();
                let group = format!("buffer-row-{i}");
                col = col.child(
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
                        .bg(if is_focused { t.selection } else { t.sidebar_bg })
                        .hover(|s| s.bg(t.chip_bg))
                        .on_mouse_down(MouseButton::Left, {
                            let this3 = this2.clone();
                            move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                this3.update(cx, |ws, cx| ws.switch_to_buffer(i, window, cx));
                            }
                        })
                        .child(
                            div()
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
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(10.0))
                                        // Unsaved dot in the heading-star
                                        // (faint) color.
                                        .text_color(t.faint)
                                        .child(if dirty { "●" } else { "" }),
                                ),
                        )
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
                                        .cursor_pointer()
                                        .id(format!("buffer-save-{i}"))
                                        .tooltip(tip("Save buffer", t))
                                        .invisible()
                                        .group_hover(group.clone(), |s| s.visible())
                                        .on_mouse_down(MouseButton::Left, move |_ev: &MouseDownEvent, _window: &mut Window, cx: &mut App| {
                                            this4.update(cx, |ws, cx| {
                                                if i < ws.editors.len() {
                                                    let ed = ws.editors[i].clone();
                                                    let p = ed.read(cx).buffer.path.clone();
                                                    match ed.update(cx, |e, _| e.save()) {
                                                        Ok(_) => {
                                                            if p.as_deref()
                                                                .map(|x| ws.saved_path_is_init(x))
                                                                .unwrap_or(false)
                                                            {
                                                                ws.after_saved_path(
                                                                    p.as_deref(),
                                                                    cx,
                                                                );
                                                            } else {
                                                                ws.set_status("Saved", cx);
                                                            }
                                                        }
                                                        Err(e) => ws.set_status(e, cx),
                                                    }
                                                }
                                            });
                                            cx.stop_propagation();
                                        })
                                        .child(save_icon(t))
                                })
                                .child({
                                    // Close: always visible on the
                                    // active buffer, hover-only otherwise.
                                    let this5 = this2;
                                    let mut close_btn = div()
                                        .text_size(px(13.0))
                                        .text_color(t.muted)
                                        .px(px(space(1.0)))
                                        .cursor_pointer()
                                        .id(format!("buffer-close-{i}"))
                                        .tooltip(tip("Close buffer", t))
                                        .on_mouse_down(MouseButton::Left, move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                            this5.update(cx, |ws, cx| {
                                                ws.kill_buffer_by_index(i, window, cx);
                                            });
                                            cx.stop_propagation();
                                        })
                                        .child("×");
                                    if !is_focused {
                                        close_btn = close_btn
                                            .invisible()
                                            .group_hover(group.clone(), |s| s.visible());
                                    }
                                    close_btn
                                }),
                        ),
                );
            }
        }

        // Files — visually set apart from the other sections with a
        // divider and extra breathing room above. The header itself
        // does not collapse; right-clicking it opens the root menu.
        col = col.child(div().h(px(1.0)).w_full().bg(t.border).mt(px(space(3.0))));
        col = col.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(space(1.0)))
                .px(px(space(2.0)))
                .py(px(space(1.5)))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .child(folder_icon(t)),
                )
                .child(div().text_size(px(12.0)).text_color(t.muted).child("Files"))
                .on_mouse_down(MouseButton::Right, {
                    let this = this.clone();
                    let root = canon_or(self.service.config().org_dir.clone());
                    move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                        this.update(cx, |ws, cx| {
                            ws.context_menu = Some((root.clone(), ev.position));
                            cx.notify();
                        });
                        cx.stop_propagation();
                    }
                }),
        );
        {
            for row in self.sidebar_rows.clone() {
                match row {
                    SidebarRow::Dir(dir, depth) => {
                        if !self.ancestors_expanded(&dir) {
                            continue;
                        }
                        let expanded = self.expanded_dirs.contains(&dir);
                        let this2 = this.clone();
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
                        col = col.child(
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
                                .group(group.clone())
                                .hover(|s| s.bg(t.chip_bg))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                        this2.update(cx, |ws, cx| {
                                            if ws.expanded_dirs.contains(&dir) {
                                                ws.expanded_dirs.remove(&dir);
                                            } else {
                                                ws.expanded_dirs.insert(dir.clone());
                                            }
                                            cx.notify();
                                        });
                                    },
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                        this_menu.update(cx, |ws, cx| {
                                            ws.context_menu =
                                                Some((dir_menu.clone(), ev.position));
                                            cx.notify();
                                        });
                                        cx.stop_propagation();
                                    },
                                )
                                .child(
                                    div()
                                        .w(px(14.0))
                                        .flex_none()
                                        .text_size(px(11.0))
                                        .text_color(t.faint)
                                        .child(if expanded { "▾" } else { "▸" }),
                                )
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
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(14.0))
                                        .text_color(t.accent)
                                        .px(px(space(1.0)))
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
                        let this_trash = this.clone();
                        let path_trash = path.clone();
                        col = col.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .w_full()
                                .min_w(px(0.0))
                                .pr(px(space(2.0)))
                                .py(px(3.0))
                                .pl(px(space(2.0) + (depth as f32) * 14.0 + 14.0))
                                .rounded_sm()
                                .text_size(px(13.0))
                                .cursor_pointer()
                                .group(group.clone())
                                .hover(|s| s.bg(t.chip_bg))
                                .on_mouse_down(MouseButton::Left, {
                                    let this4 = this2.clone();
                                    let path_c = path.clone();
                                    move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                                        this4.update(cx, |ws, cx| {
                                            if crate::workspace::is_org_path(&path_c) {
                                                if ev.modifiers.platform || ev.modifiers.control {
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
                                    move |ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                        this5.update(cx, |ws, cx| {
                                            ws.context_menu =
                                                Some((path_for_menu.clone(), ev.position));
                                            cx.notify();
                                        });
                                    }
                                })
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
                                        .text_color(if is_org { t.ink } else { t.muted })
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
                                                            if ws.pinned.contains(&path_pin) {
                                                                ws.pinned
                                                                    .retain(|x| x != &path_pin);
                                                            } else {
                                                                ws.pinned.push(path_pin.clone());
                                                            }
                                                            cx.notify();
                                                        });
                                                        cx.stop_propagation();
                                                    },
                                                )
                                                .child(pin_icon(t, is_pinned)),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .px(px(space(1.0)))
                                                .cursor_pointer()
                                                .id(format!("file-trash-{}", path.display()))
                                                .tooltip(tip("Move to trash", t))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    move |_ev: &MouseDownEvent,
                                                          window: &mut Window,
                                                          cx: &mut App| {
                                                        this_trash.update(cx, |ws, cx| {
                                                            ws.trash_sidebar_path(
                                                                &path_trash,
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                        cx.stop_propagation();
                                                    },
                                                )
                                                .child(trash_icon(t)),
                                        ),
                                ),
                        );
                    }
                }
            }
        }

        // Browse: divider + quiet subheader above Tags/Recent.
        col = col.child(div().h(px(1.0)).w_full().bg(t.border).mt(px(space(3.0))));
        col = col.child(
            div()
                .px(px(space(2.0)))
                .py(px(space(1.5)))
                .text_size(px(11.0))
                .text_color(t.faint)
                .child("BROWSE"),
        );

        // Tags
        col = col.child(section_header(
            "Tags",
            self.tags_open,
            t,
            "tags",
            tag_icon(t),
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
                        .text_size(px(13.0))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this2.update(cx, |ws, cx| {
                                    ws.agenda_tab = AgendaTab::Todos;
                                    ws.agenda_tag_filter = Some(tag2.clone());
                                    ws.agenda_open = true;
                                    ws.refresh_agenda_hits();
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
            clock_icon(t),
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
                            ws.open_file(&p, None, cx);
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
        let entries = orgpaper_core::model::parse_entries(&text, &path, &self.service.core_config());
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
            for (label, val) in [
                ("A", Some(Priority::Letter('A'))),
                ("B", Some(Priority::Letter('B'))),
                ("C", Some(Priority::Letter('C'))),
                ("—", None),
            ] {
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
                                            e2.buffer.apply_edited(&e, crate::buffer::Group::New);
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

    fn render_agenda(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = self.theme;
        let this = cx.entity();
        let mut tabs = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(space(1.0)))
            .px(px(space(2.0)))
            .py(px(space(1.5)));
        for tab in [AgendaTab::Agenda, AgendaTab::Todos, AgendaTab::Combined] {
            let active = self.agenda_tab == tab;
            let this2 = this.clone();
            tabs = tabs.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(space(2.0)))
                    .py(px(2.0))
                    .rounded_sm()
                    .text_size(px(13.0))
                    .cursor_pointer()
                    .bg(if active { t.accent } else { t.chip_bg })
                    .text_color(if active { t.accent_contrast } else { t.ink })
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.agenda_tab = tab;
                                ws.agenda_selected = 0;
                                ws.agenda_focused = true;
                                ws.refresh_agenda_hits();
                                cx.notify();
                            });
                        },
                    )
                    .child(tab.label().to_string())
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(if active { t.accent_contrast } else { t.faint })
                            .child(format!("({})", tab.key())),
                    ),
            );
        }
        if let Some(tag) = &self.agenda_tag_filter {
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
                                ws.agenda_tag_filter = None;
                                ws.refresh_agenda_hits();
                                cx.notify();
                            });
                        },
                    )
                    .child(format!(":{tag}: ×")),
            );
        }

        let mut list = div()
            .flex()
            .flex_col()
            .id("agenda-list")
            .track_scroll(&self.agenda_scroll)
            .overflow_y_scroll()
            .px(px(space(2.0)))
            .pb(px(space(3.0)));
        let mut sel_idx = 0usize;
        let today = self.service.today();

        // One entry row (columns: category | time | label | todo |
        // priority | title | tags | date-chip on the selected row).
        macro_rules! entry_row {
            ($hit:expr) => {{
                let hit: &AgendaHit = $hit;
                let selected = sel_idx == self.agenda_selected;
                let this2 = this.clone();
                let row_idx = sel_idx;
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
                    .on_mouse_down(
                        MouseButton::Left,
                        move |ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.agenda_focused = true;
                                ws.agenda_selected = row_idx;
                                if ev.click_count >= 2 {
                                    ws.agenda_open_selected(true, window, cx);
                                } else {
                                    cx.notify();
                                }
                            });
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
                if selected {
                    row = row.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .ml(px(space(2.0)))
                            .child(div().text_color(t.muted).child({
                                if self.agenda_date > self.agenda_origin {
                                    "==>"
                                } else if self.agenda_date < self.agenda_origin {
                                    "<=="
                                } else if self.agenda_shifted {
                                    "=="
                                } else {
                                    ""
                                }
                            }))
                            .child(
                                div()
                                    .px(px(4.0))
                                    .py(px(1.0))
                                    .rounded_sm()
                                    .text_size(px(12.0))
                                    .bg(t.accent)
                                    .text_color(t.accent_contrast)
                                    .child(format!(
                                        "<{}-{:02}-{:02} {}>",
                                        self.agenda_date.year,
                                        self.agenda_date.month,
                                        self.agenda_date.day,
                                        weekday_abbr(self.agenda_date)
                                    )),
                            ),
                    );
                }
                row
            }};
        }

        if matches!(self.agenda_tab, AgendaTab::Agenda | AgendaTab::Combined) {
            let monday = monday_of(self.agenda_date);
            let wk = iso_week_number(self.agenda_date);
            list = list.child(
                div()
                    .px(px(space(2.0)))
                    .pt(px(space(2.0)))
                    .pb(px(space(1.0)))
                    .text_size(px(12.0))
                    .text_color(t.muted)
                    .child(format!("Week-agenda (W{wk}):")),
            );
            for off in 0..7 {
                let day = monday.add_days(off);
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
                                .text_color(if day == today { t.accent } else { t.ink })
                                .child(weekday_name(day).to_string()),
                        )
                        .child(
                            div()
                                .text_color(t.muted)
                                .child(format!(
                                    "{} {} {}",
                                    day.day,
                                    MONTH_NAMES[(day.month.max(1).min(12) - 1) as usize],
                                    day.year
                                )),
                        )
                        .child(if off == 0 {
                            div().text_color(t.faint).child(format!("W{wk}"))
                        } else {
                            div()
                        }),
                );
                let day_hits: Vec<AgendaHit> = self
                    .agenda_week_hits
                    .iter()
                    .filter(|h| h.date == day)
                    .cloned()
                    .collect();
                for hit in &day_hits {
                    list = list.child(entry_row!(hit));
                }
            }
        }
        if self.agenda_tab == AgendaTab::Combined {
            list = list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(space(2.0)))
                    .px(px(space(2.0)))
                    .py(px(space(2.0)))
                    .child(div().flex_1().h(px(1.0)).bg(t.border))
                    .child(div().text_color(t.faint).child("═".repeat(24)))
                    .child(div().flex_1().h(px(1.0)).bg(t.border)),
            );
        }
        if matches!(self.agenda_tab, AgendaTab::Todos | AgendaTab::Combined) {
            list = list.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(space(1.0)))
                    .px(px(space(2.0)))
                    .pt(px(space(2.0)))
                    .pb(px(space(1.0)))
                    .text_size(px(12.0))
                    .text_color(t.muted)
                    .child(div().child("Global list of TODO items of type:"))
                    .child(div().text_color(t.accent).child("ALL")),
            );
            for hit in self.agenda_todo_hits.clone() {
                list = list.child(entry_row!(&hit));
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

        // Keep the selected row scrolled into view: child index of
        // the selected entry among the list's direct children.
        if let Some(sel) = self.agenda_selected_hit() {
            let same = |h: &AgendaHit| {
                h.entry_ref.file == sel.entry_ref.file
                    && h.entry_ref.start == sel.entry_ref.start
                    && h.date == sel.date
                    && h.kind == sel.kind
                    && h.title == sel.title
            };
            let mut ix = 0usize;
            let mut found: Option<usize> = None;
            if matches!(self.agenda_tab, AgendaTab::Agenda | AgendaTab::Combined) {
                ix += 1; // Week-agenda title
                let monday = monday_of(self.agenda_date);
                for off in 0..7 {
                    ix += 1; // day header
                    let day = monday.add_days(off);
                    for h in self.agenda_week_hits.iter().filter(|h| h.date == day) {
                        if found.is_none() && same(h) {
                            found = Some(ix);
                        }
                        ix += 1;
                    }
                }
                if self.agenda_tab == AgendaTab::Combined {
                    ix += 2; // separator + global-list header
                }
            } else {
                ix += 1; // global-list header
            }
            if matches!(self.agenda_tab, AgendaTab::Combined | AgendaTab::Todos) {
                for h in &self.agenda_todo_hits {
                    if found.is_none() && same(h) {
                        found = Some(ix);
                    }
                    ix += 1;
                }
            }
            if let Some(ix) = found {
                self.agenda_scroll.scroll_to_item(ix);
            }
        }

        let this_focus = this.clone();
        div()
            .flex()
            .flex_col()
            .h(px(self.agenda_height))
            .bg(t.panel_bg)
            .border_t_1()
            .border_color(t.border)
            .on_mouse_down(
                MouseButton::Left,
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this_focus.update(cx, |ws, cx| {
                        ws.agenda_focused = true;
                        cx.notify();
                    });
                },
            )
            .child(tabs)
            .child(list)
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
            .border_t_1()
            .border_color(t.border)
            .text_size(px(12.0));
        if self.search_active {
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
                .child(div().text_color(t.faint).child(format!(
                    "{}/{}",
                    self.search_index, self.search_total
                )))
                .child(div().text_color(t.muted).child(format!("{dir}:")))
                .child(div().text_color(t.accent).child(query));
            if self.search_failed {
                row = row.child(div().text_color(t.error).child("(failed)"));
            }
        } else if self.keymap.pending_len() > 0 {
            let mut seq = self
                .keymap
                .pending_chords()
                .iter()
                .map(crate::keymap::chord_display)
                .collect::<Vec<_>>()
                .join(" ");
            if self.which_wait {
                seq.push_str(" C-h");
            }
            row = row
                .child(div().text_color(t.accent).child(seq))
                .child(div().text_color(t.faint).child("…"));
        } else if let Some(msg) = &self.status {
            row = row
                .child(div().flex_1().min_w(px(0.0)).truncate().text_color(t.muted).child(msg.clone()))
                .child(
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
        let mut right = div().flex().flex_row().gap(px(space(2.0))).text_size(px(11.0));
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
    fn render_which_key(&self) -> gpui::AnyElement {
        let t = self.theme;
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
        let comps = self.keymap.completions(&prefix);
        if comps.is_empty() {
            return div().into_any_element();
        }
        // One row per distinct next chord; deeper sequences show a
        // "+prefix" entry like Emacs which-key.
        let mut rows: Vec<(String, String)> = Vec::new();
        for (seq, cmd) in &comps {
            let next = &seq[prefix.len()];
            let key = crate::keymap::chord_display(next);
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
            .map(crate::keymap::chord_display)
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
                        div().text_color(t.muted).child(format!("({}/{})", page + 1, pages))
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
        let (name, dirty, line, col, clock_running, can_undo, can_redo) = {
            let b = &ed.read(cx).buffer;
            let (l, c) = b.line_col();
            let running = b
                .text
                .lines()
                .any(|l| l.contains("CLOCK: [") && !l.contains("]--"));
            (
                b.display_name(),
                b.is_dirty(),
                l,
                c,
                running,
                b.can_undo(),
                b.can_redo(),
            )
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
            .text_size(px(12.0))
            .child(btn(
                if self.focus_mode {
                    "Unfocus".into()
                } else {
                    "Focus".into()
                },
                "Toggle focus mode (C-c f)",
                true,
                this.clone(),
                |ws, _w, cx| {
                    ws.focus_mode = !ws.focus_mode;
                    cx.notify();
                },
            ))
            .child(btn(
                "Capture".into(),
                "Capture (C-c c)",
                true,
                this.clone(),
                |ws, window, cx| {
                    ws.open_capture_picker(window, cx);
                },
            ))
            .child(btn(
                "⌕".into(),
                "Search entries",
                true,
                this.clone(),
                |ws, window, cx| {
                    ws.open_search_entries(window, cx);
                },
            ))
            .child(btn(
                "↩".into(),
                "Undo",
                can_undo,
                this.clone(),
                |ws, _w, cx| {
                    let ed = ws.focused_editor();
                    ed.update(cx, |e, ecx| e.do_undo(ecx));
                },
            ))
            .child(btn(
                "↪".into(),
                "Redo",
                can_redo,
                this.clone(),
                |ws, _w, cx| {
                    let ed = ws.focused_editor();
                    ed.update(cx, |e, ecx| e.do_redo(ecx));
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
        }
        bar = bar.child(div().flex_1());
        // Agenda button with counters (centered in the modeline)
        {
            let this2 = this.clone();
            bar = bar.child(
                div()
                    .px(px(space(2.0)))
                    .py(px(2.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .bg(if self.agenda_open {
                        t.selection
                    } else {
                        t.chip_bg
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.agenda_open = !ws.agenda_open;
                                if ws.agenda_open {
                                    ws.agenda_focused = true;
                                    ws.agenda_origin = ws.service.today();
                                    ws.agenda_date = ws.agenda_origin;
                                    ws.agenda_shifted = false;
                                    ws.refresh_stats();
                                } else {
                                    ws.agenda_focused = false;
                                    ws.focus_editor_view(window, cx);
                                }
                                cx.notify();
                            });
                        },
                    )
                    .child(format!(
                        "Agenda {} today · {} overdue",
                        self.today_count, self.overdue_count
                    )),
            );
        }
        bar = bar.child(div().flex_1());
        // Spell indicator (display only): icon + enabled dictionaries
        // + error count or an OK mark.
        let spell_langs = self.service.spell_languages();
        let spell_errors = ed.read(cx).spell_error_count();
        let langs_label = if spell_langs.is_empty() {
            "—".to_string()
        } else {
            spell_langs
                .iter()
                .map(|l| l.to_uppercase())
                .collect::<Vec<_>>()
                .join("+")
        };
        let spell_tip = format!(
            "Spellcheck: {}{}",
            langs_label,
            if spell_errors > 0 {
                format!(" ({spell_errors} errors)")
            } else {
                String::new()
            }
        );
        bar = bar
            .child(if clock_running {
                div().text_color(t.accent).child("clock")
            } else {
                div()
            })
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
                    .on_mouse_down(
                        MouseButton::Left,
                        {
                            let this_mode = this.clone();
                            move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this_mode.update(cx, |ws, cx| ws.toggle_source_mode(cx));
                            }
                        },
                    )
                    .child(div().text_color(t.muted).child("Org/"))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .rounded_sm()
                            .bg(if self.source_mode { t.selection } else { t.sidebar_bg })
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
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(space(1.5)))
                    .id("spell-indicator")
                    .tooltip(tip(&spell_tip, t))
                    .child(div().text_color(t.muted).child(langs_label))
                    .child(if spell_errors > 0 {
                        div()
                            .text_color(t.error)
                            .text_size(px(12.0))
                            .child(format!("!{spell_errors}"))
                    } else {
                        div()
                            .text_color(t.todo_done)
                            .text_size(px(12.0))
                            .child("✓")
                    }),
            )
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
                    .on_mouse_down(
                        MouseButton::Left,
                        {
                            let this_ln = this.clone();
                            move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                                this_ln.update(cx, |ws, cx| {
                                    ws.line_numbers_global = !ws.line_numbers_global;
                                    ws.apply_line_numbers(cx);
                                    cx.notify();
                                });
                            }
                        },
                    )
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
        self.apply_line_numbers(cx);
        let tree = self.win_tree.clone();
        self.render_win_node(&tree, cx)
    }

    fn render_win_node(&self, node: &WinNode, cx: &mut Context<Self>) -> gpui::AnyElement {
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
                    div().flex().flex_row().flex_1().min_w(px(0.0)).min_h(px(0.0))
                } else {
                    div().flex().flex_col().flex_1().min_w(px(0.0)).min_h(px(0.0))
                };
                for (i, (child, weight)) in children.iter().enumerate() {
                    if i > 0 {
                        container = container.child(if *horizontal {
                            div().w(px(1.0)).bg(t.border)
                        } else {
                            div().h(px(1.0)).bg(t.border)
                        });
                    }
                    container = container.child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_grow(*weight)
                            .flex_basis(px(0.0))
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .child(self.render_win_node(child, cx)),
                    );
                }
                container.into_any_element()
            }
        }
    }

    fn render_editor_menu(
        &mut self,
        cx: &mut Context<Self>,
        viewport: gpui::Size<Pixels>,
    ) -> gpui::AnyElement {
        // (position adjusted by adjusted_menu_pos below)
        let Some((pos, items)) = self.editor_menu.clone() else {
            return div().into_any_element();
        };
        let t = self.theme;
        let this = cx.entity();
        // Flip upward/leftward near the window edges so the menu
        // never opens half off-screen.
        let est_h = (items.len() as f32 * 33.0 + 28.0).min(440.0);
        let (menu_x, menu_y) = adjusted_menu_pos(pos, 260.0, est_h, viewport);
        let mut menu = div()
            .absolute()
            .top(px(menu_y))
            .left(px(menu_x))
            .flex()
            .flex_col()
            .min_w(px(200.0))
            .max_h(px(420.0))
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .p(px(space(1.0)))
            .id("editor-menu")
            .track_scroll(&self.editor_menu_scroll)
            .overflow_y_scroll();
        for (label, action) in items {
            let this2 = this.clone();
            menu = menu.child(
                div()
                    .px(px(space(3.0)))
                    .py(px(space(1.0)))
                    .rounded_sm()
                    .text_size(px(13.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.chip_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.exec_editor_menu_action(action, window, cx);
                            });
                            // Prevent the same click from falling through
                            // to the editor underneath once the menu closes.
                            cx.stop_propagation();
                        },
                    )
                    .child(label),
            );
        }
        menu.into_any_element()
    }

    fn render_context_menu(
        &mut self,
        cx: &mut Context<Self>,
        viewport: gpui::Size<Pixels>,
    ) -> gpui::AnyElement {
        let Some((path, pos)) = self.context_menu.clone() else {
            return div().into_any_element();
        };
        let est_h = if path.is_dir() { 150.0 } else { 350.0 };
        let (menu_x, menu_y) = adjusted_menu_pos(pos, 240.0, est_h, viewport);
        let t = self.theme;
        let this = cx.entity();
        let item =
            |label: String,
             this: Entity<WorkspaceView>,
             f: fn(&mut WorkspaceView, &PathBuf, &mut Window, &mut Context<Self>)| {
                let this2 = this.clone();
                let path_c = path.clone();
                div()
                    .px(px(space(3.0)))
                    .py(px(space(1.5)))
                    .text_size(px(13.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.chip_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        move |_ev: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                            this2.update(cx, |ws, cx| {
                                ws.context_menu = None;
                                f(ws, &path_c, window, cx);
                            });
                            cx.stop_propagation();
                        },
                    )
                    .child(label)
            };
        let pinned = self.pinned.contains(&path);
        if path.is_dir() {
            return div()
                .absolute()
                .top(px(f32::from(pos.y)))
                .left(px(f32::from(pos.x)))
                .flex()
                .flex_col()
                .min_w(px(180.0))
                .bg(t.panel_bg)
                .border_1()
                .border_color(t.border)
                .rounded_md()
                .p(px(space(1.0)))
                .child(item(
                    "New file or folder…".into(),
                    this.clone(),
                    |ws, p, window, cx| {
                        ws.prompt_create_in(p.clone(), window, cx);
                    },
                ))
                .child(item("Reveal".into(), this.clone(), |ws, p, _w, cx| {
                    if let Err(e) = ws.service.reveal(p) {
                        ws.set_status(e, cx);
                    }
                }))
                .child(item("Copy path".into(), this, |ws, p, _w, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(p.display().to_string()));
                    ws.set_status("Path copied", cx);
                }))
                .into_any_element();
        }
        div()
            .absolute()
            .top(px(menu_y))
            .left(px(menu_x))
            .flex()
            .flex_col()
            .min_w(px(180.0))
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .rounded_md()
            .p(px(space(1.0)))
            .child(item("Open".into(), this.clone(), |ws, p, window, cx| {
                ws.open_file_replace(p, None, cx);
                ws.focus_editor_view(window, cx);
            }))
            .child(item(
                "Open in split below".into(),
                this.clone(),
                |ws, p, _w, cx| {
                    ws.open_in_split(p, false, cx);
                },
            ))
            .child(item(
                "Open in split right".into(),
                this.clone(),
                |ws, p, _w, cx| {
                    ws.open_in_split(p, true, cx);
                },
            ))
            .child(item(
                "New file or folder…".into(),
                this.clone(),
                |ws, p, window, cx| {
                    let parent = p
                        .parent()
                        .map(|d| d.to_path_buf())
                        .unwrap_or_else(|| p.clone());
                    ws.prompt_create_in(parent, window, cx);
                },
            ))
            .child(item(
                "Open externally".into(),
                this.clone(),
                |ws, p, _w, cx| {
                    if let Err(e) = ws.service.open_external(p) {
                        ws.set_status(e, cx);
                    }
                },
            ))
            .child(item("Reveal".into(), this.clone(), |ws, p, _w, cx| {
                if let Err(e) = ws.service.reveal(p) {
                    ws.set_status(e, cx);
                }
            }))
            .child(item("Copy path".into(), this.clone(), |ws, p, _w, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(p.display().to_string()));
                ws.set_status("Path copied", cx);
            }))
            .child(item(
                if pinned { "Unpin".into() } else { "Pin".into() },
                this.clone(),
                |ws, p, _w, cx| {
                    if ws.pinned.contains(p) {
                        ws.pinned.retain(|x| x != p);
                    } else {
                        ws.pinned.push(p.clone());
                    }
                    cx.notify();
                },
            ))
            .child(item(
                "Delete (to trash)".into(),
                this,
                |ws, p, window, cx| {
                    ws.trash_sidebar_path(p, window, cx);
                },
            ))
            .into_any_element()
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

fn canon_or(p: PathBuf) -> PathBuf {
    orgpaper_service::service::canon_path(&p)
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

enum DateInput {
    Date(Date),
    Clear,
    Invalid,
}

fn parse_date_input(s: &str, today: Date) -> DateInput {
    let t = s.trim();
    if t.is_empty() {
        return DateInput::Clear;
    }
    match t {
        "today" => return DateInput::Date(today),
        "tomorrow" => return DateInput::Date(today.add_days(1)),
        _ => {}
    }
    if let Some(rest) = t.strip_prefix('+') {
        if let Some(n) = rest.strip_suffix('w').and_then(|n| n.parse::<i64>().ok()) {
            return DateInput::Date(today.add_days(n * 7));
        }
        if let Some(n) = rest.strip_suffix('d').and_then(|n| n.parse::<i64>().ok()) {
            return DateInput::Date(today.add_days(n));
        }
    }
    match Date::parse(t) {
        Some(d) => DateInput::Date(d),
        None => DateInput::Invalid,
    }
}

/// Find a search match in `text` (ASCII case-insensitive, like Emacs
/// smart-case for all-lowercase queries; otherwise exact).
/// All (overlapping) matches of `query` in `text` with the same
/// smart-case rule as `find_search_match` (echo-area counts).
fn search_matches(text: &str, query: &str) -> Vec<(usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    let insensitive = query.chars().all(|c| !c.is_uppercase());
    let hay_owned: String;
    let needle_owned: String;
    let (hay, needle): (&str, &str) = if insensitive {
        hay_owned = text.to_lowercase();
        needle_owned = query.to_lowercase();
        (&hay_owned, &needle_owned)
    } else {
        (text, query)
    };
    if hay.len() != text.len() {
        let mut out = Vec::new();
        let mut from = 0usize;
        while from < text.len() {
            match text[from..].find(query) {
                Some(i) => {
                    let s = from + i;
                    out.push((s, s + query.len()));
                    from = s + 1;
                }
                None => break,
            }
        }
        return out;
    }
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(i) = hay[from..].find(needle) {
        let s = from + i;
        out.push((s, s + needle.len()));
        from = s + needle.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        if from > hay.len() {
            break;
        }
    }
    out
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
    let insensitive = query.chars().all(|c| !c.is_uppercase());
    let hay: String = if insensitive {
        text.to_lowercase()
    } else {
        text.to_string()
    };
    let needle: String = if insensitive {
        query.to_lowercase()
    } else {
        query.to_string()
    };
    if hay.len() != text.len() {
        // Lowercasing changed byte length (rare Unicode): fall back exact.
        return find_search_match_exact(text, query, backward, repeat, current, origin);
    }
    let mut hits: Vec<(usize, usize)> = Vec::new();
    let mut from = 0usize;
    while let Some(i) = hay[from..].find(&needle) {
        let s = from + i;
        hits.push((s, s + needle.len()));
        from = s + needle.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        if from > hay.len() {
            break;
        }
    }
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
            .find(|(s, e)| *s < origin && *e <= origin + query.len())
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

fn find_search_match_exact(
    text: &str,
    query: &str,
    backward: bool,
    repeat: bool,
    current: Option<(usize, usize)>,
    origin: usize,
) -> Option<(usize, usize)> {
    let mut hits: Vec<(usize, usize)> = Vec::new();
    let mut from = 0usize;
    while let Some(i) = text[from..].find(query) {
        let s = from + i;
        hits.push((s, s + query.len()));
        from = s + 1;
        if from > text.len() {
            break;
        }
    }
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

fn sidebar_button<F>(label: &str, t: Theme, on_click: F) -> gpui::Div
where
    F: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
{
    div()
        .w_full()
        .min_w(px(0.0))
        .px(px(space(2.0)))
        .py(px(space(1.5)))
        .rounded_sm()
        .text_size(px(13.0))
        // Long names shrink with an ellipsis instead of overflowing.
        .truncate()
        .cursor_pointer()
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
        div()
            .px(px(space(2.0)))
            .py(px(2.0))
            .rounded_sm()
            .bg(t.panel_bg)
            .border_1()
            .border_color(t.border)
            .text_size(px(11.0))
            .text_color(t.ink)
            .child(self.text.clone())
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

/// Sliders icon for Settings: three rails with knobs (16×12).
/// "123" style line-numbers icon: a digit column plus text lines.
fn line_numbers_icon(t: Theme, active: bool) -> gpui::Div {
    let col = if active { t.accent } else { t.muted };
    let mut icon = div()
        .flex()
        .flex_col()
        .gap(px(3.0))
        .w(px(18.0))
        .py(px(1.0));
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

/// Linux/GNOME headerbar window button (Adwaita-style: flat circular
/// button, symbolic icon drawn from divs so it does not depend on
/// font glyphs). Sits at the end (right in LTR) of the headerbar:
/// minimize, zoom/restore, close — the canonical GNOME order.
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
            .w(px(10.0))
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
            .w(px(9.0))
            .h(px(9.0))
            .border_1()
            .border_color(t.muted)
            .rounded(px(2.0))
            .group_hover(group, |s| s.border_color(t.ink)),
        TrafficKind::Close => div()
            .text_size(px(15.0))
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

/// Clock icon for Recent.
fn clock_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(12.0))
        .h(px(12.0))
        .rounded_full()
        .border_1()
        .border_color(t.muted)
        .child(
            div()
                .absolute()
                .left(px(5.5))
                .top(px(1.5))
                .w(px(1.0))
                .h(px(4.0))
                .bg(t.muted),
        )
        .child(
            div()
                .absolute()
                .left(px(5.5))
                .top(px(5.0))
                .w(px(3.5))
                .h(px(1.0))
                .bg(t.muted),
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

/// Trash-can icon (lid + bin + slats).
fn trash_icon(t: Theme) -> gpui::Div {
    div()
        .relative()
        .w(px(12.0))
        .h(px(12.0))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .left(px(1.0))
                .w(px(10.0))
                .h(px(1.5))
                .bg(t.muted),
        )
        .child(
            div()
                .absolute()
                .top(px(1.5))
                .left(px(3.0))
                .w(px(4.0))
                .h(px(2.0))
                .border_1()
                .border_color(t.muted)
                .border_b_0(),
        )
        .child(
            div()
                .absolute()
                .top(px(4.0))
                .left(px(1.5))
                .w(px(9.0))
                .h(px(8.0))
                .border_1()
                .border_color(t.muted)
                .rounded(px(1.0)),
        )
        .child(
            div()
                .absolute()
                .top(px(6.0))
                .left(px(4.0))
                .w(px(1.0))
                .h(px(4.0))
                .bg(t.faint),
        )
        .child(
            div()
                .absolute()
                .top(px(6.0))
                .left(px(7.0))
                .w(px(1.0))
                .h(px(4.0))
                .bg(t.faint),
        )
}

fn section_header<F>(
    label: &str,
    expanded: bool,
    t: Theme,
    _id: &str,
    icon: gpui::Div,
    on_click: F,
) -> gpui::Div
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
        .cursor_pointer()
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
        let t = self.theme;
        // Window title follows the focused buffer's file name.
        let window_title = {
            let ed = self.focused_editor();
            match ed.read(cx).buffer.path.clone() {
                Some(p) => p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Org Paper".to_string()),
                None => "Org Paper".to_string(),
            }
        };
        if window_title != self.last_window_title {
            window.set_window_title(&window_title);
            self.last_window_title = window_title.clone();
        }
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
        let header_leading: gpui::Div = if on_linux {
            div().w(px(112.0)).flex_none()
        } else {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .pl(px(16.0))
                .w(px(80.0))
                .flex_none()
                .child(traffic_light(t, TrafficKind::Close, t.error, "×", "traffic-close", traffic_ws.clone()))
                .child(traffic_light(t, TrafficKind::Minimize, t.accent, "−", "traffic-min", traffic_ws.clone()))
                .child(traffic_light(t, TrafficKind::Zoom, t.todo_done, "+", "traffic-zoom", traffic_ws.clone()))
        };
        let header_trailing: gpui::Div = if on_linux {
            let maximized = window.is_maximized();
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(px(6.0))
                .pr(px(8.0))
                .w(px(112.0))
                .flex_none()
                .child(header_window_button(t, TrafficKind::Minimize, maximized, "win-min", traffic_ws.clone()))
                .child(header_window_button(t, TrafficKind::Zoom, maximized, "win-zoom", traffic_ws.clone()))
                .child(header_window_button(t, TrafficKind::Close, maximized, "win-close", traffic_ws.clone()))
        } else {
            div().w(px(80.0))
        };

        // Edge strips (click to toggle the same panel). The grip is
        // quiet at rest — a faint pill plus a direction chevron —
        // and lights up in the accent color (pill grows) on hover,
        // so the affordance is discoverable without chrome.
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
                        .w(px(2.0))
                        .h(px(28.0))
                        .rounded_full()
                        .bg(t.faint)
                        .group_hover("sidebar-strip", |s| s.bg(t.accent).w(px(3.0)).h(px(40.0))),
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
                        .w(px(2.0))
                        .h(px(28.0))
                        .rounded_full()
                        .bg(t.faint)
                        .group_hover("inspector-strip", |s| s.bg(t.accent).w(px(3.0)).h(px(40.0))),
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
        if self.agenda_open && !self.focus_mode {
            // Drag handle on top of the agenda panel.
            let this2 = cx.entity();
            let handle = div().h(px(6.0)).cursor_ns_resize().on_mouse_down(
                MouseButton::Left,
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this2.update(cx, |ws, cx| {
                        ws.drag = Some(DragKind::Agenda);
                        cx.notify();
                    });
                },
            );
            main_col = main_col.child(handle).child(self.render_agenda(cx));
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
            .text_color(t.ink)
            .font_family(crate::theme::UI_FONT)
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .on_mouse_down(
                MouseButton::Left,
                move |_ev: &MouseDownEvent, _w: &mut Window, cx: &mut App| {
                    this.update(cx, |ws, cx| {
                        ws.context_menu = None;
                        ws.editor_menu = None;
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
                    .border_b_1()
                    .border_color(t.border)
                    .window_control_area(gpui::WindowControlArea::Drag)
                    .on_mouse_down(
                        MouseButton::Left,
                        |ev: &MouseDownEvent, window: &mut Window, _cx: &mut App| {
                            if ev.click_count >= 2 {
                                window.zoom_window();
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
                            .child(window_title.clone()),
                    )
                    .child(header_trailing),
            )
            .child(middle)
            .child(self.render_context_menu(cx, viewport))
            .child(self.render_editor_menu(cx, viewport))
            .child({
                let _ = window;
                self.render_modeline(cx)
            })
            .child(self.render_echo_area(cx))
            .child(self.minibuffer.clone())
            .child(self.render_which_key());

        root
    }
}


