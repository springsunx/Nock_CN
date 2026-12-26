//! Use Windows' existing Chinese conversion tables; no bundled dictionary.
use windows::{
    core::w,
    Win32::{Foundation::LPARAM, Globalization::*},
};
pub(super) fn convert(text: &str, mode: u8) -> String {
    let flags = match mode {
        1 => LCMAP_SIMPLIFIED_CHINESE,
        2 => LCMAP_TRADITIONAL_CHINESE,
        _ => return text.into(),
    };
    if text.is_empty() {
        return String::new();
    }
    let input: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let locale = if mode == 1 { w!("zh-CN") } else { w!("zh-TW") };
        let count = LCMapStringEx(locale, flags, &input, None, None, None, LPARAM(0));
        if count <= 0 || count > 32768 {
            return text.into();
        }
        let mut output = vec![0u16; count as usize];
        let count = LCMapStringEx(
            locale,
            flags,
            &input,
            Some(&mut output),
            None,
            None,
            LPARAM(0),
        );
        if count <= 0 {
            return text.into();
        }
        String::from_utf16_lossy(&output[..count as usize])
    }
}
pub(super) fn preferred<T: AsRef<[super::Line]>>(items: &[T], mode: u8) -> usize {
    if mode == 0 {
        return 0;
    }
    let chinese = |lines: &T| {
        lines.as_ref().iter().any(|line| {
            line.text
                .chars()
                .any(|c| matches!(c, '\u{3400}'..='\u{9fff}'))
        })
    };
    if items.first().is_none_or(|first| !chinese(first)) {
        return 0;
    }
    // Favor an already matching Chinese script, retain service ranking on ties.
    items
        .iter()
        .position(|lines| {
            chinese(lines)
                && lines
                    .as_ref()
                    .iter()
                    .all(|line| convert(&line.text, mode) == line.text)
        })
        .unwrap_or(0)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lyrics_script_conversion_and_simplified_preference_preserve_timestamps() {
        assert_eq!(convert("繁體歌詞，時間調整", 1), "繁体歌词，时间调整");
        assert_eq!(convert("繁体歌词", 2), "繁體歌詞");
        assert_eq!(convert("原文🎵", 0), "原文🎵");
        let items = vec![
            super::super::parse_lrc("[00:01]繁體歌詞"),
            super::super::parse_lrc("[00:02]简体歌词"),
        ];
        assert_eq!(preferred(&items, 1), 1);
        assert_eq!(preferred(&items, 2), 0);
        assert_eq!(items[0][0].at_ms, 1000);
        let english = vec![super::super::parse_lrc("[00:00]English"), items[1].clone()];
        assert_eq!(preferred(&english, 1), 0);
    }
}
