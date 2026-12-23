use super::{stream::*, *};
use std::sync::atomic::{AtomicU64, Ordering};
pub(in crate::app) struct Sample(pub(in crate::app) std::path::PathBuf);
impl Sample {
    pub(in crate::app) fn new(bytes: &[u8]) -> Self {
        static ID: AtomicU64 = AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "nock-psd-stream-{}-{}.psd",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&p, bytes).unwrap();
        Self(p)
    }
    pub(in crate::app) fn doc(&self) -> std::sync::Arc<Document> {
        Document::open(&self.0).unwrap()
    }
}
impl Drop for Sample {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn resource(id: u16, data: &[u8]) -> Vec<u8> {
    let mut r = b"8BIM".to_vec();
    r.extend(id.to_be_bytes());
    r.extend([0; 2]);
    r.extend((data.len() as u32).to_be_bytes());
    r.extend(data);
    if data.len() % 2 == 1 {
        r.push(0);
    }
    r
}
pub(in crate::app) fn fixture(
    mode: u16,
    w: u32,
    h: u32,
    planes: &[Vec<u8>],
    rle: bool,
    alpha: bool,
    resources: &[u8],
) -> Vec<u8> {
    let mut r = b"8BPS".to_vec();
    r.extend(1u16.to_be_bytes());
    r.extend([0; 6]);
    r.extend((planes.len() as u16).to_be_bytes());
    r.extend(h.to_be_bytes());
    r.extend(w.to_be_bytes());
    r.extend(8u16.to_be_bytes());
    r.extend(mode.to_be_bytes());
    r.extend([0; 4]);
    r.extend((resources.len() as u32).to_be_bytes());
    r.extend(resources);
    if alpha {
        r.extend(6u32.to_be_bytes());
        r.extend(2u32.to_be_bytes());
        r.extend((-1i16).to_be_bytes());
    } else {
        r.extend([0; 4]);
    }
    r.extend(u16::from(rle).to_be_bytes());
    let rows: Vec<_> = planes.iter().flat_map(|p| p.chunks(w as usize)).collect();
    let packed: Vec<Vec<u8>> = rows
        .iter()
        .map(|row| {
            let mut out = vec![];
            for chunk in row.chunks(128) {
                out.push((chunk.len() - 1) as u8);
                out.extend(chunk);
            }
            out
        })
        .collect();
    if rle {
        for p in &packed {
            r.extend((p.len() as u16).to_be_bytes());
        }
        for p in packed {
            r.extend(p);
        }
    } else {
        for p in rows {
            r.extend(p);
        }
    }
    r
}
#[test]
fn streamed_raw_and_rle_match_original_pixels_and_exact_roi() {
    for mode in [1, 3, 4] {
        for rle in [false, true] {
            for alpha in [false, true] {
                let n = if mode == 1 {
                    1
                } else if mode == 3 {
                    3
                } else {
                    4
                };
                let planes: Vec<Vec<u8>> = (0..n + usize::from(alpha))
                    .map(|c| (0..15).map(|i| ((i * 17 + c * 53) % 256) as u8).collect())
                    .collect();
                let bytes = fixture(mode, 5, 3, &planes, rle, alpha, &[]);
                let sample = Sample::new(&bytes);
                let d = sample.doc();
                let full = d.render(d.full(), 2048, || false).unwrap();
                let original =
                    decode(&mut std::io::Cursor::new(&bytes), bytes.len() as u64).unwrap();
                assert_eq!(full.pixels, original.raster.pixels);
                let roi = d
                    .render(
                        Region {
                            x: 1,
                            y: 1,
                            w: 3,
                            h: 2,
                        },
                        2048,
                        || false,
                    )
                    .unwrap();
                let expected: Vec<_> = (1..3)
                    .flat_map(|y| {
                        full.pixels[(y * 5 + 1) * 4..(y * 5 + 4) * 4]
                            .iter()
                            .copied()
                    })
                    .collect();
                assert_eq!(roi.pixels, expected);
                assert_eq!((roi.width, roi.height), (3, 2));
            }
        }
    }
}
#[test]
fn streaming_area_filter_keeps_one_pixel_lines_and_fractional_coverage() {
    let p = vec![0, 255, 0, 0, 0, 0, 255, 0, 0, 0, 0, 255, 0, 0, 0];
    let sample = Sample::new(&fixture(
        1,
        5,
        3,
        std::slice::from_ref(&p),
        true,
        false,
        &[],
    ));
    let d = sample.doc();
    let image = d.render(d.full(), 2, || false).unwrap();
    assert_eq!((image.width, image.height), (2, 1));
    // First destination pixel spans columns [0,2.5), including all of the
    // one-pixel line; the second contains no line. Sampling every nth row or
    // column would drop it entirely.
    assert_eq!(image.pixels, [102, 102, 102, 255, 0, 0, 0, 255]);
    let roi = d
        .render(
            Region {
                x: 1,
                y: 0,
                w: 3,
                h: 3,
            },
            2,
            || false,
        )
        .unwrap();
    assert_eq!((roi.width, roi.height), (2, 2));
    assert_eq!(
        roi.pixels,
        [170, 170, 170, 255, 0, 0, 0, 255, 170, 170, 170, 255, 0, 0, 0, 255]
    );
}
fn display(colors: &[[u16; 4]], space: u16, solidity: u16) -> Vec<u8> {
    let mut d = 1u32.to_be_bytes().to_vec();
    for c in colors {
        d.extend(space.to_be_bytes());
        for v in c {
            d.extend(v.to_be_bytes());
        }
        d.extend(solidity.to_be_bytes());
        d.push(2);
    }
    resource(1077, &d)
}
#[test]
fn nine_inks_include_last_plate_and_channel_ids_map_alternate_lab_colors() {
    let mut planes = vec![vec![255, 255]; 9];
    planes[8] = vec![255, 0];
    let mut colors = vec![[65535, 65535, 65535, 0]; 9];
    colors[8] = [65535, 0, 0, 0];
    let resources = display(&colors, 0, 0);
    let sample = Sample::new(&fixture(7, 2, 1, &planes, true, false, &resources));
    let d = sample.doc();
    assert_eq!(
        d.render(d.full(), 1536, || false).unwrap().pixels,
        [255, 255, 255, 255, 0, 0, 255, 255]
    );
    let mut ids = vec![];
    for id in 100u32..109 {
        ids.extend(id.to_be_bytes());
    }
    let mut alt = vec![];
    alt.extend(1u16.to_be_bytes());
    alt.extend(1u16.to_be_bytes());
    alt.extend(108u32.to_be_bytes());
    alt.extend(7u16.to_be_bytes());
    for c in [10000u16, 0, 0, 0] {
        alt.extend(c.to_be_bytes());
    }
    let resources = [resources, resource(1053, &ids), resource(1067, &alt)].concat();
    let sample = Sample::new(&fixture(7, 2, 1, &planes, true, false, &resources));
    let d = sample.doc();
    assert_eq!(d.render(d.full(), 1536, || false).unwrap().pixels, [255; 8]);
}
#[test]
fn overprint_solidity_bounds_malformed_palette_and_cancellation_are_checked() {
    let planes = vec![vec![0, 255], vec![0, 255]];
    let colors = [[65535, 0, 0, 0], [0, 65535, 0, 0]];
    let s = Sample::new(&fixture(
        7,
        2,
        1,
        &planes,
        false,
        false,
        &display(&colors, 0, 0),
    ));
    let d = s.doc();
    assert_eq!(
        d.render(d.full(), 1536, || false).unwrap().pixels,
        [0, 0, 0, 255, 255, 255, 255, 255]
    );
    let s = Sample::new(&fixture(
        7,
        2,
        1,
        &planes,
        false,
        false,
        &display(&colors, 0, 100),
    ));
    let d = s.doc();
    assert_eq!(
        d.render(d.full(), 1536, || false).unwrap().pixels,
        [0, 255, 0, 255, 255, 255, 255, 255]
    );
    assert!(d.render(d.full(), 1536, || true).is_err());
    assert!(d
        .render(
            Region {
                x: u32::MAX,
                y: 0,
                w: 2,
                h: 1
            },
            1536,
            || false
        )
        .is_err());
    let count = std::cell::Cell::new(0);
    assert!(d
        .render(d.full(), 1536, || {
            count.set(count.get() + 1);
            count.get() > 2
        })
        .is_err());
    std::fs::write(&s.0, b"changed").unwrap();
    assert!(d.render(d.full(), 1536, || false).is_err());
    let s = Sample::new(&fixture(
        7,
        2,
        1,
        &planes,
        true,
        false,
        &display(&colors[..1], 0, 0),
    ));
    assert!(Document::open(&s.0).is_err());
    let bytes = fixture(
        3,
        2,
        1,
        &[vec![0; 2], vec![0; 2], vec![0; 2]],
        true,
        false,
        &[],
    );
    for cut in 0..bytes.len() {
        let s = Sample::new(&bytes[..cut]);
        assert!(Document::open(&s.0).is_err());
    }
    // The reader also refuses to combine index/pixels from different saves.
}
