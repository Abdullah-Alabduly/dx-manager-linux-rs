//! Zero-allocation Opus (`libopus` FFI) and raw S16LE PCM decoders for scrcpy audio streams.

use dex_core::protocol::scrcpy::AudioCodec;
use dex_core::{AudioDecoder, DexError, Result};
use std::ffi::{c_char, c_int, CStr};

/// Default scrcpy audio parameters: 48 kHz stereo interleaved F32.
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;
pub const DEFAULT_CHANNELS: u16 = 2;
/// Maximum Opus frame duration (120 ms at 48 kHz = 5760 samples per channel).
pub const MAX_OPUS_FRAME_SAMPLES_PER_CH: usize = 5760;

#[repr(C)]
struct RawOpusDecoder {
    _private: [u8; 0],
}

extern "C" {
    fn opus_decoder_create(fs: i32, channels: c_int, error: *mut c_int) -> *mut RawOpusDecoder;
    fn opus_decode_float(
        st: *mut RawOpusDecoder,
        data: *const u8,
        len: i32,
        pcm: *mut f32,
        frame_size: c_int,
        decode_fec: c_int,
    ) -> c_int;
    fn opus_decoder_destroy(st: *mut RawOpusDecoder);
    fn opus_strerror(error: c_int) -> *const c_char;
}

fn opus_err(code: c_int) -> String {
    // SAFETY: `opus_strerror` returns a static NUL-terminated error string for any integer code.
    let ptr = unsafe { opus_strerror(code) };
    if ptr.is_null() {
        format!("opus error {code}")
    } else {
        // SAFETY: `ptr` is non-null and points to static NUL-terminated ASCII from libopus.
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

/// Safe RAII wrapper around `libopus` `OpusDecoder`.
pub struct OpusDecoder {
    raw: *mut RawOpusDecoder,
    channels: usize,
}

// SAFETY: `RawOpusDecoder` is uniquely owned and accessed from one audio thread at a time.
unsafe impl Send for OpusDecoder {}

impl OpusDecoder {
    pub fn new(sample_rate: u32, channels: u16) -> Result<Self> {
        let mut err: c_int = 0;
        // SAFETY: `err` is a valid writable out-pointer; `sample_rate` and `channels` are validated by libopus.
        let raw = unsafe { opus_decoder_create(sample_rate as i32, channels as c_int, &mut err) };
        if raw.is_null() || err != 0 {
            return Err(DexError::Audio(format!(
                "opus_decoder_create({sample_rate}Hz, {channels}ch) failed: {}",
                opus_err(err)
            )));
        }
        Ok(Self {
            raw,
            channels: channels as usize,
        })
    }
}

impl AudioDecoder for OpusDecoder {
    fn decode_into(&mut self, packet: &[u8], out_pcm: &mut [f32]) -> Result<usize> {
        let max_frames = (out_pcm.len() / self.channels) as c_int;
        if max_frames <= 0 {
            return Err(DexError::Audio("audio output PCM buffer too small".into()));
        }
        // SAFETY: `self.raw` is a valid OpusDecoder, `packet` is valid for `packet.len()` bytes
        // (or null for PLC when empty), and `out_pcm` has capacity for `max_frames * channels` floats.
        let decoded_per_ch = unsafe {
            let ptr = if packet.is_empty() {
                std::ptr::null()
            } else {
                packet.as_ptr()
            };
            opus_decode_float(
                self.raw,
                ptr,
                packet.len() as i32,
                out_pcm.as_mut_ptr(),
                max_frames,
                0,
            )
        };
        if decoded_per_ch < 0 {
            return Err(DexError::Audio(format!(
                "opus_decode_float failed: {}",
                opus_err(decoded_per_ch)
            )));
        }
        Ok((decoded_per_ch as usize) * self.channels)
    }
}

impl Drop for OpusDecoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `self.raw` was created by `opus_decoder_create` and is uniquely owned by `self`.
            unsafe {
                opus_decoder_destroy(self.raw);
            }
        }
    }
}

/// Zero-allocation raw signed 16-bit little-endian PCM -> interleaved F32 decoder.
#[derive(Debug, Default)]
pub struct PcmS16Decoder;

impl AudioDecoder for PcmS16Decoder {
    fn decode_into(&mut self, packet: &[u8], out_pcm: &mut [f32]) -> Result<usize> {
        let (chunks, _) = packet.as_chunks::<2>();
        let sample_count = chunks.len().min(out_pcm.len());
        for (dst, &[lo, hi]) in out_pcm.iter_mut().zip(chunks).take(sample_count) {
            let s16 = i16::from_le_bytes([lo, hi]);
            *dst = f32::from(s16) / 32768.0;
        }
        Ok(sample_count)
    }
}

/// Unified decoder dispatching Opus or raw PCM streams from scrcpy.
pub enum StreamAudioDecoder {
    Opus(OpusDecoder),
    RawPcm(PcmS16Decoder),
}

impl StreamAudioDecoder {
    pub fn new(codec: AudioCodec, sample_rate: u32, channels: u16) -> Result<Self> {
        match codec {
            AudioCodec::Opus => Ok(Self::Opus(OpusDecoder::new(sample_rate, channels)?)),
            AudioCodec::Raw => Ok(Self::RawPcm(PcmS16Decoder)),
            other => Err(DexError::Audio(format!(
                "unsupported audio codec {other:?}; use `opus` or `raw` on scrcpy-server"
            ))),
        }
    }
}

impl AudioDecoder for StreamAudioDecoder {
    fn decode_into(&mut self, packet: &[u8], out_pcm: &mut [f32]) -> Result<usize> {
        match self {
            Self::Opus(d) => d.decode_into(packet, out_pcm),
            Self::RawPcm(d) => d.decode_into(packet, out_pcm),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_decoder_handles_plc_packet() {
        let mut dec = OpusDecoder::new(DEFAULT_SAMPLE_RATE, DEFAULT_CHANNELS).unwrap();
        let mut out = [0.0f32; 960 * 2];
        // Valid 3-byte Opus silent CELT/SILK DTX TOC frame (0xf8, 0xff, 0xfe).
        let silent_frame = [0xf8u8, 0xff, 0xfe];
        let samples = dec.decode_into(&silent_frame, &mut out).unwrap();
        assert!(samples > 0);
    }

    #[test]
    fn raw_pcm_s16_to_f32_conversion() {
        let mut dec = PcmS16Decoder;
        let mut input = Vec::new();
        input.extend_from_slice(&16384i16.to_le_bytes());
        input.extend_from_slice(&(-16384i16).to_le_bytes());
        let mut out = [0.0f32; 2];
        let n = dec.decode_into(&input, &mut out).unwrap();
        assert_eq!(n, 2);
        assert!((out[0] - 0.5).abs() < 0.001);
        assert!((out[1] + 0.5).abs() < 0.001);
    }
}
