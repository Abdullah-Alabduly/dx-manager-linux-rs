//! Shared cross-crate traits and zero-copy media/display descriptor types.

use crate::error::Result;
use crate::protocol::scrcpy::ControlMessage;
use crate::telemetry::TelemetrySnapshot;
use serde::{Deserialize, Serialize};
use std::os::fd::RawFd;
use std::path::Path;

/// Video hardware acceleration backend active in `dex-media`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HwAccelKind {
    VaApiDmaBuf,
    Nvdec,
    Software,
}

impl HwAccelKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::VaApiDmaBuf => "VA-API DMA-BUF",
            Self::Nvdec => "NVDEC",
            Self::Software => "SW-CPU",
        }
    }
}

/// Pixel format produced by `dex-media` and consumed by `dex-render`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PixelFormat {
    /// Semi-planar 8-bit 4:2:0 Y + interleaved UV (native hardware & software output).
    Nv12,
    /// Packed 8-bit RGBA (diagnostic/HUD/fallback path).
    Rgba8,
    /// Zero-copy Linux DRM PRIME DMA-BUF surface (exported from VA-API).
    DmaBufNv12,
}

/// Single memory plane in an exported Linux DMA-BUF surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmaBufPlane {
    pub fd: RawFd,
    pub offset: u32,
    pub stride: u32,
    pub modifier: u64,
}

/// Linux DRM PRIME DMA-BUF zero-copy surface descriptor (`DRM_FORMAT_NV12`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmaBufDescriptor {
    pub width: u32,
    pub height: u32,
    pub drm_fourcc: u32,
    pub num_planes: usize,
    pub planes: [DmaBufPlane; 4],
}

/// Target Android virtual display geometry & streaming configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayConfig {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub max_fps: u32,
    pub bitrate_bps: u32,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            dpi: 240,
            max_fps: 60,
            bitrate_bps: 16_000_000,
        }
    }
}

/// Decoded interleaved floating-point PCM audio slice ready for PipeWire.
#[derive(Debug, Clone)]
pub struct DecodedAudioFrame {
    pub sample_rate: u32,
    pub channels: u16,
    pub pts_us: u64,
    pub samples_len: usize,
}

/// Trait implemented by video decoders in `dex-media`.
pub trait VideoDecoder: Send {
    type Frame;

    fn backend(&self) -> HwAccelKind;
    fn decode_packet(
        &mut self,
        payload: &[u8],
        pts_us: u64,
        is_config: bool,
        is_keyframe: bool,
    ) -> Result<Option<Self::Frame>>;
    fn flush(&mut self) -> Result<()>;
}

/// Trait implemented by audio decoders in `dex-audio`.
pub trait AudioDecoder: Send {
    fn decode_into(&mut self, packet: &[u8], out_pcm: &mut [f32]) -> Result<usize>;
}

/// Trait implemented by GPU frame renderers in `dex-render`.
pub trait FrameRenderer {
    type Frame;

    fn render_frame(&mut self, frame: &Self::Frame, telemetry: &TelemetrySnapshot) -> Result<()>;
    fn resize(&mut self, width: u32, height: u32);
    fn toggle_hud(&mut self) -> bool;
}

/// Trait implemented by input/IME translation layers in `dex-input`.
pub trait InputBackend: Send {
    fn push_control(&mut self, msg: ControlMessage) -> Result<()>;
}

/// Trait implemented by bidirectional clipboard managers in `dex-input`.
pub trait ClipboardBackend: Send {
    fn get_text(&mut self) -> Result<Option<String>>;
    fn set_text(&mut self, text: &str) -> Result<()>;
}

/// Trait abstracting device transport operations in `dex-transport`.
pub trait DeviceTransport: Send + Sync {
    fn serial(&self) -> &str;
    fn push_file(&self, local: &Path, remote: &str) -> Result<()>;
}
