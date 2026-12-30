use super::*;

const WIDTH: f32 = 252.;
const HEIGHT: f32 = 210.;

fn local_time(ms: u64, missing: &str) -> String {
    if ms == 0 {
        return missing.into();
    }
    // Windows FILETIME counts 100 ns units from 1601, not Unix milliseconds.
    let ticks = ms.saturating_add(11_644_473_600_000).saturating_mul(10_000);
    crate::icon_work::local_file_time(ticks)
}

impl Window {
    pub(super) fn properties(&mut self, index: usize) {
        unsafe {
            if GetFocus() == self.info && GetWindowLongPtrW(self.info, GWLP_USERDATA) as usize == index {
                let _ = SetFocus(Some(self.editor_target()));
                return;
            }
            self.autosave();
            if index >= self.book.notes.len() {
                return;
            }
            let (w, h) = self.size();
            let px = |n: f32| (n * self.scale).round() as i32;
            SetWindowLongPtrW(self.info, GWLP_USERDATA, index as isize);
            let _ = SetWindowPos(
                self.info,
                Some(HWND_TOP),
                w - px(WIDTH + 28.),
                h - px(HEIGHT + 62.),
                px(WIDTH),
                px(HEIGHT),
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
            let _ = SetFocus(Some(self.info));
            let _ = InvalidateRect(Some(self.info), None, false);
            self.redraw();
        }
    }

    fn paint_properties(&self, dc: HDC, index: usize) {
        let Some(n) = self.book.notes.get(index) else {
            return;
        };
        let (pw, ph) = (
            (WIDTH * self.scale).round() as i32,
            (HEIGHT * self.scale).round() as i32,
        );
        let Ok(g) = Gfx::new(pw, ph, self.scale) else {
            return;
        };
        if g.begin(pw, ph).is_err() {
            return;
        }
        let f = &g.fonts;
        let colors = theme::colors();
        g.fill_rrect(Rect::new(0., 0., WIDTH, HEIGHT), 0., colors.card);
        let panel = Rect::new(0.5, 0.5, WIDTH - 1., HEIGHT - 1.);
        g.fill_rrect(panel, 11., colors.popup);
        g.stroke_rrect(panel, 11., colors.overlay(0.15), 1.);
        view::note_icon(&g, Rect::new(12., 0., 22., 42.), 17., colors.blue);
        g.text(
            &crate::app::ellipsize(n.label(), 48),
            Rect::new(39., 0., WIDTH - 80., 42.),
            &f.menu,
            colors.text,
            Align::Left,
        );
        g.icon(
            '\u{E711}',
            Rect::new(WIDTH - 39., 0., 35., 42.),
            &f.icon14,
            colors.muted,
        );
        g.line((14., 42.), (WIDTH - 14., 42.), 1., colors.overlay(0.08));
        for (i, (label, value)) in [
            ("创建时间", local_time(n.created, "未记录")),
            ("内容修改", local_time(n.modified, "尚未编辑")),
            ("字数（不含空白）", n.character_count().to_string()),
            ("正文行数", n.line_count().to_string()),
            ("正文大小", crate::icon_work::file_size(n.body.len() as u64)),
            (
                "标签",
                if n.tags.is_empty() {
                    "未分类".into()
                } else {
                    format!("{} 个", n.tags.len())
                },
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let r = Rect::new(16., 48. + i as f32 * 25., WIDTH - 32., 25.);
            g.text(label, r, &f.tab, colors.secondary, Align::Left);
            g.text(&value, r, &f.tab, colors.text, Align::Right);
        }
        if g.end().is_ok() {
            g.blit(dc, pw, ph);
        }
    }
}

pub(super) unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT | WM_PRINTCLIENT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = if msg == WM_PAINT {
                BeginPaint(h, &mut ps)
            } else {
                HDC(wp.0 as _)
            };
            let index = GetWindowLongPtrW(h, GWLP_USERDATA) as usize;
            with_window(|w| w.paint_properties(dc, index));
            if msg == WM_PAINT {
                let _ = EndPaint(h, &ps);
            }
        }
        WM_LBUTTONDOWN => {
            if let Some((s, body)) = with_window(|w| (w.scale, w.editor_target())) {
                if lp.0 as i16 as f32 >= (WIDTH - 40.) * s && ((lp.0 >> 16) as i16 as f32) < 42. * s {
                    let _ = SetFocus(Some(body));
                }
            }
        }
        WM_KILLFOCUS => {
            let _ = ShowWindow(h, SW_HIDE);
            if let Ok(parent) = GetParent(h) {
                let _ = InvalidateRect(Some(parent), None, false);
            }
        }
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    LRESULT(0)
}
