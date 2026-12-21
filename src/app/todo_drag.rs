//! A reversible row-order preview. Task data and timer references change on drop.
use super::*;

pub(super) struct Preview {
    pub source: usize,
    pub target: Option<usize>,
    pub order: Vec<usize>,
    visible: Vec<usize>,
    pub rows: Vec<Rect>,
}

impl App {
    pub(super) fn begin_todo_sort(&mut self, source: usize) {
        let visible: Vec<_> = self.todo_items().map(|(i, _)| i).collect();
        let rows = visible
            .iter()
            .skip(self.todo_row)
            .take(TODO_ROWS)
            .filter_map(|i| self.rect_of(Act::TodoEdit(*i)))
            .collect();
        self.todo_sort = Some(Preview {
            source,
            target: Some(source),
            order: (0..self.todos.len()).collect(),
            visible,
            rows,
        });
    }
    pub(super) fn preview_todo_sort(&mut self, x: f32, y: f32) {
        let Some(sort) = &mut self.todo_sort else {
            return;
        };
        let row = sort
            .rows
            .first()
            .zip(sort.rows.last())
            .and_then(|(first, last)| {
                (x >= first.x && x <= first.x + first.w && y >= first.y && y <= last.y + last.h)
                    .then(|| {
                        sort.rows
                            .iter()
                            .enumerate()
                            .min_by(|(_, a), (_, b)| {
                                (a.cy() - y).abs().total_cmp(&(b.cy() - y).abs())
                            })
                            .map(|(slot, _)| slot)
                    })
                    .flatten()
            });
        let target = row
            .and_then(|slot| sort.visible.get(self.todo_row + slot))
            .copied()
            .filter(|i| {
                self.todos
                    .get(*i)
                    .zip(self.todos.get(sort.source))
                    .is_some_and(|(a, b)| a.done == b.done)
            });
        sort.order = (0..self.todos.len()).collect();
        sort.target = target;
        if let Some(target) = target {
            move_entry(&mut sort.order, sort.source, target);
        }
    }
    pub(crate) fn todo_sort_marker(&self, index: usize) -> bool {
        self.todo_sort
            .as_ref()
            .is_some_and(|sort| sort.source == index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::*;

    fn fixture(scale: f32, count: usize) -> App {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile));
        let mut app = App::new(HWND::default(), scale).unwrap();
        app.page = Page::Todo;
        app.prev_page = Page::Todo;
        app.expanded = true;
        app.sw = Spring::new(EXP_W);
        app.sh = Spring::new(TALL_EXP_H);
        app.todos = (0..count)
            .map(|i| Todo {
                text: format!("任务 {i}"),
                done: false,
                schedule: crate::extras::Schedule {
                    due: 2_000_000_000 + i as i64,
                    ..Default::default()
                },
            })
            .collect();
        store::save_todos(&app.todos);
        app
    }
    fn texts(app: &App) -> Vec<String> {
        app.todos.iter().map(|t| t.text.clone()).collect()
    }
    fn saved() -> Vec<String> {
        store::load_todos().iter().map(|t| t.text.clone()).collect()
    }
    fn shown(app: &App) -> Vec<String> {
        app.todo_items().map(|(_, t)| t.text.clone()).collect()
    }
    fn physical(app: &App, x: f32, y: f32) -> (i32, i32) {
        (
            (x * app.scale).round() as i32,
            (y * app.scale).round() as i32,
        )
    }
    fn start(app: &mut App, from: usize, to: usize) -> (i32, i32) {
        app.render();
        let source = app.rect_of(Act::TodoEdit(from)).unwrap();
        let target = app.rect_of(Act::TodoEdit(to)).unwrap();
        let source = physical(app, source.cx(), source.cy());
        let target = physical(app, target.cx(), target.cy());
        app.on_lbutton_down(source.0, source.1);
        app.on_mouse_move(target.0, target.1);
        target
    }
    fn snapshot(app: &App, name: &str) {
        let Some(dir) = std::env::var_os("NOCK_TODO_PREVIEW") else {
            return;
        };
        let w = (EXP_W * app.scale).round() as u32;
        let h = (TALL_EXP_H * app.scale).round() as u32;
        app.gfx.begin(w as i32, h as i32).unwrap();
        crate::ui::draw(app, EXP_W, TALL_EXP_H, &mut Vec::new());
        app.gfx.end().unwrap();
        let (stride, _, pixels) = app.gfx.snapshot();
        let size = w * h * 4;
        let mut bmp = vec![0; 54];
        bmp[..2].copy_from_slice(b"BM");
        for (offset, value) in [
            (2, size + 54),
            (10, 54),
            (14, 40),
            (18, w),
            (22, (-(h as i32)) as u32),
            (26, 1 | (32 << 16)),
            (34, size),
        ] {
            bmp[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        for row in 0..h as usize {
            let at = row * stride as usize * 4;
            bmp.extend_from_slice(&pixels[at..at + w as usize * 4]);
        }
        std::fs::write(PathBuf::from(dir).join(format!("{name}.bmp")), bmp).unwrap();
    }
    #[test]
    #[ignore = "isolated native drawing and todo profile; no global shortcuts, clipboard or user files"]
    fn native_todo_drag_previews_stable_slots_and_restores_on_cancel() {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        for scale in [1., 1.5] {
            let mut app = fixture(scale, 9);
            for i in [1, 4, 8] {
                app.todos[i].done = true;
            }
            app.show_done = true;
            app.timer_todo = Some(5);
            store::save_todos(&app.todos);
            let original = texts(&app);
            let target = start(&mut app, 0, 5);
            assert!(app.todo_sort_marker(0));
            assert_eq!(texts(&app), original);
            assert_eq!(saved(), original);
            assert_eq!(
                shown(&app),
                [2, 3, 5, 0, 6, 7, 1, 4, 8].map(|i| format!("任务 {i}"))
            );
            assert_eq!(app.timer_task(), Some("任务 5"));
            let source_y = app.rect_of(Act::TodoEdit(0)).unwrap().y;
            for _ in 0..4 {
                app.on_mouse_move(target.0, target.1);
                assert_eq!(app.rect_of(Act::TodoEdit(0)).unwrap().y, source_y);
                assert_eq!(app.todo_sort.as_ref().unwrap().target, Some(5));
            }
            snapshot(&app, &format!("todo-drag-preview-{scale}"));
            app.on_lbutton_up(target.0, target.1);
            assert!(app.todo_sort.is_none());
            assert_eq!(app.todos[5].text, "任务 0");
            assert_eq!(saved(), texts(&app));
            assert_eq!(app.timer_task(), Some("任务 5"));
            assert_eq!(
                app.todos[app.timer_todo.unwrap()].schedule.due,
                2_000_000_005
            );
            let committed = texts(&app);
            start(&mut app, 6, 2);
            assert_ne!(
                shown(&app),
                [2, 3, 5, 0, 6, 7, 1, 4, 8].map(|i| format!("任务 {i}"))
            );
            assert!(app.on_shelf_key(VK_ESCAPE.0));
            assert!(app.todo_sort.is_none());
            assert_eq!(texts(&app), committed);
            assert_eq!(saved(), committed);
            start(&mut app, 6, 2);
            app.on_capture_lost();
            assert!(app.todo_sort.is_none());
            assert_eq!(texts(&app), committed);
            start(&mut app, 6, 2);
            let outside = physical(&app, EXP_W + 20., 150.);
            app.on_mouse_move(outside.0, outside.1);
            assert_eq!(app.todo_sort.as_ref().unwrap().target, None);
            app.on_lbutton_up(outside.0, outside.1);
            assert_eq!(saved(), committed);
            app.todo_row = 4;
            app.render();
            let target = start(&mut app, 6, 0); // unfinished -> completed is forbidden
            assert_eq!(app.todo_sort.as_ref().unwrap().target, None);
            app.on_lbutton_up(target.0, target.1);
            assert_eq!(saved(), committed);
            let target = start(&mut app, 0, 3); // completed rows may move within their group
            assert_eq!(app.todo_sort.as_ref().unwrap().target, Some(3));
            app.on_lbutton_up(target.0, target.1);
            assert_eq!(
                app.todo_items()
                    .filter(|(_, t)| t.done)
                    .map(|(_, t)| t.text.as_str())
                    .collect::<Vec<_>>(),
                ["任务 4", "任务 1", "任务 8"]
            );
            assert_eq!(app.timer_task(), Some("任务 5"));
            assert_eq!(saved(), texts(&app));
        }
        unsafe {
            CoUninitialize();
        }
    }
    #[test]
    #[ignore = "isolated native drawing and todo profile; simulated pointer events only"]
    fn native_todo_drag_scrolls_placeholder_and_single_click_still_edits() {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let mut app = fixture(1., 12);
        app.timer_todo = Some(7);
        app.render();
        let source = app.rect_of(Act::TodoEdit(0)).unwrap();
        let last = app.rect_of(Act::TodoEdit(4)).unwrap();
        let bottom = physical(&app, last.cx(), last.y + last.h - 2.);
        let from = physical(&app, source.cx(), source.cy());
        app.on_lbutton_down(from.0, from.1);
        app.on_mouse_move(bottom.0, bottom.1);
        for row in 1..=2 {
            app.scroll_reorder();
            assert_eq!(app.todo_row, row);
            assert_eq!(app.todo_sort.as_ref().unwrap().target, Some(row + 4));
            assert_eq!(app.rect_of(Act::TodoEdit(0)).unwrap().y, last.y);
        }
        assert_eq!(saved()[0], "任务 0");
        snapshot(&app, "todo-drag-scrolled");
        app.on_lbutton_up(bottom.0, bottom.1);
        assert_eq!(saved()[6], "任务 0");
        assert_eq!(app.timer_task(), Some("任务 7"));
        let committed = texts(&app);
        app.render();
        let source = app.rect_of(Act::TodoEdit(6)).unwrap();
        let first = app.rect_of(Act::TodoEdit(2)).unwrap();
        let from = physical(&app, source.cx(), source.cy());
        let top = physical(&app, first.cx(), first.y + 2.);
        app.on_lbutton_down(from.0, from.1);
        app.on_mouse_move(top.0, top.1);
        app.scroll_reorder();
        app.scroll_reorder();
        assert_eq!(app.todo_row, 0);
        assert!(app.on_shelf_key(VK_ESCAPE.0));
        assert_eq!(texts(&app), committed);
        assert_eq!(saved(), committed);
        app.render();
        let first = app.rect_of(Act::TodoEdit(0)).unwrap();
        let point = physical(&app, first.cx(), first.cy());
        app.on_lbutton_down(point.0, point.1);
        app.on_mouse_move(point.0 + 2, point.1);
        assert!(app.todo_sort.is_none());
        app.on_lbutton_up(point.0 + 2, point.1);
        assert!(app.is_entering());
        assert_eq!(app.draft.index, Some(0));
        assert_eq!(saved(), committed);
        drop(app);
        unsafe {
            CoUninitialize();
        }
    }
}
