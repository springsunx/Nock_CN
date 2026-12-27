//! Grouped quick controls. Home layout and device details share the panel size.
use super::*;
use crate::app::controls::{DeviceKind, Group};

fn button(a: &App, ca: f32, hits: &mut Vec<Hit>, r: Rect, act: Act, text: &str, enabled: bool) {
    if enabled {
        hits.push(Hit { r, act });
    }
    a.gfx.fill_rrect(
        r,
        7.,
        (if enabled && hot(a, act) {
            PANEL_HOVER
        } else {
            PANEL_FIELD
        })
        .fade(ca),
    );
    a.gfx.text(
        text,
        r,
        &a.gfx.fonts.small,
        (if enabled { a.theme_color() } else { MUTED }).fade(ca),
        Align::Center,
    );
}

fn title(a: &App, ca: f32, y: f32, text: &str) {
    a.gfx.text(
        text,
        Rect::new(20., y, 320., 20.),
        &a.gfx.fonts.menu,
        T1.fade(ca),
        Align::Left,
    );
}

fn custom_card(a: &App, ca: f32, hits: &mut Vec<Hit>, r: Rect, card: ControlCard) {
    let accent = a.theme_color();
    let d = card.definition().unwrap();
    let shown = card.visible(a.cfg.hidden_control_cards);
    let opacity = if shown { ca } else { ca * 0.5 };
    let body = Rect::new(r.x, r.y, r.w - 31., r.h);
    let act = Act::ControlCard(card);
    hits.push(Hit { r: body, act });
    a.gfx.fill_rrect(
        r,
        10.,
        (if hot(a, act) {
            PANEL_HOVER
        } else {
            PANEL_SURFACE
        })
        .fade(opacity),
    );
    a.gfx.icon(
        d.glyph,
        Rect::new(r.x + 7., r.y, 24., r.h),
        &a.gfx.fonts.icon14,
        accent.fade(opacity),
    );
    a.gfx.text(
        &format!("{} {}", if shown { "✓" } else { "○" }, d.title),
        Rect::new(r.x + 34., r.y, r.w - 66., r.h),
        &a.gfx.fonts.tab,
        T1.fade(opacity),
        Align::Left,
    );
    let grip = Rect::new(r.x + r.w - 29., r.y + 3., 26., r.h - 6.);
    hits.push(Hit {
        r: grip,
        act: Act::ControlGrip(card),
    });
    for x in [-2., 2.] {
        for y in [-4., 0., 4.] {
            a.gfx
                .fill_circle(grip.cx() + x, grip.cy() + y, 1., SECONDARY.fade(ca));
        }
    }
    if let Some((source, target)) = a.control_sort_marker() {
        if source == card {
            a.gfx.stroke_rrect(r, 10., accent.fade(ca), 2.);
            if target.is_some() {
                a.gfx.fill_rrect(
                    Rect::new(r.x - 4., r.y + 3., 3., r.h - 6.),
                    1.,
                    accent.fade(ca),
                );
            }
        }
    }
}

fn enabled(a: &App, card: ControlCard) -> bool {
    match card {
        ControlCard::Recycle => a.recycle_available == Some(true) && !a.recycle_busy(),
        ControlCard::Topmost => {
            !a.controls.changing()
                && a.controls
                    .window
                    .as_ref()
                    .and_then(|w| w.topmost())
                    .is_some()
        }
        ControlCard::ShowDesktop => !a.controls.changing(),
        ControlCard::Desktop => !a.desktop_busy(),
        _ => true,
    }
}

fn detail(a: &App, card: ControlCard) -> String {
    if a.controls.feedback_card == Some(card) && !a.controls.feedback.is_empty() {
        return a.controls.feedback.clone();
    }
    match card {
        ControlCard::ShowDesktop => "最小化所有窗口".into(),
        ControlCard::Topmost => a
            .controls
            .window
            .as_ref()
            .and_then(|w| {
                w.topmost()
                    .map(|on| format!("{} · {}", w.title, if on { "已置顶" } else { "未置顶" }))
            })
            .unwrap_or_else(|| "请先选择工作窗口".into()),
        ControlCard::Desktop => {
            if a.desktop_feedback.is_empty() {
                "整理当前屏幕".into()
            } else {
                a.desktop_feedback.clone()
            }
        }
        ControlCard::Recycle => if a.recycle_emptying() {
            "正在清理，请稍候"
        } else if a.recycle_busy() {
            "正在查询回收站"
        } else {
            match a.recycle_available {
                Some(true) => "清空前确认",
                Some(false) => "回收站为空",
                None => "暂不可用",
            }
        }
        .into(),
        _ => String::new(),
    }
}

fn action_card(a: &App, ca: f32, hits: &mut Vec<Hit>, r: Rect, card: ControlCard) {
    let accent = a.theme_color();
    if a.control_options {
        custom_card(a, ca, hits, r, card);
        return;
    }
    let d = card.definition().unwrap();
    let act = Act::ControlCard(card);
    let usable = enabled(a, card);
    let recycle_open = card == ControlCard::Recycle;
    if usable && card != ControlCard::Screenshot {
        hits.push(Hit { r, act });
    }
    if recycle_open {
        // The corner icon opens the Recycle Bin; clicking the card clears it.
        // Keep this hit even when the bin is empty or busy.
        hits.push(Hit {
            r: Rect::new(r.x + r.w - 26., r.y + 1., 24., 24.),
            act: Act::RecycleOpen,
        });
    }
    let g = &a.gfx;
    g.fill_rrect(
        r,
        11.,
        (if usable && hot(a, act) {
            PANEL_HOVER
        } else {
            PANEL_SURFACE
        })
        .fade(ca),
    );
    if card == ControlCard::Screenshot {
        g.text(
            "截图",
            Rect::new(r.x + 7., r.y, 36., r.h),
            &g.fonts.tab,
            T1.fade(ca),
            Align::Center,
        );
        for (i, label) in ["区域", "屏幕"].iter().enumerate() {
            let w = (r.w - 48.) / 2.;
            let b = Rect::new(r.x + 44. + i as f32 * (w + 2.), r.y + 5., w, r.h - 10.);
            let act = Act::Capture(i == 1);
            hits.push(Hit { r: b, act });
            g.fill_rrect(
                b,
                b.h / 2.,
                (if hot(a, act) {
                    PANEL_HOVER
                } else {
                    PANEL_FIELD
                })
                .fade(ca),
            );
            let text_width = g.text_width(label, &g.fonts.small);
            let x = b.cx() - (text_width + 19.) / 2.;
            let icon = Rect::new(x, b.cy() - 7., 14., 14.);
            g.icon(
                if i == 1 { '\u{E7F4}' } else { '\u{EF20}' },
                icon,
                &g.fonts.icon14,
                T1.fade(ca),
            );
            g.text(
                label,
                Rect::new(x + 19., b.y, text_width + 1., b.h),
                &g.fonts.small,
                T1.fade(ca),
                Align::Left,
            );
        }
        return;
    }
    let tint = if !usable {
        MUTED
    } else if card == ControlCard::Recycle {
        Color(1., 0.72, 0.3, 1.)
    } else {
        accent
    };
    g.icon(
        d.glyph,
        Rect::new(r.x + 7., r.y, 28., r.h),
        &g.fonts.icon18,
        tint.fade(ca),
    );
    let undo = card == ControlCard::Desktop && a.can_undo_desktop();
    let external = card.opens_window();
    let reserve = if undo {
        60.
    } else if external {
        24.
    } else {
        8.
    };
    g.text(
        d.title,
        Rect::new(r.x + 39., r.y + 2., r.w - 39. - reserve, 20.),
        &g.fonts.tab,
        (if usable { T1 } else { MUTED }).fade(ca),
        Align::Left,
    );
    g.text(
        &detail(a, card),
        Rect::new(r.x + 39., r.y + 23., r.w - 39. - reserve, 17.),
        &g.fonts.small,
        SECONDARY.fade(ca),
        Align::Left,
    );
    if recycle_open {
        let hovered = hot(a, Act::RecycleOpen);
        let icon_rect = Rect::new(r.x + r.w - 23., r.y + 4., 18., 18.);
        if hovered {
            g.fill_rrect(icon_rect, 6., PANEL_HOVER.fade(ca));
        }
        g.icon(
            '\u{E8A7}',
            icon_rect,
            &g.fonts.icon14,
            (if hovered { T1 } else { MUTED }).fade(ca),
        );
    } else if external {
        g.icon(
            '\u{E8A7}',
            Rect::new(r.x + r.w - 21., r.y + 6., 15., 15.),
            &g.fonts.icon14,
            MUTED.fade(ca),
        );
    }
    if undo {
        // Replace the main card hit area to keep undo an independent action.
        if let Some(hit) = hits.iter_mut().find(|h| h.act == act) {
            hit.r.w -= 60.;
        }
        button(
            a,
            ca,
            hits,
            Rect::new(r.x + r.w - 58., r.y + 8., 50., 28.),
            Act::DesktopUndo,
            "撤销",
            true,
        );
    }
    if card == ControlCard::Topmost
        && a.controls.window.as_ref().and_then(|w| w.topmost()) == Some(true)
    {
        g.stroke_rrect(r, 11., accent.fade(ca), 1.);
    }
}

fn device_card(a: &App, ca: f32, hits: &mut Vec<Hit>, r: Rect, card: ControlCard) {
    if a.control_options {
        custom_card(a, ca, hits, r, card);
        return;
    }
    let mic = card == ControlCard::Microphone;
    let d = card.definition().unwrap();
    let act = Act::ControlCard(card);
    let g = &a.gfx;
    g.fill_rrect(
        r,
        11.,
        (if hot(a, act) {
            PANEL_HOVER
        } else {
            PANEL_SURFACE
        })
        .fade(ca),
    );
    let tint = if mic {
        match a.controls.mic {
            controls::MicState::Live => C_BAT,
            controls::MicState::Muted => C_PINK,
            controls::MicState::Mixed => C_MEM,
            controls::MicState::Unavailable => MUTED,
        }
    } else {
        a.theme_color()
    };
    g.icon(
        d.glyph,
        Rect::new(r.x + 8., r.y, 28., r.h),
        &g.fonts.icon18,
        tint.fade(ca),
    );
    let mute_width = if mic { 66. } else { 0. };
    let width = r.w - 66. - mute_width;
    g.text(
        d.title,
        Rect::new(r.x + 42., r.y + 3., width, 21.),
        &g.fonts.tab,
        T1.fade(ca),
        Align::Left,
    );
    let sub = if mic {
        if a.controls.loaded {
            g.text(
                a.controls.mic.label(),
                Rect::new(r.x + 92., r.y + 3., width - 50., 21.),
                &g.fonts.small,
                tint.fade(ca),
                Align::Left,
            );
        }
        a.controls.input_name()
    } else {
        a.controls.output_name()
    };
    g.text(
        sub,
        Rect::new(r.x + 42., r.y + 25., width, 17.),
        &g.fonts.small,
        SECONDARY.fade(ca),
        Align::Left,
    );
    let body_width = r.w - mute_width - 23.;
    hits.push(Hit {
        r: Rect::new(r.x + r.w - 23., r.y, 23., r.h),
        act,
    });
    hits.push(Hit {
        r: Rect::new(r.x, r.y, body_width, r.h),
        act,
    });
    g.icon(
        '\u{E76C}',
        Rect::new(r.x + r.w - 22., r.y, 19., r.h),
        &g.fonts.icon14,
        SECONDARY.fade(ca),
    );
    if mic {
        button(
            a,
            ca,
            hits,
            Rect::new(r.x + r.w - 86., r.y + 9., 60., 28.),
            Act::MicrophoneMute,
            if a.controls.mic == controls::MicState::Muted {
                "取消静音"
            } else {
                "静音"
            },
            a.controls.loaded
                && a.controls.mic != controls::MicState::Unavailable
                && !a.controls.changing(),
        );
    }
}

fn links(a: &App, ca: f32, hits: &mut Vec<Hit>, y: f32, cards: &[ControlCard]) {
    for (row, chunk) in cards.chunks(3).enumerate() {
        let w = (560. - 16.) / 3.;
        for (i, card) in chunk.iter().copied().enumerate() {
            let r = Rect::new(20. + i as f32 * (w + 8.), y + row as f32 * 38., w, 32.);
            if a.control_options {
                custom_card(a, ca, hits, r, card);
                continue;
            }
            let d = card.definition().unwrap();
            let act = Act::ControlCard(card);
            hits.push(Hit { r, act });
            a.gfx.fill_rrect(
                r,
                10.,
                (if hot(a, act) {
                    PANEL_HOVER
                } else {
                    PANEL_SURFACE
                })
                .fade(ca),
            );
            a.gfx.icon(
                d.glyph,
                Rect::new(r.x + 5., r.y, 25., r.h),
                &a.gfx.fonts.icon14,
                a.theme_color().fade(ca),
            );
            a.gfx.text(
                d.title,
                Rect::new(r.x + 33., r.y, r.w - 58., r.h),
                &a.gfx.fonts.tab,
                T1.fade(ca),
                Align::Left,
            );
            a.gfx.icon(
                '\u{E8A7}',
                Rect::new(r.x + r.w - 21., r.y, 15., r.h),
                &a.gfx.fonts.icon14,
                MUTED.fade(ca),
            );
        }
    }
}

fn row(a: &App, ca: f32, hits: &mut Vec<Hit>, y: f32, group: Group, cards: &[ControlCard]) {
    if cards.is_empty() {
        return;
    }
    let columns = if group == Group::Audio { 2 } else { 3 };
    let w = (560. - 8. * (columns - 1) as f32) / columns as f32;
    for (i, card) in cards.iter().copied().enumerate() {
        let r = Rect::new(
            20. + (i % columns) as f32 * (w + 8.),
            y + (i / columns) as f32 * 50.,
            w,
            if group == Group::Audio { 46. } else { 44. },
        );
        if group == Group::Audio {
            device_card(a, ca, hits, r, card);
        } else {
            action_card(a, ca, hits, r, card);
        }
    }
}

pub(super) fn draw(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    if a.controls.output_open && !a.control_options {
        devices(a, ca, hits);
        return;
    }
    let group = |kind| {
        a.control_cards()
            .filter(|card| card.group() == Some(kind))
            .collect::<Vec<_>>()
    };
    let (audio, windows, settings) = (
        group(Group::Audio),
        group(Group::Window),
        group(Group::Settings),
    );
    button(
        a,
        ca,
        hits,
        Rect::new(487., 3., 93., 24.),
        Act::ControlSettings,
        if a.control_options {
            "完成"
        } else {
            "自定义"
        },
        true,
    );
    if a.control_options {
        button(
            a,
            ca,
            hits,
            Rect::new(378., 3., 99., 24.),
            Act::ControlReset,
            "恢复默认",
            true,
        );
    }
    let mut y = 4.;
    if !audio.is_empty() {
        title(a, ca, y, "声音设备");
        row(a, ca, hits, y + 26., Group::Audio, &audio);
        y += 80.;
    }
    if !windows.is_empty() {
        title(a, ca, y, "窗口与桌面");
        y += 22.;
        row(a, ca, hits, y, Group::Window, &windows);
        y += windows.len().div_ceil(3) as f32 * 50.;
    }
    if !settings.is_empty() {
        title(a, ca, y, "Windows 设置");
        links(a, ca, hits, y + 22., &settings);
    }
    if audio.is_empty() && windows.is_empty() && settings.is_empty() {
        a.gfx.text(
            "当前没有显示的控制项，请点击自定义",
            Rect::new(20., 50., 560., 200.),
            &a.gfx.fonts.small,
            SECONDARY.fade(ca),
            Align::Center,
        );
    }
    let dragging = a.control_sort_marker().map(|(card, target)| {
        format!(
            "正在移动 {} · {}",
            card.definition().unwrap().title,
            if target.is_some() {
                "松开放置，Esc 取消"
            } else {
                "请移到同组位置"
            }
        )
    });
    let feedback = if let Some(text) = dragging.as_ref() {
        text.as_str()
    } else if a.control_options {
        "点击显示/隐藏，拖动右侧把手在组内排序"
    } else if a.controls.changing() {
        "正在操作，请稍候"
    } else {
        &a.controls.feedback
    };
    a.gfx.text(
        feedback,
        Rect::new(20., 305., 560., 17.),
        &a.gfx.fonts.tiny,
        SECONDARY.fade(ca),
        Align::Left,
    );
}

fn devices(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let (g, f, state) = (&a.gfx, &a.gfx.fonts, &a.controls);
    let mic = state.kind == DeviceKind::Input;
    button(
        a,
        ca,
        hits,
        Rect::new(20., 0., 58., 26.),
        Act::OutputBack,
        "‹ 返回",
        true,
    );
    g.text(
        if mic {
            "麦克风输入"
        } else {
            "音频输出"
        },
        Rect::new(94., 0., 240., 26.),
        &f.heading,
        T1.fade(ca),
        Align::Left,
    );
    button(
        a,
        ca,
        hits,
        Rect::new(420., 0., 60., 26.),
        Act::OutputRefresh,
        "刷新",
        !state.busy(),
    );
    button(
        a,
        ca,
        hits,
        Rect::new(490., 0., 90., 26.),
        Act::AudioSettings,
        if mic {
            "输入设置 ↗"
        } else {
            "声音设置 ↗"
        },
        true,
    );
    let all = state.devices();
    let count = state.kind.rows();
    for (row, (index, device)) in all
        .iter()
        .enumerate()
        .skip(state.output_scroll)
        .take(count)
        .enumerate()
    {
        let r = Rect::new(20., 36. + row as f32 * 46., 560., 42.);
        let act = Act::OutputPick(index);
        if !state.changing() {
            hits.push(Hit { r, act });
        }
        g.fill_rrect(
            r,
            10.,
            (if device.selected {
                selection(accent)
            } else if hot(a, act) {
                PANEL_HOVER
            } else {
                PANEL_SURFACE
            })
            .fade(ca),
        );
        g.icon(
            if mic { '\u{E720}' } else { '\u{E767}' },
            Rect::new(28., r.y, 28., r.h),
            &f.icon14,
            accent.fade(ca),
        );
        g.text(
            &device.name,
            Rect::new(65., r.y, 417., r.h),
            &f.small,
            T1.fade(ca),
            Align::Left,
        );
        g.text(
            if device.selected {
                "✓ 当前"
            } else {
                "切换"
            },
            Rect::new(491., r.y, 77., r.h),
            &f.small,
            (if device.selected {
                accent
            } else if state.changing() {
                MUTED
            } else {
                SECONDARY
            })
            .fade(ca),
            Align::Right,
        );
    }
    if all.is_empty() {
        g.text(
            if state.busy() {
                "正在读取设备…"
            } else {
                "没有可用设备，可刷新或打开系统设置"
            },
            Rect::new(20., 36., 560., count as f32 * 46.),
            &f.small,
            SECONDARY.fade(ca),
            Align::Center,
        );
    }
    if mic {
        let r = Rect::new(20., 233., 560., 39.);
        g.fill_rrect(r, 10., PANEL_SURFACE.fade(ca));
        g.text(
            "当前麦克风",
            Rect::new(31., r.y, 250., r.h),
            &f.small,
            T1.fade(ca),
            Align::Left,
        );
        g.text(
            state.mic.label(),
            Rect::new(310., r.y, 150., r.h),
            &f.small,
            SECONDARY.fade(ca),
            Align::Right,
        );
        button(
            a,
            ca,
            hits,
            Rect::new(477., r.y + 5., 92., 29.),
            Act::MicrophoneMute,
            if state.mic == controls::MicState::Muted {
                "取消静音"
            } else {
                "静音"
            },
            state.loaded && state.mic != controls::MicState::Unavailable && !state.changing(),
        );
    }
    let label = if state.changing() {
        "正在切换，请稍候"
    } else if !state.feedback.is_empty() {
        &state.feedback
    } else if mic {
        "切换默认输入，保留通话设备设置"
    } else {
        "切换播放设备，保留通话设备设置"
    };
    g.text(
        label,
        Rect::new(20., 297., 435., 22.),
        &f.tiny,
        SECONDARY.fade(ca),
        Align::Left,
    );
    if all.len() > count {
        button(
            a,
            ca,
            hits,
            Rect::new(466., 295., 28., 25.),
            Act::OutputPage(false),
            "‹",
            state.output_scroll > 0,
        );
        button(
            a,
            ca,
            hits,
            Rect::new(552., 295., 28., 25.),
            Act::OutputPage(true),
            "›",
            state.output_scroll + count < all.len(),
        );
        g.text(
            &format!("{}/{}", state.output_scroll + 1, all.len()),
            Rect::new(496., 297., 54., 22.),
            &f.tiny,
            SECONDARY.fade(ca),
            Align::Center,
        );
    }
}
