use super::*;

fn due(title: &str, at: i64) -> DueTodo {
    DueTodo {
        title: title.into(),
        due: at,
        schedule: Schedule {
            due: at,
            repeat: 0,
            notified: true,
        },
    }
}
fn task(item: &DueTodo) -> Todo {
    Todo {
        text: item.title.clone(),
        schedule: item.schedule,
        done: false,
    }
}

#[test]
#[ignore = "requires isolated NOCK_TEST_APPDATA and Windows drawing surfaces"]
fn alarm_notch_layout_at_each_scale() {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
    assert_eq!(std::env::var_os("APPDATA"), Some(profile));
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    let mut a = App::new(HWND::default(), 1.).unwrap();
    a.expanded = false;
    a.cfg.auto_hide = true;
    a.alarm.hold_secs = 15;
    for scale in [1., 1.25, 1.5, 2.] {
        a.rebuild_gfx(scale);
        for top_bar in [false, true] {
            a.cfg.top_bar = top_bar;
            let mut timer_size = None;
            let mut todo_size = None;
            let mut narrow_width = 0.;
            for (name, event, elapsed) in [
                ("timer-ended", Event::Timer, 0),
                ("timer-ready", Event::Timer, 16),
                ("todo-short", Event::Todos(vec![due("开会", 100)]), 0),
                ("todo-narrow", Event::Todos(vec![due("iiiiiiii", 100)]), 0),
                ("todo-wide", Event::Todos(vec![due("WWWWWWWW", 100)]), 0),
                ("todo-ended", Event::Todos(vec![due("确认包装尺寸和印刷要求", 100)]), 0),
                ("todo-ready", Event::Todos(vec![due("确认包装尺寸和印刷要求", 100)]), 16),
                ("todo-batch", Event::Todos(vec![due("提交设计稿", 100), due("开会", 101)]), 0),
                ("todo-long", Event::Todos(vec![due("这是一条很长的待办，用于验证标题超过可用宽度后不会挤压右侧开关", 100)]), 0),
                ("timer-after-todo", Event::Timer, 0),
            ] {
                a.alarm.set_current(Some(event), &a.gfx);
                a.alarm.started = Some(Instant::now() - Duration::from_secs(elapsed));
                let (w, h) = a.target_size();
                a.sw = Spring::new(w);
                a.sh = Spring::new(h);
                a.refresh_notices();
                let (pw, ph) = ((w * scale).round() as i32, (h * scale).round() as i32);
                a.gfx.begin(pw, ph).unwrap();
                let mut hits = Vec::new();
                crate::ui::draw(&a, w, h, &mut hits);
                a.gfx.end().unwrap();
                if top_bar {
                    crate::app::panel_layout_tests::snapshot_gfx(&a.gfx, name, scale, pw as u32, ph as u32);
                }
                assert_eq!(a.t_expand(), 0.);
                let toggle = hits.iter().find(|hit| hit.act == Act::AutoHide).unwrap().r;
                assert!(toggle.x + toggle.w <= w);
                assert_eq!(toggle.cy(), h / 2.);
                let text_w = toggle.x - ALARM_TEXT_X - ALARM_TEXT_GAP;
                let title_w = a.gfx.text_width(a.alarm.headline(), &a.gfx.fonts.title);
                assert_eq!(h, 64.);
                assert!((200.0..=414.0).contains(&w));
                if !a.alarm.is_todo() {
                    assert_eq!(a.alarm.headline(), "计时器结束");
                    assert_eq!(w, 200.);
                    assert_eq!(*timer_size.get_or_insert((w, h)), (w, h));
                    assert!(title_w <= text_w);
                    for label in ["60 秒后可停止", "任意操作可停止"] {
                        let width = a.gfx.text_width(label, &a.gfx.fonts.tab);
                        assert!(width <= text_w && text_w - width < 25.);
                    }
                } else if name == "todo-long" {
                    assert_eq!(w, 414.);
                    assert!(title_w > text_w);
                } else {
                    assert!(title_w <= text_w && (w == 200. || text_w - title_w <= 2.));
                    match name {
                        "todo-short" => assert!(w < 240.),
                        "todo-narrow" => narrow_width = w,
                        "todo-wide" => assert!(w > narrow_width),
                        "todo-ended" | "todo-ready" => assert_eq!(*todo_size.get_or_insert((w, h)), (w, h)),
                        "todo-batch" => assert_eq!(a.alarm.headline(), "2 项待办到期 · 提交设计稿"),
                        _ => unreachable!(),
                    }
                }
            }
        }
    }
}

#[test]
fn reminders_respect_selected_hold_and_never_replay_early_input() {
    let start = 12_345;
    for hold in [5, 10, 15, 30, 60] {
        let minimum = Duration::from_secs(hold as u64);
        let ms = hold as u32 * 1000;
        for early in [0, 1, ms - 1] {
            assert!(!input_allowed(
                Duration::from_millis(early.into()),
                start,
                start + early,
                hold
            ));
        }
        assert!(!input_allowed(minimum, start, start + ms - 1, hold));
        assert!(input_allowed(minimum, start, start + ms, hold));
        assert!(!input_allowed(
            minimum + Duration::from_secs(1),
            start,
            start + 1000,
            hold
        ));
        assert!(!input_allowed(minimum, start, start - 1, hold));
        if hold < 60 {
            assert!(!input_allowed(Duration::from_secs(59), start, start, hold));
            assert!(input_allowed(
                Duration::from_secs(59),
                start,
                start + 59_000,
                hold
            ));
        }
    }
}
#[test]
fn alarm_input_handles_rollover_motion_and_retains_the_existing_chime() {
    let start = u32::MAX - 2000;
    assert!(input_allowed(
        Duration::from_secs(15),
        start,
        start.wrapping_add(15000),
        15
    ));
    assert!(!input_allowed(
        Duration::from_secs(15),
        start,
        start.wrapping_add(14999),
        15
    ));
    let mut raw = RAWINPUT::default();
    assert!(!input_action(&raw));
    raw.data.mouse.lLastX = 1;
    assert!(input_action(&raw));
    raw.data.mouse.lLastX = 0;
    raw.data.mouse.lLastY = -1;
    assert!(input_action(&raw));
    raw.data.mouse.lLastY = 0;
    raw.data.mouse.Anonymous.Anonymous.usButtonFlags = 0x400;
    assert!(input_action(&raw));
    raw.header.dwType = 1;
    assert!(input_action(&raw));
    raw.data.keyboard.Flags = 1;
    assert!(!input_action(&raw));
    assert_eq!(chime().len(), 16044);
    assert_eq!(&chime()[..4], b"RIFF");
    assert_eq!(&chime()[8..12], b"WAVE");
}
#[test]
fn timer_and_todo_protection_labels_use_the_same_policy() {
    for event in [Event::Timer, Event::Todos(vec![due("会议材料", 100)])] {
        let mut alarm = Alarm {
            current: Some(event),
            ..Default::default()
        };
        for seconds in [5, 10, 15, 30, 60] {
            alarm.hold_secs = seconds;
            alarm.started = Some(Instant::now());
            assert_eq!(alarm.min_seconds(), seconds as u64);
            assert_eq!(alarm.lock_seconds(), seconds as u64);
            assert!(!alarm.can_dismiss());
            alarm.started = Some(Instant::now() - Duration::from_secs(seconds as u64 + 1));
            assert!(alarm.can_dismiss());
            assert_eq!(alarm.lock_seconds(), 0);
        }
        alarm.started = None;
        assert!(!alarm.can_dismiss());
        assert_eq!(alarm.lock_seconds(), 0);
        for invalid in [0, 1, 14, 61, u16::MAX] {
            alarm.hold_secs = invalid;
            assert_eq!(alarm.min_seconds(), 15);
        }
    }
}
#[test]
fn due_batches_coalesce_without_replacing_current_or_growing_the_queue() {
    let a = due("a", 10);
    let b = due("b", 20);
    let c = due("c", 30);
    let current = Event::Todos(vec![a.clone()]);
    let mut queue = Queue::default();
    queue.push(
        Event::Todos(vec![a.clone(), b.clone(), b.clone()]),
        Some(&current),
    );
    queue.push(Event::Timer, Some(&current));
    queue.push(Event::Timer, Some(&current));
    queue.push(Event::Todos(vec![c.clone(), b.clone()]), Some(&current));
    let todos = [task(&a), task(&b), task(&c)];
    assert_eq!(queue.0.len(), 2);
    assert_eq!(queue.next(&todos), Some(Event::Todos(vec![b, c])));
    assert_eq!(queue.next(&todos), Some(Event::Timer));
    assert!(queue.next(&todos).is_none());
    for n in 0..100 {
        queue.push(
            Event::Todos(vec![due(&n.to_string(), n)]),
            Some(&Event::Timer),
        );
        queue.push(Event::Timer, Some(&Event::Timer));
    }
    assert_eq!(queue.0.len(), 1);
}
#[test]
fn waiting_todos_drop_completed_deleted_or_rescheduled_occurrences() {
    let a = due("completed", 10);
    let b = due("deleted", 20);
    let c = due("rescheduled", 30);
    let d = due("valid", 40);
    let mut tasks = vec![task(&a), task(&c), task(&d)];
    tasks[0].done = true;
    tasks[1].schedule.due += 100;
    let mut queue = Queue::default();
    queue.push(Event::Todos(vec![a, b, c, d.clone()]), None);
    assert_eq!(queue.next(&tasks), Some(Event::Todos(vec![d])));
    assert!(queue.next(&tasks).is_none());
}
#[test]
fn restarting_the_timer_does_not_cancel_waiting_todo_reminders() {
    let item = due("todo", 10);
    let mut queue = Queue::default();
    queue.push(Event::Timer, None);
    queue.push(Event::Todos(vec![item.clone()]), None);
    queue.cancel_timer();
    assert_eq!(queue.next(&[task(&item)]), Some(Event::Todos(vec![item])));
}

#[test]
#[ignore = "requires isolated NOCK_TEST_APPDATA and hidden Windows surfaces; sound disabled and no real system cursors are replaced"]
fn todos_and_timer_share_effects_hold_queue_and_restore_live_state() {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    let profile = std::env::var_os("NOCK_TEST_APPDATA").expect("isolated profile");
    assert_eq!(std::env::var_os("APPDATA"), Some(profile));
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!(""),
            WS_POPUP,
            0,
            0,
            640,
            400,
            None,
            None,
            None,
            None,
        )
        .unwrap()
    };
    struct Owner(HWND);
    impl Drop for Owner {
        fn drop(&mut self) {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }
    let _owner = Owner(hwnd);
    let check_foreground = || {
        let fg = unsafe { GetForegroundWindow() };
        let mut owner = 0;
        unsafe {
            GetWindowThreadProcessId(fg, Some(&mut owner));
        }
        assert_ne!(
            owner,
            std::process::id(),
            "a reminder activated its own window ({})",
            sys::class_of(fg)
        );
    };
    let mut a = App::new(hwnd, 1.).unwrap();
    a.cfg.countdown_sound = false;
    a.cfg.countdown_hold_secs = 5;
    a.cfg.top_bar = false;
    a.cfg.auto_hide = false;
    a.cfg.auto_close = false;
    a.cfg.smart = false;
    a.mstate.has_session = true;
    a.mstate.playing = true;
    a.mstate.title = "提醒期间仍在播放".into();
    let media_width = a.target_size().0;
    assert!(media_width < COL_MEDIA_W);
    let now = crate::cal::now().0;
    a.todos = vec![
        Todo {
            text: "准备会议材料".into(),
            done: false,
            schedule: Schedule {
                due: now - 5,
                repeat: 0,
                notified: false,
            },
        },
        Todo {
            text: "每天整理笔记".into(),
            done: true,
            schedule: Schedule {
                due: now - 5,
                repeat: 1,
                notified: false,
            },
        },
        Todo {
            text: "已经完成".into(),
            done: true,
            schedule: Schedule {
                due: now - 5,
                repeat: 0,
                notified: false,
            },
        },
    ];
    a.clock.left = Duration::from_secs(120);
    a.clock.since = Some(Instant::now());
    let running = a.clock.since;
    a.expanded = true;
    a.page = Page::Todo;
    a.entering = Some("未保存的编辑内容".encode_utf16().collect());
    a.entry_cursor = Some(2);
    a.check_tasks();
    check_foreground();
    assert!(a.alarm.started.is_some() && a.alarm.visuals.is_some() && a.alarm.registered);
    assert_eq!(
        a.alarm.todo_text().as_deref(),
        Some("准备会议材料、每天整理笔记")
    );
    assert_eq!(a.alarm.min_seconds(), 5);
    assert!(a.todos[0].schedule.notified);
    assert!(!a.todos[1].done && a.todos[1].schedule.due > now);
    assert_eq!(a.clock.since, running);
    assert!(a.clock.remaining() > Duration::from_secs(110));
    assert_eq!(a.entry_cursor, Some(2));
    assert_eq!(
        String::from_utf16_lossy(a.entering.as_ref().unwrap()),
        "未保存的编辑内容"
    );
    a.check_tasks();
    assert!(a.alarm.pending.0.is_empty());
    a.dismiss_alarm();
    assert!(a.alarm.started.is_some());

    a.entering = None;
    a.expanded = false;
    a.cfg.countdown_hold_secs = 30;
    assert_eq!(a.alarm.min_seconds(), 5);
    let (w, h) = a.target_size();
    a.sw = Spring::new(w);
    a.sh = Spring::new(h);
    a.render();
    assert_eq!(a.t_expand(), 0.);
    if let Some(dir) = std::env::var_os("PREVIEW_DIR") {
        let (stride, _, pixels) = a.gfx.snapshot();
        let mut raw = Vec::new();
        raw.extend((w as u32).to_le_bytes());
        raw.extend((h as u32).to_le_bytes());
        for y in 0..h as usize {
            raw.extend_from_slice(&pixels[y * stride as usize * 4..][..w as usize * 4]);
        }
        std::fs::write(std::path::Path::new(&dir).join("todo_due_alarm.raw"), raw).unwrap();
    }
    // The countdown expires on its own timer while the todo alert is visible.
    a.clock.left = Duration::from_secs(1);
    a.clock.since = Some(Instant::now() - Duration::from_secs(2));
    a.on_timer(super::super::agenda::CLOCK);
    assert!(!a.clock.active());
    assert!(matches!(a.alarm.current, Some(Event::Todos(_))));
    assert_eq!(a.alarm.pending.0.front(), Some(&Event::Timer));
    a.alarm.started = Some(Instant::now() - Duration::from_secs(6));
    a.dismiss_alarm();
    assert_eq!(a.alarm.current, Some(Event::Timer));
    check_foreground();
    assert_eq!(a.alarm.min_seconds(), 30);
    assert!(!a.alarm.can_dismiss());
    assert!(a.alarm.visuals.is_some() && a.alarm.registered);
    a.todos.push(Todo {
        text: "随后到期又被完成".into(),
        done: false,
        schedule: Schedule {
            due: now - 1,
            repeat: 0,
            notified: false,
        },
    });
    a.check_tasks();
    assert_eq!(a.alarm.pending.0.len(), 1);
    a.todos.last_mut().unwrap().done = true;
    a.alarm.started = Some(Instant::now() - Duration::from_secs(61));
    a.on_timer(TICK);
    assert!(a.alarm.started.is_none() && a.alarm.visuals.is_none() && !a.alarm.registered);
    check_foreground();
    assert_eq!(a.mstate.title, "提醒期间仍在播放");
    assert_eq!(a.target_size().0, media_width);

    // A running countdown also survives the end of a todo-only reminder.
    a.todos.push(Todo {
        text: "另一条待办".into(),
        done: false,
        schedule: Schedule {
            due: now - 1,
            repeat: 0,
            notified: false,
        },
    });
    a.clock.left = Duration::from_secs(90);
    a.clock.since = Some(Instant::now());
    let running = a.clock.since;
    a.check_tasks();
    a.alarm.started = Some(Instant::now() - Duration::from_secs(61));
    a.on_timer(TICK);
    assert!(a.alarm.started.is_none());
    assert_eq!(a.clock.since, running);
    a.on_timer(super::super::agenda::CLOCK);
    assert!(a.clock.active() && a.clock.remaining() > Duration::from_secs(80));
    // Shutdown must clear both current and pending events without starting one.
    a.enqueue_alarm(Event::Timer);
    a.todos.push(Todo {
        text: "退出时不能补播".into(),
        done: false,
        schedule: Schedule {
            due: now - 1,
            repeat: 0,
            notified: false,
        },
    });
    a.check_tasks();
    a.clear_alarm_effects();
    assert!(a.alarm.pending.0.is_empty() && a.alarm.started.is_none() && a.alarm.visuals.is_none());
    assert!(!a.alarm.registered);
    check_foreground();
}
