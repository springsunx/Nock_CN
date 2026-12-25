//! PDF page rendering through the Windows.Data.Pdf WinRT component.
//! Pages are rendered to bitmap bytes and then reuse the normal image preview pipeline.

use windows::core::{GUID, HSTRING};
use windows::Data::Pdf::{PdfDocument, PdfPage, PdfPageRenderOptions};
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
use windows_future::{AsyncStatus, IAsyncAction, IAsyncOperation};

/// WIC PNG encoder (`CLSID_WICPngEncoder`), used for very large pages.
pub(super) const PNG_ENCODER: GUID = GUID::from_u128(0x27949969_876a_41d7_9447_568f6a35a4dc);
/// WIC BMP encoder (`CLSID_WICBmpEncoder`); uncompressed pages skip PNG
/// compression and decode faster in WIC.
const BMP_ENCODER: GUID = GUID::from_u128(0x69be8bb4_d66d_47c8_865a_ed1589433782);
/// Keep BMP pages under this many pixels (about 48 MB of raw pixels); larger
/// zoom re-renders fall back to PNG.
const BMP_MAX_PIXELS: u64 = 12_000_000;
/// Keep page bitmaps inside the image pipeline's limits (24 MP, 8192 px edge).
const MAX_PIXELS: f64 = 24_000_000.0;
const MAX_EDGE: f64 = 8192.0;
const MAX_WIDTH: f64 = 6000.0;

pub(super) struct Page(pub PdfPage);
impl Drop for Page {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

struct Pending {
    op: IAsyncAction,
    stream: InMemoryRandomAccessStream,
    width: u32,
    height: u32,
    _page: Page,
}

impl Drop for Pending {
    fn drop(&mut self) {
        let _ = self.op.Cancel();
    }
}

pub(crate) struct Pdf {
    doc: PdfDocument,
    source: Option<super::page_image::Source>,
    pub pages: u32,
    pub page: u32,
    /// Current page size in 96-DPI logical units.
    pub size: (f32, f32),
    rendered: (u32, u32),
    pending: Option<Pending>,
    failed: bool,
}

impl Pdf {
    pub fn open(path: &str) -> Option<Self> {
        // WinRT file APIs only accept backslash-separated paths.
        let path = path.replace('/', "\\");
        let ai_file = std::path::Path::new(&path)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("ai"));
        // Preserve the existing file-backed PDF loader and its memory behavior.
        // AI, or a PDF path rejected by the file broker, uses a read-only stream.
        let file_doc = if ai_file {
            None
        } else {
            (|| {
                let file =
                    wait(StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_str())).ok()?)?;
                wait(PdfDocument::LoadFromFileAsync(&file).ok()?)
            })()
        };
        let (doc, input) = if let Some(doc) = file_doc {
            (doc, None)
        } else {
            let input = unsafe {
                windows::Win32::System::WinRT::CreateRandomAccessStreamOnFile::<
                    _,
                    windows::Storage::Streams::IRandomAccessStream,
                >(
                    &HSTRING::from(path.as_str()),
                    windows::Storage::FileAccessMode::Read.0 as u32,
                )
                .ok()?
            };
            let doc = wait(PdfDocument::LoadFromStreamAsync(&input).ok()?)?;
            (doc, Some(input))
        };
        let pages = doc.PageCount().ok()?;
        if pages == 0 {
            return None;
        }
        let page = Page(doc.GetPage(0).ok()?);
        let size = page.0.Size().ok()?;
        drop(page);
        let source = super::page_image::Source::open(&path, doc.clone(), input, ai_file);
        Some(Self {
            doc,
            source,
            pages,
            page: 0,
            size: (size.Width.max(1.), size.Height.max(1.)),
            rendered: (0, 0),
            pending: None,
            failed: false,
        })
    }
    pub(super) fn supports_image_ops(&self) -> bool {
        self.source.is_some()
    }
    pub(super) fn copy_source(&self, dpi: u16) -> Option<super::page_image::Source> {
        self.source.as_ref().map(|s| s.at_page(self.page, dpi))
    }
    pub fn rendered(&self) -> (u32, u32) {
        self.rendered
    }
    pub fn failed(&self) -> bool {
        self.failed
    }
    pub fn fail(&mut self) {
        self.failed = true;
        self.pending = None;
    }
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn turn(&mut self, d: i32) -> bool {
        let next = self.page as i64 + d as i64;
        if next < 0 || next >= self.pages as i64 {
            return false;
        }
        self.page = next as u32;
        self.pending = None;
        if let Some(size) = self.doc.GetPage(self.page).ok().and_then(|p| {
            let page = Page(p);
            page.0.Size().ok()
        }) {
            self.size = (size.Width.max(1.), size.Height.max(1.));
        }
        true
    }
    /// Starts rendering the current page as bitmap bytes at `width` pixels;
    /// the height follows the page aspect. Poll with [`Pdf::poll`].
    pub fn start_render(&mut self, width: u32) -> bool {
        if self.failed || self.pending.is_some() {
            return false;
        }
        let Ok(page) = self.doc.GetPage(self.page) else {
            self.failed = true;
            return false;
        };
        let page = Page(page);
        let Ok(size) = page.0.Size() else {
            self.failed = true;
            return false;
        };
        let (pw, ph) = (size.Width.max(1.), size.Height.max(1.));
        self.size = (pw, ph);
        let width = width.clamp(1, max_width(self.size));
        let height = ((width as f32) * ph / pw).round().max(1.) as u32;
        let Ok(stream) = InMemoryRandomAccessStream::new() else {
            self.failed = true;
            return false;
        };
        let Ok(options) = PdfPageRenderOptions::new() else {
            self.failed = true;
            return false;
        };
        if self
            .source
            .as_ref()
            .is_some_and(|source| source.transparent)
            && options
                .SetBackgroundColor(windows::UI::Color {
                    A: 0,
                    R: 0,
                    G: 0,
                    B: 0,
                })
                .is_err()
        {
            return false;
        }
        let encoder = if u64::from(width) * u64::from(height) <= BMP_MAX_PIXELS {
            BMP_ENCODER
        } else {
            PNG_ENCODER
        };
        let started = options
            .SetDestinationWidth(width)
            .and_then(|_| options.SetDestinationHeight(height))
            .and_then(|_| options.SetBitmapEncoderId(encoder))
            .and_then(|_| page.0.RenderWithOptionsToStreamAsync(&stream, &options));
        match started {
            Ok(op) => {
                self.pending = Some(Pending {
                    op,
                    stream,
                    width,
                    height,
                    _page: page,
                });
                true
            }
            Err(_) => {
                self.failed = true;
                false
            }
        }
    }
    /// Returns the rendered bytes once the pending render completes, or None
    /// while it is still running or after it failed.
    pub fn poll(&mut self) -> Option<Vec<u8>> {
        let p = self.pending.as_ref()?;
        match p.op.Status() {
            Ok(AsyncStatus::Started) => return None,
            Ok(_) => {}
            Err(_) => {
                self.failed = true;
                self.pending = None;
                return None;
            }
        }
        let p = self.pending.take()?;
        if p.op.GetResults().is_err() {
            self.failed = true;
            return None;
        }
        let bytes = (|| -> Option<Vec<u8>> {
            let len = u32::try_from(p.stream.Size().ok()?).ok()?;
            let input = p.stream.GetInputStreamAt(0).ok()?;
            let reader = DataReader::CreateDataReader(&input).ok()?;
            wait(reader.LoadAsync(len).ok()?)?;
            let mut bytes = vec![0u8; len as usize];
            reader.ReadBytes(&mut bytes).ok()?;
            Some(bytes)
        })();
        match bytes {
            Some(bytes) => {
                self.rendered = (p.width, p.height);
                self.failed = false;
                Some(bytes)
            }
            None => {
                self.failed = true;
                None
            }
        }
    }
}

/// Largest useful page bitmap width that stays inside the image pipeline's limits.
pub(crate) fn max_width(size: (f32, f32)) -> u32 {
    let aspect = (size.0 / size.1).max(0.01) as f64;
    let by_pixels = (MAX_PIXELS * aspect).sqrt();
    let by_height = MAX_EDGE * aspect;
    by_pixels.min(by_height).clamp(1.0, MAX_WIDTH) as u32
}

/// First render width: sharp at the fitted size and for moderate zoom, without a huge first render.
pub(crate) fn initial_width(fit_px: u32, size: (f32, f32)) -> u32 {
    fit_px
        .saturating_mul(2)
        .clamp(1200, 2400)
        .min(max_width(size))
        .max(1)
}

fn wait<T: Clone + windows::core::RuntimeType>(op: IAsyncOperation<T>) -> Option<T> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if std::time::Instant::now() >= deadline {
            let _ = op.Cancel();
            return None;
        }
        match op.Status().ok()? {
            AsyncStatus::Started => std::thread::sleep(std::time::Duration::from_millis(1)),
            _ => return op.GetResults().ok(),
        }
    }
}
