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
        SECONDARY.fade(ca),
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

fn shortcut(g: &Gfx, ca: f32, key: &str, area: Rect) {
    let width = g.text_width(key, &g.fonts.tiny).ceil() + 2.;
    let scale = (area.w / width).min(1.);
    let bounds = Rect::new(area.cx() - width / 2., area.y, width, area.h);
    g.scaled(area.cx(), area.cy(), scale, 1., || {
        g.text(key, bounds, &g.fonts.tiny, MUTED.fade(ca), Align::Center);
    });
}

// One track per group of related commands, with a separate target per segment.
fn segments(
    a: &App,
    ca: f32,
    hits: &mut Vec<Hit>,
    r: Rect,
    items: &[(Act, char, &str)],
    capture: bool,
) {
    let g = &a.gfx;
    let accent = a.theme_color();
    g.fill_rrect(
        r,
        12.,
        if capture {
            accent.fade(0.15 * ca)
        } else {
            PANEL_ROW.fade(ca)
        },
    );
    let w = r.w / items.len() as f32;
    for (i, &(act, glyph, label)) in items.iter().enumerate() {
        let cell = Rect::new(r.x + i as f32 * w, r.y, w, r.h);
        hits.push(Hit { r: cell, act });
        if i > 0 {
            g.fill_rrect(
                Rect::new(cell.x - 0.5, cell.cy() - 9., 1., 18.),
                0.,
                Color::white(0.10 * ca),
            );
        }
        if hot(a, act) {
            g.fill_rrect(
                Rect::new(cell.x + 3., cell.y + 3., w - 6., cell.h - 6.),
                9.,
                Color::white(0.09 * ca),
            );
        }
        let width = g.text_width(label, &g.fonts.tab);
        let left = cell.cx() - (width + 24.) / 2.;
        let mut title_y = cell.y;
        if capture {
            if let Some(key) = a.control_shortcut(act) {
                title_y -= 8.;
                shortcut(
                    g,
                    ca,
                    &key,
                    Rect::new(cell.x + 6., cell.cy() + 2., cell.w - 12., 15.),
                );
            }
        }
        let ink = if capture || hot(a, act) {
            T1
        } else {
            SECONDARY
        };
        g.icon(
            glyph,
            Rect::new(left, title_y, 17., cell.h),
            &g.fonts.icon16,
            if capture {
                accent.fade(ca)
            } else {
                ink.fade(ca)
            },
        );
        g.text(
            label,
            Rect::new(left + 24., title_y, width + 1., cell.h),
            &g.fonts.tab,
            ink.fade(ca),
            Align::Left,
        );
    }
}

fn action_card(a: &App, ca: f32, hits: &mut Vec<Hit>, r: Rect, card: ControlCard) {
    if card == ControlCard::Screenshot {
        let items = [
            (Act::Capture(false), '\u{EF20}', "区域截图"),
            (Act::Capture(true), '\u{E722}', "屏幕截图"),
            (Act::ExtractText, '\u{E8C1}', "提取文字"),
        ];
        segments(
            a,
            ca,
            hits,
            r,
            &items[..if a.cfg.ocr_ready { 3 } else { 2 }],
            true,
        );
        return;
    }
    let g = &a.gfx;
    let d = card.definition().unwrap();
    let act = Act::ControlCard(card);
    let usable = enabled(a, card);
    let recycle = card == ControlCard::Recycle;
    let undo = card == ControlCard::Desktop && a.can_undo_desktop();
    let pinned = card == ControlCard::Topmost
        && a.controls.window.as_ref().and_then(|w| w.topmost()) == Some(true);
    let compact = r.w < 160.;
    let reserve = if undo {
        52.
    } else if recycle {
        if compact {
            30.
        } else {
            34.
        }
    } else {
        0.
    };
    let body = Rect::new(r.x, r.y, r.w - reserve, r.h);
    if usable {
        hits.push(Hit { r: body, act });
    }
    let accent = a.theme_color();
    let tint = if !usable {
        MUTED
    } else if recycle {
        Color(1., 0.72, 0.3, 1.)
    } else {
        accent
    };
    let background = if usable && hot(a, act) {
        PANEL_HOVER
    } else {
        PANEL_SURFACE
    };
    g.fill_rrect(r, 12., background.fade(ca));
    if pinned {
        g.stroke_rrect(r, 12., accent.fade(ca), 1.);
    }
    let label = match card {
        ControlCard::Recycle if a.recycle_emptying() => "正在清空",
        ControlCard::Recycle if a.recycle_busy() => "正在查询",
        ControlCard::Recycle if a.recycle_available == Some(false) => "回收站为空",
        ControlCard::Desktop if undo && compact => "整理",
        ControlCard::Desktop if undo => "整理图标",
        ControlCard::Topmost if pinned => "取消置顶",
        _ => d.title,
    };
    let target = if card == ControlCard::Topmost && usable {
        a.controls
            .window
            .as_ref()
            .map(|w| w.title.as_str())
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let ink = if usable { T1 } else { MUTED };
    let key = if card == ControlCard::Topmost {
        a.control_shortcut(act)
    } else {
        None
    };
    let inset = if compact && key.is_some() {
        // A reordered four-column row needs the icon space for the binding.
        9.
    } else {
        g.icon(
            d.glyph,
            Rect::new(r.x + 11., r.y, 22., r.h),
            &g.fonts.icon18,
            tint.fade(ca),
        );
        if compact {
            35.
        } else {
            42.
        }
    };
    let title_y = if target.is_some() {
        r.y + 4.
    } else {
        r.cy() - 10.
    };
    g.text(
        label,
        Rect::new(r.x + inset, title_y, body.w - inset - 2., 20.),
        &g.fonts.tab,
        ink.fade(ca),
        Align::Left,
    );
    if let Some(key) = key {
        let start = inset + g.text_width(label, &g.fonts.tab).ceil() + 6.;
        let width = (body.w - start - 8.).min(g.text_width(&key, &g.fonts.tiny).ceil() + 2.);
        shortcut(g, ca, &key, Rect::new(r.x + start, title_y, width, 20.));
    }
    if let Some(window) = target {
        let bounds = Rect::new(r.x + inset, r.y + 25., body.w - inset - 10., 17.);
        g.text(window, bounds, &g.fonts.small, MUTED.fade(ca), Align::Left);
    }
    if recycle {
        let open = Rect::new(r.x + r.w - reserve, r.y, reserve, r.h);
        hits.push(Hit {
            r: open,
            act: Act::RecycleOpen,
        });
        let hovered = hot(a, Act::RecycleOpen);
        if hovered {
            g.fill_rrect(
                Rect::new(open.cx() - 14., open.cy() - 14., 28., 28.),
                8.,
                PANEL_HOVER.fade(ca),
            );
        }
        g.icon(
            '\u{E8A7}',
            open,
            &g.fonts.icon14,
            (if hovered { T1 } else { MUTED }).fade(ca),
        );
    }
    if undo {
        button(
            a,
            ca,
            hits,
            Rect::new(r.x + r.w - 50., r.cy() - 14., 44., 28.),
            Act::DesktopUndo,
            "撤销",
            true,
        );
    }
}

fn device_card(a: &App, ca: f32, hits: &mut Vec<Hit>, r: Rect, card: ControlCard) {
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
    let badge = Rect::new(r.x + 12., r.cy() - 17., 34., 34.);
    g.fill_rrect(badge, 17., tint.fade(0.14 * ca));
    g.icon(d.glyph, badge, &g.fonts.icon18, tint.fade(ca));
    let mute_width = if mic { 66. } else { 0. };
    let width = r.w - 84. - mute_width;
    let x = r.x + 56.;
    g.text(
        d.title,
        Rect::new(x, r.y + 7., width, 21.),
        &g.fonts.menu,
        T1.fade(ca),
        Align::Left,
    );
    let sub = if mic {
        if a.controls.loaded {
            g.text(
                a.controls.mic.label(),
                Rect::new(x + 49., r.y + 7., width - 49., 21.),
                &g.fonts.small,
                tint.fade(ca),
                Align::Left,
            );
        }
        a.controls.input_name()
    } else {
        a.controls.output_name()
    };
    // Keep the full endpoint names in the device picker.
    let sub = if mic {
        sub.strip_prefix("麦克风 (")
            .and_then(|s| s.strip_suffix(')'))
            .filter(|s| !s.is_empty())
            .unwrap_or(sub)
    } else {
        sub
    };
    let short;
    let sub = if sub.contains("High Definition Audio") {
        short = sub.replace("High Definition Audio", "HD Audio");
        &short
    } else {
        sub
    };
    g.text(
        sub,
        Rect::new(x, r.y + 29., width, 18.),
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
            Rect::new(r.x + r.w - 86., r.cy() - 14., 60., 28.),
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
    let items = cards
        .iter()
        .map(|&card| {
            let d = card.definition().unwrap();
            let label = match card {
                ControlCard::Display => "显示",
                ControlCard::Network => "网络",
                ControlCard::Power => "电源",
                ControlCard::Installed => "已装应用",
                _ => d.title,
            };
            (Act::ControlCard(card), d.glyph, label)
        })
        .collect::<Vec<_>>();
    segments(a, ca, hits, Rect::new(20., y, 560., 42.), &items, false);
}

// Keep the capture commands together when cards are hidden or reordered.
// In edit mode every card has the same weight so the drag targets stay put.
fn rows(a: &App, ca: f32, hits: &mut Vec<Hit>, y: f32, group: Group, cards: &[ControlCard]) -> f32 {
    let span =
        |card: ControlCard| 1 + usize::from(!a.control_options && card == ControlCard::Screenshot);
    let units = |cards: &[ControlCard]| cards.iter().copied().map(span).sum::<usize>();
    let total = units(cards);
    let split = if total <= 3 {
        cards.len()
    } else {
        (1..cards.len())
            .min_by_key(|&n| {
                let left = units(&cards[..n]);
                (left.abs_diff(total - left), std::cmp::Reverse(left))
            })
            .unwrap()
    };
    let (h, gap) = if a.control_options {
        (if group == Group::Settings { 32. } else { 42. }, 6.)
    } else if group == Group::Audio {
        (56., 8.)
    } else {
        (48., 8.)
    };
    let mut top = y;
    for line in [&cards[..split], &cards[split..]] {
        if line.is_empty() {
            continue;
        }
        let pitch = (560. + gap) / units(line) as f32;
        let mut x = 20.;
        for &card in line {
            let width = pitch * span(card) as f32;
            let r = Rect::new(x, top, width - gap, h);
            if a.control_options {
                custom_card(a, ca, hits, r, card);
            } else if group == Group::Audio {
                device_card(a, ca, hits, r, card);
            } else {
                action_card(a, ca, hits, r, card);
            }
            x += width;
        }
        top += h + gap;
    }
    top - gap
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
    if a.control_options {
        button(
            a,
            ca,
            hits,
            Rect::new(487., 3., 93., 24.),
            Act::ControlSettings,
            "完成",
            true,
        );
        button(
            a,
            ca,
            hits,
            Rect::new(378., 3., 99., 24.),
            Act::ControlReset,
            "恢复默认",
            true,
        );
    } else {
        let edit = Rect::new(506., 2., 74., 24.);
        hits.push(Hit {
            r: edit,
            act: Act::ControlSettings,
        });
        if hot(a, Act::ControlSettings) {
            a.gfx.fill_rrect(edit, 8., PANEL_HOVER.fade(ca));
        }
        a.gfx.icon(
            '\u{E70F}',
            Rect::new(edit.x + 6., edit.y, 17., edit.h),
            &a.gfx.fonts.icon14,
            a.theme_color().fade(ca),
        );
        a.gfx.text(
            "自定义",
            Rect::new(edit.x + 27., edit.y, 44., edit.h),
            &a.gfx.fonts.small,
            a.theme_color().fade(ca),
            Align::Center,
        );
    }
    let mut y = 4.;
    let header = if a.control_options { 22. } else { 26. };
    let space = if a.control_options { 7. } else { 10. };
    if !audio.is_empty() {
        title(a, ca, y, "声音设备");
        y = rows(a, ca, hits, y + 26., Group::Audio, &audio) + space;
    }
    if !windows.is_empty() {
        title(a, ca, y, "快捷操作");
        y = rows(a, ca, hits, y + header, Group::Window, &windows) + space;
    }
    if !settings.is_empty() {
        title(a, ca, y, "Windows 设置");
        if a.control_options {
            rows(a, ca, hits, y + header, Group::Settings, &settings);
        } else {
            links(a, ca, hits, y + header, &settings);
        }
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
    } else if !a.desktop_feedback.is_empty()
        && windows.contains(&ControlCard::Desktop)
        && a.controls.feedback.is_empty()
    {
        &a.desktop_feedback
    } else {
        &a.controls.feedback
    };
    a.gfx.text(
        feedback,
        Rect::new(20., 307., 560., 17.),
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
