//! Minimal ONNX Runtime CPU binding. All ORT calls run on the OCR worker.
use super::OcrPaths;
use libloading::os::windows::Library;
use ort_sys::*;
use std::{os::windows::ffi::OsStrExt, ptr};
use windows::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

#[cfg(not(target_arch = "x86"))]
type Release<T> = unsafe extern "C" fn(*mut T);
#[cfg(target_arch = "x86")]
type Release<T> = unsafe extern "stdcall" fn(*mut T);

struct Owned<T>(*mut T, Release<T>);
impl<T> Drop for Owned<T> {
    fn drop(&mut self) {
        unsafe { (self.1)(self.0) }
    }
}

// Drop sessions and the environment before unloading their function pointers.
pub(super) struct Runtime {
    det: Owned<OrtSession>,
    rec: Owned<OrtSession>,
    memory: Owned<OrtMemoryInfo>,
    _env: Owned<OrtEnv>,
    api: *const OrtApi,
    _library: Library,
}

// The CPU sessions have no thread affinity. Only the worker owns and calls them.
unsafe impl Send for Runtime {}

unsafe fn check(api: &OrtApi, status: OrtStatusPtr) -> Result<(), ()> {
    if status.is_null() {
        return Ok(());
    }
    api.ReleaseStatus.ok_or(())?(status);
    Err(())
}

unsafe fn create<T>(
    api: &OrtApi,
    release: Option<Release<T>>,
    init: impl FnOnce(*mut *mut T) -> OrtStatusPtr,
) -> Result<Owned<T>, ()> {
    let free = release.ok_or(())?;
    let mut p = ptr::null_mut();
    check(api, init(&mut p))?;
    if p.is_null() {
        return Err(());
    }
    Ok(Owned(p, free))
}

impl Runtime {
    pub(super) fn load(paths: &OcrPaths) -> Result<Self, ()> {
        unsafe {
            let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
            let library =
                Library::load_with_flags(paths.component.join("onnxruntime.dll"), flags.0)
                    .map_err(|_| ())?;
            let base = library
                .get::<unsafe extern "system" fn() -> *const OrtApiBase>(b"OrtGetApiBase\0")
                .map_err(|_| ())?()
            .as_ref()
            .ok_or(())?;
            let api = base.GetApi.ok_or(())?(ORT_API_VERSION).as_ref().ok_or(())?;
            let new_env = api.CreateEnv.ok_or(())?;
            let env = create(api, api.ReleaseEnv, |p| {
                new_env(
                    OrtLoggingLevel::ORT_LOGGING_LEVEL_WARNING,
                    c"nock".as_ptr(),
                    p,
                )
            })?;
            let new_options = api.CreateSessionOptions.ok_or(())?;
            let options = create(api, api.ReleaseSessionOptions, |p| new_options(p))?;
            check(api, api.SetIntraOpNumThreads.ok_or(())?(options.0, 4))?;
            check(
                api,
                api.AddSessionConfigEntry.ok_or(())?(
                    options.0,
                    c"session.intra_op.allow_spinning".as_ptr(),
                    c"0".as_ptr(),
                ),
            )?;
            let new_session = api.CreateSession.ok_or(())?;
            let load = |name: &str| {
                let path: Vec<_> = paths
                    .models
                    .join(name)
                    .as_os_str()
                    .encode_wide()
                    .chain([0])
                    .collect();
                create(api, api.ReleaseSession, |p| {
                    new_session(env.0, path.as_ptr(), options.0, p)
                })
            };
            let cpu = api.CreateCpuMemoryInfo.ok_or(())?;
            let memory = create(api, api.ReleaseMemoryInfo, |p| {
                cpu(
                    OrtAllocatorType::OrtArenaAllocator,
                    OrtMemType::OrtMemTypeDefault,
                    p,
                )
            })?;
            Ok(Self {
                det: load("det.onnx")?,
                rec: load("rec.onnx")?,
                memory,
                _env: env,
                api,
                _library: library,
            })
        }
    }

    pub(super) fn infer<T>(
        &self,
        det: bool,
        mut pixels: Vec<f32>,
        w: usize,
        h: usize,
        classes: usize,
        read: impl FnOnce(&[f32], &[f32]) -> T,
    ) -> Result<T, ()> {
        let shape = [1i64, 3, h as i64, w as i64];
        let float = ONNXTensorElementDataType::ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT;
        let session = if det { &self.det } else { &self.rec };
        unsafe {
            let api = &*self.api;
            // The input borrows pixels; release both values before the buffer.
            let tensor = api.CreateTensorWithDataAsOrtValue.ok_or(())?;
            let input = create(api, api.ReleaseValue, |p| {
                tensor(
                    self.memory.0,
                    pixels.as_mut_ptr().cast(),
                    pixels.len() * 4,
                    shape.as_ptr(),
                    4,
                    float,
                    p,
                )
            })?;
            let run = api.Run.ok_or(())?;
            let output = create(api, api.ReleaseValue, |p| {
                run(
                    session.0,
                    ptr::null(),
                    &c"x".as_ptr(),
                    &input.0.cast_const(),
                    1,
                    &c"fetch_name_0".as_ptr(),
                    1,
                    p,
                )
            })?;
            let info = api.GetTensorTypeAndShape.ok_or(())?;
            let meta = create(api, api.ReleaseTensorTypeAndShapeInfo, |p| {
                info(output.0, p)
            })?;
            let mut ty = float;
            let mut rank = 0;
            check(api, api.GetTensorElementType.ok_or(())?(meta.0, &mut ty))?;
            check(api, api.GetDimensionsCount.ok_or(())?(meta.0, &mut rank))?;
            if ty != float || rank != (if det { 4 } else { 3 }) {
                return Err(());
            }
            let mut dims = [0i64; 4];
            check(
                api,
                api.GetDimensions.ok_or(())?(meta.0, dims.as_mut_ptr(), rank),
            )?;
            let len = match dims {
                [1, 1, rows, cols] if det && rows == h as i64 && cols == w as i64 => w * h,
                [1, steps, count, 0]
                    if !det && count == classes as i64 && (1..=800).contains(&steps) =>
                {
                    steps as usize * classes
                }
                _ => return Err(()),
            };
            let mut data = ptr::null_mut();
            check(
                api,
                api.GetTensorMutableData.ok_or(())?(output.0, &mut data),
            )?;
            if data.is_null() {
                return Err(());
            }
            // Decode the large recognition tensor while its OrtValue is alive.
            Ok(read(
                std::slice::from_raw_parts(data.cast::<f32>(), len),
                &pixels,
            ))
        }
    }
}
