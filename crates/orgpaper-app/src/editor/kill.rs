use super::*;

impl EditorView {
    pub(super) fn on_backspace(
        &mut self,
        _: &EditorBackspace,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        if self.backspace_at_cell_start(cx) {
            return;
        }
        self.arm_goggle();
        self.buffer.backspace();
        self.after_text_change(cx);
    }

    pub(super) fn on_delete(&mut self, _: &EditorDelete, _w: &mut Window, cx: &mut Context<Self>) {
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        if self.delete_at_cell_end(cx) {
            return;
        }
        self.arm_goggle();
        self.buffer.delete_forward();
        self.after_text_change(cx);
    }

    /// Ctrl+Backspace: delete the word before the caret (the
    /// selection, when there is one). Kill-ring semantics match
    /// M-Backspace (`kill_word`).
    pub(super) fn on_backspace_word(
        &mut self,
        _: &EditorBackspaceWord,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.yank_span = None;
        self.mark_mode = false;
        if self.buffer.anchor != self.buffer.head && self.buffer.delete_selection(Group::New) {
            self.last_was_kill = false;
            self.after_text_change(cx);
            return;
        }
        self.kill_word(false, cx);
    }

    /// Ctrl+Delete: delete the word after the caret.
    pub(super) fn on_delete_word(
        &mut self,
        _: &EditorDeleteWord,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.yank_span = None;
        self.mark_mode = false;
        if self.buffer.anchor != self.buffer.head && self.buffer.delete_selection(Group::New) {
            self.last_was_kill = false;
            self.after_text_change(cx);
            return;
        }
        self.kill_word(true, cx);
    }

    /// Ctrl+Shift+Backspace/Delete: clear the whole logical line,
    /// leaving an empty line behind (the newline itself stays, so
    /// the following line is untouched) with the caret on it. In a
    /// live table cell only the cell content is cleared.
    pub(super) fn on_kill_whole_line(
        &mut self,
        _: &EditorKillWholeLine,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.yank_span = None;
        if !self.source_mode
            && let Some((rs, re)) = self.table_cell_at_caret().map(|(_, _, _, range)| range)
            && rs < re
        {
            self.kill_range(rs, re, cx);
            return;
        }
        let caret = self.buffer.cursor();
        let line_start = self
            .buffer
            .slice_to_string(..caret)
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let line_end = self
            .buffer
            .slice_to_string(caret..)
            .find('\n')
            .map(|i| caret + i)
            .unwrap_or(self.buffer.len());
        if line_start < line_end {
            self.kill_range(line_start, line_end, cx);
        } else {
            self.buffer.collapse(line_start);
            self.mark_mode = false;
            cx.notify();
        }
    }

    pub(super) fn kill_range(&mut self, start: usize, end: usize, cx: &mut Context<Self>) {
        if end <= start {
            return;
        }
        let killed = self.buffer.slice_to_string(start..end);
        let append = self.last_was_kill;
        self.arm_goggle();
        self.buffer.replace_range(start, end, "", Group::New);
        ring_push(killed.clone(), append);
        set_clipboard(cx, &killed);
        self.last_was_kill = true;
        self.yank_span = None;
        self.mark_mode = false;
        self.after_text_change(cx);
    }

    /// C-k: kill to end of line (or the newline itself at line end).
    /// Inside a table cell it kills only to the end of the cell
    /// content, never past the closing pipe or the newline into the
    /// next row (which merged two rows into one malformed line and
    /// crashed `paint_table`).
    pub fn kill_line(&mut self, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        let cell_end = self.table_cell_at_caret().map(|(_, _, _, (_, end))| end);
        if let Some((start, end)) = kill_line_range(&self.buffer.snapshot(), caret, cell_end) {
            self.kill_range(start, end, cx);
        }
    }

    pub fn kill_word(&mut self, forward: bool, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        if forward {
            let end = word_forward_pos(&self.buffer.snapshot(), caret);
            self.kill_range(caret, end, cx);
        } else {
            let start = word_backward_pos(&self.buffer.snapshot(), caret);
            self.kill_range(start, caret, cx);
        }
    }

    /// C-w: kill the current region.
    pub fn kill_region(&mut self, cx: &mut Context<Self>) {
        // Cutting read-only (virtual) content copies it to the kill
        // ring and the clipboard but deletes nothing.
        if self.vselect {
            if let Some(text) = self.virtual_selection_text().filter(|t| !t.is_empty()) {
                ring_push(text.clone(), self.last_was_kill);
                set_clipboard(cx, &text);
                self.last_was_kill = true;
            }
            cx.notify();
            return;
        }
        let (a, b) = self.buffer.selection_range();
        if a < b {
            self.kill_range(a, b, cx);
        }
    }

    /// M-w: copy the current region to the kill ring (and clipboard),
    /// then deactivate the mark (selection collapses to point).
    pub fn copy_region(&mut self, cx: &mut Context<Self>) {
        // An active selection touching transclude blocks copies the
        // display text (virtual lines join with newlines).
        if self.vselect
            && let Some(text) = self.virtual_selection_text()
        {
            if !text.is_empty() {
                ring_push(text.clone(), false);
                set_clipboard(cx, &text);
            }
            self.last_was_kill = false;
            self.yank_span = None;
            self.mark_mode = false;
            // Like the real branch below, copying deactivates the
            // (virtual) mark.
            self.clear_virtual();
            cx.notify();
            return;
        }
        let (a, b) = self.buffer.selection_range();
        if a < b {
            let text = self.buffer.slice_to_string(a..b);
            ring_push(text.clone(), false);
            set_clipboard(cx, &text);
            self.last_was_kill = false;
            self.yank_span = None;
            self.mark_mode = false;
            let head = self.buffer.cursor();
            self.buffer.collapse(head);
            cx.notify();
        }
    }

    /// Kill-ring head snapshot for capture `%c`/`%^C` defaults
    /// (syncs an external clipboard first, like `yank`).
    pub fn kill_ring_head(&mut self, cx: &mut Context<Self>) -> Option<String> {
        sync_external_clipboard(cx);
        ring_snapshot().into_iter().next()
    }

    /// C-y: yank the most recent kill-ring entry.
    pub fn yank(&mut self, cx: &mut Context<Self>) {
        sync_external_clipboard(cx);
        let Some(text) = ring_snapshot().into_iter().next() else {
            return;
        };
        let (a, _) = self.buffer.selection_range();
        let len = text.len();
        self.arm_goggle();
        self.buffer.insert_at_cursor(&text, Group::New);
        self.yank_span = Some((a, a + len, 0));
        self.mark_mode = false;
        self.last_was_kill = false;
        self.after_text_change(cx);
    }

    /// M-y: replace the just-yanked text with the next older ring entry.
    pub fn yank_pop(&mut self, cx: &mut Context<Self>) {
        let Some((s, e, idx)) = self.yank_span else {
            return;
        };
        let entries = ring_snapshot();
        if entries.len() <= 1 {
            return;
        }
        let nidx = (idx + 1) % entries.len();
        let text = entries[nidx].clone();
        let len = text.len();
        self.arm_goggle();
        self.buffer.replace_range(s, e, &text, Group::New);
        self.yank_span = Some((s, s + len, nidx));
        self.after_text_change(cx);
    }

    /// C-t: transpose the characters before/after point.
    pub fn transpose_chars(&mut self, cx: &mut Context<Self>) {
        // Emacs transpose-chars never crosses a newline: at end of
        // line it swaps the last two characters of the line; at the
        // start of a line it swaps the first two characters.
        let caret = self.buffer.cursor();
        let text = self.buffer.snapshot();
        if text.is_empty() {
            return;
        }
        let line_start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let line_end = text[caret..]
            .find('\n')
            .map(|i| caret + i)
            .unwrap_or(text.len());
        let (a, b, c) = if caret >= line_end {
            // End of line: swap the last two graphemes of the line.
            if caret == line_start {
                return;
            }
            let p1 = prev_grapheme_boundary(&text, caret);
            if p1 <= line_start {
                return;
            }
            let p2 = prev_grapheme_boundary(&text, p1);
            if p2 < line_start {
                return;
            }
            (p2, p1, caret)
        } else if caret <= line_start {
            // Start of line: swap the first two graphemes.
            let n1 = next_grapheme_boundary(&text, caret);
            if n1 >= line_end {
                return;
            }
            let n2 = next_grapheme_boundary(&text, n1);
            (caret, n1, n2)
        } else {
            // Middle of line: swap grapheme before and after point.
            let p1 = prev_grapheme_boundary(&text, caret);
            let n1 = next_grapheme_boundary(&text, caret);
            if n1 > line_end {
                return;
            }
            (p1, caret, n1)
        };
        if a >= b || b >= c {
            return;
        }
        let left = text[a..b].to_string();
        let right = text[b..c].to_string();
        self.arm_goggle();
        self.buffer
            .replace_range(a, c, &format!("{right}{left}"), Group::New);
        self.buffer.collapse(c);
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        self.after_text_change(cx);
    }

    /// M-t: transpose the words before/after point.
    pub fn transpose_words(&mut self, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        let text = self.buffer.snapshot();
        // Emacs: with no word after point (end of line/buffer), the
        // last two words of the line/buffer are transposed.
        let Some((ws, we)) = word_range_after(&text, caret).or_else(|| {
            let last = word_range_before(&text, text.len())?;
            let prev = word_range_before(&text, last.0)?;
            Some((last.0, last.1)).map(|w| {
                let _ = prev;
                w
            })
        }) else {
            return;
        };
        let Some((bs, be)) = word_range_before(&text, ws) else {
            return;
        };
        if bs >= we {
            return;
        }
        let before = text[bs..be].to_string();
        let middle = text[be..ws].to_string();
        let after = text[ws..we].to_string();
        let replacement = format!("{after}{middle}{before}");
        self.arm_goggle();
        self.buffer.replace_range(bs, we, &replacement, Group::New);
        self.buffer.collapse(we);
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        self.after_text_change(cx);
    }

    /// M-q: fill the current paragraph to ~72 columns. A list item
    /// fills as one paragraph: the bullet line keeps its exact
    /// marker prefix and continuation lines align under the item
    /// text. Headings/tables/src blocks stay untouched.
    pub fn fill_paragraph(&mut self, cx: &mut Context<Self>) {
        let caret = self.buffer.cursor();
        let text = self.buffer.snapshot();
        let (line_start, line_end) = line_range_at(&text, caret);
        // Never rewrap inside a src/example block.
        {
            let mut in_src = false;
            for line in text[..line_start].lines() {
                let t = line.trim_start().to_lowercase();
                if t.starts_with("#+begin_src") || t.starts_with("#+begin_example") {
                    in_src = true;
                } else if t.starts_with("#+end_src") || t.starts_with("#+end_example") {
                    in_src = false;
                }
            }
            if in_src {
                return;
            }
        }
        // List item (bullet line or its continuation): fill the
        // item paragraph the caret is in, if any.
        if let Some(info) = list_item_at(&text, caret).or_else(|| list_parent_item(&text, caret)) {
            let Some((start, end, replacement)) = list_paragraph_fill(&text, caret, &info) else {
                return;
            };
            let new_caret = caret.min(start + replacement.len());
            self.buffer
                .replace_range(start, end, &replacement, Group::New);
            self.buffer.collapse(new_caret);
            self.last_was_kill = false;
            self.yank_span = None;
            self.mark_mode = false;
            self.after_text_change(cx);
            return;
        }
        if !fillable_line(&text[line_start..line_end]) {
            return;
        }
        let (mut start, mut end) = (line_start, line_end);
        // Expand over sibling fillable lines.
        loop {
            if start == 0 {
                break;
            }
            let prev_end = start - 1;
            let prev_start = text[..prev_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
            if !fillable_line(&text[prev_start..prev_end]) {
                break;
            }
            start = prev_start;
        }
        loop {
            if end >= text.len() {
                break;
            }
            let next_start = end + 1;
            let next_end = text[next_start..]
                .find('\n')
                .map(|i| next_start + i)
                .unwrap_or(text.len());
            if !fillable_line(&text[next_start..next_end]) {
                break;
            }
            end = next_end;
        }
        let para = &text[start..end];
        let indent_len = para.len() - para.trim_start_matches([' ', '\t']).len();
        let indent = &para[..indent_len];
        let words = fill_tokens(para);
        if words.len() < 2 {
            return;
        }
        let replacement = fill_wrapped(&words, indent, indent, 72);
        let new_caret = caret.min(start + replacement.len());
        self.buffer
            .replace_range(start, end, &replacement, Group::New);
        self.buffer.collapse(new_caret);
        self.last_was_kill = false;
        self.yank_span = None;
        self.mark_mode = false;
        self.after_text_change(cx);
    }

    pub fn copy_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_copy(&EditorCopy, window, cx);
    }

    pub fn cut_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_cut(&EditorCut, window, cx);
    }

    pub fn paste_from_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_paste(&EditorPaste, window, cx);
    }
}
