//! Ordered, optional lyric sources. Tabs delimit fields; controls are rejected.
use super::service_url;

pub(crate) const MAX_SOURCES: usize = 32;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Online,
    LrcApi,
    Local,
}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Source {
    pub enabled: bool,
    pub kind: Kind,
    pub name: String,
    pub location: String,
    pub auth: String,
}
impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Source")
            .field("enabled", &self.enabled)
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("location", &self.location)
            .field(
                "auth",
                &if self.auth.is_empty() {
                    ""
                } else {
                    "[redacted]"
                },
            )
            .finish()
    }
}
impl Source {
    pub fn new(kind: Kind, name: &str, location: &str) -> Result<Self, &'static str> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err("请输入来源名称，最多 64 个字，不能包含控制字符");
        }
        if location.chars().any(char::is_control) {
            return Err("地址或目录不能包含控制字符");
        }
        let location = match kind {
            Kind::Online => {
                let url = service_url(location)
                    .ok_or("请输入有效的 HTTP / HTTPS 服务根地址，不包含查询参数")?;
                // The public HTTP root only redirects. Leave private endpoints intact.
                if url.eq_ignore_ascii_case("http://lrclib.net")
                    || url.eq_ignore_ascii_case("http://lrclib.net:80")
                {
                    super::DEFAULT_SERVICE.to_owned()
                } else {
                    url
                }
            }
            Kind::LrcApi => {
                if location.trim().is_empty() {
                    return Err("请输入 LrcApi 服务根地址");
                }
                service_url(location).ok_or("请输入有效的 LrcApi HTTP / HTTPS 服务根地址")?
            }
            Kind::Local => {
                let path = location.trim().trim_matches('"');
                if path.len() > 32700 || !std::path::Path::new(path).is_absolute() {
                    return Err("请输入完整的本地歌词目录路径");
                }
                path.to_owned()
            }
        };
        Ok(Self {
            enabled: true,
            kind,
            name: name.into(),
            location,
            auth: String::new(),
        })
    }
    pub fn with_auth(mut self, auth: &str) -> Result<Self, &'static str> {
        if self.kind != Kind::LrcApi {
            return Ok(self);
        }
        let auth = auth.trim();
        if auth.len() > 2048 || !auth.bytes().all(|b| matches!(b, 0x20..=0x7e)) {
            return Err("访问密钥需为可打印英文字符，不能包含换行或控制字符");
        }
        self.auth = auth.into();
        Ok(self)
    }
    pub fn label(&self) -> &'static str {
        match self.kind {
            Kind::Online => "LRCLIB",
            Kind::LrcApi => "LrcApi",
            Kind::Local => "本地目录",
        }
    }
    pub fn lrclib() -> Self {
        Self {
            enabled: true,
            kind: Kind::Online,
            name: "LRCLIB".into(),
            location: super::DEFAULT_SERVICE.into(),
            auth: String::new(),
        }
    }
}

pub(crate) fn parse_sources(text: &str) -> Vec<Source> {
    let entries: Vec<_> = text
        .lines()
        .filter_map(|l| l.trim().split_once('='))
        .collect();
    if entries.iter().any(|(k, _)| k.trim() == "lyrics_sources") {
        return entries
            .iter()
            .filter(|(k, _)| k.trim() == "lyrics_source")
            .filter_map(|(_, v)| {
                let mut parts = v.split('\t');
                let kind = match parts.next()? {
                    "online" => Kind::Online,
                    "lrcapi" => Kind::LrcApi,
                    "local" => Kind::Local,
                    _ => return None,
                };
                let mut source = Source::new(kind, parts.next()?, parts.next()?)
                    .ok()?
                    .with_auth(parts.next().unwrap_or(""))
                    .ok()?;
                source.enabled = match parts.next() {
                    None | Some("1") => true,
                    Some("0") => false,
                    _ => return None,
                };
                if parts.next().is_some() {
                    return None;
                }
                Some(source)
            })
            .take(MAX_SOURCES)
            .collect();
    }
    // Carry settings from the first preview forward once. An explicit empty new
    // list remains empty; deleting the last source never restores the default.
    let old = |key: &str| {
        entries
            .iter()
            .find(|(k, _)| k.trim() == key)
            .map(|(_, v)| v.trim())
            .unwrap_or("")
    };
    let mut sources = Vec::new();
    if let Ok(local) = Source::new(Kind::Local, "本地歌词", old("lyrics_directory")) {
        sources.push(local);
    }
    sources.push(
        Source::new(Kind::Online, "LRCLIB", old("lyrics_service"))
            .unwrap_or_else(|_| Source::lrclib()),
    );
    sources
}
pub(crate) fn serialize_sources(sources: &[Source]) -> String {
    let mut text = String::from("lyrics_sources=1\n");
    for entry in sources.iter().take(MAX_SOURCES) {
        if let Ok(source) = Source::new(entry.kind, &entry.name, &entry.location)
            .and_then(|s| s.with_auth(&entry.auth))
        {
            text.push_str(&format!(
                "lyrics_source={}\t{}\t{}\t{}\t{}\n",
                match source.kind {
                    Kind::Online => "online",
                    Kind::LrcApi => "lrcapi",
                    Kind::Local => "local",
                },
                source.name,
                source.location,
                source.auth,
                u8::from(entry.enabled)
            ));
        }
    }
    text
}
pub(crate) fn move_source(sources: &mut Vec<Source>, from: usize, to: usize) -> bool {
    if from >= sources.len() || to >= sources.len() || from == to {
        return false;
    }
    let source = sources.remove(from);
    sources.insert(to, source);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lyrics_source_enabled_state_persists_and_old_entries_default_on() {
        let old = parse_sources("lyrics_sources=1\nlyrics_source=online\tOld\thttps://lrclib.net\t\nlyrics_source=lrcapi\tAPI\thttp://127.0.0.1:28883\tkey\n");
        assert_eq!(old.len(), 2);
        assert!(old.iter().all(|s| s.enabled));
        let mut sources = old;
        sources[1].enabled = false;
        assert_eq!(parse_sources(&serialize_sources(&sources)), sources);
        assert!(move_source(&mut sources, 1, 0));
        assert!(!sources[0].enabled);
        assert_eq!(sources[0].auth, "key");
        assert_eq!(parse_sources(&serialize_sources(&sources)), sources);
    }
    #[test]
    fn lyrics_lrcapi_source_auth_roundtrip_and_redaction() {
        let source = Source::new(Kind::LrcApi, "自建歌词", "http://127.0.0.1:28883/proxy/")
            .unwrap()
            .with_auth("nock-test-key")
            .unwrap();
        assert_eq!(source.location, "http://127.0.0.1:28883/proxy");
        assert_eq!(source.label(), "LrcApi");
        let sources = std::slice::from_ref(&source);
        assert_eq!(parse_sources(&serialize_sources(sources)), sources);
        assert!(!format!("{source:?}").contains("nock-test-key"));
        assert!(Source::new(Kind::LrcApi, "test", "").is_err());
        assert!(source.clone().with_auth("key\r\nInjected: bad").is_err());
        assert!(source.clone().with_auth("密钥").is_err());
        assert_eq!(
            parse_sources(
                "lyrics_sources=1\nlyrics_source=lrcapi\t旧字段\thttp://127.0.0.1:28883\n"
            )[0]
            .auth,
            ""
        );
        assert_eq!(Source::lrclib().with_auth("unused").unwrap().auth, "");
    }
    #[test]
    fn lyrics_source_list_roundtrip_order_empty_and_migration() {
        assert_eq!(
            Source::new(Kind::Online, "Public", "http://lrclib.net/")
                .unwrap()
                .location,
            super::super::DEFAULT_SERVICE
        );
        assert_eq!(
            Source::new(Kind::Online, "Proxy", "http://lrclib.net:8080/test")
                .unwrap()
                .location,
            "http://lrclib.net:8080/test"
        );
        assert_eq!(parse_sources(""), vec![Source::lrclib()]);
        assert!(parse_sources("lyrics_sources=1\n").is_empty());
        let mut sources = vec![
            Source::lrclib(),
            Source::new(Kind::Local, "中文目录", r"E:\歌词=目录").unwrap(),
            Source::new(Kind::Online, "代理", "http://127.0.0.1:8080/prefix").unwrap(),
        ];
        assert!(move_source(&mut sources, 2, 0));
        assert_eq!(parse_sources(&serialize_sources(&sources)), sources);
        assert!(!move_source(&mut sources, 4, 0));
        let old =
            parse_sources("lyrics_service=http://127.0.0.1:8888\nlyrics_directory=E:\\Lyrics\n");
        assert_eq!(old.len(), 2);
        assert_eq!(old[0].kind, Kind::Local);
        assert_eq!(old[1].location, "http://127.0.0.1:8888");
        assert!(Source::new(Kind::Online, "bad\tname", super::super::DEFAULT_SERVICE).is_err());
        assert!(Source::new(Kind::Local, "local", "relative").is_err());
    }
}
