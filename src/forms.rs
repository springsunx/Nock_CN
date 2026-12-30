//! Small native modal forms. Windows EDIT controls handle IME, paste and keyboard navigation.
use windows::{
    core::*,
    Win32::{Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*},
};

mod style;
use windows::Win32::{Graphics::Gdi::InvalidateRect, UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus}};
#[derive(Clone, Copy)]
enum Accessory {
    File,
    Icon,
}
pub struct Field {
    toggle: bool,
    password:bool,
    label: &'static str,
    value: String,
    choices: Vec<String>,
    accessory: Option<Accessory>,
    enabled_for: Option<(usize, usize)>,
    /// Multi-select tag editor: chips + "添加标签..." input with pinyin suggestions.
    tags: bool,
    tag_selected: Vec<String>,
    tag_options: Vec<String>,
}
pub(super) struct TagState {
    pub(super) field: usize,
    pub(super) selected: Vec<String>,
    pub(super) open: bool,
    pub(super) highlight: usize,
}
pub fn text(label: &'static str, value: &str) -> Field {
    Field { toggle: false, password:false, label, value: value.into(), choices: vec![], accessory: None, enabled_for: None, tags: false, tag_selected: vec![], tag_options: vec![] }
}
impl Field {
    pub fn password(mut self)->Self {self.password=true;self}
    pub fn file(mut self) -> Self {
        self.accessory = Some(Accessory::File);
        self
    }
    pub fn icon_file(mut self) -> Self {
        self.accessory = Some(Accessory::Icon);
        self
    }
    pub fn enabled_for(mut self, field: usize, choice: usize) -> Self {
        self.enabled_for = Some((field, choice));
        self
    }
    pub fn choices(mut self, values: Vec<String>) -> Self {
        self.choices = values;
        self
    }
    /// A multi-select tag field with existing options; new names can be typed.
    pub fn tags(label: &'static str, selected: &[String], options: &[String]) -> Self {
        Field {
            toggle: false,
            password:false,
            label,
            value: selected.join("|"),
            choices: vec![],
            accessory: None,
            enabled_for: None,
            tags: true,
            tag_selected: selected.to_vec(),
            tag_options: options.to_vec(),
        }
    }
}
pub fn toggle(label: &'static str, on: bool) -> Field {
    let mut f = text(label, if on { "开启" } else { "关闭" });
    f.toggle = true;
    f
}
impl Field {
    fn editable(&self) -> bool {
        !self.toggle && (self.tags || self.accessory.is_some() || self.choices.is_empty())
    }
}
enum Panel {
    Time(style::Picker),
    Icons(style::Gallery),
    Confirm(Confirmation),
}
enum Confirmation {
    DeleteNote,
    Recycle { files: Vec<std::path::PathBuf>, total: usize },
}
impl Confirmation {
    fn action(&self) -> &'static str {
        match self {
            Self::DeleteNote => "删除",
            Self::Recycle { .. } => "移到回收站",
        }
    }
}
struct Form<'a> {
    title: &'a str,
    icon: char,
    hint: &'a str,
    error: std::cell::Cell<Option<&'static str>>,
    view: Option<style::View>,
    panel: Option<Panel>,
    fields: Vec<Field>,
    tag_states: std::cell::RefCell<Vec<TagState>>,
    validate: &'a dyn Fn(&[String]) -> Option<&'static str>,
    result: Option<Vec<String>>,
}

// Standard DLGTEMPLATE, with child positions assigned in device pixels on initialization.
struct Template(Vec<u16>);
impl Template {
    fn string(&mut self, s: &str) {
        self.0.extend(s.encode_utf16().chain([0]));
    }
    fn item(&mut self, class: u16, id: u16, style: u32, label: &str) {
        if !self.0.len().is_multiple_of(2) {
            self.0.push(0);
        }
        self.0[4] += 1;
        let st = style | WS_VISIBLE.0 | WS_CHILD.0 | WS_TABSTOP.0;
        self.0.extend([st as u16, (st >> 16) as u16, 0, 0, 0, 0, 1, 1, id, 0xffff, class]);
        self.string(label);
        self.0.push(0);
    }
    fn button(&mut self, id: u16, label: &str) {
        self.item(0x80, id, BS_OWNERDRAW as u32, label);
    }
}
pub fn edit(
    owner: HWND,
    title: &str,
    icon: char,
    fields: Vec<Field>,
    hint: &str,
    validate: impl Fn(&[String]) -> Option<&'static str>,
) -> Option<Vec<String>> {
    dialog(owner, title, icon, fields, hint, &validate, None)
}
pub(crate) fn pick_time(owner: HWND, value: &str) -> Option<String> {
    let picker = style::Picker::new(value, crate::cal::now().0);
    dialog(owner, "选择提醒时间", '\u{E787}', vec![], "", &|_| None, Some(Panel::Time(picker)))
        .and_then(|mut v| v.pop())
}

pub(crate) fn confirm_delete_note(owner: HWND, label: &str) -> bool {
    dialog(owner, "删除这篇笔记？", '\u{E74D}', vec![], label, &|_| None,
        Some(Panel::Confirm(Confirmation::DeleteNote))).is_some()
}

pub(crate) fn confirm_recycle(owner: HWND, paths: &[String]) -> bool {
    let title = match paths.len() {
        0 => return false,
        1 => "移到回收站？".to_owned(),
        n => format!("将 {n} 个文件移到回收站？"),
    };
    let files = paths.iter().take(5).map(std::path::PathBuf::from).collect();
    dialog(owner, &title, '\u{E74D}', vec![], "原文件将从当前位置移除，可在回收站还原。", &|_| None,
        Some(Panel::Confirm(Confirmation::Recycle { files, total: paths.len() }))).is_some()
}

fn dialog(
    owner: HWND,
    title: &str,
    icon: char,
    fields: Vec<Field>,
    hint: &str,
    validate: &dyn Fn(&[String]) -> Option<&'static str>,
    panel: Option<Panel>,
) -> Option<Vec<String>> {
    let tag_states = fields
        .iter()
        .enumerate()
        .filter(|(_, f)| f.tags)
        .map(|(i, f)| TagState { field: i, selected: f.tag_selected.clone(), open: false, highlight: 0 })
        .collect();
    let mut form = Form {
        panel, title, icon, hint, error: Default::default(), view: None, fields,
        tag_states: std::cell::RefCell::new(tag_states), validate, result: None,
    };
    let style = WS_POPUP.0 | WS_CLIPCHILDREN.0 | (DS_SETFONT | DS_CENTER) as u32;
    let mut t = Template(vec![style as u16, (style >> 16) as u16, 0, 0, 0, 0, 0, 280, 160, 0, 0]);
    t.string(title);
    t.0.push(10);
    t.string("Microsoft YaHei UI");
    for (i, f) in form.fields.iter().enumerate() {
        let id = 100 + i as u16;
        if f.editable() {
            t.item(0x81, id, (ES_AUTOHSCROLL | if f.password {ES_PASSWORD}else{0}) as u32, "");
        } else {
            t.button(id, &f.value);
        }
        if let Some(accessory) = f.accessory {
            if matches!(accessory, Accessory::Icon) {
                t.button(id + 200, "选择库内图标");
            } else if !f.choices.is_empty() {
                t.button(id + 200, "选择浏览器");
            }
            t.button(
                id + 100,
                match accessory {
                    Accessory::File => "浏览文件",
                    Accessory::Icon => "浏览图标文件",
                },
            );
        }
    }
    if let Some(Panel::Confirm(confirm)) = &form.panel {
        t.button(2, "取消");
        t.button(1, confirm.action());
    } else if form.panel.is_some() {
        if matches!(form.panel, Some(Panel::Icons(_))) {
            t.button(7, "图标列表");
        } else {
            t.button(4, "日期");
            t.button(5, "小时");
            t.button(6, "分钟");
        }
        t.button(1, "确定");
        t.button(2, "取消");
    } else {
        t.button(2, "取消");
        t.button(1, "保存");
    }
    t.button(3, "关闭");
    t.0.push(0);
    let aligned: Vec<u32> = t.0.as_chunks::<2>().0.iter()
        .map(|&[low, high]| u32::from(low) | (u32::from(high) << 16))
        .collect();
    unsafe {
        DialogBoxIndirectParamW(
            Some(GetModuleHandleW(None).ok()?.into()),
            aligned.as_ptr().cast(),
            Some(owner),
            Some(proc),
            LPARAM(&mut form as *mut _ as isize),
        );
    }
    form.result
}

unsafe fn value(h: HWND, id: i32) -> String {
    let mut buf = vec![0u16; 32768];
    let n = GetDlgItemTextW(h, id, &mut buf) as usize;
    String::from_utf16_lossy(&buf[..n]).trim().to_string()
}
unsafe fn sync_fields(h: HWND, form: &Form) {
    for (i, field) in form.fields.iter().enumerate() {
        let Some((source, expected)) = field.enabled_for else { continue };
        if let Ok(input) = GetDlgItem(Some(h), 100 + i as i32) {
            let selected = value(h, 100 + source as i32);
            let enabled = form.fields[source].choices.get(expected) == Some(&selected);
            let _ = EnableWindow(input, enabled);
            let _ = InvalidateRect(Some(input), None, true);
        }
    }
    let _ = InvalidateRect(Some(h), None, false);
}

unsafe fn choose(h: HWND, form: &Form, id: i32) {
    let Some(field) = form.fields.get((id - 100) as usize) else { return };
    let current = value(h, id);
    let chosen = if field.toggle {
        if current == "开启" {
            "关闭"
        } else {
            "开启"
        }
    } else {
        let Ok(ctrl) = GetDlgItem(Some(h), id) else { return };
        let mut r = RECT::default();
        if field.choices.is_empty() || GetWindowRect(ctrl, &mut r).is_err() {
            return;
        }
        let Ok(menu) = CreatePopupMenu() else { return };
        for (i, choice) in field.choices.iter().enumerate() {
            let checked = if choice == &current { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(menu, MF_STRING | checked, i + 1, &HSTRING::from(choice.replace('&', "&&")));
        }
        let action = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, r.left, r.bottom + 5, None, h, None);
        let _ = DestroyMenu(menu);
        let Some(selection) = field.choices.get((action.0 as usize).wrapping_sub(1)) else { return };
        selection
    };
    form.error.set(None);
    let _ = SetDlgItemTextW(h, id, &HSTRING::from(chosen));
    if let Ok(ctrl) = GetDlgItem(Some(h), id) {
        let _ = InvalidateRect(Some(ctrl), None, false);
    }
    sync_fields(h, form);
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(h, GWLP_USERDATA, l.0);
        let p = l.0 as *mut Form;
        if !style::layout(h, p, None) {
            let _ = EndDialog(h, 0);
            return 1;
        }
        let form = &*p;
        for (i, f) in form.fields.iter().enumerate() {
            if f.tags {
                if let Ok(ctrl) = GetDlgItem(Some(h), 100 + i as i32) {
                    let cue: Vec<u16> = "添加标签...".encode_utf16().chain([0]).collect();
                    SendMessageW(ctrl, 0x1501, Some(WPARAM(0)), Some(LPARAM(cue.as_ptr() as isize)));
                }
            } else if f.editable() {
                let _ = SetDlgItemTextW(h, 100 + i as i32, &HSTRING::from(&f.value));
            }
        }
        sync_fields(h, form);
        if matches!(form.panel, Some(Panel::Confirm(_))) {
            SendMessageW(h, DM_SETDEFID, Some(WPARAM(2)), None);
        }
        #[cfg(test)]
        if AUTO_ACCEPT.get() {
            let _ = PostMessageW(Some(h), WM_APP + 1, WPARAM(0), LPARAM(0));
        }
        return 1;
    }
    let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Form;
    if p.is_null() {
        return 0;
    }
    if msg == WM_DPICHANGED && l.0 != 0 {
        style::layout(h, p, Some((w.0 as u16, *(l.0 as *const RECT))));
        return 1;
    }
    let form = &*p;
    #[cfg(test)]
    if msg == WM_APP + 1 && AUTO_ACCEPT.get() {
        if form.title == "添加网址" {
            let _ = SetDlgItemTextW(h, 100, w!("在线监控"));
            let _ = SetDlgItemTextW(h, 101, w!("https://example.com/dashboard"));
        }
        if form.title == "编辑应用" && !value(h, 103).is_empty() {
            if let Ok(btn) = GetDlgItem(Some(h), 303) {
                SendMessageW(btn, BM_CLICK, None, None);
            }
        }
        if let Some(Panel::Icons(_)) = &form.panel {
            if let Ok(grid) = GetDlgItem(Some(h), 7) {
                use windows::Win32::UI::{HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*};
                let scale = GetDpiForWindow(h) as f32 / 96.;
                let packed = LPARAM((((86. * scale) as u32) | (((267. * scale) as u32) << 16)) as isize);
                SendMessageW(grid, WM_KEYDOWN, Some(WPARAM(VK_NEXT.0 as usize)), None);
                SendMessageW(grid, WM_MOUSEWHEEL, Some(WPARAM(120 << 16)), None);
                SendMessageW(grid, WM_LBUTTONDOWN, None, Some(packed));
                if CANCEL_PICKER.get() {
                    SendMessageW(grid, WM_KEYDOWN, Some(WPARAM(VK_RIGHT.0 as usize)), None);
                    let _ = PostMessageW(Some(h), WM_COMMAND, WPARAM(2), LPARAM(0));
                    return 1;
                }
            }
        }
        if matches!(form.panel, Some(Panel::Time(_))) {
            style::test_select(h);
            if CANCEL_PICKER.get() {
                let _ = PostMessageW(Some(h), WM_COMMAND, WPARAM(2), LPARAM(0));
                return 1;
            }
        }
        if !CANCEL_PICKER.get() {
            if let Some(view) = form.view.as_ref() {
                view.capture(h, form.title);
            }
        }
        if form.title == "日期与时间" {
            if let Ok(toggle) = GetDlgItem(Some(h), 102) {
                SendMessageW(toggle, BM_CLICK, None, None);
            }
        }
        if matches!(form.panel, Some(Panel::Confirm(_))) {
            if CANCEL_PICKER.get() {
                let _ = PostMessageW(Some(GetFocus()), WM_KEYDOWN, WPARAM(13), LPARAM(1));
                let _ = PostMessageW(Some(h), WM_COMMAND, WPARAM(1), LPARAM(0));
            } else if let Ok(button) = GetDlgItem(Some(h), 1) {
                SendMessageW(button, BM_CLICK, None, None);
            }
        } else if form.title == "添加网址" || form.title == "取消测试" {
            let key = if form.title == "添加网址" { 13 } else { 27 };
            let input = GetDlgItem(Some(h), 100).unwrap_or(h);
            let _ = PostMessageW(Some(input), WM_KEYDOWN, WPARAM(key), LPARAM(1));
            // Fail deterministically if the modal keyboard shortcut isn't handled.
            let _ = PostMessageW(Some(h), WM_COMMAND, WPARAM(if key == 13 { 2 } else { 1 }), LPARAM(0));
        } else {
            let _ = PostMessageW(Some(h), WM_COMMAND, WPARAM(1), LPARAM(0));
        }
        return 1;
    }
    if msg != WM_COMMAND {
        return style::message(h, form, msg, w, l);
    }
    let id = (w.0 & 0xffff) as i32;
    let code = (w.0 >> 16) as u32;
    if code != 0 {
        if (100..200).contains(&id) {
            let fi = (id - 100) as usize;
            if form.fields.get(fi).is_some_and(|f| f.tags) {
                if let Some(state) = form.tag_states.borrow_mut().iter_mut().find(|s| s.field == fi) {
                    match code {
                        EN_CHANGE | EN_SETFOCUS => {
                            state.open = true;
                            state.highlight = 0;
                        }
                        EN_KILLFOCUS => state.open = false,
                        _ => {}
                    }
                }
                if matches!(code, EN_CHANGE | EN_SETFOCUS | EN_KILLFOCUS) {
                    style::tag_sync(h, fi);
                    let _ = InvalidateRect(Some(h), None, false);
                }
                return 0;
            }
        }
        if code == EN_SETFOCUS {
            for state in form.tag_states.borrow_mut().iter_mut() {
                state.open = false;
            }
            let _ = InvalidateRect(Some(h), None, false);
        }
        if matches!(code, EN_CHANGE | EN_KILLFOCUS)
            && (100..200).contains(&id)
            && matches!(form.fields.get((id - 100) as usize).and_then(|f| f.accessory), Some(Accessory::Icon))
        {
            if let Some(view) = &form.view {
                view.refresh_preview(h, id, code == EN_CHANGE);
            }
        }
        if code == EN_CHANGE {
            form.error.set(None);
        }
        if matches!(code, EN_CHANGE | EN_SETFOCUS | EN_KILLFOCUS) {
            let _ = InvalidateRect(Some(h), None, false);
        }
        return 0;
    }
    let focused_tag = || {
        let focus = GetFocus();
        form.fields.iter().enumerate().find_map(|(i, f)| {
            (f.tags && GetDlgItem(Some(h), 100 + i as i32).ok() == Some(focus)).then_some(i)
        })
    };
    match id {
        1 => {
            // Enter while the tag input is focused adds the tag instead of
            // triggering the default 保存 button. (Clicking 保存 moves focus to
            // the button, so it still saves and commits any pending tag text.)
            if let Some(field) = focused_tag() {
                if style::tag_return(h, form, field) {
                    return 1;
                }
            }
            for (i, f) in form.fields.iter().enumerate() {
                if f.tags {
                    let _ = style::tag_return(h, form, i);
                }
            }
            let values: Vec<_> = match &form.panel {
                Some(Panel::Confirm(_)) => Vec::new(),
                Some(Panel::Time(picker)) => vec![picker.text()],
                Some(Panel::Icons(grid)) => {
                    let Some(selected) = grid.selection() else { return 1 };
                    vec![selected]
                }
                None => (0..form.fields.len()).map(|i| {
                    if form.fields[i].tags {
                        form.tag_states.borrow().iter().find(|s| s.field == i)
                            .map(|s| s.selected.join("|")).unwrap_or_default()
                    } else {
                        value(h, 100 + i as i32)
                    }
                }).collect(),
            };
            if let Some(error) = (form.validate)(&values) {
                #[cfg(test)]
                if AUTO_ACCEPT.get() {
                    let _ = EndDialog(h, 0);
                    return 1;
                }
                form.error.set(Some(error));
                let _ = InvalidateRect(Some(h), None, false);
                return 1;
            }
            (*p).result = Some(values);
            let _ = EndDialog(h, 1);
        }
        2 | 3 => {
            if id == 2 {
                if let Some(field) = focused_tag() {
                    if style::tag_escape(h, form, field) {
                        return 1;
                    }
                }
            }
            let _ = EndDialog(h, 0);
        }
        100..=199 => choose(h, form, id),
        200..=299 => {
            let next = match form.fields.get((id - 200) as usize).and_then(|f| f.accessory) {
                Some(Accessory::File) => crate::shelf::pick_one(h, false),
                Some(Accessory::Icon) => crate::shelf::pick_one(h, true).and_then(|path| {
                    if crate::extras::extension(&path) == "icl" {
                        let old = crate::icons::Location::parse(&value(h, id - 100));
                        let existing = old.filter(|loc| loc.path.eq_ignore_ascii_case(&path));
                        let initial = existing.map_or(path, |loc| loc.stored());
                        pick_library(h, form, &initial)
                    } else {
                        crate::icons::Location::parse(&path).map(|loc| loc.stored())
                    }
                }),
                None => None,
            };
            if let Some(text) = next {
                let _ = SetDlgItemTextW(h, id - 100, &HSTRING::from(text));
            }
        }
        300..=399
            if matches!(form.fields.get((id - 300) as usize).and_then(|f| f.accessory), Some(Accessory::Icon)) =>
        {
            if let Some(text) = pick_library(h, form, &value(h, id - 200)) {
                let _ = SetDlgItemTextW(h, id - 200, &HSTRING::from(text));
            }
        }
        300..=399 => choose(h, form, id - 200),
        _ => return 0,
    }
    1
}
unsafe fn pick_library(h: HWND, form: &Form, input: &str) -> Option<String> {
    let initial = if input.is_empty() { crate::shelf::pick_one(h, true)? } else { input.to_owned() };
    if input.is_empty() && crate::extras::extension(&initial) != "icl" {
        return crate::icons::Location::parse(&initial).map(|loc| loc.stored());
    }
    match style::Gallery::open(&initial) {
        Ok(grid) => dialog(h, "选择库内图标", '\u{ECA5}', vec![], "", &|_| None, Some(Panel::Icons(grid)))
            .and_then(|mut v| v.pop()),
        Err(msg) => {
            form.error.set(Some(msg));
            let _ = InvalidateRect(Some(h), None, false);
            None
        }
    }
}
pub fn warn(owner: HWND, msg: &str) {
    unsafe {
        MessageBoxW(Some(owner), &HSTRING::from(msg), w!("Nock"), MB_ICONWARNING | MB_OK);
    }
}
pub fn menu(owner: HWND, items: &[(usize, &str)]) -> usize {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return 0 };
        for &(id, name) in items {
            let flags = if id == 0 { MF_SEPARATOR } else { MF_STRING };
            let _ = AppendMenuW(menu, flags, id, &HSTRING::from(name));
        }
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let action =
            TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, pt.x, pt.y, None, owner, None);
        let _ = DestroyMenu(menu);
        action.0 as usize
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static AUTO_ACCEPT:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};
    static CANCEL_PICKER:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};
}

#[cfg(test)]
#[test]
#[ignore = "Creates a self-closing Windows dialog"]
fn recycle_requires_explicit_confirmation() {
    use windows::Win32::System::Com::*;
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    AUTO_ACCEPT.set(true);
    let image = r"D:\工作文件\包装设计\导出文件\产品包装设计稿-印刷确认版.jpg";
    let mut paths = vec![image.to_owned()];
    CANCEL_PICKER.set(true);
    assert!(!confirm_recycle(HWND::default(), &paths));
    CANCEL_PICKER.set(false);
    assert!(confirm_recycle(HWND::default(), &paths));
    for i in 1..7 {
        paths.push(format!(r"D:\工作文件\包装设计\初稿\包装标签设计稿-客户确认-第{i}版-导出文件-生产打样-审核记录.png"));
    }
    assert!(confirm_recycle(HWND::default(), &paths));
    AUTO_ACCEPT.set(false);
    unsafe { CoUninitialize() };
}

#[cfg(test)]
#[test]
#[ignore = "Creates a self-closing Windows dialog"]
fn delete_note_requires_explicit_confirmation() {
    use windows::Win32::System::Com::*;
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap() };
    AUTO_ACCEPT.set(true);
    CANCEL_PICKER.set(true);
    assert!(!confirm_delete_note(HWND::default(), "未保存的笔记"));
    CANCEL_PICKER.set(false);
    assert!(confirm_delete_note(HWND::default(), "包装打样记录 · 第二版"));
    AUTO_ACCEPT.set(false);
    unsafe { CoUninitialize() };
}

#[cfg(test)]
#[test]
#[ignore = "Creates a self-closing Windows credential dialog"]
fn lyrics_access_key_native_field_is_masked_and_preserves_value() {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
    unsafe{CoInitializeEx(None,COINIT_APARTMENTTHREADED).ok().unwrap();}
    AUTO_ACCEPT.set(true);
    let masked=std::cell::Cell::new(false);
    let result=edit(HWND::default(),"歌词密钥测试",'\u{E8D6}',vec![
        text("类型","LrcApi").choices(vec!["LRCLIB".into(),"LrcApi".into(),"本地目录".into()]),
        text("名称","测试来源"),text("地址","http://127.0.0.1:28883"),
        text("访问密钥","nock-test-key").password().enabled_for(0,1),
    ],"测试",|_|{
        unsafe{
            let h=GetActiveWindow();
            if let Ok(control)=GetDlgItem(Some(h),103) {
                masked.set(GetWindowLongPtrW(control,GWL_STYLE) as u32 & ES_PASSWORD as u32!=0);
            }
        }
        None
    });
    AUTO_ACCEPT.set(false);unsafe{CoUninitialize();}
    assert!(masked.get());assert_eq!(result.unwrap()[3],"nock-test-key");
}

#[cfg(test)]
#[test]
#[ignore = "Creates a self-closing Windows dialog"]
fn native_fields_round_trip() {
    use windows::Win32::System::Com::*;
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    AUTO_ACCEPT.set(true);
    let v = edit(
        HWND::default(),
        "测试",
        '\u{E71B}',
        vec![
            text("名称", "示例应用"),
            text("浏览器", "系统默认").file().choices(vec!["系统默认".into(), "其他".into()]),
            text("模式", "工作日").choices(vec!["每天".into(), "工作日".into()]),
            text("图标", "C:\\示例文件.png").file(),
        ],
        "测试",
        |_| None,
    );
    let h = HWND::default();
    let web = crate::extras::edit_app(h, None).unwrap();
    assert_eq!(web.name, "在线监控");
    let original = "2030-01-07 09:30";
    assert_eq!(pick_time(h, original).as_deref(), Some("2030-01-08 10:31"));
    CANCEL_PICKER.set(true);
    assert_eq!(pick_time(h, original), None);
    CANCEL_PICKER.set(false);
    let app = crate::store::AppEntry {
        name: "记事本".into(),
        target: r"C:\Windows\notepad.exe".into(),
        args: String::new(),
        icon: String::new(),
    tags: Vec::new(), };
    assert_eq!(crate::extras::edit_app(h, Some(&app)).unwrap().target, app.target);
    {
        let gfx = crate::gfx::Gfx::new(64, 64, 1.).unwrap();
        let cfg = crate::store::Config {
            sync_date: true,
            show_seconds: false,
            use_date_pattern: false,
            ..crate::store::load_config()
        };
        let date = crate::datetime::edit_settings(h, &cfg, &gfx).unwrap();
        assert_eq!(&date[2..], ["开启", "开启"]);
    }
    assert!(edit(h, "取消测试", '\u{E823}', vec![text("名称", "示例")], "", |_| None).is_none());
    AUTO_ACCEPT.set(false);
    unsafe {
        CoUninitialize();
    }
    assert_eq!(v.unwrap(), ["示例应用", "系统默认", "工作日", "C:\\示例文件.png"]);
}

#[cfg(test)]
#[test]
#[ignore = "Uses an isolated profile and a temporary local copy of Windows icon resources"]
fn icon_library_round_trip() {
    use crate::{
        icons::{Library, Location},
        store,
    };
    use windows::Win32::System::Com::*;
    let root = std::path::PathBuf::from(std::env::var_os("NOCK_TEST_APPDATA").unwrap());
    assert_eq!(root.as_os_str(), std::env::var_os("APPDATA").unwrap());
    let themes = root.join("Icons");
    std::fs::create_dir_all(&themes).unwrap();
    let path = themes.join("CustomIcon.icl");
    let sys = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    std::fs::copy(sys.join(r"SystemResources\shell32.dll.mun"), &path).unwrap();
    let exe = std::env::current_exe().unwrap();
    let raw = path.strip_prefix(exe.parent().unwrap()).unwrap_or(&path).to_str().unwrap();
    let lib = Library::open(path.to_str().unwrap()).unwrap();
    assert!(lib.count > 32);
    assert!(Location::validate(&format!("{raw},{}", lib.count)).is_err());
    assert!(Location::validate(raw).is_ok());
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
    }
    AUTO_ACCEPT.set(true);
    let entry = store::AppEntry {
        name: "记事本".into(),
        target: r"C:\Windows\notepad.exe".into(),
        args: String::new(),
        icon: path.to_string_lossy().into_owned(),
    tags: Vec::new(), };
    let result = crate::extras::edit_app(HWND::default(), Some(&entry)).unwrap();
    assert_eq!(result.icon, format!("{raw},25"));
    let mut shortcut = result.clone();
    shortcut.name = "图标测试".into();
    shortcut.target = "hotkey:Ctrl+Alt+K".into();
    store::save_apps(&[result, shortcut]).unwrap();
    let saved = store::load_apps().remove(0);
    assert_eq!(saved.icon, format!("{raw},25"));
    CANCEL_PICKER.set(true);
    let cancelled = crate::extras::edit_app(HWND::default(), Some(&saved)).unwrap();
    assert_eq!(cancelled.icon, saved.icon);
    CANCEL_PICKER.set(false);
    AUTO_ACCEPT.set(false);
    {
        let gfx = crate::gfx::Gfx::new(64, 64, 1.).unwrap();
        assert!(lib.extract(25).unwrap().bitmap(&gfx).is_some());
        let mut app = crate::app::App::new(HWND::default(), 1.).unwrap();
        app.reload_apps();
        app.wait_for_icons();
        assert_eq!(app.apps[0].icon, saved.icon);
        assert!(app.app_icons[0].is_some());
        assert!(app.app_icons[1].is_some());
        // A missing library must fall back to the target or badge, never a wrong library index.
        std::fs::write(&path, b"invalid").unwrap();
        assert!(Location::validate(&saved.icon).is_err());
        app.reload_apps();
        app.wait_for_icons();
        assert!(app.app_icons[1].is_none());
        assert_eq!(app.apps[0].icon, saved.icon);
    }
    unsafe {
        CoUninitialize();
    }
}
