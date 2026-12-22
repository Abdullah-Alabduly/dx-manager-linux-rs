//! Demuxer, VA-API/NVDEC/SW hardware video decoder (`H.264`, `H.265`, `AV1`),
//! zero-copy DMA-BUF descriptor export, and pre-allocated frame pool.

pub mod decoder;
pub mod demuxer;
pub mod ffi;
pub mod frame_pool;
pub mod probe;

pub use decoder::{DecoderPreference, FfmpegVideoDecoder};
pub use demuxer::{run_video_demux_loop, VideoDemuxStats};
pub use frame_pool::{FramePool, FrameStorage, VideoFrame};
pub use probe::{probe_hardware_decoders, HwProbeReport};
