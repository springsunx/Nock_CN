//! Lightweight lexical colors for named fences. Only the preview receives
//! drawing effects. Offsets refer to the unmodified UTF-16 clipboard buffer.
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Language {
    Python,
    Json,
    Script,
    Rust,
    CLike,
    Sql,
    Shell,
    PowerShell,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Keyword,
    String,
    Comment,
    Value,
    Name,
    Variable,
}

pub(super) struct Token {
    range: DWRITE_TEXT_RANGE,
    kind: Kind,
}

impl Language {
    fn from_info(info: &str) -> Option<Self> {
        let name = info.split_whitespace().next()?.rsplit('.').next()?;
        Some(match name.to_ascii_lowercase().as_str() {
            "py" | "python" | "python3" => Self::Python,
            "json" | "jsonc" => Self::Json,
            "js" | "javascript" | "ts" | "typescript" | "jsx" | "tsx" | "mjs" => Self::Script,
            "rs" | "rust" => Self::Rust,
            "c" | "h" | "cpp" | "c++" | "csharp" | "cs" | "c#" | "java" | "go" => Self::CLike,
            "sql" => Self::Sql,
            "sh" | "bash" | "shell" | "zsh" => Self::Shell,
            "ps1" | "powershell" | "pwsh" => Self::PowerShell,
            _ => return None,
        })
    }

    fn word(self, s: &str, rest: &str) -> Option<Kind> {
        let insensitive = matches!(self, Self::Sql | Self::PowerShell);
        let in_list = |keys: &str| {
            keys.split_ascii_whitespace().any(|k| {
                if insensitive {
                    s.eq_ignore_ascii_case(k)
                } else {
                    s == k
                }
            })
        };
        if in_list("true false null True False None nil undefined NULL") {
            return Some(Kind::Value);
        }
        let words = match self {
            Self::Json => return None,
            Self::Python => {
                "def class from import as if elif else for while in return yield with pass \
                break continue lambda try except finally raise and or not is async await \
                global nonlocal assert del"
            }
            Self::Sql => {
                "select distinct as from where group by order asc desc left right outer inner \
                join on having union all limit offset and or not into insert values update set \
                delete drop create table alter primary key case when then else end in is like \
                count sum"
            }
            Self::PowerShell => {
                "param function if elseif else return foreach in for while switch try catch \
                finally throw break continue filter begin process end"
            }
            Self::Shell => {
                "if then elif else fi for do done in case esac while function local export \
                return exit echo"
            }
            Self::Rust => {
                "fn let mut pub impl struct use mod enum trait const static type where for in \
                if else loop while match move return as async await break continue ref self \
                Self unsafe dyn crate super"
            }
            Self::Script => {
                "const let var function return class extends async await if else for in of \
                while try catch throw finally new import export from default this switch case \
                break continue type interface public private readonly typeof"
            }
            Self::CLike => {
                "using namespace public private protected void int bool float double char \
                string static const auto new class struct enum interface import package if \
                else for while do return switch case default break continue try catch throw \
                finally this func var range defer async await"
            }
        };
        if in_list(words) {
            Some(Kind::Keyword)
        } else if rest.trim_start().starts_with('(') || (self == Self::PowerShell && s.contains('-')) {
            Some(Kind::Name)
        } else {
            None
        }
    }
}

// Advance by bytes only to ASCII delimiters or to the end of the source.
fn quoted(s: &str, q: u8, multiline: bool) -> usize {
    let b = s.as_bytes();
    let triple = multiline && b.starts_with(&[q; 3]);
    let len = if triple { 3 } else { 1 };
    let mut i = len;
    while i < b.len() {
        if b[i] == b'\\' {
            i += 2;
            continue;
        }
        if b[i] == q && (!triple || b[i..].starts_with(&[q; 3])) {
            return i + len;
        }
        if b[i] == b'\n' && !triple && q != b'`' {
            return i;
        }
        i += 1;
    }
    b.len()
}

pub(super) fn scan(info: &str, mut s: &str) -> Vec<Token> {
    let Some(lang) = Language::from_info(info) else {
        return Vec::new();
    };
    let hash = matches!(lang, Language::Python | Language::Shell | Language::PowerShell);
    let mut tokens = Vec::new();
    let mut pos = 0;
    while !s.is_empty() {
        let b = s.as_bytes();
        let ch = b[0];
        let (n, kind) = if (hash && ch == b'#')
            || (lang == Language::Sql && s.starts_with("--"))
            || (!hash && s.starts_with("//"))
        {
            (s.find('\n').unwrap_or(s.len()), Some(Kind::Comment))
        } else if !hash && s.starts_with("/*") {
            (s[2..].find("*/").map_or(s.len(), |i| i + 4), Some(Kind::Comment))
        } else if matches!(ch, b'"' | b'\'') || (ch == b'`' && lang == Language::Script) {
            let n = quoted(s, ch, lang == Language::Python);
            let key =
                matches!(lang, Language::Json | Language::Script) && s[n..].trim_start().starts_with(':');
            (n, Some(if key { Kind::Name } else { Kind::String }))
        } else if ch.is_ascii_digit() {
            let mut n = 1;
            while n < b.len()
                && (b[n].is_ascii_alphanumeric()
                    || matches!(b[n], b'_' | b'.')
                    || (matches!(b[n], b'+' | b'-') && matches!(b[n - 1], b'e' | b'E')))
            {
                n += 1;
            }
            (n, Some(Kind::Value))
        } else if ch.is_ascii_alphabetic() || ch == b'_' || ch == b'$' {
            let n = b
                .iter()
                .take_while(|&&c| {
                    c.is_ascii_alphanumeric()
                        || matches!(c, b'_' | b'$')
                        || (lang == Language::PowerShell && c == b'-')
                })
                .count();
            let kind = if ch == b'$' {
                Some(Kind::Variable)
            } else {
                lang.word(&s[..n], &s[n..])
            };
            (n, kind)
        } else {
            (s.chars().next().unwrap().len_utf8(), None)
        };
        let length = s[..n].encode_utf16().count() as u32;
        if let Some(kind) = kind {
            tokens.push(Token {
                kind,
                range: DWRITE_TEXT_RANGE {
                    startPosition: pos,
                    length,
                },
            });
        }
        s = &s[n..];
        pos += length;
    }
    tokens
}

pub(super) fn apply(g: &Gfx, layout: &IDWriteTextLayout, tokens: &[Token]) -> windows::core::Result<()> {
    if tokens.is_empty() {
        return Ok(());
    }
    let palette = [
        Color::rgb(205, 164, 255),
        Color::rgb(158, 218, 175),
        Color::rgb(139, 157, 174),
        Color::rgb(255, 187, 126),
        Color::rgb(128, 194, 255),
        Color::rgb(122, 220, 213),
    ]
    .map(|color| g.text_brush(color).ok());
    for token in tokens {
        if let Some(brush) = &palette[token.kind as usize] {
            unsafe {
                layout.SetDrawingEffect(brush, token.range)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_and_comments_keep_utf16_offsets() {
        let s = "def greet(name):\r\n    return \"📝 # 中文\" # 说明\nprint(42)";
        let wide: Vec<_> = s.encode_utf16().collect();
        let spans = scan("Python demo.py", s)
            .into_iter()
            .map(|t| {
                let start = t.range.startPosition as usize;
                let end = start + t.range.length as usize;
                (t.kind, String::from_utf16(&wide[start..end]).unwrap())
            })
            .collect::<Vec<_>>();
        use Kind::{Comment, Keyword, Name, Value};
        assert_eq!(
            spans,
            [
                (Keyword, "def"),
                (Name, "greet"),
                (Keyword, "return"),
                (Kind::String, "\"📝 # 中文\""),
                (Comment, "# 说明"),
                (Name, "print"),
                (Value, "42")
            ]
            .map(|(k, v)| (k, v.to_owned()))
        );
    }

    #[test]
    fn language_controls_colors() {
        use Kind::*;
        let kinds = |info: &str, s: &str| scan(info, s).into_iter().map(|t| t.kind).collect::<Vec<_>>();
        assert_eq!(
            kinds("config.json", r#"{"name":"\"//","enabled":true}"#),
            [Name, String, Name, Value]
        );
        assert_eq!(kinds("ts", "const n = 1; /* code */"), [Keyword, Value, Comment]);
        assert_eq!(
            kinds("sql", "SELECT 'abc' FROM x -- test"),
            [Keyword, String, Keyword, Comment]
        );
        assert_eq!(kinds("ps1", "Write-Host $name # demo"), [Name, Variable, Comment]);
        assert!(scan("text", "fn demo() {}").is_empty());
        assert!(scan("", "def demo():").is_empty());
    }
}
