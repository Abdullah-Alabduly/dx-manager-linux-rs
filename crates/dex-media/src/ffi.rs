//! Auto-generated FFI bindings to Linux system `libavcodec` and `libavutil`.
//! All direct unsafe calls are encapsulated in safe RAII wrappers in `decoder.rs` and `frame_pool.rs`.

#![allow(
    non_upper_case_globals,
    non_camel_case_types,
    non_snake_case,
    dead_code,
    clippy::all
)]

include!(concat!(env!("OUT_DIR"), "/ffmpeg_bindings.rs"));

/// Helper matching FFmpeg's `AVERROR(e)` macro (`-(e as i32)` on Linux).
#[inline]
pub const fn averror(errno: i32) -> i32 {
    -errno
}

/// FFmpeg `AVERROR_EOF` (`FFERRTAG('E', 'O', 'F', ' ')`).
pub const AVERROR_EOF: i32 =
    -((b'E' as i32) | ((b'O' as i32) << 8) | ((b'F' as i32) << 16) | ((b' ' as i32) << 24));

/// Format an FFmpeg negative error code into a human-readable message.
pub fn av_error_string(code: i32) -> String {
    let mut buf = [0i8; 128];
    // SAFETY: `buf` is a valid writable stack buffer of length 128 passed to `av_strerror`.
    let rc = unsafe { av_strerror(code, buf.as_mut_ptr(), buf.len()) };
    if rc == 0 {
        // SAFETY: `av_strerror` guarantees null-termination on success.
        let cstr = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
        cstr.to_string_lossy().into_owned()
    } else {
        format!("ffmpeg error {code}")
    }
}
