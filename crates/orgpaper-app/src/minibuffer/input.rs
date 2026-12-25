use super::*;

fn off16(text: &str, utf16: usize) -> usize {
    let mut u = 0;
    for (i, c) in text.char_indices() {
        if u >= utf16 {
            return i;
        }
        u += c.len_utf16();
    }
    text.len()
}

fn to16(text: &str, off: usize) -> usize {
    text[..off.min(text.len())]
        .chars()
        .map(|c| c.len_utf16())
        .sum()
}

impl EntityInputHandler for MinibufferView {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        actual: &mut Option<std::ops::Range<usize>>,
        _w: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let t = self.state.input.clone();
        let a = off16(&t, range.start);
        let b = off16(&t, range.end);
        *actual = Some(to16(&t, a)..to16(&t, b));
        Some(t[a..b].to_string())
    }

    fn selected_text_range(
        &mut self,
        _i: bool,
        _w: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let (a, b) = (self.anchor.min(self.head), self.anchor.max(self.head));
        Some(UTF16Selection {
            range: to16(&self.state.input, a)..to16(&self.state.input, b),
            reversed: self.anchor > self.head,
        })
    }

    fn marked_text_range(
        &self,
        _w: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked
            .map(|(a, b)| to16(&self.state.input, a)..to16(&self.state.input, b))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (a, b) = match range {
            Some(r) => {
                let t = self.state.input.clone();
                (off16(&t, r.start), off16(&t, r.end))
            }
            None => self
                .marked
                .unwrap_or((self.anchor.min(self.head), self.anchor.max(self.head))),
        };
        self.replace(a, b, new_text);
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        new_text: &str,
        new_sel: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (a, b) = match range {
            Some(r) => {
                let t = self.state.input.clone();
                (off16(&t, r.start), off16(&t, r.end))
            }
            None => self
                .marked
                .unwrap_or((self.anchor.min(self.head), self.anchor.max(self.head))),
        };
        self.replace(a, b, new_text);
        if new_text.is_empty() {
            self.marked = None;
        } else {
            self.marked = Some((a, a + new_text.len()));
            if let Some(sel) = new_sel {
                let base = to16(&self.state.input, a);
                let t = self.state.input.clone();
                self.anchor = off16(&t, base + sel.start);
                self.head = off16(&t, base + sel.end);
            }
        }
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        bounds: Bounds<Pixels>,
        _w: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.last_line.as_ref()?;
        let t = self.state.input.clone();
        let a = off16(&t, range.start);
        let b = off16(&t, range.end);
        Some(Bounds::new(
            point(
                bounds.left() + line.x_for_index(a) - px(self.input_scroll_dx),
                bounds.top(),
            ),
            size(
                (line.x_for_index(b) - line.x_for_index(a)).max(px(1.0)),
                px(24.0),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _w: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_bounds?;
        let line = self.last_line.as_ref()?;
        let x = f32::from(point.x) - f32::from(bounds.left()) + self.input_scroll_dx;
        let idx = line.closest_index_for_x(px(x.max(0.0)));
        Some(to16(&self.state.input.clone(), idx))
    }
}

