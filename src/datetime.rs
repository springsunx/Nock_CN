//! Offline date formatting shared by the notch, top bar and clock tooltip.
use crate::{cal, forms, store::Config};
use windows::Win32::Foundation::HWND;

// Generated from System.Globalization.ChineseLunisolarCalendar (1901–2100).
// Bits 0..12 flag 30-day months, upper bits give the inserted month (1-based, 0 = none).
const YEARS: [u32; 200] = [
    1874, 3749, 54858, 1611, 2715, 46422, 1386, 2905, 30546, 1874, 64293, 2853, 2635, 54443, 685, 1387, 27497,
    3497, 73106, 3730, 3365, 55885, 2646, 694, 46517, 1748, 3753, 32402, 3730, 60710, 1323, 2647, 53942, 2906,
    1748, 36553, 1865, 71315, 2707, 1323, 59995, 2733, 1386, 47957, 2980, 2889, 31379, 2709, 70957, 1334, 2733,
    54698, 1458, 3493, 40266, 3402, 76437, 2711, 1366, 60085, 2773, 1746, 44709, 3749, 1610, 35991, 2715, 71002,
    1386, 2921, 55122, 2898, 2853, 46667, 2635, 79019, 685, 1389, 60265, 3497, 3474, 48421, 3365, 96845, 2646,
    694, 58805, 1749, 3753, 56978, 3730, 3366, 35414, 2647, 79062, 858, 1749, 54985, 1865, 1683, 46379, 1323,
    2651, 30042, 1386, 72533, 2980, 2889, 55955, 2709, 1325, 43693, 2741, 87466, 1490, 3493, 64842, 3402, 3221,
    46382, 1366, 2741, 30130, 1746, 61093, 1829, 1611, 52375, 3243, 1370, 35542, 2921, 104274, 2898, 2853, 64075,
    2635, 1195, 50523, 1453, 2922, 31570, 3474, 72997, 3365, 2645, 54445, 1206, 1461, 36266, 3785, 81554, 3730,
    3366, 59990, 2647, 1238, 42709, 1877, 1865, 36499, 1683, 70955, 1323, 2651, 54618, 1386, 2917, 46922, 2890,
    80533, 2709, 1325, 60077, 2741, 1450, 43941, 3493, 3402, 40085, 3222, 72014, 1366, 2741, 54706, 1746, 3749,
    44618, 1675, 76951, 1195, 1371, 60118, 2922, 1874, 46885, 2885, 2699, 29851, 1195,
];
fn lunar(y: i32, m: u32, d: u32) -> Option<(usize, i64, bool)> {
    let mut days = cal::days_from_civil(y as i64, m as i64, d as i64) - cal::days_from_civil(1901, 2, 19);
    if days < 0 {
        return None;
    }
    for code in YEARS.iter().copied() {
        let leap = (code >> 13) as usize;
        let months = 12 + usize::from(leap != 0);
        let count = (months * 29) as i64 + (code & 8191).count_ones() as i64;
        if days >= count {
            days -= count;
            continue;
        }
        for month in 1..=months {
            let len = 29 + ((code >> (month - 1)) & 1) as i64;
            if days < len {
                return Some((month - usize::from(leap != 0 && month >= leap), days + 1, month == leap));
            }
            days -= len;
        }
    }
    None
}
fn lunar_text(y: i32, m: u32, d: u32) -> String {
    let Some((month, day, leap)) = lunar(y, m, d) else { return String::new() };
    let months = ["正", "二", "三", "四", "五", "六", "七", "八", "九", "十", "冬", "腊"];
    let digit = ["十", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    let pre = match day {
        1..=10 => "初",
        11..=19 => "十",
        20 => "二",
        21..=29 => "廿",
        _ => "三",
    };
    format!("{}{}月{pre}{}", if leap { "闰" } else { "" }, months[month - 1], digit[day as usize % 10])
}
fn festival(y: i32, m: u32, d: u32) -> String {
    let solar = match (m, d) {
        (1, 1) => "元旦",
        (5, 1) => "劳动节",
        (6, 1) => "儿童节",
        (10, 1) => "国庆节",
        _ => "",
    };
    let traditional = match lunar(y, m, d) {
        Some((1, 1, false)) => "春节",
        Some((1, 15, false)) => "元宵节",
        Some((5, 5, false)) => "端午节",
        Some((7, 7, false)) => "七夕",
        Some((8, 15, false)) => "中秋节",
        Some((9, 9, false)) => "重阳节",
        Some((12, _, false)) if lunar(y, m, d + 1) == Some((1, 1, false)) => "除夕",
        _ => "",
    };
    [solar, traditional].into_iter().filter(|v| !v.is_empty()).collect::<Vec<_>>().join("·")
}
fn week(y: i32, m: u32, d: u32, wd: u32) -> i64 {
    let thursday = cal::days_from_civil(y as i64, m as i64, d as i64) + 3 - ((wd + 6) % 7) as i64;
    let mut year = y as i64;
    if thursday < cal::days_from_civil(year, 1, 1) {
        year -= 1;
    }
    if thursday >= cal::days_from_civil(year + 1, 1, 1) {
        year += 1;
    }
    (thursday - cal::days_from_civil(year, 1, 1)) / 7 + 1
}
pub fn format(mut pattern: &str, y: i32, m: u32, d: u32, wd: u32) -> String {
    let mut result = String::new();
    while !pattern.is_empty() {
        let token = ["yyyy", "dddd", "ddd", "yy", "MM", "dd", "M", "d", "农历", "节日", "周数"]
            .into_iter()
            .find(|t| pattern.starts_with(t));
        let Some(token) = token else {
            let ch = pattern.chars().next().unwrap();
            result.push(ch);
            pattern = &pattern[ch.len_utf8()..];
            continue;
        };
        pattern = &pattern[token.len()..];
        let value = match token {
            "yyyy" => format!("{y:04}"),
            "yy" => format!("{:02}", y % 100),
            "MM" => format!("{m:02}"),
            "M" => m.to_string(),
            "d" => d.to_string(),
            "dd" => format!("{d:02}"),
            "ddd" => cal::weekday_text(wd).to_string(),
            "dddd" => format!("星期{}", cal::WEEKDAY_INITIALS[wd as usize]),
            "农历" => lunar_text(y, m, d),
            "节日" => festival(y, m, d),
            "周数" => format!("第{}周", week(y, m, d, wd)),
            _ => String::new(),
        };
        result.push_str(&value);
    }
    result.trim().to_string()
}
pub fn date(cfg: &Config, bar: bool) -> String {
    let (y, m, d, wd, ..) = crate::sys::local_time();
    if bar && !cfg.sync_date {
        return cal::date_text(m, d, wd);
    }
    if cfg.use_date_pattern {
        let result = format(&cfg.date_pattern, y, m, d, wd);
        if !result.is_empty() {
            return result;
        }
    }
    cfg.notch_date_format.format(y, m, d, wd)
}
pub fn time(cfg: &Config, h: u32, m: u32, s: u32) -> String {
    let mut result = cal::clock_text(h, m, cfg.clock_24h);
    if cfg.show_seconds {
        result.push_str(&format!(":{s:02}"));
    }
    result
}
pub(crate) const PRESETS: &[(u16, &str)] =
    &[(0, "12月6日 星期日"), (1, "12月6日 周日"), (2, "12月6日"), (3, "2026-12-06"), (4, "周日 6日")];
const CUSTOM: &str = "自定义";

pub(crate) fn apply_date(app: &mut crate::app::App, choice: &str, pattern: &str, seconds: bool, sync: bool) {
    if let Some(&(id, _)) = PRESETS.iter().find(|(_, name)| *name == choice) {
        app.cfg.notch_date_format = cal::NotchDateFormat::from_id(id);
        app.cfg.use_date_pattern = false;
    } else if choice == CUSTOM {
        app.cfg.use_date_pattern = true;
        app.cfg.date_pattern = pattern.to_string();
    }
    app.cfg.show_seconds = seconds;
    app.cfg.sync_date = sync;
    app.refresh_clock();
}

pub fn settings(hwnd: HWND, app: &mut crate::app::App) {
    if let Some(v) = edit_settings(hwnd, &app.cfg, &app.gfx) {
        apply_date(app, &v[0], &v[1], v[2] == "开启", v[3] == "开启");
    }
}

pub(crate) fn edit_settings(hwnd: HWND, cfg: &Config, gfx: &crate::gfx::Gfx) -> Option<Vec<String>> {
    let selected = if cfg.use_date_pattern {
        CUSTOM
    } else {
        PRESETS.iter().find(|(id, _)| *id == cfg.notch_date_format as u16).map_or(CUSTOM, |(_, s)| *s)
    };
    let choices = PRESETS.iter().map(|(_, label)| label.to_string()).chain([CUSTOM.to_string()]).collect();
    forms::edit(
        hwnd,
        "日期与时间",
        '\u{E787}',
        vec![
            forms::text("日期格式", selected).choices(choices),
            forms::text("自定义格式", &cfg.date_pattern).enabled_for(0, PRESETS.len()),
            forms::toggle("显示秒数", cfg.show_seconds),
            forms::toggle("同步顶部栏", cfg.sync_date),
        ],
        "格式示例  yyyy年M月d日 dddd  或  MM-dd ddd 农历 节日\n周数按 ISO 周计算。秒数同时显示在刘海和顶部栏数字时钟上。",
        |v| {
            if v[0] != CUSTOM {
                return None;
            }
            if v[1].is_empty() || v[1].chars().count() > 48 {
                return Some("日期格式请填写 1 到 48 个字符");
            }
            let example = format(&v[1], 2020, 10, 1, 4);
            let longest = format(&v[1], 2026, 12, 31, 4);
            if [example, longest].iter().any(|s| gfx.text_width(s, &gfx.fonts.small) > 240.) {
                return Some("日期太长，请缩短格式以免遮挡时间");
            }
            None
        },
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calendar_tokens() {
        assert_eq!(format("yyyy-MM-dd dddd 周数", 2021, 1, 1, 5), "2021-01-01 星期五 第53周");
        assert_eq!(format("M月d日 ddd", 2026, 12, 6, 0), "12月6日 周日");
        assert_eq!(format("农历 节日", 2026, 2, 17, 2), "正月初一 春节");
        assert_eq!(format("农历 节日", 2025, 7, 25, 5), "闰六月初一");
        assert_eq!(format("农历 节日", 2020, 10, 1, 4), "八月十五 国庆节·中秋节");
    }
}
