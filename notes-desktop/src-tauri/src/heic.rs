//! One HEIC still in, one display JPEG out. Only the short-lived child loads
//! the system decoder. The parent never passes a filename or a notebook handle.
use std::io::{Read, Write};
use std::process::{Command, Stdio};

pub const SWITCH: &str = "--heic-preview-worker";
const MAX_BYTES: usize = 16 * 1024 * 1024;
const UNAVAILABLE: i32 = 20;
const TOO_LARGE: i32 = 21;
const INVALID: i32 = 22;
const FAILED: &str = "Could not preview this HEIC photo. Use Export copy to open the original.";
const MISSING: &str = "HEIC preview needs libheif and an HEVC decoder on this computer. You can still use Export copy.";
const OVERSIZE: &str = "Preview is limited to 32 megapixels and 16,384 pixels per side. Use Export copy for the original.";

pub fn convert(bytes: &[u8]) -> Result<Vec<u8>, String> {
    // Use this very executable, independent of the working directory or PATH.
    #[cfg(not(test))]
    let worker = "/proc/self/exe";
    // The Rust unit test harness replaces main. Test with a separately built
    // desktop executable, or exercise the missing-codec path by default.
    #[cfg(test)]
    let worker = std::env::var_os("NOTES_TEST_HEIC_BINARY").ok_or(MISSING)?;
    let mut child = Command::new(worker)
        .arg(SWITCH)
        .env_remove(crate::DB_VAR)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| FAILED)?;
    // The worker consumes stdin before producing any output. Close the pipe
    // before reading the result. Early refusal may also close its input.
    let sent = child.stdin.take().unwrap().write_all(bytes);
    let mut jpeg = Vec::new();
    let received = child
        .stdout
        .take()
        .unwrap()
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut jpeg);
    if received.is_err() || jpeg.len() > MAX_BYTES {
        let _ = child.kill();
    }
    match child.wait().map_err(|_| FAILED)?.code() {
        Some(0) if sent.is_ok() && received.is_ok() && jpeg.len() <= MAX_BYTES => Ok(jpeg),
        Some(UNAVAILABLE) => Err(MISSING.into()),
        Some(TOO_LARGE) => Err(OVERSIZE.into()),
        _ => Err(FAILED.into()),
    }
}

pub fn worker() -> i32 {
    // Keep native codec failure, CPU stalls and large allocations out of GTK.
    // Do not raise a stricter limit imposed by the host.
    unsafe {
        libc::alarm(15);
        for (resource, cap) in [(libc::RLIMIT_CORE, 0), (libc::RLIMIT_AS, 768 * 1024 * 1024)] {
            let mut limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::getrlimit(resource, &mut limit) != 0 {
                return INVALID;
            }
            limit.rlim_cur = limit.rlim_cur.min(cap);
            if libc::setrlimit(resource, &limit) != 0 {
                return INVALID;
            }
        }
    }
    let mut input = Vec::new();
    if std::io::stdin()
        .lock()
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut input)
        .is_err()
        || input.len() > MAX_BYTES
        || !notes_core::heic_header(&input)
    {
        return INVALID;
    }
    match decoder::jpeg(&input) {
        Ok(jpeg)
            if jpeg.len() <= MAX_BYTES && std::io::stdout().lock().write_all(&jpeg).is_ok() =>
        {
            0
        }
        Err(code) => code,
        _ => INVALID,
    }
}

mod decoder {
    use super::{INVALID, TOO_LARGE, UNAVAILABLE};
    use dlopen2::wrapper::{Container, WrapperApi};
    use gdk_pixbuf::{ffi, glib::translate::from_glib_full, InterpType, Pixbuf};
    use std::{
        ffi::{c_char, c_int, c_void},
        ptr::{null, null_mut},
    };

    // Stable libheif.so.1 C ABI. Only opaque handles and the by-value
    // heif_error cross this boundary. Missing symbols disable HEIC alone.
    type Handle = *mut c_void;
    #[repr(C)]
    struct Error {
        code: c_int,
        subcode: c_int,
        message: *const c_char,
    }
    const HEVC: c_int = 1;
    const RGB: c_int = 1;
    const INTERLEAVED_RGB: c_int = 10;
    const INTERLEAVED_CHANNEL: c_int = 10;
    const EDGE: i32 = 2560;

    #[derive(WrapperApi)]
    struct Api {
        heif_init: unsafe extern "C" fn(params: Handle) -> Error,
        heif_deinit: unsafe extern "C" fn(),
        heif_have_decoder_for_format: unsafe extern "C" fn(format: c_int) -> c_int,
        heif_context_alloc: unsafe extern "C" fn() -> Handle,
        heif_context_free: unsafe extern "C" fn(ctx: Handle),
        heif_context_set_max_decoding_threads: unsafe extern "C" fn(ctx: Handle, threads: c_int),
        heif_context_read_from_memory_without_copy: unsafe extern "C" fn(
            ctx: Handle,
            bytes: *const u8,
            len: usize,
            options: *const c_void,
        ) -> Error,
        heif_context_get_primary_image_handle:
            unsafe extern "C" fn(ctx: Handle, out: *mut Handle) -> Error,
        heif_image_handle_release: unsafe extern "C" fn(handle: Handle),
        heif_image_handle_get_width: unsafe extern "C" fn(handle: Handle) -> c_int,
        heif_image_handle_get_height: unsafe extern "C" fn(handle: Handle) -> c_int,
        heif_decode_image: unsafe extern "C" fn(
            handle: Handle,
            image: *mut Handle,
            space: c_int,
            chroma: c_int,
            options: *const c_void,
        ) -> Error,
        heif_image_release: unsafe extern "C" fn(image: Handle),
        heif_image_get_width: unsafe extern "C" fn(image: Handle, channel: c_int) -> c_int,
        heif_image_get_height: unsafe extern "C" fn(image: Handle, channel: c_int) -> c_int,
        heif_image_get_chroma_format: unsafe extern "C" fn(image: Handle) -> c_int,
        heif_image_get_plane_readonly:
            unsafe extern "C" fn(image: Handle, channel: c_int, stride: *mut c_int) -> *const u8,
    }

    fn check(w: i32, h: i32) -> Result<(), i32> {
        if w <= 0 || h <= 0 {
            return Err(INVALID);
        }
        if w > 16_384 || h > 16_384 || w * h > 32_000_000 {
            return Err(TOO_LARGE);
        }
        Ok(())
    }

    pub(super) fn jpeg(input: &[u8]) -> Result<Vec<u8>, i32> {
        // SAFETY: load only the system libheif ABI and keep it open until all
        // handles have been released. The caller owns input for this entire call.
        unsafe {
            let api = Container::<Api>::load("libheif.so.1").map_err(|_| UNAVAILABLE)?;
            if api.heif_init(null_mut()).code != 0 {
                return Err(UNAVAILABLE);
            }
            let mut ctx = null_mut();
            let mut handle = null_mut();
            let mut image = null_mut();
            let result = (|| {
                if api.heif_have_decoder_for_format(HEVC) == 0 {
                    return Err(UNAVAILABLE);
                }
                ctx = api.heif_context_alloc();
                if ctx.is_null() {
                    return Err(INVALID);
                }
                api.heif_context_set_max_decoding_threads(ctx, 0);
                if api
                    .heif_context_read_from_memory_without_copy(
                        ctx,
                        input.as_ptr(),
                        input.len(),
                        null(),
                    )
                    .code
                    != 0
                    || api
                        .heif_context_get_primary_image_handle(ctx, &mut handle)
                        .code
                        != 0
                    || handle.is_null()
                {
                    return Err(INVALID);
                }
                check(
                    api.heif_image_handle_get_width(handle),
                    api.heif_image_handle_get_height(handle),
                )?;
                // Default options apply HEIF rotation and crop. Decode the
                // primary still only, excluding depth maps and other images.
                if api
                    .heif_decode_image(handle, &mut image, RGB, INTERLEAVED_RGB, null())
                    .code
                    != 0
                    || image.is_null()
                    || api.heif_image_get_chroma_format(image) != INTERLEAVED_RGB
                {
                    return Err(INVALID);
                }
                let w = api.heif_image_get_width(image, INTERLEAVED_CHANNEL);
                let h = api.heif_image_get_height(image, INTERLEAVED_CHANNEL);
                check(w, h)?;
                let mut stride = 0;
                let data =
                    api.heif_image_get_plane_readonly(image, INTERLEAVED_CHANNEL, &mut stride);
                if data.is_null() || stride < w * 3 || stride.checked_mul(h).is_none() {
                    return Err(INVALID);
                }
                // Borrow the actual RGB plane without copying a full phone
                // photo. Both pixbufs are dropped before heif_image_release.
                let p = ffi::gdk_pixbuf_new_from_data(
                    data,
                    ffi::GDK_COLORSPACE_RGB,
                    0,
                    8,
                    w,
                    h,
                    stride,
                    None,
                    null_mut(),
                );
                if p.is_null() {
                    return Err(INVALID);
                }
                let full: Pixbuf = from_glib_full(p);
                let edge = w.max(h);
                let preview = if edge > EDGE {
                    let size = |side: i32| ((side * EDGE + edge / 2) / edge).max(1);
                    full.scale_simple(size(w), size(h), InterpType::Bilinear)
                        .ok_or(INVALID)?
                } else {
                    full
                };
                preview
                    .save_to_bufferv("jpeg", &[("quality", "90")])
                    .map_err(|_| INVALID)
            })();
            if !image.is_null() {
                api.heif_image_release(image)
            }
            if !handle.is_null() {
                api.heif_image_handle_release(handle)
            }
            if !ctx.is_null() {
                api.heif_context_free(ctx)
            }
            api.heif_deinit();
            result
        }
    }
}
