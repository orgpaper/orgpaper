use super::*;

impl EditorView {
    pub fn new(
        buffer: Buffer,
        service: Arc<OrgService>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> EditorView {
        EditorView {
            focus_handle: cx.focus_handle(),
            buffer,
            service,
            theme,
            last_rev: u64::MAX,
            pending: CacheFlags::all(),
            decorations: None,
            document: None,
            deco_store: None,
            image_lines: HashMap::new(),
            image_size_cache: HashMap::new(),
            table_visual_cache: HashMap::new(),
            spell: Vec::new(),
            spell_raw: Vec::new(),
            spell_stale: true,
            // Already expired at birth: a freshly opened buffer
            // flags its misspellings immediately.
            spell_quiet_until: Instant::now() - SPELL_QUIET,
            spell_force: false,
            spell_enabled: true,
            spell_languages: Vec::new(),
            shape_cache: HashMap::new(),
            scroll_y: 0.0,
            last_layout: None,
            pending_center_caret: false,
            selecting: false,
            click_drag: None,
            marked_range: None,
            folds: HashSet::new(),
            folds_seeded: false,
            table_nav: None,
            hover_table: None,
            hover_pointer: false,
            hover_sb: false,
            last_mouse_pos: None,
            core_cfg: CoreConfig::default(),
            syntax_aliases: std::collections::BTreeMap::new(),
            source_mode: false,
            last_deco_source: None,
            mark_mode: false,
            last_was_kill: false,
            yank_span: None,
            goggles: Vec::new(),
            goggle_armed: false,
            line_numbers: false,
            drag_pos: None,
            sb_vis: crate::scrollbar::ScrollbarVis::default(),
            sb_drag: None,
            sb_seen_scroll: 0.0,
            search_highlight: None,
            last_caret: usize::MAX,
            last_sel: (usize::MAX, usize::MAX),
            last_click: None,
            last_trans_click: None,
            goal_x: None,
            goal_column: None,
            last_visible_caret: usize::MAX,
            context_menu_target: None,
            vcaret: None,
            vanchor: None,
            vselect: false,
            trans_read_cache: Default::default(),
            transclude_visual_cache: HashMap::new(),
        }
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
        self.shape_cache.clear();
        self.transclude_visual_cache.clear();
    }

    pub fn set_source_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        self.source_mode = on;
        if on {
            // Source mode edits like a plain text file: no table
            // widget state (and no align-on-exit) survives the
            // switch, and caret movement there follows the plain
            // text rules (see the `source_mode` guards on the
            // table cursor handlers below).
            self.table_nav = None;
            self.hover_table = None;
            // Source mode renders no transclude blocks: a virtual
            // selection cannot survive (or paint/copy) there.
            self.clear_virtual();
        }
        self.shape_cache.clear();
        cx.notify();
    }

    /// Insert a literal tab at the caret (source-mode Tab: plain
    /// text editing, no cell navigation / org-cycle).
    pub fn insert_tab_at_caret(&mut self, cx: &mut Context<Self>) {
        self.buffer.insert_at_cursor("\t", Group::Coalesce);
        self.after_text_change(cx);
    }

    pub fn do_undo(&mut self, cx: &mut Context<Self>) {
        let chain = self.buffer.peek_undo_entry().and_then(|e| match e.kind {
            crate::undo::HistoryKind::Edits { inverse, .. } => Some(inverse),
            _ => None,
        });
        if self.buffer.undo_local() {
            if let Some(chain) = &chain {
                self.unfold_touching_edits(chain);
            }
            self.arm_goggle();
            self.after_text_change(cx);
        } else if self.buffer.can_undo() {
            // Disk-backed or snapshot entry on top: the workspace
            // executes it (disk write-through + agenda refresh).
            self.route_history_to_workspace(cx, false);
        }
    }

    pub fn do_redo(&mut self, cx: &mut Context<Self>) {
        let chain = self.buffer.peek_redo_entry().and_then(|e| match e.kind {
            crate::undo::HistoryKind::Edits { forward, .. } => Some(forward),
            _ => None,
        });
        if self.buffer.redo_local() {
            if let Some(chain) = &chain {
                self.unfold_touching_edits(chain);
            }
            self.arm_goggle();
            self.after_text_change(cx);
        } else if self.buffer.can_redo() {
            self.route_history_to_workspace(cx, true);
        }
    }

    /// Hand a disk-backed/snapshot history move to the workspace
    /// (deferred: we are inside this editor's own update).
    pub(super) fn route_history_to_workspace(&self, cx: &mut Context<Self>, redo: bool) {
        if let Some(target) = self.context_menu_target.clone() {
            let id = self.buffer.id;
            cx.defer(move |cx| {
                let _ = target.update(cx, |ws, ecx| {
                    if redo {
                        ws.execute_history_redo_for_buffer(id, ecx);
                    } else {
                        ws.execute_history_undo_for_buffer(id, ecx);
                    }
                });
            });
        }
    }

    pub fn set_core_config(&mut self, cfg: CoreConfig) {
        self.core_cfg = cfg;
        // Re-seed folds under the new settings (fold_drawers etc.).
        self.folds_seeded = false;
        // Config change affects the parse config (syntax tree) and
        // decorations that depend on core settings.
        self.pending
            .insert(CacheFlags::decorations() | CacheFlags::syntax());
        self.shape_cache.clear();
    }

    /// Replace the syntax-highlight alias table and invalidate shaped
    /// lines so the next rebuild re-highlights with the new aliases.
    pub fn set_syntax_aliases(&mut self, aliases: std::collections::BTreeMap<String, String>) {
        if self.syntax_aliases != aliases {
            self.syntax_aliases = aliases;
            // The highlight memo is keyed by (language, text) and omits
            // the aliases; drop it so a language whose resolution the
            // new aliases change is recomputed.
            crate::syntax::clear_cache();
            self.pending.insert(CacheFlags::syntax());
            self.shape_cache.clear();
        }
    }

    pub(super) fn today(&self) -> Date {
        self.service.today()
    }

    pub(super) fn ensure_decorations(&mut self) {
        let (sel_now_start, sel_now_end) = self.buffer.selection_range();
        let text_changed = self.buffer.rev() != self.last_rev;
        // Transclude targets can change on disk without the buffer
        // changing (external editor, another pane): a stat mismatch
        // forces a decorations rebuild, which re-reads them.
        if self.transcludes_stale() {
            self.pending.insert(CacheFlags::decorations());
        }
        // Fast path: nothing changed and nothing pending — skip entirely.
        if self.pending.is_empty()
            && !text_changed
            && self.decorations.is_some()
            && self.last_deco_source == Some(self.source_mode)
            && self.last_caret == self.buffer.cursor()
            && self.last_sel == (sel_now_start, sel_now_end)
            && !self.spell_force
        {
            return;
        }
        let old_caret = self.last_caret;
        let old_sel = self.last_sel;
        let source_changed = self.last_deco_source != Some(self.source_mode);
        self.last_caret = self.buffer.cursor();
        self.last_sel = (sel_now_start, sel_now_end);
        self.last_deco_source = Some(self.source_mode);
        // Exact edit chain since the last render, recorded by the
        // buffer at mutation time. Fold keys and spell ranges are
        // remapped through it; it also drives the incremental
        // reparse. When SYNTAX is pending (config or aliases
        // changed) or no chain was recorded (reload), cold-parse.
        let chain = if text_changed {
            self.buffer.take_pending_edits()
        } else {
            Vec::new()
        };
        let edit_chain: Option<&[crate::undo::AppEditSet]> =
            if text_changed && !chain.is_empty() && !self.pending.contains(CacheFlags::syntax()) {
                Some(&chain)
            } else {
                None
            };
        if let Some(chain_ref) = edit_chain {
            self.folds = self
                .folds
                .iter()
                .map(|&k| crate::undo::remap_through(chain_ref, k))
                .collect();
            // Spell ranges are byte offsets into the old text too:
            // shift them through the chain (or drop overlapped
            // ones) so underlines track their words during the
            // quiet period, instead of lagging until the recheck.
            self.spell_raw = remap_misspellings(std::mem::take(&mut self.spell_raw), chain_ref);
        }
        if text_changed {
            self.last_rev = self.buffer.rev();
            self.spell_stale = true;
        }
        let caret = self.buffer.cursor();
        let sel = self.buffer.selection_range();
        let today = self.today();
        let locale = crate::datefmt::DateLocale::from_id(&self.service.locale_id());

        // Fast path: text and source mode unchanged. The document
        // and fold ranges are unchanged too; only the per-element
        // reveal state can differ, and only on lines the old or new
        // caret/selection touches. Recompute just those lines'
        // segments against the stored `DecoStore` — no reparse, no
        // full rebuild.
        let mut built: Option<(Decorations, Rc<Document>, Rc<crate::decorations::DecoStore>)> =
            None;
        if !text_changed
            && !source_changed
            && !self.pending.contains(CacheFlags::syntax())
            // A decorations-only invalidation (a transclude target
            // changed on disk) must reach the full rebuild: the
            // reveal-only path reuses the stored transclude blocks.
            && !self.pending.contains(CacheFlags::decorations())
            && let (Some(doc_rc), Some(dec_prev), Some(store_rc)) = (
                self.document.clone(),
                self.decorations.clone(),
                self.deco_store.clone(),
            )
        {
            // Text unchanged since the doc was built (rev match
            // above), so the stored document is current.
            let affected = affected_line_indices(&dec_prev.lines, old_caret, old_sel, caret, sel);
            let mut lines = dec_prev.lines.clone();
            rebuild_affected(
                &store_rc,
                &doc_rc,
                &mut lines,
                &affected,
                caret,
                sel,
                today,
                self.source_mode,
            );
            built = Some((
                Decorations {
                    lines,
                    folds: dec_prev.folds.clone(),
                    transcludes: dec_prev.transcludes.clone(),
                },
                doc_rc,
                store_rc,
            ));
        }
        let (dec, doc_rc, store_rc) = match built {
            Some(b) => b,
            None => {
                let doc_rc = self.incremental_document(edit_chain);
                // Relative transclude targets resolve against the
                // buffer file's directory (the parent, not the file
                // itself); scratch buffers fall back to the cwd.
                let base = self.buffer.path.as_deref().and_then(|p| p.parent());
                let (dec, store) = build_with_doc(
                    &doc_rc,
                    caret,
                    sel,
                    today,
                    locale,
                    self.source_mode,
                    &self.syntax_aliases,
                    base,
                    &mut self.trans_read_cache,
                );
                (dec, doc_rc, Rc::new(store))
            }
        };
        if !self.folds_seeded {
            // `#+STARTUP: overview|folded` folds every heading;
            // `content|showall|showeverything` opens everything
            // (and suppresses the drawer default below). Other
            // STARTUP values are ignored (documented gap).
            let startup = doc_rc
                .keywords()
                .filter(|kw| kw.key_eq("startup"))
                .filter_map(|kw| {
                    doc_rc
                        .slice(kw.value().content_range())
                        .split_whitespace()
                        .next()
                        .map(|s| s.trim().to_ascii_lowercase())
                })
                .last();
            let startup_open_all = matches!(
                startup.as_deref(),
                Some("content" | "showall" | "showeverything")
            );
            if matches!(startup.as_deref(), Some("overview" | "folded")) {
                for task in doc_rc.tasks() {
                    if let Some(outline) = task.as_outline() {
                        let hs =
                            u32::from(orgcst::AstNode::range(&outline.heading()).start()) as usize;
                        self.folds.insert(hs);
                    }
                }
            }
            // Drawers start folded (PROPERTIES included) unless the
            // fold_drawers setting is off or STARTUP opens all.
            if self.core_cfg.fold_drawers && !startup_open_all {
                for f in &dec.folds {
                    if f.kind == crate::decorations::FoldKind::Drawer {
                        self.folds.insert(f.key);
                    }
                }
            }
            // `:VISIBILITY: folded/children` on an entry folds it (or
            // its children) initially; headings otherwise start open.
            for task in doc_rc.tasks() {
                let Some(outline) = task.as_outline() else {
                    continue;
                };
                let hs = u32::from(orgcst::AstNode::range(&outline.heading()).start()) as usize;
                let vis = task.property_drawer().and_then(|pd| {
                    pd.properties()
                        .find(|p| p.key_eq("VISIBILITY"))
                        .and_then(|p| p.value())
                        .map(|v| v.trim().to_lowercase())
                });
                match vis.as_deref() {
                    Some("folded") => {
                        self.folds.insert(hs);
                    }
                    Some("children") => {
                        for child in outline.children() {
                            let cs = u32::from(orgcst::AstNode::range(&child.heading()).start())
                                as usize;
                            self.folds.insert(cs);
                        }
                    }
                    _ => {}
                }
            }
            self.folds_seeded = true;
        }
        // Drop fold keys that no longer exist.
        let known: HashSet<usize> = dec.folds.iter().map(|f| f.key).collect();
        self.folds.retain(|k| known.contains(k));
        let quiet = Instant::now() < self.spell_quiet_until;
        if !self.spell_enabled {
            self.spell_raw = Vec::new();
            self.spell_stale = false;
        } else if self.spell_stale && !quiet {
            // Whole-document check over the just-parsed document:
            // coverage is always the full text. This only defers the
            // re-run until typing pauses (the SPELL_QUIET timer sets
            // spell_force, which lands here with the quiet period
            // expired) instead of rechecking every keystroke.
            let snap = self.buffer.snapshot();
            self.spell_raw =
                self.service
                    .spellcheck_document(&snap, &doc_rc, &self.spell_languages.clone());
            self.spell_stale = false;
        }
        self.spell = if self.spell_enabled {
            spell_visible(self.spell_raw.clone(), caret, quiet)
        } else {
            Vec::new()
        };
        self.spell_force = false;
        if text_changed {
            self.image_lines = self.compute_image_lines(&doc_rc, &dec);
        }
        self.decorations = Some(Rc::new(dec));
        self.document = Some(doc_rc);
        self.deco_store = Some(store_rc);
        // Decorations and syntax tree are now fresh for this text/config.
        self.pending
            .remove(CacheFlags::decorations() | CacheFlags::syntax());
        self.clear_stale_table_nav();
        // Bound the read cache to the targets this buffer references
        // and drop virtual caret/anchor positions the rebuild
        // invalidated (directive line gone, block folded, or target
        // re-read shorter).
        let referenced: Vec<PathBuf> = self
            .decorations
            .as_ref()
            .map(|d| d.transcludes.iter().map(|b| b.path.clone()).collect())
            .unwrap_or_default();
        self.trans_read_cache.retain(|p, _| referenced.contains(p));
        self.validate_virtual_positions();
        // shape_cache entries are keyed by line/segment hash and width,
        // so unchanged lines keep hitting after a rebuild.
    }

    /// Any cached transclude target's stat stamp differs from the
    /// file now (external edit, deletion, or creation)? Checked
    /// before the decorations fast path: a mismatch forces the
    /// rebuild that re-reads the target.
    fn transcludes_stale(&self) -> bool {
        self.trans_read_cache.iter().any(|(path, read)| {
            let stamp = match std::fs::metadata(path) {
                Ok(m) => (m.modified().ok(), m.len()),
                Err(_) => (None, 0),
            };
            stamp != read.stamp
        })
    }

    /// True while the caret or the selection's anchor sits inside a
    /// transclude block: the content is display-only, so edits are
    /// refused while this holds.
    pub fn virtual_active(&self) -> bool {
        self.vcaret.is_some() || self.vanchor.is_some()
    }

    /// Drop a virtual caret/anchor whose block no longer exists, is
    /// folded, or shrank under it, and clamp columns to the (possibly
    /// re-read) line lengths. The buffer's own caret stays parked at
    /// the directive line's end, so clearing needs no relocation.
    pub(super) fn validate_virtual_positions(&mut self) {
        if self.source_mode {
            self.clear_virtual();
            return;
        }
        let Some(dec) = self.decorations.clone() else {
            self.vcaret = None;
            self.vanchor = None;
            return;
        };
        let valid = |v: Option<&crate::transclude::VPos>| -> bool {
            match v {
                None => true,
                Some(v) => dec.transclude_at(v.anchor).is_some_and(|b| {
                    !self.folds.contains(&b.anchor)
                        && b.lines.as_ref().is_some_and(|ls| v.line < ls.len())
                }),
            }
        };
        if !valid(self.vcaret.as_ref()) {
            self.vcaret = None;
        }
        if !valid(self.vanchor.as_ref()) {
            self.vanchor = None;
        }
        if self.vcaret.is_none() {
            self.vselect = false;
        }
        for v in [self.vcaret.as_mut(), self.vanchor.as_mut()]
            .into_iter()
            .flatten()
        {
            if let Some(b) = dec.transclude_at(v.anchor)
                && let Some(tl) = b.lines.as_ref().and_then(|ls| ls.get(v.line))
            {
                v.col = v
                    .col
                    .min(crate::transclude::grapheme_count(&tl.text, tl.text.len()));
            }
        }
    }

    /// Document for the current text: reuse the previous one when
    /// the revision is unchanged, apply the exact recorded edit
    /// chain hop by hop when present (orgcst reuses the untouched
    /// green tree segments), and cold-parse otherwise (first build,
    /// config invalidation, reload without a chain, or any
    /// mismatch — the applied length must match the rope length
    /// or the result is discarded).
    pub(super) fn incremental_document(
        &self,
        edit_chain: Option<&[crate::undo::AppEditSet]>,
    ) -> Rc<Document> {
        if let (Some(prev), Some(chain)) = (&self.document, edit_chain) {
            let mut doc = (**prev).clone();
            let mut ok = true;
            for set in chain {
                match set.to_orgcst(doc.source()) {
                    Ok(es) => doc = doc.apply(&es),
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                debug_assert_eq!(doc.source(), self.buffer.snapshot());
                if doc.source().len() == self.buffer.len() {
                    return Rc::new(doc);
                }
            }
        }
        let text = self.buffer.snapshot();
        Rc::new(orgcst::parse_with(&text, &self.core_cfg.parse_config()))
    }

    /// Standalone image-link lines for the current document: line
    /// start -> image info, computed once per text change instead
    /// of walking every link for every line on every frame. Only the
    /// whole-line case previews (mid-paragraph and in-table images
    /// stay link text in v1). A description becomes the caption;
    /// otherwise an affiliated `#+CAPTION:` supplies it. Missing
    /// files are included so layout paints a placeholder.
    pub(super) fn compute_image_lines(
        &self,
        doc: &Document,
        dec: &Decorations,
    ) -> HashMap<usize, ImageLineInfo> {
        let mut out = HashMap::new();
        let source = self
            .buffer
            .path
            .clone()
            .unwrap_or_else(|| PathBuf::from("scratch.org"));
        for link in doc.links() {
            let r = link.range();
            let (s, e) = (u32::from(r.start()) as usize, u32::from(r.end()) as usize);
            // The line containing the link start (lines are sorted).
            let li = dec.lines.partition_point(|l| l.src_start <= s);
            if li == 0 {
                continue;
            }
            let line = &dec.lines[li - 1];
            if s < line.src_start || e > line.src_end {
                continue;
            }
            let line_text = self.buffer.slice_to_string(line.src_start..line.src_end);
            if line_text.trim() != self.buffer.slice_to_string(s..e) {
                continue;
            }
            let c = link.classified();
            match &c.target {
                orgcst::LinkTarget::File { path, .. }
                    if orgpaper_core::link::is_image_path(path) => {}
                _ => continue,
            }
            let path = match orgpaper_core::link::resolve(&source, &c) {
                orgpaper_core::link::Resolution::File { path, .. } => path,
                _ => continue,
            };
            // The link description becomes the caption shown below
            // the image. An affiliated #+CAPTION: keeps its own
            // visible keyword line above the image and does not
            // duplicate into this caption.
            let caption = link
                .description()
                .map(|d| doc.slice(d.range()).to_string())
                .filter(|t| !t.is_empty());
            out.insert(line.src_start, ImageLineInfo { path, caption });
        }
        out
    }

    /// The table widget highlight follows `table_nav`, so a nav record
    /// must not outlive the caret leaving its table (arrows/clicks out
    /// of the widget would otherwise keep the old cell lit).
    pub(super) fn clear_stale_table_nav(&mut self) {
        if self.source_mode {
            self.table_nav = None;
            return;
        }
        let Some(nav) = self.table_nav.clone() else {
            return;
        };
        let Some(doc) = self.document.clone() else {
            self.table_nav = None;
            return;
        };
        let caret = self.buffer.cursor();
        let text = doc.source();
        let mut inside = false;
        for table in doc.tables() {
            let first = table
                .rows()
                .next()
                .map(|r| u32::from(orgcst::AstNode::range(&r).start()) as usize)
                .unwrap_or(usize::MAX);
            if first != nav.table_start {
                continue;
            }
            let last_start = table
                .rows()
                .last()
                .map(|r| u32::from(orgcst::AstNode::range(&r).start()) as usize)
                .unwrap_or(first);
            let last_end = text[last_start..]
                .find('\n')
                .map(|i| last_start + i)
                .unwrap_or(text.len());
            inside = caret >= first && caret <= last_end;
            break;
        }
        if !inside {
            self.table_nav = None;
        }
    }

    /// Show a message in the workspace echo area (deferred: we may
    /// be inside this editor's own update).
    pub(super) fn echo(&self, msg: &'static str, cx: &mut Context<Self>) {
        if let Some(target) = self.context_menu_target.clone() {
            cx.defer(move |cx| {
                let _ = target.update(cx, |ws, cx| ws.echo_message(msg, cx));
            });
        }
    }

    /// Like [`Self::echo`] for owned messages (formula warnings).
    pub(super) fn echo_owned(&self, msg: String, cx: &mut Context<Self>) {
        if let Some(target) = self.context_menu_target.clone() {
            cx.defer(move |cx| {
                let _ = target.update(cx, |ws, cx| ws.echo_message(&msg, cx));
            });
        }
    }

    /// Arm a goggles highlight for the next text change (discrete
    /// commands only: undo, yank, kill, delete, transpose).
    pub(super) fn arm_goggle(&mut self) {
        self.goggle_armed = true;
    }

    pub fn set_line_numbers(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.line_numbers != on {
            self.line_numbers = on;
            cx.notify();
        }
    }

    /// 1-based absolute line number containing `src_start`.
    pub(super) fn line_number_at(&self, src_start: usize) -> Option<usize> {
        let dec = self.decorations.as_ref()?;
        let n = dec.lines.partition_point(|l| l.src_start <= src_start);
        if n == 0 { None } else { Some(n) }
    }

    /// Current pane size in px (from the last layout), for split
    /// size limits in the workspace.
    pub fn pane_size(&self) -> Option<(f32, f32)> {
        self.last_layout.as_ref().map(|c| {
            (
                f32::from(c.bounds.right() - c.bounds.left()),
                f32::from(c.bounds.bottom() - c.bounds.top()),
            )
        })
    }

    pub(super) fn after_text_change(&mut self, cx: &mut Context<Self>) {
        // Any text change returns the user to the real caret: a
        // virtual selection's absolute anchors may have shifted, and
        // typing at the parked buffer caret while a block selection
        // stays painted would be incoherent. (Typed text itself is
        // never blocked; it simply edits at the real caret.)
        self.clear_virtual();
        self.arm_spell_quiet(cx);
        if self.goggle_armed {
            self.goggle_armed = false;
            self.record_goggle(cx);
        }
        self.goal_x = None;
        // Any text change can affect layout and decorations; the
        // syntax tree is patched incrementally from the recorded
        // edit chain, so SYNTAX pending stays for config changes.
        self.pending
            .insert(CacheFlags::layout() | CacheFlags::decorations());
        // Same-buffer splits: mirror the edit into other windows
        // showing this buffer (workspace syncs the peer panes).
        // Deferred like the context-menu callback: we are inside
        // this editor's own update.
        if let Some(target) = self.context_menu_target.clone() {
            let id = self.buffer.id;
            let rope = self.buffer.rope_clone();
            let chain = self.buffer.peek_pending_edits();
            let base_rev = self.last_rev;
            let result_rev = self.buffer.rev();
            cx.defer(move |cx| {
                let _ = target.update(cx, |ws, cx| {
                    ws.sync_buffer_payload(id, rope, chain, base_rev, result_rev, cx)
                });
            });
        }
        // Shape cache is keyed by line content hash, so edited lines
        // miss and rebuild while untouched lines keep hitting.
        cx.notify();
    }

    /// Adopt an edit made in a peer pane of the same buffer:
    /// apply the recorded chain when this pane is at the chain's
    /// base revision (caret mapped through it), else fall back to
    /// adopting the rope wholesale (decorations rebuild cold).
    pub fn sync_from_peer(
        &mut self,
        rope: crop::Rope,
        chain: Vec<crate::undo::AppEditSet>,
        base_rev: u64,
        result_rev: u64,
        cx: &mut Context<Self>,
    ) {
        if self.buffer.rev() == result_rev {
            return;
        }
        if self.buffer.rev() == base_rev && !chain.is_empty() {
            self.buffer.apply_chain(
                &chain,
                false,
                crate::undo::Origin::Editor,
                false,
                "",
                None,
                None,
                None,
            );
            self.unfold_touching_edits(&chain);
        } else {
            self.buffer.sync_rope(rope);
        }
        self.buffer.set_rev(result_rev);
        self.table_nav = None;
        self.yank_span = None;
        cx.notify();
    }

    pub fn sync_saved_from_peer(&mut self, hash: u64) {
        self.buffer.mark_saved(hash);
    }

    /// Unfold every currently folded range whose hidden interval
    /// intersects the given edit chain's affected spans (in
    /// post-edit coordinates). Used after undo/redo (local,
    /// workspace-executed, and peer-synced) so a change landing
    /// inside folded text becomes visible; changes in already
    /// visible text unfold nothing.
    pub(crate) fn unfold_touching_edits(&mut self, chain: &[crate::undo::AppEditSet]) {
        let Some(dec) = self.decorations.clone() else {
            return;
        };
        // Affected span per edit, in final-text coordinates.
        let mut spans: Vec<(usize, usize)> = Vec::new();
        for (hi, set) in chain.iter().enumerate() {
            let mut delta: i64 = 0;
            for e in &set.edits {
                let ns = (e.range.start as i64 + delta).max(0) as usize;
                let ne = ns + e.replacement.len();
                let rest = &chain[hi + 1..];
                spans.push((
                    crate::undo::remap_through(rest, ns),
                    crate::undo::remap_through(rest, ne),
                ));
                delta += e.replacement.len() as i64 - (e.range.end - e.range.start) as i64;
            }
        }
        if spans.is_empty() {
            return;
        }
        for fold in &dec.folds {
            if !self.folds.contains(&fold.key) {
                continue;
            }
            let fs = crate::undo::remap_through(chain, fold.start);
            let fe = crate::undo::remap_through(chain, fold.end);
            let touched = spans.iter().any(|&(s, e)| {
                if s == e {
                    s >= fs && s < fe
                } else {
                    s < fe && e > fs
                }
            });
            if touched {
                self.folds.remove(&fold.key);
            }
        }
    }

    /// Snapshot variant: unfold folds whose hidden interval (in
    /// current, pre-adopt coordinates) intersects the replaced
    /// range `(s, oe)` — an insertion point inside a folded range
    /// counts (restored content under a folded ancestor).
    pub(crate) fn unfold_for_replaced_range(&mut self, s: usize, oe: usize) {
        let Some(dec) = self.decorations.clone() else {
            return;
        };
        for fold in &dec.folds {
            if !self.folds.contains(&fold.key) {
                continue;
            }
            let touched = if s == oe {
                fold.start <= s && s < fold.end
            } else {
                s < fold.end && oe > fold.start
            };
            if touched {
                self.folds.remove(&fold.key);
            }
        }
    }

    /// Apply a history chain coming from the workspace (service
    /// operation application or undo/redo execution). With
    /// `record`, the buffer records the entry into the shared
    /// file history; without, it only applies the text change.
    pub fn apply_history_chain(
        &mut self,
        chain: &[crate::undo::AppEditSet],
        record: bool,
        label: &str,
        hash_before: Option<u64>,
        hash_after: Option<u64>,
        cx: &mut Context<Self>,
    ) -> bool {
        let changed = self.buffer.apply_chain(
            chain,
            record,
            if record {
                crate::undo::Origin::Service
            } else {
                crate::undo::Origin::Editor
            },
            record,
            label,
            hash_before,
            hash_after,
            None,
        );
        if changed {
            self.arm_spell_quiet(cx);
            self.pending
                .insert(CacheFlags::layout() | CacheFlags::decorations());
            cx.notify();
        }
        changed
    }

    /// Adopt a snapshot text (capture/archive/refile application
    /// or their undo/redo) without recording anything.
    pub fn adopt_snapshot_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.buffer.sync_rope(crop::Rope::from(text));
        self.pending
            .insert(CacheFlags::layout() | CacheFlags::decorations() | CacheFlags::syntax());
        cx.notify();
    }

    /// Record the just-made edit for goggles highlighting (from
    /// the exact edit chain the buffer recorded), and schedule a
    /// repaint after the highlight lifetime expires.
    pub(super) fn record_goggle(&mut self, cx: &mut Context<Self>) {
        let chain = self.buffer.peek_pending_edits();
        let Some(first) = chain.first().and_then(|s| s.edits.first()) else {
            return;
        };
        let s = first.range.start;
        let old_end = chain
            .last()
            .and_then(|set| set.edits.last())
            .map(|e| e.range.end)
            .unwrap_or(s);
        let ne = crate::undo::remap_through(&chain, old_end);
        // Single-character edits (plain backspace/typing corrections)
        // don't flash: only multi-char changes (kills, regions,
        // yanks, transposes, coalesced undos) highlight. Counted
        // in characters, not bytes — deleting one Cyrillic letter
        // (2 bytes) is still a single-character edit.
        let replaced: String = chain
            .iter()
            .flat_map(|set| set.edits.iter())
            .map(|e| e.replaced.as_str())
            .collect();
        let inserted: String = chain
            .iter()
            .flat_map(|set| set.edits.iter())
            .map(|e| e.replacement.as_str())
            .collect();
        if !goggle_worthy(&replaced, &inserted) {
            return;
        }
        let kind = if first.range.start == first.range.end {
            0
        } else if ne == s {
            1
        } else {
            2
        };
        self.goggles.push((s, ne, kind, Instant::now()));
        if self.goggles.len() > 24 {
            let excess = self.goggles.len() - 24;
            self.goggles.drain(0..excess);
        }
        cx.spawn(
            async move |this: WeakEntity<EditorView>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(210))
                    .await;
                let _ = this.update(cx, |_, cx| cx.notify());
            },
        )
        .detach();
    }

    pub fn set_search_highlight(
        &mut self,
        highlight: Option<(String, Option<(usize, usize)>)>,
        cx: &mut Context<Self>,
    ) {
        self.search_highlight = highlight;
        cx.notify();
    }

    // -- save -----------------------------------------------------------------

    pub fn save(&mut self) -> Result<Option<u64>, String> {
        let Some(path) = self.buffer.path.clone() else {
            return Ok(None);
        };
        let snap = self.buffer.snapshot();
        let hash = self
            .service
            .write_file(&path, &snap, self.buffer.saved_hash)
            .map_err(|e| e.to_string())?;
        self.buffer.mark_saved(hash);
        Ok(Some(hash))
    }

    /// Save ignoring the visited-hash check (user confirmed
    /// overwriting a file that changed on disk — see workspace).
    /// Emacs-lock and IO errors still refuse the write.
    pub fn save_force(&mut self) -> Result<Option<u64>, String> {
        let Some(path) = self.buffer.path.clone() else {
            return Ok(None);
        };
        let snap = self.buffer.snapshot();
        let hash = self
            .service
            .write_file(&path, &snap, None)
            .map_err(|e| e.to_string())?;
        self.buffer.mark_saved(hash);
        Ok(Some(hash))
    }

    // -- structural actions -----------------------------------------------------

    fn apply_edited(&mut self, edited: orgpaper_core::ops::Edited, cx: &mut Context<Self>) {
        // Structural ops (todo cycling, checkbox toggles, service
        // transforms) act on the buffer text. Transclude block content
        // is display-only — the caret never sits in one — so no op can
        // target it.
        self.buffer.apply_edited(&edited, Group::New);
        self.after_text_change(cx);
    }

    pub fn apply_core_edited(
        &mut self,
        edited: orgpaper_core::ops::Edited,
        cx: &mut Context<Self>,
    ) {
        self.apply_edited(edited, cx);
    }

    /// Rebuild the layout synchronously so IME/platform queries never
    /// see a stale (previous-frame) layout.
    pub(super) fn refresh_layout_for_ime(
        &mut self,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Rc<LayoutCache>> {
        self.ensure_decorations();
        let bounds = self.last_layout.as_ref()?.bounds;
        let cache = build_layout(self, bounds, window, cx);
        self.last_layout = Some(cache.clone());
        Some(cache)
    }
}
