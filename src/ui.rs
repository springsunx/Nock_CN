//! Immediate-mode drawing of the pill and the expanded panel. Every frame the
//! visible controls re-register themselves in `hits`, which `App` uses for
//! hover and click handling. All coordinates are logical (DPI-independent).

use crate::app::*;
use crate::gfx::*;
use crate::notice::indicators::{Icon, Strip};
use crate::store::{clip_kind_of, preview, AppEntry, ClipKind};
use crate::sys;
mod control_center;
mod favorite_players;
pub const COVER_SIZE: f32 = 86.0;
const EXPANDED_RADIUS: f32 = 26.0;

pub(crate) const BLACK: Color = Color(0.0, 0.0, 0.0, 1.0);
pub(crate) const T1: Color = Color::white(0.96);
const T2: Color = Color::white(0.62);
const T3: Color = Color::white(0.38);
const HOVER: Color = Color::white(0.17);
const TIMER_GLYPH: char = '\u{E916}';

/// How far the page area sits below the top of the open panel (the tab row is above it).
pub const CONTENT_Y: f32 = 40.0;
pub const SHELF_GRID: Rect = Rect::new(14.0, CONTENT_Y + 77.0, EXP_W - 28.0, 190.0);
// Shared palette for the notch, panels, settings and launcher.
pub(crate) const SECONDARY: Color = Color::rgb(184, 188, 198);
pub(crate) const MUTED: Color = Color::rgb(149, 155, 167);
pub(crate) const PANEL_SURFACE: Color = Color::rgb(27, 30, 35);
pub(crate) const PANEL_ROW: Color = Color::rgb(22, 23, 26);
pub(crate) const PANEL_FIELD: Color = Color::rgb(38, 41, 48);
pub(crate) const PANEL_HOVER: Color = Color::rgb(44, 49, 58);
pub(crate) const SWITCH_OFF: Color = Color::rgb(84, 89, 101);
const PANEL_X: f32 = 19.0;
const PANEL_W: f32 = EXP_W - 2.0 * PANEL_X;
const PANEL_HEAD: Rect = Rect::new(PANEL_X, 8.0, PANEL_W, 35.0);
const PANEL_FOOTER_Y: f32 = 280.0;
const PANEL_BODY_Y: f32 = 52.0;
const PANEL_BODY_END: f32 = PANEL_FOOTER_Y - 10.0;

pub fn draw(a: &App, w: f32, h: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let g = &a.gfx;
    let t = a.t_expand();
    let collapsed_radius = a.col_rad();
    let rad = collapsed_radius + (EXPANDED_RADIUS - collapsed_radius) * t;

    // Body. It starts above the window so the top corners are clipped away and
    // the shape hangs flush from the top edge of the screen like a notch.
    // Click squish, heartbeat and hover jiggle nudge it by a pixel or two.
    let beat = a.beat_factor();
    let inset = (a.squish * a.squish * 3.0).max(beat * 2.0);
    let body = Rect::new(inset, -rad, w - 2.0 * inset, h + rad - inset);
    g.fill_rrect(body, rad, BLACK);
    g.stroke_rrect(
        Rect::new(body.x + 0.5, -rad, body.w - 1.0, body.h - 0.5),
        rad,
        Color::white(0.10),
        1.0,
    );
    if beat > 0.01 {
        g.stroke_rrect(body, rad, Color(1.0, 0.4, 0.5, 0.85 * beat), 2.5);
    }
    if a.level > 0.01 && t < 0.05 && a.mstate.playing {
        // Pulse only the rim so the notch stays black even at peak volume.
        g.stroke_rrect(body, rad, accent.fade(0.2 + 0.7 * a.level), 1.0 + 2.2 * a.level);
    }

    if a.alerting() && t < 0.05 {
        let pulse = 0.5 + 0.5 * (a.eq_phase * 0.9).sin();
        // important hints get their own strong colour so they read from the corner of the eye
        let important=a.notice().is_some_and(|s|s.notice.priority>=crate::notice::Priority::Important);
        let (tint,base)=if important {(Color(0.20,0.45,0.85,1.0),0.18)}else{(accent,0.04)};
        g.fill_rrect(Rect::new(0.0, -rad, w, h + rad), rad, tint.fade(base + if important {0.12*pulse}else{0.0}));
    }
    let c_alpha = (1.0 - t * 3.2).clamp(0.0, 1.0);
    let e_alpha = ((t - 0.45) / 0.55).clamp(0.0, 1.0);
    if c_alpha > 0.0 {
        let switch_x = w - AUTO_HIDE_SPACE;
        let notes = if a.alerting() || a.alarm.started.is_some() { 0. } else { a.notes_space() };
        let content_w = switch_x - notes;
        let content_h = if a.alarm.started.is_some() { h.min(TALL_NOTICE_H) } else { a.col_h() };
        draw_collapsed(a, content_w, content_h, c_alpha, hits);
        if !a.expanded {
            if notes > 0. {
                draw_notes_button(a, Rect::new(content_w, 2., notes, content_h - 4.), c_alpha, hits);
            }
            draw_auto_hide(a, switch_x, content_h, c_alpha, hits);
        }
    }
    if e_alpha > 0.0 {
        draw_expanded(a, e_alpha, hits);
    }
    if let Some(ct) = a.confetti_t() {
        draw_confetti(a, w, h, ct);
    }
}
/// Confetti burst from the pill (or panel) after the focus timer ends: pure
/// functions of time, so there is no particle state to keep.
fn draw_confetti(a: &App, w: f32, h: f32, t: f32) {
    let g = &a.gfx;
    const COLORS: [Color; 6] = [
        Color(1.0, 0.45, 0.5, 1.0),
        Color(1.0, 0.8, 0.3, 1.0),
        Color(0.5, 0.9, 0.6, 1.0),
        Color(0.45, 0.75, 1.0, 1.0),
        Color(0.8, 0.6, 1.0, 1.0),
        Color(1.0, 1.0, 1.0, 1.0),
    ];
    let fade = (1.0 - (t - 2.4).max(0.0) / 0.6).clamp(0.0, 1.0);
    for i in 0..40u32 {
        let r = |k: u32| {
            let mut x = (i + 1).wrapping_mul(2654435761).wrapping_add(k.wrapping_mul(40503));
            x ^= x >> 15;
            x = x.wrapping_mul(2246822519);
            x ^= x >> 13;
            (x % 1000) as f32 / 1000.0
        };
        let x = w * (0.2 + 0.6 * r(1)) + (r(2) - 0.5) * 150.0 * t;
        let y = h * 0.5 - (30.0 + 80.0 * r(3)) * t + 0.5 * 220.0 * t * t;
        if y > h + 6.0 || x < -4.0 || x > w + 4.0 {
            continue;
        }
        let spin = (t * (6.0 + 8.0 * r(4)) + r(5) * 6.0).sin().abs();
        let c = COLORS[(r(6) * 6.0) as usize % 6];
        g.fill_rrect(Rect::new(x, y, 2.0 + 3.0 * spin, 4.0 - 2.0 * spin), 0.5, c.fade(fade));
    }
}


// ------------------------------------------------------------- collapsed ----

fn draw_notes_button(a: &App, r: Rect, ca: f32, hits: &mut Vec<Hit>) {
    hits.push(Hit { r, act: Act::Notes });
    if hot(a, Act::Notes) { a.gfx.fill_rrect(r, 9., HOVER.fade(ca)); }
    crate::notes::draw_icon(&a.gfx, r, 16., ca);
}

fn draw_auto_hide(a: &App, x: f32, h: f32, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let y = h * 0.5;
    let hit_h = a.col_h() - 4.;
    let hit = Rect::new(x, y - hit_h * 0.5, AUTO_HIDE_SPACE - 6., hit_h);
    hits.push(Hit { r: hit, act: Act::AutoHide });
    if hot(a, Act::AutoHide) {
        g.fill_rrect(hit, 9.0, HOVER.fade(ca));
    }
    let track = Rect::new(x + 3.0, y - 6.0, 22.0, 12.0);
    let (offset, color) = if a.cfg.auto_hide { (16.0, a.theme_color()) } else { (6.0, SWITCH_OFF) };
    g.fill_rrect(track, 6.0, color.fade(ca));
    g.fill_circle(track.x + offset, y, 4.0, Color::white(ca));
}

fn draw_notice(a:&App,w:f32,ca:f32,showing:&crate::notice::Showing) {
    let g=&a.gfx; let f=&g.fonts; let n=&showing.notice;
    let now=std::time::Instant::now();
    let alpha=ca*(now.saturating_duration_since(showing.since).as_secs_f32()/0.12)
        .min(showing.until.saturating_duration_since(now).as_secs_f32()/0.12).clamp(0.,1.);
    let color = if n.muted { SECONDARY } else { a.theme_color() };
    let h=if n.tall(){a.sh.x.min(TALL_NOTICE_H).max(a.col_h())}else{a.col_h()};
    if let Some(c)=n.swatch {g.fill_circle(24.,h/2.,6.,Color(c[0],c[1],c[2],alpha));}
    else {
        let cy = if n.tall() { 18. } else { h / 2. };
        g.fill_circle(24., cy, 11., color.fade(0.16 * alpha));
        g.icon(n.glyph, Rect::new(13., cy - 11., 22., 22.), &f.icon14, color.fade(alpha));
    }
    if let Some(level)=n.level {
        g.text(&n.title,Rect::new(44.,0.,66.,h),&f.tab,T1.fade(alpha),Align::Left);
        let label=if n.muted {"静音".into()}else{format!("{level}%")};
        g.text(&label,Rect::new(w-52.,0.,44.,h),&f.menu,color.fade(alpha),Align::Right);
        let bar=Rect::new(110.,h/2.-2.5,(w-174.).max(10.),5.);
        g.fill_rrect(bar,2.5,PANEL_HOVER.fade(alpha));
        g.fill_rrect(Rect::new(bar.x,bar.y,bar.w*level as f32/100.,bar.h),2.5,color.fade(alpha));
    }else{
        g.text(&n.title,Rect::new(44.,0.,(w-56.).max(1.),if n.tall(){35.}else{h}),&f.body,T1.fade(alpha),Align::Left);
        if n.tall(){
            let detail=if let Some(start)=n.meeting {
                let mins=(start-crate::cal::now().0+59).div_euclid(60);
                if mins>0 {format!("会议将在 {mins} 分钟后开始")}else{"会议即将开始".into()}
            }else{n.detail.clone()};
            g.text(&detail,Rect::new(44.,32.,(w-56.).max(1.),25.),&f.small,T2.fade(alpha),Align::Left);
        }
    }
}

fn draw_timer_status(a: &App, slot: Rect, ca: f32, media: bool) -> f32 {
    let accent = a.theme_color();
    let g = &a.gfx;
    let f = &g.fonts;
    let font = if media { &f.small } else { &f.body };
    let label = a.clock.label();
    let width = if media { a.media_time_width() } else { g.text_width(&label, font).ceil() + 26. }.min(slot.w);
    let x = if media { slot.x + slot.w - width } else { slot.cx() - width / 2. };
    let glyph = if a.clock.since.is_some() { TIMER_GLYPH } else { '\u{E769}' };
    g.icon(glyph, Rect::new(x, slot.y, 18., slot.h), &f.icon14, accent.fade(ca));
    g.text(&label, Rect::new(x+24., slot.y, (width-24.).max(1.), slot.h), font, accent.fade(ca), Align::Left);
    width
}

fn draw_collapsed(a: &App, w: f32, ch: f32, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let g = &a.gfx;
    let f = &g.fonts;
    let timer = a.timer_running();
    if a.alarm.started.is_some() {
        let cy = ch * 0.5;
        let reveal = ((ch - a.col_h()) / (TALL_NOTICE_H - a.col_h())).clamp(0., 1.);
        let badge = Rect::new(12., cy - 18., 36., 36.);
        g.fill_circle(badge.cx(), cy, 12. + 6. * reveal, accent.fade(0.16 * ca));
        g.icon(a.alarm.glyph(), badge, &f.icon22, accent.fade(ca));
        let text_w = (w - ALARM_TEXT_X - ALARM_TEXT_GAP).max(1.);
        let title = Rect::new(ALARM_TEXT_X, cy - 12. - 11. * reveal, text_w, 24.);
        g.text(a.alarm.headline(), title, &f.title, T1.fade(ca), Align::Left);
        if reveal > 0.5 {
            let locked = a.alarm.lock_seconds();
            let detail = if locked > 0 { format!("{locked} 秒后可停止") } else { "任意操作可停止".into() };
            let row = Rect::new(ALARM_TEXT_X, cy + 2., text_w, 20.);
            g.text(&detail, row, &f.tab, SECONDARY.fade(ca * (2. * reveal - 1.)), Align::Left);
        }
        return;
    }
    if let Some(showing)=a.notice() { draw_notice(a,w,ca,showing); return; }
    let strip = a.indicators();
    let full = w;
    let w = w - strip.width();
    let media_row = a.has_media() && (a.call_since.is_none() || timer || a.clock.active());
    let start = if media_row { w - 34. } else { w - 3. };
    draw_indicators(a, strip, start, ch / 2., ca, (!a.expanded).then_some(hits));
    if a.clock.active() && !a.has_media() {
        draw_timer_status(a,Rect::new(0.,0.,w,ch),ca,false);
        return;
    }

    if let (Some(t0), false) = (a.call_since, timer || a.clock.active()) {
        let mins = t0.elapsed().as_secs() / 60;
        let (cx, cy) = (w / 2.0 - 40.0, ch / 2.0);
        g.fill_circle(cx - 12.0, cy, 3.0, Color(1.0, 0.3, 0.3, ca));
        let muted = a.mic_muted;
        let red = Color(1.0, 0.3, 0.3, ca);
        g.icon('\u{E720}', Rect::new(cx - 6.0, 0.0, 18.0, ch), &f.icon14, if muted { red } else { T1.fade(ca) });
        if muted {
            g.fill_poly(&[(cx - 4.0, cy + 7.0), (cx - 2.0, cy + 8.5), (cx + 10.0, cy - 7.0), (cx + 8.0, cy - 8.5)], red);
        }
        let txt = if a.mic_muted { "已静音".to_string() } else if mins == 0 { "麦克风开启".to_string() } else { format!("麦克风 {mins} 分") };
        g.text(&txt, Rect::new(cx + 16.0, 0.0, 80.0, ch), &f.small, T1.fade(ca), Align::Left);
        return;
    }

    if a.has_media() {
        let ar = Rect::new(8.0, (ch - 22.0) / 2.0, 22.0, 22.0);
        match &a.art {
            Some(bmp) => g.draw_bitmap(bmp, ar, 6.0, ca),
            None => {
                g.fill_rrect(ar, 6.0, selection(accent).fade(ca));
                g.text("\u{266A}", ar, &f.small, accent.fade(ca), Align::Center);
            }
        }
        // equaliser bars on the right
        let bx = full - 10.0 - 20.0;
        draw_bars(a, bx, ch / 2.0, ca);
        let right = w - MEDIA_TEXT_END;
        let mut available = (right - MEDIA_TEXT_X).max(0.);
        if a.clock.active() {
            let width = draw_timer_status(a, Rect::new(MEDIA_TEXT_X, 0., available, ch), ca, true);
            available -= width + MEDIA_TIME_GAP;
        }else if timer {
            let width = a.media_time_width().min(available);
            let r = Rect::new(right - width, 0., width, ch);
            g.text(
                &fmt_time(a.timer_remaining_ms() as f64 / 1000.0),
                r,
                &f.small,
                T1.fade(ca),
                Align::Right,
            );
            available -= width + MEDIA_TIME_GAP;
        }
        let (label, _, title_w) = a.media_caption();
        let artist = a.mstate.artist.trim();
        let room = available.max(0.);
        // Keep the original measured width, including the separator. Long titles
        // get the whole slot before we try to fit a second text run.
        if !artist.is_empty() && room >= title_w + 28. {
            let title = a.mstate.title.trim();
            let title = if title.is_empty() { "未知曲目" } else { title };
            let x = MEDIA_TEXT_X + title_w;
            g.text(title, Rect::new(MEDIA_TEXT_X, 0., title_w + 1., ch), &f.small, T1.fade(ca), Align::Left);
            g.fill_circle(x + 7., ch / 2., 1.5, accent.fade(ca));
            g.text(artist, Rect::new(x + 14., 0., room - title_w - 14., ch), &f.small, SECONDARY.fade(ca), Align::Left);
        } else {
            g.text(label, Rect::new(MEDIA_TEXT_X, 0., room, ch), &f.small, T1.fade(ca), Align::Left);
        }
    } else if timer {
        g.icon(TIMER_GLYPH, Rect::new(w / 2.0 - 36.0, 0.0, 18.0, ch), &f.icon14, accent.fade(ca));
        g.text(
            &fmt_time(a.timer_remaining_ms() as f64 / 1000.0),
            Rect::new(w / 2.0 - 14.0, 0.0, 56.0, ch),
            &f.small,
            T1.fade(ca),
            Align::Left,
        );
    } else {
        let (_, _, _, _, hh, mm, ss, _) = sys::local_time();
        let date = crate::datetime::date(&a.cfg,false);
        let date_width = a.date_width();
        let kind = a.glance_kind();
        let (date_color, clock_color) = if kind == 5 { (T1, SECONDARY) } else { (SECONDARY, accent) };
        let label = crate::datetime::time(&a.cfg,hh,mm,ss);
        let tw = (if a.cfg.clock_24h { 44.0 } else { 76.0 }) + if a.cfg.show_seconds {24.}else{0.};
        let glance = a.glance();
        let gw = glance.as_ref().map_or(0.0, |(_, gw)| gw + 16.0);
        let x0 = (w - (date_width + 15.0 + tw + gw)) / 2.0;
        g.text(&date, Rect::new(x0, 0.0, date_width, ch), &f.small, date_color.fade(ca), Align::Right);
        let badge = Rect::new(x0 + date_width + 9., (ch - 22.) / 2., tw + 6., 22.);
        g.fill_rrect(badge, 8., selection(accent).fade(ca));
        let clock_right = x0 + date_width + 15.0 + tw;
        g.text(&label, badge, &f.menu, clock_color.fade(ca), Align::Center);
        if let Some((txt, gwid)) = glance {
            // optional glance: separator, then secondary-colour text (tasks get a small checkbox)
            let sx = clock_right + 7.0;
            let mut gx = sx + 9.0;
            g.fill_rrect(Rect::new(sx, ch / 2.0 - 7.0, 1.0, 14.0), 0.5, Color::white(0.18 * ca));
            if kind == 1 {
                g.icon('\u{E73A}', Rect::new(gx, 0.0, 16.0, ch), &f.icon14, SECONDARY.fade(ca));
                gx += 19.0;
            }
            // the next meeting is dimmer than the other glances
            let gcol = if kind == 4 { MUTED.fade(ca) } else { SECONDARY.fade(ca) };
            g.text(&txt, Rect::new(gx, 0.0, gwid, ch), &f.small, gcol, Align::Left);
        }
        if a.cycle_dots() {
            // page dots while cycling: the active page in the accent colour, the others grey
            let active = a.cycle as usize % 4;
            for i in 0..4 {
                let c = if i == active { accent.fade(ca) } else { MUTED.fade(0.4 * ca) };
                g.fill_circle(w / 2.0 - 12.0 + i as f32 * 8.0, ch - 4.0, 2.0, c);
            }
        } else if a.cfg.day_line {
            let (_, _, _, _, hh, mm, _, _) = sys::local_time();
            if let Some(frac) = crate::app::day_fraction(hh, mm, a.cfg.day_start, a.cfg.day_end) {
                let (x, len, y) = (14.0, (full - 28.0).max(1.0), ch - 5.0);
                g.fill_rrect(Rect::new(x, y, len, 2.0), 1.0, Color(0.15, 0.15, 0.165, ca));
                g.fill_rrect(Rect::new(x, y, (len * frac).max(2.0), 2.0), 1.0, accent.fade(ca));
            }
        }
    }

    if timer && a.cfg.idle_focus_bar {
        draw_focus_line(a, full, ch, ca);
    }
    if a.cfg.state_dot && !a.has_media() {
        draw_state_dot(a, ch, ca);
    }
    if let Some(k) = a.peek_k().filter(|_| !media_row || strip.width() == 0.) {
        use crate::buddy::BuddyKind;
        if let Some(kind @ (BuddyKind::Robot | BuddyKind::Cat)) = BuddyKind::from_id(a.cfg.buddy) {
            crate::buddy::draw_peek(g, kind, w - 26.0, ch, k, a.peek_t());
        }
    }
}

/// The state glyph at the left of the idle and timer notch. Shape differs by state, not just colour.
fn draw_indicators(a: &App, strip: Strip, mut x: f32, y: f32, ca: f32, mut hits: Option<&mut Vec<Hit>>) {
    let g = &a.gfx;
    let amber = Color(1., 0.76, 0.25, ca);
    let red = Color(1., 0.36, 0.34, ca);
    for icon in strip.icons.into_iter().flatten() {
        let r = Rect::new(x, y - 10., Strip::STEP, 20.);
        let cx = r.cx();
        let keycap = |label: char| {
            let key = Rect::new(cx - 6.5, y - 6.5, 13., 13.);
            g.fill_rrect(key, 3., amber.fade(0.13));
            g.stroke_rrect(key, 3., amber, 1.25);
            g.key_label(label, r, amber);
        };
        match icon {
            Icon::Caps => keycap('A'),
            Icon::Scroll => keycap('S'),
            Icon::NumOff => {
                keycap('1');
                let slash = ((cx - 7., y + 7.), (cx + 7., y - 7.));
                g.line(slash.0, slash.1, 3., BLACK.fade(ca));
                g.line(slash.0, slash.1, 1.5, amber);
            }
            Icon::SpeakerMuted => g.icon('\u{E74F}', r, &g.fonts.icon14, red),
            Icon::MicMuted | Icon::Recording => {
                let muted = icon == Icon::MicMuted;
                g.icon('\u{E720}', r, &g.fonts.icon14, if muted { red } else { Color(1.,0.54,0.18,ca) });
                if muted {
                    g.line((cx-6.,y+6.), (cx+6.,y-6.), 1.6, red);
                }
                if let Some(hits) = hits.as_mut().filter(|_| a.recording()) {
                    hits.push(Hit { r, act: Act::MicrophoneMute });
                }
            }
        }
        x += Strip::STEP;
    }
    if strip.extra > 0 {
        let label = if strip.extra == 1 { "+1" } else { "+2" };
        g.text(label, Rect::new(x,y-10.,Strip::STEP,20.), &g.fonts.tiny, T2.fade(ca), Align::Center);
    }
}

fn draw_state_dot(a: &App, ch: f32, ca: f32) {
    let g = &a.gfx;
    let (cx, cy) = (13.0, ch / 2.0);
    let accent = a.theme_color().fade(ca);
    match a.dot_state() {
        DotState::Idle => g.fill_circle(cx, cy, 3.0, accent),
        DotState::Mic | DotState::MicMuted => {
            let c = if a.dot_state() == DotState::MicMuted { Color(1.0, 0.3, 0.3, ca) } else { accent };
            g.fill_circle(cx, cy, 4.2, c);
            g.fill_circle(cx, cy, 2.6, BLACK);
        }
        DotState::Battery => {
            let amber = Color(1.0, 0.72, 0.2, ca);
            g.fill_rrect(Rect::new(cx - 4.0, cy - 4.0, 8.0, 8.0), 1.8, amber);
            g.fill_rrect(Rect::new(cx - 0.55, cy - 2.6, 1.1, 3.2), 0.5, BLACK);
            g.fill_circle(cx, cy + 2.0, 0.6, BLACK);
        }
        DotState::Focus => {
            let done = focus_fraction(a.timer_total_s, a.timer_remaining_ms());
            let col = if a.break_mode { Color(0.12, 0.72, 0.62, ca) } else { accent };
            let steps = 28;
            let pt = |i: usize| {
                let ang = -std::f32::consts::FRAC_PI_2 + i as f32 / steps as f32 * std::f32::consts::TAU;
                (cx + 4.4 * ang.cos(), cy + 4.4 * ang.sin())
            };
            for i in 0..steps {
                g.line(pt(i), pt(i + 1), 1.6, Color(0.2, 0.2, 0.22, ca));
            }
            for i in 0..((done * steps as f32).round() as usize).min(steps) {
                g.line(pt(i), pt(i + 1), 1.8, col);
            }
        }
    }
}

/// How much of a timer session has passed, 0 to 1.
pub fn focus_fraction(total_s: u32, remaining_ms: i64) -> f32 {
    let total = (total_s as f32 * 1000.0).max(1.0);
    (1.0 - remaining_ms as f32 / total).clamp(0.0, 1.0)
}

/// A 2 px line along the inside bottom edge of the pill: how much of the focus session has passed.
fn draw_focus_line(a: &App, w: f32, ch: f32, ca: f32) {
    let g = &a.gfx;
    let done = focus_fraction(a.timer_total_s, a.timer_remaining_ms());
    let (x, len, y) = (14.0, (w - 28.0).max(1.0), ch - 5.0);
    g.fill_rrect(Rect::new(x, y, len, 2.0), 1.0, Color(0.15, 0.15, 0.165, ca));
    if done > 0.0 {
        // Focus uses the theme accent. Breaks keep their teal indicator.
        let c = if a.break_mode { Color(0.12, 0.72, 0.62, ca) } else { a.theme_color().fade(ca) };
        g.fill_rrect(Rect::new(x, y, (len * done).max(2.0), 2.0), 1.0, c);
    }
}

fn draw_bars(a: &App, x: f32, cy: f32, ca: f32) {
    let g = &a.gfx;
    let playing = a.mstate.playing;
    let col = a.theme_color().fade(ca * if playing { 1.0 } else { 0.45 });
    for i in 0..4 {
        let hgt = if playing && a.cfg.eq_animation {
            4.0 + 10.0 * (0.5 + 0.5 * (a.eq_phase + i as f32 * 1.7).sin())
        } else if playing {
            [9.0, 13.0, 8.0, 11.0][i]
        } else {
            [5.0, 8.0, 6.0, 4.0][i]
        };
        let bx = x + i as f32 * 5.5;
        g.fill_rrect(Rect::new(bx, cy - hgt * 0.5, 3.0, hgt), 1.5, col);
    }
}

// -------------------------------------------------------------- expanded ----

fn hot(a: &App, act: Act) -> bool {
    a.hot == Some(act)
}

/// How hovered a control is, 0..1 (eases in and out instead of snapping).
fn hot_k(a: &App, act: Act) -> f32 {
    a.hover.iter().find(|(x, _)| *x == act).map_or(0.0, |(_, v)| *v)
}

/// Selected rows use an opaque tint so content behind a moving highlight
/// does not change its colour. Keep the original blue in the idle theme.
pub(crate) fn selection(accent: Color) -> Color {
    if accent == DEFAULT_ACCENT { Color::rgb(22, 39, 64) }
    else { mix(PANEL_ROW, accent, 0.16) }
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t, a.3 + (b.3 - a.3) * t)
}

/// The hover squash of the collapsed pill, same keyframes as the website's notch:
/// wide and short, then narrow and tall, then back. `jiggle` runs 1 -> 0.
pub fn squash(jiggle: f32) -> (f32, f32) {
    let p = 1.0 - jiggle.clamp(0.0, 1.0);
    let (a, b, t) = if p < 0.3 {
        ((1.0, 1.0), (1.05, 0.92), p / 0.3)
    } else if p < 0.6 {
        ((1.05, 0.92), (0.98, 1.04), (p - 0.3) / 0.3)
    } else {
        ((0.98, 1.04), (1.0, 1.0), (p - 0.6) / 0.4)
    };
    let k = t * t * (3.0 - 2.0 * t);
    (a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k)
}

pub fn tab_label(page: Page) -> &'static str {
    match page {
        Page::Media => "媒体",
        Page::Controls => "控制",
        Page::Today => "今日",
        Page::Todo => "待办",
        Page::Usage => "用时",
        Page::Stats => "状态",
        Page::Clipboard => "剪贴板",
        Page::Shelf => "暂存区",
        Page::Apps => "应用",
        Page::Game => "游戏",
        Page::Power => "电源",
    }
}

/// Visible tabs and their hit rectangles, in display order.
pub fn tab_rects(cfg: &crate::store::Config, reserved: f32) -> Vec<(Page, Rect)> {
    // Reduce padding only when all the labels and indicators would otherwise overlap.
    let mut widths: Vec<_> = cfg.tab_order.iter().copied().filter(|p| p.visible(cfg.hidden_tabs))
        .map(|p| (p, tab_label(p).chars().count() as f32 * 12.0 + 16.0)).collect();
    let (left, right) = (46.0, EXP_W - 72.0 - reserved);
    let mut total: f32 = widths.iter().map(|(_, w)| w).sum();
    if total > right - left {
        let trim = (total - right + left) / widths.len() as f32;
        for (_, w) in &mut widths { *w -= trim; }
        total = right - left;
    }
    let gaps = widths.len().saturating_sub(1) as f32;
    let gap = ((right - left - total) / gaps.max(1.0)).clamp(0.0, 12.0);
    let used = total + gap * gaps;
    let mut x = left + (right - left - used) / 2.0;
    widths
        .into_iter()
        .map(|(p, w)| {
            let r = Rect::new(x, 8.0, w, 28.0);
            x += w + gap;
            (p, r)
        })
        .collect()
}

fn draw_expanded(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;

    // top row: pin, labelled tabs, collapse. The pages sit below it.
    let pin = Rect::new(12.0, 8.0, 28.0, 28.0);
    hits.push(Hit { r: pin, act: Act::Pin });
    let accent = a.theme_color();
    let pc = if a.pinned { accent } else if hot(a, Act::Pin) { T1 } else { T2 };
    g.icon('\u{E718}', pin, &f.icon16, pc.fade(ca));

    let settings = Rect::new(EXP_W - 68.0, 8.0, 26.0, 28.0);
    hits.push(Hit { r: settings, act: Act::Options });
    if hot(a, Act::Options) {
        g.fill_rrect(settings, 10.0, HOVER.fade(ca));
    }
    g.icon('\u{E713}', settings, &f.icon16, (if hot(a, Act::Options) { T1 } else { T2 }).fade(ca));
        if a.updates.view.badge() {
            g.fill_circle(settings.cx() + 8., settings.cy() - 8., 3., Color::rgb(77, 162, 255).fade(ca));
        }

    let chev = Rect::new(EXP_W - 40.0, 8.0, 28.0, 28.0);
    hits.push(Hit { r: chev, act: Act::Collapse });
    g.icon('\u{E70E}', chev, &f.icon16, (if hot(a, Act::Collapse) { T1 } else { T2 }).fade(ca));

    // the active-tab highlight slides from tab to tab; each label takes the accent
    // colour in proportion to how much of the highlight is behind it
    let strip = a.indicators();
    let reserved = strip.width() + a.notes_space();
    if a.cfg.notes_icon {
        draw_notes_button(a, Rect::new(settings.x - a.notes_space(), 8., a.notes_space(), 28.), ca, hits);
    }
    draw_indicators(a, strip, EXP_W - 72. - reserved, 22., ca, None);
    let rects = tab_rects(&a.cfg, reserved);
    let pill = Rect::new(a.tab_x, 8.0, a.tab_w, 28.0);
    if a.page.visible(a.cfg.hidden_tabs) {
        g.fill_rrect(pill, 14.0, accent.fade(0.20 * ca));
    }
    for (p, r) in rects {
        let act = Act::Tab(p);
        hits.push(Hit { r, act });
        let k = hot_k(a, act);
        if a.page != p {
            g.fill_rrect(r, 14.0, Color::white(0.07 * k * ca));
        }
        let covered = if a.page.visible(a.cfg.hidden_tabs) {
            ((pill.x + pill.w).min(r.x + r.w) - pill.x.max(r.x)).max(0.0) / r.w
        } else {
            0.0
        };
        let col = mix(mix(Color::white(0.68), T1, k), accent, covered);
        let font = if r.w < tab_label(p).chars().count() as f32 * 13. + 1. { &f.small } else { &f.tab };
        g.text(tab_label(p), r, font, col.fade(ca), Align::Center);
    }

    // the page itself, moved below the tab row; its hit boxes move with it
    let start = hits.len();
    let draw_page = |p: Page, ca: f32, hits: &mut Vec<Hit>| match p {
        Page::Media => page_media(a, ca, hits),
        Page::Controls => control_center::draw(a, ca, hits),
        Page::Clipboard => page_clipboard(a, ca, hits),
        Page::Apps => page_apps(a, ca, hits),
        Page::Shelf => page_shelf(a, ca, hits),
        Page::Today => page_today(a, ca, hits),
        Page::Todo => page_todo(a, ca, hits),
        Page::Usage => page_usage(a, ca, hits),
        Page::Stats => page_stats(a, ca, hits),
        Page::Power => page_power(a, ca, hits),
        Page::Game => {
            let (ox, oy) = ((EXP_W - crate::game::W) / 2.0, 14.0);
            if a.hub.is_playing() {
                hits.push(Hit { r: Rect::new(ox, oy, crate::game::W, crate::game::H), act: Act::GameClick });
                a.hub.draw(g, ox, oy, ca);
                let r = Rect::new(ox + crate::game::W / 2.0 - 36.0, oy + 3.0, 72.0, 18.0);
                hits.push(Hit { r, act: Act::GameBack });
                g.fill_rrect(r, 9.0, (if hot(a, Act::GameBack) { HOVER } else { Color(0.0, 0.0, 0.0, 0.35) }).fade(ca));
                g.text("\u{2039} 游戏", r, &f.tiny, T1.fade(ca), Align::Center);
            } else {
                let hot_tile = (0..4).find(|i| hot(a, Act::GamePick(*i)));
                a.hub.draw_hub(g, ox, oy, ca, hot_tile, accent);
                for (i, r) in crate::games::Hub::tiles(ox, oy).iter().enumerate() {
                    hits.push(Hit { r: *r, act: Act::GamePick(i) });
                }
            }
        }
    };
    let offset = if a.page_t < 1.0 {
        // cross-fade: the old page drifts up and fades out (not clickable), the new one rises in
        let k = 1.0 - (1.0 - a.page_t).powi(3);
        let mut gone = Vec::new();
        g.shifted(0.0, CONTENT_Y - 6.0 * k, || draw_page(a.prev_page, ca * (1.0 - k), &mut gone));
        let offset = CONTENT_Y + 8.0 * (1.0 - k);
        g.shifted(0.0, offset, || draw_page(a.page, ca * k, hits));
        offset
    } else {
        g.shifted(0.0, CONTENT_Y, || draw_page(a.page, ca, hits));
        CONTENT_Y
    };
    if a.alarm.started.is_some() && a.page!=Page::Todo {
        let y=a.page.expanded_height()-49.;
        g.fill_rrect(Rect::new(18.,y,564.,38.),11.,PANEL_FIELD);
        g.text(a.alarm.headline(),Rect::new(31.,y,440.,38.),&f.body,accent,Align::Left);
        let locked=a.alarm.lock_seconds();
        let label=if locked>0 {format!("{locked} 秒")}else{"停止".into()};
        g.text(&label,Rect::new(490.,y,80.,38.),&f.body,if locked>0 {T3}else{T1},Align::Center);
    }
    for h in &mut hits[start..] {
        h.r.y += offset;
    }
    if a.page == Page::Shelf {
        if let Some(bounds) = a.shelf_selection_box() {
            g.fill_rrect(bounds, 0.0, accent.fade(0.16 * ca));
            g.stroke_rrect(bounds, 0.0, accent.fade(0.9 * ca), 1.0);
        }
    }
}

// ----------------------------------------------------------------- media ----

fn source_pager(a: &App, ca: f32, hits: &mut Vec<Hit>) -> f32 {
    let g = &a.gfx;
    let font = &g.fonts.media_meta;
    let accent = a.theme_color();
    let count = a.mstate.source_count;
    let digits = count.ilog10() as f32;
    let half = 12.0 + digits * 7.0;
    let width = 68.0 + 2.0 * half;
    let pill = Rect::new(EXP_W - 30.0 - width, 15.0, width, 29.0);
    g.fill_rrect(pill, 14.5, Color::rgb(43, 46, 52).fade(ca));
    for (act, x, dir) in [
        (Act::PrevSource, pill.x, -1.0),
        (Act::NextSource, pill.x + width - 29.0, 1.0),
    ] {
        let r = Rect::new(x, pill.y, 29.0, pill.h);
        hits.push(Hit { r, act });
        let color = if hot(a, act) {
            g.fill_circle(r.cx(), r.cy(), 12.0, accent.fade(0.17 * ca));
            accent
        } else {
            T1
        };
        for dy in [-5.0, 5.0] {
            g.line((r.cx() - dir * 2.0, r.cy() + dy), (r.cx() + dir * 2.5, r.cy()), 1.7, color.fade(ca));
        }
    }
    let label = |offset, w| Rect::new(pill.cx() + offset - w / 2.0, pill.y, w, pill.h);
    let dx = (half + 9.0) / 2.0;
    g.text(&(a.mstate.source_index + 1).to_string(), label(-dx, half), font, accent.fade(ca), Align::Center);
    g.text("/", label(0.0, 9.0), font, T3.fade(ca), Align::Center);
    g.text(&count.to_string(), label(dx, half), font, T2.fade(ca), Align::Center);
    pill.x
}

const MEDIA_VOLUME_STRIP: Rect = Rect::new(408.0, 153.0, 174.0, 34.0);
const LYRICS_CHOICE_X: f32 = 96.0;
const LYRICS_LABEL_W: f32 = 28.0;
const LYRICS_ARROW_W: f32 = 22.0;

fn open_arrow(g: &Gfx, x: f32, y: f32, size: f32, color: Color) {
    let tip = (x + size, y - size);
    for start in [(x - size, y + size), (x - size, y - size), (x + size, y + size)] {
        g.line(start, tip, (size * 0.28).max(1.4), color);
    }
}

fn page_media(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    let loading = a.skip_loading();
    let accent = a.theme_color();
    let m = loading.map_or(&a.mstate, |s| &s.snap);
    let art = loading.map_or(&a.art, |s| &s.art);
    let cy = MEDIA_VOLUME_STRIP.cy();
    // A paused session may still need the lyrics toggle while its title is missing.
    if a.mstate.has_session && a.players.picker.is_none() {
        draw_media_lyrics(a, cy, accent, ca, hits);
    }

    if !a.mstate.show_player() {
        favorite_players::draw(a, ca, hits);
        return;
    }
    draw_media_volume(a, accent, ca, hits);
    let header = Rect::new(18.0, 5.0, EXP_W - 36.0, 106.0);
    g.fill_rrect(header, 16.0, PANEL_SURFACE.fade(ca));
    let cover = Rect::new(28.0, 15.0, COVER_SIZE, COVER_SIZE);
    match art {
        Some(bmp) => g.draw_bitmap(bmp, cover, 12.0, ca),
        None => {
            g.fill_rrect(cover, 12.0, accent.fade(0.12 * ca));
            g.text("\u{266A}", cover, &f.big, accent.fade(ca), Align::Center);
        }
    }
    if loading.is_some() {
        g.fill_rrect(cover, 12.0, Color(0.0, 0.0, 0.0, 0.5 * ca));
        spinner(g, cover.cx(), cover.cy(), 14.0, a.spin_t, accent, ca);
    }

    let tx = 132.0;
    let tw = if a.mstate.source_count > 1 {
        source_pager(a, ca, hits) - tx - 10.0
    } else {
        430.0
    };
    let title = if m.title.is_empty() { "未知标题" } else { &m.title };
    let sub = match loading {
        Some(s) if s.snap.audiobook.is_some() && s.next => "正在切换下一项…",
        Some(s) if s.snap.audiobook.is_some() => "正在切换上一项…",
        Some(s) if s.next => "正在加载下一首…",
        Some(_) => "正在加载上一首…",
        None if m.artist.is_empty() => &m.album,
        None => &m.artist,
    };
    let mut name = Rect::new(tx, 18.0, tw, 19.0);
    let mut name_color = Color::rgb(160, 165, 176);
    if m.has_session && !m.source_app_id.is_empty() {
        let art_act = Act::OpenCover(m.source_gen);
        let name_act = Act::OpenSource(m.source_gen);
        hits.push(Hit { r: cover, act: art_act });
        if hot(a, art_act) && loading.is_none() {
            g.fill_rrect(cover, 12.0, BLACK.fade(0.45 * ca));
            open_arrow(g, cover.cx(), cover.cy(), 9.0, T1.fade(ca));
        }
        let width = (g.text_width(&m.app, &f.media_meta).ceil() + 18.0).min(tw);
        hits.push(Hit { r: Rect::new(tx, name.y, width, name.h), act: name_act });
        if hot(a, name_act) {
            name_color = T1;
            name.w = width - 16.0;
            open_arrow(g, tx + width - 8.0, name.cy(), 3.5, name_color.fade(ca));
        }
    }
    g.text(&m.app, name, &f.media_meta, name_color.fade(ca), Align::Left);
    g.text(title, Rect::new(tx, 38.0, tw, 29.0), &f.panel_title, T1.fade(ca), Align::Left);
    g.text(sub, Rect::new(tx, 69.0, 430.0, 21.0), &f.body,
        (if loading.is_some() { accent } else { Color::rgb(187, 188, 194) }).fade(ca), Align::Left);

    let (pos, dur) = m.progress(sys::filetime_now());
    let shown = a.seek_frac.and_then(|frac| m.seconds_at(frac)).unwrap_or(pos);
    let frac = if dur > 0.0 { (shown / dur) as f32 } else { 0.0 };
    let bar = Rect::new(69.0, 117.0, 462.0, 23.0);
    let seekable = loading.is_none() && m.seek_position(0.5).is_some();
    slider(a, bar, frac, Act::Seek, accent, ca, hits, seekable);
    if dur > 0.0 && !seekable {
        hits.push(Hit { r: bar, act: Act::SeekUnavailable });
    }
    let time_color = Color::rgb(180, 181, 188).fade(ca);
    let media_time = |seconds| format!("{:0>5}", fmt_time(seconds));
    g.text(&media_time(shown), Rect::new(14.0, bar.y, 50.0, bar.h), &f.media_meta, time_color, Align::Center);
    if dur > 0.0 {
        g.text(&media_time(dur), Rect::new(536.0, bar.y, 50.0, bar.h), &f.media_meta, time_color, Align::Center);
    }

    // Reserve the normal lyrics counter and both jump slots even when hidden.
    let lyrics_end = LYRICS_CHOICE_X + LYRICS_LABEL_W + LYRICS_ARROW_W;
    let cx = (lyrics_end + MEDIA_VOLUME_STRIP.x) / 2.0;
    let play = Rect::new(cx - 25.0, cy - 25.0, 50.0, 50.0);
    let track = |dx: f32| Rect::new(cx + dx - 19.0, cy - 19.0, 38.0, 38.0);
    let (prev, next) = (track(-89.0), track(89.0));
    for (r, act, glyph, available) in [
        (prev, Act::Prev, '\u{E892}', m.audiobook.map_or(m.can_prev, |b| b.previous)),
        (next, Act::Next, '\u{E893}', m.audiobook.map_or(m.can_next, |b| b.next)),
    ] {
        if available || m.audiobook.is_none() {
            hits.push(Hit { r, act });
            if hot(a, act) {
                g.fill_rrect(r, 14.0, HOVER.fade(ca));
            }
        }
        g.icon(glyph, r, &f.icon18, (if available { T1 } else { T3 }).fade(ca));
    }
    if m.audiobook.is_some() {
        for (dx, act, glyph, available) in [
            (-50.0, Act::JumpBackward, '\u{E7A7}', m.can_prev),
            (50.0, Act::JumpForward, '\u{E7A6}', m.can_next),
        ] {
            let r = Rect::new(cx + dx - 18.0, cy - 17.0, 36.0, 34.0);
            if available {
                hits.push(Hit { r, act });
                if hot(a, act) {
                    g.fill_rrect(r, 13.0, HOVER.fade(ca));
                }
            }
            g.icon(glyph, r, &f.icon18, (if available { T1 } else { T3 }).fade(ca));
        }
    }
    hits.push(Hit { r: play, act: Act::PlayPause });
    g.fill_circle(play.cx(), play.cy(), 24.0, accent.fade(ca));
    if hot(a, Act::PlayPause) {
        g.fill_circle(play.cx(), play.cy(), 24.0, Color::white(0.16 * ca));
    }
    g.icon(if m.button_playing() { '\u{E769}' } else { '\u{E768}' }, play, &f.icon22, BLACK.fade(ca));
}

fn draw_media_lyrics(a: &App, cy: f32, accent: Color, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let enabled = a.cfg.top_bar;
    let on = enabled && a.cfg.lyrics_enabled;
    let hover = enabled && hot(a, Act::LyricsToggle);
    // Keep this target fixed even when candidates arrive or chapter controls appear.
    let toggle = Rect::new(32., cy - 15., 60., 30.);
    if enabled {
        hits.push(Hit { r: toggle, act: Act::LyricsToggle });
    }
    if on {
        g.fill_rrect(toggle, 15., accent.fade(ca * if hover { 0.25 } else { 0.17 }));
    } else if hover {
        g.fill_rrect(toggle, 15., HOVER.fade(ca));
    }
    let text = if on { accent } else if !enabled { T3 } else if hover { T1 } else { MUTED };
    g.text("歌词", toggle, &g.fonts.tab, text.fade(ca), Align::Center);

    let Some((index, count)) = a.lyrics.choice_position().filter(|_| on) else { return };
    // Size for the largest index so the arrow stays put when cycling 9 → 10.
    let label_w = if count < 10 { LYRICS_LABEL_W } else { 42. };
    let next = Rect::new(LYRICS_CHOICE_X, toggle.y, label_w + LYRICS_ARROW_W, toggle.h);
    hits.push(Hit { r: next, act: Act::LyricsNext });
    let color = if hot(a, Act::LyricsNext) {
        g.fill_rrect(next, 15., HOVER.fade(ca));
        T1
    } else {
        SECONDARY
    }.fade(ca);
    let label = Rect::new(next.x + 5., next.y, label_w, next.h);
    g.text(&format!("{index}/{count}"), label, &g.fonts.media_meta, color, Align::Center);
    let x = label.x + label.w + 4.;
    for dy in [-3.5, 3.5] {
        g.line((x, cy + dy), (x + 3.5, cy), 1.35, color);
    }
}

fn draw_media_volume(a: &App, accent: Color, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let native = a.native_media_volume();
    let reading = native.map(|volume| (volume.fraction(), volume.muted)).or(a.media_volume);
    let strip = MEDIA_VOLUME_STRIP;
    let Some((level, muted)) = reading else {
        if a.mstate.has_session {
            g.text("音量不可用", strip, &g.fonts.tiny, T3.fade(ca), Align::Right);
        }
        return;
    };
    g.fill_rrect(strip, 17.0, Color::rgb(24, 24, 26).fade(ca));
    let mute = Rect::new(412.0, 156.0, 29.0, 28.0);
    hits.push(Hit { r: mute, act: Act::MediaMute });
    if muted || hot(a, Act::MediaMute) {
        g.fill_rrect(mute, 14.0, (if muted { accent.fade(0.16) } else { HOVER }).fade(ca));
    }
    g.icon(if muted { '\u{E74F}' } else { '\u{E767}' }, mute, &g.fonts.icon16,
        (if muted { accent } else { Color::white(0.83) }).fade(ca));

    let db = native.and_then(|volume| volume.db());
    let value_width = if db.is_some() { 52.0 } else { 35.0 };
    let value = Rect::new(574.0 - value_width, strip.y, value_width, strip.h);
    let volume = Rect::new(448.0, 157.0, value.x - 455.0, 26.0);
    slider(a, volume, level, Act::MediaVolume, if muted { T3 } else { accent }, ca, hits, true);
    let label = db.map_or_else(|| format!("{:.0}%", level * 100.0), |db| format!("{db:.1} dB"));
    g.text(&label, value, &g.fonts.tiny, Color::white(0.83).fade(ca), Align::Right);
}

// ----------------------------------------------------------------- power ----

fn page_power(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    let armed = |k: u8| matches!(a.power_confirm, Some((p, t)) if p == k && t.elapsed().as_secs_f32() < 3.5);
    let items: [(char, &str, Act, u8); 4] = [
        ('\u{E72E}', "锁定", Act::Quick(3), 0),
        ('\u{E708}', "睡眠", Act::Quick(4), 0),
        ('\u{E777}', "重启", Act::PowerRestart, 1),
        ('\u{E7E8}', "关机", Act::PowerShutdown, 2),
    ];
    let (w, gap) = (129.0, 12.0);
    for (i, (glyph, label, act, k)) in items.iter().enumerate() {
        let r = Rect::new(24.0 + i as f32 * (w + gap), 28.0, w, 130.0);
        hits.push(Hit { r, act: *act });
        let danger = *k != 0 && armed(*k);
        // colour says how serious it is: calm blue and violet, amber for restart, red for shut down
        let tint = [C_CPU, C_UP, C_MEM, Color(1.0, 0.42, 0.45, 1.0)][i];
        let bg = if danger { Color(0.85, 0.25, 0.28, 1.0) } else if hot(a, *act) { PANEL_HOVER } else { PANEL_SURFACE };
        g.fill_rrect(r, 16.0, bg.fade(ca));
        if !danger {
            g.fill_circle(r.cx(), r.y + 42.0, 24.0, tint.fade(0.16 * ca));
        }
        g.icon(*glyph, Rect::new(r.x, r.y + 22.0, r.w, 40.0), &f.icon22, (if danger { Color::white(1.0) } else { tint }).fade(ca));
        g.text(label, Rect::new(r.x, r.y + 70.0, r.w, 24.0), &f.heading, (if danger { Color::white(1.0) } else { T1 }).fade(ca), Align::Center);
        if *k != 0 {
            g.text(
                if danger { "再次点击确认" } else { "需要确认" },
                Rect::new(r.x + 4.0, r.y + 96.0, r.w - 8.0, 20.0),
                &f.small,
                (if danger { Color::white(0.95) } else { MUTED }).fade(ca),
                Align::Center,
            );
        }
    }
}

// ----------------------------------------------------------------- stats ----

/// Per-metric colours, so each stat reads at a glance.
const C_CPU: Color = Color(0.30, 0.78, 0.98, 1.0);
const C_MEM: Color = Color(0.98, 0.70, 0.20, 1.0);
const C_BAT: Color = Color(0.40, 0.85, 0.50, 1.0);
const C_UP: Color = Color(0.72, 0.58, 1.0, 1.0);
const C_FOC: Color = Color(1.0, 0.58, 0.42, 1.0);

const STATUS_VIEW: Rect = Rect::new(PANEL_X, PANEL_BODY_Y, PANEL_W, PANEL_BODY_END - PANEL_BODY_Y);
const STATUS_MENU: Rect = Rect::new(315.0, PANEL_BODY_Y, 266.0, PANEL_BODY_END - PANEL_BODY_Y);
const STATUS_NAMES: [&str; 4] = ["CPU", "内存", "电源", "运行时长"];
const SYSTEM_CARDS: [u8; 5] = [0, 1, 30, 2, 3];
const STATUS_SYSTEM_H: f32 = 69.0;
// Power and uptime share a shorter second row so two disks fit below it.
const STATUS_SECOND_H: f32 = 56.;
const STATUS_GAP: f32 = 7.;
const STATUS_DISK_H: f32 = 54.;
const STATUS_DISK_ROW: f32 = 60.0;

fn status_counts(a: &App) -> (usize, usize) {
    (SYSTEM_CARDS.into_iter().filter(|&id| a.status_card_visible(id)).count(),
        a.status_disks.iter().filter(|disk| a.status_card_visible(disk.drive + 4)).count())
}

fn status_content_height(a: &App, options: bool) -> f32 {
    if options {
        return 99.0 + if a.status_disks.is_empty() { 0.0 }
            else { 20.0 + a.status_disks.len().div_ceil(2) as f32 * 25.0 };
    }
    let (system, disks) = status_counts(a);
    let system_height = match system {
        0 => 0.,
        1..=4 => STATUS_SYSTEM_H + STATUS_GAP,
        _ => STATUS_SYSTEM_H + STATUS_SECOND_H + 2. * STATUS_GAP,
    };
    if disks == 0 { system_height } else {
        system_height + 21. + (disks.div_ceil(2) - 1) as f32 * STATUS_DISK_ROW + STATUS_DISK_H
    }
}

pub(crate) fn status_max_scroll(a: &App) -> usize {
    let view = if a.status_options { STATUS_MENU.h } else { STATUS_VIEW.h };
    (status_content_height(a, a.status_options) - view).ceil().max(0.0) as usize
}

pub(crate) fn status_thumb(a: &App, track: Rect) -> Option<Rect> {
    let max = status_max_scroll(a);
    let visible = if a.status_options { STATUS_MENU.h } else { STATUS_VIEW.h };
    scroll_thumb(track, visible as usize, max, a.status_scroll_position())
}

fn disk_size(bytes: u64) -> String {
    let gb = bytes as f64 / (1u64 << 30) as f64;
    if gb >= 1024.0 { format!("{:.2} TB", gb / 1024.0) }
    else { format!("{gb:.1} GB") }
}

fn status_bar(g: &Gfx, r: Rect, level: f32, color: Color, ca: f32) {
    g.fill_rrect(r, r.h / 2.0, Color::white(0.15 * ca));
    let width = r.w * level.clamp(0.0, 1.0);
    if width > 0.0 {
        g.fill_rrect(Rect::new(r.x, r.y, width, r.h), r.h / 2.0, color.fade(ca));
    }
}

fn page_stats(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let g = &a.gfx;
    let f = &g.fonts;
    let (system, disks) = status_counts(a);
    panel_footer(g, ca);
    let btn = Rect::new(481.0, PANEL_FOOTER_Y, 100.0, 30.0);
    hits.push(Hit { r: btn, act: Act::StatusSettings });
    let bg = if a.status_options { selection(accent) }
        else if hot(a, Act::StatusSettings) { PANEL_HOVER } else { PANEL_FIELD };
    g.fill_rrect(btn, 10.0, bg.fade(ca));
    g.text("显示卡片", btn, &f.small, (if a.status_options { accent } else { T1 }).fade(ca), Align::Center);
    g.text("系统状态", PANEL_HEAD, &f.heading, T1.fade(ca), Align::Left);
    g.text(&format!("已显示 {} 张卡片", system + disks),
        Rect::new(401.0, PANEL_HEAD.y, 180.0, PANEL_HEAD.h), &f.small, SECONDARY.fade(ca), Align::Right);

    let content = status_content_height(a, false);
    let offset = (a.status_scroll as f32).min((content - STATUS_VIEW.h).max(0.0));
    g.clipped(STATUS_VIEW, || g.shifted(STATUS_VIEW.x, STATUS_VIEW.y - offset, || {
        let w = STATUS_VIEW.w;
        if system + disks == 0 {
            g.text("当前没有显示的卡片", Rect::new(0.0, 56.0, w, 30.0), &f.small, SECONDARY.fade(ca), Align::Center);
        }
        let mut y = 0.0;
        // Up to four cards fit on one row. Split five into rows of three and two.
        let columns = if system > 4 { 3 } else { system };
        let visible = SYSTEM_CARDS.into_iter().filter(|&id| a.status_card_visible(id));
        for (slot, id) in visible.enumerate() {
            let col = slot % columns;
            let count = columns.min(system - (slot - col));
            let width = (w + 8.0) / count as f32 - 8.0;
            let height = if slot < columns { STATUS_SYSTEM_H } else { STATUS_SECOND_H };
            let r = Rect::new(col as f32 * (width + 8.0), y, width, height);
            let act = Act::StatusOpenTaskManager(id);
            let clickable = id < 2 && !a.status_options;
            if clickable {
                status_card_hit(r, offset, act, hits);
            }
            draw_status_system(a, id, r, ca, clickable && hot(a, act));
            if col + 1 == count { y += height + STATUS_GAP; }
        }
        if disks != 0 {
            g.text("磁盘空间", Rect::new(3.0, y, 130.0, 18.0), &f.menu, T1.fade(ca), Align::Left);
            let count = if disks == a.status_disks.len() { format!("{disks} 个本地磁盘") }
                else { format!("显示 {disks} / {} 个磁盘", a.status_disks.len()) };
            g.text(&count, Rect::new(w - 170.0, y, 166.0, 18.0), &f.small, MUTED.fade(ca), Align::Right);
            let width = (w - 8.0) / 2.0;
            for (i, disk) in a.status_disks.iter().filter(|disk| a.status_card_visible(disk.drive + 4)).enumerate() {
                let r = Rect::new((i % 2) as f32 * (width + 8.0), y + 21.0 + (i / 2) as f32 * STATUS_DISK_ROW, width, STATUS_DISK_H);
                let act = Act::StatusOpenDisk(disk.drive);
                if !a.status_options {
                    status_card_hit(r, offset, act, hits);
                }
                let hover = !a.status_options && hot(a, act);
                let fill = if hover { PANEL_HOVER } else { PANEL_SURFACE };
                g.fill_rrect(r, 13.0, fill.fade(ca));
                let used = (disk.total - disk.available) as f32 / disk.total as f32;
                let left = r.x + 10.0;
                let text_width = r.w - 20.0;
                g.text(&format!("{}:", char::from(b'A' + disk.drive)),
                    Rect::new(left, r.y + 6.0, 50.0, 22.0), &f.body, T1.fade(ca), Align::Left);
                g.text(&format!("已用 {:.0}%", used * 100.0),
                    Rect::new(left, r.y + 6.0, text_width - 24.0, 22.0), &f.small, SECONDARY.fade(ca), Align::Right);
                g.icon('\u{E838}', Rect::new(r.x + r.w - 28.0, r.y + 6.0, 18.0, 22.0),
                    &f.icon14, (if hover { accent } else { SECONDARY }).fade(ca));
                status_bar(g, Rect::new(left, r.y + 27.0, text_width, 5.0), used, accent, ca);
                g.text(&format!("{} 可用", disk_size(disk.available)),
                    Rect::new(left, r.y + 34.0, text_width / 2.0, 16.0), &f.small, SECONDARY.fade(ca), Align::Left);
                g.text(&format!("共 {}", disk_size(disk.total)),
                    Rect::new(left + text_width / 2.0, r.y + 34.0, text_width / 2.0, 16.0), &f.small, SECONDARY.fade(ca), Align::Right);
            }
        }
    }));

    if a.status_options {
        draw_status_options(a, ca, hits);
    } else {
        let track = Rect::new(583.0, STATUS_VIEW.y, 11.0, STATUS_VIEW.h);
        if let Some(thumb) = status_thumb(a, track) {
            draw_scrollbar(a, ca, hits, Act::StatusScroll, track, thumb);
        }
    }
}

fn status_card_hit(card: Rect, offset: f32, act: Act, hits: &mut Vec<Hit>) {
    let top = (card.y - offset).max(0.0);
    let bottom = (card.y + card.h - offset).min(STATUS_VIEW.h);
    if bottom > top {
        let r = Rect::new(STATUS_VIEW.x + card.x, STATUS_VIEW.y + top, card.w, bottom - top);
        hits.push(Hit { r, act });
    }
}

fn draw_status_network(a: &App, r: Rect, ca: f32) {
    let g = &a.gfx;
    let f = &g.fonts;
    let (value, detail) = a.traffic.rate.map(|(d, u)| {
        (format!("↓ {}", crate::extras::speed(d)), format!("↑ {}", crate::extras::speed(u)))
    }).unwrap_or_else(|| ("↓ —".into(), "↑ —".into()));
    let x = r.x + 8.0;
    let y = r.y + 7.0;
    g.icon('\u{E968}', Rect::new(x, y, 14.0, 20.0), &f.icon14, C_BAT.fade(ca));
    g.text("网络", Rect::new(x + 18.0, y, 26.0, 20.0), &f.small, T1.fade(ca), Align::Left);
    g.text(&detail, Rect::new(x + 43.0, y, r.w - 59.0, 20.0), &f.tiny, SECONDARY.fade(ca), Align::Right);
    let font = if g.text_width(&value, &f.title) <= r.w - 20.0 { &f.title } else { &f.menu };
    g.text(&value, Rect::new(r.x + 10.0, r.y + 29.0, r.w - 20.0, 28.0), font, T1.fade(ca), Align::Left);
}

fn draw_status_system(a: &App, id: u8, r: Rect, ca: f32, hover: bool) {
    let g = &a.gfx;
    let f = &g.fonts;
    let fill = if hover { PANEL_HOVER } else { PANEL_SURFACE };
    g.fill_rrect(r, 13.0, fill.fade(ca));
    if id == 30 {
        draw_status_network(a, r, ca);
        return;
    }
    let (value, note, level, color, glyph) = match id {
        0 => (format!("{}%", a.stat_cpu), "当前使用率", Some(a.bar_cpu), C_CPU, '\u{E9D9}'),
        1 => {
            let usage = a.stat_mem.map_or_else(|| "—".into(), |m| format!("{}%", m.percent));
            (usage, "当前使用率", a.stat_mem.map(|_| a.bar_mem), C_MEM, '\u{E964}')
        }
        2 => match sys::battery_info() {
            Some(b) => {
                let state = if b.charging { "正在充电" } else if b.plugged { "已接通电源" } else { "使用电池" };
                let color = if b.percent <= 20 && !b.charging { Color(1.0, 0.45, 0.4, 1.0) } else { C_BAT };
                (format!("{}%", b.percent), state, Some(b.percent as f32 / 100.0), color, '\u{E83F}')
            }
            None => ("无电池".to_owned(), "已接通电源", None, C_BAT, '\u{E83F}'),
        },
        _ => {
            let minutes = sys::uptime_secs() / 60;
            let (days, hours, minutes) = (minutes / 1440, (minutes % 1440) / 60, minutes % 60);
            let value = if days == 0 { format!("{hours}小时{minutes}分") } else { format!("{days}天{hours}小时") };
            (value, "自启动以来", None, C_UP, '\u{E916}')
        }
    };
    let rect = Rect::new(r.x + 10.0, r.y + 5.0, r.w - 20.0, 20.0);
    g.icon(glyph, Rect::new(rect.x - 2.0, rect.y, 18.0, rect.h), &f.icon14, color.fade(ca));
    g.text(STATUS_NAMES[id as usize], Rect::new(rect.x + 18.0, rect.y, rect.w - 18.0, rect.h),
        &f.small, SECONDARY.fade(ca), Align::Left);
    if id < 2 {
        g.icon('\u{E8A7}', Rect::new(r.x + r.w - 28.0, rect.y, 18.0, rect.h),
            &f.icon14, (if hover { a.theme_color() } else { SECONDARY }).fade(ca));
    }
    g.text(&value, Rect::new(rect.x, r.y + 24.0, rect.w, 23.0),
        if id < 2 { &f.title } else { &f.menu }, T1.fade(ca), Align::Left);
    if let (1, Some(mem)) = (id, a.stat_mem) {
        let gb = 1_073_741_824.0;
        let capacity = format!("{:.1} / {:.1} GB", mem.used as f64 / gb, mem.total as f64 / gb);
        let font = if r.w >= 170.0 { &f.small } else { &f.tiny };
        let offset = g.text_width(&value, &f.title) + 6.0;
        let width = g.text_width(&capacity, font).ceil() + 1.0;
        // Leave the percentage and bar in place, even at 100% in a four-card row.
        let scale = ((rect.w - offset) / width).clamp(0.0, 1.0);
        let label = Rect::new(rect.x + offset, r.y + 24.0, width, 23.0);
        g.scaled(label.x, label.cy(), scale, 1.0, || {
            g.text(&capacity, label, font, SECONDARY.fade(ca), Align::Left);
        });
    }
    if let Some(level) = level {
        status_bar(g, Rect::new(rect.x, r.y + 46.0, rect.w, 4.0), level, color, ca);
    }
    if r.h == STATUS_SECOND_H {
        g.text(note, rect, &f.small, MUTED.fade(ca), Align::Right);
    } else {
        g.text(note, Rect::new(rect.x, r.y + 52.0, rect.w, 15.0), &f.tiny, SECONDARY.fade(ca), Align::Left);
    }
    if id == 0 && r.w > 170.0 {
        let points = a.stat_hist.iter().rev().take(16);
        for (i, v) in points.enumerate() {
            let h = 1.0 + v.clamp(0.0, 1.0) * 10.0;
            g.fill_rrect(Rect::new(r.x + r.w - 12.0 - i as f32 * 3.5, r.y + 63.0 - h, 2.0, h),
                1.0, C_CPU.fade(0.52 * ca));
        }
    }
}

fn draw_status_options(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    g.fill_rrect(STATUS_MENU, 12.0, PANEL_FIELD.fade(ca));
    g.stroke_rrect(STATUS_MENU, 12.0, Color::white(0.14 * ca), 1.0);
    let offset = a.status_scroll_position().min(status_max_scroll(a)) as f32;
    let inner = Rect::new(STATUS_MENU.x + 7.0, STATUS_MENU.y + 5.0, STATUS_MENU.w - 22.0, STATUS_MENU.h - 10.0);
    g.clipped(inner, || {
        let y0 = STATUS_MENU.y + 5.0 - offset;
        g.text("系统", Rect::new(inner.x + 4.0, y0, 100.0, 17.0), &f.small, MUTED.fade(ca), Align::Left);
        for (i, label) in STATUS_NAMES.into_iter().enumerate() {
            draw_status_option(a, inner, y0 + 17.0, i, i as u8, label, ca, hits);
        }
        draw_status_option(a, inner, y0 + 17.0, 4, 30, "网络速度", ca, hits);
        if !a.status_disks.is_empty() {
            g.text("磁盘", Rect::new(inner.x + 4.0, y0 + 92.0, 100.0, 17.0), &f.small, MUTED.fade(ca), Align::Left);
            for (i, disk) in a.status_disks.iter().enumerate() {
                let label = format!("{}: 盘", char::from(b'A' + disk.drive));
                draw_status_option(a, inner, y0 + 109.0, i, disk.drive + 4, &label, ca, hits);
            }
        }
    });
    let track = Rect::new(569.0, inner.y, 10.0, inner.h);
    if let Some(thumb) = status_thumb(a, track) {
        draw_scrollbar(a, ca, hits, Act::StatusScroll, track, thumb);
    }
}

fn draw_status_option(a: &App, inner: Rect, y: f32, slot: usize, id: u8, label: &str, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    let w = inner.w / 2.0;
    let row = Rect::new(inner.x + (slot % 2) as f32 * w, y + (slot / 2) as f32 * 25.0, w - 2.0, 24.0);
    let top = row.y.max(inner.y);
    let bottom = (row.y + row.h).min(inner.y + inner.h);
    if top >= bottom { return; }
    let act = Act::StatusCard(id);
    hits.push(Hit { r: Rect::new(row.x, top, row.w, bottom - top), act });
    if hot(a, act) {
        g.fill_rrect(row, 7.0, PANEL_HOVER.fade(ca));
    }
    let check = Rect::new(row.x + 6.0, row.cy() - 6.0, 12.0, 12.0);
    if a.status_card_visible(id) {
        g.fill_rrect(check, 3.0, a.theme_color().fade(ca));
        g.icon('\u{E73E}', check, &f.icon14, BLACK.fade(ca));
    } else {
        g.stroke_rrect(check, 3.0, MUTED.fade(ca), 1.0);
    }
    g.text(label, Rect::new(row.x + 25.0, row.y, row.w - 26.0, row.h), &f.small, T1.fade(ca), Align::Left);
}

struct PanelSearch<'a> {
    activate: Act,
    clear: Option<Act>,
    value: &'a str,
    placeholder: &'a str,
    editing: bool,
}

fn draw_panel_search(a: &App, r: Rect, search: PanelSearch<'_>, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    let background = if search.editing || hot(a, search.activate) { PANEL_FIELD } else { PANEL_SURFACE };
    g.fill_rrect(r, 10., background.fade(ca));
    if search.editing { g.stroke_rrect(r, 10., a.theme_color().fade(0.85 * ca), 1.); }
    g.icon('\u{E721}', Rect::new(r.x + 5.0, r.y, 24.0, r.h), &f.icon14, SECONDARY.fade(ca));
    let clear = search.clear.filter(|_| !search.editing && !search.value.is_empty());
    let right_pad = if clear.is_some() { 30.0 } else { 10.0 };
    let field = Rect::new(r.x + 31.0, r.y, r.w - 31.0 - right_pad, r.h);
    if search.editing {
        hits.push(Hit { r, act: Act::TextEntry });
        g.edit_text_at(search.value, "", field, &f.small, T1.fade(ca), Some(a.entry_cursor()));
        return;
    }
    hits.push(Hit { r, act: search.activate });
    let empty = search.value.is_empty();
    g.text(if empty { search.placeholder } else { search.value }, field, &f.small,
        (if empty { MUTED } else { T1 }).fade(ca), Align::Left);
    if let Some(act) = clear {
        let rect = Rect::new(r.x + r.w - 27.0, r.y, 24.0, r.h);
        hits.push(Hit { r: rect, act });
        g.icon('\u{E711}', rect, &f.icon14, (if hot(a, act) { T1 } else { SECONDARY }).fade(ca));
    }
}

fn action_background(a: &App, r: Rect, act: Act, primary: bool, ca: f32) {
    let bg = if primary { a.theme_color() } else { PANEL_FIELD };
    a.gfx.fill_rrect(r, 10., mix(bg, T1, 0.10 * hot_k(a, act)).fade(ca));
}

fn panel_footer(g: &Gfx, ca: f32) {
    g.fill_rrect(Rect::new(PANEL_X, PANEL_BODY_END, PANEL_W, 1.0), 0.0, Color::white(0.10 * ca));
}

/// Shared trailing actions for history rows, shelf rows and shelf tiles.
struct ItemActions {
    pin: Act,
    remove: Act,
    pinned: bool,
}

impl ItemActions {
    fn hover(&self, a: &App) -> f32 {
        hot_k(a, self.pin).max(hot_k(a, self.remove))
    }

    fn draw(&self, a: &App, ca: f32, hits: &mut Vec<Hit>, r: Rect, compact: bool) {
        let g = &a.gfx;
        let (size, y, inset) = if compact { (22.0, r.y + 2.0, 3.0) } else { (26.0, r.y + 1.0, 4.0) };
        let y = if matches!(self.pin, Act::ClipPin(_)) { r.cy() - size * 0.5 } else { y };
        let remove = Rect::new(r.x + r.w - inset - size, y, size, size);
        let pin = if compact {
            Rect::new(remove.x, r.y + r.h - size - 1.0, size, size)
        } else {
            Rect::new(remove.x - size, y, size, size)
        };
        // Keep both hover targets even when the pointer enters directly at a corner.
        // Register after the parent so neither button opens the item.
        hits.push(Hit { r: pin, act: self.pin });
        hits.push(Hit { r: remove, act: self.remove });
        let reveal = !compact || hot(a, self.pin) || hot(a, self.remove)
            || matches!(self.pin, Act::ShelfPin(i) if hot(a, Act::ShelfItem(i)));
        if !reveal && !self.pinned { return; }
        let kp = hot_k(a, self.pin);
        let kr = hot_k(a, self.remove);
        for (button, tint, k) in [(pin, C_GOLD, kp), (remove, C_PINK, kr)] {
            if reveal && k > 0.0 {
                let bg = Rect::new(button.cx() - 10.0, button.cy() - 10.0, 20.0, 20.0);
                g.fill_rrect(bg, 6.0, tint.fade(0.15 * k * ca));
            }
        }
        let (glyph, color) = if self.pinned {
            ('\u{E735}', C_GOLD)
        } else {
            ('\u{E734}', mix(MUTED, C_GOLD, kp))
        };
        g.icon(glyph, pin, &g.fonts.icon14, color.fade(ca));
        if !reveal { return; }
        let (x, y) = (remove.cx(), remove.cy());
        let color = mix(MUTED, C_PINK, kr).fade(ca);
        g.line((x - 4.0, y - 4.0), (x + 4.0, y + 4.0), 1.5, color);
        g.line((x + 4.0, y - 4.0), (x - 4.0, y + 4.0), 1.5, color);
    }
}

// ------------------------------------------------------------- clipboard ----

fn page_clipboard(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    use ClipCategory::*;
    let g = &a.gfx;
    let f = &g.fonts;
    let view = a.clip_view();
    draw_panel_search(
        a,
        Rect::new(PANEL_X, PANEL_HEAD.y, 243.0, PANEL_HEAD.h),
        PanelSearch {
            activate: Act::ClipSearch,
            clear: Some(Act::ClipSearchClear),
            value: &a.clip_filter,
            placeholder: "搜索剪贴板",
            editing: a.page == Page::Clipboard && a.entry_search,
        },
        ca,
        hits,
    );

    let categories =
        [(All, "全部"), (Text, "文本"), (Image, "图片"), (File, "文件"), (Link, "链接"), (Pinned, "固定")];
    g.fill_rrect(Rect::new(271., 8., 310., 35.), 11., PANEL_SURFACE.fade(ca));
    for (n, (category, name)) in categories.into_iter().enumerate() {
        let act = Act::ClipCategory(category);
        let r = Rect::new(273. + n as f32 * 51., 10., 51., 31.);
        hits.push(Hit { r, act });
        let selected = a.clip_category == category;
        if selected || hot(a, act) {
            let fill = if selected { selection(accent) } else { PANEL_HOVER };
            g.fill_rrect(r, 9., fill.fade(ca));
        }
        g.text(name, r, &f.tab, if selected { accent } else { SECONDARY }.fade(ca), Align::Center);
    }
    panel_footer(g, ca);
    let limit = Rect::new(PANEL_X, PANEL_FOOTER_Y, 141., 30.);
    hits.push(Hit { r: limit, act: Act::ClipLimit });
    g.fill_rrect(limit, 10., if hot(a, Act::ClipLimit) { PANEL_HOVER } else { PANEL_SURFACE }.fade(ca));
    g.text(
        &format!("历史设置  {} 条", a.cfg.clip_limit),
        Rect::new(23., limit.y, 108., limit.h),
        &f.small,
        T1.fade(ca),
        Align::Center,
    );
    g.icon('\u{E70F}', Rect::new(130., limit.y, 23., limit.h), &f.icon14, accent.fade(ca));
    g.text(
        &format!("{} 项", view.len()),
        Rect::new(172., limit.y, 74., limit.h),
        &f.small,
        SECONDARY.fade(ca),
        Align::Left,
    );
    if a.history_error {
        g.text("历史读写失败，请检查存储",Rect::new(250.,limit.y,247.,limit.h),&f.small,C_PINK.fade(ca),Align::Right);
    } else if !view.is_empty() {
        g.text(
            "单击粘贴 · 拖出使用",
            Rect::new(300., limit.y, 197., limit.h),
            &f.small,
            SECONDARY.fade(ca),
            Align::Right,
        );
    }
    if view.iter().any(|(_, pin)| !pin) {
        let r = Rect::new(506., limit.y, 75., limit.h);
        hits.push(Hit { r, act: Act::ClipClear });
        if hot(a, Act::ClipClear) {
            g.fill_rrect(r, 10., PANEL_HOVER.fade(ca));
        }
        let title = if !a.clip_filter.trim().is_empty() {
            "清空结果"
        } else if a.clip_category != All {
            "清空本类"
        } else {
            "清空"
        };
        g.text(title, r, &f.small, if hot(a, Act::ClipClear) { C_PINK } else { SECONDARY }.fade(ca), Align::Center);
    }
    if view.is_empty() {
        let label = if !a.clip_filter.trim().is_empty() {
            "没有匹配项"
        } else {
            match a.clip_category {
                All => "复制的内容会显示在这里",
                Text => "暂无文本记录",
                Image => "暂无图片记录",
                File => "在资源管理器中复制文件或文件夹后，会显示在这里",
                Link => "暂无链接记录",
                Pinned => "点击记录右侧的星标即可固定",
            }
        };
        g.text(label, Rect::new(PANEL_X, 139., PANEL_W, 36.), &f.body, SECONDARY.fade(ca), Align::Center);
        return;
    }
    let max = view.len().saturating_sub(CLIP_ROWS);
    let start = a.clip_scroll.min(max);
    for (idx, &(text, pinned)) in view.iter().enumerate().skip(start).take(CLIP_ROWS) {
        let r = Rect::new(PANEL_X, 51. + (idx - start) as f32 * 43., PANEL_W, 39.);
        let act = Act::ClipItem(idx);
        hits.push(Hit { r, act });
        let actions = ItemActions { pin: Act::ClipPin(idx), remove: Act::ClipDel(idx), pinned };
        let k = hot_k(a, act).max(actions.hover(a));
        g.fill_rrect(r, 9., mix(PANEL_ROW, PANEL_HOVER, k).fade(ca));
        let mut extra = None;
        if let Some(pic) = a.pictures.items.get(text) {
            let thumb = Rect::new(r.x + 5., r.y + 3., 62., 33.);
            if let Some(img) = &pic.thumb {
                let size = unsafe { img.GetSize() };
                let scale = (thumb.w / size.width).min(thumb.h / size.height);
                let (w, h) = (size.width * scale, size.height * scale);
                g.draw_bitmap(img, Rect::new(thumb.cx() - w / 2., thumb.cy() - h / 2., w, h), 4., ca);
            } else {
                g.icon('\u{EB9F}', thumb, &f.icon14, accent.fade(ca));
            }
            hits.push(Hit { r: thumb, act: Act::PicturePreview(idx) });
            g.text(&pic.label, Rect::new(r.x + 77., r.y, 332., r.h), &f.body, T1.fade(ca), Align::Left);
            extra = Some((Act::ClipSave(idx), "另存为"));
        } else if let Some(paths) = file_paths(text) {
            let first = &paths[0];
            let path = std::path::Path::new(first);
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or(first);
            let icon = Rect::new(r.x + 9., r.y + 6., 27., 27.);
            hits.push(Hit { r: icon, act: Act::PicturePreview(idx) });
            if let Some(bitmap) = a.clip_file_icon(first) {
                g.draw_bitmap(&bitmap, icon, 2., ca);
            } else {
                g.icon('\u{E8B7}', icon, &f.icon14, C_GOLD.fade(ca));
            }
            let title =
                if paths.len() > 1 { format!("{} 项  ·  {}", paths.len(), name) } else { name.to_owned() };
            g.text(&title, Rect::new(r.x + 45., r.y + 1., 375., 20.), &f.tab, T1.fade(ca), Align::Left);
            g.text(first, Rect::new(r.x + 45., r.y + 20., 375., 17.), &f.tiny, SECONDARY.fade(ca), Align::Left);
            extra = Some((Act::ClipLocate(idx), "打开位置"));
        } else {
            let category = clip_kind_of(text);
            let (kind, kc) = clip_kind(category);
            let chip = Rect::new(r.x + 9., r.y + 6., 27., 27.);
            let link = category == ClipKind::Link;
            if link {
                hits.push(Hit { r: chip, act: Act::ClipOpenLink(idx) });
            }
            let hovered = link && hot(a, Act::ClipOpenLink(idx));
            g.fill_rrect(chip, 7., kc.fade(if hovered { 0.30 * ca } else { 0.15 * ca }));
            g.icon(kind, chip, &f.icon16, kc.fade(ca));
            g.text(&preview(text), Rect::new(r.x + 45., r.y, r.w - 109., r.h), &f.body, T1.fade(ca), Align::Left);
        }
        if let Some((act, label)) = extra {
            let b = Rect::new(451., r.y + 5., 70., 29.);
            hits.push(Hit { r: b, act });
            if hot(a, act) {
                g.fill_rrect(b, 8., PANEL_HOVER.fade(ca));
            }
            g.text(label, b, &f.small, accent.fade(ca), Align::Center);
        }
        actions.draw(a, ca, hits, r, false);
    }
    let track = Rect::new(583., 51., 12., 211.);
    if let Some(thumb) = scroll_thumb(track, CLIP_ROWS, max, start) {
        draw_scrollbar(a, ca, hits, Act::ClipScroll, track, thumb);
    }
}

const C_GOLD: Color = Color(1.0, 0.82, 0.28, 1.0);
const C_PINK: Color = Color(1.0, 0.50, 0.62, 1.0);

/// What kind of thing was copied: an icon and a colour for its row.
fn clip_kind(kind: ClipKind) -> (char, Color) {
    match kind {
        ClipKind::Link => ('\u{E71B}', C_CPU),
        ClipKind::Mail => ('\u{E715}', C_BAT),
        ClipKind::Path => ('\u{E8B7}', C_MEM),
        ClipKind::Code => ('\u{E943}', C_PINK),
        ClipKind::Text => ('\u{E8A5}', C_UP),
    }
}

// ------------------------------------------------------------------ apps ----

fn spinner(g: &Gfx, cx: f32, cy: f32, r: f32, t: f32, col: Color, ca: f32) {
    for i in 0..10 {
        let ang = t * 6.0 - i as f32 * 0.55;
        g.fill_circle(cx + r * ang.cos(), cy + r * ang.sin(), 3.4 - i as f32 * 0.25, col.fade((1.0 - i as f32 / 10.0) * ca));
    }
}

const APP_TAG_Y: f32 = 8.0;
const APP_TAG_H: f32 = 30.0;
const APP_GRID_Y: f32 = 44.0;
const APP_TAG_GAP: f32 = 4.0;

/// Widths of the tag tabs in logical pixels: 无标签, then each tag.
fn app_tag_widths(a: &App) -> Vec<f32> {
    let f = &a.gfx.fonts;
    std::iter::once("无标签")
        .chain(a.app_tags.iter().map(String::as_str))
        .map(|label| (a.gfx.text_width(label, &f.tab) + 22.0).max(44.0))
        .collect()
}

fn app_all_tab_width(a: &App) -> f32 {
    (a.gfx.text_width("全部", &a.gfx.fonts.tab) + 22.0).max(48.0)
}

fn app_tag_area(a: &App) -> Rect {
    let all = app_all_tab_width(a);
    Rect::new(PANEL_X, APP_TAG_Y, (PANEL_W - all - APP_TAG_GAP).max(80.0), APP_TAG_H)
}

/// Largest horizontal scroll offset of the app tag bar (0 when everything fits).
pub(crate) fn app_tag_scroll_max(a: &App) -> f32 {
    let widths = app_tag_widths(a);
    let total: f32 = widths.iter().sum::<f32>() + APP_TAG_GAP * widths.len().saturating_sub(1) as f32;
    (total - app_tag_area(a).w).max(0.0)
}

/// Screen-space (panel) y-range of the app tag bar, used for wheel scrolling.
pub(crate) fn app_tag_bar_y(y: f32) -> bool {
    (CONTENT_Y + APP_TAG_Y..CONTENT_Y + APP_TAG_Y + APP_TAG_H).contains(&y)
}

/// Final tag index (0-based) where a dragged tag would be inserted for `cursor_x`.
pub(crate) fn app_tag_drop_index(a: &App, cursor_x: f32) -> usize {
    let Some(from) = a.dragging_app_tag() else { return 0 };
    let widths = app_tag_widths(a);
    let area = app_tag_area(a);
    let total: f32 = widths.iter().sum::<f32>() + APP_TAG_GAP * widths.len().saturating_sub(1) as f32;
    let offset = a.app_tag_scroll.clamp(0.0, (total - area.w).max(0.0));
    let mut x = area.x - offset + widths[0] + APP_TAG_GAP;
    let mut centers: Vec<f32> = Vec::new();
    for idx in 0..a.app_tags.len() {
        if idx == from {
            continue;
        }
        let w = widths[idx + 1];
        centers.push(x + w * 0.5);
        x += w + APP_TAG_GAP;
    }
    centers.iter().position(|center| cursor_x < *center).unwrap_or(centers.len())
}

fn page_apps_tags(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let g = &a.gfx;
    let f = &g.fonts;
    let area = app_tag_area(a);
    let widths = app_tag_widths(a);
    let total: f32 = widths.iter().sum::<f32>() + APP_TAG_GAP * widths.len().saturating_sub(1) as f32;
    let max_scroll = (total - area.w).max(0.0);
    let offset = a.app_tag_scroll.clamp(0.0, max_scroll);
    // Each entry: rect, tab index (None = drop placeholder), label
    let mut tabs: Vec<(Rect, Option<usize>, String)> = Vec::new();
    if let Some(from) = a.dragging_app_tag() {
        let drop = app_tag_drop_index(a, a.app_tag_cursor_x());
        let mut x = area.x - offset;
        tabs.push((Rect::new(x, APP_TAG_Y, widths[0], APP_TAG_H), Some(0), "无标签".into()));
        x += widths[0] + APP_TAG_GAP;
        let mut slot = 0;
        for idx in 0..a.app_tags.len() {
            if idx == from {
                continue;
            }
            if slot == drop {
                tabs.push((Rect::new(x, APP_TAG_Y, widths[from + 1], APP_TAG_H), None, a.app_tags[from].clone()));
                x += widths[from + 1] + APP_TAG_GAP;
            }
            tabs.push((Rect::new(x, APP_TAG_Y, widths[idx + 1], APP_TAG_H), Some(idx + 1), a.app_tags[idx].clone()));
            x += widths[idx + 1] + APP_TAG_GAP;
            slot += 1;
        }
        if slot == drop {
            tabs.push((Rect::new(x, APP_TAG_Y, widths[from + 1], APP_TAG_H), None, a.app_tags[from].clone()));
        }
    } else {
        let mut x = area.x - offset;
        for (i, width) in widths.iter().enumerate() {
            let label = if i == 0 { "无标签".to_owned() } else { a.app_tags[i - 1].clone() };
            tabs.push((Rect::new(x, APP_TAG_Y, *width, APP_TAG_H), Some(i), label));
            x += *width + APP_TAG_GAP;
        }
    }
    g.clipped(area, || {
        for (r, tab, label) in tabs {
            if r.x + r.w <= area.x || r.x >= area.x + area.w {
                continue;
            }
            let Some(i) = tab else {
                // Drop placeholder for a tag being dragged.
                g.fill_rrect(r, 10.0, accent.fade(0.16 * ca));
                g.stroke_rrect(r, 10.0, accent.fade(0.85 * ca), 1.2);
                g.text(&label, r, &f.tab, T1.fade(ca), Align::Center);
                continue;
            };
            let act = Act::AppTagTab(i);
            let selected = if i == 0 { a.app_tag.is_none() && !a.app_all } else { !a.app_all && a.app_tag == Some(i - 1) };
            if a.reorder_target(act) {
                g.stroke_rrect(r, 10.0, accent.fade(ca), 1.5);
            }
            let visible_x = r.x.max(area.x);
            let visible_right = (r.x + r.w).min(area.x + area.w);
            if visible_right > visible_x {
                hits.push(Hit { r: Rect::new(visible_x, r.y, visible_right - visible_x, r.h), act });
            }
            if selected {
                g.fill_rrect(r, 10.0, selection(accent).fade(ca));
            } else if hot(a, act) {
                g.fill_rrect(r, 10.0, PANEL_HOVER.fade(ca));
            }
            g.text(&label, r, &f.tab, (if selected { accent } else { SECONDARY }).fade(ca), Align::Center);
        }
    });
    // 全部 is fixed at the right edge and opens the grouped overview.
    let all_w = app_all_tab_width(a);
    let all_rect = Rect::new(PANEL_X + PANEL_W - all_w, APP_TAG_Y, all_w, APP_TAG_H);
    hits.push(Hit { r: all_rect, act: Act::AppAll });
    if a.app_all {
        g.fill_rrect(all_rect, 10.0, selection(accent).fade(ca));
    } else if hot(a, Act::AppAll) {
        g.fill_rrect(all_rect, 10.0, PANEL_HOVER.fade(ca));
    }
    g.text("全部", all_rect, &f.tab, (if a.app_all { accent } else { SECONDARY }).fade(ca), Align::Center);
}

fn app_all_sections(a: &App) -> Vec<(String, Vec<(usize, &AppEntry)>)> {
    let mut sections = Vec::new();
    let untagged: Vec<_> = a.apps.iter().enumerate().filter(|(_, e)| e.tags.is_empty()).collect();
    if !untagged.is_empty() {
        sections.push(("无标签".to_owned(), untagged));
    }
    for tag in &a.app_tags {
        let apps: Vec<_> = a.apps.iter().enumerate().filter(|(_, e)| e.tags.iter().any(|t| t == tag)).collect();
        if !apps.is_empty() {
            sections.push((tag.clone(), apps));
        }
    }
    sections
}

const APP_GROUP_HEAD: f32 = 22.0;
const APP_GROUP_GAP: f32 = 10.0;

fn app_all_total_height(a: &App) -> f32 {
    let small = a.cfg.app_small_icons;
    let (cols, _) = a.app_grid_shape();
    let (th, row_gap) = if small { (47.0, 5.0) } else { (70.0, 6.0) };
    let mut height = 0.0;
    for (_, apps) in app_all_sections(a) {
        let rows = apps.len().div_ceil(cols) as f32;
        height += APP_GROUP_HEAD + rows * th + (rows - 1.0) * row_gap + APP_GROUP_GAP;
    }
    if height > 0.0 {
        height -= APP_GROUP_GAP;
    }
    height
}

/// Largest vertical scroll offset of the grouped 全部 overview.
pub(crate) fn app_all_scroll_max(a: &App) -> f32 {
    let view = PANEL_BODY_END - APP_GRID_Y;
    (app_all_total_height(a) - view).max(0.0)
}

fn clip_rect(r: Rect, clip: Rect) -> Option<Rect> {
    let x = r.x.max(clip.x);
    let y = r.y.max(clip.y);
    let right = (r.x + r.w).min(clip.x + clip.w);
    let bottom = (r.y + r.h).min(clip.y + clip.h);
    (right > x && bottom > y).then(|| Rect::new(x, y, right - x, bottom - y))
}

// Keep labels aligned when switching between the grouped view, grid and drag preview.
fn app_label(g: &Gfx, name: &str, tile: Rect, icon: Rect, small: bool, ca: f32) {
    let (pad, gap, font) = if small { (2., 1., &g.fonts.tiny) } else { (4., 4., &g.fonts.tab) };
    let y = icon.y + icon.h + gap;
    let label = Rect::new(tile.x + pad, y, tile.w - 2. * pad, tile.y + tile.h - y - 3.);
    g.text(name, label, font, T1.fade(ca), Align::Center);
}

fn draw_grouped_tile(
    a: &App,
    i: usize,
    e: &AppEntry,
    rect: Rect,
    bmp: Option<&windows::Win32::Graphics::Direct2D::ID2D1Bitmap>,
    small: bool,
    ca: f32,
    hits: &mut Vec<Hit>,
    viewport: Rect,
) {
    let accent = a.theme_color();
    let g = &a.gfx;
    let f = &g.fonts;
    let icon_size = if small { 22.0 } else { 32.0 };
    let act = Act::Launch(i);
    if let Some(hr) = clip_rect(rect, viewport) {
        hits.push(Hit { r: hr, act });
    }
    let remove_size = if small { 16.0 } else { 19.0 };
    let x = Rect::new(rect.x + rect.w - remove_size - 3.0, rect.y + 3.0, remove_size, remove_size);
    let xact = Act::AppUnpin(i);
    if let Some(xr) = clip_rect(x, viewport) {
        hits.push(Hit { r: xr, act: xact });
    }
    let over = hot(a, act) || hot(a, xact);
    let k = hot_k(a, act).max(hot_k(a, xact));
    g.fill_rrect(rect, if small { 10.0 } else { 13.0 }, mix(PANEL_SURFACE, PANEL_HOVER, k).fade(ca));
    let icon_y = rect.y + if small { 4.0 } else { 8.0 };
    let ic = Rect::new(rect.cx() - icon_size * 0.5, icon_y, icon_size, icon_size);
    if crate::hotkey::Hotkey::is_target(&e.target) && bmp.is_none() {
        g.fill_circle(ic.cx(), ic.cy(), icon_size * 0.5, accent.fade(0.20 * ca));
        g.icon('\u{E765}', ic, if small { &f.icon14 } else { &f.icon22 }, accent.fade(ca));
    } else if let Some(bmp) = bmp {
        g.draw_bitmap(bmp, ic, 0.0, ca);
    } else {
        let hue = name_color(&e.name);
        g.fill_circle(ic.cx(), ic.cy(), icon_size * 0.5, hue.fade(ca));
        let letter: String = e.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
        g.text(&letter, ic, if small { &f.small } else { &f.title }, Color(0.0, 0.0, 0.0, 0.75 * ca), Align::Center);
    }
    app_label(g, &e.name, rect, ic, small, ca);
    if over {
        g.fill_circle(x.cx(), x.cy(), remove_size * 0.5 - 1.0, Color(0.0, 0.0, 0.0, 0.75 * ca));
        g.icon('\u{E711}', x, &f.icon14, (if hot(a, xact) { Color(1.0, 0.5, 0.5, 1.0) } else { T1 }).fade(ca));
    }
}

fn page_apps_all(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    let sections = app_all_sections(a);
    if sections.is_empty() {
        let error = crate::store::apps_error();
        g.text(error.as_deref().unwrap_or("暂无固定应用"), Rect::new(PANEL_X, 132.0, PANEL_W, if error.is_some() { 68.0 } else { 34.0 }),
            &f.body, SECONDARY.fade(ca), Align::Center);
        return;
    }
    let small = a.cfg.app_small_icons;
    let (cols, _) = a.app_grid_shape();
    let (tw, th, row_gap) = if small { (64.0, 47.0, 5.0) } else { (86.0, 70.0, 6.0) };
    // The scrollbar already sits in the right margin, outside the grid.
    let viewport = Rect::new(PANEL_X, APP_GRID_Y, PANEL_W, PANEL_BODY_END - APP_GRID_Y);
    let gap = (viewport.w - cols as f32 * tw) / (cols as f32 - 1.0);
    let max_scroll = app_all_scroll_max(a);
    let scroll = a.app_all_scroll.clamp(0.0, max_scroll);
    let mut y = APP_GRID_Y - scroll;
    g.clipped(viewport, || {
        for (title, apps) in &sections {
            let head = Rect::new(PANEL_X, y, viewport.w, APP_GROUP_HEAD);
            if head.y + head.h > viewport.y && head.y < viewport.y + viewport.h {
                let label = format!("{}（{}）", title, apps.len());
                g.text(&label, head, &f.menu, T1.fade(ca), Align::Right);
            }
            y += APP_GROUP_HEAD;
            for (slot, (i, e)) in apps.iter().enumerate() {
                let (c, r) = (slot % cols, slot / cols);
                let rect = Rect::new(PANEL_X + c as f32 * (tw + gap), y + r as f32 * (th + row_gap), tw, th);
                if rect.y + rect.h > viewport.y && rect.y < viewport.y + viewport.h {
                    let key = crate::icon_work::Key::app(e);
                    let bmp = a.app_all_icons.get(&key).and_then(|b| b.as_ref());
                    draw_grouped_tile(a, *i, e, rect, bmp, small, ca, hits, viewport);
                }
            }
            let rows = apps.len().div_ceil(cols) as f32;
            y += rows * th + (rows - 1.0) * row_gap + APP_GROUP_GAP;
        }
    });
    let track = Rect::new(583.0, APP_GRID_Y, 11.0, PANEL_BODY_END - APP_GRID_Y);
    if let Some(thumb) = a.apps_thumb(track) {
        draw_scrollbar(a, ca, hits, Act::AppGridScroll, track, thumb);
    }
}

fn page_apps_footer(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let g = &a.gfx;
    let f = &g.fonts;
    let small = a.cfg.app_small_icons;
    panel_footer(g, ca);
    draw_view_switch(a, ca, hits, Rect::new(PANEL_X, PANEL_FOOTER_Y, 124.0, 30.0),
        [(Act::AppSmallIcons(false), "大图标"), (Act::AppSmallIcons(true), "小图标")],
        Act::AppSmallIcons(small));
    draw_panel_search(a, Rect::new(150.0, PANEL_FOOTER_Y, 153.0, 30.0), PanelSearch {
        activate: Act::AppSearch, clear: Some(Act::GridClear), value: &a.grid_filter,
        placeholder: "名称、全拼或首拼", editing: a.page == Page::Apps && a.entry_search,
    }, ca, hits);
    for (act, label, x, width) in [
        (Act::AppWebsite, "添加网址", 310.0, 80.0),
        (Act::AppAdd, "添加应用", 397.0, 80.0),
        (Act::AddHotkey, "添加快捷键", 484.0, 97.0),
    ] {
        let button = Rect::new(x, PANEL_FOOTER_Y, width, 30.0);
        hits.push(Hit { r: button, act });
        let primary = act == Act::AppAdd;
        action_background(a, button, act, primary, ca);
        g.text(label, button, &f.tab, (if primary { BLACK } else { T1 }).fade(ca), Align::Center);
    }
}

fn preview_slot(slot: usize, moving: Option<(usize, usize)>) -> usize {
    match moving {
        Some((from, to)) if to == slot => from,
        Some((from, to)) if from <= slot && slot < to => slot + 1,
        Some((from, to)) if to < slot && slot <= from => slot - 1,
        _ => slot,
    }
}

fn page_apps(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let g = &a.gfx;
    let f = &g.fonts;
    if a.apps_drop_hover {
        let area = Rect::new(PANEL_X, PANEL_HEAD.y, PANEL_W, PANEL_FOOTER_Y + 30.0 - PANEL_HEAD.y);
        g.fill_rrect(area, 18.0, accent.fade(0.14 * ca));
        g.stroke_rrect(area, 18.0, accent.fade(0.9 * ca), 2.0);
        g.text("松开鼠标即可固定应用", area, &f.body, T1.fade(ca), Align::Center);
        return;
    }
    if let Some(form) = &a.hotkey_editor {
        page_hotkey_editor(a, form, ca, hits);
        return;
    }
    if a.picking {
        page_app_picker(a, ca, hits);
        return;
    }
    page_apps_tags(a, ca, hits);
    if a.app_grouped() {
        page_apps_all(a, ca, hits);
        page_apps_footer(a, ca, hits);
        return;
    }
    let small = a.cfg.app_small_icons;
    let (columns, rows) = a.app_grid_shape();
    let (tw, th, row_gap, icon_size) = if small { (64.0, 47.0, 5.0, 22.0) } else { (86.0, 70.0, 6.0, 32.0) };
    let gap = (PANEL_W - columns as f32 * tw) / (columns as f32 - 1.0);
    let cell = |i: usize| {
        let (c, r) = (i % columns, i / columns);
        Rect::new(PANEL_X + c as f32 * (tw + gap), APP_GRID_Y + r as f32 * (th + row_gap), tw, th)
    };
    let start = a.app_grid_start();
    // A drag can span scroll positions. In normal frames only visit visible tiles.
    let drag = a.dragging_app().zip(match a.hot {
        Some(Act::Launch(j) | Act::AppUnpin(j)) => Some(j),
        _ => None,
    });
    let (items, first): (Vec<_>, _) = if drag.is_some() {
        (a.grid_items().collect(), start)
    } else {
        (a.grid_items().skip(start).take(columns * rows).collect(), 0)
    };
    let moving = drag.and_then(|(src, dst)| {
        let from = items.iter().position(|(i, _)| *i == src)?;
        let to = items.iter().position(|(i, _)| *i == dst)?;
        (from != to).then_some((from, to))
    });
    for (slot, &(i, _)) in items.iter().skip(first).take(columns * rows).enumerate() {
        // Keep hit targets fixed. The icon and label both follow the preview.
        let pos = first + slot;
        let shown = preview_slot(pos, moving);
        let e = items[shown].1;
        let bmp = shown.checked_sub(first).and_then(|s| a.app_icons.get(s)).and_then(Option::as_ref);
        let rect = cell(slot);
        if moving.is_some_and(|(_, to)| to == pos) {
            let rad = if small { 10.0 } else { 13.0 };
            g.fill_rrect(rect, rad, accent.fade(0.14 * ca));
            g.stroke_rrect(rect, rad, accent.fade(0.85 * ca), 1.5);
            hits.push(Hit { r: rect, act: Act::Launch(i) });
            let icon_y = rect.y + if small { 4.0 } else { 8.0 };
            let ic = Rect::new(rect.cx() - icon_size * 0.5, icon_y, icon_size, icon_size);
            if let Some(bmp) = bmp {
                g.draw_bitmap(bmp, ic, 0.0, 0.6 * ca);
            } else {
                g.fill_circle(ic.cx(), ic.cy(), icon_size * 0.5, name_color(&e.name).fade(0.4 * ca));
                let letter: String = e.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                g.text(&letter, ic, if small { &f.small } else { &f.title },
                    Color(0.0, 0.0, 0.0, 0.5 * ca), Align::Center);
            }
            app_label(g, &e.name, rect, ic, small, 0.85 * ca);
            continue;
        }
        let act = Act::Launch(i);
        hits.push(Hit { r: rect, act });
        let remove_size = if small { 16.0 } else { 19.0 };
        let x = Rect::new(rect.x + rect.w - remove_size - 3.0, rect.y + 3.0, remove_size, remove_size);
        let xact = Act::AppUnpin(i);
        hits.push(Hit { r: x, act: xact });
        let over = hot(a, act) || hot(a, xact);
        let k = hot_k(a, act).max(hot_k(a, xact));
        g.fill_rrect(rect, if small { 10.0 } else { 13.0 }, mix(PANEL_SURFACE, PANEL_HOVER, k).fade(ca));
        let icon_y = rect.y + if small { 4.0 } else { 8.0 };
        let ic = Rect::new(rect.cx() - icon_size * 0.5, icon_y, icon_size, icon_size);
        if a.reorder_target(act) { g.stroke_rrect(rect,10.0,accent.fade(ca),1.5); }
        if crate::hotkey::Hotkey::is_target(&e.target) && bmp.is_none() {
            g.fill_circle(ic.cx(), ic.cy(), icon_size * 0.5, accent.fade(0.20 * ca));
            g.icon('\u{E765}', ic, if small { &f.icon14 } else { &f.icon22 }, accent.fade(ca));
        } else {
            match bmp {
                Some(bmp) => g.draw_bitmap(bmp, ic, 0.0, ca),
                None => {
                    let hue = name_color(&e.name);
                    g.fill_circle(ic.cx(), ic.cy(), icon_size * 0.5, hue.fade(ca));
                    let letter: String = e.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                    g.text(&letter, ic, if small { &f.small } else { &f.title },
                        Color(0.0, 0.0, 0.0, 0.75 * ca), Align::Center);
                }
            }
        }
        app_label(g, &e.name, rect, ic, small, ca);
        if over {
            // unpin
            g.fill_circle(x.cx(), x.cy(), remove_size * 0.5 - 1.0, Color(0.0, 0.0, 0.0, 0.75 * ca));
            g.icon('\u{E711}', x, &f.icon14, (if hot(a, xact) { Color(1.0, 0.5, 0.5, 1.0) } else { T1 }).fade(ca));
        }
    }
    if a.grid_items().next().is_none() {
        let error = crate::store::apps_error();
        let empty = if !a.grid_filter.is_empty() {
            "没有匹配的应用"
        } else if a.app_tag.is_some() {
            "该标签下暂无应用"
        } else if a.apps.is_empty() {
            "暂无固定应用"
        } else {
            "暂无未加标签的应用"
        };
        g.text(error.as_deref().unwrap_or(empty), Rect::new(PANEL_X, 132.0, PANEL_W, if error.is_some() {68.0}else{34.0}),
            &f.body, SECONDARY.fade(ca), Align::Center);
    }
    let track = Rect::new(583.0, APP_GRID_Y, 11.0, PANEL_BODY_END - APP_GRID_Y);
    if let Some(thumb) = a.apps_thumb(track) {
        draw_scrollbar(a, ca, hits, Act::AppGridScroll, track, thumb);
    }
    page_apps_footer(a, ca, hits);
}

fn draw_view_switch(a: &App, ca: f32, hits: &mut Vec<Hit>, r: Rect, options: [(Act, &str); 2], active: Act) {
    let accent = a.theme_color();
    let g = &a.gfx;
    g.fill_rrect(r, 11.0, PANEL_SURFACE.fade(ca));
    for (i, (act, label)) in options.into_iter().enumerate() {
        let half = r.w * 0.5;
        let button = Rect::new(r.x + half * i as f32, r.y, half, r.h);
        hits.push(Hit { r: button, act });
        let selected = act == active;
        if selected || hot(a, act) {
            let fill = if selected { selection(accent) } else { PANEL_HOVER };
            let inset = Rect::new(button.x + 2.0, button.y + 2.0, button.w - 4.0, button.h - 4.0);
            g.fill_rrect(inset, 9.0, fill.fade(ca));
        }
        g.text(label, button, &g.fonts.small, (if selected { accent } else { SECONDARY }).fade(ca), Align::Center);
    }
}

pub(crate) fn scroll_thumb(track: Rect, visible: usize, max: usize, row: usize) -> Option<Rect> {
    if max == 0 { return None; }
    let height = (track.h * visible as f32 / (max + visible) as f32).clamp(20.0, track.h - 1.0);
    let y = track.y + (track.h - height) * row.min(max) as f32 / max as f32;
    Some(Rect::new(track.x, y, track.w, height))
}

fn draw_scrollbar(a: &App, ca: f32, hits: &mut Vec<Hit>, act: Act, track: Rect, thumb: Rect) {
    hits.push(Hit { r: track, act });
    let rail = Rect::new(track.x + 4.0, track.y, 4.0, track.h);
    a.gfx.fill_rrect(rail, 2.0, Color::white(0.10 * ca));
    let color = if hot(a, act) { a.theme_color() } else { MUTED };
    a.gfx.fill_rrect(Rect::new(rail.x, thumb.y, rail.w, thumb.h), 2.0, color.fade(ca));
}

fn page_hotkey_editor(a: &App, form: &HotkeyEditor, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let g = &a.gfx;
    let f = &g.fonts;
    g.fill_rrect(Rect::new(PANEL_X, PANEL_HEAD.y, PANEL_W, 151.0), 13.0, PANEL_SURFACE.fade(ca));
    g.text("添加快捷键", Rect::new(44.0, 20.0, 200.0, 28.0), &f.title, T1.fade(ca), Align::Left);
    for (i, (label, placeholder, field)) in [
        ("组合键", "例如 Ctrl+Alt+K", Rect::new(44.0, 76.0, 258.0, 38.0)),
        ("图标名称", "可选，默认显示组合键", Rect::new(316.0, 76.0, 240.0, 38.0)),
    ].into_iter().enumerate() {
        let active = a.page == Page::Apps && form.active == i;
        g.text(label, Rect::new(field.x, 54.0, field.w, 20.0), &f.small, SECONDARY.fade(ca), Align::Left);
        hits.push(Hit { r: field, act: Act::HotkeyField(i) });
        g.fill_rrect(field, 10.0, PANEL_FIELD.fade(ca));
        if active {
            g.stroke_rrect(field, 10.0, accent.fade(0.85 * ca), 1.0);
        }
        let text = String::from_utf16_lossy(&form.fields[i]);
        let input = Rect::new(field.x + 12.0, field.y, field.w - 24.0, field.h);
        if text.is_empty() {
            let inset = if active { 6.0 } else { 0.0 };
            let hint = Rect::new(input.x + inset, input.y, input.w - inset, input.h);
            g.text(placeholder, hint, &f.body, MUTED.fade(ca), Align::Left);
        }
        if active {
            g.edit_text_at(&text, "", input, &f.body, T1.fade(ca), Some(form.cursor()));
        } else if !text.is_empty() {
            g.text(&text, input, &f.body, T1.fade(ca), Align::Left);
        }
    }
    let (message, color) = match form.error {
        Some(message) => (message, C_PINK),
        None => ("保存后，点击图标发送快捷键。", MUTED),
    };
    g.text(message, Rect::new(44.0, 124.0, 512.0, 22.0), &f.small, color.fade(ca), Align::Left);
    panel_footer(g, ca);
    for (act, label, x, primary) in [
        (Act::CancelHotkey, "取消", 393.0, false),
        (Act::SaveHotkey, "保存", 491.0, true),
    ] {
        let button = Rect::new(x, PANEL_FOOTER_Y, 90.0, 30.0);
        hits.push(Hit { r: button, act });
        let on = hot(a, act);
        let fill = if primary { accent.fade(if on { 1.0 } else { 0.9 }) }
            else if on { PANEL_HOVER } else { PANEL_FIELD };
        let color = if primary { BLACK } else { T1 };
        g.fill_rrect(button, 14.0, fill.fade(ca));
        g.text(label, button, &f.small, color.fade(ca), Align::Center);
    }
}

fn page_shelf(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let g = &a.gfx;
    let f = &g.fonts;
    let area = Rect::new(19.0, 8.0, EXP_W - 38.0, TALL_EXP_H - CONTENT_Y - 24.0);
    if a.shelf_hover {
        g.fill_rrect(area, 18.0, accent.fade(0.14 * ca));
        g.stroke_rrect(area, 18.0, accent.fade(0.9 * ca), 2.0);
        g.text("松开鼠标即可暂存文件", area, &f.body, T1.fade(ca), Align::Center);
        return;
    }
    draw_panel_search(a, Rect::new(PANEL_X, PANEL_HEAD.y, 420.0, PANEL_HEAD.h), PanelSearch {
        activate: Act::ShelfSearch,
        clear: Some(Act::ShelfSearchClear),
        value: &a.shelf_filter,
        placeholder: "搜文件名、全拼或首拼",
        editing: a.page == Page::Shelf && a.entry_search,
    }, ca, hits);
    let list = a.cfg.shelf_list_view;
    draw_view_switch(a, ca, hits, Rect::new(449.0, 9.0, 132.0, 33.0),
        [(Act::ShelfListView(false), "图标"), (Act::ShelfListView(true), "列表")],
        Act::ShelfListView(list));

    let count = a.shelf_visible_count();
    if let Some(path) = a.shelf_folders.last() {
        let back = Rect::new(19.0, 52.0, 28.0, 24.0);
        let root = Rect::new(49.0, 52.0, 53.0, 24.0);
        hits.push(Hit { r: back, act: Act::ShelfBack });
        hits.push(Hit { r: root, act: Act::ShelfRoot });
        g.icon('\u{E72B}', back, &f.icon14, (if hot(a, Act::ShelfBack) { T1 } else { MUTED }).fade(ca));
        g.text("暂存区", root, &f.small, (if hot(a, Act::ShelfRoot) { accent } else { SECONDARY }).fade(ca), Align::Center);
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
        g.text(&format!("›  {name}"), Rect::new(106.0, 52.0, 172.0, 24.0),
            &f.small, T1.fade(ca), Align::Left);
    } else {
        g.text("暂存区", Rect::new(25.0, 52.0, 190.0, 24.0), &f.menu, T1.fade(ca), Align::Left);
    }
    let sort = ["默认顺序","按名称","按类型","按大小","修改时间"][a.cfg.shelf_order as usize];
    for (act,label,x,w) in [(Act::ShelfRefresh,"刷新",280.,52.),(Act::ShelfSort,sort,338.,82.)] {
        let r=Rect::new(x,50.,w,26.);
        hits.push(Hit{r,act});
        g.text(label,r,&f.small,(if hot(a,act){T1}else{accent}).fade(ca),Align::Center);
    }
    if a.shelf_folders.is_empty() && !a.shelf_undo.is_empty() {
        let r=Rect::new(357.,PANEL_FOOTER_Y,89.,30.);
        hits.push(Hit{r,act:Act::ShelfUndo});
        g.text("撤销移除",r,&f.small,accent.fade(ca),Align::Center);
    }
    let total = if a.shelf_selection.is_empty() { format!("{count} 项") }
        else { format!("已选 {} / {count} 项", a.shelf_selection.len()) };
    g.text(&total, Rect::new(425.0, 52.0, 155.0, 24.0), &f.small, SECONDARY.fade(ca), Align::Right);

    panel_footer(g, ca);
    let mode = Rect::new(PANEL_X, PANEL_FOOTER_Y, 94.0, 30.0);
    hits.push(Hit { r: mode, act: Act::ShelfOpenMode });
    g.fill_rrect(mode, 14.0, (if hot(a, Act::ShelfOpenMode) { PANEL_HOVER } else { PANEL_FIELD }).fade(ca));
    g.icon('\u{E962}', Rect::new(mode.x + 7.0, mode.y, 18.0, mode.h), &f.icon14, SECONDARY.fade(ca));
    g.text(if a.cfg.shelf_double_click { "双击打开" } else { "单击打开" },
        Rect::new(mode.x + 24.0, mode.y, mode.w - 30.0, mode.h), &f.tiny, T1.fade(ca), Align::Center);
    g.text("目录打开方式", Rect::new(123.0, mode.y, 82.0, mode.h), &f.tiny, SECONDARY.fade(ca), Align::Left);
    draw_view_switch(a, ca, hits, Rect::new(207.0, mode.y, 144.0, mode.h),
        [(Act::ShelfFolderMode(true), "暂存区"), (Act::ShelfFolderMode(false), "资源管理器")],
        Act::ShelfFolderMode(a.cfg.shelf_browse_folders));
    let add = Rect::new(450.0, mode.y, 89.0, mode.h);
    hits.push(Hit { r: add, act: Act::ShelfAdd });
    action_background(a, add, Act::ShelfAdd, true, ca);
    g.icon('\u{E710}', Rect::new(add.x + 5.0, add.y, 20.0, add.h), &f.icon14, BLACK.fade(ca));
    g.text("添加文件", Rect::new(add.x + 25.0, add.y, add.w - 28.0, add.h), &f.tab, BLACK.fade(ca), Align::Left);
    if a.shelf_folders.is_empty() && !a.shelf.is_empty() {
        let clear = Rect::new(540.0, mode.y, 42.0, mode.h);
        hits.push(Hit { r: clear, act: Act::ShelfClear });
        g.text("清空", clear, &f.small, (if hot(a, Act::ShelfClear) { T1 } else { SECONDARY }).fade(ca), Align::Center);
    }

    if count == 0 {
        let message = if a.shelf_folder_loading() { "正在读取目录…" }
            else if a.shelf_folder_error { "无法读取目录" }
            else if !a.shelf_filter.trim().is_empty() { "没有找到匹配的项目" }
            else if !a.shelf_folders.is_empty() { "此目录为空" }
            else { "将文件拖到这里，或点击「添加文件」" };
        g.text(message, Rect::new(area.x, 145.0, area.w, 40.0), &f.body, SECONDARY.fade(ca), Align::Center);
        return;
    }

    let (columns, _) = a.shelf_shape();
    for (slot, (i, path)) in a.shelf_visible_items().enumerate() {
        let row = (slot / columns) as f32;
        let (rect, radius) = if list {
            (Rect::new(19.0, 80.0 + row * 31.0, 562.0, 28.0), 7.0)
        } else {
            let column = (slot % columns) as f32;
            let step = (EXP_W - 38.0 - 86.0) / (columns - 1) as f32;
            (Rect::new(19.0 + column * step, 80.0 + row * 94.0, 86.0, 85.0), 13.0)
        };
        let act = Act::ShelfItem(i);
        hits.push(Hit { r: rect, act });
        let actions = a.shelf_folders.is_empty().then(|| ItemActions {
            pin: Act::ShelfPin(i),
            remove: Act::ShelfDel(i),
            pinned: a.shelf_pins.contains(path),
        });
        let k = hot_k(a, act).max(actions.as_ref().map_or(0.0, |buttons| buttons.hover(a)));
        if a.shelf_selection.contains(&i) {
            g.fill_rrect(rect, radius, accent.fade((0.18 + 0.06 * k) * ca));
            g.stroke_rrect(rect, radius, accent.fade(0.55 * ca), 1.0);
        } else {
            g.fill_rrect(rect, radius, mix(if list { PANEL_ROW } else { PANEL_SURFACE }, PANEL_HOVER, k).fade(ca));
        }
        let trailing = if actions.is_some() { 56.0 } else { 0.0 };
        let (ic, text_rect, align) = if list {
            (Rect::new(rect.x + 11.0, rect.cy() - 8.0, 16.0, 16.0),
                Rect::new(rect.x + 37.0, rect.y, rect.w - 119.0 - trailing, rect.h), Align::Left)
        } else {
            let icon = Rect::new(rect.cx() - 17.0, rect.y + 9.0, 34.0, 34.0);
            let label = Rect::new(rect.x + 4.0, rect.y + 44.0, rect.w - 8.0, 19.0);
            (icon, label, Align::Center)
        };
        let name = std::path::Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path);
        let tile = a.shelf_tiles.get(slot);
        let kind = tile.map_or("正在加载", |tile| tile.kind);
        if a.reorder_target(act){g.stroke_rrect(rect,radius,accent.fade(ca),1.8);}
        if list {
            let well = Rect::new(ic.x - 3.0, ic.y - 3.0, 22.0, 22.0);
            let tint = if kind == "文件夹" { accent } else { SECONDARY };
            g.fill_rrect(well, 6.0, tint.fade(0.14 * ca));
            let meta = Rect::new(rect.x + rect.w - 74.0 - trailing, rect.y, 64.0, rect.h);
            g.text(kind, meta, &f.tiny, SECONDARY.fade(ca), Align::Right);
        }
        match tile.and_then(|tile| tile.icon.as_ref()) {
            Some(bmp) => g.draw_bitmap(bmp, ic, 0.0, ca),
            None => g.icon(if kind == "正在加载" { '\u{E916}' } else if kind == "文件夹" { '\u{E8B7}' } else { '\u{E8A5}' }, ic, if list { &f.icon14 } else { &f.icon22 }, (if kind == "文件夹" { C_GOLD } else { SECONDARY }).fade(ca)),
        }
        g.text(name, text_rect, if list { &f.tab } else { &f.small }, (if kind=="失效"{C_PINK}else{T1}).fade(ca), align);
        if let Some(actions) = actions {
            actions.draw(a, ca, hits, rect, !list);
        }
    }
    let track = Rect::new(EXP_W - 17.0, 80.0, 11.0, 183.0);
    if let Some(thumb) = a.shelf_thumb(track) {
        draw_scrollbar(a, ca, hits, Act::ShelfScroll, track, thumb);
    }
}

fn page_app_picker(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let g = &a.gfx;
    let f = &g.fonts;
    g.text("添加应用", Rect::new(PANEL_X, PANEL_HEAD.y, 84.0, PANEL_HEAD.h), &f.heading, T1.fade(ca), Align::Left);
    panel_footer(g, ca);
    let done = Rect::new(491.0, PANEL_FOOTER_Y, 90.0, 30.0);
    hits.push(Hit { r: done, act: Act::AppDone });
    g.fill_rrect(done, 13.0, accent.fade(if hot(a, Act::AppDone) { ca } else { 0.9 * ca }));
    g.text("完成", done, &f.small, BLACK.fade(ca), Align::Center);
    draw_panel_search(a, Rect::new(180.0, PANEL_HEAD.y, 356.0, PANEL_HEAD.h), PanelSearch {
        activate: Act::AppSearch,
        clear: None,
        value: &a.app_filter,
        placeholder: "搜索应用、全拼或首拼",
        editing: a.page == Page::Apps && a.entry_search,
    }, ca, hits);
    let rf = Rect::new(546.0, PANEL_HEAD.y, 35.0, PANEL_HEAD.h);
    hits.push(Hit { r: rf, act: Act::AppRefresh });
    g.fill_rrect(rf, 13.0, (if hot(a, Act::AppRefresh) { PANEL_HOVER } else { PANEL_FIELD }).fade(ca));
    let deg = if a.app_loading { a.spin_t * 360.0 } else { 0.0 };
    g.rotated(rf.cx(), rf.cy(), deg, || g.icon('\u{E72C}', rf, &f.icon14, (if a.app_loading { accent } else { SECONDARY }).fade(ca)));
    if a.app_loading && a.app_list.is_some() {
        g.text("正在刷新…", Rect::new(96.0, PANEL_HEAD.y, 78.0, PANEL_HEAD.h), &f.tiny, SECONDARY.fade(ca), Align::Left);
    }

    let list = Rect::new(PANEL_X, PANEL_BODY_Y, PANEL_W, PANEL_BODY_END - PANEL_BODY_Y);
    let Some(_) = &a.app_list else {
        // still asking Windows for the list; after 15 s offer to try again
        if a.app_load_t0.is_some_and(|t| t.elapsed().as_secs() >= 15) {
            g.text("Windows 获取应用列表的时间比平时长。", Rect::new(0.0, 120.0, EXP_W, 24.0), &f.body, SECONDARY.fade(ca), Align::Center);
            let r = Rect::new(EXP_W / 2.0 - 60.0, 156.0, 120.0, 32.0);
            hits.push(Hit { r, act: Act::AppRetry });
            g.fill_rrect(r, 13.0, (if hot(a, Act::AppRetry) { PANEL_HOVER } else { PANEL_FIELD }).fade(ca));
            g.text("重试", r, &f.small, T1.fade(ca), Align::Center);
        } else {
            spinner(g, EXP_W / 2.0, 124.0, 16.0, a.spin_t, accent, ca);
            g.text("正在查找应用…", Rect::new(0.0, 150.0, EXP_W, 22.0), &f.small, SECONDARY.fade(ca), Align::Center);
        }
        return;
    };
    let view = a.app_view();
    if view.is_empty() {
        g.text(
            if a.app_filter.is_empty() { "未找到应用" } else { "没有匹配的应用" },
            Rect::new(PANEL_X, 132.0, PANEL_W, 34.0),
            &f.body,
            SECONDARY.fade(ca),
            Align::Center,
        );
        return;
    }
    for row in 0..PICK_ROWS {
        let idx = a.app_scroll + row;
        let Some((name, id)) = view.get(idx) else { break };
        let r = Rect::new(list.x, list.y + row as f32 * 31.0, list.w, 28.0);
        let target = format!("shell:AppsFolder\\{id}");
        let pinned = a.apps.iter().any(|p| p.target == target);
        let act = Act::AppPick(idx);
        if !pinned {
            hits.push(Hit { r, act });
        }
        let on = hot(a, act) && !pinned;
        g.fill_rrect(r, 9.0, mix(PANEL_SURFACE, PANEL_HOVER, 0.5 * hot_k(a, act)).fade(ca));
        let ic = Rect::new(r.x + 10.0, r.y + 3.0, 22.0, 22.0);
        match a.picker_icons.iter().find(|(k, _)| k == id).and_then(|(_, b)| b.as_ref()) {
            Some(bmp) => g.draw_bitmap(bmp, ic, 0.0, ca),
            None => {
                g.fill_circle(ic.cx(), ic.cy(), 11.0, name_color(name).fade(ca));
                let letter: String = name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
                g.text(&letter, ic, &f.tiny, Color(0.0, 0.0, 0.0, 0.75 * ca), Align::Center);
            }
        }
        g.text(name, Rect::new(r.x + 44.0, r.y, r.w - 150.0, r.h), &f.body, (if pinned { MUTED } else { T1 }).fade(ca), Align::Left);
        let (label, col) = if pinned { ("\u{2713} 已固定", MUTED) } else if on { ("固定到面板", accent) } else { ("", MUTED) };
        g.text(label, Rect::new(r.x + r.w - 130.0, r.y, 120.0, r.h), &f.small, col.fade(ca), Align::Right);
    }
    let track = Rect::new(583.0, list.y, 11.0, list.h);
    if let Some(thumb) = scroll_thumb(track, PICK_ROWS, view.len().saturating_sub(PICK_ROWS), a.app_scroll) {
        draw_scrollbar(a, ca, hits, Act::AppPickerScroll, track, thumb);
    }
}

// ----------------------------------------------------------------- tasks ----

fn page_today(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let g = &a.gfx;
    let f = &g.fonts;

    // ---- cards
    for x in [18., 305.] {
        g.fill_rrect(Rect::new(x, 5., 277., 192.), 16., PANEL_SURFACE.fade(ca));
    }

    // ---- focus timer
    let title = if a.break_mode {
        "休息".to_string()
    } else if let Some(t) = a.timer_task() {
        let short: String = t.chars().take(20).collect();
        format!("专注 · {short}")
    } else {
        "专注计时".to_string()
    };
    let left = a.timer_remaining_ms();
    let done = !a.timer_running() && left == 0;
    g.text(
        &title,
        Rect::new(32.0, 12.0, if done { 174.0 } else { 236.0 }, 22.0),
        &f.heading,
        (if a.break_mode { C_BAT } else { T1 }).fade(ca),
        Align::Left,
    );
    g.text(
        &format!("今日专注 {} 分钟 · 完成 {} 项", a.focus_today, a.done_today),
        Rect::new(32.0, 176.0, 236.0, 16.0),
        &f.small,
        MUTED.fade(ca),
        Align::Left,
    );
    let face = Rect::new(32.0, 34.0, 236.0, 52.0);
    if let (Some(buf), true) = (&a.entering, a.page == Page::Today && a.entry_timer) {
        hits.push(Hit { r: face, act: Act::TextEntry });
        g.edit_text_at(&String::from_utf16_lossy(buf), " 分钟", face, &f.big, T1.fade(ca), Some(a.entry_cursor()));
        g.text(
            "回车开始 · Esc 取消",
            Rect::new(32.0, 76.0, 236.0, 16.0),
            &f.small,
            MUTED.fade(ca),
            Align::Left,
        );
    } else {
        g.text(&fmt_time(left as f64 / 1000.0), face, &f.timer_face, (if done { C_FOC } else { T1 }).fade(ca), Align::Left);
    }
    if done {
        g.text(
            "时间到",
            Rect::new(210.0, 12.0, 58.0, 22.0),
            &f.small,
            C_FOC.fade(ca),
            Align::Right,
        );
    }
    for (i, mins) in [5u32, 15, 25, 50].iter().enumerate() {
        let r = Rect::new(32.0 + i as f32 * 49.0, 94.0, 42.0, 26.0);
        let act = Act::TimerPreset(*mins);
        hits.push(Hit { r, act });
        let sel = a.timer_total_s == mins * 60;
        let bg = if hot(a, act) {
            PANEL_HOVER
        } else if sel {
            selection(accent)
        } else {
            PANEL_FIELD
        };
        g.fill_rrect(r, 13.0, bg.fade(ca));
        g.text(
            &format!("{mins}分"),
            r,
            &f.small,
            (if sel { accent } else { SECONDARY }).fade(ca),
            Align::Center,
        );
    }
    // custom length: type minutes
    let cr = Rect::new(32.0 + 4.0 * 49.0, 94.0, 42.0, 26.0);
    hits.push(Hit { r: cr, act: Act::TimerCustom });
    g.fill_rrect(cr, 13.0, (if hot(a, Act::TimerCustom) || a.entry_timer { PANEL_HOVER } else { PANEL_FIELD }).fade(ca));
    g.icon('\u{E70F}', cr, &f.icon14, SECONDARY.fade(ca));
    let sb = Rect::new(32.0, 130.0, 194.0, 36.0);
    hits.push(Hit {
        r: sb,
        act: Act::TimerToggle,
    });
    g.fill_rrect(
        sb,
        18.0,
        accent.fade((if hot(a, Act::TimerToggle) { 1.0 } else { 0.9 }) * ca),
    );
    g.text(
        if a.timer_running() { "暂停" } else { "开始" },
        sb,
        &f.body,
        Color(0.0, 0.0, 0.0, ca),
        Align::Center,
    );
    let rb = Rect::new(236.0, 130.0, 36.0, 36.0);
    hits.push(Hit {
        r: rb,
        act: Act::TimerReset,
    });
    g.fill_rrect(
        rb,
        18.0,
        (if hot(a, Act::TimerReset) { PANEL_HOVER } else { PANEL_FIELD }).fade(ca),
    );
    g.icon('\u{E72C}', rb, &f.icon14, T1.fade(ca));

    draw_calendar(a, ca);
}

fn page_usage(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let u = &a.usage;
    let g = &a.gfx;
    let f = &g.fonts;
    let fmt = |s: u64| {
        if s < 60 {
            format!("{s} 秒")
        } else if s < 3600 {
            format!("{} 分", s / 60)
        } else {
            format!("{} 时 {:02} 分", s / 3600, s / 60 % 60)
        }
    };
    g.text("屏幕使用时间", PANEL_HEAD, &f.heading, T1.fade(ca), Align::Left);
    for (i, label) in ["今日", "昨日", "近 7 天", "近 30 天"].iter().enumerate() {
        let act = Act::UsageRange(i);
        let r = Rect::new(296. + i as f32 * 72., 11., 68., 29.);
        hits.push(Hit { r, act });
        let chosen = u.period == i;
        g.fill_rrect(
            r,
            9.,
            if chosen {
                selection(accent).fade(ca)
            } else if hot(a, act) {
                PANEL_HOVER.fade(ca)
            } else {
                PANEL_SURFACE.fade(ca)
            },
        );
        g.text(label, r, &f.tab, if chosen { accent } else { T1 }.fade(ca), Align::Center);
    }
    g.text(&fmt(u.total), Rect::new(20., 45., 285., 34.), &f.panel_title, T1.fade(ca), Align::Left);
    let extra = if u.period >= 2 {
        format!("日均 {}", fmt(u.total / if u.period == 2 { 7 } else { 30 }))
    } else if u.period == 0 && u.previous_day > 0 {
        match u.total.cmp(&u.previous_day) {
            std::cmp::Ordering::Equal => "与昨日持平".into(),
            order => format!(
                "比昨日{} {}",
                if order.is_gt() { "多" } else { "少" },
                fmt(u.total.abs_diff(u.previous_day))
            ),
        }
    } else {
        format!("{} 个应用", u.rows.len())
    };
    g.text(&extra, Rect::new(292., 45., 280., 34.), &f.small, SECONDARY.fade(ca), Align::Right);
    for (x, w, label, align) in [
        (30., 162., "应用", Align::Left),
        (207., 130., "前台占比", Align::Left),
        (345., 106., "前台用时", Align::Right),
        (463., 104., "后台运行", Align::Right),
    ] {
        g.text(label, Rect::new(x, 77., w, 24.), &f.small, SECONDARY.fade(ca), align);
    }
    for (i, (name, fg, bg)) in u.rows.iter().skip(u.scroll).take(5).enumerate() {
        let y = 103. + i as f32 * 33.;
        g.fill_rrect(Rect::new(PANEL_X, y, PANEL_W, 30.), 9., PANEL_ROW.fade(ca));
        g.text(name, Rect::new(30., y, 163., 30.), &f.tab, T1.fade(ca), Align::Left);
        let ratio = *fg as f32 / u.total.max(1) as f32;
        g.fill_rrect(Rect::new(207., y + 13., 82., 4.), 2., MUTED.fade(ca * 0.5));
        if ratio > 0. {
            g.fill_rrect(Rect::new(207., y + 13., 82. * ratio, 4.), 2., accent.fade(ca));
        }
        g.text(&format!("{:.0}%", ratio * 100.), Rect::new(293., y, 43., 30.), &f.small, SECONDARY.fade(ca), Align::Right);
        g.text(&fmt(*fg), Rect::new(345., y, 106., 30.), &f.tab, T1.fade(ca), Align::Right);
        g.text(&fmt(*bg), Rect::new(463., y, 104., 30.), &f.small, SECONDARY.fade(ca), Align::Right);
    }
    if u.rows.is_empty() {
        g.text("暂无使用记录", Rect::new(20., 144., 560., 40.), &f.body, SECONDARY.fade(ca), Align::Center);
    }
    if let Some(r) = scroll_thumb(Rect::new(586., 103., 4., 162.), 5, u.rows.len().saturating_sub(5), u.scroll) {
        g.fill_rrect(r, 2., MUTED.fade(ca));
    }
    panel_footer(g, ca);
    let r = Rect::new(471., PANEL_FOOTER_Y, 109., 30.);
    hits.push(Hit { r, act: Act::UsagePause });
    g.text(
        if u.failed {
            "统计保存失败"
        } else if u.paused {
            "统计已暂停"
        } else {
            "仅保存在本机 · 空闲 5 分钟后暂停"
        },
        Rect::new(21., r.y, 410., 30.),
        &f.small,
        SECONDARY.fade(ca),
        Align::Left,
    );
    if hot(a, Act::UsagePause) {
        g.fill_rrect(r, 8., PANEL_HOVER.fade(ca));
    }
    g.text(if u.paused { "继续统计" } else { "暂停统计" }, r, &f.small, accent.fade(ca), Align::Center);
}

fn page_todo(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    let g = &a.gfx;
    let f = &g.fonts;
    let done = a.todos.iter().filter(|t| t.done).count();
    g.text(&format!("待办事项  {}",a.todos.len()),PANEL_HEAD,&f.heading,T1.fade(ca),Align::Left);
    draw_countdown(a,ca,hits);
    if a.page==Page::Todo && a.is_entering() {
        draw_todo_editor(a,ca,hits);
        return;
    }
    for (act, glyph, title, x) in [
        (Act::TodoSchedule, '\u{E823}', "定时待办", 388.0),
        (Act::TodoAdd, '\u{E710}', "新建待办", 486.0),
    ] {
        let r = Rect::new(x, 10.0, 94.0, 30.0);
        hits.push(Hit { r, act });
        let primary = act == Act::TodoAdd;
        action_background(a, r, act, primary, ca);
        // Center the icon and label together so their gap stays fixed at any DPI.
        let icon_w = 16.0;
        let gap = 4.0;
        let left = r.cx() - (icon_w + gap + g.text_width(title, &f.small)) * 0.5;
        let label_x = left + icon_w + gap;
        let color = (if primary { BLACK } else { T1 }).fade(ca);
        g.icon(glyph, Rect::new(left, r.y, icon_w, r.h), &f.icon14, color);
        g.text(title, Rect::new(label_x, r.y, r.x + r.w - label_x, r.h), &f.small, color, Align::Left);
    }
    let fold=Rect::new(PANEL_X,235.,148.,30.);
    hits.push(Hit{r:fold,act:Act::TodoExpand});
    g.text(&format!("{} 已完成 ({done})",if a.show_done{"▾"}else{"▸"}),fold,&f.small,SECONDARY.fade(ca),Align::Left);
    if a.todo_undo.is_some(){
        let undo=Rect::new(462.,235.,115.,30.);
        hits.push(Hit{r:undo,act:Act::TodoUndo});
        g.text("撤销删除",undo,&f.small,accent.fade(ca),Align::Right);
    }
    if a.todo_items().next().is_none() {
        g.text("暂无待办事项", Rect::new(PANEL_X, 132.0, PANEL_W, 34.0), &f.body, SECONDARY.fade(ca), Align::Center);
    }

    let track=Rect::new(583.,48.,11.,185.);
    if let Some(thumb)=scroll_thumb(track,TODO_ROWS,a.todo_max(),a.todo_row){
        draw_scrollbar(a,ca,hits,Act::TodoScroll,track,thumb);
    }
    for (slot,(i,t)) in a.todo_items().skip(a.todo_row).take(TODO_ROWS).enumerate() {
        let row = Rect::new(PANEL_X, 48.0 + slot as f32 * 37.0, PANEL_W, 34.0);
        let edit=Act::TodoEdit(i);
        hits.push(Hit{r:row,act:edit});
        let cb = Rect::new(row.x + 4.0, row.y, 32.0, row.h);
        let del = Rect::new(row.x + row.w - 34.0, row.y, 30.0, row.h);
        let fb = Rect::new(del.x - 34.0, row.y, 30.0, row.h);
        let toggle = Act::TodoToggle(i);
        let remove = Act::TodoDel(i);
        let focus = Act::TodoFocus(i);
        hits.push(Hit { r: cb, act: toggle });
        hits.push(Hit { r: del, act: remove });
        if !t.done {
            hits.push(Hit { r: fb, act: focus });
        }
        let k = hot_k(a, toggle).max(hot_k(a, remove)).max(hot_k(a, focus)).max(hot_k(a,edit));
        g.fill_rrect(row, 10.0, mix(PANEL_ROW, PANEL_HOVER, k).fade(ca));
        let (glyph, color) = if t.done { ('\u{E73A}', C_BAT) } else { ('\u{E739}', SECONDARY) };
        g.icon(glyph, cb, &f.icon16, color.fade(ca));
        if a.todo_sort_marker(i){g.stroke_rrect(row,10.,accent.fade(ca),1.5);}
        let label=t.schedule.label();
        let badge=if !label.is_empty(){label.as_str()}else if hot(a,edit){"编辑 · 提醒"}else{""};
        let width=if badge.is_empty(){0.}else{g.text_width(badge,&f.tiny)+14.};
        g.text(badge,Rect::new(fb.x-width,row.y,width,row.h),&f.tiny,(if t.schedule.notified {C_PINK}else{accent}).fade(ca),Align::Center);
        g.text(&t.text, Rect::new(row.x + 40.0, row.y, row.w - 115.0-width, row.h),
            &f.body, (if t.done { SECONDARY } else { T1 }).fade(ca), Align::Left);
        if !t.done {
            g.icon('\u{E768}', fb, &f.icon14, (if hot(a, focus) { accent } else { SECONDARY }).fade(ca));
        }
        g.icon('\u{E711}', del, &f.icon14, (if hot(a, remove) { T1 } else { MUTED }).fade(ca));
    }
}

fn agenda_button(a: &App, hits: &mut Vec<Hit>, ca: f32, r: Rect, op: Agenda, label: &str, primary: bool) {
    let act = Act::Agenda(op);
    hits.push(Hit { r, act });
    let c = if primary {
        a.theme_color()
    } else if hot(a, act) {
        PANEL_HOVER
    } else {
        PANEL_FIELD
    };
    a.gfx.fill_rrect(r, 9., c.fade(ca));
    a.gfx.text(label, r, &a.gfx.fonts.small, if primary { BLACK } else { T1 }.fade(ca), Align::Center);
}

fn draw_countdown(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    use Agenda::*;
    let g = &a.gfx;
    let f = &g.fonts;
    let c = &a.clock;
    let y = 276.;
    g.fill_rrect(Rect::new(PANEL_X, y - 6., PANEL_W, 42.), 12., PANEL_SURFACE.fade(ca));
    g.icon(
        if a.alarm.started.is_some() { a.alarm.glyph() } else { '\u{E916}' },
        Rect::new(25., y, 26., 30.),
        &f.icon14,
        accent.fade(ca),
    );
    let title = if a.alarm.started.is_some() {
        if a.alarm.is_todo() { "待办到期" } else { "时间到" }
    } else if c.editing.is_some() {
        "自定义"
    } else if c.active() && c.since.is_none() {
        "已暂停"
    } else {
        "计时器"
    };
    g.text(title, Rect::new(53., y, 58., 30.), &f.small, accent.fade(ca), Align::Left);
    let mut button = |x, w, op, t, p| agenda_button(a, hits, ca, Rect::new(x, y, w, 30.), op, t, p);
    if a.alarm.started.is_some() {
        let locked=a.alarm.lock_seconds();
        let hint=a.alarm.todo_text().unwrap_or_else(|| if locked>0 {format!("至少提示 {} 秒 · {locked} 秒后可停止",a.alarm.min_seconds())}else{"任意操作停止 · 无操作最长 1 分钟".into()});
        g.text(&hint, Rect::new(124., y, 310., 30.), &f.small, SECONDARY.fade(ca), Align::Center);
        if locked==0 {button(510., 62., Stop, "停止", true);}
        else {
            g.fill_rrect(Rect::new(510., y, 62., 30.),7.,PANEL_FIELD.fade(ca));
            g.text(&format!("{locked} 秒"),Rect::new(510.,y,62.,30.),&f.small,MUTED.fade(ca),Align::Center);
        }
    } else if let Some(active) = c.editing {
        for (i, label) in ["时", "分", "秒"].iter().enumerate() {
            let x = 131. + i as f32 * 88.;
            let r = Rect::new(x, y, 53., 30.);
            hits.push(Hit { r, act: Act::Agenda(Field(i)) });
            g.fill_rrect(r, 7., PANEL_FIELD.fade(ca));
            if i == active {
                g.stroke_rrect(r, 7., accent.fade(ca), 1.)
            }
            g.text(&format!("{:02}", c.fields[i]), r, &f.body, T1.fade(ca), Align::Center);
            g.text(label, Rect::new(x + 54., y, 25., 30.), &f.small, SECONDARY.fade(ca), Align::Center);
        }
        agenda_button(a, hits, ca, Rect::new(435., y, 63., 30.), Back, "取消", false);
        agenda_button(a, hits, ca, Rect::new(508., y, 64., 30.), Confirm, "开始", true);
    } else if c.active() {
        g.text(&c.label(), Rect::new(186., y, 214., 30.), &f.body, T1.fade(ca), Align::Center);
        button(397., 60., Pause, if c.since.is_some() { "暂停" } else { "继续" }, true);
        button(463., 60., Reset, "重置", false);
        let r = Rect::new(531., y, 40., 30.);
        hits.push(Hit { r, act: Act::Collapse });
        g.icon('\u{E70E}', r, &f.icon14, accent.fade(ca));
    } else {
        for (i, t) in ["1 分", "3 分", "5 分", "10 分", "15 分", "30 分"].iter().enumerate() {
            button(114. + i as f32 * 63., 58., Start([1, 3, 5, 10, 15, 30][i] * 60), t, false);
        }
        button(492., 80., Custom, "自定义", false);
    }
}

fn draw_todo_editor(a: &App, ca: f32, hits: &mut Vec<Hit>) {
    let accent = a.theme_color();
    use Agenda::*;
    let g = &a.gfx;
    let f = &g.fonts;
    let d = &a.draft;
    g.fill_rrect(
        Rect::new(PANEL_X, 48., PANEL_W, if d.scheduled { 268. } else { 118. }),
        13.,
        PANEL_SURFACE.fade(ca),
    );
    let r = Rect::new(32., 61., 536., 36.);
    hits.push(Hit { r, act: Act::TextEntry });
    g.fill_rrect(r, 8., PANEL_FIELD.fade(ca));
    g.stroke_rrect(r, 8., accent.fade(ca), 1.);
    let content = String::from_utf16_lossy(a.entering.as_deref().unwrap_or_default());
    let input = Rect::new(42., r.y, 512., r.h);
    if content.is_empty() {
        g.text("待办内容", Rect::new(48., r.y, 500., r.h), &f.body, MUTED.fade(ca), Align::Left);
    }
    g.edit_text_at(&content, "", input, &f.body, T1.fade(ca), Some(a.entry_cursor()));
    if d.scheduled {
        let today = crate::cal::now().0.div_euclid(86400);
        let due = d.schedule.due;
        let due_day = if due > 0 { due.div_euclid(86400) } else { i64::MIN };
        let due_min = if due > 0 { due.rem_euclid(86400) / 60 } else { -1 };
        g.text("提醒时间", Rect::new(32., 107., 74., 33.), &f.small, T1.fade(ca), Align::Left);
        agenda_button(a, hits, ca, Rect::new(108., 107., 460., 33.), Date, &d.schedule.datetime(), false);
        g.icon('\u{E787}', Rect::new(530., 107., 32., 33.), &f.icon14, accent.fade(ca));
        g.text("快捷日期", Rect::new(32., 148., 74., 30.), &f.small, T1.fade(ca), Align::Left);
        for (i, n) in QUICK_DAYS.iter().enumerate() {
            let active = due_day == today + *n as i64;
            agenda_button(
                a, hits, ca,
                Rect::new(108. + i as f32 * 66., 148., 60., 30.),
                Day(*n), &format!("{n}天后"), active,
            );
        }
        g.text("固定时间", Rect::new(32., 186., 74., 30.), &f.small, T1.fade(ca), Align::Left);
        for (i, mins) in FIXED_TIMES.iter().enumerate() {
            let label = format!("{:02}:{:02}", mins / 60, mins % 60);
            let active = due_min == *mins as i64;
            agenda_button(
                a, hits, ca,
                Rect::new(108. + i as f32 * 72., 186., 66., 30.),
                Time(*mins), &label, active,
            );
        }
        let custom = due > 0 && !FIXED_TIMES.iter().any(|m| *m as i64 == due_min);
        agenda_button(a, hits, ca, Rect::new(468., 186., 100., 30.), Date, "自定义", custom);
        g.text("重复", Rect::new(32., 224., 74., 32.), &f.small, T1.fade(ca), Align::Left);
        for (i, s) in ["不重复", "每天", "工作日", "每周"].iter().enumerate() {
            agenda_button(
                a,
                hits,
                ca,
                Rect::new(108. + 116. * i as f32, 224., 112., 32.),
                Repeat(i as u8),
                s,
                d.schedule.repeat == i as u8,
            );
        }
    }
    let y = if d.scheduled { 270. } else { 116. };
    agenda_button(
        a,
        hits,
        ca,
        Rect::new(32., y, 92., 30.),
        Toggle,
        if d.scheduled { "移除提醒" } else { "添加提醒" },
        false,
    );
    if let Some(s) = d.error {
        g.text(s, Rect::new(133., y, 270., 30.), &f.small, C_PINK.fade(ca), Align::Left);
    } else if d.scheduled && d.schedule.due > 0 {
        g.text(&d.schedule.label(), Rect::new(133., y, 270., 30.), &f.small, SECONDARY.fade(ca), Align::Left);
    }
    agenda_button(a, hits, ca, Rect::new(429., y, 64., 30.), Cancel, "取消", false);
    agenda_button(a, hits, ca, Rect::new(503., y, 65., 30.), Save, "保存", true);
}

fn draw_calendar(a: &App, ca: f32) {
    let g = &a.gfx;
    let f = &g.fonts;
    let (year, month, day, wday, ..) = sys::local_time();
    let x0 = 318.0;
    let cw = 36.0;
    g.text(
        &format!("{year}年{month}月"),
        Rect::new(x0 - 4.0, 12.0, cw * 7.0 + 8.0, 22.0),
        &f.heading,
        T1.fade(ca),
        Align::Center,
    );
    for (i, d) in crate::cal::WEEKDAY_INITIALS.iter().enumerate() {
        g.text(
            d,
            Rect::new(x0 + i as f32 * cw, 36.0, cw, 18.0),
            &f.small,
            MUTED.fade(ca),
            Align::Center,
        );
    }
    let first = first_weekday(day, wday);
    let dim = days_in_month(year, month);
    let row_h = 132. / (first + dim).div_ceil(7) as f32;
    for d in 1..=dim {
        let slot = first + d - 1;
        let (c, r) = (slot % 7, slot / 7);
        let cell = Rect::new(x0 + c as f32 * cw, 56.0 + r as f32 * row_h, cw, row_h);
        if d == day {
            g.fill_circle(cell.cx(), cell.cy(), 9.5, a.theme_color().fade(ca));
            g.text(
                &d.to_string(),
                cell,
                &f.small,
                Color(0.0, 0.0, 0.0, ca),
                Align::Center,
            );
        } else {
            let col = if c == 0 || c == 6 { SECONDARY } else { T1 };
            g.text(&d.to_string(), cell, &f.small, col.fade(ca), Align::Center);
        }
    }
}

pub(crate) use crate::cal::{days_in_month, first_of_month, first_weekday};

// --------------------------------------------------------------- helpers ----

fn slider(
    a: &App,
    r: Rect,
    frac: f32,
    act: Act,
    fill: Color,
    ca: f32,
    hits: &mut Vec<Hit>,
    enabled: bool,
) {
    let g = &a.gfx;
    let track = Rect::new(r.x, r.cy().round() - 2.0, r.w, 4.0);
    g.fill_rrect(track, 2.0, Color::white(0.22 * ca));
    let fw = (r.w * frac.clamp(0.0, 1.0)).max(0.0);
    // progress shows even when the app does not allow seeking; only the knob and clicks need `enabled`
    if fw > 0.5 {
        g.fill_rrect(Rect::new(r.x, track.y, fw, 4.0), 2.0, fill.fade(ca));
    }
    if enabled {
        hits.push(Hit { r, act });
        let active = hot(a, act) || a.seek_frac.is_some() && act == Act::Seek;
        g.fill_circle(r.x + fw, track.cy(), if active { 6.0 } else { 5.0 }, Color::white(ca));
    }
}

pub use crate::cal::fmt_time;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_and_favorite_preview_slots_follow_the_dragged_item() {
        let order = |from, to| (0..5).map(|slot| preview_slot(slot, Some((from, to)))).collect::<Vec<_>>();
        assert_eq!(order(0, 3), [1, 2, 3, 0, 4]);
        assert_eq!(order(4, 1), [0, 4, 1, 2, 3]);
        assert_eq!(order(2, 2), [0, 1, 2, 3, 4]);
        assert_eq!(preview_slot(3, None), 3);
    }

    #[test]
    fn focus_fraction_is_clamped() {
        assert_eq!(focus_fraction(1500, 1_500_000), 0.0);
        assert!((focus_fraction(1500, 750_000) - 0.5).abs() < 1e-6);
        assert_eq!(focus_fraction(1500, 0), 1.0);
        assert_eq!(focus_fraction(1500, -5), 1.0);
        assert_eq!(focus_fraction(0, 0), 1.0);
    }

    #[test]
    fn previews_collapse_whitespace_and_truncate() {
        assert_eq!(preview("a \n\t b   c"), "a b c");
        assert_eq!(preview(&"x".repeat(500)).chars().count(), 160);
    }
}
