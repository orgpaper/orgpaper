//! Keystroke dispatch: a mode stack. Keys are offered to the modes
//! top-down (highest priority first); the first mode that takes the
//! key wins. The stack replaces the flat if-chain this file used to
//! be: each capturing state (minibuffer, search, repeat-mode, ...) is
//! one mode, and [`Mode::Text`] is the base frame every keystroke ends
//! at (editor keys, contextual sequences, the global key trie).

use super::*;

/// One frame of the keystroke mode stack, in [`MODES`] order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The floating agenda dispatcher popup is open (single-key
    /// dispatch; the minibuffer is never open then).
    AgendaDispatcher,
    /// An in-window fallback context menu is open (arrow-key
    /// navigation; the native popup window handles its own keys).
    ContextMenu,
    /// The minibuffer prompt is open (text input, confirm, file,
    /// date and spell modes).
    Minibuffer,
    /// Incremental search inside the agenda panel (C-s / C-r).
    AgendaSearch,
    /// Incremental search in the editor (isearch, C-s / C-r).
    Search,
    /// The agenda panel is focused (read-only panel map).
    AgendaPanel,
    /// Emacs repeat-mode is active (resize / other-window maps).
    Repeat,
    /// A key prefix is pending: which-key paging (C-h n / C-h p).
    WhichKey,
    /// The base text frame: editor keys, contextual C-c sequences,
    /// prefix arguments and the global key trie.
    Text,
}

/// The mode stack in dispatch order: capturing modes first, the base
/// [`Mode::Text`] last.
const MODES: &[Mode] = &[
    Mode::AgendaDispatcher,
    Mode::ContextMenu,
    Mode::Minibuffer,
    Mode::AgendaSearch,
    Mode::Search,
    Mode::AgendaPanel,
    Mode::Repeat,
    Mode::WhichKey,
    Mode::Text,
];

/// Whether a raw keystroke, before any keymap interpretation,
/// would edit buffer text: character input, deletion, RET, the
/// Emacs kill/yank/transpose chords, and the system cut/paste
/// chords. Movement, selection, and pending-prefix keys (whose
/// completed command is guarded in `exec_command`) return false.
/// Table-aware exceptions (RET/Tab navigation in a live table)
/// are the caller's business.
fn keystroke_may_modify(ks: &gpui::Keystroke, profile: KeymapProfile) -> bool {
    let m = &ks.modifiers;
    let plain = !m.control && !m.alt && !m.platform;
    if plain && ks.key_char.is_some() {
        return true;
    }
    if plain && matches!(ks.key.as_str(), "backspace" | "delete" | "enter") {
        return true;
    }
    // RET with exactly one modifier inserts too (heading / list
    // item insertion); chords with none or several are unbound.
    if ks.key == "enter"
        && [m.control, m.alt, m.platform]
            .iter()
            .filter(|b| **b)
            .count()
            == 1
    {
        return true;
    }
    if profile.is_emacs() {
        if let Some(chord) = normalize_for(ks, profile) {
            return matches!(
                chord,
                Chord {
                    ctrl: true,
                    alt: false,
                    cmd: false,
                    shift: false,
                    key: _,
                } if matches!(chord.key.as_str(), "d" | "k" | "w" | "y" | "t")
            ) || matches!(
                chord,
                Chord {
                    ctrl: false,
                    alt: true,
                    cmd: false,
                    ..
                } if matches!(chord.key.as_str(), "y" | "d" | "t" | "q" | "backspace")
            );
        }
        return false;
    }
    if profile.is_system() {
        let primary = if profile.is_system_mac() {
            m.platform && !m.alt && !m.control
        } else {
            m.control && !m.platform && !m.alt
        };
        return primary && matches!(ks.key.as_str(), "x" | "v");
    }
    false
}

/// What a mode did with a keystroke.
enum ModeOutcome {
    /// The key is consumed: stop propagation and dispatch.
    Consumed,
    /// The mode owns the key but does not consume it: stop dispatch
    /// and leave propagation to the view hierarchy (the key may still
    /// reach the focused editor, e.g. as text input).
    Owned,
    /// The mode does not handle the key: offer it to the next mode.
    Pass,
}

impl WorkspaceView {
    /// Global keystroke handling (registered as a GPUI interceptor).
    pub fn handle_keystroke(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        if ks.key == "shift" {
            self.set_shift_held(true, cx);
        }
        for mode in MODES {
            match self.dispatch_mode(*mode, ks, window, cx) {
                ModeOutcome::Consumed => {
                    cx.stop_propagation();
                    return;
                }
                ModeOutcome::Owned => return,
                ModeOutcome::Pass => {}
            }
        }
    }

    /// Offer the keystroke to one mode of the stack.
    fn dispatch_mode(
        &mut self,
        mode: Mode,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ModeOutcome {
        match mode {
            Mode::AgendaDispatcher => self.mode_agenda_dispatcher(ks, window, cx),
            Mode::ContextMenu => self.mode_context_menu(ks, window, cx),
            Mode::Minibuffer => self.mode_minibuffer(ks, window, cx),
            Mode::AgendaSearch => self.mode_agenda_search(ks, window, cx),
            Mode::Search => self.mode_search(ks, window, cx),
            Mode::AgendaPanel => self.mode_agenda_panel(ks, window, cx),
            Mode::Repeat => self.mode_repeat(ks, window, cx),
            Mode::WhichKey => self.mode_which_key(ks, cx),
            Mode::Text => self.mode_text(ks, window, cx),
        }
    }

    /// The floating agenda dispatcher captures keys while open
    /// (single-key dispatch; the minibuffer is never open then).
    fn mode_agenda_dispatcher(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ModeOutcome {
        if !self.agenda_dispatcher_open {
            return ModeOutcome::Pass;
        }
        if self.handle_agenda_dispatcher_key(ks, window, cx) {
            ModeOutcome::Consumed
        } else {
            ModeOutcome::Pass
        }
    }

    /// In-window fallback context menus capture the arrow keys (the
    /// native popup window handles its own keys).
    fn mode_context_menu(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ModeOutcome {
        if self.handle_context_menu_key(ks, window, cx) {
            ModeOutcome::Consumed
        } else {
            ModeOutcome::Pass
        }
    }

    /// The minibuffer prompt is open and owns every keystroke while
    /// open: confirm prompts answer on a single keypress (y/n/r/s/d/c;
    /// C-h in the Emacs profile or ? in the system profile toggles the
    /// explanation panel), and the input text takes the Emacs and
    /// system editing chords. Keys the prompt does not handle stop
    /// dispatch here without consuming them, so they reach the view
    /// hierarchy rather than the editor behind the prompt.
    fn mode_minibuffer(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ModeOutcome {
        if !self.minibuffer.read(cx).is_open() {
            return ModeOutcome::Pass;
        }
        let profile = self.keymap.profile();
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
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
            }
            // Plain `h` toggles help too (the clickable (h)elp chip
            // sends the same key), in both profiles.
            if !ks.modifiers.control
                && !ks.modifiers.alt
                && !ks.modifiers.platform
                && !ks.modifiers.shift
                && ks.key == "h"
                && matches!(
                    self.pending_confirm,
                    Some(ConfirmKind::SaveAnyway { .. } | ConfirmKind::EditAnyway { .. })
                )
            {
                self.confirm_help = !self.confirm_help;
                cx.stop_propagation();
                cx.notify();
                return ModeOutcome::Consumed;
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
                    return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
            }
            "enter" => {
                self.handle_minibuffer_accept(window, cx);
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            "up" => {
                move_sel(self, -1, cx);
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            "down" => {
                move_sel(self, 1, cx);
                cx.stop_propagation();
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
            }
            "home" if ks.modifiers.shift && !ks.modifiers.control && !ks.modifiers.alt => {
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.extend_home();
                    mcx.notify();
                });
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            "end" if ks.modifiers.shift && !ks.modifiers.control && !ks.modifiers.alt => {
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.extend_end();
                    mcx.notify();
                });
                cx.stop_propagation();
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
            }
            "tab" if is_file && !ks.modifiers.control && !ks.modifiers.alt => {
                self.find_file_tab(cx);
                cx.stop_propagation();
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
            }
            _ => {}
        }
        // C-x h in the minibuffer: select the whole input.
        // The C-x prefix was recorded on the previous
        // keystroke (below); any other key drops it and is
        // then processed normally.
        if profile.is_emacs() && self.minibuffer_ctrl_x_pending {
            self.minibuffer_ctrl_x_pending = false;
            if ks.key == "h" && !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform
            {
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.select_all();
                    mcx.notify();
                });
                cx.stop_propagation();
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
            }
            if profile.is_emacs() && chord == Chord::ctrl("x") {
                self.minibuffer_ctrl_x_pending = true;
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            if profile.is_emacs() && chord == Chord::ctrl("g") {
                self.pending_confirm = None;
                self.close_minibuffer(window, cx);
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            if chord == Chord::ctrl("n") {
                move_sel(self, 1, cx);
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            if chord == Chord::ctrl("p") {
                move_sel(self, -1, cx);
                cx.stop_propagation();
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
            }
            if profile.is_emacs() && chord == Chord::ctrl("e") {
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.go_to_end();
                    mcx.notify();
                });
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            if profile.is_emacs() && chord == Chord::ctrl("b") {
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.move_left();
                    mcx.notify();
                });
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            if profile.is_emacs() && chord == Chord::ctrl("f") {
                self.minibuffer.update(cx, |mb, mcx| {
                    mb.move_right();
                    mcx.notify();
                });
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            if is_file && chord == Chord::ctrl("w") {
                self.find_file_kill_component(cx);
                cx.stop_propagation();
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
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
                    return ModeOutcome::Consumed;
                }
            }
        }
        ModeOutcome::Owned
    }

    /// Incremental search inside the agenda panel consumes keys while
    /// active (C-s / C-r), ahead of the panel map.
    fn mode_agenda_search(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ModeOutcome {
        if self.agenda.search_active && self.handle_agenda_search_key(ks, window, cx) {
            ModeOutcome::Consumed
        } else {
            ModeOutcome::Pass
        }
    }

    /// Incremental search in the editor consumes keys while active
    /// (C-s / C-r, F3 / primary-G in the system profile).
    fn mode_search(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ModeOutcome {
        if self.search_active && self.handle_search_key(ks, window, cx) {
            ModeOutcome::Consumed
        } else {
            ModeOutcome::Pass
        }
    }

    /// The focused agenda panel is a read-only buffer with the Emacs
    /// `org-agenda-mode-map`: letter commands, digit argument, C-u and
    /// pending prefixes (`v`, `B`). View selection lives in the
    /// dispatcher, not the panel, so `a`/`t`/`n` are commands. A
    /// pending global prefix (C-c …, C-x …) takes precedence: the next
    /// chord belongs to the key trie (C-c a is the dispatcher, not
    /// archive), so the panel only sees keys when no prefix is
    /// pending.
    fn mode_agenda_panel(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ModeOutcome {
        if !(self.agenda.focused && self.agenda.open && self.keymap.pending_len() == 0) {
            return ModeOutcome::Pass;
        }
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
            cx.notify();
            return ModeOutcome::Consumed;
        }
        // Read-only buffer: swallow the single-character keys the
        // panel map does not command, so typing never reaches the
        // editor behind it; the chords the panel does not own fall
        // through to the global layers.
        if Self::agenda_panel_swallows(ks) {
            return ModeOutcome::Consumed;
        }
        ModeOutcome::Pass
    }

    /// Whether the focused agenda panel swallows the keystroke: a
    /// single-character key the panel map does not command (a read-only
    /// buffer — typing must not reach the editor behind it).
    fn agenda_panel_swallows(ks: &gpui::Keystroke) -> bool {
        !Self::agenda_panel_falls_through(ks) && ks.key.len() == 1
    }

    /// Whether the agenda panel lets the keystroke fall through to the
    /// global layers: platform keys, Alt chords (except M-m), and the
    /// Emacs chords the panel does not own (the C-c/C-x prefixes,
    /// C-s search, …).
    fn agenda_panel_falls_through(ks: &gpui::Keystroke) -> bool {
        ks.modifiers.platform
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
                ))
    }

    /// Emacs repeat-mode with repeat MAPS (not just the last key):
    /// after any resize command, ^ } { - v all resize; after
    /// other-window, o/O cycle. Any other key exits repeat-mode and is
    /// processed normally. System-profile commands repeat by simply
    /// pressing their chord again, so stale repeat state (set by
    /// exec_command) is dropped here.
    fn mode_repeat(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ModeOutcome {
        if !self.keymap.profile().is_emacs() {
            self.clear_repeat();
            return ModeOutcome::Pass;
        }
        if !self.repeat_mode || self.keymap.pending_len() > 0 {
            return ModeOutcome::Pass;
        }
        let raw = crate::keymap::raw_chord(ks);
        if let Some(cmd) = Self::repeat_command(raw, self.repeat_kind) {
            self.exec_command(cmd, window, cx);
            return ModeOutcome::Consumed;
        }
        // Any other key exits repeat-mode and is processed normally.
        self.clear_repeat();
        ModeOutcome::Pass
    }

    fn clear_repeat(&mut self) {
        self.repeat_mode = false;
        self.repeat_cmd = None;
        self.repeat_kind = None;
    }

    /// The repeat map for `kind`: the bare keys that repeat the last
    /// command (resize: ^ } { - v; other-window: o O). Chords carrying
    /// Ctrl or Alt never repeat.
    fn repeat_command(raw: Chord, kind: Option<RepeatKind>) -> Option<Cmd> {
        if raw.ctrl || raw.alt {
            return None;
        }
        match kind {
            Some(RepeatKind::Resize) => match raw.key.as_str() {
                "^" => Some(Cmd::EnlargeWindow),
                "-" | "v" => Some(Cmd::ShrinkWindow),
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
    }

    /// which-key paging: while a prefix is pending and the popup is
    /// up, C-h n / C-h p turn its pages (the prefix stays live). Any
    /// other key leaves the popup state and is offered to the next
    /// mode.
    fn mode_which_key(&mut self, ks: &gpui::Keystroke, cx: &mut Context<Self>) -> ModeOutcome {
        if self.keymap.pending_len() == 0 {
            return ModeOutcome::Pass;
        }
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
                cx.notify();
                return ModeOutcome::Consumed;
            }
            self.which_wait = false;
            return ModeOutcome::Pass;
        }
        if self.keymap.profile().is_emacs() && raw == Chord::ctrl("h") {
            self.which_wait = true;
            cx.notify();
            return ModeOutcome::Consumed;
        }
        ModeOutcome::Pass
    }

    /// True when `ks` would edit the focused buffer past an
    /// unconfirmed on-disk change; opens the edit prompt, and the
    /// caller swallows the keystroke (answering no re-arms the
    /// question for the next attempt). RET/Tab that only navigate
    /// a live table are not edits; in source mode they are text.
    fn edit_attempt_would_modify(
        &mut self,
        ks: &gpui::Keystroke,
        profile: KeymapProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !keystroke_may_modify(ks, profile) && ks.key != "tab" {
            return false;
        }
        if ks.key == "enter" || ks.key == "tab" {
            let ed = self.focused_editor();
            let in_table = ed.read(cx).table_nav.is_some()
                || ed.update(cx, |e, _| e.table_at_caret()).is_some();
            if ks.key == "tab" {
                if !(self.source_mode && in_table) {
                    return false;
                }
            } else if !self.source_mode
                && in_table
                && !ks.modifiers.control
                && !ks.modifiers.alt
                && !ks.modifiers.platform
            {
                return false;
            }
        }
        self.prompt_edit_conflict_if_any(window, cx)
    }

    /// The base text frame: editor keys, contextual C-c sequences,
    /// prefix arguments and the global key trie. The capturing modes
    /// above the stack own their keys first; this frame takes the rest.
    fn mode_text(
        &mut self,
        ks: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ModeOutcome {
        let profile = self.keymap.profile();
        // Editing a dirty buffer whose file changed on disk asks
        // first; the keystroke is swallowed either way it is
        // answered. Pending prefixes complete into commands, which
        // `exec_command` guards instead.
        if self.keymap.pending_len() == 0 && self.edit_attempt_would_modify(ks, profile, window, cx)
        {
            cx.stop_propagation();
            return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
            }
            if ks.modifiers.control && !ks.modifiers.platform && !ks.modifiers.alt && ks.key == "s"
            {
                self.start_search(false, cx);
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            if ks.modifiers.control && !ks.modifiers.platform && !ks.modifiers.alt && ks.key == "r"
            {
                self.start_search(true, cx);
                cx.stop_propagation();
                return ModeOutcome::Consumed;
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
                return ModeOutcome::Consumed;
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
                    return ModeOutcome::Consumed;
                }
            }
        }

        // System-profile editor keys, handled here (not via GPUI
        // KeyBindings) so switching `keymap_profile` in `keybindings.toml`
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
                return ModeOutcome::Consumed;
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
                    return ModeOutcome::Consumed;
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
                    if self.prompt_edit_conflict_if_any(window, cx) {
                        cx.stop_propagation();
                        return ModeOutcome::Consumed;
                    }
                    match ks.key.as_str() {
                        "left" => ed.update(cx, |e, ecx| e.cycle_todo_dir(true, ecx)),
                        "right" => ed.update(cx, |e, ecx| e.cycle_todo_dir(false, ecx)),
                        "up" => ed.update(cx, |e, ecx| e.cycle_priority(false, ecx)),
                        _ => ed.update(cx, |e, ecx| e.cycle_priority(true, ecx)),
                    }
                    self.mark_stats_dirty(cx);
                    cx.stop_propagation();
                    return ModeOutcome::Consumed;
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
            return ModeOutcome::Consumed;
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
            return ModeOutcome::Consumed;
        }
        if ks.key == "enter" && ks.modifiers.alt && !ks.modifiers.control && !ks.modifiers.platform
        {
            let ed = self.focused_editor();
            let _ = ed.update(cx, |e, ecx| e.insert_next_list_item(ecx));
            cx.stop_propagation();
            return ModeOutcome::Consumed;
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
                    return ModeOutcome::Owned;
                }
            }
            cx.stop_propagation();
            return ModeOutcome::Consumed;
        }
        if ks.key == "enter" && !ks.modifiers.control && !ks.modifiers.alt && !ks.modifiers.platform
        {
            if in_table {
                ed.update(cx, |e, ecx| e.table_ret(ecx));
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            return ModeOutcome::Owned;
        }
        if ks.key == "escape" {
            // Live table: Esc first drops a whole-cell selection
            // (from Tab) back to a caret; with none selected it
            // falls through to the ordinary Esc handling below.
            if in_table && ed.update(cx, |e, ecx| e.escape_table_selection(ecx)) {
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            if ed.read(cx).mark_active() {
                ed.update(cx, |e, ecx| e.clear_mark(ecx));
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            if self.context_menu.is_some() {
                self.context_menu = None;
                cx.notify();
                cx.stop_propagation();
                return ModeOutcome::Consumed;
            }
            // Esc does not leave focus mode — the modeline Focus
            // button (or its profile keybinding) toggles it.
            return ModeOutcome::Owned;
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
                // Both sequences edit when they act: a table at the
                // caret, or — for C-c * — a heading to toggle.
                let will_act = self.caret_table_context(cx).is_some()
                    || (!is_ctrl_c_ctrl_c && {
                        let ed = self.focused_editor();
                        ed.update(cx, |e, _| e.heading_line_at_caret()).is_some()
                    });
                if will_act && self.prompt_edit_conflict_if_any(window, cx) {
                    cx.stop_propagation();
                    cx.notify();
                    return ModeOutcome::Consumed;
                }
                if is_ctrl_c_ctrl_c {
                    self.org_ctrl_c_ctrl_c(cx);
                } else {
                    self.org_ctrl_c_star(cx);
                }
                cx.stop_propagation();
                cx.notify();
                return ModeOutcome::Consumed;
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
                Some(p) => p.times_four(),
                None => PrefixArg::Universal(4),
            });
            self.arm_prefix_which_delay(cx);
            cx.stop_propagation();
            return ModeOutcome::Consumed;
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
                self.prefix_arg = Some(match self.prefix_arg {
                    Some(p) => p.push_digit(d),
                    None => PrefixArg::Numeric(d),
                });
            }
            self.arm_prefix_which_delay(cx);
            cx.stop_propagation();
            return ModeOutcome::Consumed;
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
                    return ModeOutcome::Consumed;
                }
                KeyOutcome::Pending => {
                    self.note_pending_started(cx);
                    return ModeOutcome::Consumed;
                }
                KeyOutcome::Unhandled => {
                    self.clear_which_state();
                    // In the focused (read-only) agenda panel an
                    // unbound completion must not leak into the
                    // editor buffer behind the panel.
                    if self.agenda.focused && self.agenda.open {
                        cx.stop_propagation();
                        return ModeOutcome::Consumed;
                    }
                }
            }
        }

        ModeOutcome::Pass
    }

    // -- drag handling ------------------------------------------------------------

    /// Central Shift tracking: titlebar Undo/Redo swap plus dynamic
    /// context-menu variants (Files labels and editor items rebuild).
    pub(crate) fn set_shift_held(&mut self, shift: bool, cx: &mut Context<Self>) {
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

    pub(crate) fn on_modifiers_changed(
        &mut self,
        ev: &gpui::ModifiersChangedEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_shift_held(ev.modifiers.shift, cx);
    }
}

#[cfg(test)]
mod mode_tests {
    use super::*;
    use gpui::{Keystroke, Modifiers};

    fn ks(key: &str) -> Keystroke {
        Keystroke {
            key: key.to_string(),
            key_char: None,
            modifiers: Modifiers::default(),
        }
    }

    fn modded(key: &str, m: Modifiers) -> Keystroke {
        Keystroke {
            key: key.to_string(),
            key_char: None,
            modifiers: m,
        }
    }

    fn typed(c: &str) -> Keystroke {
        Keystroke {
            key: c.to_string(),
            key_char: Some(c.to_string()),
            modifiers: Modifiers::default(),
        }
    }

    fn ctrl(key: &str) -> Keystroke {
        modded(
            key,
            Modifiers {
                control: true,
                ..Modifiers::default()
            },
        )
    }

    // The edit-conflict guard keys off this classification: typing
    // and killing ask, movement and unbound chords do not.
    #[test]
    fn edit_guard_classifies_keystrokes() {
        let emacs = KeymapProfile::Emacs;
        let mac = KeymapProfile::SystemMac;
        assert!(keystroke_may_modify(&typed("a"), emacs));
        assert!(keystroke_may_modify(&typed(" "), emacs));
        assert!(keystroke_may_modify(&ks("backspace"), emacs));
        assert!(keystroke_may_modify(&ks("delete"), emacs));
        assert!(keystroke_may_modify(&ks("enter"), emacs));
        assert!(keystroke_may_modify(&ctrl("d"), emacs));
        assert!(keystroke_may_modify(&ctrl("k"), emacs));
        assert!(keystroke_may_modify(&ctrl("y"), emacs));
        assert!(!keystroke_may_modify(&ctrl("f"), emacs));
        assert!(!keystroke_may_modify(&ctrl("n"), emacs));
        assert!(!keystroke_may_modify(&ctrl("a"), emacs));
        assert!(!keystroke_may_modify(&ks("tab"), emacs));
        assert!(!keystroke_may_modify(&ks("up"), emacs));
        // System profile: cut/paste on the primary modifier count,
        // the Emacs kill chords do not (they are unbound there).
        let cmd_v = modded(
            "v",
            Modifiers {
                platform: true,
                ..Modifiers::default()
            },
        );
        assert!(keystroke_may_modify(&cmd_v, mac));
        assert!(!keystroke_may_modify(&cmd_v, emacs));
        assert!(!keystroke_may_modify(&ctrl("d"), mac));
        assert!(keystroke_may_modify(&typed("a"), mac));
    }

    // The agenda panel is a read-only buffer: single-character keys it
    // does not command are swallowed, while the Emacs chords it does not
    // own fall through to the global layers. These pure rules pin that
    // split, which the mode-stack refactor must not change.

    #[test]
    fn panel_swallows_plain_typing() {
        assert!(WorkspaceView::agenda_panel_swallows(&ks("a")));
        assert!(WorkspaceView::agenda_panel_swallows(&ks("z")));
        assert!(WorkspaceView::agenda_panel_swallows(&ks("1")));
    }

    #[test]
    fn panel_lets_named_and_multichar_keys_through() {
        // Named keys are multi-character: never swallowed.
        assert!(!WorkspaceView::agenda_panel_swallows(&ks("escape")));
        assert!(!WorkspaceView::agenda_panel_swallows(&ks("enter")));
        assert!(!WorkspaceView::agenda_panel_swallows(&ks("up")));
    }

    #[test]
    fn panel_falls_through_on_unowned_chords() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        let platform = Modifiers {
            platform: true,
            ..Default::default()
        };
        // The C-c/C-x prefixes and the chords the panel does not own.
        assert!(WorkspaceView::agenda_panel_falls_through(&modded(
            "c", ctrl
        )));
        assert!(WorkspaceView::agenda_panel_falls_through(&modded(
            "x", ctrl
        )));
        assert!(WorkspaceView::agenda_panel_falls_through(&modded(
            "s", ctrl
        )));
        // Alt chords other than M-m fall through.
        assert!(WorkspaceView::agenda_panel_falls_through(&modded("x", alt)));
        // M-m is the panel's own meta key: it does not fall through.
        assert!(!WorkspaceView::agenda_panel_falls_through(&modded(
            "m", alt
        )));
        // Platform (Cmd/Super) keys always fall through.
        assert!(WorkspaceView::agenda_panel_falls_through(&modded(
            "q", platform
        )));
    }

    #[test]
    fn repeat_maps_cover_their_bare_keys() {
        // resize-window-repeat-map: ^ } { - v.
        assert_eq!(
            WorkspaceView::repeat_command(Chord::new("^"), Some(RepeatKind::Resize)),
            Some(Cmd::EnlargeWindow)
        );
        assert_eq!(
            WorkspaceView::repeat_command(Chord::new("-"), Some(RepeatKind::Resize)),
            Some(Cmd::ShrinkWindow)
        );
        assert_eq!(
            WorkspaceView::repeat_command(Chord::new("v"), Some(RepeatKind::Resize)),
            Some(Cmd::ShrinkWindow)
        );
        assert_eq!(
            WorkspaceView::repeat_command(Chord::new("}"), Some(RepeatKind::Resize)),
            Some(Cmd::EnlargeWindowHorizontally)
        );
        assert_eq!(
            WorkspaceView::repeat_command(Chord::new("{"), Some(RepeatKind::Resize)),
            Some(Cmd::ShrinkWindowHorizontally)
        );
        assert_eq!(
            WorkspaceView::repeat_command(Chord::new("x"), Some(RepeatKind::Resize)),
            None
        );
        // other-window-repeat-map: o O.
        assert_eq!(
            WorkspaceView::repeat_command(Chord::new("o"), Some(RepeatKind::OtherWindow)),
            Some(Cmd::OtherWindow)
        );
        assert_eq!(
            WorkspaceView::repeat_command(Chord::shift("o"), Some(RepeatKind::OtherWindow)),
            Some(Cmd::PrevWindow)
        );
        assert_eq!(
            WorkspaceView::repeat_command(Chord::new("x"), Some(RepeatKind::OtherWindow)),
            None
        );
        // No repeat map: nothing repeats.
        assert_eq!(WorkspaceView::repeat_command(Chord::new("^"), None), None);
    }

    #[test]
    fn repeat_maps_ignore_modified_chords() {
        // A modified chord is a new command, not a repeat.
        assert_eq!(
            WorkspaceView::repeat_command(Chord::ctrl("v"), Some(RepeatKind::Resize)),
            None
        );
        assert_eq!(
            WorkspaceView::repeat_command(Chord::alt("o"), Some(RepeatKind::OtherWindow)),
            None
        );
    }

    #[test]
    fn panel_swallows_only_unowned_single_chars() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        // A C-c chord falls through, so it is never swallowed even
        // though its key is a single character.
        assert!(!WorkspaceView::agenda_panel_swallows(&modded("c", ctrl)));
        // M-m does not fall through and is a single character: the
        // panel keeps it.
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        assert!(WorkspaceView::agenda_panel_swallows(&modded("m", alt)));
    }
}
