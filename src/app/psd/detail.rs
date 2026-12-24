//! One replaceable background viewport and one cached tile per open preview.
use super::*;
use crate::gfx::{Gfx, Rect};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use windows::Win32::{Foundation::HWND, Graphics::Direct2D::ID2D1Bitmap};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Request {
    region: Region,
    edge: u32,
}
struct Job {
    request: Request,
    generation: u64,
}
struct Reply {
    request: Request,
    image: Result<Raster>,
}
pub(crate) struct Detail {
    doc: Arc<Document>,
    worker: crate::background::Latest<Job, Reply>,
    generation: Arc<AtomicU64>,
    wanted: Option<Request>,
    ready: Option<(Region, ID2D1Bitmap)>,
    failed: bool,
}
impl Detail {
    pub fn new(doc: Arc<Document>) -> Option<Self> {
        let generation = Arc::new(AtomicU64::new(0));
        let token = generation.clone();
        let source = doc.clone();
        let worker = crate::background::Latest::new(HWND::default(), 0, move |job: Job| {
            let image = source.render(job.request.region, job.request.edge, || {
                token.load(Ordering::Relaxed) != job.generation
            });
            Reply {
                request: job.request,
                image,
            }
        })?;
        Some(Self {
            doc,
            worker,
            generation,
            wanted: None,
            ready: None,
            failed: false,
        })
    }
    pub fn pending(&self) -> bool {
        self.worker.pending()
    }
    /// Drop GPU-side bitmaps tied to the old Gfx after a surface/DPI rebuild.
    pub fn invalidate(&mut self) {
        self.ready = None;
        self.wanted = None;
        self.generation.fetch_add(1, Ordering::Relaxed);
    }
    pub fn failed(&self) -> bool {
        self.failed
    }
    pub fn document(&self) -> Arc<Document> {
        self.doc.clone()
    }
    #[cfg(any(test, feature = "preview-probe"))]
    pub fn has_detail(&self) -> bool {
        self.ready.is_some()
    }
    #[cfg(test)]
    pub fn cached_region(&self) -> Option<Region> {
        self.ready.as_ref().map(|(region, _)| *region)
    }
    pub fn poll(&mut self, g: &Gfx) -> bool {
        let Some(reply) = self.worker.poll() else {
            return false;
        };
        if self.wanted != Some(reply.request) {
            return false;
        }
        match reply
            .image
            .and_then(|r| g.bitmap_from_raster(&r).map_err(|_| "细节位图生成失败"))
        {
            Ok(image) => {
                self.ready = Some((reply.request.region, image));
                self.failed = false;
            }
            Err(_) => {
                self.failed = true;
                self.ready = None;
            }
        }
        true
    }
    pub fn request(&mut self, dest: Rect, view: Rect, scale: f32) {
        let k = (PREVIEW_EDGE as f32 / self.doc.width.max(self.doc.height) as f32).min(1.);
        // The fit preview already has enough pixels for this destination.
        if dest.w * scale <= self.doc.width as f32 * k + 1.
            && dest.h * scale <= self.doc.height as f32 * k + 1.
        {
            if self.wanted.take().is_some() {
                self.generation.fetch_add(1, Ordering::Relaxed);
                self.worker.cancel();
            }
            self.ready = None;
            self.failed = false;
            return;
        }
        let x = dest.x.max(view.x);
        let y = dest.y.max(view.y);
        let right = (dest.x + dest.w).min(view.x + view.w);
        let bottom = (dest.y + dest.h).min(view.y + view.h);
        if right <= x || bottom <= y {
            return;
        }
        let to_x = |v: f32| {
            ((v - dest.x) / dest.w * self.doc.width as f32).clamp(0., self.doc.width as f32)
        };
        let to_y = |v: f32| {
            ((v - dest.y) / dest.h * self.doc.height as f32).clamp(0., self.doc.height as f32)
        };
        let x = to_x(x).floor() as u32;
        let y = to_y(y).floor() as u32;
        let right = to_x(right).ceil() as u32;
        let bottom = to_y(bottom).ceil() as u32;
        let request = Request {
            region: Region {
                x,
                y,
                w: right - x,
                h: bottom - y,
            },
            edge: 2048,
        };
        if self.wanted == Some(request) {
            return;
        }
        let generation = self
            .generation
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        self.wanted = Some(request);
        self.failed = false;
        self.worker.submit(Job {
            request,
            generation,
        });
    }
    pub fn draw(&self, g: &Gfx, dest: Rect) {
        if let Some((region, image)) = &self.ready {
            let target = Rect::new(
                dest.x + dest.w * region.x as f32 / self.doc.width as f32,
                dest.y + dest.h * region.y as f32 / self.doc.height as f32,
                dest.w * region.w as f32 / self.doc.width as f32,
                dest.h * region.h as f32 / self.doc.height as f32,
            );
            g.draw_bitmap(image, target, 0., 1.);
        }
    }
}
impl Drop for Detail {
    fn drop(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }
}
