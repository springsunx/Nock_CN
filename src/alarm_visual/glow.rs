//! Premultiplied pixels shared by the live layered windows and design previews.
use std::time::Duration;
use windows::Win32::Foundation::{RECT, SIZE};
pub(super) const BAND: f32 = 180.;
pub(super) const FLOW_SECONDS: f64 = 12.;
const COLOR_STEPS: usize = 1024;

pub(super) fn tiles(size: SIZE, scale: f32) -> Vec<RECT> {
    let (w, h) = (size.cx, size.cy);
    if w < 4 || h < 4 {
        return Vec::new();
    }
    let band = ((BAND * scale).ceil() as i32).clamp(1, w.min(h) / 2);
    [
        RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: band,
        },
        RECT {
            left: 0,
            top: h - band,
            right: w,
            bottom: h,
        },
        RECT {
            left: 0,
            top: band,
            right: band,
            bottom: h - band,
        },
        RECT {
            left: w - band,
            top: band,
            right: w,
            bottom: h - band,
        },
    ]
    .into_iter()
    .filter(|r| r.right > r.left && r.bottom > r.top)
    .collect()
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}
fn palette(phase: f32) -> [f32; 3] {
    let stops = [
        (0., [26., 235., 244.]),
        (0.15, [34., 109., 255.]),
        (0.4, [179., 69., 250.]),
        (0.7, [82., 110., 252.]),
        (1., [26., 235., 244.]),
    ];
    let phase = phase.rem_euclid(1.);
    let pair = stops.windows(2).find(|p| phase <= p[1].0).unwrap();
    let t = (phase - pair[0].0) / (pair[1].0 - pair[0].0);
    mix(pair[0].1, pair[1].1, t * t * (3. - 2. * t))
}
pub(super) struct Palette([[u8; 3]; COLOR_STEPS]);
impl Palette {
    pub fn new(elapsed: Duration) -> Self {
        let offset = (elapsed.as_secs_f64().rem_euclid(FLOW_SECONDS) / FLOW_SECONDS) as f32;
        Self(std::array::from_fn(|i| {
            palette(i as f32 / COLOR_STEPS as f32 - offset).map(|c| c.round() as u8)
        }))
    }
}
fn pixel(out: &mut [u8], color: [f32; 3], alpha: f32) {
    let alpha = alpha.clamp(0., 1.);
    out[0] = (color[2] * alpha).round() as u8;
    out[1] = (color[1] * alpha).round() as u8;
    out[2] = (color[0] * alpha).round() as u8;
    out[3] = (255. * alpha).round() as u8;
}

// Geometry is cached once. Every animation frame uses only a shared color
// table and integer blending; no per-pixel trigonometry, allocation or blur.
struct Sample {
    phase: u16,
    alpha: u8,
    light: u8,
}
pub(super) struct Edge {
    samples: Vec<Sample>,
}
impl Edge {
    pub fn new(size: SIZE, tile: RECT, scale: f32) -> Self {
        let (width, height) = (
            (tile.right - tile.left) as usize,
            (tile.bottom - tile.top) as usize,
        );
        let mut samples = Vec::with_capacity(width * height);
        let (w, h) = (size.cx as f32 / scale, size.cy as f32 / scale);
        let radius = 25_f32.min(w.min(h) / 2.);
        for y in 0..height {
            for x in 0..width {
                let px = (tile.left as f32 + x as f32 + 0.5) / scale;
                let py = (tile.top as f32 + y as f32 + 0.5) / scale;
                let qx = (px - w / 2.).abs() - (w / 2. - radius);
                let qy = (py - h / 2.).abs() - (h / 2. - radius);
                let signed = qx.max(0.).hypot(qy.max(0.)) + qx.max(qy).min(0.) - radius;
                let d = (-signed).max(0.);
                let core = (-d / 2.4).exp();
                let mut alpha = if signed > 0. {
                    0.96 * (-signed / 1.4).exp()
                } else {
                    (0.50 * core + 0.72 * (-d / 45.).exp() + 0.38 * (-d / 95.).exp()).min(0.98)
                };
                // Reach exactly transparent before the tile's inner boundary.
                let tail = ((BAND - d) / 45.).clamp(0., 1.);
                alpha *= tail * tail * (3. - 2. * tail);
                // A continuous angular coordinate joins all four tiles, including
                // corners. Subtracting time moves the color wave clockwise.
                let phase = (((py / h - 0.5) * 2.).atan2((px / w - 0.5) * 2.)
                    / std::f32::consts::TAU
                    + 0.375)
                    .rem_euclid(1.);
                samples.push(Sample {
                    phase: ((phase * COLOR_STEPS as f32) as usize % COLOR_STEPS) as u16,
                    alpha: (alpha * 255.).round() as u8,
                    light: (core * 0.23 * 255.).round() as u8,
                });
            }
        }
        Self { samples }
    }
    pub fn render(&self, palette: &Palette, pixels: &mut [u8]) {
        assert_eq!(pixels.len(), self.samples.len() * 4);
        for (sample, out) in self.samples.iter().zip(pixels.as_chunks_mut::<4>().0) {
            let color = palette.0[sample.phase as usize];
            let light = u32::from(sample.light);
            let alpha = u32::from(sample.alpha);
            for (channel, white) in [(0, 229), (1, 246), (2, 255)] {
                let value = (u32::from(color[channel]) * (255 - light) + white * light + 127) / 255;
                out[2 - channel] = ((value * alpha + 127) / 255) as u8;
            }
            out[3] = sample.alpha;
        }
    }
}
#[cfg(test)]
pub(super) fn edge_pixels(size: SIZE, tile: RECT, scale: f32) -> Vec<u8> {
    let mut pixels = vec![0; ((tile.right - tile.left) * (tile.bottom - tile.top)) as usize * 4];
    Edge::new(size, tile, scale).render(&Palette::new(Duration::ZERO), &mut pixels);
    pixels
}

/// Recolor only the existing cursor coverage. Pixels outside the cursor remain
/// transparent: this image is installed as a real cursor, not a window under it.
pub(super) fn tint_cursor(mask: &[f32], width: usize, height: usize) -> Vec<u8> {
    let mut pixels = vec![0; mask.len() * 4];
    for y in 0..height {
        for x in 0..width {
            let at = y * width + x;
            if mask[at] == 0. {
                continue;
            }
            let edge = [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|(dx, dy)| {
                let (xx, yy) = (x as i32 + dx, y as i32 + dy);
                !(0..width as i32).contains(&xx)
                    || !(0..height as i32).contains(&yy)
                    || mask[yy as usize * width + xx as usize] < 0.3
            });
            let color = if edge {
                [31., 87., 220.]
            } else {
                mix(
                    [20., 220., 255.],
                    [112., 72., 255.],
                    y as f32 / height.max(1) as f32,
                )
            };
            pixel(&mut pixels[at * 4..][..4], color, mask[at]);
        }
    }
    pixels
}
