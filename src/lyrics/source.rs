use super::probe::{Problem, Report, Request as ProbeRequest};
use super::*;
use crate::background::Cancellation;
use std::{
    fs,
    io::Read,
    path::Path,
    time::{Duration, Instant, SystemTime},
};
use windows::{
    core::*,
    Data::Json::{IJsonValueStatics, JsonObject, JsonValue, JsonValueType},
    Win32::Networking::WinHttp::*,
};

struct Endpoint {
    host: String,
    port: u16,
    secure: bool,
    path: String,
}
fn endpoint(raw: &str) -> Option<Endpoint> {
    if raw.len() > 2048
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
        || raw.contains(['\\', '?', '#', '@'])
    {
        return None;
    }
    let (secure, rest) = if let Some(rest) = raw.strip_prefix("https://") {
        (true, rest)
    } else {
        (false, raw.strip_prefix("http://")?)
    };
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    if authority.ends_with(':') {
        return None;
    }
    let (host, port) = if let Some(tail) = authority.strip_prefix('[') {
        let (host, after) = tail.split_once(']')?;
        host.parse::<std::net::Ipv6Addr>().ok()?;
        (
            host,
            after
                .strip_prefix(':')
                .or_else(|| after.is_empty().then_some(""))?,
        )
    } else {
        let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
        if host.is_empty()
            || !host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        {
            return None;
        }
        (host, port)
    };
    let port = if port.is_empty() {
        if secure {
            443
        } else {
            80
        }
    } else {
        port.parse::<u16>().ok().filter(|p| *p > 0)?
    };
    Some(Endpoint {
        host: host.into(),
        port,
        secure,
        path: if path.trim_matches('/').is_empty() {
            "/".into()
        } else {
            format!("/{}/", path.trim_matches('/'))
        },
    })
}

pub(super) fn service_url(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let raw = if raw.is_empty() { DEFAULT_SERVICE } else { raw };
    let raw = raw.trim_end_matches('/');
    endpoint(raw)?;
    Some(raw.into())
}

fn encode(raw: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn read_limited(path: &Path) -> Option<Vec<u8>> {
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_TEXT as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_TEXT as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_TEXT).then_some(bytes)
}

fn filename(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim_end_matches([' ', '.'])
        .to_owned()
}

fn local(q: &Query, directory: &Path) -> Option<Vec<Line>> {
    if directory.as_os_str().is_empty() {
        return None;
    }
    let title = filename(&q.title);
    let artist = filename(&q.artist);
    if title.is_empty() || title.len() > 500 || artist.len() > 500 {
        return None;
    }
    let mut paths = Vec::new();
    if !artist.is_empty() {
        paths.push(directory.join(format!("{artist} - {title}.lrc")));
        paths.push(directory.join(&artist).join(format!("{title}.lrc")));
    }
    paths.push(directory.join(format!("{title}.lrc")));
    paths.into_iter().find_map(|path| {
        let bytes = read_limited(&path)?;
        let text = crate::app::viewer::decode_text(&bytes)?;
        let lines = parse_lrc(&text);
        lines.iter().any(|l| !l.text.is_empty()).then_some(lines)
    })
}

fn cache_key(q: &Query, service: &str) -> String {
    // Store the complete identity as well as its filename hash, so even a hash
    // collision cannot return another recording's lyrics. This is not a security hash.
    let mut key = String::from("NOCK-LRC-1\n");
    for field in [
        service,
        &q.title,
        &q.artist,
        &q.album,
        &q.duration.to_string(),
    ] {
        key.push_str(&format!("{}:{field}\n", field.len()));
    }
    key
}
fn cache_path(dir: &Path, key: &str) -> PathBuf {
    let hash = key.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    });
    dir.join(format!("{hash:016x}.lrc-cache"))
}
fn cache_body(dir: &Path, key: &str) -> Option<String> {
    let path = cache_path(dir, key);
    if path
        .metadata()
        .ok()?
        .modified()
        .ok()?
        .elapsed()
        .ok()?
        .as_secs()
        > 7 * 24 * 3600
    {
        return None;
    }
    let bytes = read_limited(&path)?;
    let text = std::str::from_utf8(&bytes).ok()?.strip_prefix(key)?;
    Some(text.into())
}
fn cached_matches(dir: &Path, key: &str) -> Option<Matches> {
    let body = cache_body(dir, key)?;
    let text = body.as_str();
    let text = text.strip_prefix("NOCK-MATCHES-1\n")?;
    let (selection, text) = text.split_once('\n')?;
    let (index, manual) = selection.split_once('|')?;
    let index = index.parse::<usize>().ok()?;
    if !text.ends_with('\0') {
        return None;
    }
    let mut items = Vec::new();
    for raw in text.trim_end_matches('\0').split('\0').take(20) {
        let lines = parse_lrc(raw);
        if lines.is_empty() {
            return None;
        }
        items.push(lines.into());
    }
    if index >= items.len() {
        return None;
    }
    Some(Matches {
        items,
        index,
        manual: manual == "1",
    })
}
#[cfg(test)]
fn cached(dir: &Path, key: &str) -> Option<Vec<Line>> {
    let matches = cached_matches(dir, key)?;
    Some(matches.items[matches.index].to_vec())
}
fn append_lrc(text: &mut String, lines: &[Line]) {
    use std::fmt::Write;
    for line in lines {
        let ms = line.at_ms;
        let _ = writeln!(
            text,
            "[{:02}:{:02}.{:03}]{}",
            ms / 60000,
            (ms / 1000) % 60,
            ms % 1000,
            line.text
        );
    }
}
#[cfg(test)]
fn save_cache(dir: &Path, key: &str, lines: &[Line]) {
    save_matches(
        dir,
        key,
        &Matches {
            items: vec![lines.into()],
            ..Default::default()
        },
    );
}
fn save_matches(dir: &Path, key: &str, matches: &Matches) {
    let mut text = format!(
        "{key}NOCK-MATCHES-1\n{}|{}\n",
        matches.index,
        u8::from(matches.manual)
    );
    for lines in matches.items.iter().take(20) {
        append_lrc(&mut text, lines);
        text.push('\0');
    }
    if text.len() > MAX_TEXT || fs::create_dir_all(dir).is_err() {
        return;
    }
    // The single lyric worker owns its cache; a partial write is ignored on read.
    let target = cache_path(dir, key);
    let pending = target.with_extension("tmp");
    if fs::write(&pending, text).is_ok() {
        let _ = fs::rename(&pending, &target);
    }
    let _ = fs::remove_file(&pending);
    // Keep at most 64 entries / 4 MiB. Scan only our tiny cache directory.
    let mut entries: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|s| s == "lrc-cache"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((
                m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                m.len(),
                e.path(),
            ))
        })
        .collect();
    entries.sort_by_key(|e| e.0);
    let mut total: u64 = entries.iter().map(|e| e.1).sum();
    let mut count = entries.len();
    for (_, size, path) in entries {
        if count <= 64 && total <= 4 * 1024 * 1024 {
            break;
        }
        if fs::remove_file(path).is_ok() {
            total = total.saturating_sub(size);
            count -= 1;
        }
    }
}

fn object_lines(object: &JsonObject, q: Option<&Query>, kind: Kind) -> Option<Vec<Line>> {
    if let Some(q) = q.filter(|_| kind != Kind::LrcApi) {
        let title = object.GetNamedString(h!("trackName")).ok()?.to_string();
        let artist = object.GetNamedString(h!("artistName")).ok()?.to_string();
        if title.trim().to_lowercase() != q.title.to_lowercase()
            || (!q.artist.is_empty() && artist.trim().to_lowercase() != q.artist.to_lowercase())
        {
            return None;
        }
        if q.duration > 0 {
            let duration = object.GetNamedNumber(h!("duration")).ok()?;
            if !duration.is_finite() || (duration - q.duration as f64).abs() > 3.0 {
                return None;
            }
        }
    }
    let raw = object
        .GetNamedString(if kind == Kind::LrcApi {
            h!("lyrics")
        } else {
            h!("syncedLyrics")
        })
        .ok()?;
    let lines = parse_lrc(&raw.to_string());
    lines.iter().any(|l| !l.text.is_empty()).then_some(lines)
}
fn with_json<T>(bytes: &[u8], parse: impl FnOnce(&JsonValue) -> Option<T>) -> Option<T> {
    use windows::Win32::System::WinRT::*;
    struct Runtime(bool);
    impl Drop for Runtime {
        fn drop(&mut self) {
            if self.0 {
                unsafe {
                    RoUninitialize();
                }
            }
        }
    }
    // The shared worker initializes COM as STA. Balance WinRT initialization
    // and keep every JSON object within this request's apartment lifetime.
    let _runtime = Runtime(unsafe { RoInitialize(RO_INIT_SINGLETHREADED).is_ok() });
    let raw = std::str::from_utf8(bytes).ok()?;
    // Resolve a request-local factory. The generated static Parse method caches
    // an agile factory globally; teardown/recreation of worker apartments made
    // that cached pointer unusable in the lifecycle regression test.
    let factory = windows::core::factory::<JsonValue, IJsonValueStatics>().ok()?;
    let input = HSTRING::from(raw);
    let mut value = std::ptr::null_mut();
    let json = unsafe {
        if (factory.vtable().Parse)(
            factory.as_raw(),
            std::mem::transmute_copy(&input),
            &mut value,
        )
        .is_err()
        {
            return None;
        }
        if value.is_null() {
            return None;
        }
        JsonValue::from_raw(value)
    };
    parse(&json)
}
fn matching_items(json: &JsonValue, search: Option<&Query>, kind: Kind) -> Option<Vec<Vec<Line>>> {
    if search.is_some() {
        if json.ValueType().ok()? != JsonValueType::Array {
            return None;
        }
        let hits = json.GetArray().ok()?;
        let q = search?;
        let mut choices = Vec::new();
        let mut total = 0usize;
        for i in 0..hits.Size().ok()?.min(20) {
            let Some(object) = hits.GetAt(i).ok().and_then(|v| v.GetObject().ok()) else {
                continue;
            };
            let Some(lines) = object_lines(&object, search, kind) else {
                continue;
            };
            if choices.iter().any(|(_, other)| other == &lines) {
                continue;
            }
            total += lines.iter().map(|l| l.text.len()).sum::<usize>();
            if total > MAX_TEXT * 4 {
                break;
            }
            let album = object
                .GetNamedString(h!("albumName"))
                .ok()
                .map(|s| s.to_string())
                .unwrap_or_default();
            let duration = object
                .GetNamedNumber(h!("duration"))
                .unwrap_or(q.duration as f64);
            let rank = if kind == Kind::LrcApi {
                // LrcApi already ranks results and does not promise durations.
                (0, 0)
            } else {
                (
                    u8::from(!q.album.is_empty() && album.to_lowercase() != q.album.to_lowercase()),
                    ((duration - q.duration as f64).abs() * 1000.) as u64,
                )
            };
            choices.push((rank, lines));
        }
        choices.sort_by_key(|(rank, _)| *rank);
        let items: Vec<_> = choices.into_iter().map(|(_, lines)| lines).collect();
        (!items.is_empty()).then_some(items)
    } else {
        object_lines(&json.GetObject().ok()?, None, kind).map(|lines| vec![lines])
    }
}
type FetchResult = std::result::Result<Option<Vec<u8>>, Problem>;
type Candidates = std::result::Result<Option<Vec<Vec<Line>>>, Problem>;

// Both playback and the source tester use exactly the same endpoint order,
// validation, matching and fallback. Only playback consults the cache.
fn lookup_choices(q: &Query, mut get: impl FnMut(&str) -> FetchResult) -> Candidates {
    let search = format!(
        "api/search?track_name={}&artist_name={}",
        encode(&q.title),
        encode(&q.artist)
    );
    let batch = get(&search)?;
    if let Some(bytes) = &batch {
        let items = parse_candidates(bytes, q, Kind::Online, true)?;
        if items.is_some() || q.duration == 0 {
            return Ok(items);
        }
    }
    let mut path = format!(
        "api/get?track_name={}&artist_name={}&album_name={}",
        encode(&q.title),
        encode(&q.artist),
        encode(&q.album)
    );
    if q.duration > 0 {
        path.push_str(&format!("&duration={}", q.duration));
    }
    match get(&path)? {
        Some(bytes) => parse_candidates(&bytes, q, Kind::Online, false),
        None if batch.is_some() => Ok(None), // /get returns 404 for an unknown track
        None => Err(Problem::Http(404)),
    }
}

fn lookup_lrcapi(q: &Query, mut get: impl FnMut(&str) -> FetchResult) -> Candidates {
    let params = format!(
        "title={}&artist={}&album={}",
        encode(&q.title),
        encode(&q.artist),
        encode(&q.album)
    );
    if let Some(bytes) = get(&format!("jsonapi?{params}"))? {
        return parse_candidates(&bytes, q, Kind::LrcApi, true);
    }
    // Only older installations without /jsonapi require a second request.
    let bytes = get(&format!("lyrics?{params}"))?.ok_or(Problem::Http(404))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| Problem::Format)?;
    let start = text.trim_start_matches('\u{feff}').trim_start();
    if start.starts_with(['<', '{']) || start == "[]" || start.starts_with("[{") {
        return Err(Problem::Format);
    }
    let lines = parse_lrc(text);
    Ok(lines
        .iter()
        .any(|l| !l.text.is_empty())
        .then_some(vec![lines]))
}

#[cfg(test)]
fn response(bytes: &[u8], search: Option<&Query>) -> Option<Vec<Line>> {
    with_json(bytes, |json| matching_items(json, search, Kind::Online))?
        .into_iter()
        .next()
}

pub(super) fn load(mut request: Request, cancellation: Cancellation) -> Loaded {
    if request.cache.as_os_str().is_empty() {
        request.cache = crate::store::data_dir().join("lyrics-cache");
    }
    if let Some((key, matches)) = request.save.take() {
        if !cancellation.cancelled() {
            save_matches(&request.cache, &key, &matches);
        }
        return Loaded {
            saved: true,
            ..Default::default()
        };
    }
    let started = Instant::now();
    let cancelled = || cancellation.cancelled() || started.elapsed() > Duration::from_secs(30);
    load_with(&request, cancelled, |service, path, auth| {
        http_with_auth(service, path, auth, &cancelled)
    })
}
fn load_with(
    request: &Request,
    cancelled: impl Fn() -> bool,
    mut get: impl FnMut(&str, &str, &str) -> FetchResult,
) -> Loaded {
    let found = |lines: Vec<Line>, status| Loaded {
        lines: lines.into(),
        status,
        ..Default::default()
    };
    if cancelled() {
        return Loaded::default();
    }
    let mut failed = false;
    for entry in request.sources.iter().take(MAX_SOURCES) {
        if cancelled() {
            return Loaded::default();
        }
        if !entry.enabled {
            continue;
        }
        if entry.kind == Kind::Local {
            if let Some(lines) = local(&request.query, Path::new(&entry.location)) {
                return found(lines, "本地歌词");
            }
            continue;
        }
        let Some(service) = service_url(&entry.location) else {
            failed = true;
            continue;
        };
        let cache_service = if entry.kind == Kind::LrcApi {
            format!("lrcapi:{service}")
        } else {
            service.clone()
        };
        let key = cache_key(&request.query, &cache_service);
        if let Some(mut matches) = cached_matches(&request.cache, &key) {
            if !matches.manual {
                matches.index = script::preferred(&matches.items, request.script);
            }
            return loaded_matches(matches, "缓存歌词", &request.cache, key);
        }
        if cancelled() {
            return Loaded::default();
        }
        let result = if entry.kind == Kind::LrcApi {
            lookup_lrcapi(&request.query, |path| get(&service, path, &entry.auth))
        } else {
            lookup_choices(&request.query, |path| get(&service, path, ""))
        };
        match result {
            Ok(Some(items)) if !cancelled() => {
                let index = script::preferred(&items, request.script);
                let matches = Matches {
                    items: items.into_iter().map(Arc::from).collect(),
                    index,
                    manual: false,
                };
                save_matches(&request.cache, &key, &matches);
                return loaded_matches(matches, "在线歌词", &request.cache, key);
            }
            Err(_) => failed = true,
            _ => {}
        }
        // Upgrade old single-result caches when online, but keep them usable
        // offline rather than making the previous preview's cache disappear.
        if let Some(body) =
            cache_body(&request.cache, &key).filter(|body| !body.starts_with("NOCK-"))
        {
            let lines = parse_lrc(&body);
            if !lines.is_empty() {
                return found(lines, "缓存歌词");
            }
        }
    }
    found(
        Vec::new(),
        if request.sources.is_empty() {
            "请添加歌词来源"
        } else if !request.sources.iter().take(MAX_SOURCES).any(|s| s.enabled) {
            "请启用歌词来源"
        } else if failed {
            "未找到歌词，部分来源不可用"
        } else {
            "未找到同步歌词"
        },
    )
}

fn loaded_matches(matches: Matches, status: &'static str, dir: &Path, key: String) -> Loaded {
    let lines = matches.items[matches.index].clone();
    Loaded {
        lines,
        status,
        choices: matches,
        choice_cache: Some(ChoiceCache {
            dir: dir.into(),
            key,
        }),
        saved: false,
    }
}

// The diagnostic path deliberately bypasses the playback cache and source order.
pub(super) fn probe(request: ProbeRequest, cancellation: Cancellation) -> Report {
    let started = Instant::now();
    probe_with(request, |base, path, auth| {
        http_with_auth(base, path, auth, &|| {
            cancellation.cancelled() || started.elapsed() > Duration::from_secs(20)
        })
    })
}
fn parse_candidates(bytes: &[u8], query: &Query, kind: Kind, array: bool) -> Candidates {
    with_json(bytes, |json| {
        let field = if kind == Kind::LrcApi {
            h!("lyrics")
        } else {
            h!("syncedLyrics")
        };
        let valid = |object: JsonObject| {
            let value = object.GetNamedValue(field).ok()?;
            matches!(
                value.ValueType().ok()?,
                JsonValueType::String | JsonValueType::Null
            )
            .then_some(())
        };
        if array {
            let items = json.GetArray().ok()?;
            let count = items.Size().ok()?;
            if count > 0
                && !(0..count.min(20)).any(|i| {
                    items
                        .GetAt(i)
                        .ok()
                        .and_then(|v| v.GetObject().ok())
                        .and_then(valid)
                        .is_some()
                })
            {
                return None;
            }
        } else {
            valid(json.GetObject().ok()?)?;
        }
        Some(matching_items(json, array.then_some(query), kind))
    })
    .ok_or(Problem::Format)
}
fn probe_with(
    request: ProbeRequest,
    mut get: impl FnMut(&str, &str, &str) -> std::result::Result<Option<Vec<u8>>, Problem>,
) -> Report {
    let started = Instant::now();
    let has_query = request.query.is_some();
    let source = request.source;
    let is_local = source.kind == Kind::Local;
    let query = request.query.unwrap_or(Query {
        title: "Nock connection test".into(),
        artist: "Nock".into(),
        album: String::new(),
        duration: 0,
    });
    let result = (|| {
        if is_local {
            let path = Path::new(&source.location);
            let meta = fs::metadata(path).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Problem::MissingDirectory
                } else {
                    Problem::UnreadableDirectory
                }
            })?;
            if !meta.is_dir() {
                return Err(Problem::NotDirectory);
            }
            fs::read_dir(path).map_err(|_| Problem::UnreadableDirectory)?;
            return Ok(usize::from(has_query && local(&query, path).is_some()));
        }
        let items = if source.kind == Kind::LrcApi {
            lookup_lrcapi(&query, |path| get(&source.location, path, &source.auth))
        } else {
            lookup_choices(&query, |path| get(&source.location, path, ""))
        }?;
        Ok(items.map_or(0, |v| v.len()))
    })();
    Report {
        result,
        has_query,
        local: is_local,
        millis: started.elapsed().as_millis() as u64,
    }
}

struct Internet(*mut std::ffi::c_void);
impl Internet {
    fn new(handle: *mut std::ffi::c_void) -> std::result::Result<Self, Problem> {
        if handle.is_null() {
            Err(network_error(windows::core::Error::from_thread()))
        } else {
            Ok(Self(handle))
        }
    }
}
impl Drop for Internet {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

#[cfg(test)]
fn http(base: &str, path: &str, cancelled: &impl Fn() -> bool) -> FetchResult {
    http_with_auth(base, path, "", cancelled)
}
fn network_error(error: windows::core::Error) -> Problem {
    Problem::Transport(error.code().0 as u32 & 0xffff)
}
fn http_with_auth(
    base: &str,
    path: &str,
    auth: &str,
    cancelled: &impl Fn() -> bool,
) -> std::result::Result<Option<Vec<u8>>, Problem> {
    let endpoint = endpoint(base).ok_or(Problem::Address)?;
    if auth.len() > 2048 || !auth.bytes().all(|b| matches!(b, 0x20..=0x7e)) {
        return Err(Problem::Address);
    }
    let check = || {
        if cancelled() {
            Err(Problem::Cancelled)
        } else {
            Ok(())
        }
    };
    check()?;
    unsafe {
        let session = Internet::new(WinHttpOpen(
            w!("Nock/0.13 (lyrics; https://github.com/springsunx/Nock_CN)"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 2000, 3000, 3000, 4000).map_err(network_error)?;
        let connection = Internet::new(WinHttpConnect(
            session.0,
            &HSTRING::from(&endpoint.host),
            endpoint.port,
            0,
        ))?;
        let path = format!("{}{path}", endpoint.path);
        let request = Internet::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            if endpoint.secure {
                WINHTTP_FLAG_SECURE
            } else {
                WINHTTP_OPEN_REQUEST_FLAGS(0)
            },
        ))?;
        for (option, value) in [
            (
                WINHTTP_OPTION_REDIRECT_POLICY,
                WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
            ),
            (
                WINHTTP_OPTION_AUTOLOGON_POLICY,
                WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH,
            ),
        ] {
            WinHttpSetOption(Some(request.0), option, Some(&value.to_ne_bytes()))
                .map_err(network_error)?;
        }
        check()?;
        let headers: Vec<u16> = if auth.is_empty() {
            Vec::new()
        } else {
            format!("Authorization: {auth}\r\n")
                .encode_utf16()
                .collect()
        };
        WinHttpSendRequest(
            request.0,
            if headers.is_empty() {
                None
            } else {
                Some(&headers)
            },
            None,
            0,
            0,
            0,
        )
        .map_err(network_error)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(network_error)?;
        let mut status = 0u32;
        let mut size = 4;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut size,
            std::ptr::null_mut(),
        )
        .map_err(network_error)?;
        if status == 404 {
            return Ok(None);
        }
        if status != 200 {
            return Err(Problem::Http(status));
        }
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            check()?;
            let mut read = 0;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            )
            .map_err(network_error)?;
            if read == 0 {
                break;
            }
            if bytes.len() + read as usize > MAX_TEXT {
                return Err(Problem::TooLarge);
            }
            bytes.extend_from_slice(&chunk[..read as usize]);
        }
        check()?;
        Ok(Some(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    #[test]
    fn lyrics_disabled_sources_skip_local_network_and_cache() {
        let (root, mut request) = fixture();
        fs::write(
            Path::new(&request.sources[0].location).join("Tester - Test & 中文.lrc"),
            "[00:01]local fixture",
        )
        .unwrap();
        request.sources[0].enabled = false;
        let online = load_with(
            &request,
            || false,
            |_, _, _| {
                Ok(Some(br#"[{"trackName":"Test & \u4e2d\u6587","artistName":"Tester","duration":120,"syncedLyrics":"[00:01]online fixture"}]"#.to_vec()))
            },
        );
        assert_eq!(online.lines[0].text, "online fixture");
        request.sources[0].enabled = true;
        request.sources[1].enabled = false;
        request.sources.reverse();
        let local = load_with(
            &request,
            || false,
            |_, _, _| panic!("disabled provider must not fetch"),
        );
        assert_eq!(local.lines[0].text, "local fixture");
        for source in &mut request.sources {
            source.enabled = false;
        }
        let empty = load_with(
            &request,
            || false,
            |_, _, _| panic!("all disabled must not fetch"),
        );
        assert!(empty.lines.is_empty());
        assert_eq!(empty.status, "请启用歌词来源");
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn lyrics_probe_uses_same_exact_match_fallback_as_playback() {
        let (root, req) = fixture();
        for (fallback, expected) in [
            (Some(br#"{"syncedLyrics":"[00:00]fixture"}"#.to_vec()), 1),
            (None, 0),
        ] {
            let report = probe_with(
                ProbeRequest {
                    source: Source::lrclib(),
                    query: Some(req.query.clone()),
                },
                |_, path, _| {
                    if path.starts_with("api/search?") {
                        return Ok(Some(b"[]".to_vec()));
                    }
                    assert!(path.starts_with("api/get?") && path.ends_with("&duration=120"));
                    Ok(fallback.clone())
                },
            );
            assert_eq!(report.result, Ok(expected));
        }
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn lyrics_source_test_schema_matches_empty_and_no_cache() {
        let (root, req) = fixture();
        for kind in [Kind::Online, Kind::LrcApi] {
            let source = Source::new(kind, "Test", "http://127.0.0.1:1").unwrap();
            let body = if kind == Kind::Online {
                br#"[{"trackName":"Test & \u4e2d\u6587","artistName":"Tester","duration":120,"syncedLyrics":"[00:01]fixture one"},{"trackName":"Test & \u4e2d\u6587","artistName":"Tester","duration":120,"syncedLyrics":"[00:01]fixture two"}]"#.as_slice()
            } else {
                br#"[{"lyrics":"[00:01]fixture one"},{"lyrics":"[00:01]fixture two"},{"lyrics":"[00:01]fixture one"}]"#.as_slice()
            };
            let report = probe_with(
                ProbeRequest {
                    source: source.clone(),
                    query: Some(req.query.clone()),
                },
                |_, _, _| Ok(Some(body.to_vec())),
            );
            assert_eq!(report.result, Ok(2));
            assert!(report.has_query && !report.local);
            for (bytes, expected) in [
                (b"[]".as_slice(), Ok(0)),
                (b"<html>gateway</html>".as_slice(), Err(Problem::Format)),
                (b"{}".as_slice(), Err(Problem::Format)),
                (br#"[{"unrelated":"x"}]"#.as_slice(), Err(Problem::Format)),
            ] {
                let report = probe_with(
                    ProbeRequest {
                        source: source.clone(),
                        query: None,
                    },
                    |_, _, _| Ok(Some(bytes.to_vec())),
                );
                assert_eq!(report.result, expected);
                assert!(!report.has_query);
            }
        }
        assert!(!req.cache.exists());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn lyrics_source_test_auth_errors_and_fallbacks() {
        let (root, req) = fixture();
        let source = Source::new(Kind::LrcApi, "Test", "http://127.0.0.1:1/proxy")
            .unwrap()
            .with_auth("synthetic-key")
            .unwrap();
        let mut paths = Vec::new();
        let report = probe_with(
            ProbeRequest {
                source: source.clone(),
                query: Some(req.query.clone()),
            },
            |base, path, auth| {
                assert_eq!(base, source.location);
                assert_eq!(auth, "synthetic-key");
                paths.push(path.to_string());
                if path.starts_with("jsonapi?") {
                    Ok(None)
                } else {
                    Ok(Some(b"[00:01]synthetic fixture".to_vec()))
                }
            },
        );
        assert_eq!(report.result, Ok(1));
        assert_eq!(paths.len(), 2);
        assert!(paths[0].starts_with("jsonapi?title=Test%20%26%20"));
        assert!(paths[1].starts_with("lyrics?"));
        for error in [
            Problem::Http(401),
            Problem::Http(403),
            Problem::Http(429),
            Problem::Transport(12002),
            Problem::Cancelled,
            Problem::TooLarge,
        ] {
            let report = probe_with(
                ProbeRequest {
                    source: source.clone(),
                    query: None,
                },
                |_, _, _| Err(error),
            );
            assert_eq!(report.result, Err(error));
            assert!(!error.text().contains("synthetic-key"));
        }
        assert_eq!(
            probe_with(
                ProbeRequest {
                    source,
                    query: None
                },
                |_, _, _| Ok(None)
            )
            .result,
            Err(Problem::Http(404))
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn lyrics_source_test_local_directory_and_match_validation() {
        let (root, req) = fixture();
        let source = req.sources[0].clone();
        let run = |source, query| {
            probe_with(ProbeRequest { source, query }, |_, _, _| {
                panic!("local test must not use HTTP")
            })
        };
        assert_eq!(run(source.clone(), None).result, Ok(0));
        assert_eq!(run(source.clone(), Some(req.query.clone())).result, Ok(0));
        fs::write(
            Path::new(&source.location).join("Tester - Test & 中文.lrc"),
            "[00:00]synthetic local fixture",
        )
        .unwrap();
        assert_eq!(run(source.clone(), Some(req.query.clone())).result, Ok(1));
        let file = root.join("file");
        fs::write(&file, "test").unwrap();
        assert_eq!(
            run(
                Source::new(Kind::Local, "File", &file.to_string_lossy()).unwrap(),
                None
            )
            .result,
            Err(Problem::NotDirectory)
        );
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(run(source, None).result, Err(Problem::MissingDirectory));
    }
    #[test]
    fn lyrics_source_test_real_http_status_auth_and_limits() {
        use std::{io::Write, net::TcpListener};
        for status in [200u32, 401, 403, 404, 429, 500] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}/proxy", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = Vec::new();
                let mut chunk = [0; 1024];
                while !request.ends_with(b"\r\n\r\n") {
                    let n = stream.read(&mut chunk).unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&chunk[..n]);
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.starts_with("GET /proxy/jsonapi?"));
                assert!(request.contains("Authorization: synthetic-key\r\n"));
                write!(
                    stream,
                    "HTTP/1.1 {status} Test\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]"
                )
                .unwrap();
            });
            let result =
                http_with_auth(&base, "jsonapi?title=synthetic", "synthetic-key", &|| false);
            assert_eq!(
                result,
                match status {
                    200 => Ok(Some(b"[]".to_vec())),
                    404 => Ok(None),
                    _ => Err(Problem::Http(status)),
                }
            );
            server.join().unwrap();
        }
        assert_eq!(
            http_with_auth("http://127.0.0.1:1", "x", "bad\r\nheader", &|| false),
            Err(Problem::Address)
        );
        assert_eq!(
            http_with_auth("http://127.0.0.1:1", "x", "", &|| true),
            Err(Problem::Cancelled)
        );
    }
    fn fixture() -> (PathBuf, Request) {
        let root = std::env::temp_dir().join(format!(
            "nock-lyrics-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("local")).unwrap();
        let req = Request {
            query: Query {
                title: "Test & 中文".into(),
                artist: "Tester".into(),
                album: "Edition".into(),
                duration: 120,
            },
            sources: vec![
                Source::new(Kind::Local, "Local", &root.join("local").to_string_lossy()).unwrap(),
                Source::lrclib(),
            ],
            cache: root.join("cache"),
            script: 1,
            save: None,
        };
        (root, req)
    }
    fn json_init() {
        unsafe {
            let _ = windows::Win32::System::WinRT::RoInitialize(
                windows::Win32::System::WinRT::RO_INIT_MULTITHREADED,
            );
        }
    }
    #[test]
    fn lyrics_custom_endpoint_validation_and_encoding() {
        assert_eq!(service_url(""), Some(DEFAULT_SERVICE.into()));
        assert_eq!(
            service_url(" http://127.0.0.1:28883/proxy/ "),
            Some("http://127.0.0.1:28883/proxy".into())
        );
        let e = endpoint("http://[::1]:8888/proxy").unwrap();
        assert_eq!(e.host, "::1");
        assert_eq!(e.port, 8888);
        for s in [
            "file:///x",
            "https://",
            "https://x?token=a",
            "https://u:p@x",
            "https://x/\nx",
            "https://x:0",
            "https://x:65536",
            "https://x/#a",
            "/",
            "https://x:",
        ] {
            assert!(service_url(s).is_none(), "{s}");
        }
        assert_eq!(encode("A & 中"), "A%20%26%20%E4%B8%AD");
        assert!(!filename("../../bad:title").contains('/'));
    }
    #[test]
    fn lyrics_local_priority_encoding_and_cache_identity() {
        json_init();
        let (root, request) = fixture();
        let path = Path::new(&request.sources[0].location).join("Tester - Test & 中文.lrc");
        let utf16: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain("[00:01]本地歌词".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        fs::write(&path, utf16).unwrap();
        let loaded = load_with(
            &request,
            || false,
            |_, _, _| panic!("local must avoid HTTP"),
        );
        assert_eq!(loaded.status, "本地歌词");
        assert_eq!(loaded.lines[0].text, "本地歌词");
        fs::remove_file(path).unwrap();
        let key = cache_key(
            &request.query,
            &request
                .sources
                .iter()
                .find(|s| s.kind == Kind::Online)
                .unwrap()
                .location,
        );
        save_cache(&request.cache, &key, &loaded.lines);
        assert_eq!(
            load_with(
                &request,
                || false,
                |_, _, _| panic!("cache must avoid HTTP")
            )
            .lines,
            loaded.lines
        );
        let mut other = request.query.clone();
        other.album = "Other edition".into();
        assert!(cached(
            &request.cache,
            &cache_key(
                &other,
                &request
                    .sources
                    .iter()
                    .find(|s| s.kind == Kind::Online)
                    .unwrap()
                    .location
            )
        )
        .is_none());
        assert!(cached(
            &request.cache,
            &cache_key(&request.query, "http://different")
        )
        .is_none());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn lyrics_lrcapi_candidates_protocol_cache_isolation_and_fallback() {
        let (root, mut request) = fixture();
        let service = Source::new(Kind::LrcApi, "LrcApi", "http://127.0.0.1:28883/proxy")
            .unwrap()
            .with_auth("nock-test-key")
            .unwrap();
        request.sources = vec![service.clone()];
        let old = cache_key(&request.query, &service.location);
        save_cache(
            &request.cache,
            &old,
            &parse_lrc("[00:01]LRCLIB cache must not win"),
        );
        let body=br#"[{"id":"a","title":"Test","artist":"Tester","lyrics":"[00:01]\u7e41\u9ad4\u7b2c\u4e00"},{"id":"b","title":"Test","artist":"Tester","lyrics":"[00:01]\u7b80\u4f53\u7b2c\u4e8c"},{"lyrics":"[00:01]\u7b80\u4f53\u7b2c\u4e8c"},{"lyrics":"untimed text"},{"lyrics":null}]"#;
        let mut calls = 0;
        let loaded = load_with(
            &request,
            || false,
            |base, path, auth| {
                calls += 1;
                assert_eq!(base, service.location);
                assert_eq!(auth, "nock-test-key");
                assert_eq!(
                    path,
                    "jsonapi?title=Test%20%26%20%E4%B8%AD%E6%96%87&artist=Tester&album=Edition"
                );
                Ok(Some(body.to_vec()))
            },
        );
        assert_eq!(calls, 1);
        assert_eq!(loaded.lines[0].text, "简体第二");
        assert_eq!(loaded.choices.items.len(), 2);
        let cache = loaded.choice_cache.unwrap();
        assert!(!cache.key.contains("nock-test-key"));
        let mut choices = loaded.choices;
        choices.index = 0;
        choices.manual = true;
        save_matches(&cache.dir, &cache.key, &choices);
        let cached = load_with(
            &request,
            || false,
            |_, _, _| panic!("cache must avoid network"),
        );
        assert_eq!(cached.choices.index, 0);
        assert_eq!(cached.lines[0].text, "繁體第一");
        let mut calls = 0;
        let fallback = lookup_lrcapi(&request.query, |path| {
            calls += 1;
            Ok(if path.starts_with("jsonapi?") {
                None
            } else {
                Some(b"[00:01]single fixture".to_vec())
            })
        })
        .unwrap()
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(fallback.len(), 1);
        let mut calls = 0;
        assert!(lookup_lrcapi(&request.query, |_| {
            calls += 1;
            Ok(Some(b"[]".to_vec()))
        })
        .unwrap()
        .is_none());
        assert_eq!(calls, 1);
        assert!(lookup_lrcapi(&request.query, |_| Err(Problem::Http(503))).is_err());
        assert!(
            parse_candidates(b"<html>login</html>", &request.query, Kind::LrcApi, true).is_err()
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn lyrics_lrcapi_http_auth_and_rejection() {
        use std::{io::Write, net::TcpListener};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/proxy", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for authorized in [true, false] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut buf).unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&buf[..n]);
                    assert!(request.len() < 8192);
                }
                let text = String::from_utf8(request).unwrap();
                assert!(text.starts_with("GET /proxy/jsonapi?title=fixture "));
                assert_eq!(
                    text.to_ascii_lowercase()
                        .contains("authorization: nock-test-key\r\n"),
                    authorized
                );
                let status = if authorized { 200 } else { 403 };
                let reply = format!(
                    "HTTP/1.1 {status} Test\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]"
                );
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        assert_eq!(
            http_with_auth(&url, "jsonapi?title=fixture", "nock-test-key", &|| false).unwrap(),
            Some(b"[]".to_vec())
        );
        assert!(http_with_auth(&url, "jsonapi?title=fixture", "", &|| false).is_err());
        assert!(http_with_auth(
            &url,
            "jsonapi?title=fixture",
            "bad\r\nHeader: value",
            &|| false
        )
        .is_err());
        server.join().unwrap();
    }
    #[test]
    fn lyrics_lrclib_responses_fallback_and_failures() {
        json_init();
        let (root, request) = fixture();
        let raw=br#"[{"trackName":"Test & \u4e2d\u6587","artistName":"Tester","duration":120,"syncedLyrics":"[00:01]test\n[00:02]quote \"x\" \u4e2d\u6587","plainLyrics":"ignored"}]"#;
        let loaded = load_with(
            &request,
            || false,
            |_, path, _| {
                assert!(path.starts_with("api/search?track_name=Test%20%26%20%E4%B8%AD"));
                Ok(Some(raw.to_vec()))
            },
        );
        assert_eq!(loaded.status, "在线歌词");
        assert_eq!(loaded.lines[1].text, "quote \"x\" 中文");
        let q = &request.query;
        let hits=br#"[{"trackName":"Test & \u4e2d\u6587","artistName":"Tester","duration":130,"syncedLyrics":"[00:01]wrong duration"},{"trackName":"Test & \u4e2d\u6587","artistName":"Tester","duration":121,"syncedLyrics":"[00:01]right"}]"#;
        let mut count = 0;
        let found = lookup_choices(q, |_| {
            count += 1;
            Ok(Some(hits.to_vec()))
        })
        .unwrap()
        .unwrap();
        assert_eq!(count, 1);
        assert_eq!(found[0][0].text, "right");
        assert!(response(br#"{"syncedLyrics":null,"instrumental":true}"#, None).is_none());
        assert!(response(b"not JSON", None).is_none());
        assert!(lookup_choices(q, |_| Err(Problem::Http(503))).is_err());
        assert!(load_with(
            &request,
            || true,
            |_, _, _| panic!("cancelled request must not fetch")
        )
        .lines
        .is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn lyrics_cache_bounds_and_offset_roundtrip() {
        let (root, request) = fixture();
        fs::create_dir_all(&request.cache).unwrap();
        for i in 0..70 {
            fs::write(
                request.cache.join(format!("{i:016x}.lrc-cache")),
                vec![b'x'; 70_000],
            )
            .unwrap();
        }
        let lines = parse_lrc("[offset:2000]\n[00:01]old\n[00:02]new\n[00:02]translation");
        let key = cache_key(
            &request.query,
            &request
                .sources
                .iter()
                .find(|s| s.kind == Kind::Online)
                .unwrap()
                .location,
        );
        save_cache(&request.cache, &key, &lines);
        assert_eq!(cached(&request.cache, &key), Some(lines));
        let entries: Vec<_> = fs::read_dir(&request.cache).unwrap().flatten().collect();
        assert!(entries.len() <= 64);
        let bytes: u64 = entries.iter().map(|e| e.metadata().unwrap().len()).sum();
        assert!(bytes <= 4 * 1024 * 1024);
        fs::write(
            cache_path(&request.cache, &key),
            b"wrong identity\n[00:00]wrong",
        )
        .unwrap();
        assert!(cached(&request.cache, &key).is_none());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn lyrics_multiple_matches_simplified_priority_cache_and_manual_selection() {
        let (root, request) = fixture();
        let body=br#"[{"trackName":"Test & \u4e2d\u6587","artistName":"Tester","duration":120,"syncedLyrics":"[00:01]\u7e41\u9ad4\u7b2c\u4e00"},{"trackName":"Test & \u4e2d\u6587","artistName":"Tester","duration":120,"syncedLyrics":"[00:01]\u7b80\u4f53\u7b2c\u4e8c"},{"trackName":"Test & \u4e2d\u6587","artistName":"Tester","duration":120,"syncedLyrics":"[00:01]\u7b80\u4f53\u7b2c\u4e8c"}]"#;
        let loaded = load_with(
            &request,
            || false,
            |_, path, _| {
                assert!(path.starts_with("api/search?"));
                Ok(Some(body.to_vec()))
            },
        );
        assert_eq!(loaded.choices.items.len(), 2);
        assert_eq!(loaded.choices.index, 1);
        assert_eq!(loaded.lines[0].text, "简体第二");
        let cache = loaded.choice_cache.unwrap();
        let mut matches = loaded.choices;
        matches.index = 0;
        matches.manual = true;
        save_matches(&cache.dir, &cache.key, &matches);
        let loaded = load_with(
            &request,
            || false,
            |_, _, _| panic!("candidate cache must avoid HTTP"),
        );
        assert_eq!(loaded.lines[0].text, "繁體第一");
        assert_eq!(loaded.choices.index, 0);
        assert!(loaded.choices.manual);
        assert_eq!(loaded.choices.items.len(), 2);
        let mut calls = 0;
        let fallback = lookup_choices(&request.query, |path| {
            calls += 1;
            Ok(if path.starts_with("api/search?") {
                None
            } else {
                Some(br#"{"syncedLyrics":"[00:01]fallback"}"#.to_vec())
            })
        })
        .unwrap()
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(fallback.len(), 1);
        let key = cache_key(&request.query, &request.sources[1].location);
        fs::write(
            cache_path(&request.cache, &key),
            format!("{key}[00:01]old cached fixture\n"),
        )
        .unwrap();
        let legacy = load_with(&request, || false, |_, _, _| Err(Problem::Http(503)));
        assert_eq!(legacy.lines[0].text, "old cached fixture");
        assert!(legacy.choices.items.is_empty());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn lyrics_sources_follow_full_list_order_and_allow_online_only() {
        let (root, mut request) = fixture();
        let local = request.sources[0].clone();
        fs::write(
            Path::new(&local.location).join("Test & 中文.lrc"),
            "[00:01]local fixture",
        )
        .unwrap();
        let first = Source::new(Kind::Online, "First", "http://first.example").unwrap();
        let second = Source::new(Kind::Online, "Second", "http://second.example").unwrap();
        let body = br#"[{"trackName":"Test & \u4e2d\u6587","artistName":"Tester","duration":120,"syncedLyrics":"[00:01]online fixture"}]"#;
        request.sources = vec![first.clone(), local.clone()];
        let mut calls = Vec::new();
        let online = load_with(
            &request,
            || false,
            |base, _, _| {
                calls.push(base.to_owned());
                Ok(Some(body.to_vec()))
            },
        );
        assert_eq!(online.lines[0].text, "online fixture");
        assert_eq!(calls, std::slice::from_ref(&first.location));
        request.sources.reverse();
        let offline = load_with(
            &request,
            || false,
            |_, _, _| panic!("first local source must win"),
        );
        assert_eq!(offline.lines[0].text, "local fixture");
        request.sources = vec![first.clone(), second.clone()];
        // An earlier provider's cached result is used before later providers.
        assert_eq!(
            load_with(
                &request,
                || false,
                |_, _, _| panic!("first provider is cached")
            )
            .lines[0]
                .text,
            "online fixture"
        );
        fs::remove_dir_all(&request.cache).unwrap();
        let mut calls = Vec::new();
        let result = load_with(
            &request,
            || false,
            |base, _, _| {
                calls.push(base.to_owned());
                if base == first.location {
                    Err(Problem::Http(503))
                } else {
                    Ok(Some(body.to_vec()))
                }
            },
        );
        assert_eq!(calls, [first.location.clone(), second.location.clone()]);
        assert_eq!(result.lines[0].text, "online fixture");
        // A later provider's cache must not jump ahead of an earlier provider.
        let mut called_first = false;
        let result = load_with(
            &request,
            || false,
            |base, _, _| {
                assert_eq!(base, first.location);
                called_first = true;
                Err(Problem::Http(503))
            },
        );
        assert!(called_first);
        assert_eq!(result.status, "缓存歌词");
        request.sources.clear();
        assert_eq!(
            load_with(
                &request,
                || false,
                |_, _, _| panic!("empty list must not fetch")
            )
            .status,
            "请添加歌词来源"
        );
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn lyrics_json_survives_apartment_teardown_and_recreation() {
        for _ in 0..3 {
            let lines = std::thread::spawn(|| {
                use windows::Win32::System::Com::*;
                unsafe {
                    CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
                }
                let result = response(br#"{"syncedLyrics":"[00:01]lifecycle fixture"}"#, None);
                unsafe {
                    CoUninitialize();
                }
                result.unwrap()
            })
            .join()
            .unwrap();
            assert_eq!(lines[0].text, "lifecycle fixture");
        }
    }
    #[test]
    fn lyrics_background_http_json_and_cache() {
        use std::{io::Write, net::TcpListener};
        let (root, mut request) = fixture();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        request.sources = vec![Source::new(
            Kind::Online,
            "Mock",
            &format!("http://{}", listener.local_addr().unwrap()),
        )
        .unwrap()];
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut incoming = [0u8; 4096];
            let n = stream.read(&mut incoming).unwrap();
            assert!(String::from_utf8_lossy(&incoming[..n]).starts_with("GET /api/search?"));
            let body = br#"[{"trackName":"Test & \u4e2d\u6587","artistName":"Tester","duration":120,"syncedLyrics":"[00:01]synthetic fixture\n[00:02]next"}]"#;
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(headers.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
        });
        // Use the real STA worker, HTTP downloader and OS JSON parser together.
        // No WinRT initialization on this test thread and no public lyric query.
        let mut worker = Latest::new_cancellable(HWND::default(), WM_READY, load).unwrap();
        worker.submit(request);
        let deadline = Instant::now() + Duration::from_secs(8);
        let loaded = loop {
            if let Some(loaded) = worker.poll() {
                break loaded;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        };
        assert_eq!(loaded.status, "在线歌词");
        assert_eq!(loaded.lines[0].text, "synthetic fixture");
        server.join().unwrap();
        drop(worker);
        assert_eq!(fs::read_dir(root.join("cache")).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn lyrics_http_custom_path_status_and_size_limit() {
        use std::{io::Write, net::TcpListener};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/prefix", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for body in [
                Some(b"{\"syncedLyrics\":null}".to_vec()),
                None,
                Some(vec![b'x'; MAX_TEXT + 1]),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = [0u8; 4096];
                let n = stream.read(&mut request).unwrap();
                assert!(std::str::from_utf8(&request[..n])
                    .unwrap()
                    .starts_with("GET /prefix/api/get?test=1 "));
                let status = if body.is_some() { 200 } else { 404 };
                let body = body.unwrap_or_default();
                let head = format!(
                    "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        assert!(http(&url, "api/get?test=1", &|| false).unwrap().is_some());
        assert_eq!(http(&url, "api/get?test=1", &|| false).unwrap(), None);
        assert!(http(&url, "api/get?test=1", &|| false).is_err());
        server.join().unwrap();
    }
}
