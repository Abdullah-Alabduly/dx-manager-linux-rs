//! Blocking scrcpy audio stream demux + decode loop for a dedicated OS thread.

use crate::decoder::{
    StreamAudioDecoder, DEFAULT_CHANNELS, DEFAULT_SAMPLE_RATE, MAX_OPUS_FRAME_SAMPLES_PER_CH,
};
use crate::pipewire_sink::AudioOutputHandle;
use dex_core::protocol::scrcpy::{AudioStreamHeader, PacketHeader};
use dex_core::{AudioDecoder, Result};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tracing::{debug, info, warn};

/// Read framed audio packets from scrcpy's audio socket, decode Opus/PCM into a pre-allocated
/// stack/heap buffer with zero hot-path allocations, and push into PipeWire.
pub fn run_audio_stream_loop<R: Read>(
    mut stream: R,
    output: &AudioOutputHandle,
    stop_flag: Arc<AtomicBool>,
) -> Result<u64> {
    let mut hdr_buf = [0u8; AudioStreamHeader::WIRE_LEN];
    stream.read_exact(&mut hdr_buf)?;
    let audio_hdr = AudioStreamHeader::decode(&hdr_buf)?;
    info!(
        "Audio stream active: codec={:?} sink={:?}",
        audio_hdr.codec,
        output.backend()
    );

    let mut decoder =
        StreamAudioDecoder::new(audio_hdr.codec, DEFAULT_SAMPLE_RATE, DEFAULT_CHANNELS)?;
    let mut pkt_hdr_buf = [0u8; PacketHeader::WIRE_LEN];
    let mut pkt_buf = Vec::with_capacity(16 * 1024);
    let mut pcm_scratch = vec![0.0f32; MAX_OPUS_FRAME_SAMPLES_PER_CH * (DEFAULT_CHANNELS as usize)];
    let mut packets = 0u64;

    while !stop_flag.load(Ordering::Relaxed) {
        if let Err(err) = stream.read_exact(&mut pkt_hdr_buf) {
            if err.kind() == std::io::ErrorKind::UnexpectedEof {
                debug!("Audio stream reached clean EOF");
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

        if pkt_hdr.is_config {
            continue;
        }
        match decoder.decode_into(&pkt_buf[..sz], &mut pcm_scratch) {
            Ok(sample_count) if sample_count > 0 => {
                output.push_samples(&pcm_scratch[..sample_count]);
                packets += 1;
            }
            Ok(_) => {}
            Err(e) => warn!("Transient audio decode error: {e}"),
        }
    }

    Ok(packets)
}
