//! Hardware-accelerated (`VA-API` DMA-BUF zero-copy / `NVDEC`) and low-overhead
//! multi-threaded software video decoder for `H.264`, `H.265/HEVC`, and `AV1`.

use crate::ffi;
use crate::frame_pool::{DmaBufOwner, FramePool, FrameStorage, VideoFrame};
use crate::probe::find_drm_render_node;
use dex_core::protocol::scrcpy::VideoCodec;
use dex_core::{
    DexError, DmaBufDescriptor, DmaBufPlane, HwAccelKind, PixelFormat, Result, VideoDecoder,
};
use std::ffi::CString;
use std::ptr;
use std::sync::Arc;
use std::time::Instant;
use tracing::{debug, info, warn};

/// User-selectable video decoder backend preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DecoderPreference {
    #[default]
    Auto,
    VaApi,
    Nvdec,
    Software,
}

/// Safe RAII FFmpeg `libavcodec` decoder supporting VA-API DMA-BUF zero-copy, NVDEC, and SW fallback.
pub struct FfmpegVideoDecoder {
    ctx: *mut ffi::AVCodecContext,
    hw_device_ctx: *mut ffi::AVBufferRef,
    packet: *mut ffi::AVPacket,
    frame: *mut ffi::AVFrame,
    sw_frame: *mut ffi::AVFrame,
    backend: HwAccelKind,
    export_dmabuf: bool,
    pool: Arc<FramePool>,
    /// Cached SPS/PPS/VPS/OBU config packet prepended onto the next IDR frame (reused, zero hot alloc).
    config_cache: Vec<u8>,
    merged_buf: Vec<u8>,
}

// SAFETY: `FfmpegVideoDecoder` uniquely owns all FFmpeg heap pointers and is used from
// a single dedicated media OS thread at a time (never concurrently shared).
unsafe impl Send for FfmpegVideoDecoder {}

impl FfmpegVideoDecoder {
    /// Create a decoder for `codec`, probing VA-API -> NVDEC -> Software according to `pref`.
    pub fn new(
        codec: VideoCodec,
        pref: DecoderPreference,
        export_dmabuf: bool,
        pool: Arc<FramePool>,
    ) -> Result<Self> {
        // SAFETY: Setting FFmpeg log level is a thread-safe integer store.
        unsafe {
            ffi::av_log_set_level(ffi::AV_LOG_ERROR as i32);
        }

        let codec_id = match codec {
            VideoCodec::H264 => ffi::AVCodecID_AV_CODEC_ID_H264,
            VideoCodec::H265 => ffi::AVCodecID_AV_CODEC_ID_HEVC,
            VideoCodec::Av1 => ffi::AVCodecID_AV_CODEC_ID_AV1,
        };

        // SAFETY: `avcodec_find_decoder` returns a static immutable `AVCodec*` or null.
        let av_codec = unsafe { ffi::avcodec_find_decoder(codec_id) };
        if av_codec.is_null() {
            return Err(DexError::Media(format!(
                "FFmpeg decoder not available for codec {codec:?}"
            )));
        }

        // SAFETY: `avcodec_alloc_context3` allocates an `AVCodecContext` for `av_codec`.
        let ctx = unsafe { ffi::avcodec_alloc_context3(av_codec) };
        if ctx.is_null() {
            return Err(DexError::Media("avcodec_alloc_context3 failed".into()));
        }

        // Configure ultra-low-latency decoding flags.
        // SAFETY: `ctx` is a freshly allocated, uniquely owned `AVCodecContext`.
        unsafe {
            (*ctx).flags |= ffi::AV_CODEC_FLAG_LOW_DELAY as i32;
            (*ctx).thread_count = 0; // auto-select threads for SW fallback
            (*ctx).thread_type = 2; // FF_THREAD_SLICE (zero frame-reordering latency!)
        }

        let (backend, hw_device_ctx) = init_hw_context(ctx, pref);
        info!(
            "Initialized {} decoder for {:?} (dmabuf_zero_copy={})",
            backend.label(),
            codec,
            export_dmabuf && backend == HwAccelKind::VaApiDmaBuf
        );

        // SAFETY: `ctx` and `av_codec` are valid non-null pointers.
        let rc = unsafe { ffi::avcodec_open2(ctx, av_codec, ptr::null_mut()) };
        if rc < 0 {
            // SAFETY: Clean up partially initialized contexts on failure.
            unsafe {
                let mut c = ctx;
                ffi::avcodec_free_context(&mut c);
                let mut h = hw_device_ctx;
                if !h.is_null() {
                    ffi::av_buffer_unref(&mut h);
                }
            }
            return Err(DexError::Media(format!(
                "avcodec_open2 failed: {}",
                ffi::av_error_string(rc)
            )));
        }

        // SAFETY: Allocate reusable packet & frame structs once (zero per-frame allocs).
        let (packet, frame, sw_frame) = unsafe {
            (
                ffi::av_packet_alloc(),
                ffi::av_frame_alloc(),
                ffi::av_frame_alloc(),
            )
        };
        if packet.is_null() || frame.is_null() || sw_frame.is_null() {
            // SAFETY: Free any allocated structures cleanly.
            unsafe {
                let mut p = packet;
                let mut f = frame;
                let mut sf = sw_frame;
                let mut c = ctx;
                let mut h = hw_device_ctx;
                if !p.is_null() {
                    ffi::av_packet_free(&mut p);
                }
                if !f.is_null() {
                    ffi::av_frame_free(&mut f);
                }
                if !sf.is_null() {
                    ffi::av_frame_free(&mut sf);
                }
                ffi::avcodec_free_context(&mut c);
                if !h.is_null() {
                    ffi::av_buffer_unref(&mut h);
                }
            }
            return Err(DexError::Media(
                "failed to allocate reusable AVPacket/AVFrame".into(),
            ));
        }

        Ok(Self {
            ctx,
            hw_device_ctx,
            packet,
            frame,
            sw_frame,
            backend,
            export_dmabuf,
            pool,
            config_cache: Vec::with_capacity(256),
            merged_buf: Vec::with_capacity(256 * 1024),
        })
    }

    fn export_vaapi_dmabuf(&self, pts_us: u64) -> Option<VideoFrame> {
        // SAFETY: `av_frame_alloc` allocates a fresh DRM PRIME frame container.
        let drm_frame = unsafe { ffi::av_frame_alloc() };
        if drm_frame.is_null() {
            return None;
        }
        // SAFETY: `drm_frame` and `self.frame` are valid non-null `AVFrame*`.
        let rc = unsafe {
            (*drm_frame).format = ffi::AVPixelFormat_AV_PIX_FMT_DRM_PRIME;
            ffi::av_hwframe_map(
                drm_frame,
                self.frame,
                ffi::AV_HWFRAME_MAP_READ as i32 | ffi::AV_HWFRAME_MAP_DIRECT as i32,
            )
        };
        if rc != 0 {
            debug!(
                "VA-API DMA-BUF direct map unavailable ({}); falling back to NV12 transfer",
                ffi::av_error_string(rc)
            );
            // SAFETY: `drm_frame` is uniquely owned here.
            unsafe {
                let mut df = drm_frame;
                ffi::av_frame_free(&mut df);
            }
            return None;
        }

        // SAFETY: When `av_hwframe_map` succeeds with `AV_PIX_FMT_DRM_PRIME`,
        // `drm_frame->data[0]` points to a valid `AVDRMFrameDescriptor`.
        let (width, height, descriptor) = unsafe {
            let desc = &*((*drm_frame).data[0] as *const ffi::AVDRMFrameDescriptor);
            let w = (*drm_frame).width.max(2) as u32;
            let h = (*drm_frame).height.max(2) as u32;
            let mut planes = [DmaBufPlane {
                fd: -1,
                offset: 0,
                stride: 0,
                modifier: 0,
            }; 4];
            let mut num_planes = 0usize;
            let mut fourcc = 0u32;
            if desc.nb_layers > 0 {
                let layer = &desc.layers[0];
                fourcc = layer.format;
                let count = (layer.nb_planes as usize).min(4);
                for i in 0..count {
                    let obj_idx = layer.planes[i].object_index as usize;
                    if obj_idx < (desc.nb_objects as usize).min(4) {
                        planes[i] = DmaBufPlane {
                            fd: desc.objects[obj_idx].fd,
                            offset: layer.planes[i].offset as u32,
                            stride: layer.planes[i].pitch as u32,
                            modifier: desc.objects[obj_idx].format_modifier,
                        };
                        num_planes += 1;
                    }
                }
            }
            (
                w,
                h,
                DmaBufDescriptor {
                    width: w,
                    height: h,
                    drm_fourcc: fourcc,
                    num_planes,
                    planes,
                },
            )
        };

        if descriptor.num_planes == 0 {
            // SAFETY: Release unused DRM frame on unexpected empty descriptor.
            unsafe {
                let mut df = drm_frame;
                ffi::av_frame_free(&mut df);
            }
            return None;
        }

        // SAFETY: Ownership of `drm_frame` transfers to `DmaBufOwner`, freed on Drop.
        let owner = unsafe { DmaBufOwner::from_raw(drm_frame) };
        Some(VideoFrame {
            width,
            height,
            pts_us,
            decoded_at: Instant::now(),
            backend: HwAccelKind::VaApiDmaBuf,
            format: PixelFormat::DmaBufNv12,
            storage: FrameStorage::DmaBuf {
                descriptor,
                _owner: owner,
            },
        })
    }

    fn copy_avframe_to_pooled_nv12(
        &self,
        src: *const ffi::AVFrame,
        pts_us: u64,
    ) -> Result<VideoFrame> {
        // SAFETY: `src` is a valid decoded `AVFrame` with populated data/linesize planes.
        let (width, height, pix_fmt) = unsafe {
            (
                (*src).width.max(2) as u32,
                (*src).height.max(2) as u32,
                (*src).format,
            )
        };

        let mut out = self.pool.acquire_nv12(width, height, self.backend);
        out.pts_us = pts_us;
        out.decoded_at = Instant::now();

        let FrameStorage::Nv12 {
            y_plane,
            uv_plane,
            y_stride,
            uv_stride,
        } = &mut out.storage
        else {
            return Err(DexError::Media("expected NV12 pooled storage".into()));
        };

        let w = width as usize;
        let h = height as usize;
        let ys = *y_stride as usize;
        let uvs = *uv_stride as usize;

        // SAFETY: `src->data[0..2]` and `src->linesize[0..2]` are validated by FFmpeg for NV12/YUV420P.
        unsafe {
            let src_y = (*src).data[0];
            let src_y_ls = (*src).linesize[0] as usize;
            if src_y.is_null() {
                return Err(DexError::Media(
                    "decoded AVFrame has null luma plane".into(),
                ));
            }
            for row in 0..h {
                ptr::copy_nonoverlapping(
                    src_y.add(row * src_y_ls),
                    y_plane.as_mut_ptr().add(row * ys),
                    w,
                );
            }

            let uv_h = h.div_ceil(2);
            if pix_fmt == ffi::AVPixelFormat_AV_PIX_FMT_NV12 {
                let src_uv = (*src).data[1];
                let src_uv_ls = (*src).linesize[1] as usize;
                for row in 0..uv_h {
                    ptr::copy_nonoverlapping(
                        src_uv.add(row * src_uv_ls),
                        uv_plane.as_mut_ptr().add(row * uvs),
                        w,
                    );
                }
            } else {
                // Convert planar YUV420P / YUVJ420P (separate U & V) into semi-planar NV12 in-place.
                let src_u = (*src).data[1];
                let src_v = (*src).data[2];
                let u_ls = (*src).linesize[1] as usize;
                let v_ls = (*src).linesize[2] as usize;
                let half_w = w / 2;
                if !src_u.is_null() && !src_v.is_null() {
                    for row in 0..uv_h {
                        let u_row = std::slice::from_raw_parts(src_u.add(row * u_ls), half_w);
                        let v_row = std::slice::from_raw_parts(src_v.add(row * v_ls), half_w);
                        let dst_row = &mut uv_plane[row * uvs..row * uvs + half_w * 2];
                        for col in 0..half_w {
                            dst_row[col * 2] = u_row[col];
                            dst_row[col * 2 + 1] = v_row[col];
                        }
                    }
                }
            }
        }

        Ok(out)
    }
}

impl VideoDecoder for FfmpegVideoDecoder {
    type Frame = VideoFrame;

    fn backend(&self) -> HwAccelKind {
        self.backend
    }

    fn decode_packet(
        &mut self,
        payload: &[u8],
        pts_us: u64,
        is_config: bool,
        is_keyframe: bool,
    ) -> Result<Option<Self::Frame>> {
        if is_config {
            self.config_cache.clear();
            self.config_cache.extend_from_slice(payload);
            return Ok(None);
        }

        let input: &[u8] = if !self.config_cache.is_empty() {
            self.merged_buf.clear();
            self.merged_buf.extend_from_slice(&self.config_cache);
            self.merged_buf.extend_from_slice(payload);
            self.config_cache.clear();
            &self.merged_buf
        } else {
            payload
        };

        // SAFETY: `self.packet` is a valid `AVPacket` whose `data` pointer borrows `input` only
        // for the synchronous duration of `avcodec_send_packet` before being cleared.
        let send_rc = unsafe {
            ffi::av_packet_unref(self.packet);
            (*self.packet).data = input.as_ptr() as *mut u8;
            (*self.packet).size = input.len() as i32;
            (*self.packet).pts = pts_us as i64;
            (*self.packet).dts = pts_us as i64;
            if is_keyframe {
                (*self.packet).flags |= ffi::AV_PKT_FLAG_KEY as i32;
            }
            let rc = ffi::avcodec_send_packet(self.ctx, self.packet);
            (*self.packet).data = ptr::null_mut();
            (*self.packet).size = 0;
            rc
        };

        if send_rc < 0 && send_rc != ffi::averror(libc::EAGAIN) {
            return Err(DexError::Media(format!(
                "avcodec_send_packet failed: {}",
                ffi::av_error_string(send_rc)
            )));
        }

        // SAFETY: `self.frame` is a reusable `AVFrame` owned exclusively by `self`.
        let recv_rc = unsafe {
            ffi::av_frame_unref(self.frame);
            ffi::avcodec_receive_frame(self.ctx, self.frame)
        };

        if recv_rc == ffi::averror(libc::EAGAIN) || recv_rc == ffi::AVERROR_EOF {
            return Ok(None);
        }
        if recv_rc < 0 {
            return Err(DexError::Media(format!(
                "avcodec_receive_frame failed: {}",
                ffi::av_error_string(recv_rc)
            )));
        }

        // SAFETY: `self.frame` contains a valid decoded frame from `avcodec_receive_frame`.
        let pix_fmt = unsafe { (*self.frame).format };

        if pix_fmt == ffi::AVPixelFormat_AV_PIX_FMT_VAAPI {
            if self.export_dmabuf {
                if let Some(dmabuf_frame) = self.export_vaapi_dmabuf(pts_us) {
                    if let FrameStorage::DmaBuf { descriptor, .. } = &dmabuf_frame.storage {
                        if descriptor.num_planes >= 2
                            && descriptor.planes[0].modifier == 0
                            && descriptor.planes[1].modifier == 0
                        {
                            return Ok(Some(dmabuf_frame));
                        }
                    }
                    drop(dmabuf_frame);
                }
            }
            // Hardware VA-API surface -> pooled NV12 transfer for tiled DRM modifiers.
            // SAFETY: Both `self.sw_frame` and `self.frame` are valid `AVFrame` pointers.
            let xfer_rc = unsafe {
                ffi::av_frame_unref(self.sw_frame);
                (*self.sw_frame).format = ffi::AVPixelFormat_AV_PIX_FMT_NV12;
                ffi::av_hwframe_transfer_data(self.sw_frame, self.frame, 0)
            };
            if xfer_rc < 0 {
                return Err(DexError::Media(format!(
                    "VA-API hwframe transfer failed: {}",
                    ffi::av_error_string(xfer_rc)
                )));
            }
            return self
                .copy_avframe_to_pooled_nv12(self.sw_frame, pts_us)
                .map(Some);
        }

        if pix_fmt == ffi::AVPixelFormat_AV_PIX_FMT_CUDA {
            // SAFETY: Transfer NVDEC CUDA frame to NV12 host frame.
            let xfer_rc = unsafe {
                ffi::av_frame_unref(self.sw_frame);
                (*self.sw_frame).format = ffi::AVPixelFormat_AV_PIX_FMT_NV12;
                ffi::av_hwframe_transfer_data(self.sw_frame, self.frame, 0)
            };
            if xfer_rc < 0 {
                return Err(DexError::Media(format!(
                    "NVDEC hwframe transfer failed: {}",
                    ffi::av_error_string(xfer_rc)
                )));
            }
            return self
                .copy_avframe_to_pooled_nv12(self.sw_frame, pts_us)
                .map(Some);
        }

        self.copy_avframe_to_pooled_nv12(self.frame, pts_us)
            .map(Some)
    }

    fn flush(&mut self) -> Result<()> {
        // SAFETY: `self.ctx` is a valid opened `AVCodecContext`.
        unsafe {
            ffi::avcodec_flush_buffers(self.ctx);
        }
        self.config_cache.clear();
        Ok(())
    }
}

impl Drop for FfmpegVideoDecoder {
    fn drop(&mut self) {
        // SAFETY: All FFmpeg pointers were allocated in `new()` and are uniquely owned by `self`.
        unsafe {
            if !self.packet.is_null() {
                ffi::av_packet_free(&mut self.packet);
            }
            if !self.frame.is_null() {
                ffi::av_frame_free(&mut self.frame);
            }
            if !self.sw_frame.is_null() {
                ffi::av_frame_free(&mut self.sw_frame);
            }
            if !self.ctx.is_null() {
                ffi::avcodec_free_context(&mut self.ctx);
            }
            if !self.hw_device_ctx.is_null() {
                ffi::av_buffer_unref(&mut self.hw_device_ctx);
            }
        }
    }
}

fn init_hw_context(
    ctx: *mut ffi::AVCodecContext,
    pref: DecoderPreference,
) -> (HwAccelKind, *mut ffi::AVBufferRef) {
    if pref == DecoderPreference::Software {
        return (HwAccelKind::Software, ptr::null_mut());
    }

    if matches!(pref, DecoderPreference::Auto | DecoderPreference::VaApi) {
        if let Some(node) = find_drm_render_node() {
            if let Ok(c_node) = CString::new(node.as_str()) {
                let mut hw: *mut ffi::AVBufferRef = ptr::null_mut();
                // SAFETY: `hw` is a valid out-pointer; `c_node` is NUL-terminated.
                let rc = unsafe {
                    ffi::av_hwdevice_ctx_create(
                        &mut hw,
                        ffi::AVHWDeviceType_AV_HWDEVICE_TYPE_VAAPI,
                        c_node.as_ptr(),
                        ptr::null_mut(),
                        0,
                    )
                };
                if rc == 0 && !hw.is_null() {
                    // SAFETY: `av_buffer_ref` increments refcount for `ctx->hw_device_ctx`.
                    unsafe {
                        (*ctx).hw_device_ctx = ffi::av_buffer_ref(hw);
                    }
                    return (HwAccelKind::VaApiDmaBuf, hw);
                }
                warn!(
                    "VA-API init on {node} failed ({}); checking fallback",
                    ffi::av_error_string(rc)
                );
            }
        }
    }

    if matches!(pref, DecoderPreference::Auto | DecoderPreference::Nvdec)
        && std::path::Path::new("/dev/nvidiactl").exists()
    {
        let mut hw: *mut ffi::AVBufferRef = ptr::null_mut();
        // SAFETY: `hw` is a valid out-pointer for CUDA/NVDEC context creation.
        let rc = unsafe {
            ffi::av_hwdevice_ctx_create(
                &mut hw,
                ffi::AVHWDeviceType_AV_HWDEVICE_TYPE_CUDA,
                ptr::null(),
                ptr::null_mut(),
                0,
            )
        };
        if rc == 0 && !hw.is_null() {
            // SAFETY: `av_buffer_ref` increments refcount for `ctx->hw_device_ctx`.
            unsafe {
                (*ctx).hw_device_ctx = ffi::av_buffer_ref(hw);
            }
            return (HwAccelKind::Nvdec, hw);
        }
    }

    (HwAccelKind::Software, ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_h264_h265_av1_decoders_with_automatic_fallback() {
        let pool = Arc::new(FramePool::preallocated(3, 640, 360, HwAccelKind::Software));
        for codec in [VideoCodec::H264, VideoCodec::H265, VideoCodec::Av1] {
            let mut dec =
                FfmpegVideoDecoder::new(codec, DecoderPreference::Auto, true, pool.clone())
                    .expect("decoder should initialize with fallback");
            dec.flush().unwrap();
        }
    }
}
