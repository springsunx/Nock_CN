//! Read-only PSD composite decoder. Layer data is seeked over;
//! no layer rendering and no dependency on an installed Photoshop/codec.
use crate::gfx::Raster;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

type Result<T> = std::result::Result<T, &'static str>;
const INVALID: &str = "文件截断或数据无效";
mod detail;
mod export;
pub(super) use export::copy;
mod stream;
#[cfg(test)]
pub(super) mod stream_tests;
pub(crate) use detail::Detail;
pub(crate) use stream::{Document, Region, PREVIEW_EDGE};
pub(crate) struct Image {
    pub raster: Raster,
    pub note: Option<&'static str>,
    pub document: Option<std::sync::Arc<Document>>,
}
#[cfg(test)]
pub(crate) fn viewport_test_file(root: &Path) -> std::path::PathBuf {
    let path = root.join("viewport.psd");
    let mut bytes = b"8BPS".to_vec();
    bytes.extend(1u16.to_be_bytes());
    bytes.extend([0; 6]);
    bytes.extend(1u16.to_be_bytes());
    bytes.extend(2000u32.to_be_bytes());
    bytes.extend(2000u32.to_be_bytes());
    bytes.extend(8u16.to_be_bytes());
    bytes.extend(1u16.to_be_bytes());
    bytes.extend([0; 12]);
    bytes.extend([0; 2]);
    for y in 0..2000 {
        bytes.extend(std::iter::repeat_n(
            if y / 20 % 2 == 0 { 0 } else { 255 },
            2000,
        ));
    }
    std::fs::write(&path, bytes).unwrap();
    path
}
fn bytes<const N: usize>(reader: &mut impl Read) -> Result<[u8; N]> {
    let mut data = [0; N];
    reader.read_exact(&mut data).map_err(|_| INVALID)?;
    Ok(data)
}
fn word(reader: &mut impl Read) -> Result<u16> {
    Ok(u16::from_be_bytes(bytes(reader)?))
}
fn long(reader: &mut impl Read) -> Result<u32> {
    Ok(u32::from_be_bytes(bytes(reader)?))
}
fn end(reader: &mut impl Seek, length: u64, limit: u64) -> Result<u64> {
    reader
        .stream_position()
        .map_err(|_| INVALID)?
        .checked_add(length)
        .filter(|p| *p <= limit)
        .ok_or(INVALID)
}
fn jump(reader: &mut impl Seek, position: u64) -> Result<()> {
    reader
        .seek(SeekFrom::Start(position))
        .map(|_| ())
        .map_err(|_| INVALID)
}
#[cfg(test)]
fn resources(reader: &mut (impl Read + Seek), limit: u64) -> Result<Option<Vec<u8>>> {
    let length = u64::from(long(reader)?);
    let limit = end(reader, length, limit)?;
    let mut profile = None;
    while reader.stream_position().map_err(|_| INVALID)? < limit {
        if bytes::<4>(reader)? != *b"8BIM" {
            return Err("不支持的图像资源签名");
        }
        let id = word(reader)?;
        let length = u64::from(bytes::<1>(reader)?[0]);
        let position = end(reader, length + (length + 1) % 2, limit)?;
        jump(reader, position)?;
        let length = u64::from(long(reader)?);
        let position = end(reader, length + length % 2, limit)?;
        if id == 1039 {
            if length > 4 * 1024 * 1024 {
                return Err("色彩配置超过 4 MB 限制");
            }
            let mut data = vec![0; length as usize];
            reader.read_exact(&mut data).map_err(|_| INVALID)?;
            profile = Some(data);
        }
        jump(reader, position)?;
    }
    Ok(profile)
}
fn unpack(input: &[u8], output: &mut [u8]) -> Result<()> {
    let (mut from, mut to) = (0, 0);
    while from < input.len() {
        let code = input[from];
        from += 1;
        if code == 128 {
            continue;
        }
        let count = if code < 128 {
            usize::from(code) + 1
        } else {
            257 - usize::from(code)
        };
        if count > output.len().saturating_sub(to) {
            return Err("RLE 行解压长度无效");
        }
        if code < 128 {
            let data = input.get(from..from + count).ok_or(INVALID)?;
            output[to..to + count].copy_from_slice(data);
            from += count;
        } else {
            output[to..to + count].fill(*input.get(from).ok_or(INVALID)?);
            from += 1;
        }
        to += count;
    }
    if to != output.len() {
        return Err("RLE 行数据不足");
    }
    Ok(())
}
pub(crate) fn read_cancellable(path: &Path, cancelled: impl Fn() -> bool) -> Result<Image> {
    let document = Document::open(path)?;
    let raster = document.render(document.full(), PREVIEW_EDGE, cancelled)?;
    let note = document.note();
    Ok(Image {
        raster,
        note,
        document: Some(document),
    })
}
#[cfg(test)]
fn decode(reader: &mut (impl Read + Seek), limit: u64) -> Result<Image> {
    if bytes::<4>(reader)? != *b"8BPS" {
        return Err("不是 PSD 文件");
    }
    if word(reader)? != 1 {
        return Err("暂不支持 PSB");
    }
    if bytes::<6>(reader)? != [0; 6] {
        return Err(INVALID);
    }
    let channels = usize::from(word(reader)?);
    let height = long(reader)?;
    let width = long(reader)?;
    let depth = word(reader)?;
    let mode = word(reader)?;
    if depth != 8 {
        return Err("暂只支持 8 位 PSD");
    }
    let colors = match mode {
        1 => 1,
        3 => 3,
        4 => 4,
        _ => return Err("暂不支持此颜色模式"),
    };
    if !(colors..=56).contains(&channels) {
        return Err("通道数量无效");
    }
    let pixels = u64::from(width) * u64::from(height);
    if width == 0 || height == 0 || width > 30000 || height > 30000 || pixels > 64_000_000 {
        return Err("图片超过 6400 万像素或尺寸限制");
    }
    let color_length = u64::from(long(reader)?);
    let position = end(reader, color_length, limit)?;
    jump(reader, position)?;
    let profile = resources(reader, limit)?;
    let layer_length = u64::from(long(reader)?);
    let position = end(reader, layer_length, limit)?;
    let mut alpha = false;
    if layer_length >= 4 {
        let info_length = u64::from(long(reader)?);
        if info_length > layer_length - 4 {
            return Err(INVALID);
        }
        if info_length >= 2 {
            alpha = i16::from_be_bytes(bytes(reader)?) < 0;
        }
    }
    if alpha && channels <= colors {
        return Err("透明度通道缺失");
    }
    jump(reader, position)?;
    let compression = word(reader)?;
    if compression > 1 {
        return Err("暂不支持 ZIP 压缩");
    }
    let mut lengths = Vec::new();
    if compression == 1 {
        lengths.reserve(channels * height as usize);
        for _ in 0..channels * height as usize {
            lengths.push(word(reader)?);
        }
        let total: u64 = lengths.iter().map(|n| u64::from(*n)).sum();
        end(reader, total, limit)?;
    } else {
        end(reader, pixels * channels as u64, limit)?;
    }
    let mut data = vec![0u8; pixels as usize * 4];
    if mode != 4 {
        for p in data.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
    }
    let mut row = vec![0; width as usize];
    let mut packed = Vec::new();
    // K is the fourth color channel, not alpha. The composite transparency is
    // stored separately and must not pass through the CMYK color transform.
    let mut cmyk_alpha = (mode == 4 && alpha).then(|| vec![0; pixels as usize]);
    for channel in 0..channels {
        for y in 0..height as usize {
            if compression == 0 {
                reader.read_exact(&mut row).map_err(|_| INVALID)?;
            } else {
                packed.resize(usize::from(lengths[channel * height as usize + y]), 0);
                reader.read_exact(&mut packed).map_err(|_| INVALID)?;
                unpack(&packed, &mut row)?;
            }
            if channel == colors {
                if let Some(plane) = &mut cmyk_alpha {
                    plane[y * width as usize..][..width as usize].copy_from_slice(&row);
                }
            }
            let destination = match (mode, channel) {
                (3, 0) => Some(2),
                (3, 1) => Some(1),
                (3, 2) => Some(0),
                (1, 0) => Some(0),
                (4, 0..=3) => Some(channel),
                (_, c) if alpha && c == colors && mode != 4 => Some(3),
                _ => None,
            };
            if let Some(c) = destination {
                for (p, value) in data[y * width as usize * 4..][..width as usize * 4]
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(&row)
                {
                    p[c] = *value;
                }
            }
        }
    }
    let mut note = None;
    if mode == 4 {
        if let Some(plane) = &cmyk_alpha {
            unmatte_cmyk(&mut data, plane);
        }
        for value in &mut data {
            *value = 255 - *value;
        }
        if let Some(profile) = profile {
            data = cmyk_to_srgb(width, height, &data, &profile)?;
            note = Some("CMYK · ICC 转 sRGB");
        } else {
            for p in data.as_chunks_mut::<4>().0 {
                let k = 255 - u16::from(p[3]);
                let rgb =
                    [p[0], p[1], p[2]].map(|c| (((255 - u16::from(c)) * k + 127) / 255) as u8);
                p.copy_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
            }
            note = Some("CMYK 近似色 · 无 ICC");
        }
        if let Some(plane) = cmyk_alpha {
            // The source is straight CMYK now. Color management must precede
            // the single RGB premultiplication used by the Windows renderer.
            apply_alpha(&mut data, &plane);
        }
    } else {
        if profile.is_some() {
            note = Some("未应用 RGB/灰度 ICC");
        }
        for p in data.as_chunks_mut::<4>().0 {
            if mode == 1 {
                p[1] = p[0];
                p[2] = p[0];
            }
            if alpha {
                // Photoshop stores the composite over a white matte. Subtracting
                // the matte yields premultiplied channels directly, without a
                // lossy unpremultiply/premultiply round trip.
                let matte = 255 - p[3];
                for c in &mut p[..3] {
                    *c = c.saturating_sub(matte);
                }
            }
        }
    }
    Ok(Image {
        raster: Raster {
            width,
            height,
            pixels: data,
        },
        note,
        document: None,
    })
}
fn unmatte_cmyk(pixels: &mut [u8], alpha: &[u8]) {
    // Photoshop's inverted CMYK composite stores white as 255 in every ink
    // channel. Recover straight ink values before the nonlinear ICC transform;
    // subtracting a white matte after RGB conversion would distort soft edges.
    for (pixel, alpha) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(alpha) {
        if *alpha == 0 {
            pixel.fill(255);
            continue;
        }
        let matte = 255 - *alpha;
        for value in pixel {
            *value = ((u32::from(value.saturating_sub(matte)) * 255 + u32::from(*alpha) / 2)
                / u32::from(*alpha)) as u8;
        }
    }
}
fn apply_alpha(pixels: &mut [u8], alpha: &[u8]) {
    for (pixel, alpha) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(alpha) {
        for color in &mut pixel[..3] {
            *color = ((u16::from(*color) * u16::from(*alpha) + 127) / 255) as u8;
        }
        pixel[3] = *alpha;
    }
}
fn cmyk_to_srgb(width: u32, height: u32, data: &[u8], profile: &[u8]) -> Result<Vec<u8>> {
    use windows::Win32::Graphics::Imaging::*;
    crate::icon_work::with_gfx(|g| unsafe {
        let source = g
            .wic
            .CreateBitmapFromMemory(
                width,
                height,
                &GUID_WICPixelFormat32bppCMYK,
                width * 4,
                data,
            )
            .ok()?;
        let input = g.wic.CreateColorContext().ok()?;
        input.InitializeFromMemory(profile).ok()?;
        let output = g.wic.CreateColorContext().ok()?;
        output.InitializeFromExifColorSpace(1).ok()?;
        let transform = g.wic.CreateColorTransformer().ok()?;
        transform
            .Initialize(&source, &input, &output, &GUID_WICPixelFormat32bppPBGRA)
            .ok()?;
        let mut pixels = vec![0; data.len()];
        transform
            .CopyPixels(std::ptr::null(), width * 4, &mut pixels)
            .ok()?;
        Some(pixels)
    })
    .flatten()
    .ok_or("CMYK 色彩配置转换失败")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    fn fixture(mode: u16, channels: u16, alpha: bool, compression: u16, rows: &[&[u8]]) -> Vec<u8> {
        let mut out = b"8BPS".to_vec();
        out.extend(1u16.to_be_bytes());
        out.extend([0; 6]);
        out.extend(channels.to_be_bytes());
        out.extend(1u32.to_be_bytes());
        out.extend(2u32.to_be_bytes());
        out.extend(8u16.to_be_bytes());
        out.extend(mode.to_be_bytes());
        out.extend([0; 8]);
        if alpha {
            out.extend(6u32.to_be_bytes());
            out.extend(2u32.to_be_bytes());
            out.extend((-1i16).to_be_bytes());
        } else {
            out.extend(0u32.to_be_bytes());
        }
        out.extend(compression.to_be_bytes());
        if compression == 1 {
            for r in rows {
                out.extend((r.len() as u16).to_be_bytes());
            }
        }
        for row in rows {
            out.extend_from_slice(row);
        }
        out
    }
    #[test]
    fn composite_raw_rle_channel_order_and_white_matte_alpha() {
        for (compression, rows) in [
            (
                0,
                vec![vec![255, 127], vec![0, 127], vec![0, 255], vec![255, 128]],
            ),
            (
                1,
                vec![
                    vec![1, 255, 127],
                    vec![1, 0, 127],
                    vec![1, 0, 255],
                    vec![1, 255, 128],
                ],
            ),
        ] {
            let rows: Vec<_> = rows.iter().map(Vec::as_slice).collect();
            let bytes = fixture(3, 4, true, compression, &rows);
            let image = decode(&mut Cursor::new(&bytes), bytes.len() as u64).unwrap();
            assert_eq!(image.raster.pixels, [0, 0, 255, 255, 128, 0, 0, 128]);
        }
        let bytes = fixture(
            4,
            4,
            false,
            0,
            &[&[255, 0], &[0, 255], &[0, 255], &[255, 255]],
        );
        let image = decode(&mut Cursor::new(&bytes), bytes.len() as u64).unwrap();
        assert_eq!(image.raster.pixels, [0, 0, 255, 255, 255, 255, 0, 255]);
        assert!(image.note.unwrap().contains("近似"));
    }
    #[test]
    fn bounds_unsupported_formats_and_truncation_fail_before_unbounded_allocations() {
        let source = fixture(3, 3, false, 0, &[&[1, 2], &[3, 4], &[5, 6]]);
        for length in 0..source.len() {
            assert!(decode(&mut Cursor::new(&source[..length]), length as u64).is_err());
        }
        for (offset, value) in [(4, 2u16), (22, 16), (24, 9)] {
            let mut bytes = source.clone();
            bytes[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
            assert!(decode(&mut Cursor::new(&bytes), bytes.len() as u64).is_err());
        }
        let mut huge = source.clone();
        huge[18..22].copy_from_slice(&30000u32.to_be_bytes());
        huge[14..18].copy_from_slice(&30000u32.to_be_bytes());
        assert!(decode(&mut Cursor::new(&huge), huge.len() as u64).is_err());
        for packed in [&[255, 8][..], &[3, 1, 2, 3][..], &[0, 1][..], &[128][..]] {
            assert!(unpack(packed, &mut [0; 3]).is_err());
        }
        assert!(unpack(&[254, 9], &mut [0; 3]).is_ok());
    }
    #[test]
    fn cmyk_transparency_keeps_black_separate_and_unmattes_before_color_conversion() {
        for compression in [0, 1] {
            let original: Vec<Vec<u8>> = vec![
                vec![255, 255],
                vec![127, 0],
                vec![127, 0],
                vec![255, 128],
                vec![128, 255],
            ];
            let rows: Vec<Vec<u8>> = original
                .into_iter()
                .map(|row| {
                    if compression == 0 {
                        row
                    } else {
                        [vec![1], row].concat()
                    }
                })
                .collect();
            let rows: Vec<_> = rows.iter().map(Vec::as_slice).collect();
            let bytes = fixture(4, 5, true, compression, &rows);
            let image = decode(&mut Cursor::new(&bytes), bytes.len() as u64).unwrap();
            assert_eq!(image.raster.pixels, [0, 0, 128, 128, 0, 0, 128, 255]);
            // A saved selection/spot channel is not composite transparency.
            let bytes = fixture(4, 5, false, compression, &rows);
            let image = decode(&mut Cursor::new(&bytes), bytes.len() as u64).unwrap();
            assert_eq!(image.raster.pixels, [127, 127, 255, 255, 0, 0, 128, 255]);
        }
        let mut colors = vec![10, 100, 250, 255, 10, 100, 250, 255, 10, 100, 250, 255];
        apply_alpha(&mut colors, &[0, 128, 255]);
        assert_eq!(colors, [0, 0, 0, 0, 5, 50, 125, 128, 10, 100, 250, 255]);
    }
}
