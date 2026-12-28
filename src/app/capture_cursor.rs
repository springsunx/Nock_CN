//! A native cursor keeps the crosshair out of the captured pixels.
use super::*;

pub(super) struct Crosshair(pub(super) HCURSOR);

impl Crosshair {
    pub(super) fn new(scale: f32) -> Option<Self> {
        let scale = scale.clamp(1., 3.);
        let size = (35. * scale).round() as usize;
        let center = size / 2;
        let width = (4. * scale).round() as usize;
        let outline = scale.round() as usize;
        let start = center - width / 2;
        let end = start + width;
        let inside = |x, y, inset| {
            let span = inset..size - inset;
            let bar = start + inset..end - inset;
            span.contains(&x) && span.contains(&y) && (bar.contains(&x) || bar.contains(&y))
        };

        // A monochrome cursor stores two word-aligned masks, AND above XOR.
        // Inset the entire cross so the white arms meet at the hotspot.
        let stride = size.div_ceil(16) * 2;
        let plane = stride * size;
        let mut mask = vec![0u8; 2 * plane];
        mask[..plane].fill(0xff);
        for y in 0..size {
            for x in 0..size {
                if !inside(x, y, 0) {
                    continue;
                }
                let i = y * stride + x / 8;
                let bit = 0x80 >> (x % 8);
                mask[i] &= !bit;
                if inside(x, y, outline) {
                    mask[plane + i] |= bit;
                }
            }
        }
        unsafe {
            let bitmap = CreateBitmap(
                size as i32,
                2 * size as i32,
                1,
                1,
                Some(mask.as_ptr().cast()),
            );
            if bitmap.0.is_null() {
                return None;
            }
            let cursor = CreateIconIndirect(&ICONINFO {
                fIcon: false.into(),
                xHotspot: center as u32,
                yHotspot: center as u32,
                hbmMask: bitmap,
                ..Default::default()
            });
            let _ = DeleteObject(bitmap.into());
            cursor.ok().map(|icon| Self(HCURSOR(icon.0)))
        }
    }
}

impl Drop for Crosshair {
    fn drop(&mut self) {
        unsafe {
            if GetCursor() == self.0 {
                SetCursor(LoadCursorW(None, IDC_ARROW).ok());
            }
            let _ = DestroyCursor(self.0);
        }
    }
}

#[cfg(test)]
#[test]
fn picker_crosshair_preserves_hotspot_and_contrast() {
    for (scale, size, width) in [
        (1., 35, 4),
        (1.25, 44, 5),
        (1.5, 53, 6),
        (2., 70, 8),
        (3., 105, 12),
    ] {
        let cursor = Crosshair::new(scale).unwrap();
        let icon = HICON(cursor.0 .0);
        let center = size / 2;
        unsafe {
            let mut info = ICONINFO::default();
            GetIconInfo(icon, &mut info).unwrap();
            let _ = DeleteObject(info.hbmMask.into());
            if !info.hbmColor.0.is_null() {
                let _ = DeleteObject(info.hbmColor.into());
            }
            assert!(!info.fIcon.as_bool());
            assert_eq!(
                (info.xHotspot, info.yHotspot),
                (center as u32, center as u32)
            );

            let frame = Frame::new(size, size).unwrap();
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(dc), &frame.info(), DIB_RGB_COLORS, &mut bits, None, 0)
                .unwrap();
            let old = SelectObject(dc, bmp.into());
            for bg in [0u8, 128, 255] {
                bits.cast::<u8>()
                    .write_bytes(bg, (size * size * 4) as usize);
                DrawIconEx(dc, 0, 0, icon, size, size, 0, None, DI_NORMAL).unwrap();
                let _ = GdiFlush();
                let pixel = |x, y| *bits.cast::<u8>().add(((y * size + x) * 4) as usize);
                assert_eq!(pixel(center, center), 255);
                assert_eq!(pixel(0, 0), bg);
                let edge = scale.round() as i32;
                for i in 0..size {
                    let expected = if i < edge || i >= size - edge { 0 } else { 255 };
                    assert_eq!(pixel(i, center), expected);
                    assert_eq!(pixel(center, i), expected);
                }
                if bg == 128 {
                    assert_eq!(
                        (0..size).filter(|&i| pixel(i, center / 2) != bg).count(),
                        width
                    );
                    assert_eq!(
                        (0..size).filter(|&i| pixel(center / 2, i) != bg).count(),
                        width
                    );
                }
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
        }
    }
}
