//! Low-latency Opus and raw PCM audio decoding piped directly into native Linux PipeWire.

pub mod decoder;
pub mod pipewire_sink;
pub mod stream;

pub use decoder::{OpusDecoder, PcmS16Decoder, StreamAudioDecoder};
pub use pipewire_sink::{probe_pipewire, AudioBackendKind, AudioOutputHandle, AudioSinkConfig};
pub use stream::run_audio_stream_loop;
