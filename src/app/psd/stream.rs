//! Bounded, seekable PSD composite reader. Never retains a full channel plane.
use super::*;
use std::sync::Arc;

pub(crate) const PREVIEW_EDGE: u32 = 1536;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Region {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}
#[derive(Clone, Debug)]
struct Ink {
    rgb: [u8; 3],
    solidity: u16,
}
#[derive(Debug)]
pub(crate) struct Document {
    path: std::path::PathBuf,
    length: u64,
    modified: Option<std::time::SystemTime>,
    pub width: u32,
    pub height: u32,
    channels: usize,
    mode: u16,
    alpha: bool,
    compression: u16,
    start: u64,
    offsets: Vec<u64>,
    profile: Option<Vec<u8>>,
    inks: Vec<Ink>,
}
impl Document {
    pub fn full(&self) -> Region {
        Region {
            x: 0,
            y: 0,
            w: self.width,
            h: self.height,
        }
    }
    pub fn open(path: &Path) -> Result<Arc<Self>> {
        let file = File::open(path).map_err(|_| "无法读取文件")?;
        let meta = file.metadata().map_err(|_| INVALID)?;
        let limit = meta.len();
        let mut r = BufReader::with_capacity(256 * 1024, file);
        if bytes::<4>(&mut r)? != *b"8BPS" || word(&mut r)? != 1 {
            return Err("暂不支持此 PSD/PSB 版本");
        }
        if bytes::<6>(&mut r)? != [0; 6] {
            return Err(INVALID);
        }
        let channels = usize::from(word(&mut r)?);
        let height = long(&mut r)?;
        let width = long(&mut r)?;
        let depth = word(&mut r)?;
        let mode = word(&mut r)?;
        if depth != 8 {
            return Err("暂只支持 8 位 PSD");
        }
        let colors = match mode {
            1 => 1,
            3 => 3,
            4 => 4,
            7 => 1,
            _ => return Err("暂不支持此颜色模式"),
        };
        if !(colors..=56).contains(&channels)
            || width == 0
            || height == 0
            || width > 30000
            || height > 30000
        {
            return Err("PSD 尺寸或通道数量无效");
        }
        let length = u64::from(long(&mut r)?);
        let next = end(&mut r, length, limit)?;
        jump(&mut r, next)?;
        let length = u64::from(long(&mut r)?);
        let resource_end = end(&mut r, length, limit)?;
        let (mut profile, mut modern, mut legacy, mut ids, mut alternate) =
            (None, None, None, None, None);
        while r.stream_position().map_err(|_| INVALID)? < resource_end {
            if bytes::<4>(&mut r)? != *b"8BIM" {
                return Err(INVALID);
            }
            let id = word(&mut r)?;
            let n = u64::from(bytes::<1>(&mut r)?[0]);
            let next = end(&mut r, n + (n + 1) % 2, resource_end)?;
            jump(&mut r, next)?;
            let n = u64::from(long(&mut r)?);
            let next = end(&mut r, n + n % 2, resource_end)?;
            if matches!(id, 1039 | 1077 | 1007 | 1053 | 1067) {
                if n > if id == 1039 {
                    4 * 1024 * 1024
                } else {
                    4 + 56 * 14
                } {
                    return Err("PSD 色彩资源过大");
                }
                let mut data = vec![0; n as usize];
                r.read_exact(&mut data).map_err(|_| INVALID)?;
                match id {
                    1039 => profile = Some(data),
                    1077 => modern = Some(data),
                    1007 => legacy = Some(data),
                    1053 => ids = Some(data),
                    _ => alternate = Some(data),
                }
            }
            jump(&mut r, next)?;
        }
        let mut inks = if mode == 7 {
            if let Some(data) = modern {
                parse_inks(&data, true)?
            } else if let Some(data) = legacy {
                parse_inks(&data, false)?
            } else {
                return Err("多通道 PSD 缺少专色显示资料，无法可靠合成");
            }
        } else {
            vec![]
        };
        if mode == 7 && inks.len() != channels {
            return Err("专色显示资料与通道数量不一致");
        }
        // ID 1067 records the calibrated alternate color keyed by channel ID,
        // often Lab for process/custom inks. Never associate it by list order.
        if mode == 7 {
            if let (Some(ids), Some(alternate)) = (ids, alternate) {
                if ids.len() != channels * 4 {
                    return Err("专色通道标识数量无效");
                }
                let mut a = std::io::Cursor::new(alternate.as_slice());
                if word(&mut a)? != 1 {
                    return Err("专色替代色版本不支持");
                }
                let count = usize::from(word(&mut a)?);
                if count > 56 || alternate.len() != 4 + count * 14 {
                    return Err("专色替代色资料无效");
                }
                for _ in 0..count {
                    let id = long(&mut a)?;
                    let space = word(&mut a)?;
                    let c = [word(&mut a)?, word(&mut a)?, word(&mut a)?, word(&mut a)?];
                    if let Ok(rgb) = color_rgb(space, c) {
                        for (ink, source) in inks.iter_mut().zip(ids.as_chunks::<4>().0) {
                            if u32::from_be_bytes(*source) == id {
                                ink.rgb = rgb;
                            }
                        }
                    }
                }
            }
        }
        let length = u64::from(long(&mut r)?);
        let next = end(&mut r, length, limit)?;
        let mut alpha = false;
        if length >= 4 {
            let n = u64::from(long(&mut r)?);
            if n > length - 4 {
                return Err(INVALID);
            }
            if n >= 2 {
                alpha = i16::from_be_bytes(bytes(&mut r)?) < 0;
            }
        }
        if mode == 7 {
            alpha = false;
        }
        if alpha && channels <= colors {
            return Err("透明度通道缺失");
        }
        jump(&mut r, next)?;
        let compression = word(&mut r)?;
        if compression > 1 {
            return Err("暂不支持 ZIP 压缩的 PSD");
        }
        let mut offsets = vec![];
        let rows = channels * height as usize;
        let start;
        if compression == 1 {
            let data_start = end(&mut r, rows as u64 * 2, limit)?;
            offsets.reserve(rows + 1);
            offsets.push(data_start);
            for _ in 0..rows {
                let n = u64::from(word(&mut r)?);
                let next = offsets
                    .last()
                    .unwrap()
                    .checked_add(n)
                    .filter(|p| *p <= limit)
                    .ok_or(INVALID)?;
                offsets.push(next);
            }
            start = data_start;
        } else {
            start = r.stream_position().map_err(|_| INVALID)?;
            end(
                &mut r,
                u64::from(width) * u64::from(height) * channels as u64,
                limit,
            )?;
        }
        Ok(Arc::new(Self {
            path: path.into(),
            length: limit,
            modified: meta.modified().ok(),
            width,
            height,
            channels,
            mode,
            alpha,
            compression,
            start,
            offsets,
            profile,
            inks,
        }))
    }
    pub fn note(&self) -> Option<&'static str> {
        match self.mode {
            7 => Some("专色模拟预览"),
            4 if self.profile.is_some() => Some("CMYK · ICC 转 sRGB"),
            4 => Some("CMYK 近似色 · 无 ICC"),
            _ if self.profile.is_some() => Some("未应用 RGB/灰度 ICC"),
            _ => None,
        }
    }
    /// Area-filter each channel, then composite into one bounded BGRA image.
    pub fn render(
        &self,
        region: Region,
        edge: u32,
        cancelled: impl Fn() -> bool,
    ) -> Result<Raster> {
        if edge == 0 || edge > 2048 {
            return Err("预览区域无效");
        }
        let k = (f64::from(edge) / f64::from(region.w.max(region.h))).min(1.);
        let w = (f64::from(region.w) * k).round().max(1.) as u32;
        let h = (f64::from(region.h) * k).round().max(1.) as u32;
        self.render_size(region, w, h, &cancelled)
    }
    pub(super) fn render_exact(
        &self,
        region: Region,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Raster> {
        self.render_size(region, region.w, region.h, cancelled)
    }
    fn render_size(
        &self,
        region: Region,
        w: u32,
        h: u32,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Raster> {
        if region.w == 0
            || region.h == 0
            || region
                .x
                .checked_add(region.w)
                .is_none_or(|n| n > self.width)
            || region
                .y
                .checked_add(region.h)
                .is_none_or(|n| n > self.height)
            || w == 0
            || h == 0
            || u64::from(w) * u64::from(h) > 4_194_304
        {
            return Err("预览区域无效");
        }
        if cancelled() {
            return Err("已取消");
        }
        let file = File::open(&self.path).map_err(|_| "无法读取文件")?;
        let meta = file.metadata().map_err(|_| INVALID)?;
        if meta.len() != self.length || meta.modified().ok() != self.modified {
            return Err("PSD 已被修改，请重新打开预览");
        }
        let mut r = BufReader::with_capacity(256 * 1024, file);
        let n = w as usize * h as usize;
        let mut pixels = vec![if self.mode == 7 { 255 } else { 0 }; n * 4];
        if self.mode != 4 {
            for p in pixels.as_chunks_mut::<4>().0 {
                p[3] = 255;
            }
        }
        let colors = match self.mode {
            1 => 1,
            3 => 3,
            4 => 4,
            _ => self.channels,
        };
        let mut alpha = None;
        for channel in 0..self.channels {
            if channel >= colors && !(self.alpha && channel == colors) {
                continue;
            }
            let plane = self.plane(&mut r, channel, region, w, h, cancelled)?;
            if self.mode == 7 {
                composite_ink(&mut pixels, &plane, &self.inks[channel]);
            } else if channel == colors {
                alpha = Some(plane);
            } else {
                let dst = if self.mode == 3 { 2 - channel } else { channel };
                for (p, v) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(plane) {
                    p[dst] = v;
                }
            }
        }
        if cancelled() {
            return Err("已取消");
        }
        if self.mode == 4 {
            if let Some(a) = &alpha {
                unmatte_cmyk(&mut pixels, a);
            }
            for c in &mut pixels {
                *c = 255 - *c;
            }
            if let Some(profile) = &self.profile {
                pixels = cmyk_to_srgb(w, h, &pixels, profile)?;
            } else {
                for p in pixels.as_chunks_mut::<4>().0 {
                    let k = 255 - u16::from(p[3]);
                    let rgb =
                        [p[0], p[1], p[2]].map(|v| (((255 - u16::from(v)) * k + 127) / 255) as u8);
                    p.copy_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
                }
            }
            if let Some(a) = alpha {
                apply_alpha(&mut pixels, &a);
            }
        } else if self.mode != 7 {
            for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if self.mode == 1 {
                    p[1] = p[0];
                    p[2] = p[0];
                }
                if let Some(a) = &alpha {
                    p[3] = a[i];
                    for c in &mut p[..3] {
                        *c = c.saturating_sub(255 - a[i]);
                    }
                }
            }
        }
        let meta = r.get_ref().metadata().map_err(|_| INVALID)?;
        if meta.len() != self.length || meta.modified().ok() != self.modified {
            return Err("PSD 已被修改，请重新打开预览");
        }
        Ok(Raster {
            width: w,
            height: h,
            pixels,
        })
    }
    fn plane(
        &self,
        r: &mut (impl Read + Seek),
        channel: usize,
        rect: Region,
        w: u32,
        h: u32,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>> {
        let mut out = vec![0; w as usize * h as usize];
        let mut row = vec![0; self.width as usize];
        let mut prefix = vec![0u32; rect.w as usize + 1];
        let mut packed = vec![];
        let mut cached = None;
        let mut position = None;
        if w == rect.w && h == rect.h {
            for y in 0..h {
                if cancelled() {
                    return Err("已取消");
                }
                let index = channel * self.height as usize + (rect.y + y) as usize;
                if self.compression == 0 {
                    let at = self.start + index as u64 * u64::from(self.width);
                    if position != Some(at) {
                        jump(r, at)?;
                    }
                    r.read_exact(&mut row).map_err(|_| INVALID)?;
                    position = Some(at + u64::from(self.width));
                } else {
                    if position != Some(self.offsets[index]) {
                        jump(r, self.offsets[index])?;
                    }
                    packed.resize((self.offsets[index + 1] - self.offsets[index]) as usize, 0);
                    r.read_exact(&mut packed).map_err(|_| INVALID)?;
                    unpack(&packed, &mut row)?;
                    position = Some(self.offsets[index + 1]);
                }
                out[y as usize * w as usize..][..w as usize]
                    .copy_from_slice(&row[rect.x as usize..][..w as usize]);
            }
            return Ok(out);
        }
        let denominator = u64::from(rect.w) * u64::from(rect.h);
        let mut sums = vec![0u64; w as usize];
        for dy in 0..h {
            sums.fill(0);
            let ya = u64::from(dy) * u64::from(rect.h);
            let yb = u64::from(dy + 1) * u64::from(rect.h);
            for sy in ya / u64::from(h)..yb.div_ceil(u64::from(h)) {
                if cancelled() {
                    return Err("已取消");
                }
                let y = rect.y + sy as u32;
                if cached != Some(y) {
                    let index = channel * self.height as usize + y as usize;
                    if self.compression == 0 {
                        let at = self.start + index as u64 * u64::from(self.width);
                        if position != Some(at) {
                            jump(r, at)?;
                        }
                        r.read_exact(&mut row).map_err(|_| INVALID)?;
                        position = Some(at + u64::from(self.width));
                    } else {
                        if position != Some(self.offsets[index]) {
                            jump(r, self.offsets[index])?;
                        }
                        packed.resize((self.offsets[index + 1] - self.offsets[index]) as usize, 0);
                        r.read_exact(&mut packed).map_err(|_| INVALID)?;
                        unpack(&packed, &mut row)?;
                        position = Some(self.offsets[index + 1]);
                    }
                    let source = &row[rect.x as usize..][..rect.w as usize];
                    prefix[0] = 0;
                    for (i, v) in source.iter().enumerate() {
                        prefix[i + 1] = prefix[i] + u32::from(*v);
                    }
                    cached = Some(y);
                }
                let weight = yb.min((sy + 1) * u64::from(h)) - ya.max(sy * u64::from(h));
                for (dx, sum) in sums.iter_mut().enumerate() {
                    let a = dx as u64 * u64::from(rect.w);
                    let b = (dx as u64 + 1) * u64::from(rect.w);
                    let integral = |at: u64| {
                        let i = (at / u64::from(w)) as usize;
                        u64::from(prefix[i]) * u64::from(w)
                            + if i < rect.w as usize {
                                u64::from(row[rect.x as usize + i]) * (at % u64::from(w))
                            } else {
                                0
                            }
                    };
                    *sum += (integral(b) - integral(a)) * weight;
                }
            }
            for (dst, sum) in out[dy as usize * w as usize..][..w as usize]
                .iter_mut()
                .zip(&sums)
            {
                *dst = ((sum + denominator / 2) / denominator) as u8;
            }
        }
        Ok(out)
    }
}
fn parse_inks(data: &[u8], modern: bool) -> Result<Vec<Ink>> {
    let mut r = std::io::Cursor::new(data);
    if modern && long(&mut r)? != 1 {
        return Err("专色显示资料版本不支持");
    }
    let size = if modern { 13 } else { 14 };
    let remaining = data.len() - r.position() as usize;
    if remaining == 0 || !remaining.is_multiple_of(size) || remaining / size > 56 {
        return Err("专色显示资料无效");
    }
    let mut inks = vec![];
    for _ in 0..remaining / size {
        let space = word(&mut r)?;
        let c = [word(&mut r)?, word(&mut r)?, word(&mut r)?, word(&mut r)?];
        let solidity = word(&mut r)?;
        let mode = bytes::<1>(&mut r)?[0];
        if !modern {
            bytes::<1>(&mut r)?;
        }
        if solidity > 100 || mode != 2 {
            return Err("多通道 PSD 含非专色通道，暂无法可靠合成");
        }
        let rgb = color_rgb(space, c)?;
        inks.push(Ink { rgb, solidity });
    }
    Ok(inks)
}
fn color_rgb(space: u16, c: [u16; 4]) -> Result<[u8; 3]> {
    Ok(match space {
        0 => [c[0], c[1], c[2]].map(|v| ((u32::from(v) + 128) / 257) as u8),
        // Adobe Color structure: 0 is 100% ink, 65535 is no ink.
        2 => [c[0], c[1], c[2]]
            .map(|v| ((u64::from(v) * u64::from(c[3]) * 255 + 2147418112) / 4294836225) as u8),
        8 if c[0] <= 10000 => [((u32::from(c[0]) * 255 + 5000) / 10000) as u8; 3],
        7 => lab_rgb(c),
        _ => return Err("专色使用了暂不支持的显示色空间"),
    })
}
fn lab_rgb(c: [u16; 4]) -> [u8; 3] {
    let l = f64::from(c[0]) / 100.;
    let a = f64::from(c[1] as i16) / 100.;
    let b = f64::from(c[2] as i16) / 100.;
    let y = (l + 16.) / 116.;
    let f = |v: f64| {
        if v > 6. / 29. {
            v * v * v
        } else {
            3. * (6f64 / 29.).powi(2) * (v - 4. / 29.)
        }
    };
    let (x, y, z) = (f(y + a / 500.) * 0.96422, f(y), f(y - b / 200.) * 0.82521);
    // Bradford D50 -> D65, followed by linear sRGB and its transfer curve.
    let (x, y, z) = (
        0.9555766 * x - 0.0230393 * y + 0.0631636 * z,
        -0.0282895 * x + 1.0099416 * y + 0.0210077 * z,
        0.0122982 * x - 0.0204830 * y + 1.3299098 * z,
    );
    [
        3.2404542 * x - 1.5371385 * y - 0.4985314 * z,
        -0.969266 * x + 1.8760108 * y + 0.041556 * z,
        0.0556434 * x - 0.2040259 * y + 1.0572252 * z,
    ]
    .map(|v| {
        let v = v.clamp(0., 1.);
        ((if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        }) * 255.)
            .round() as u8
    })
}
fn composite_ink(pixels: &mut [u8], plane: &[u8], ink: &Ink) {
    for (p, mask) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(plane) {
        if *mask == 255 {
            continue;
        }
        let coverage = 255 - u32::from(*mask);
        for (dst, color) in p[..3].iter_mut().zip(ink.rgb.iter().rev()) {
            let base = u64::from(*dst);
            let color = u64::from(*color);
            let a = u64::from(coverage);
            let multiply = base * (65025 - a * (255 - color));
            let normal = (base * (255 - a) + color * a) * 255;
            *dst = ((multiply * (100 - u64::from(ink.solidity))
                + normal * u64::from(ink.solidity)
                + 3251250)
                / 6502500) as u8;
        }
    }
}
