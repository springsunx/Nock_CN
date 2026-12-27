use super::*;

fn tile(a: &App, index: usize, rect: Rect, size: f32, ca: f32) {
    let g = &a.gfx;
    let f = &g.fonts;
    let Some(e) = a.apps.get(index) else { return };
    let icon = Rect::new(rect.cx() - size * 0.5, rect.y + 8., size, size);
    let key = crate::icon_work::Key::app(e);
    if let Some(Some(image)) = a.app_all_icons.get(&key) {
        g.draw_bitmap(image, icon, 0., ca);
    } else {
        g.fill_circle(
            icon.cx(),
            icon.cy(),
            size * 0.5,
            name_color(&e.name).fade(ca),
        );
        let letter = e.name.chars().next().unwrap_or('♪');
        g.text(
            letter.encode_utf8(&mut [0; 4]),
            icon,
            &f.menu,
            BLACK.fade(ca),
            Align::Center,
        );
    }
    g.text(
        &e.name,
        Rect::new(rect.x + 4., rect.y + rect.h - 27., rect.w - 8., 20.),
        &f.tab,
        Color::white(0.88 * ca),
        Align::Center,
    );
}

pub(super) fn draw(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    if a.players.picker.is_some() {
        picker(a, ca, hits);
        return;
    }
    let g = &a.gfx;
    let f = &g.fonts;
    g.fill_rrect(
        Rect::new(18., 10., 564., 135.),
        16.,
        PANEL_ROW.fade(ca),
    );
    g.text(
        "常用播放器",
        Rect::new(38., 17., 200., 30.),
        &f.tab,
        Color::white(0.73 * ca),
        Align::Left,
    );
    let add = Rect::new(535., 17., 30., 30.);
    hits.push(Hit {
        r: add,
        act: Act::PlayerManage,
    });
    g.fill_circle(
        add.cx(),
        add.cy(),
        12.,
        Color::white((0.07 + 0.1 * hot_k(a, Act::PlayerManage)) * ca),
    );
    g.icon('\u{E710}', add, &f.icon14, T1.fade(ca));
    let list = &a.players.order;
    if list.is_empty() {
        let r = Rect::new(209., 61., 182., 40.);
        hits.push(Hit {
            r,
            act: Act::PlayerManage,
        });
        g.fill_rrect(
            r,
            12.,
            accent.fade((0.12 + 0.08 * hot_k(a, Act::PlayerManage)) * ca),
        );
        g.text(
            "从应用中添加播放器",
            r,
            &f.menu,
            accent.fade(ca),
            Align::Center,
        );
    } else {
        let moving = a.player_preview();
        for slot in 0..list.len() {
            let x = EXP_W * 0.5 - list.len() as f32 * 59. + slot as f32 * 118.;
            let act = Act::Player(slot);
            let rect = Rect::new(x + 2., 51., 114., 80.);
            // Keep hit targets in slot order while the icons preview the drop.
            hits.push(Hit {
                r: Rect::new(x, rect.y, 118., rect.h),
                act,
            });
            let index = preview_slot(slot, moving);
            if moving.is_some_and(|(_, to)| to == slot) {
                g.fill_rrect(rect, 12., accent.fade(0.14 * ca));
                g.stroke_rrect(rect, 12., accent.fade(ca), 1.5);
            }
            if moving.is_none() {
                g.fill_rrect(rect, 12., Color::white(0.08 * hot_k(a, act) * ca));
            }
            tile(a, list[index], rect, 38., ca);
        }
    }
    g.icon(
        '\u{E768}',
        Rect::new(259., 155., 20., 28.),
        &f.icon14,
        T2.fade(ca),
    );
    g.text(
        "暂无播放",
        Rect::new(284., 155., 65., 28.),
        &f.tab,
        Color::white(0.55 * ca),
        Align::Left,
    );
}

fn picker(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let Some(p) = &a.players.picker else { return };
    let g = &a.gfx;
    let f = &g.fonts;
    g.text(
        "从应用中选择",
        Rect::new(19., 5., 98., 34.),
        &f.body,
        T1.fade(ca),
        Align::Left,
    );
    g.text(
        &format!("{} / 4", p.draft.len()),
        Rect::new(115., 5., 49., 34.),
        &f.tab,
        accent.fade(ca),
        Align::Left,
    );
    draw_panel_search(
        a,
        Rect::new(269., 8., 169., 28.),
        PanelSearch {
            activate: Act::AppSearch,
            clear: Some(Act::PlayerClear),
            value: &p.filter,
            placeholder: "搜索应用",
            editing: a.entry_search,
        },
        ca,
        hits,
    );
    if a.entry_search && p.filter.is_empty() {
        g.text(
            "搜索应用",
            Rect::new(305., 8., 120., 28.),
            &f.small,
            T3.fade(ca),
            Align::Left,
        );
    }
    for (save, x, label) in [(false, 447., "取消"), (true, 518., "完成")] {
        let r = Rect::new(x, 8., 64., 28.);
        let act = Act::PlayerDone(save);
        hits.push(Hit { r, act });
        if save {
            g.fill_rrect(r, 9., accent.fade(ca));
        }
        g.fill_rrect(r, 9., HOVER.fade(hot_k(a, act) * ca));
        g.text(
            label,
            r,
            &f.tab,
            if save { BLACK } else { T1 }.fade(ca),
            Align::Center,
        );
    }
    if p.results.is_empty() {
        let label = if a.apps.is_empty() {
            "请先在「应用」标签中添加播放器"
        } else {
            "没有找到匹配的应用"
        };
        g.text(
            label,
            Rect::new(18., 84., 564., 48.),
            &f.body,
            T2.fade(ca),
            Align::Center,
        );
        return;
    }
    if p.results.len() > 8 {
        let track = Rect::new(589., 47., 3., 143.);
        if let Some(thumb) = scroll_thumb(track, 2, p.results.len().div_ceil(4) - 2, p.row) {
            g.fill_rrect(thumb, 1.5, T3.fade(ca));
        }
    }
    for (slot, i) in p.visible().enumerate() {
        let rect = Rect::new(
            18. + (slot % 4) as f32 * 143.,
            45. + (slot / 4) as f32 * 77.,
            135.,
            69.,
        );
        let act = Act::PlayerPick(i);
        let order = p.draft.iter().position(|&v| v == i);
        let enabled = order.is_some() || p.draft.len() < 4;
        if enabled {
            hits.push(Hit { r: rect, act });
        }
        let fill = if order.is_some() {
            Color::rgb(16, 31, 54)
        } else {
            Color::rgb(25, 26, 29)
        };
        g.fill_rrect(rect, 11., fill.fade(ca));
        if enabled {
            g.fill_rrect(rect, 11., Color::white(0.08 * hot_k(a, act) * ca));
        }
        if let Some(pos) = order {
            g.stroke_rrect(rect, 11., accent.fade(ca), 1.5);
            let badge = Rect::new(rect.x + 110., rect.y + 6., 18., 18.);
            g.fill_circle(badge.cx(), badge.cy(), 9., accent.fade(ca));
            g.text(
                &(pos + 1).to_string(),
                badge,
                &f.tiny,
                BLACK.fade(ca),
                Align::Center,
            );
        }
        tile(a, i, rect, 29., if enabled { ca } else { 0.68 * ca });
    }
}
