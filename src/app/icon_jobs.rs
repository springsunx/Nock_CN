use super::*;
use crate::icon_work::{self, Key, Worker};
use std::collections::{HashMap, HashSet};
pub(super) const WM_READY: u32 = WM_APP + 49;
#[derive(Default)]
pub(super) struct Jobs {
    warned: HashSet<Key>,
    apps: Option<Worker>,
    shelf: Option<Worker>,
    picker: Option<Worker>,
    shelf_keys: Vec<String>,
    shelf_cache: HashMap<String, ShelfTile>,
    shelf_pixels: HashMap<String, Arc<Raster>>,
}
impl App {
    #[cfg(test)]
    pub(crate) fn wait_for_icons(&mut self) {
        let deadline = Instant::now() + std::time::Duration::from_secs(8);
        loop {
            self.on_icons_ready();
            if ![
                &self.icon_jobs.apps,
                &self.icon_jobs.shelf,
                &self.icon_jobs.picker,
            ]
            .iter()
            .any(|worker| worker.as_ref().is_some_and(Worker::pending))
            {
                break;
            }
            assert!(Instant::now() < deadline, "icons did not complete");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    fn player_icon_keys(&self) -> impl Iterator<Item = Key> + '_ {
        self.players.order.iter().copied()
            .chain(self.players.picker.iter().flat_map(|p| p.visible()))
            .map(|i| Key::app(&self.apps[i]))
    }
    pub(super) fn ensure_player_icons(&mut self) {
        let missing = self.player_icon_keys().any(|key| !self.app_all_icons.contains_key(&key));
        if missing {
            self.submit_app_icons();
        }
    }
    pub(super) fn load_app_icons(&mut self) {
        self.app_all_icons.clear();
        self.submit_app_icons();
    }
    fn submit_app_icons(&mut self) {
        let mut keys: Vec<_> = if self.app_grouped() {
            self.apps.iter().map(Key::app).collect()
        } else {
            let (cols, rows) = self.app_grid_shape();
            self.grid_items()
                .skip(self.app_grid_start())
                .take(cols * rows)
                .map(|(_, a)| Key::app(a))
                .collect()
        };
        // Only the grid prefix is addressed by slot. Media uses the key map.
        self.app_icons = keys.iter().map(|k| self.app_all_icons.get(k).cloned().flatten()).collect();
        if !self.app_grouped() {
            for key in self.player_icon_keys() {
                if !keys.contains(&key) { keys.push(key); }
            }
            self.app_all_icons.retain(|k, _| keys.contains(k));
        }
        if self.icon_jobs.apps.is_none() {
            self.icon_jobs.apps = icon_work::worker(self.hwnd, WM_READY);
        }
        if let Some(worker) = &mut self.icon_jobs.apps {
            worker.submit(keys);
        }
    }
    pub(super) fn load_shelf_icons(&mut self) {
        let keys: Vec<_> = self
            .shelf_visible_items()
            .map(|(_, path)| Key::file(path.to_owned()))
            .collect();
        if self.icon_jobs.shelf_cache.len() > 64 {
            self.icon_jobs
                .shelf_cache
                .retain(|path, _| keys.iter().any(|key| &key.target == path));
            self.icon_jobs
                .shelf_pixels
                .retain(|path, _| self.icon_jobs.shelf_cache.contains_key(path));
        }
        for key in &keys {
            if let Some(tile) = self.icon_jobs.shelf_cache.get_mut(&key.target) {
                if tile.icon.is_none() {
                    tile.icon = self
                        .icon_jobs
                        .shelf_pixels
                        .get(&key.target)
                        .and_then(|pixels| self.gfx.bitmap_from_raster(pixels).ok());
                }
            }
        }
        self.shelf_tiles = keys
            .iter()
            .map(|key| {
                self.icon_jobs
                    .shelf_cache
                    .get(&key.target)
                    .cloned()
                    .unwrap_or(ShelfTile {
                        icon: None,
                        kind: "正在加载",
                    })
            })
            .collect();
        let paths: Vec<_> = keys.iter().map(|key| key.target.clone()).collect();
        if paths == self.icon_jobs.shelf_keys
            && self.icon_jobs.shelf.as_ref().is_some_and(Worker::pending)
        {
            return;
        }
        self.icon_jobs.shelf_keys = paths;
        if self.icon_jobs.shelf.is_none() {
            self.icon_jobs.shelf = icon_work::worker(self.hwnd, WM_READY);
        }
        if let Some(worker) = &mut self.icon_jobs.shelf {
            worker.submit(keys);
        }
    }
    pub(super) fn invalidate_shelf_icon_surfaces(&mut self) {
        for tile in self.icon_jobs.shelf_cache.values_mut() {
            tile.icon = None;
        }
        for tile in &mut self.shelf_tiles {
            tile.icon = None;
        }
    }
    pub fn ensure_picker_icons(&mut self) {
        let keys = self
            .app_view()
            .iter()
            .skip(self.app_scroll)
            .take(PICK_ROWS)
            .map(|(_, id)| Key::shell(id))
            .collect();
        if self.icon_jobs.picker.is_none() {
            self.icon_jobs.picker = icon_work::worker(self.hwnd, WM_READY);
        }
        if let Some(worker) = &mut self.icon_jobs.picker {
            worker.submit(keys);
        }
    }
    pub(crate) fn on_icons_ready(&mut self) {
        let mut changed = false;
        if let Some(tiles) = self.icon_jobs.apps.as_mut().and_then(Worker::poll) {
            let mut warnings = Vec::new();
            for tile in &tiles {
                if let Some(reason) = tile.warning {
                    if self.icon_jobs.warned.insert(tile.key.clone()) {
                        let name = self.apps.iter().find(|app| Key::app(app) == tile.key).map_or("应用", |app| app.name.as_str());
                        warnings.push(format!("{name}：{reason}"));
                    }
                } else { self.icon_jobs.warned.remove(&tile.key); }
            }
            let mut bitmaps: Vec<_> = tiles
                .iter()
                .map(|t| {
                    t.image
                        .as_ref()
                        .and_then(|p| self.gfx.bitmap_from_raster(p).ok())
                })
                .collect();
            for (tile, bmp) in tiles.iter().zip(bitmaps.iter()) {
                self.app_all_icons.insert(tile.key.clone(), bmp.clone());
            }
            bitmaps.truncate(self.app_icons.len());
            self.app_icons = bitmaps;
            if let Some(first) = warnings.first() {
                self.buddy_say(&format!("{} 个自定义图标不可用，已回退默认图标。{first}",warnings.len()),5000);
            }
            changed = true;
        }
        if let Some(tiles) = self.icon_jobs.shelf.as_mut().and_then(Worker::poll) {
            let loaded: Vec<_> = tiles
                .iter()
                .map(|t| {
                    if let Some(pixels) = &t.image {
                        self.icon_jobs
                            .shelf_pixels
                            .insert(t.key.target.clone(), pixels.clone());
                    }
                    let mut tile = ShelfTile {
                        icon: t
                            .image
                            .as_ref()
                            .and_then(|p| self.gfx.bitmap_from_raster(p).ok()),
                        kind: t.kind,
                    };
                    if tile.icon.is_none() {
                        tile.icon = self
                            .icon_jobs
                            .shelf_cache
                            .get(&t.key.target)
                            .and_then(|old| old.icon.clone());
                    }
                    self.icon_jobs
                        .shelf_cache
                        .insert(t.key.target.clone(), tile.clone());
                    tile
                })
                .collect();
            self.shelf_tiles = loaded;
            changed = true;
        }
        if let Some(tiles) = self.icon_jobs.picker.as_mut().and_then(Worker::poll) {
            for t in tiles {
                let id = t
                    .key
                    .target
                    .trim_start_matches("shell:AppsFolder\\")
                    .to_owned();
                self.picker_icons.retain(|(key, _)| key != &id);
                self.picker_icons.push((
                    id,
                    t.image
                        .as_ref()
                        .and_then(|p| self.gfx.bitmap_from_raster(p).ok()),
                ));
            }
            changed = true;
        }
        if changed && self.expanded && (matches!(self.page, Page::Apps | Page::Shelf)
            || self.page == Page::Media && !self.mstate.has_track()) {
            self.render();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::*;
    #[test]
    #[ignore = "requires isolated NOCK_TEST_APPDATA and native drawing; temporary folders only"]
    fn shelf_retains_native_folder_icons_on_refresh_navigation_and_dpi_change() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile.clone()));
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let root = PathBuf::from(profile);
        let folder = root.join("illustrator");
        let other = root.join("other.txt");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&other, "example").unwrap();
        let path = folder.to_string_lossy().into_owned();
        let mut app = App::new(HWND::default(), 1.).unwrap();
        app.shelf = vec![path.clone()];
        app.load_shelf_icons();
        app.wait_for_icons();
        assert_eq!(app.shelf_tiles[0].kind, "文件夹");
        assert!(
            app.shelf_tiles[0].icon.is_some(),
            "must use a native bitmap, not the outline fallback"
        );
        app.load_shelf_icons();
        assert!(
            app.shelf_tiles[0].icon.is_some(),
            "refresh must retain the loaded icon immediately"
        );
        app.load_shelf_icons();
        app.wait_for_icons();
        app.shelf = vec![other.to_string_lossy().into_owned()];
        app.load_shelf_icons();
        app.wait_for_icons();
        app.shelf = vec![path];
        app.load_shelf_icons();
        assert_eq!(app.shelf_tiles[0].kind, "文件夹");
        assert!(
            app.shelf_tiles[0].icon.is_some(),
            "returning to a folder reuses its native icon"
        );
        app.wait_for_icons();
        let previous = app.shelf_tiles[0].icon.clone().unwrap();
        app.rebuild_gfx(1.5);
        assert_eq!(app.shelf_tiles[0].kind, "文件夹");
        assert!(
            app.shelf_tiles[0].icon.is_some(),
            "cached pixels must immediately restore the native icon after DPI rebuilds"
        );
        assert_ne!(
            previous.as_raw(),
            app.shelf_tiles[0].icon.as_ref().unwrap().as_raw()
        );
        app.wait_for_icons();
        assert!(app.shelf_tiles[0].icon.is_some());
        let default = sys::folder_icon().expect("native generic folder icon must be available");
        assert!(app.gfx.bitmap_from_hicon(default).is_ok());
        unsafe {
            let _ = DestroyIcon(default);
        }
        std::fs::remove_dir(&folder).unwrap();
        app.load_shelf_icons();
        app.wait_for_icons();
        assert_eq!(app.shelf_tiles[0].kind, "失效");
        assert!(
            app.shelf_tiles[0].icon.is_some(),
            "unavailable folders retain the last native icon"
        );
        drop(previous);
        drop(app);
        unsafe {
            CoUninitialize();
        }
    }
    #[test]
    #[ignore = "requires isolated NOCK_TEST_APPDATA and native drawing; only temporary icons are used"]
    fn async_icons_keep_latest_rows_and_refresh_modified_custom_files() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile.clone()));
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let png = PathBuf::from(profile).join("custom.png");
        std::fs::copy("assets/icon256.png", &png).unwrap();
        let entry = AppEntry {
            name: "测试".into(),
            target: "hotkey:Ctrl+K".into(),
            args: String::new(),
            icon: png.to_string_lossy().into_owned(),
        tags: Vec::new(), };
        let mut app = App::new(HWND::default(), 1.).unwrap();
        app.apps = vec![entry.clone()];
        app.load_app_icons();
        app.apps[0].icon.clear();
        app.load_app_icons();
        app.wait_for_icons();
        assert_eq!(app.app_icons.len(), 1);
        assert!(app.app_icons[0].is_none());
        app.apps = vec![entry];
        app.load_app_icons();
        app.wait_for_icons();
        assert!(app.app_icons[0].is_some());
        app.gfx.begin(64, 64).unwrap();
        app.gfx.draw_bitmap(
            app.app_icons[0].as_ref().unwrap(),
            Rect::new(0., 0., 64., 64.),
            0.,
            1.,
        );
        app.gfx.end().unwrap();
        let (stride, _, pixels) = app.gfx.snapshot();
        assert!(
            (0..64).any(|y| pixels[y * stride as usize * 4..][..64 * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] > 0)),
            "background icon pixels must actually be visible"
        );
        std::fs::write(&png, b"invalid").unwrap();
        app.load_app_icons();
        app.wait_for_icons();
        assert!(app.app_icons[0].is_none());
        app.shelf = vec![png
            .with_file_name("missing.txt")
            .to_string_lossy()
            .into_owned()];
        app.load_shelf_icons();
        app.wait_for_icons();
        assert_eq!(app.shelf_tiles.len(), 1);
        assert_eq!(app.shelf_tiles[0].kind, "失效");
        drop(app);
        unsafe {
            CoUninitialize();
        }
    }
}
