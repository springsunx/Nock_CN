//! Background icon extraction and image decoding. Only owned CPU pixels cross
//! the worker boundary; every graphics/COM object is created and used locally.
use crate::{background::Latest, gfx::*, store::AppEntry, sys};
use std::{cell::RefCell, collections::HashMap, path::Path, sync::Arc, time::SystemTime};
use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::DestroyIcon};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Details {
    pub modified: String,
    pub size: String,
}
impl Details {
    pub fn unavailable() -> Self {
        Self {
            modified: "—".into(),
            size: "—".into(),
        }
    }
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::{
            Foundation::{FILETIME, SYSTEMTIME},
            System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
        };
        let ticks = meta.last_write_time();
        let ft = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut utc = SYSTEMTIME::default();
        let mut local = SYSTEMTIME::default();
        let modified = unsafe {
            if FileTimeToSystemTime(&ft, &mut utc).is_ok()
                && SystemTimeToTzSpecificLocalTime(None, &utc, &mut local).is_ok()
            {
                format!(
                    "{:04}-{:02}-{:02} {:02}:{:02}",
                    local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
                )
            } else {
                "—".into()
            }
        };
        Self {
            modified,
            size: if meta.is_dir() {
                "文件夹".into()
            } else if meta.is_file() {
                file_size(meta.len())
            } else {
                "—".into()
            },
        }
    }
}
fn file_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB", "PB", "EB"] {
        value /= 1024.;
        unit = next;
        if value < 1024. {
            break;
        }
    }
    format!("{value:.1} {unit}")
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub target: String,
    pub custom: String,
    pub inspect: bool,
}
impl Key {
    pub fn app(app: &AppEntry) -> Self {
        Self {
            target: app.target.clone(),
            custom: app.icon.clone(),
            inspect: false,
        }
    }
    pub fn file(path: String) -> Self {
        Self {
            target: path,
            custom: String::new(),
            inspect: true,
        }
    }
    pub fn shell(id: &str) -> Self {
        Self {
            target: format!("shell:AppsFolder\\{id}"),
            custom: String::new(),
            inspect: false,
        }
    }
}
#[derive(Clone)]
pub struct Tile {
    pub key: Key,
    pub image: Option<Arc<Raster>>,
    pub kind: &'static str,
    pub details: Option<Details>,
    pub warning: Option<&'static str>,
}
type Stamp = Option<(u64, Option<SystemTime>)>;
struct Cache {
    gfx: Gfx,
    icons: HashMap<Key, (Stamp, Tile)>,
}
thread_local! { static CACHE: RefCell<Option<Cache>> = const { RefCell::new(None) }; }
pub fn clear_thread_cache() {
    CACHE.with(|slot| {
        slot.borrow_mut().take();
    });
}
pub fn with_gfx<T>(work: impl FnOnce(&Gfx) -> T) -> Option<T> {
    CACHE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Some(Cache {
                gfx: Gfx::new(64, 64, 1.).ok()?,
                icons: HashMap::new(),
            });
        }
        Some(work(&slot.as_ref()?.gfx))
    })
}
pub fn decode_original(bytes: &[u8]) -> Option<Raster> {
    with_gfx(|g| g.original_image_source(bytes).ok()?.pixels().ok()).flatten()
}
pub fn load(keys: Vec<Key>) -> Vec<Tile> {
    CACHE.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Gfx::new(64, 64, 1.).ok().map(|gfx| Cache {
                gfx,
                icons: HashMap::new(),
            });
        }
        let Some(cache) = slot.as_mut() else {
            return Vec::new();
        };
        if cache.icons.len() > 256 {
            cache.icons.clear();
        }
        keys.into_iter()
            .map(|key| {
                let custom = crate::icons::Location::parse(&key.custom);
                let path = custom
                    .as_ref()
                    .map_or(key.target.as_str(), |loc| loc.path.as_str());
                let meta = std::fs::metadata(path).ok();
                let stamp = meta.as_ref().map(|m| (m.len(), m.modified().ok()));
                if let Some((old, tile)) = cache.icons.get(&key) {
                    if old == &stamp
                        && (tile.image.is_some()
                            || meta.is_none()
                            || crate::hotkey::Hotkey::is_target(&key.target))
                    {
                        return tile.clone();
                    }
                }
                let g = &cache.gfx;
                let mut bitmap = (!key.custom.is_empty())
                    .then(|| crate::icons::custom_bitmap(g, &key.custom))
                    .flatten();
                let warning = (!key.custom.is_empty() && bitmap.is_none()).then(|| {
                    crate::icons::Location::validate(&key.custom).err().unwrap_or("无法读取图标内容，已使用默认图标")
                });
                if bitmap.is_none() && !crate::hotkey::Hotkey::is_target(&key.target) {
                    let icon = if key.target.starts_with("shell:AppsFolder") {
                        sys::shell_icon(&key.target)
                    } else if key.inspect && meta.is_some() {
                        sys::file_icon(Path::new(&key.target))
                    } else {
                        sys::resolve_path(&key.target).and_then(|p| sys::file_icon(&p))
                    }
                    .or_else(|| {
                        meta.as_ref()
                            .filter(|meta| meta.is_dir())
                            .and_then(|_| sys::folder_icon())
                    });
                    if let Some(icon) = icon {
                        bitmap = g.bitmap_from_hicon(icon).ok();
                        unsafe {
                            let _ = DestroyIcon(icon);
                        }
                    }
                }
                let image = bitmap.and_then(|bitmap| {
                    g.begin(64, 64).ok()?;
                    g.draw_bitmap(&bitmap, Rect::new(0., 0., 64., 64.), 0., 1.);
                    g.end().ok()?;
                    Some(Arc::new(Raster {
                        width: 64,
                        height: 64,
                        pixels: g.snapshot().2,
                    }))
                });
                let kind = if key.inspect {
                    if meta.is_none() {
                        "失效"
                    } else {
                        crate::shelf::item_type(Path::new(&key.target))
                    }
                } else {
                    ""
                };
                let tile = Tile {
                    key: key.clone(),
                    image,
                    kind,
                    warning,
                    details: key.inspect.then(|| {
                        meta.as_ref()
                            .map(Details::from_metadata)
                            .unwrap_or_else(Details::unavailable)
                    }),
                };
                cache.icons.insert(key, (stamp, tile.clone()));
                tile
            })
            .collect()
    })
}
pub type Worker = Latest<Vec<Key>, Vec<Tile>>;
pub fn worker(hwnd: HWND, message: u32) -> Option<Worker> {
    Latest::new(hwnd, message, load)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires isolated NOCK_TEST_APPDATA and native drawing; temporary folders only"]
    fn folder_icons_preserve_absolute_relative_and_shell_path_forms() {
        let profile = std::env::var_os("NOCK_TEST_APPDATA").unwrap();
        assert_eq!(std::env::var_os("APPDATA"), Some(profile.clone()));
        let folder = std::path::PathBuf::from(profile).join("illustrator");
        std::fs::create_dir_all(&folder).unwrap();
        let cwd = std::env::current_dir().unwrap();
        let paths = [
            folder.to_string_lossy().into_owned(),
            folder.to_string_lossy().replace('\\', "/"),
            folder
                .strip_prefix(&cwd)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            std::fs::canonicalize(&folder)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ];
        let mut worker = worker(HWND::default(), 0).unwrap();
        worker.submit(paths.iter().cloned().map(Key::file).collect());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let tiles = loop {
            if let Some(tiles) = worker.poll() {
                break tiles;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(tiles.len(), paths.len());
        for tile in &tiles {
            println!(
                "{}: kind={}, image={}",
                tile.key.target,
                tile.kind,
                tile.image.is_some()
            );
        }
        for tile in tiles {
            assert_eq!(tile.kind, "文件夹");
            let image = tile
                .image
                .unwrap_or_else(|| panic!("missing folder icon: {}", tile.key.target));
            assert!(image
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] != 0));
        }
    }
    #[test]
    fn file_size_units_keep_zero_small_and_large_files_readable() {
        assert_eq!(file_size(0), "0 B");
        assert_eq!(file_size(1023), "1023 B");
        assert_eq!(file_size(1024), "1.0 KB");
        assert_eq!(file_size(1024 * 1024), "1.0 MB");
        assert_eq!(file_size(5 * 1024 * 1024 * 1024), "5.0 GB");
        assert_eq!(file_size(u64::MAX), "16.0 EB");
    }
}
