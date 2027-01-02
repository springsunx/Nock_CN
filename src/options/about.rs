use super::*;
use crate::update::{Action as Link, Phase, VERSION};

const LINKS: [(Link, &str, char); 6] = [
    (Link::Log, "更新日志", '\u{E81C}'),
    (Link::Packages, "历史版本", '\u{E896}'),
    (Link::Project, "GitHub 项目主页", '\u{E774}'),
    (Link::Issues, "问题反馈", '\u{E939}'),
    (Link::Upstream, "上游项目", '\u{E8AB}'),
    (Link::License, "开源许可与致谢", '\u{E946}'),
];
impl Options {
    pub(crate) fn update_save_failed(&mut self) {
        self.status = "笔记未保存，已取消重启";
    }
    pub(super) fn about_height(&self, v: Rect) -> f32 {
        let small = v.w < 352.;
        let rows = if small { 6. } else { 3. };
        let service = if self.about.service.is_some() {
            if small {
                68.
            } else {
                42.
            }
        } else {
            0.
        };
        self.release_height(small) + service + 94. + rows * 34.
    }
    fn release_height(&self, small: bool) -> f32 {
        let notes = self.about.notes.len() as f32;
        let action = matches!(
            self.about.phase,
            Phase::Ready | Phase::Available | Phase::Error
        );
        102. + if small { 40. } else { 0. } + if action && small { 32. } else { 0. } + notes * 22.
    }
    pub(super) fn draw_about(
        &self,
        v: Rect,
        mut y: f32,
        cfg: &store::Config,
        accent: Color,
        hits: &mut Vec<Hit>,
    ) {
        let g = &self.gfx;
        let f = &g.fonts;
        let info = &self.about;
        let small = v.w < 352.;
        let (x, w) = (v.x, v.w);
        let card = self.release_height(small);
        g.fill_rrect(Rect::new(x, y, w, card), 12., GROUP);
        let logo = Rect::new(x + 13., y + 13., 40., 40.);
        g.fill_rrect(logo, 11., accent.fade(0.18));
        g.fill_rrect(Rect::new(logo.x + 6., logo.cy() - 7., 28., 14.), 7., accent);
        g.fill_circle(logo.cx() + 6., logo.cy(), 2.6, BG);
        let width = if small { w - 70. } else { w - 182. };
        g.text(
            "Nock",
            Rect::new(x + 64., y + 8., width, 26.),
            &f.panel_title,
            TEXT,
            Align::Left,
        );
        let mode = if info.installed {
            "安装版"
        } else {
            "便携版"
        };
        let version = if small {
            format!("{VERSION} · {mode}")
        } else {
            format!("简体中文版  {VERSION}  ·  {mode}")
        };
        g.text(
            &version,
            Rect::new(x + 64., y + 33., width, 21.),
            &f.small,
            MUTED,
            Align::Left,
        );
        let (status, button, command) = match info.phase {
            Phase::Idle => ("仅接收中文版正式版本".into(), "检查更新", Some(Link::Check)),
            Phase::Checking => ("正在检查更新…".into(), "检查中", None),
            Phase::Latest => ("已是最新版本".into(), "检查更新", Some(Link::Check)),
            Phase::Available => (
                format!(
                    "发现新版本 {}  ·  {:.2} MB",
                    info.version,
                    info.size as f32 / 1048576.
                ),
                "立即更新",
                Some(Link::Download),
            ),
            Phase::Downloading => ("正在下载并校验更新…".into(), "下载中", None),
            Phase::Ready => (
                format!("{} 已下载并通过校验", info.version),
                "重启并更新",
                Some(Link::Restart),
            ),
            Phase::Ignored => (
                format!("已忽略 {}", info.version),
                "检查更新",
                Some(Link::Check),
            ),
            Phase::Error => (
                if info.version.is_empty() {
                    info.error.into()
                } else {
                    format!("{} · {}", info.version, info.error)
                },
                "重新检查",
                Some(Link::Check),
            ),
        };
        let btn = if small {
            Rect::new(x + 12., y + 61., w - 24., 30.)
        } else {
            Rect::new(x + w - 115., y + 17., 101., 32.)
        };
        if let Some(link) = command {
            g.fill_rrect(
                btn,
                9.,
                if self.hot == Some(Action::Update(link)) {
                    accent.fade(0.32)
                } else {
                    accent.fade(0.16)
                },
            );
            self.draw_hit(Action::Update(link), btn, hits, true, accent, false);
        }
        g.text(
            button,
            btn,
            &f.tab,
            if command.is_some() { accent } else { MUTED },
            Align::Center,
        );
        let line = y + if small { 102. } else { 62. };
        g.line((x + 14., line), (x + w - 14., line), 1., LINE);
        let extra = match info.phase {
            Phase::Error => Some((Link::Manual, "手动下载")),
            Phase::Available | Phase::Ready => Some((Link::Ignore, "忽略此版本")),
            _ => None,
        };
        let avail = if !small && extra.is_some() {
            w - 120.
        } else {
            w - 28.
        };
        let color = if info.phase == Phase::Error {
            Color::rgb(255, 170, 140)
        } else {
            TEXT
        };
        g.text(
            &status,
            Rect::new(x + 14., line, avail, 39.),
            &f.small,
            color,
            Align::Left,
        );
        if let Some((link, label)) = extra {
            let r = Rect::new(x + w - 104., line + if small { 36. } else { 5. }, 94., 29.);
            self.draw_hit(Action::Update(link), r, hits, true, accent, false);
            g.text(label, r, &f.small, accent, Align::Center);
        } else if !small && !info.last.is_empty() {
            g.text(
                &format!("上次检查  {}", info.last),
                Rect::new(x + w - 212., line, 198., 39.),
                &f.tiny,
                MUTED,
                Align::Right,
            );
        }
        y += card;
        for (i, note) in info.notes.iter().enumerate() {
            let top = y - (info.notes.len() - i) as f32 * 22. - 5.;
            g.fill_circle(x + 18., top + 11., 2., accent);
            g.text(
                note,
                Rect::new(x + 29., top, w - 44., 22.),
                &f.small,
                MUTED,
                Align::Left,
            );
        }
        y += 10.;
        if let Some(label) = &info.service {
            let height = if small { 60. } else { 34. };
            g.fill_rrect(Rect::new(x, y, w, height), 9., GROUP);
            g.text(
                label,
                Rect::new(x + 12., y, w - if small { 20. } else { 116. }, 30.),
                &f.small,
                TEXT,
                Align::Left,
            );
            let r = Rect::new(x + w - 99., y + if small { 27. } else { 2. }, 92., 29.);
            self.draw_hit(
                Action::Run(Command::InstallSearch),
                r,
                hits,
                true,
                accent,
                false,
            );
            g.text("更新服务", r, &f.small, accent, Align::Center);
            y += height + 8.;
        }
        g.fill_rrect(Rect::new(x, y, w, 74.), 12., GROUP);
        for (switch, label, hint) in [
            (Switch::AutoUpdateCheck, "自动检查更新", "每天一次"),
            (Switch::AutoDownload, "自动下载新版本", "安装前由你确认"),
        ] {
            let row = Rect::new(x, y, w - 14., 37.);
            g.text(
                label,
                Rect::new(x + 14., y, w - 70., 37.),
                &f.tab,
                TEXT,
                Align::Left,
            );
            if !small {
                g.text(
                    hint,
                    Rect::new(x + w - 203., y, 137., 37.),
                    &f.small,
                    MUTED,
                    Align::Right,
                );
            }
            self.draw_switch(
                row,
                Some(Action::Toggle(switch)),
                switch.value(cfg, false),
                accent,
                hits,
            );
            y += 37.;
        }
        y += 10.;
        let columns = if small { 1 } else { 2 };
        let cw = (w + 8.) / columns as f32 - 8.;
        for (i, &(link, label, icon)) in LINKS.iter().enumerate() {
            let r = Rect::new(
                x + (i % columns) as f32 * (cw + 8.),
                y + (i / columns) as f32 * 34.,
                cw,
                30.,
            );
            g.fill_rrect(r, 9., GROUP);
            self.draw_hit(Action::Update(link), r, hits, true, accent, false);
            g.icon(icon, Rect::new(r.x + 9., r.y, 17., r.h), &f.icon14, accent);
            g.text(
                label,
                Rect::new(r.x + 32., r.y, r.w - 56., r.h),
                &f.small,
                TEXT,
                Align::Left,
            );
            g.icon(
                '\u{E8A7}',
                Rect::new(r.x + r.w - 24., r.y, 18., r.h),
                &f.icon14,
                MUTED,
            );
        }
    }
}
