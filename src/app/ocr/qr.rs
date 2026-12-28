//! Keep QR payloads as text only. Never launch a URL or execute an action.
use super::Output;

pub(super) fn scan(w: usize, h: usize, gray: &[u8]) -> Option<Output> {
    if w.min(h) < 21 {
        return None;
    }
    let mut decoder = quircs::Quirc::default();
    let mut result = None;
    for code in decoder.identify(w, h, gray).flatten() {
        let Ok(data) = code.decode() else { continue };
        let Ok(text) = String::from_utf8(data.payload) else {
            return Some(Output::Retry("二维码内容不是 UTF-8 文本"));
        };
        if text.trim().is_empty() || text.contains('\0') {
            return Some(Output::Retry("二维码没有可复制的文本"));
        }
        if result.as_ref().is_some_and(|prev| prev != &text) {
            return Some(Output::Retry("请单独框选一个二维码"));
        }
        result = Some(text);
    }
    result.map(Output::Qr)
}

#[cfg(test)]
mod tests {
    use super::super::{run_code, worker, Frame, OcrPaths, Output};

    // Segno 1.6.6, QR Model 2, ECC M. Each row starts at the high bit of the square.
    const URL: &[u32] = &[
        0x1fccf7f, 0x105b041, 0x175b35d, 0x175145d, 0x174495d, 0x1045d41, 0x1fd557f, 0x19a00,
        0x105b7ce, 0x2a663e, 0x3d839b, 0xe295b9, 0xce4f61, 0x17b1f22, 0x14ece7b, 0x1125cad,
        0x11d97f4, 0x1c310, 0x1fcdd51, 0x104e713, 0x17423f5, 0x17498c3, 0x174cd0d, 0x1049931,
        0x1fdfb09,
    ];
    const CHINESE: &[u32] = &[
        0x1fc77f, 0x105541, 0x175e5d, 0x17525d, 0x174d5d, 0x104241, 0x1fd57f, 0x1000, 0x105ace,
        0xb29e2, 0x16d5b5, 0x1a550, 0x1cfbd9, 0x1159, 0x1fcddf, 0x1043a9, 0x174343, 0x17434c,
        0x1746eb, 0x104250, 0x1fda4e,
    ];
    const BINARY: &[u32] = &[
        0x1fd97f, 0x104f41, 0x17485d, 0x175b5d, 0x175d5d, 0x105241, 0x1fd57f, 0x1b00, 0x1176f9,
        0x1ca356, 0x1b5292, 0x1b1831, 0x165de3, 0x1dde, 0x1fd51a, 0x104b08, 0x175ef6, 0x174317,
        0x174258, 0x104cc0, 0x1fd5c1,
    ];

    fn sample(codes: &[&[u32]], scale: usize, rotate: bool) -> Frame {
        let side = (codes.iter().map(|c| c.len()).max().unwrap() + 8) * scale;
        let width = side * codes.len();
        let mut frame = Frame::new(width as i32, side as i32).unwrap();
        frame.bytes[54..].fill(255);
        for (index, rows) in codes.iter().enumerate() {
            let n = rows.len() * scale;
            for y in 0..n {
                for x in 0..n {
                    if rows[y / scale] & (1 << (rows.len() - 1 - x / scale)) != 0 {
                        let (x, y) = if rotate { (n - 1 - y, x) } else { (x, y) };
                        let pixel = (4 * scale + y) * width + index * side + 4 * scale + x;
                        frame.bytes[54 + pixel * 4..57 + pixel * 4].fill(0);
                    }
                }
            }
        }
        frame
    }

    #[test]
    fn qr_reads_urls_and_chinese_without_models() {
        let paths = OcrPaths {
            model: 1,
            component: Default::default(),
            models: Default::default(),
        };
        let mut w = worker(Default::default(), paths).unwrap();
        for (rows, text) in [(URL, "https://nock.test"), (CHINESE, "中文测试")] {
            for (scale, rotate) in [(2, false), (5, true), (9, false)] {
                assert_eq!(
                    run_code(&mut w, sample(&[rows], scale, rotate)),
                    Output::Qr(text.into())
                );
            }
        }
        assert_eq!(
            run_code(&mut w, sample(&[CHINESE, CHINESE], 4, false)),
            Output::Qr("中文测试".into())
        );
        assert_eq!(
            run_code(&mut w, sample(&[URL, CHINESE], 5, false)),
            Output::Retry("请单独框选一个二维码")
        );
        assert!(matches!(
            run_code(&mut w, sample(&[BINARY], 4, false)),
            Output::Retry(_)
        ));
    }
}
