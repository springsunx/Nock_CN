//! Editor-only state. Native selections are UTF-16 offsets. Count logical
//! lines, not the visual rows produced by wrapping or zooming.
use super::*;

#[derive(Default)]
pub(super) struct TextIndex {
    starts: Vec<usize>,
    pairs: Vec<usize>,
    count: usize,
    endings: u8,
}

impl TextIndex {
    pub(super) fn update(&mut self, text: &str) {
        self.starts.clear();
        self.pairs.clear();
        self.count = 0;
        self.endings = 0;
        let mut units = 0;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            units += c.len_utf16();
            if c == '\r' || c == '\n' {
                self.endings |= if c == '\n' {
                    2
                } else if chars.next_if_eq(&'\n').is_some() {
                    units += 1;
                    1
                } else {
                    4
                };
                self.starts.push(units);
            }
            if c.len_utf16() == 2 {
                self.pairs.push(units);
            }
            if !c.is_whitespace() {
                self.count += 1;
            }
        }
    }

    fn ending(&self, full: bool) -> &'static str {
        match self.endings {
            0 | 1 if full => "Windows (CRLF)",
            0 | 1 => "CRLF",
            2 => "LF",
            4 => "CR",
            _ => "混合换行",
        }
    }

    fn position(&self, offset: usize) -> (usize, usize) {
        let row = self.starts.partition_point(|&p| p <= offset);
        let start = if row == 0 { 0 } else { self.starts[row - 1] };
        let extra =
            self.pairs.partition_point(|&p| p <= offset) - self.pairs.partition_point(|&p| p <= start);
        (row + 1, offset - start - extra + 1)
    }
}

// Keep native UTF-16 offsets, including supplementary characters and CRLF.
unsafe fn units(h: HWND) -> Option<Vec<u16>> {
    let n = GetWindowTextLengthW(h);
    let mut text = vec![0; n as usize + 1];
    (GetWindowTextW(h, &mut text) == n).then_some(text)
}

// Undo history belongs to the note, so a wrap change only copies the text.
unsafe fn copy_body(old: HWND, new: HWND) -> bool {
    let Some(current) = units(old) else { return false };
    SetWindowTextW(new, PCWSTR(current.as_ptr())).is_ok() && units(new).as_ref() == Some(&current)
}

impl Window {
    pub(super) fn redraw_status(&self) {
        let (pw, ph) = self.size();
        let left = self.editor_x() + 38.;
        self.invalidate(Rect::new(
            left,
            ph as f32 / self.scale - 57.,
            pw as f32 / self.scale - left - 94.,
            36.,
        ));
    }

    pub(super) fn set_zoom(&mut self, value: i32) {
        let zoom = value.clamp(50, 300);
        if self.book.zoom == zoom {
            return;
        }
        self.book.zoom = zoom;
        self.refresh_fonts(true);
        if self.preview.is_some() {
            self.redraw();
            return;
        }
        self.invalidate(self.body_track);
        self.redraw_status();
    }

    // Classic EDIT decides whether to wrap at creation. Keep the original
    // control alive until the replacement has accepted all unsaved text.
    pub(super) fn toggle_wrap(&mut self) {
        use windows::Win32::UI::Controls::{EM_GETFIRSTVISIBLELINE, EM_LINEFROMCHAR, EM_LINEINDEX};
        unsafe {
            let old = self.body;
            let wrap = !self.book.wrap;
            let read = |h, msg, index| SendMessageW(h, msg, Some(WPARAM(index)), None).0 as usize;
            let top = read(old, EM_LINEINDEX, read(old, EM_GETFIRSTVISIBLELINE, 0));
            let (start, end) = selection(old);
            // Only the editor changes. A full resize would clear the toolbar
            // hit targets until the next parent paint.
            let mut rect = RECT::default();
            if GetWindowRect(old, &mut rect).is_err() {
                return self.feedback("切换换行失败");
            }
            let mut origin = POINT {
                x: rect.left,
                y: rect.top,
            };
            if !ScreenToClient(self.h, &mut origin).as_bool() {
                return self.feedback("切换换行失败");
            }
            let Ok(new) = Self::edit(self.h, BODY, PCWSTR::null(), wrap) else {
                return self.feedback("切换换行失败");
            };
            let placed = SetWindowPos(
                new,
                Some(old),
                origin.x,
                origin.y,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE,
            );
            send(new, WM_SETFONT, read(old, WM_GETFONT, 0), 0);
            if placed.is_err() || !copy_body(old, new) {
                let _ = DestroyWindow(new);
                send(old, EM_SETSEL, start, end as isize);
                send(
                    old,
                    EM_LINESCROLL,
                    0,
                    read(old, EM_LINEFROMCHAR, top) as isize - read(old, EM_GETFIRSTVISIBLELINE, 0) as isize,
                );
                return self.feedback("切换换行失败");
            }
            let focused = GetFocus() == old;
            self.body = new;
            self.book.wrap = wrap;
            let _ = ShowWindow(new, SW_SHOWNA);
            send(new, EM_SETSEL, start, end as isize);
            let row = read(new, EM_LINEFROMCHAR, top);
            send(
                new,
                EM_LINESCROLL,
                0,
                row as isize - read(new, EM_GETFIRSTVISIBLELINE, 0) as isize,
            );
            if focused {
                let _ = SetFocus(Some(new));
            }
            let _ = DestroyWindow(old);
            self.invalidate(self.body_track);
            self.redraw_status();
        }
    }

    pub(super) fn draw_status(
        &self,
        g: &Gfx,
        hits: &mut Vec<(Rect, Action)>,
        r: Rect,
        status: &str,
        color: Color,
        priority: bool,
    ) {
        let colors = theme::colors();
        let font = &g.fonts.small;
        let measure = |s: &str| g.text_width(s, font).ceil() + 13.;
        let preview = self.preview.is_some();
        let (wrap_text, wrap_width) = if preview {
            ("编辑", 39.)
        } else if r.w >= 375. {
            ("自动换行", 62.)
        } else {
            ("换行", 39.)
        };
        let wrap = Rect::new(r.x + r.w - wrap_width - 4., r.y + 3., wrap_width, 25.);
        let action = if preview { Action::Preview } else { Action::Wrap };
        if self.hot == Some(action) || preview || self.book.wrap {
            g.fill_rrect(
                wrap,
                6.,
                if self.hot == Some(action) {
                    colors.overlay(0.12)
                } else {
                    colors.active.fade(0.7)
                },
            );
        }
        g.text(
            wrap_text,
            wrap,
            font,
            if preview || self.book.wrap {
                colors.blue
            } else {
                colors.secondary
            },
            Align::Center,
        );
        hits.push((wrap, action));
        let mut right = wrap.x - 4.;
        if self.save_error.is_some() {
            g.text(
                status,
                Rect::new(r.x, r.y, right - r.x, r.h),
                font,
                color,
                Align::Left,
            );
            return;
        }
        let count = format!("{} 字", self.stats.count);
        let count_width = measure(&count);
        if right - r.x >= count_width + 53. {
            right -= count_width;
            let count_rect = Rect::new(right, r.y, count_width, r.h);
            g.text(
                &count,
                count_rect,
                font,
                if self.hot == Some(Action::Properties) {
                    colors.text
                } else {
                    colors.muted
                },
                Align::Center,
            );
            hits.push((count_rect, Action::Properties));
        }
        let (row, col) = self.stats.position(caret(self.body));
        let available = right - r.x;
        let mut position = if preview {
            "Markdown 预览".to_string()
        } else if available >= 180. {
            format!("第 {row} 行，第 {col} 列")
        } else {
            format!("{row} 行 {col} 列")
        };
        if !preview && available < 180. && measure(&position) > available {
            position = format!("{row}:{col}");
        }
        let zoom = format!("{}%", self.book.zoom);
        let ending = self.stats.ending(available >= 350.);
        let fields = [position.as_str(), zoom.as_str(), ending, "UTF-8"];
        let widths = fields.map(measure);
        let full = measure(status);
        let reserve = if priority {
            full.min(available)
        } else if available >= widths[0] + 52. {
            52.
        } else {
            0.
        };
        let mut total = 0.;
        let mut shown = 0;
        for width in widths {
            if total + width > available - reserve {
                break;
            }
            total += width;
            shown += 1;
        }
        let free = available - total;
        let label = if !priority && full > free && status.starts_with("已保存") {
            "已保存"
        } else {
            status
        };
        if priority || measure(label) <= free {
            g.text(label, Rect::new(r.x, r.y, free, r.h), font, color, Align::Left);
        }
        let mut x = right - total;
        for i in 0..shown {
            if x > r.x + 1. {
                g.line((x, r.y + 9.), (x, r.y + r.h - 9.), 1., colors.overlay(0.11));
            }
            g.text(
                fields[i],
                Rect::new(x, r.y, widths[i], r.h),
                font,
                colors.secondary,
                Align::Center,
            );
            x += widths[i];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_positions_count_unicode_and_empty_lines() {
        let mut stats = TextIndex::default();
        stats.update("甲📝\r\n\r\n乙📝");
        assert_eq!(stats.position(0), (1, 1));
        assert_eq!(stats.position(3), (1, 3));
        assert_eq!(stats.position(5), (2, 1));
        assert_eq!(stats.position(7), (3, 1));
        assert_eq!(stats.position(10), (3, 3));
        assert_eq!(stats.count, 4);
        assert_eq!(stats.ending(true), "Windows (CRLF)");
        stats.update("甲\n乙");
        assert_eq!(stats.ending(false), "LF");
        stats.update("A\r\nB\nC");
        assert_eq!(stats.ending(true), "混合换行");
        stats.update("");
        assert_eq!(stats.position(0), (1, 1));
    }
}
