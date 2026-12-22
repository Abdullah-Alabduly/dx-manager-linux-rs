//! Runtime probing of Linux GPU hardware video decoders: VA-API (DRM render nodes),
//! NVDEC (NVIDIA CUDA/CUVID), and software fallback codecs.

use crate::ffi;
use dex_core::HwAccelKind;
use serde::Serialize;
use std::ffi::CString;
use std::path::Path;
use std::ptr;

/// Hardware acceleration discovery summary reported in `--benchmark` and `doctor`.
#[derive(Debug, Clone, Serialize)]
pub struct HwProbeReport {
    pub vaapi_available: bool,
    pub vaapi_render_node: Option<String>,
    pub nvdec_available: bool,
    pub selected_backend: HwAccelKind,
    pub codecs_available: Vec<String>,
}

/// Probe Linux DRM render nodes, VA-API, NVDEC, and FFmpeg codec support safely at runtime.
pub fn probe_hardware_decoders() -> HwProbeReport {
    // Silence noisy FFmpeg stderr logs during hardware probing.
    // SAFETY: `av_log_set_level` takes a plain integer log level.
    unsafe {
        ffi::av_log_set_level(ffi::AV_LOG_QUIET);
    }

    let vaapi_render_node = find_drm_render_node();
    let vaapi_available = vaapi_render_node
        .as_deref()
        .is_some_and(can_open_vaapi_device);

    let nvdec_available = Path::new("/dev/nvidiactl").exists() && can_open_cuda_device();

    let selected_backend = if vaapi_available {
        HwAccelKind::VaApiDmaBuf
    } else if nvdec_available {
        HwAccelKind::Nvdec
    } else {
        HwAccelKind::Software
    };

    let mut codecs_available = Vec::new();
    for (label, id) in [
        ("H.264", ffi::AVCodecID_AV_CODEC_ID_H264),
        ("H.265/HEVC", ffi::AVCodecID_AV_CODEC_ID_HEVC),
        ("AV1", ffi::AVCodecID_AV_CODEC_ID_AV1),
    ] {
        // SAFETY: `avcodec_find_decoder` returns a static pointer or null for a valid AVCodecID.
        let found = unsafe { !ffi::avcodec_find_decoder(id).is_null() };
        if found {
            codecs_available.push(label.to_string());
        }
    }

    HwProbeReport {
        vaapi_available,
        vaapi_render_node,
        nvdec_available,
        selected_backend,
        codecs_available,
    }
}

/// Locate the first accessible Linux DRM render node (`/dev/dri/renderD128`..`135`).
pub fn find_drm_render_node() -> Option<String> {
    for idx in 128..136 {
        let path = format!("/dev/dri/renderD{idx}");
        if Path::new(&path).exists() {
            return Some(path);
        }
    }
    None
}

fn can_open_vaapi_device(render_node: &str) -> bool {
    let Ok(c_path) = CString::new(render_node) else {
        return false;
    };
    let mut hw_ctx: *mut ffi::AVBufferRef = ptr::null_mut();
    // SAFETY: `hw_ctx` is a valid out-pointer and `c_path` is a valid NUL-terminated path.
    let rc = unsafe {
        ffi::av_hwdevice_ctx_create(
            &mut hw_ctx,
            ffi::AVHWDeviceType_AV_HWDEVICE_TYPE_VAAPI,
            c_path.as_ptr(),
            ptr::null_mut(),
            0,
        )
    };
    if !hw_ctx.is_null() {
        // SAFETY: `hw_ctx` was created by `av_hwdevice_ctx_create` and is released immediately.
        unsafe {
            ffi::av_buffer_unref(&mut hw_ctx);
        }
    }
    rc == 0
}

fn can_open_cuda_device() -> bool {
    let mut hw_ctx: *mut ffi::AVBufferRef = ptr::null_mut();
    // SAFETY: `hw_ctx` is a valid out-pointer; null device selects default CUDA/NVDEC GPU.
    let rc = unsafe {
        ffi::av_hwdevice_ctx_create(
            &mut hw_ctx,
            ffi::AVHWDeviceType_AV_HWDEVICE_TYPE_CUDA,
            ptr::null(),
            ptr::null_mut(),
            0,
        )
    };
    if !hw_ctx.is_null() {
        // SAFETY: `hw_ctx` was created by `av_hwdevice_ctx_create` and is released immediately.
        unsafe {
            ffi::av_buffer_unref(&mut hw_ctx);
        }
    }
    rc == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_probe_reports_supported_codecs() {
        let report = probe_hardware_decoders();
        assert!(report.codecs_available.iter().any(|c| c == "H.264"));
    }
}
