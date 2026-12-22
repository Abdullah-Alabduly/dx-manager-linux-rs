//! Blocking zero-allocation scrcpy video demux + decode loop designed to run on a dedicated OS thread.

use crate::decoder::{DecoderPreference, FfmpegVideoDecoder};
use crate::frame_pool::{FramePool, VideoFrame};
use dex_core::protocol::scrcpy::{
    DeviceMetaHeader, PacketHeader, VideoStreamHeader, DEVICE_NAME_LEN,
};
use dex_core::{DropOldestRing, Result, TelemetryCollector, VideoDecoder};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tracing::{debug, info, warn};

/// Summary returned when the video demux/decode loop exits.
#[derive(Debug, Clone)]
pub struct VideoDemuxStats {
    pub device_name: String,
    pub stream_header: VideoStreamHeader,
    pub packets_processed: u64,
    pub frames_output: u64,
}

/// Run the dedicated OS-thread video demux & decode pipeline:
/// 1. Reads scrcpy `DeviceMetaHeader` + `VideoStreamHeader`.
/// 2. Reuses a single pre-allocated packet buffer (`Vec<u8>`) for every packet.
/// 3. Decodes via VA-API (DMA-BUF) / NVDEC / SW fallback into recycled `FramePool` frames.
/// 4. Pushes into bounded `DropOldestRing<VideoFrame>`, recycling any evicted stale frame immediately.
pub fn run_video_demux_loop<R: Read>(
    mut stream: R,
    pref: DecoderPreference,
    export_dmabuf: bool,
    ring: Arc<DropOldestRing<VideoFrame>>,
    pool: Arc<FramePool>,
    telemetry: Arc<TelemetryCollector>,
    stop_flag: Arc<AtomicBool>,
) -> Result<VideoDemuxStats> {
    let mut meta_buf = [0u8; DEVICE_NAME_LEN];
    stream.read_exact(&mut meta_buf)?;
    let meta = DeviceMetaHeader::decode(&meta_buf);

    let mut hdr_buf = [0u8; VideoStreamHeader::WIRE_LEN];
    stream.read_exact(&mut hdr_buf)?;
    let stream_header = VideoStreamHeader::decode(&hdr_buf)?;
    info!(
        "Video stream started: device='{}' codec={:?} {}x{}",
        meta.device_name, stream_header.codec, stream_header.width, stream_header.height
    );

    let mut decoder =
        FfmpegVideoDecoder::new(stream_header.codec, pref, export_dmabuf, pool.clone())?;
    let mut pkt_hdr_buf = [0u8; PacketHeader::WIRE_LEN];
    // Pre-allocated packet buffer reused across every packet (zero hot-path allocations).
    let mut pkt_buf = Vec::with_capacity(512 * 1024);
    let mut packets_processed = 0u64;
    let mut frames_output = 0u64;

    while !stop_flag.load(Ordering::Relaxed) {
        if let Err(err) = stream.read_exact(&mut pkt_hdr_buf) {
            if err.kind() == std::io::ErrorKind::UnexpectedEof {
                debug!("Video stream reached clean EOF");
                break;
            }
            return Err(err.into());
        }

        let pkt_hdr = PacketHeader::decode(&pkt_hdr_buf)?;
        let sz = pkt_hdr.size as usize;
        if pkt_buf.len() < sz {
            pkt_buf.resize(sz, 0);
        }
        stream.read_exact(&mut pkt_buf[..sz])?;
        packets_processed += 1;

        let t0 = Instant::now();
        match decoder.decode_packet(
            &pkt_buf[..sz],
            pkt_hdr.pts_us,
            pkt_hdr.is_config,
            pkt_hdr.is_keyframe,
        ) {
            Ok(Some(frame)) => {
                telemetry.record_decode_us(t0.elapsed().as_micros() as u64);
                frames_output += 1;
                if let Some(evicted) = ring.push_drop_oldest(frame) {
                    telemetry.add_dropped_frames(1);
                    pool.recycle(evicted);
                }
            }
            Ok(None) => {}
            Err(e) => {
                warn!("Transient video decode error (continuing stream): {e}");
            }
        }
    }

    Ok(VideoDemuxStats {
        device_name: meta.device_name,
        stream_header,
        packets_processed,
        frames_output,
    })
}
