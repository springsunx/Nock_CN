//! Read EAN-13 bars on the original screenshot before resizing for OCR.
use crate::background::Cancellation;

// Number of modules in the four alternating runs for digits 0..9.
// The G alphabet reverses the runs. Its positions encode the first digit.
const WIDTHS: [[usize; 4]; 10] = [
    [3, 2, 1, 1],
    [2, 2, 2, 1],
    [2, 1, 2, 2],
    [1, 4, 1, 1],
    [1, 1, 3, 2],
    [1, 2, 3, 1],
    [1, 1, 1, 4],
    [1, 3, 1, 2],
    [1, 2, 1, 3],
    [3, 1, 1, 2],
];
const PARITY: [u8; 10] = [0, 11, 13, 14, 19, 25, 28, 21, 22, 26];
type Code = [u8; 13];

#[derive(Debug, PartialEq)]
pub(super) enum Scan {
    Text,
    Number(String),
    Unreadable,
    Multiple,
}

fn decode(runs: &[usize; 59], span: usize) -> Option<Code> {
    // Fractional display scaling may round adjacent edges in opposite
    // directions. Try a uniform 95-module grid, then per-digit scaling.
    let mut edge = 0;
    let mut modules = [0; 59];
    for (i, width) in runs.iter().enumerate() {
        let before = (edge * 95 + span / 2) / span;
        edge += width;
        modules[i] = (edge * 95 + span / 2) / span - before;
    }
    'grid: for local in [false, true] {
        let mut code = [0; 13];
        let mut parity = 0;
        for (i, out) in code[1..].iter_mut().enumerate() {
            let start = 3 + 4 * i + if i >= 6 { 5 } else { 0 };
            let digit = &runs[start..start + 4];
            let sum: usize = digit.iter().sum();
            let mut widths = std::array::from_fn(|j| {
                if local {
                    (digit[j] * 7 + sum / 2) / sum
                } else {
                    modules[start + j]
                }
            });
            if i < 6 {
                parity <<= 1;
            }
            let mut value = WIDTHS.iter().position(|w| *w == widths);
            if i < 6 && value.is_none() {
                widths.reverse();
                value = WIDTHS.iter().position(|w| *w == widths);
                parity |= 1;
            }
            let Some(value) = value else {
                continue 'grid;
            };
            *out = value as u8;
        }
        let Some(leading) = PARITY.iter().position(|&p| p == parity) else {
            continue;
        };
        code[0] = leading as u8;
        let checksum: u16 = code
            .iter()
            .enumerate()
            .map(|(i, &d)| u16::from(d) * if i % 2 == 0 { 1 } else { 3 })
            .sum();
        if checksum.is_multiple_of(10) {
            return Some(code);
        }
    }
    None
}

#[derive(Default)]
struct Matches {
    codes: Vec<(Code, usize)>,
    candidates: usize,
}

impl Matches {
    fn line(&mut self, samples: &[u8], edges: &mut Vec<usize>) {
        let lo = *samples.iter().min().unwrap();
        let hi = *samples.iter().max().unwrap();
        if hi - lo < 45 {
            return;
        }
        let threshold = lo + (hi - lo) / 2;
        edges.clear();
        let mut dark = false;
        for (x, &gray) in samples.iter().enumerate() {
            if (gray <= threshold) != dark {
                edges.push(x);
                dark = !dark;
            }
        }
        if dark {
            edges.push(samples.len());
        }
        // Start/stop 101, six digits on each side, centre 01010.
        let mut candidate = false;
        let mut found = Vec::new();
        for (i, e) in edges.windows(60).enumerate().step_by(2) {
            let span = e[59] - e[0];
            if span < 95 {
                continue;
            }
            let quiet = (span * 3 / 95).max(2);
            if (i > 0 && e[0] - edges[i - 1] < quiet)
                || edges.get(i + 60).is_some_and(|x| x - e[59] < quiet)
            {
                continue;
            }
            if (0..3).chain(27..32).chain(56..59).any(|k| {
                let width = (e[k + 1] - e[k]) * 95;
                width * 3 < span || width * 5 > span * 9
            }) {
                continue;
            }
            if (3..27).step_by(4).chain((32..56).step_by(4)).any(|k| {
                let width = (e[k + 4] - e[k]) * 95;
                width < 5 * span || width > 9 * span
            }) {
                continue;
            }
            candidate = true;
            let mut runs = std::array::from_fn(|k| e[k + 1] - e[k]);
            let code = decode(&runs, span).or_else(|| {
                runs.reverse();
                decode(&runs, span)
            });
            if let Some(code) = code {
                if !found.contains(&code) {
                    found.push(code);
                }
            }
        }
        if candidate {
            self.candidates += 1;
        }
        for code in found {
            if let Some((_, count)) = self.codes.iter_mut().find(|(other, _)| *other == code) {
                *count += 1;
            } else {
                self.codes.push((code, 1));
            }
        }
    }

    fn result(&self) -> Scan {
        // Independent scan lines must agree; never guess a missing check digit.
        let mut certain = self.codes.iter().filter(|(_, n)| *n >= 2);
        if let Some((digits, _)) = certain.next() {
            if certain.next().is_some() {
                return Scan::Multiple;
            }
            return Scan::Number(digits.iter().map(|&d| char::from(b'0' + d)).collect());
        }
        if self.candidates >= 2 || !self.codes.is_empty() {
            Scan::Unreadable
        } else {
            Scan::Text
        }
    }
}

pub(super) fn scan(w: usize, h: usize, gray: &[u8], cancel: &Cancellation) -> Scan {
    let mut matches = Matches::default();
    let mut line = Vec::with_capacity(w.max(h));
    let mut edges = Vec::new();
    for (length, count, step, pitch) in [(w, h, 1, w), (h, w, w, 1)] {
        if length < 95 {
            continue;
        }
        for row in (0..count).step_by((count / 320).max(1)) {
            if cancel.cancelled() {
                return Scan::Text;
            }
            line.clear();
            for x in 0..length {
                line.push(gray[row * pitch + x * step]);
            }
            matches.line(&line, &mut edges);
        }
    }
    matches.result()
}

#[cfg(test)]
mod tests {
    use super::super::{run_code as run, worker, Frame, OcrPaths, Output};

    // Independent 95-module fixtures generated with python-barcode 0.16.1.
    // No captions are rendered; OCR alone could not recover these values.
    const SAMPLES: [(&str, &str); 10] = [
        ("0036000291452", "10100011010111101010111100011010001101000110101010110110011101001100110101110010011101101100101"),
        ("1006381333934", "10100011010001101000010101111010001001011001101010100001010000101000010111010010000101011100101"),
        ("2006381333933", "10100011010001101000010101000010110111011001101010100001010000101000010111010010000101000010101"),
        ("3006381333932", "10100011010001101000010101000010001001001100101010100001010000101000010111010010000101101100101"),
        ("4006381333931", "10100011010100111010111101111010001001011001101010100001010000101000010111010010000101100110101"),
        ("5006381333930", "10100011010100111000010101111010110111011001101010100001010000101000010111010010000101110010101"),
        ("6006381333939", "10100011010100111000010101000010110111001100101010100001010000101000010111010010000101110100101"),
        ("7006381333938", "10100011010100111010111101000010110111011001101010100001010000101000010111010010000101001000101"),
        ("8006381333937", "10100011010100111010111101000010001001001100101010100001010000101000010111010010000101000100101"),
        ("9006381333936", "10100011010100111000010101111010001001001100101010100001010000101000010111010010000101010000101"),
    ];

    fn bars(pattern: &str, width: usize, vertical: bool, reverse: bool) -> Frame {
        let (w, h) = if vertical {
            (48, width + 40)
        } else {
            (width + 40, 48)
        };
        let mut frame = Frame::new(w as i32, h as i32).unwrap();
        frame.bytes[54..].fill(236);
        for x in 0..width {
            let index = (2 * x + 1) * 95 / (2 * width);
            let color = if pattern.as_bytes()[index] == b'1' {
                34
            } else {
                236
            };
            for y in 4..44 {
                let xx = 20 + if reverse { width - 1 - x } else { x };
                let pixel = if vertical { xx * w + y } else { y * w + xx };
                frame.bytes[54 + pixel * 4..54 + pixel * 4 + 3].fill(color);
            }
        }
        frame
    }

    #[test]
    fn ean13_reads_all_parities_and_preserves_leading_zeroes() {
        let paths = OcrPaths {
            model: 1,
            component: Default::default(),
            models: Default::default(),
        };
        let mut worker = worker(Default::default(), paths).unwrap();
        for (index, (number, pattern)) in SAMPLES.iter().enumerate() {
            for width in [95, 190, 237, 313] {
                assert_eq!(
                    run(
                        &mut worker,
                        bars(pattern, width, index % 2 == 0, index % 4 < 2)
                    ),
                    Output::Barcode(number.to_string()),
                    "width={width}, number={number}"
                );
            }
        }
    }

    #[test]
    fn ean13_never_copies_bad_checksums_or_ambiguous_results() {
        let mut worker = worker(Default::default(), OcrPaths::local(1).unwrap()).unwrap();
        let mut invalid = SAMPLES[4].1.to_owned();
        // Replace the last digit 1 with a well-formed 2, keeping all guards.
        invalid.replace_range(85..92, "1101100");
        assert!(matches!(
            run(&mut worker, bars(&invalid, 190, false, false)),
            Output::Retry(_)
        ));
        let mut both = Frame::new(230, 96).unwrap();
        let (a, b) = both.bytes[54..].split_at_mut(230 * 48 * 4);
        a.copy_from_slice(&bars(SAMPLES[0].1, 190, false, false).bytes[54..]);
        b.copy_from_slice(&bars(SAMPLES[4].1, 190, false, false).bytes[54..]);
        assert_eq!(run(&mut worker, both), Output::Retry("请单独框选一条条码"));
    }
}
