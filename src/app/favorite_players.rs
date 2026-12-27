use super::*;

pub const LIMIT: usize = 4;
pub const PAGE_SIZE: usize = 8;

#[derive(Default)]
pub struct Players {
    pub order: Vec<usize>,
    pub picker: Option<Picker>,
}

pub struct Picker {
    pub draft: Vec<usize>,
    pub filter: String,
    pub results: Vec<usize>,
    pub row: usize,
}

impl Picker {
    pub fn visible(&self) -> impl Iterator<Item = usize> + '_ {
        self.results
            .iter()
            .skip(self.row * LIMIT)
            .take(PAGE_SIZE)
            .copied()
    }
}

// Persist only a stable FNV-1a identifier. App paths and arguments (including
// private URLs) stay in apps.txt. A change of name, icon or tag keeps the pin.
fn id(entry: &AppEntry) -> u64 {
    entry
        .target
        .bytes()
        .chain([0])
        .chain(entry.args.bytes())
        .fold(0xcbf29ce484222325, |hash, b| {
            (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
        })
}

impl App {
    pub(super) fn resolve_players(&mut self) {
        self.players.order.clear();
        for &key in &self.cfg.media_favorites {
            if let Some(i) = self.apps.iter().position(|app| id(app) == key) {
                if !self.players.order.contains(&i) {
                    self.players.order.push(i);
                }
            }
        }
    }

    fn save_players(&mut self) {
        self.cfg.media_favorites = self
            .players
            .order
            .iter()
            .map(|&i| id(&self.apps[i]))
            .collect();
        store::save_config(&self.cfg);
    }

    pub(super) fn filter_players(&mut self, query: String) {
        let Some(p) = &mut self.players.picker else {
            return;
        };
        p.filter = query;
        p.row = 0;
        let matches = crate::shelf::name_matcher(&p.filter);
        p.results = self
            .apps
            .iter()
            .enumerate()
            .filter(|(_, e)| matches(&e.name))
            .map(|(i, _)| i)
            .collect();
        self.ensure_player_icons();
    }

    pub(super) fn scroll_player_picker(&mut self, delta: i32) {
        let Some(p) = &mut self.players.picker else {
            return;
        };
        let max = p.results.len().saturating_sub(PAGE_SIZE).div_ceil(LIMIT);
        let row = p
            .row
            .saturating_add_signed(-delta.signum() as isize)
            .min(max);
        if row != p.row {
            p.row = row;
            self.cancel_panel_tip();
            self.hot = None;
            self.ensure_player_icons();
            self.render();
        }
    }

    pub(super) fn dismiss_player_picker(&mut self, restore: bool) {
        if self.players.picker.take().is_none() {
            return;
        }
        self.cancel_panel_tip();
        self.finish_entry(true, false);
        self.release_panel_focus(restore);
        self.hot = None;
    }

    pub(super) fn player_action(&mut self, act: Act) {
        if self.page != Page::Media || self.mstate.show_player() {
            return;
        }
        match act {
            Act::Player(slot) => {
                if let Some(&index) = self.players.order.get(slot) {
                    self.do_act(Act::Launch(index), 0.);
                }
            }
            Act::PlayerManage => {
                self.players.picker = Some(Picker {
                    draft: self.players.order.clone(),
                    filter: String::new(),
                    results: Vec::new(),
                    row: 0,
                });
                self.filter_players(String::new());
                self.focus_panel();
                self.do_act(Act::AppSearch, 0.);
            }
            Act::PlayerClear => self.filter_players(String::new()),
            Act::PlayerPick(i) => {
                let Some(p) = self.players.picker.as_mut() else {
                    return;
                };
                if !p.visible().any(|v| v == i) {
                    return;
                }
                if let Some(at) = p.draft.iter().position(|&v| v == i) {
                    p.draft.remove(at);
                } else if p.draft.len() < LIMIT
                    && !p
                        .draft
                        .iter()
                        .any(|&v| id(&self.apps[v]) == id(&self.apps[i]))
                {
                    p.draft.push(i);
                }
            }
            Act::PlayerDone(save) => {
                if save {
                    let Some(p) = &mut self.players.picker else {
                        return;
                    };
                    self.players.order = std::mem::take(&mut p.draft);
                    self.save_players();
                }
                self.dismiss_player_picker(true);
                self.ensure_player_icons();
            }
            _ => {}
        }
    }

    pub(super) fn cancel_player_drag(&mut self) {
        if matches!(
            self.drag,
            Some(Drag::Reorder {
                source: Act::Player(_),
                ..
            })
        ) {
            self.cancel_pointer_drag();
        }
    }

    pub fn player_preview(&self) -> Option<(usize, usize)> {
        if let (
            Some(Drag::Reorder {
                source: Act::Player(from),
                moved: true,
                ..
            }),
            Some(Act::Player(to)),
        ) = (self.drag, self.hot)
        {
            if from.max(to) < self.players.order.len() {
                return Some((from, to));
            }
        }
        None
    }

    pub(super) fn move_player(&mut self, from: usize, to: usize) {
        if from != to && from.max(to) < self.players.order.len() {
            move_entry(&mut self.players.order, from, to);
            self.save_players();
        }
    }

    pub(super) fn remove_player(&mut self, slot: usize) {
        if slot < self.players.order.len() {
            self.players.order.remove(slot);
            self.save_players();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

    fn entry(name: &str, i: usize) -> AppEntry {
        AppEntry {
            name: name.into(),
            target: "browser.exe".into(),
            args: format!("https://example.test/{i}"),
            icon: std::env::var_os("NOCK_MEDIA_PREVIEW")
                .map(|dir| PathBuf::from(dir).join(format!("{i}.png")))
                .filter(|p| p.is_file())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            tags: vec![],
        }
    }

    #[test]
    fn player_keys_distinguish_web_apps_and_survive_renaming() {
        let mut first = entry("Navidrome", 1);
        let key = id(&first);
        assert_ne!(key, id(&entry("AudioBook", 2)));
        first.name = "音乐".into();
        first.icon = "custom.icl,2".into();
        first.tags.push("音频".into());
        assert_eq!(id(&first), key);
    }

    use crate::app::panel_layout_tests::snapshot;

    #[test]
    #[ignore = "requires a Windows drawing surface and isolated NOCK_TEST_APPDATA"]
    fn media_default_tab_ignores_idle_favorites() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut a = App::new(HWND::default(), 1.).unwrap();
        a.cfg.activate_page = Page::Media.code();
        a.cfg.hidden_tabs = 0;
        a.apps = vec![entry("foobar2000", 0)];
        a.players.order = vec![0];
        a.page = Page::Todo;
        a.mstate = MediaState::default();
        a.on_lbutton_down(60, 12);
        assert!(a.expanded && a.page == Page::Todo, "idle notch click");
        a.set_expanded(false);
        a.mstate.has_session = true;
        a.toggle_panel(false);
        assert!(a.expanded && a.page == Page::Todo, "empty session on tray click");
        a.mstate.title = "Test".into();
        a.apply_activate_page();
        assert!(a.page == Page::Todo, "stopped session retaining metadata");
        a.mstate.playing = true;
        a.apply_activate_page();
        assert!(a.page == Page::Media);
        a.select_page(Page::Todo);
        a.mstate.playing = false;
        a.mstate.paused = true;
        a.apply_activate_page();
        assert!(a.page == Page::Media, "paused track");
        a.select_page(Page::Todo);
        a.cfg.hidden_tabs = 1 << Page::Media as u8;
        a.apply_activate_page();
        assert!(a.page == Page::Todo, "hidden media tab");
        a.cfg.hidden_tabs = 0;
        a.mstate = MediaState::default();
        a.select_page(Page::Media);
        assert!(a.page == Page::Media && a.players.order == [0], "manual access");
    }

    #[test]
    #[ignore = "requires a Windows drawing surface and isolated NOCK_TEST_APPDATA"]
    fn media_player_picker_and_playback_transitions() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile));
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
        let mut a = App::new(HWND::default(), 1.).unwrap();
        a.page = Page::Media;
        a.prev_page = a.page;
        a.expanded = true;
        a.sw = Spring::new(EXP_W);
        a.sh = Spring::new(EXP_H);
        a.cfg.media_favorites.clear();
        a.cfg.hidden_tabs = 0;
        a.cfg.tab_order = PAGES.to_vec();
        a.cfg.top_bar = true;
        a.cfg.lyrics_enabled = true;
        a.snap_tab();
        a.apps = [
            "foobar2000",
            "Navidrome",
            "AudioBook",
            "Spotify",
            "网易云音乐",
            "QQ 音乐",
            "VLC",
            "PotPlayer",
            "测试应用",
        ]
        .into_iter()
        .enumerate()
        .map(|(i, n)| entry(n, i))
        .collect();
        a.resolve_players();
        a.load_app_icons();
        a.render();
        assert!(a.rect_of(Act::PlayerManage).is_some());
        assert!(a.rect_of(Act::Seek).is_none());
        a.do_act(Act::PlayerManage, 0.);
        for c in "wyyy".encode_utf16() {
            a.on_char(c);
        }
        assert_eq!(a.players.picker.as_ref().unwrap().results, vec![4]);
        a.do_act(Act::PlayerPick(4), 0.);
        assert!(a.on_shelf_key(VK_ESCAPE.0));
        assert!(a.players.order.is_empty() && a.players.picker.is_none() && !a.entry_search);
        a.do_act(Act::PlayerManage, 0.);
        a.scroll_player_picker(-120);
        assert!(a.rect_of(Act::PlayerPick(8)).is_some());
        a.scroll_player_picker(120);
        for i in 0..5 {
            a.do_act(Act::PlayerPick(i), 0.);
        }
        assert_eq!(a.players.picker.as_ref().unwrap().draft, vec![0, 1, 2, 3]);
        a.wait_for_icons();
        a.do_act(Act::PlayerDone(true), 0.);
        assert_eq!(store::load_config().media_favorites, a.cfg.media_favorites);
        a.render();
        let from = a.rect_of(Act::Player(0)).unwrap();
        let to = a.rect_of(Act::Player(2)).unwrap();
        a.on_lbutton_down(from.cx() as i32, from.cy() as i32);
        a.on_mouse_move(to.cx() as i32, to.cy() as i32);
        assert_eq!(a.player_preview(), Some((0, 2)));
        assert_eq!(a.players.order, vec![0, 1, 2, 3]);
        a.on_lbutton_up(to.cx() as i32, to.cy() as i32);
        assert_eq!(a.players.order, vec![1, 2, 0, 3]);
        a.move_player(2, 0);
        a.do_act(Act::PlayerManage, 0.);
        a.do_act(Act::PlayerPick(2), 0.);
        let mut media = MediaState::default();
        media.has_session = true;
        media.app = "foobar2000".into();
        media.title = "突然的自我".into();
        media.artist = "孙露".into();
        media.playing = true;
        media.can_prev = true;
        media.can_next = true;
        media.can_seek = true;
        media.dur_ticks = 2_520_000_000;
        media.pos_ticks = 980_000_000;
        a.apply_media_state(media.clone());
        assert!(a.players.picker.is_none() && !a.entry_search);
        assert_eq!(a.players.order, vec![0, 1, 2, 3]);
        let cover = std::env::var_os("NOCK_MEDIA_PREVIEW")
            .and_then(|d| std::fs::read(PathBuf::from(d).join("cover.png")).ok());
        a.art_bytes = cover.map(Arc::new);
        for scale in [1., 1.25, 1.5, 2.] {
            a.rebuild_gfx(scale);
            a.wait_for_icons();
            a.mstate = media.clone();
            a.media_volume = Some((0.65, false));
            if a.art_bytes.is_some() {
                assert!(a.art.is_some());
            }
            a.render();
            snapshot(&a, "playing");
            assert!(a.rect_of(Act::PrevSource).is_none());
            assert!(a.rect_of(Act::NextSource).is_none());
            a.mstate.source_count = 3;
            a.render();
            snapshot(&a, "sources");
            let left = a.rect_of(Act::PrevSource).unwrap();
            let right = a.rect_of(Act::NextSource).unwrap();
            assert!(left.x > 450. && left.x + left.w < right.x);
            assert!(right.x + right.w < EXP_W && right.cy() < a.rect_of(Act::Seek).unwrap().y);
            for page in PAGES {
                let rect = a.rect_of(Act::Tab(page)).unwrap();
                let width = a
                    .gfx
                    .text_width(crate::ui::tab_label(page), &a.gfx.fonts.tab);
                assert!(width <= rect.w, "{page:?} label clipped at {scale}x");
            }
            assert!(a.rect_of(Act::PlayerManage).is_none());
            assert!(a.rect_of(Act::Seek).is_some());
            a.mstate.playing = false;
            a.render();
            assert!(a.rect_of(Act::Player(0)).is_none());
            assert!(a.rect_of(Act::PlayPause).is_some());
            a.mstate.title.clear();
            a.mstate.artist.clear();
            a.render();
            assert!(a.rect_of(Act::NextSource).is_some());
            assert!(a.rect_of(Act::PlayerManage).is_none());
            a.mstate = MediaState::default();
            a.render();
            assert!(a.rect_of(Act::NextSource).is_none());
            snapshot(&a, "idle");
            assert!(a.rect_of(Act::Player(3)).is_some());
            assert!(a.rect_of(Act::MediaVolume).is_none());
            assert!(a.rect_of(Act::LyricsToggle).is_none());
            a.do_act(Act::PlayerManage, 0.);
            a.render();
            snapshot(&a, "picker");
            a.do_act(Act::PlayerDone(false), 0.);
        }
        a.remove_player(1);
        assert_eq!(a.apps.len(), 9);
        a.apps.remove(0);
        a.resolve_players();
        assert_eq!(a.players.order, vec![1, 2]);
    }
}
