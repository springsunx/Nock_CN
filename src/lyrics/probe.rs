//! An independent tester: no playback requests, cache writes or lyric changes.
use super::{Query, Source};
use crate::{background::Latest, media::MediaState};
use windows::Win32::Foundation::HWND;
pub(crate) const WM_READY: u32 = 0x8000 + 58;

pub(super) struct Request {
    pub source: Source,
    pub query: Option<Query>,
}
impl Request {
    fn new(source: Source, media: &MediaState) -> Self {
        let query = Query::from_media(media);
        Self { source, query }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Problem {
    Address,
    Transport(u32),
    Http(u32),
    TooLarge,
    Cancelled,
    Format,
    MissingDirectory,
    NotDirectory,
    UnreadableDirectory,
}
impl Problem {
    pub fn text(self) -> String {
        match self {
            Self::Address => "服务地址或访问密钥无效".into(),
            Self::Http(code @ 300..=399) => {
                format!("服务要求跳转，请检查 HTTPS 和根地址（HTTP {code}）")
            }
            Self::Http(code @ (401 | 403)) => format!("鉴权失败，请检查访问密钥（HTTP {code}）"),
            Self::Http(404) => "找不到歌词接口，请检查地址和来源类型（HTTP 404）".into(),
            Self::Http(429) => "服务请求过多，请稍后再试（HTTP 429）".into(),
            Self::Http(code) => format!("服务返回 HTTP {code}，请检查服务状态"),
            Self::Transport(12002) => "连接超时，请检查网络或服务响应".into(),
            Self::Transport(12007) => "无法解析服务器地址，请检查域名".into(),
            Self::Transport(12029) => "无法连接服务器，请检查地址、端口或防火墙".into(),
            Self::Transport(12175) => "HTTPS 连接失败，请检查服务器证书".into(),
            Self::Transport(code) => format!("网络请求失败（错误 {code}）"),
            Self::TooLarge => "服务返回内容过大，已停止读取".into(),
            Self::Cancelled => "测试已取消或超时".into(),
            Self::Format => "返回格式不正确，请检查来源类型或服务地址".into(),
            Self::MissingDirectory => "目录不存在，请检查路径".into(),
            Self::NotDirectory => "该路径不是文件夹".into(),
            Self::UnreadableDirectory => "无法读取目录，请检查路径和权限".into(),
        }
    }
}
#[derive(Debug)]
pub(super) struct Report {
    pub result: Result<usize, Problem>,
    pub has_query: bool,
    pub local: bool,
    pub millis: u64,
}
impl Report {
    fn message(&self) -> String {
        let message = match self.result {
            Err(problem) => problem.text(),
            Ok(_) if !self.has_query => {
                if self.local {
                    "目录可读取；播放歌曲后可验证匹配".into()
                } else {
                    "连接和接口正常；播放歌曲后可验证匹配".into()
                }
            }
            Ok(0) => {
                if self.local {
                    "目录可读取，未找到当前歌曲的有效 LRC".into()
                } else {
                    "连接和接口正常，未找到当前歌曲的同步歌词".into()
                }
            }
            Ok(count) => format!(
                "{}正常，找到 {count} 条同步歌词",
                if self.local {
                    "目录"
                } else {
                    "连接和接口"
                }
            ),
        };
        format!("{message} · {} ms", self.millis)
    }
}
pub(crate) struct Tester {
    job: Latest<Request, Report>,
    source: Option<Source>,
    pub heading: String,
    pub message: String,
    pub ok: Option<bool>,
}
impl Tester {
    pub fn new(hwnd: HWND) -> Option<Self> {
        Some(Self {
            job: Latest::new_cancellable(hwnd, WM_READY, super::source::probe)?,
            source: None,
            heading: String::new(),
            message: String::new(),
            ok: None,
        })
    }
    pub fn start(&mut self, source: Source, media: &MediaState) {
        if self.testing(&source) {
            return;
        }
        let request = Request::new(source.clone(), media);
        let name: String = source.name.chars().take(24).collect();
        let title = request
            .query
            .as_ref()
            .map(|q| q.title.chars().take(60).collect::<String>())
            .unwrap_or_else(|| "连接检测".into());
        self.heading = format!("{name} · {title}");
        self.message = "正在测试…".into();
        self.ok = None;
        self.source = Some(source);
        self.job.submit(request);
    }
    pub fn testing(&self, source: &Source) -> bool {
        self.job.pending() && self.source.as_ref() == Some(source)
    }
    pub fn poll(&mut self) -> bool {
        let Some(report) = self.job.poll() else {
            return false;
        };
        self.ok = Some(report.result.is_ok());
        self.message = report.message();
        true
    }
    pub fn cancel(&mut self) {
        self.job.cancel();
        self.source = None;
        self.heading.clear();
        self.message.clear();
        self.ok = None;
    }
    #[cfg(test)]
    pub fn pending(&self) -> bool {
        self.job.pending()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lyrics_source_test_query_and_result_wording() {
        let mut media = MediaState::default();
        assert!(Request::new(Source::lrclib(), &media).query.is_none());
        media.has_session = true;
        media.title = "Synthetic".into();
        media.playing = false;
        assert_eq!(
            Request::new(Source::lrclib(), &media).query.unwrap().title,
            "Synthetic"
        );
        media.title = "x".repeat(4097);
        assert!(Request::new(Source::lrclib(), &media).query.is_none());
        let mut report = Report {
            result: Ok(0),
            has_query: false,
            local: false,
            millis: 12,
        };
        assert!(report.message().contains("播放歌曲后"));
        report.has_query = true;
        assert!(report.message().contains("未找到当前歌曲"));
        report.result = Ok(2);
        assert!(report.message().contains("2 条"));
        report.result = Err(Problem::Http(401));
        assert!(report.message().contains("鉴权失败"));
    }
}
