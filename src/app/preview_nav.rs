//! Filename initials and preview input routing. Never reads the filesystem.
use super::*;
use pinyin::ToPinyinMulti;

pub(super) const WM_READY: u32 = WM_APP + 56;
pub(super) const LIST_FOCUS: u16 = 0x8100;
pub(super) const RESET: i32 = i32::MIN;
const INITIAL_COMMAND: i32 = 0x100;

pub(super) fn initial_key(vk: u16) -> Option<u8> {
    match vk {
        0x30..=0x39 | 0x41..=0x5a => Some(vk as u8),
        0x60..=0x69 => Some(vk as u8 - 0x60 + b'0'),
        _ => None,
    }
}
pub(super) fn command(key: u8) -> i32 {
    INITIAL_COMMAND + i32::from(key)
}
pub(super) fn command_key(command: i32) -> Option<u8> {
    command
        .checked_sub(INITIAL_COMMAND)
        .and_then(|value| u16::try_from(value).ok())
        .and_then(initial_key)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Route {
    Pass,
    Ignore,
    Key(u16),
}
pub(super) fn route(
    vk: u16,
    image_focus: bool,
    editable: bool,
    ctrl: bool,
    shift: bool,
    alt: bool,
    win: bool,
) -> Route {
    if vk == VK_TAB.0 && editable && !ctrl && !alt && !win {
        return Route::Key(vk);
    }
    if image_focus {
        if let Some(key) = image_ops::Key::code(vk, ctrl, shift, alt, win) {
            return Route::Key(key);
        }
        if !ctrl && !alt && !win && initial_key(vk).is_some() {
            return Route::Ignore;
        }
    } else if !ctrl && !alt && !win {
        if let Some(initial) = initial_key(vk) {
            return Route::Key(u16::from(initial));
        }
    }
    Route::Pass
}
fn bit(key: u8) -> u64 {
    match key.to_ascii_uppercase() {
        b'0'..=b'9' => 1 << (key - b'0'),
        b'A'..=b'Z' => 1 << (key.to_ascii_uppercase() - b'A' + 10),
        _ => 0,
    }
}
fn initials(name: &str) -> u64 {
    let Some(ch) = name.chars().find(|ch| ch.is_alphanumeric()) else {
        return 0;
    };
    let ascii = match ch {
        'Ａ'..='Ｚ' => Some(ch as u32 - 'Ａ' as u32 + u32::from(b'A')),
        'ａ'..='ｚ' => Some(ch as u32 - 'ａ' as u32 + u32::from(b'A')),
        '０'..='９' => Some(ch as u32 - '０' as u32 + u32::from(b'0')),
        ch if ch.is_ascii_alphanumeric() => Some(ch as u32),
        _ => None,
    };
    if let Some(ascii) = ascii {
        return bit(ascii as u8);
    }
    ch.to_pinyin_multi().map_or(0, |readings| {
        readings.into_iter().fold(0, |mask, reading| {
            mask | bit(reading.first_letter().as_bytes()[0])
        })
    })
}

#[derive(Default)]
pub(super) struct Index {
    names: Arc<Vec<String>>,
    masks: Vec<u64>,
}
impl Index {
    pub(super) fn refresh(&mut self, names: Arc<Vec<String>>) {
        if self.names == names {
            return;
        }
        self.masks = names.iter().map(|name| initials(name)).collect();
        self.names = names;
    }
    pub(super) fn next(&self, current: usize, key: u8) -> Option<usize> {
        let len = self.masks.len();
        if len == 0 {
            return None;
        }
        let bit = bit(key);
        (1..=len)
            .map(|step| (current.min(len - 1) + step) % len)
            .find(|i| self.masks[*i] & bit != 0)
    }
}

struct Request {
    names: Arc<Vec<String>>,
    current: usize,
    keys: Vec<u8>,
}
pub(super) struct Reply {
    names: Arc<Vec<String>>,
    pub current: usize,
    pub target: usize,
}
impl Reply {
    pub(super) fn current(&self, names: &[String], current: usize) -> bool {
        self.current == current && self.names.as_slice() == names
    }
}
#[derive(Default)]
pub(super) struct State {
    worker: Option<crate::background::Latest<Request, Reply>>,
    names: Arc<Vec<String>>,
    origin: usize,
    keys: Vec<u8>,
}
impl State {
    #[cfg(test)]
    pub(super) fn pending(&self) -> bool {
        self.worker.as_ref().is_some_and(|worker| worker.pending())
    }
    pub(super) fn cancel(&mut self) {
        if let Some(worker) = &mut self.worker {
            worker.cancel();
        }
        self.keys.clear();
    }
    pub(super) fn submit(&mut self, owner: HWND, names: Vec<String>, current: usize, key: u8) {
        if self.worker.is_none() {
            let mut index = Index::default();
            self.worker =
                crate::background::Latest::new(owner, WM_READY, move |request: Request| {
                    index.refresh(request.names.clone());
                    let mut target = request.current;
                    for key in request.keys {
                        target = index.next(target, key).unwrap_or(target);
                    }
                    Reply {
                        names: request.names,
                        current: request.current,
                        target,
                    }
                });
        }
        let pending = self.worker.as_ref().is_some_and(|worker| worker.pending());
        if !pending || self.names.as_slice() != names || self.origin != current {
            self.keys.clear();
            self.origin = current;
        }
        if self.names.as_slice() != names {
            self.names = Arc::new(names);
        }
        self.keys.push(key);
        if let Some(worker) = &mut self.worker {
            worker.submit(Request {
                names: self.names.clone(),
                current: self.origin,
                keys: self.keys.clone(),
            });
        }
    }
    pub(super) fn poll(&mut self) -> Option<Reply> {
        let result = self.worker.as_mut()?.poll()?;
        self.keys.clear();
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initials_cycle_mixed_names_polyphones_numbers_and_decorations_in_view_order() {
        let names = [
            "背景.png",
            "Beach.png",
            "报告.png",
            "book.jpg",
            "重庆.jpg",
            "2026报告.png",
            " 【合同】.png",
            "Ｒeadme.txt",
            "!!!",
        ];
        let mut index = Index::default();
        index.refresh(Arc::new(names.map(str::to_owned).to_vec()));
        let mut cursor = 0;
        for expected in [1, 2, 3, 0, 1] {
            cursor = index.next(cursor, b'b').unwrap();
            assert_eq!(cursor, expected);
        }
        assert_eq!(index.next(0, b'C'), Some(4));
        assert_eq!(index.next(0, b'Z'), Some(4));
        assert_eq!(index.next(0, b'2'), Some(5));
        assert_eq!(index.next(0, b'H'), Some(6));
        assert_eq!(index.next(0, b'R'), Some(7));
        assert_eq!(index.next(0, b'Q'), None);
        assert_eq!(index.next(7, b'R'), Some(7));
        assert_eq!(initials(" "), 0);
        assert_eq!(initials("Ω背景"), 0);
        index.refresh(Arc::new(vec![
            "报告.png".into(),
            "背景.png".into(),
            "Beach.png".into(),
        ]));
        assert_eq!(index.next(1, b'B'), Some(2));
        index.refresh(Arc::new(vec!["草稿.png".into(), "背景.png".into()]));
        assert_eq!(index.next(0, b'B'), Some(1));
        index.refresh(Arc::new(Vec::new()));
        assert_eq!(index.next(0, b'B'), None);
    }
    #[test]
    fn focus_routes_letters_copy_and_tab_without_stealing_modified_keys() {
        use Route::*;
        for code in *b"LRHVFB2" {
            assert_eq!(
                route(u16::from(code), false, true, false, false, false, false),
                Key(u16::from(code))
            );
            assert_eq!(
                route(u16::from(code), false, true, false, true, false, false),
                Key(u16::from(code))
            );
        }
        assert_eq!(
            route(0x52, true, true, false, false, false, false),
            Key(0x52)
        );
        assert_eq!(route(0x42, true, true, false, false, false, false), Ignore);
        assert_eq!(route(0x43, false, true, true, false, false, false), Pass);
        for focused in [false, true] {
            assert_eq!(route(0x56, focused, true, true, true, false, false), Pass);
        }
        assert_eq!(
            route(0x43, true, true, true, false, false, false),
            Key(image_ops::COPY_KEY)
        );
        assert_eq!(
            route(VK_TAB.0, false, true, false, false, false, false),
            Key(VK_TAB.0)
        );
        assert_eq!(
            route(VK_TAB.0, true, true, false, true, false, false),
            Key(VK_TAB.0)
        );
        assert_eq!(
            route(VK_TAB.0, false, false, false, false, false, false),
            Pass
        );
        assert_eq!(route(0x42, false, true, true, false, false, false), Pass);
        assert_eq!(route(0x42, false, true, false, false, true, false), Pass);
        assert_eq!(route(0x42, false, true, false, false, false, true), Pass);
        for key in b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ" {
            assert_eq!(command_key(command(*key)), Some(*key));
        }
        assert_eq!(command_key(-1), None);
        assert_eq!(command_key(RESET), None);
    }
    #[test]
    fn repeated_keys_are_coalesced_without_losing_cycles_and_stale_contexts_are_rejected() {
        let mut state = State::default();
        let names = vec![
            "背景.png".into(),
            "Beach.png".into(),
            "报告.png".into(),
            "book.png".into(),
        ];
        for _ in 0..3 {
            state.submit(HWND::default(), names.clone(), 0, b'B');
        }
        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        let reply = loop {
            if let Some(reply) = state.poll() {
                break reply;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(reply.target, 3);
        assert!(reply.current(&names, 0));
        assert!(!reply.current(&names, 1));
        assert!(!reply.current(&["别的文件.png".into()], 0));
        state.submit(HWND::default(), names.clone(), 0, b'B');
        state.cancel();
        assert!(!state.pending());
        state.submit(HWND::default(), names, 2, b'B');
        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if let Some(reply) = state.poll() {
                assert_eq!(reply.target, 3);
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}
