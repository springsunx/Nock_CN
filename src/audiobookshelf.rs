//! Browser tab and Audiobookshelf controls for Windows media sessions.

use windows::core::{BOOL, Interface};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible,
};

use crate::media::AudiobookControls;

const JUMP_BACK: &[&str] = &["向后跳转 - ", "向後跳轉 - ", "Jump Backward - "];
const JUMP_FORWARD: &[&str] = &["向前跳转 - ", "向前跳轉 - ", "Jump Forward - "];
const PREVIOUS: &[&str] = &[
    "上一章节", "過去的章節", "队列中的上一个项目", "Previous Chapter", "Previous Item in Queue",
];
const NEXT: &[&str] = &[
    "下一章节", "下個章節", "队列中的下一个项目", "Next Chapter", "Next Item in Queue",
];

pub(crate) struct Player {
    previous: Option<IUIAutomationElement>,
    next: Option<IUIAutomationElement>,
}

impl Player {
    pub(crate) fn controls(&self) -> AudiobookControls {
        let enabled = |button: Option<&IUIAutomationElement>| {
            button.is_some_and(|item| unsafe { item.CurrentIsEnabled() }.is_ok_and(|on| on.as_bool()))
        };
        AudiobookControls { previous: enabled(self.previous.as_ref()), next: enabled(self.next.as_ref()) }
    }

    pub(crate) fn change_chapter(&self, forward: bool) -> bool {
        let button = if forward { &self.next } else { &self.previous };
        button.as_ref().is_some_and(|item| unsafe {
            item.CurrentIsEnabled().is_ok_and(|on| on.as_bool())
                && item.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .and_then(|action| action.Invoke()).is_ok()
        })
    }
}

pub(crate) fn browser_exe(source: &str) -> Option<&'static str> {
    let source = source.rsplit(['\\', '/']).next()?.to_ascii_lowercase();
    match source.strip_suffix(".exe").unwrap_or(&source) {
        "chrome" => Some("chrome.exe"),
        "msedge" | "edge" => Some("msedge.exe"),
        "firefox" | "308046b0af4a39cb" => Some("firefox.exe"),
        id if id.starts_with("mozilla.firefox.") => Some("firefox.exe"),
        _ => None,
    }
}

fn browser_windows(browser: &str) -> Vec<HWND> {
    let mut windows = Vec::<HWND>::new();
    unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
        let mut class = [0u16; 32];
        let len = GetClassNameW(hwnd, &mut class) as usize;
        if IsWindowVisible(hwnd).as_bool()
            && matches!(String::from_utf16_lossy(&class[..len]).as_str(), "Chrome_WidgetWin_1" | "MozillaWindowClass")
        {
            (*(data.0 as *mut Vec<HWND>)).push(hwnd);
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut windows as *mut _ as isize));
    }

    windows.retain(|&hwnd| {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        crate::sys::process_matches_source(pid, browser)
    });
    windows
}

fn browser_automation() -> Option<IUIAutomation> {
    let automation: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }.ok()?;
    if let Ok(options) = automation.cast::<IUIAutomation2>() {
        unsafe {
            let _ = options.SetAutoSetFocus(false);
            let _ = options.SetConnectionTimeout(400);
            let _ = options.SetTransactionTimeout(400);
        }
    }
    Some(automation)
}

pub(crate) fn select_media_tab(source: &str, title: &str, current: impl Fn() -> bool) -> Option<HWND> {
    let browser = if source.contains(['/', '\\']) { source } else { browser_exe(source)? };
    let title = title.trim().to_lowercase();
    if title.is_empty() || !current() { return None; }
    let automation = browser_automation()?;
    // Stop at document boundaries so tabs implemented inside websites never qualify.
    let tab = role(&automation, UIA_TabItemControlTypeId)?;
    let document = role(&automation, UIA_DocumentControlTypeId)?;
    unsafe {
        let filter = automation.CreateOrCondition(&tab, &document).ok()?;
        let walker = automation.CreateTreeWalker(&filter).ok()?;
        let mut found = None;
        for hwnd in browser_windows(browser) {
            if !current() { return None; }
            let root = automation.ElementFromHandle(hwnd).ok()?;
            let mut item = walker.GetFirstChildElement(&root);
            loop {
                // A successful null COM pointer marks the end. A provider failure
                // leaves the scan incomplete, so uniqueness cannot be established.
                let element = match item {
                    Ok(element) => element,
                    Err(e) if e.code() == windows::core::Error::empty().code() => break,
                    Err(_) => return None,
                };
                if !current() { return None; }
                if element.CurrentControlType().ok()? == UIA_TabItemControlTypeId
                    && crate::sys::media_title_matches(&element.CurrentName().ok()?.to_string(), &title)
                {
                    if found.is_some() { return None; }
                    found = Some((hwnd, element.clone()));
                }
                item = walker.GetNextSiblingElement(&element);
            }
        }
        let (hwnd, element) = found?;
        let selection = element.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
            UIA_SelectionItemPatternId).ok()?;
        if !crate::sys::media_title_matches(&element.CurrentName().ok()?.to_string(), &title) {
            return None;
        }
        let selected = selection.CurrentIsSelected().ok()?.as_bool();
        if !current() { return None; }
        if !selected {
            selection.Select().ok()?;
        }
        Some(hwnd)
    }
}

pub(crate) fn find_player(source: &str, media_title: &str) -> Option<Player> {
    let browser = browser_exe(source)?;
    if media_title.is_empty() {
        return None;
    }
    let automation = browser_automation()?;
    let document = role(&automation, UIA_DocumentControlTypeId)?;
    let mut found = None;
    for hwnd in browser_windows(browser) {
        let Ok(root) = (unsafe { automation.ElementFromHandle(hwnd) }) else { continue };
        let Ok(documents) = (unsafe { root.FindAll(TreeScope_Descendants, &document) }) else { continue };
        for i in 0..unsafe { documents.Length() }.unwrap_or_default() {
            let Ok(doc) = (unsafe { documents.GetElement(i) }) else { continue };
            if document_url(&doc).is_some_and(|url| is_audiobookshelf_url(&url)) {
                if let Some(player) = find_transport(&automation, &doc, media_title) {
                    if found.replace(player).is_some() {
                        return None; // Two selected players match the same media title.
                    }
                }
            }
        }
    }
    found
}

fn document_url(doc: &IUIAutomationElement) -> Option<String> {
    unsafe {
        doc.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .and_then(|value| value.CurrentValue())
            .or_else(|_| doc.GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                .and_then(|value| value.CurrentValue()))
            .ok()
            .map(|url| url.to_string())
    }
}

fn is_audiobookshelf_url(url: &str) -> bool {
    url.split_once("://")
        .filter(|(scheme, _)| matches!(*scheme, "http" | "https"))
        .and_then(|(_, host_and_path)| host_and_path.split_once('/'))
        .map(|(_, path)| path.split(['/', '?', '#']).next() == Some("audiobookshelf"))
        .unwrap_or(false)
}

fn role(automation: &IUIAutomation, id: UIA_CONTROLTYPE_ID) -> Option<IUIAutomationCondition> {
    unsafe { automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(id.0)) }.ok()
}

fn button(
    automation: &IUIAutomation, scope: &IUIAutomationElement, labels: &[&str], prefix: bool,
) -> Option<IUIAutomationElement> {
    let buttons = role(automation, UIA_ButtonControlTypeId)?;
    let flags = if prefix { PropertyConditionFlags_MatchSubstring } else { PropertyConditionFlags_None };
    labels.iter().find_map(|label| unsafe {
        let name = automation.CreatePropertyConditionEx(UIA_NamePropertyId, &VARIANT::from(*label), flags).ok()?;
        let condition = automation.CreateAndCondition(&buttons, &name).ok()?;
        let item = scope.FindFirst(TreeScope_Descendants, &condition).ok()?;
        (!item.CurrentIsOffscreen().ok()?.as_bool()).then_some(item)
    })
}

fn find_transport(automation: &IUIAutomation, document: &IUIAutomationElement, media_title: &str) -> Option<Player> {
    let mut parent = button(automation, document, JUMP_BACK, true)?;
    let walker = unsafe { automation.ControlViewWalker() }.ok()?;
    let links = role(automation, UIA_HyperlinkControlTypeId)?;
    let mut transport = None;
    // The two jump buttons share a transport row. The displayed book link belongs
    // to the nearby player container, not to the surrounding library page.
    for _ in 0..6 {
        parent = unsafe { walker.GetParentElement(&parent) }.ok()?;
        if unsafe { parent.CurrentControlType() }.ok()? == UIA_DocumentControlTypeId {
            break;
        }
        if transport.is_none() && button(automation, &parent, JUMP_FORWARD, true).is_some() {
            transport = Some(parent.clone());
        }
        let Some(row) = &transport else { continue };
        let names = unsafe { parent.FindAll(TreeScope_Descendants, &links) }.ok()?;
        if (0..unsafe { names.Length() }.ok()?).any(|i| {
            unsafe { names.GetElement(i).and_then(|link| link.CurrentName()) }
                .is_ok_and(|name| matches_book_title(media_title, &name.to_string()))
        }) {
            return Some(Player {
                previous: button(automation, row, PREVIOUS, false),
                next: button(automation, row, NEXT, false),
            });
        }
    }
    None
}

fn matches_book_title(media_title: &str, book: &str) -> bool {
    !book.is_empty() && media_title.strip_prefix(book).is_some_and(|suffix| {
        suffix.is_empty() || suffix.trim_start().starts_with([':', '：', '–', '—', '-'])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_the_audiobookshelf_base_path_and_matching_book() {
        assert!(is_audiobookshelf_url("http://localhost:13378/audiobookshelf/library/1"));
        assert!(!is_audiobookshelf_url("https://example.com/watch?next=/audiobookshelf/"));
        assert!(!is_audiobookshelf_url("https://example.com/audiobookshelf-demo/"));
        assert!(matches_book_title("有声书: 第三章", "有声书"));
        assert!(matches_book_title("The Book", "The Book"));
        assert!(!matches_book_title("The Book Club: Intro", "The Book"));
    }
}
