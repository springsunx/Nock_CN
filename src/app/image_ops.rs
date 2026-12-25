//! Lossless image orientation; export uses original encoded pixels on a worker.
use super::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows::Win32::UI::Shell::SHCreateMemStream;

pub(super) const WM_READY: u32 = WM_APP + 55;
// The low word of Shell key messages has room for a copy command, independent
// of whether Ctrl has already been released when the owner receives it.
pub(super) const COPY_KEY: u16 = 0x8043;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Key {
    Left,
    Right,
    Horizontal,
    Vertical,
    Fit,
    Copy,
}
impl Key {
    pub(super) fn from_code(code: u16) -> Option<Self> {
        Some(match code {
            0x4c => Self::Left,
            0x52 => Self::Right,
            0x48 => Self::Horizontal,
            0x56 => Self::Vertical,
            0x46 => Self::Fit,
            COPY_KEY => Self::Copy,
            _ => return None,
        })
    }
    pub(super) fn code(vk: u16, ctrl: bool, shift: bool, alt: bool, win: bool) -> Option<u16> {
        if shift || alt || win {
            return None;
        }
        if ctrl {
            return (vk == 0x43).then_some(COPY_KEY);
        }
        Self::from_code(vk).map(|_| vk)
    }
}

/// Canonical orientation: horizontal mirror of the source, then clockwise turns.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Orientation {
    pub turns: u8,
    pub mirror: bool,
}
impl Orientation {
    pub(super) fn source_point(&self, x: u32, y: u32, w: u32, h: u32) -> (u32, u32) {
        let (x, y) = match self.turns {
            0 => (x, y),
            1 => (y, h - 1 - x),
            2 => (w - 1 - x, h - 1 - y),
            _ => (w - 1 - y, x),
        };
        (if self.mirror { w - 1 - x } else { x }, y)
    }
    #[cfg(feature = "psd-preview")]
    pub(super) fn source_view(&self, dest: Rect, view: Rect) -> (Rect, Rect) {
        let (w, h) = self.size(dest.w, dest.h);
        let (cx, cy) = (dest.cx(), dest.cy());
        let source = Rect::new(cx - w / 2., cy - h / 2., w, h);
        let mut bounds = (
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        for (x, y) in [
            (view.x, view.y),
            (view.x + view.w, view.y),
            (view.x, view.y + view.h),
            (view.x + view.w, view.y + view.h),
        ] {
            let (x, y) = (x - cx, y - cy);
            let (x, y) = match self.turns {
                0 => (x, y),
                1 => (y, -x),
                2 => (-x, -y),
                _ => (-y, x),
            };
            let (x, y) = (cx + if self.mirror { -x } else { x }, cy + y);
            bounds.0 = bounds.0.min(x);
            bounds.1 = bounds.1.min(y);
            bounds.2 = bounds.2.max(x);
            bounds.3 = bounds.3.max(y);
        }
        (
            source,
            Rect::new(bounds.0, bounds.1, bounds.2 - bounds.0, bounds.3 - bounds.1),
        )
    }
    pub(super) fn apply(&mut self, key: Key) {
        match key {
            Key::Left => self.turns = (self.turns + 3) % 4,
            Key::Right => self.turns = (self.turns + 1) % 4,
            Key::Horizontal | Key::Vertical => {
                self.turns = (4 + if key == Key::Vertical { 2 } else { 0 } - self.turns) % 4;
                self.mirror = !self.mirror;
            }
            _ => {}
        }
    }
    pub(super) fn size<T>(&self, w: T, h: T) -> (T, T) {
        if self.turns.is_multiple_of(2) {
            (w, h)
        } else {
            (h, w)
        }
    }
}

pub(super) enum CopySource {
    Encoded(Arc<Vec<u8>>),
    Document(super::page_image::Source),
    #[cfg(feature = "psd-preview")]
    Psd(Arc<super::psd::Document>),
}
pub(super) struct CopyRequest {
    pub source: CopySource,
    pub orientation: Orientation,
    pub sequence: u32,
    pub foreground: isize,
}
pub(super) struct CopyReply {
    pub image: Option<capture::ClipboardImage>,
    pub prepared: Option<capture::ClipboardBlocks>,
    sequence: u32,
    foreground: isize,
    pub dimensions: Option<(u32, u32)>,
}
impl CopyReply {
    pub(super) fn put(self, owner: HWND) -> Option<u32> {
        if let Some(blocks) = self.prepared {
            return blocks.put(owner, self.sequence);
        }
        self.image.and_then(|image| image.put(owner))
    }
    pub(super) fn current(&self, sequence: u32, foreground: isize) -> bool {
        self.sequence == sequence && self.foreground == foreground
    }
}
pub(super) type Copier = crate::background::Latest<CopyRequest, CopyReply>;

fn convert(
    wic: &IWICImagingFactory,
    bytes: &[u8],
    orientation: Orientation,
) -> Option<capture::ClipboardImage> {
    unsafe {
        let stream = SHCreateMemStream(Some(bytes))?;
        let decoder = wic
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || w > 32768 || h > 32768 || u64::from(w) * u64::from(h) > 64_000_000 {
            return None;
        }
        let mut source: IWICBitmapSource = frame.cast().ok()?;
        if orientation.mirror {
            let flip = wic.CreateBitmapFlipRotator().ok()?;
            flip.Initialize(&source, WICBitmapTransformFlipHorizontal)
                .ok()?;
            source = flip.cast().ok()?;
        }
        if orientation.turns != 0 {
            let rotate = wic.CreateBitmapFlipRotator().ok()?;
            let angle = [
                WICBitmapTransformRotate0,
                WICBitmapTransformRotate90,
                WICBitmapTransformRotate180,
                WICBitmapTransformRotate270,
            ][orientation.turns as usize];
            rotate.Initialize(&source, angle).ok()?;
            source = rotate.cast().ok()?;
        }
        let png = capture::encode_source_png(wic, &source)?;
        capture::ClipboardImage::from_original_png(wic, png)
    }
}
#[cfg(test)]
pub(super) fn prepare(request: CopyRequest) -> CopyReply {
    prepare_with(request, || false)
}
pub(super) fn prepare_cancellable(
    request: CopyRequest,
    cancel: crate::background::Cancellation,
) -> CopyReply {
    let expected = (request.sequence, request.foreground);
    prepare_with(request, || cancel.cancelled() || context() != expected)
}
fn prepare_with(request: CopyRequest, cancelled: impl Fn() -> bool) -> CopyReply {
    let mut prepared = None;
    let mut dimensions = None;
    let image = if cancelled() {
        None
    } else {
        match request.source {
            CopySource::Encoded(bytes) => {
                crate::icon_work::with_gfx(|g| convert(&g.wic, &bytes, request.orientation))
                    .flatten()
            }
            CopySource::Document(source) => {
                let wic = crate::icon_work::with_gfx(|g| g.wic.clone());
                if let Some((blocks, size)) = wic.and_then(|wic| {
                    super::page_image::copy(&source, &wic, request.orientation, &cancelled)
                }) {
                    prepared = Some(blocks);
                    dimensions = Some(size);
                }
                None
            }
            #[cfg(feature = "psd-preview")]
            CopySource::Psd(doc) => {
                // CMYK ICC conversion borrows this thread's graphics cache too.
                // Retain only the COM factory, never the RefCell borrow, while decoding.
                let wic = crate::icon_work::with_gfx(|g| g.wic.clone());
                prepared = wic
                    .and_then(|wic| super::psd::copy(&doc, &wic, request.orientation, &cancelled));
                None
            }
        }
    };
    CopyReply {
        image,
        prepared,
        dimensions,
        sequence: request.sequence,
        foreground: request.foreground,
    }
}
pub(super) fn context() -> (u32, isize) {
    unsafe {
        (
            GetClipboardSequenceNumber(),
            GetForegroundWindow().0 as isize,
        )
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use windows::Win32::System::Com::*;

    #[test]
    fn orientation_cycles_and_screen_axis_flips_compose_without_pixel_copies() {
        for turns in 0..4 {
            for mirror in [false, true] {
                let start = Orientation { turns, mirror };
                for key in [Key::Left, Key::Right, Key::Horizontal, Key::Vertical] {
                    let mut current = start;
                    for _ in 0..if matches!(key, Key::Left | Key::Right) {
                        4
                    } else {
                        2
                    } {
                        current.apply(key);
                    }
                    assert_eq!(current, start);
                }
                let mut current = start;
                current.apply(Key::Left);
                current.apply(Key::Right);
                assert_eq!(current, start);
                current.apply(Key::Horizontal);
                current.apply(Key::Vertical);
                assert_eq!(
                    current,
                    Orientation {
                        turns: (turns + 2) % 4,
                        mirror
                    }
                );
                assert_eq!(
                    start.size(3, 2),
                    if turns % 2 == 0 { (3, 2) } else { (2, 3) }
                );
            }
        }
        let mut state = Orientation::default();
        state.apply(Key::Right);
        state.apply(Key::Horizontal);
        assert_eq!(
            state,
            Orientation {
                turns: 3,
                mirror: true
            }
        );
    }
    #[test]
    fn image_key_modifiers_only_allow_the_requested_commands() {
        for vk in [0x4c, 0x52, 0x48, 0x56, 0x46] {
            assert_eq!(Key::code(vk, false, false, false, false), Some(vk));
            assert_eq!(Key::code(vk, true, false, false, false), None);
            for (shift, alt, win) in [
                (true, false, false),
                (false, true, false),
                (false, false, true),
            ] {
                assert_eq!(Key::code(vk, false, shift, alt, win), None);
            }
        }
        assert_eq!(Key::code(0x43, true, false, false, false), Some(COPY_KEY));
        assert_eq!(Key::code(0x43, false, false, false, false), None);
        assert_eq!(Key::code(0x43, true, true, false, false), None);
        assert_eq!(Key::code(0x43, true, false, true, false), None);
        assert_eq!(Key::code(0x43, true, false, false, true), None);
        assert_eq!(Key::from_code(0x53), None);
        let packed = COPY_KEY as usize | (123456usize << 16);
        assert_eq!(Key::from_code(packed as u16), Some(Key::Copy));
        let reply = CopyReply {
            image: None,
            prepared: None,
            dimensions: None,
            sequence: 3,
            foreground: 6,
        };
        assert!(reply.current(3, 6));
        assert!(!reply.current(4, 6));
        assert!(!reply.current(3, 7));
    }

    pub(in crate::app) const COLORS: [[u8; 4]; 6] = [
        [20, 40, 220, 255],
        [20, 210, 40, 255],
        [220, 40, 20, 255],
        [20, 200, 220, 255],
        [220, 30, 210, 255],
        [210, 200, 20, 255],
    ];
    pub(in crate::app) fn fixture(
        wic: &IWICImagingFactory,
        w: u32,
        h: u32,
        alpha: bool,
    ) -> Vec<u8> {
        let mut pixels = Vec::with_capacity(w as usize * h as usize * 4);
        for y in 0..h {
            for x in 0..w {
                let mut color = COLORS[((y * 2 / h) * 3 + x * 3 / w) as usize];
                if alpha {
                    color[3] = 64 + (x % 3) as u8 * 64;
                }
                pixels.extend_from_slice(&color);
            }
        }
        unsafe {
            let bitmap = wic
                .CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGRA, w * 4, &pixels)
                .unwrap();
            capture::encode_source_png(wic, &bitmap.cast().unwrap()).unwrap()
        }
    }
    fn decode(wic: &IWICImagingFactory, bytes: &[u8]) -> (u32, u32, Vec<u8>) {
        unsafe {
            let stream = SHCreateMemStream(Some(bytes)).unwrap();
            let frame = wic
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .unwrap()
                .GetFrame(0)
                .unwrap();
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h).unwrap();
            let converter = wic.CreateFormatConverter().unwrap();
            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.,
                    WICBitmapPaletteTypeCustom,
                )
                .unwrap();
            let mut pixels = vec![0; w as usize * h as usize * 4];
            converter
                .CopyPixels(std::ptr::null(), w * 4, &mut pixels)
                .unwrap();
            (w, h, pixels)
        }
    }
    pub(in crate::app) fn reference(turns: u8, mirror: bool) -> Vec<Vec<usize>> {
        let mut rows = vec![vec![0, 1, 2], vec![3, 4, 5]];
        if mirror {
            for row in &mut rows {
                row.reverse();
            }
        }
        for _ in 0..turns {
            rows = (0..rows[0].len())
                .map(|x| (0..rows.len()).rev().map(|y| rows[y][x]).collect())
                .collect();
        }
        rows
    }
    #[test]
    #[ignore = "isolated Windows WIC fixture; validates PNG/DIB pixels without changing clipboard"]
    fn native_image_copy_keeps_original_pixels_alpha_and_all_eight_orientations() {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        }
        let gfx = Gfx::new(16, 16, 1.).unwrap();
        let original = fixture(&gfx.wic, 3, 2, false);
        for turns in 0..4 {
            for mirror in [false, true] {
                let image = convert(&gfx.wic, &original, Orientation { turns, mirror }).unwrap();
                let (w, h, pixels) = decode(&gfx.wic, image.png.as_ref().unwrap());
                let expected = reference(turns, mirror);
                assert_eq!((w, h), (expected[0].len() as u32, expected.len() as u32));
                let stride = (w as usize * 3 + 3) & !3;
                assert_eq!(
                    i32::from_le_bytes(image.dib[4..8].try_into().unwrap()),
                    w as i32
                );
                assert_eq!(
                    i32::from_le_bytes(image.dib[8..12].try_into().unwrap()),
                    h as i32
                );
                for (y, row) in expected.iter().enumerate() {
                    for (x, index) in row.iter().enumerate() {
                        let color = COLORS[*index];
                        let at = (y * w as usize + x) * 4;
                        assert_eq!(
                            &pixels[at..at + 4],
                            &color,
                            "PNG mismatch: {turns}/{mirror} at {x},{y}"
                        );
                        let dib = 40 + (h as usize - 1 - y) * stride + x * 3;
                        assert_eq!(&image.dib[dib..dib + 3], &color[..3]);
                    }
                }
            }
        }
        let transparent = fixture(&gfx.wic, 3, 2, true);
        let (_, _, input) = decode(&gfx.wic, &transparent);
        let image = convert(
            &gfx.wic,
            &transparent,
            Orientation {
                turns: 1,
                mirror: true,
            },
        )
        .unwrap();
        let (w, h, output) = decode(&gfx.wic, image.png.as_ref().unwrap());
        let expected = reference(1, true);
        for (at, index) in expected.into_iter().flatten().enumerate() {
            assert_eq!(
                &output[at * 4..at * 4 + 4],
                &input[index * 4..index * 4 + 4]
            );
        }
        assert_eq!((w, h), (2, 3));
        let wide = fixture(&gfx.wic, 9000, 2, false);
        let image = convert(
            &gfx.wic,
            &wide,
            Orientation {
                turns: 1,
                mirror: false,
            },
        )
        .unwrap();
        let (w, h, _) = decode(&gfx.wic, image.png.as_ref().unwrap());
        assert_eq!((w, h), (2, 9000));
        assert!(convert(&gfx.wic, b"invalid image", Orientation::default()).is_none());
        drop(gfx);
        unsafe {
            CoUninitialize();
        }
    }
}
