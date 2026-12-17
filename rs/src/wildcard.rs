/// A whole-name pattern. The literal edges let common filters such as `*.pdf`
/// reject ASCII names without walking the whole pattern for every file.
pub struct Wildcard<'a> {
    pattern: &'a str,
    prefix: &'a str,
    suffix: &'a str,
    ascii: bool,
}

impl<'a> Wildcard<'a> {
    pub fn new(pattern: &'a str) -> Option<Self> {
        let first = pattern.find(['*', '?'])?;
        let last = pattern.rfind(['*', '?']).unwrap();
        Some(Self {
            pattern,
            prefix: &pattern[..first],
            suffix: &pattern[last + 1..],
            ascii: pattern.is_ascii(),
        })
    }

    pub fn matches(&self, mut name: &str) -> bool {
        let mut pattern = self.pattern;
        if self.ascii && name.is_ascii() {
            let prefix_len = self.prefix.len();
            let suffix_len = self.suffix.len();
            if name.len() < prefix_len + suffix_len
                || !name[..prefix_len].eq_ignore_ascii_case(self.prefix)
                || !name[name.len() - suffix_len..].eq_ignore_ascii_case(self.suffix)
            {
                return false;
            }
            name = &name[prefix_len..name.len() - suffix_len];
            pattern = &pattern[prefix_len..pattern.len() - suffix_len];
        }

        // Remember the most recent star. A mismatch lets that star consume one
        // more character and retries the rest, without recursion or allocation.
        let mut retry = None::<(&str, std::str::Chars<'_>)>;
        while let Some(actual) = name.chars().next() {
            match pattern.chars().next() {
                Some('*') => {
                    pattern = pattern.trim_start_matches('*');
                    if pattern.is_empty() {
                        return true;
                    }
                    retry = Some((pattern, name.chars()));
                }
                Some(expected) if expected == '?' || expected == actual || expected.to_lowercase().eq(actual.to_lowercase()) => {
                    pattern = &pattern[expected.len_utf8()..];
                    name = &name[actual.len_utf8()..];
                }
                _ => {
                    let Some((rest, chars)) = retry.as_mut() else { return false };
                    if chars.next().is_none() {
                        return false;
                    }
                    pattern = rest;
                    name = chars.as_str();
                }
            }
        }
        pattern.bytes().all(|byte| byte == b'*')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_anchors_and_consumes_unicode_characters() {
        for (pattern, name, expected) in [
            ("*.pdf", "报告.PDF", true),
            ("*.pdf", "REPORT.PDF", true),
            ("*.pdf", "report.pdf.bak", false),
            ("report?.pdf", "Report1.PDF", true),
            ("report?.pdf", "report.pdf", false),
            ("report?.pdf", "xreport1.pdf", false),
            ("图?.png", "图😀.PNG", true),
            ("图?.png", "图一二.png", false),
            ("Ä?*.txt", "ä😀.TXT", true),
            ("?.txt", "İ.txt", true),
            ("a**b*c?d", "a111b22cXd", true),
            ("*a?b", "aaxb", true),
            ("*a?b", "aac", false),
            ("a*a", "a", false),
            ("a*", "a", true),
            ("*", "", true),
        ] {
            assert_eq!(Wildcard::new(pattern).unwrap().matches(name), expected, "{pattern:?} against {name:?}");
        }
    }
}
