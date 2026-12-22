//! Pre-allocated video frame pool supporting zero-copy Linux DRM PRIME DMA-BUF surfaces
//! and recycled NV12/RGBA buffers with zero hot-path heap allocations.

use crate::ffi;
use dex_core::{DmaBufDescriptor, HwAccelKind, PixelFormat};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::time::Instant;

/// Owned handle keeping an FFmpeg `AVFrame` backing an exported DMA-BUF alive
/// until the renderer finishes sampling and recycles the frame.
pub struct DmaBufOwner {
    frame: *mut ffi::AVFrame,
}

// SAFETY: `AVFrame` pointers returned by `av_hwframe_map` are owned exclusively by one
// `VideoFrame` at a time and moved between the decode thread and render thread safely.
unsafe impl Send for DmaBufOwner {}

impl DmaBufOwner {
    /// Construct from a non-null owned `AVFrame*` allocated with `av_frame_alloc()`.
    ///
    /// # Safety
    /// Caller transfers unique ownership of `frame` (must be freed via `av_frame_free`).
    pub unsafe fn from_raw(frame: *mut ffi::AVFrame) -> Self {
        Self { frame }
    }
}

impl Drop for DmaBufOwner {
    fn drop(&mut self) {
        if !self.frame.is_null() {
            // SAFETY: `self.frame` was allocated by `av_frame_alloc` and uniquely owned by `self`.
            unsafe {
                ffi::av_frame_free(&mut self.frame);
            }
        }
    }
}

/// Backing pixel storage of a decoded video frame.
pub enum FrameStorage {
    /// Zero-copy VA-API DRM PRIME DMA-BUF surface descriptor + lifetime guard.
    DmaBuf {
        descriptor: DmaBufDescriptor,
        _owner: DmaBufOwner,
    },
    /// Semi-planar NV12 (`Y` + interleaved `UV`), pre-allocated and recycled via `FramePool`.
    Nv12 {
        y_plane: Vec<u8>,
        uv_plane: Vec<u8>,
        y_stride: u32,
        uv_stride: u32,
    },
    /// Packed RGBA8 (used for synthetic diagnostics / fallback).
    Rgba8 { data: Vec<u8>, stride: u32 },
}

/// Decoded video frame passed through `DropOldestRing<VideoFrame>` to `dex-render`.
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub pts_us: u64,
    pub decoded_at: Instant,
    pub backend: HwAccelKind,
    pub format: PixelFormat,
    pub storage: FrameStorage,
}

impl VideoFrame {
    /// Allocate an empty reusable NV12 frame slot for `width x height`.
    pub fn new_nv12(width: u32, height: u32, backend: HwAccelKind) -> Self {
        let w = width.max(2);
        let h = height.max(2);
        let y_len = (w as usize) * (h as usize);
        let uv_len = (w as usize) * (h as usize).div_ceil(2);
        Self {
            width: w,
            height: h,
            pts_us: 0,
            decoded_at: Instant::now(),
            backend,
            format: PixelFormat::Nv12,
            storage: FrameStorage::Nv12 {
                y_plane: vec![16u8; y_len],
                uv_plane: vec![128u8; uv_len],
                y_stride: w,
                uv_stride: w,
            },
        }
    }

    /// Resize existing NV12 buffers only if dimensions grew beyond capacity (zero realloc in steady state).
    pub fn ensure_nv12_capacity(&mut self, width: u32, height: u32) {
        let y_len = (width as usize) * (height as usize);
        let uv_len = (width as usize) * (height as usize).div_ceil(2);
        match &mut self.storage {
            FrameStorage::Nv12 {
                y_plane,
                uv_plane,
                y_stride,
                uv_stride,
            } => {
                if y_plane.len() != y_len {
                    y_plane.resize(y_len, 16);
                }
                if uv_plane.len() != uv_len {
                    uv_plane.resize(uv_len, 128);
                }
                *y_stride = width;
                *uv_stride = width;
            }
            _ => {
                self.storage = FrameStorage::Nv12 {
                    y_plane: vec![16u8; y_len],
                    uv_plane: vec![128u8; uv_len],
                    y_stride: width,
                    uv_stride: width,
                };
            }
        }
        self.width = width;
        self.height = height;
        self.format = PixelFormat::Nv12;
    }

    /// Generate an animated NV12 color-bar test pattern in-place (zero allocations) for `--benchmark`.
    pub fn fill_synthetic_nv12(&mut self, frame_index: u64) {
        let w = self.width as usize;
        let h = self.height as usize;
        self.pts_us = frame_index * 16_666;
        self.decoded_at = Instant::now();
        if let FrameStorage::Nv12 {
            y_plane,
            uv_plane,
            y_stride,
            uv_stride,
        } = &mut self.storage
        {
            let ys = *y_stride as usize;
            let uvs = *uv_stride as usize;
            let shift = (frame_index as usize * 8) % w.max(1);
            for row in 0..h {
                let row_slice = &mut y_plane[row * ys..row * ys + w];
                let base_y = (((row * 220) / h.max(1)) + 16) as u8;
                for (x, px) in row_slice.iter_mut().enumerate() {
                    let bar = ((x + shift) * 8 / w.max(1)) & 7;
                    *px = base_y.saturating_add((bar as u8) * 8);
                }
            }
            let uv_h = h / 2;
            for row in 0..uv_h {
                let row_slice = &mut uv_plane[row * uvs..row * uvs + w];
                let u_val = (96 + ((row + frame_index as usize) & 63)) as u8;
                let v_val = (160u8).saturating_sub(((row + frame_index as usize) & 63) as u8);
                for pair in row_slice.as_chunks_mut::<2>().0 {
                    pair[0] = u_val;
                    pair[1] = v_val;
                }
            }
        }
    }
}

/// Bounded recycling pool of pre-allocated [`VideoFrame`] slots.
pub struct FramePool {
    max_slots: usize,
    free: Mutex<VecDeque<VideoFrame>>,
}

impl FramePool {
    /// Pre-allocate `count` NV12 frames of size `width x height`.
    pub fn preallocated(count: usize, width: u32, height: u32, backend: HwAccelKind) -> Self {
        let cap = count.max(2);
        let mut free = VecDeque::with_capacity(cap);
        for _ in 0..cap {
            free.push_back(VideoFrame::new_nv12(width, height, backend));
        }
        Self {
            max_slots: cap,
            free: Mutex::new(free),
        }
    }

    /// Acquire a recycled NV12 frame slot, or allocate one if the pool is temporarily empty.
    #[inline]
    pub fn acquire_nv12(&self, width: u32, height: u32, backend: HwAccelKind) -> VideoFrame {
        if let Some(mut frame) = self.free.lock().pop_front() {
            frame.ensure_nv12_capacity(width, height);
            frame.backend = backend;
            frame
        } else {
            VideoFrame::new_nv12(width, height, backend)
        }
    }

    /// Return a consumed or evicted frame to the pool for reuse.
    #[inline]
    pub fn recycle(&self, frame: VideoFrame) {
        // DMA-BUF frames hold GPU surfaces that must be released back to the driver immediately.
        if matches!(frame.storage, FrameStorage::DmaBuf { .. }) {
            drop(frame);
            return;
        }
        let mut guard = self.free.lock();
        if guard.len() < self.max_slots {
            guard.push_back(frame);
        }
    }

    pub fn available(&self) -> usize {
        self.free.lock().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_pool_recycles_without_growing() {
        let pool = FramePool::preallocated(4, 320, 240, HwAccelKind::Software);
        assert_eq!(pool.available(), 4);
        let mut f = pool.acquire_nv12(320, 240, HwAccelKind::Software);
        assert_eq!(pool.available(), 3);
        f.fill_synthetic_nv12(1);
        pool.recycle(f);
        assert_eq!(pool.available(), 4);
    }
}
