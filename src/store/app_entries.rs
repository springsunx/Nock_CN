//! Four-column Windows app records. Quoting preserves pipes and command quotes;
//! backslashes are literal. Malformed records never overwrite the source file.
use super::{apps_path, files, AppEntry};
use std::{fs, io, path::Path, sync::Mutex};

const HEADER: &str = "# 固定应用：名称|目标|参数|图标（必须四列，空列也保留）\n# 含竖线或双引号的字段用双引号包住，字段内部双引号写成两个；反斜杠原样保留。\n# 图标相对路径以 Nock.exe 所在目录为基准；留空使用默认图标。\n# 标签段头：[标签] 或 [标签1|标签2]，作用于下方直到下一个段头的应用行；[] 表示无标签。\n";
const DEFAULT_ROWS: &str = "文件资源管理器|explorer.exe||\n终端|wt.exe||\n记事本|notepad.exe||\n计算器|calc.exe||\n设置|ms-settings:||\n浏览器|https://www.google.com||\n";
static ERROR: Mutex<Option<String>> = Mutex::new(None);

pub fn apps_error() -> Option<String> {
    ERROR.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
fn set_error(error: Option<String>) {
    *ERROR.lock().unwrap_or_else(|e| e.into_inner()) = error;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Start,
    Plain,
    Quoted,
    EndQuote,
}

fn fields(line: &str) -> Result<[String; 4], &'static str> {
    let mut values = std::array::from_fn(|_| String::new());
    let mut column = 0;
    let mut state = State::Start;
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if matches!(ch, '\0' | '\r' | '\n') {
            return Err("字段不能包含换行或空字符");
        }
        if ch == '|' && state != State::Quoted {
            if !quoted {
                values[column] = values[column].trim().to_owned();
            }
            column += 1;
            if column == 4 {
                return Err("必须恰好四列：名称|目标|参数|图标");
            }
            state = State::Start;
            quoted = false;
            continue;
        }
        match state {
            State::Start if ch.is_whitespace() => {}
            State::Start if ch == '"' => {
                state = State::Quoted;
                quoted = true;
            }
            State::Start => {
                state = State::Plain;
                values[column].push(ch);
            }
            State::Plain if ch == '"' => {
                return Err("含双引号的字段需整体加引号，内部双引号写成两个")
            }
            State::Plain => values[column].push(ch),
            State::Quoted if ch == '"' => {
                if chars.peek() == Some(&'"') {
                    values[column].push('"');
                    chars.next();
                } else {
                    state = State::EndQuote;
                }
            }
            State::Quoted => values[column].push(ch),
            State::EndQuote if ch.is_whitespace() => {}
            State::EndQuote => return Err("结束引号后只能是分隔符或行尾"),
        }
    }
    if state == State::Quoted {
        return Err("字段引号未闭合；每条应用必须完整写在一行");
    }
    if column != 3 {
        return Err("必须恰好四列：名称|目标|参数|图标");
    }
    if !quoted {
        values[column] = values[column].trim().to_owned();
    }
    if values[0].trim().is_empty() || values[1].trim().is_empty() {
        return Err("名称和目标不能为空");
    }
    Ok(values)
}
/// A tag name must stay representable in a `[tag|tag]` section header.
pub fn tag_name_error(name: &str) -> Option<&'static str> {
    let name = name.trim();
    if name.is_empty() {
        Some("标签名不能为空")
    } else if name.chars().count() > 12 {
        Some("标签名不能超过 12 个字")
    } else if name.contains(['|', '[', ']', '\r', '\n', '\0']) {
        Some("标签名不能包含 |、[、] 或换行")
    } else {
        None
    }
}

/// Parse a `标签1|标签2` list from the edit dialog or a section header.
pub fn parse_tags(raw: &str) -> Result<Vec<String>, &'static str> {
    let mut tags: Vec<String> = Vec::new();
    for part in raw.split('|') {
        let name = part.trim();
        if name.is_empty() {
            continue;
        }
        if let Some(error) = tag_name_error(name) {
            return Err(error);
        }
        if !tags.iter().any(|tag| tag == name) {
            tags.push(name.to_string());
        }
    }
    Ok(tags)
}

fn normalize_tags(tags: &mut Vec<String>, order: &[String]) {
    let mut normalized: Vec<String> = Vec::new();
    for tag in order {
        if tags.iter().any(|t| t == tag) && !normalized.contains(tag) {
            normalized.push(tag.clone());
        }
    }
    for tag in tags.iter() {
        if !normalized.contains(tag) {
            normalized.push(tag.clone());
        }
    }
    *tags = normalized;
}

/// Group apps by exact tag set, keeping the first appearance order of each set
/// and the relative order of apps inside a set.
fn canonical_entries(entries: Vec<AppEntry>, order: &[String]) -> Vec<AppEntry> {
    let mut normalized = entries;
    for entry in &mut normalized {
        normalize_tags(&mut entry.tags, order);
    }
    let mut blocks: Vec<(Vec<String>, Vec<AppEntry>)> = Vec::new();
    for entry in normalized {
        if let Some((_, block)) = blocks.iter_mut().find(|(key, _)| *key == entry.tags) {
            block.push(entry);
        } else {
            blocks.push((entry.tags.clone(), vec![entry]));
        }
    }
    blocks.into_iter().flat_map(|(_, block)| block).collect()
}

/// Reorder app blocks so that scanning the saved tag sections introduces tags
/// in `tags` order (used when the user drags tag tabs to reorder them).
pub fn order_apps_for_tags(apps: &[AppEntry], tags: &[String]) -> Vec<AppEntry> {
    let mut entries = apps.to_vec();
    for entry in &mut entries {
        normalize_tags(&mut entry.tags, tags);
    }
    let mut blocks: Vec<(Vec<String>, Vec<AppEntry>)> = Vec::new();
    for entry in entries {
        if let Some((_, block)) = blocks.iter_mut().find(|(key, _)| *key == entry.tags) {
            block.push(entry);
        } else {
            blocks.push((entry.tags.clone(), vec![entry]));
        }
    }
    let index = |tag: &str| tags.iter().position(|t| t == tag).unwrap_or(usize::MAX);
    let mut keyed: Vec<(Vec<usize>, Vec<AppEntry>)> = blocks
        .into_iter()
        .map(|(key, block)| (key.iter().map(|tag| index(tag)).collect(), block))
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.into_iter().flat_map(|(_, block)| block).collect()
}

fn parse(text: &str) -> (Vec<AppEntry>, Vec<String>, Option<String>) {
    let mut entries = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut problems = Vec::new();
    for (line, value) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let inner = &trimmed[1..trimmed.len() - 1];
            match parse_tags(inner) {
                Ok(list) => {
                    for tag in &list {
                        if !tags.iter().any(|known| known == tag) {
                            tags.push(tag.clone());
                        }
                    }
                    current = list;
                }
                Err(error) => {
                    problems.push(format!("第 {} 行：{error}", line + 1));
                    current = Vec::new();
                }
            }
            continue;
        }
        match fields(value) {
            Ok([name, target, args, icon]) => entries.push(AppEntry {
                name,
                target,
                args,
                icon,
                tags: current.clone(),
            }),
            Err(error) => problems.push(format!("第 {} 行：{error}", line + 1)),
        }
    }
    let entries = canonical_entries(entries, &tags);
    // Tags without any app are cleaned automatically.
    tags.retain(|tag| entries.iter().any(|entry| entry.tags.iter().any(|t| t == tag)));
    let error = problems.first().map(|first| {
        if problems.len() == 1 {
            format!("apps.txt {first}")
        } else {
            format!("apps.txt {first}（共 {} 行错误）", problems.len())
        }
    });
    (entries, tags, error)
}
fn field(value: &str, first: bool) -> String {
    if value.contains(['|', '"']) || value.trim() != value || first && value.starts_with('#') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}
fn validate_rows(apps: &[AppEntry]) -> io::Result<()> {
    for (line, app) in apps.iter().enumerate() {
        if app.name.trim().is_empty() || app.target.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("第 {} 项应用的名称和目标不能为空", line + 1),
            ));
        }
        let values = [&app.name, &app.target, &app.args, &app.icon];
        if values
            .iter()
            .any(|value| value.contains(['\0', '\r', '\n']))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("第 {} 项应用包含换行或空字符", line + 1),
            ));
        }
    }
    Ok(())
}
fn serialize_with_tags(apps: &[AppEntry], tags: &[String]) -> io::Result<String> {
    validate_rows(apps)?;
    let mut order: Vec<String> = Vec::new();
    for tag in tags {
        if let Some(error) = tag_name_error(tag) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, error));
        }
        let tag = tag.trim().to_string();
        if !order.contains(&tag) {
            order.push(tag);
        }
    }
    for app in apps {
        for tag in &app.tags {
            if let Some(error) = tag_name_error(tag) {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, error));
            }
            let tag = tag.trim().to_string();
            if !order.contains(&tag) {
                order.push(tag);
            }
        }
    }
    let entries = canonical_entries(apps.to_vec(), &order);
    // Group consecutive entries that share a tag set (canonical_entries already
    // placed identical sets together in first-appearance order).
    let mut blocks: Vec<(Vec<String>, Vec<&AppEntry>)> = Vec::new();
    for entry in &entries {
        if let Some((_, block)) = blocks.iter_mut().find(|(key, _)| *key == entry.tags) {
            block.push(entry);
        } else {
            blocks.push((entry.tags.clone(), vec![entry]));
        }
    }
    let used: Vec<&str> = entries.iter().flat_map(|e| e.tags.iter().map(String::as_str)).collect();
    // Tags without any app are not persisted.
    order.retain(|tag| used.iter().any(|u| *u == tag.as_str()));
    let empty: Vec<usize> = Vec::new();
    let mut output = HEADER.to_owned();
    let mut emitted_empty = vec![false; order.len()];
    let mut wrote_section = false;
    let emit_empty_before = |output: &mut String, before: Option<usize>, emitted: &mut Vec<bool>, wrote: &mut bool| {
        for &idx in &empty {
            if emitted[idx] {
                continue;
            }
            let place = match before {
                Some(pos) => blocks[pos].0.iter().any(|tag| {
                    order.iter().position(|t| t == tag).is_some_and(|p| p > idx)
                }),
                None => true,
            };
            if place {
                if *wrote { output.push('\n'); }
                output.push('[');
                output.push_str(&order[idx]);
                output.push_str("]\n");
                *wrote = true;
                emitted[idx] = true;
            }
        }
    };
    for (pos, (key, rows)) in blocks.iter().enumerate() {
        emit_empty_before(&mut output, Some(pos), &mut emitted_empty, &mut wrote_section);
        if wrote_section {
            output.push('\n');
        }
        if key.is_empty() {
            if pos > 0 {
                output.push_str("[]\n");
            }
        } else {
            output.push('[');
            output.push_str(&key.join("|"));
            output.push_str("]\n");
        }
        for app in rows {
            let values = [&app.name, &app.target, &app.args, &app.icon];
            for (column, value) in values.into_iter().enumerate() {
                if column > 0 {
                    output.push('|');
                }
                output.push_str(&field(value, column == 0));
            }
            output.push('\n');
        }
        wrote_section = true;
    }
    emit_empty_before(&mut output, None, &mut emitted_empty, &mut wrote_section);
    for &idx in &empty {
        if emitted_empty[idx] {
            continue;
        }
        if wrote_section {
            output.push('\n');
        }
        output.push('[');
        output.push_str(&order[idx]);
        output.push_str("]\n");
        wrote_section = true;
    }
    Ok(output)
}
#[cfg(test)]
fn serialize(apps: &[AppEntry]) -> io::Result<String> {
    let mut tags: Vec<String> = Vec::new();
    for app in apps {
        for tag in &app.tags {
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
    }
    serialize_with_tags(apps, &tags)
}
fn read(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let text = format!("{HEADER}{DEFAULT_ROWS}");
            files::replace(path, text.as_bytes())?;
            Ok(text)
        }
        Err(error) => Err(error),
    }
}
fn save(path: &Path, apps: &[AppEntry], tags: &[String]) -> io::Result<()> {
    let text = serialize_with_tags(apps, tags)?;
    // Parsing errors must be fixed explicitly; adding an app must not silently
    // discard unrecognized lines from an old or manually damaged configuration.
    match fs::read_to_string(path) {
        Ok(existing) => {
            if let Some(error) = parse(&existing).2 {
                set_error(Some(error.clone()));
                return Err(io::Error::new(io::ErrorKind::InvalidData, error));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    files::replace(path, text.as_bytes())?;
    set_error(None);
    Ok(())
}
pub fn save_apps_with_tags(apps: &[AppEntry], tags: &[String]) -> io::Result<()> {
    save(&apps_path(), apps, tags)
}
#[cfg(test)]
pub fn save_apps(apps: &[AppEntry]) -> io::Result<()> {
    let mut tags: Vec<String> = Vec::new();
    for app in apps {
        for tag in &app.tags {
            if !tags.contains(tag) {
                tags.push(tag.clone());
            }
        }
    }
    save(&apps_path(), apps, &tags)
}
pub fn load_apps_with_tags() -> (Vec<AppEntry>, Vec<String>) {
    match read(&apps_path()) {
        Ok(text) => {
            let (entries, tags, error) = parse(&text);
            set_error(error);
            (entries, tags)
        }
        Err(error) => {
            set_error(Some(format!("无法读取 apps.txt：{error}")));
            (Vec::new(), Vec::new())
        }
    }
}
pub fn load_apps() -> Vec<AppEntry> {
    load_apps_with_tags().0
}

#[cfg(test)]
mod tests {
    use super::*;
    fn values(apps: &[AppEntry]) -> Vec<[String; 4]> {
        apps.iter()
            .map(|a| {
                [
                    a.name.clone(),
                    a.target.clone(),
                    a.args.clone(),
                    a.icon.clone(),
                ]
            })
            .collect()
    }
    fn app(name: &str, target: &str, args: &str, icon: &str) -> AppEntry {
        AppEntry {
            name: name.into(),
            target: target.into(),
            args: args.into(),
            icon: icon.into(),
            tags: Vec::new(),
        }
    }
    #[test]
    fn four_columns_keep_icon_paths_separate_from_chrome_arguments() {
        let source=concat!(
            "# 名称|目标|参数|图标\r\n",
            "Navidrome|C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe|https://music.yearnx.cn/|CustomIcon.icl,0\r\n",
            "AudioBook|C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe|https://audiobook.yearnx.cn/|D:\\我的图标,收藏\\CustomIcon.icl,2\r\n",
            "记事本|notepad.exe||Icons\\记事本.ico\r\n",
            "共享图标|app.exe||\\\\NAS\\Icons\\music.png\r\n",
            "默认图标|calc.exe||\r\n");
        let (entries, _tags, error) = parse(source);
        assert!(error.is_none());
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].args, "https://music.yearnx.cn/");
        assert_eq!(entries[0].icon, "CustomIcon.icl,0");
        assert_eq!(entries[1].icon, r"D:\我的图标,收藏\CustomIcon.icl,2");
        assert_eq!(entries[3].icon, r"\\NAS\Icons\music.png");
        assert!(entries[4].args.is_empty() && entries[4].icon.is_empty());
        let encoded = serialize(&entries).unwrap();
        assert!(!encoded.contains("# icon="));
        assert_eq!(values(&parse(&encoded).0), values(&entries));
    }
    #[test]
    fn quoted_fields_round_trip_pipes_quotes_unicode_and_literal_backslashes() {
        let entries = vec![
            app(
                "名称|有引号\"",
                r"C:\Program Files\工具\tool.exe",
                r#"/c "echo A|more""#,
                r"D:\目录, 带空格\图标.png",
            ),
            app(
                "# 应用",
                r"C:\tmp\new.exe",
                r#"--name="中文 空格" --url="https://example.org/#/a|b""#,
                r#""D:\我的图标\库.icl",2"#,
            ),
            app(" 前后空格 ", "target", " 参数两端空格 ", ""),
        ];
        let encoded = serialize(&entries).unwrap();
        assert!(encoded.contains(r#""/c ""echo A|more""""#));
        let (decoded, _tags, error) = parse(&encoded);
        assert!(error.is_none(), "{error:?}");
        assert_eq!(values(&decoded), values(&entries));
        let expected: [String; 4] = [
            "示例".into(),
            "exe".into(),
            "--name=\"中文\"|pipe".into(),
            r"D:\图标\库.icl,2".into(),
        ];
        assert_eq!(
            fields(r#"示例|exe|"--name=""中文""|pipe"|"D:\图标\库.icl,2""#).unwrap(),
            expected
        );
    }
    #[test]
    fn old_rows_and_malformed_quotes_are_rejected_with_line_numbers() {
        for row in [
            "名称|程序",
            "名称|程序|参数",
            "名称|程序|参数|图标|多余",
            "|程序||",
            "名称|||",
            "名称|程序|\"未闭合|图标",
            "名称|程序|abc\"def|图标",
            "名称|程序|\"结束\"多余|图标",
            "名称|程序|a\0b|图标",
        ] {
            let (entries, _tags, error) = parse(&format!(
                "# comment\n{row}\n有效|app.exe||Icons\\valid.png\n"
            ));
            assert_eq!(entries.len(), 1, "{row}");
            assert!(error.unwrap().contains("第 2 行"), "{row}");
            assert_eq!(entries[0].name, "有效");
        }
        let (entries, _tags, error) = parse("\u{feff}# icon=ignored.icl,9\r\n\r\n名字|target||\r\n");
        assert!(error.is_none());
        assert!(entries[0].icon.is_empty());
        let (defaults, _tags, error) = parse(&format!("{HEADER}{DEFAULT_ROWS}"));
        assert!(error.is_none());
        assert_eq!(defaults.len(), 6);
    }
    #[test]
    fn tag_sections_merge_multi_tags_and_preserve_empty_tags() {
        let source = concat!(
            "[办公]\nWord|winword.exe||\n",
            "[AI]\nChatGPT|chatgpt.exe||\n",
            "[办公]\nExcel|excel.exe||\n",
            "[AI|办公]\n记事本|notepad.exe||\n",
            "[工具]\n",
            "[]\n无标签|app.exe||\n",
        );
        let (entries, tags, error) = parse(source);
        assert!(error.is_none(), "{error:?}");
        assert_eq!(tags, vec!["办公", "AI"]);
        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["Word", "Excel", "ChatGPT", "记事本", "无标签"]
        );
        assert_eq!(entries[0].tags, vec!["办公"]);
        assert_eq!(entries[1].tags, vec!["办公"]);
        assert_eq!(entries[2].tags, vec!["AI"]);
        assert_eq!(entries[3].tags, vec!["办公", "AI"]);
        assert!(entries[4].tags.is_empty());
        let saved = serialize_with_tags(&entries, &tags).unwrap();
        assert_eq!(
            saved,
            format!(
                "{HEADER}[办公]\nWord|winword.exe||\nExcel|excel.exe||\n\n[AI]\nChatGPT|chatgpt.exe||\n\n[办公|AI]\n记事本|notepad.exe||\n\n[]\n无标签|app.exe||\n"
            )
        );
        let (again, tags_again, error) = parse(&saved);
        assert!(error.is_none());
        assert_eq!(tags_again, tags);
        assert_eq!(values(&again), values(&entries));
        assert_eq!(again[3].tags, vec!["办公", "AI"]);
    }

    #[test]
    fn empty_tags_are_cleaned_and_invalid_tag_names_rejected() {
        let (entries, tags, error) = parse("[工具]\n[办公]\nWord|winword.exe||\n");
        assert!(error.is_none());
        assert_eq!(tags, vec!["办公"]);
        let saved = serialize_with_tags(&entries, &tags).unwrap();
        assert!(!saved.contains("[工具]"), "{saved}");
        assert!(saved.contains("[办公]\nWord|winword.exe||\n"), "{saved}");
        let saved = serialize_with_tags(&entries, &["工具".into(), "办公".into()]).unwrap();
        assert!(!saved.contains("[工具]"), "{saved}");
        let (_entries, _tags, error) = parse("[坏]名]\nWord|winword.exe||\n");
        assert!(error.unwrap().contains("第 1 行"));
        assert_eq!(parse_tags("办公|AI|办公").unwrap(), vec!["办公", "AI"]);
        assert!(parse_tags("办公|坏]名").is_err());
        assert!(tag_name_error("一二三四五六七八九十十一十二").is_some());
        assert!(tag_name_error("一二三四五六七八九十十一").is_none());
    }

    #[test]
    fn long_rows_are_not_truncated_or_counted_as_one_path() {
        let target = format!(r"C:\{}\app.exe", vec!["中文长目录"; 100].join("\\"));
        let icon = format!(r"D:\{}\图标,收藏.icl,25", vec!["图标目录"; 100].join("\\"));
        let args = format!("--url=\"https://example.org/{}|file\"", "a".repeat(4096));
        let entries = vec![app("长路径", &target, &args, &icon)];
        let text = serialize(&entries).unwrap();
        assert!(text.len() > 4096);
        let (decoded, _tags, error) = parse(&text);
        assert!(error.is_none());
        assert_eq!(values(&decoded), values(&entries));
    }
    #[test]
    fn invalid_config_or_invalid_new_entries_never_overwrite_existing_data() {
        let root = std::env::temp_dir().join(format!(
            "nock-four-columns-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let path = root.join("apps.txt");
        let old = "# icon=CustomIcon.icl,0\n旧应用|app.exe|argument\n";
        fs::write(&path, old).unwrap();
        assert!(save(&path, &[app("新应用", "new.exe", "", "")], &[])
            .unwrap_err()
            .to_string()
            .contains("第 2 行"));
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
        fs::write(&path, "有效|app.exe||\n").unwrap();
        let before = fs::read(&path).unwrap();
        for value in ["a\nb", "a\rb", "a\0b"] {
            assert!(save(&path, &[app("无效", "app.exe", value, "")], &[]).is_err());
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        save(&path, &[app("有效", "app.exe", "", "Icons\\app.ico")], &[]).unwrap();
        assert!(apps_error().is_none());
        assert_eq!(
            parse(&fs::read_to_string(&path).unwrap()).0[0].icon,
            r"Icons\app.ico"
        );
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    #[ignore = "isolated NOCK_TEST_APPDATA; persistence and UTF-8 errors without changing user configuration"]
    fn native_four_column_store_defaults_reload_and_invalid_file_protection() {
        assert_eq!(
            std::env::var_os("APPDATA"),
            std::env::var_os("NOCK_TEST_APPDATA")
        );
        assert!(std::env::var_os("NOCK_TEST_APPDATA").is_some());
        let path = apps_path();
        let defaults = load_apps();
        assert_eq!(defaults.len(), 6);
        assert!(apps_error().is_none());
        let entries = vec![
            app(
                "Navidrome",
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                "https://music.yearnx.cn/",
                r"Icons\CustomIcon.icl,0",
            ),
            app(
                "AudioBook",
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                "https://audiobook.yearnx.cn/",
                r"D:\我的图标\CustomIcon.icl,2",
            ),
        ];
        save_apps(&entries).unwrap();
        assert_eq!(values(&load_apps()), values(&entries));
        let broken = "# header\n旧应用|app.exe|args\n有效|good.exe||\n";
        fs::write(&path, broken).unwrap();
        assert_eq!(load_apps()[0].name, "有效");
        assert!(apps_error().unwrap().contains("第 2 行"));
        assert!(save_apps(&entries).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
        fs::write(&path, [0xff, 0xfe, 0xfd]).unwrap();
        assert!(load_apps().is_empty());
        assert!(apps_error().is_some());
        assert!(save_apps(&entries).is_err());
        assert_eq!(fs::read(&path).unwrap(), [0xff, 0xfe, 0xfd]);
        fs::write(&path, "# 四列\n").unwrap();
        save_apps(&entries).unwrap();
        assert_eq!(values(&load_apps()), values(&entries));
        assert!(apps_error().is_none());
    }
}
