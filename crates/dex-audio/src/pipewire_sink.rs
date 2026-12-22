//! Native Linux PipeWire low-latency audio playback sink (`~5.3ms` quantum `256/48000`)
//! with lock-free drop-oldest PCM buffering and automatic silent fallback when PipeWire is absent.

use crate::decoder::{DEFAULT_CHANNELS, DEFAULT_SAMPLE_RATE};
use crossbeam_queue::ArrayQueue;
use dex_core::{Result, TelemetryCollector};
use pipewire as pw;
use pw::spa;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use tracing::{debug, info, warn};

/// Active audio sink backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum AudioBackendKind {
    PipeWire,
    NullFallback,
}

/// Configuration for the native PipeWire playback node.
#[derive(Debug, Clone)]
pub struct AudioSinkConfig {
    pub stream_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// Target PipeWire quantum in frames (256 frames @ 48 kHz = 5.33 ms).
    pub quantum_frames: u32,
    /// Maximum buffered duration before dropping oldest samples (prevents latency drift).
    pub max_buffer_ms: u32,
}

impl Default for AudioSinkConfig {
    fn default() -> Self {
        Self {
            stream_name: "DX-Manager Android Audio".to_string(),
            sample_rate: DEFAULT_SAMPLE_RATE,
            channels: DEFAULT_CHANNELS,
            quantum_frames: 256,
            max_buffer_ms: 40,
        }
    }
}

/// Check whether a PipeWire daemon socket is reachable in the current Linux session.
pub fn probe_pipewire() -> bool {
    let runtime_dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    if runtime_dir.is_empty() {
        return false;
    }
    let default_sock = std::path::Path::new(&runtime_dir).join("pipewire-0");
    if default_sock.exists() {
        return true;
    }
    if let Ok(custom) = std::env::var("PIPEWIRE_REMOTE") {
        return std::path::Path::new(&runtime_dir).join(custom).exists();
    }
    false
}

/// Lock-free producer handle feeding decoded interleaved `f32` PCM samples into PipeWire.
pub struct AudioOutputHandle {
    backend: AudioBackendKind,
    pcm_ring: Arc<ArrayQueue<f32>>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl AudioOutputHandle {
    /// Start a dedicated PipeWire audio playback thread, automatically falling back to a
    /// headless null sink if PipeWire is not running in the current environment.
    pub fn start(cfg: AudioSinkConfig, telemetry: Arc<TelemetryCollector>) -> Result<Self> {
        let max_samples = ((cfg.sample_rate as usize * cfg.max_buffer_ms as usize) / 1000)
            * (cfg.channels as usize);
        let pcm_ring = Arc::new(ArrayQueue::new(max_samples.max(2048)));
        let stop_flag = Arc::new(AtomicBool::new(false));

        if !probe_pipewire() {
            debug!("PipeWire socket not found in XDG_RUNTIME_DIR; using silent null audio sink");
            return Ok(Self {
                backend: AudioBackendKind::NullFallback,
                pcm_ring,
                stop_flag,
                worker: None,
            });
        }

        let ring_clone = pcm_ring.clone();
        let stop_clone = stop_flag.clone();
        let tel_clone = telemetry.clone();
        let (init_tx, init_rx) = std::sync::mpsc::sync_channel::<bool>(1);

        let handle = std::thread::Builder::new()
            .name("dex-pipewire".to_string())
            .spawn(move || {
                run_pipewire_thread(cfg, ring_clone, stop_clone, tel_clone, init_tx);
            })?;

        let pw_ready = init_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap_or(false);
        if pw_ready {
            info!("PipeWire low-latency audio sink active");
            Ok(Self {
                backend: AudioBackendKind::PipeWire,
                pcm_ring,
                stop_flag,
                worker: Some(handle),
            })
        } else {
            warn!("PipeWire stream initialization failed; falling back to silent null sink");
            stop_flag.store(true, Ordering::Relaxed);
            Ok(Self {
                backend: AudioBackendKind::NullFallback,
                pcm_ring,
                stop_flag,
                worker: Some(handle),
            })
        }
    }

    pub fn backend(&self) -> AudioBackendKind {
        self.backend
    }

    /// Push interleaved F32 PCM samples with drop-oldest backpressure (zero allocations).
    #[inline]
    pub fn push_samples(&self, samples: &[f32]) {
        if self.backend == AudioBackendKind::NullFallback {
            return;
        }
        for &sample in samples {
            if self.pcm_ring.push(sample).is_err() {
                let _ = self.pcm_ring.pop();
                let _ = self.pcm_ring.push(sample);
            }
        }
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for AudioOutputHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_pipewire_thread(
    cfg: AudioSinkConfig,
    ring: Arc<ArrayQueue<f32>>,
    stop_flag: Arc<AtomicBool>,
    telemetry: Arc<TelemetryCollector>,
    init_tx: std::sync::mpsc::SyncSender<bool>,
) {
    pw::init();

    let Ok(mainloop) = pw::main_loop::MainLoopRc::new(None) else {
        let _ = init_tx.send(false);
        return;
    };
    let Ok(context) = pw::context::ContextBox::new(mainloop.loop_(), None) else {
        let _ = init_tx.send(false);
        return;
    };
    let Ok(core) = context.connect(None) else {
        let _ = init_tx.send(false);
        return;
    };

    let latency_prop = format!("{}/{}", cfg.quantum_frames, cfg.sample_rate);
    let props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Playback",
        *pw::keys::MEDIA_ROLE => "Game",
        *pw::keys::NODE_LATENCY => latency_prop.as_str(),
        *pw::keys::APP_NAME => "dx-manager",
    };

    let Ok(stream) = pw::stream::StreamBox::new(&core, &cfg.stream_name, props) else {
        let _ = init_tx.send(false);
        return;
    };

    let channels = cfg.channels as usize;
    let stride = std::mem::size_of::<f32>() * channels;
    let ring_cb = ring.clone();
    let tel_cb = telemetry.clone();

    let Ok(_listener) = stream
        .add_local_listener_with_user_data(())
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let datas = buffer.datas_mut();
            if datas.is_empty() {
                return;
            }
            let data = &mut datas[0];
            let Some(slice) = data.data() else {
                return;
            };

            let n_frames = (slice.len() / stride).min(cfg.quantum_frames as usize);
            let total_floats = n_frames * channels;
            let mut underrun = false;

            for i in 0..total_floats {
                let sample = match ring_cb.pop() {
                    Some(s) => s,
                    None => {
                        underrun = true;
                        0.0f32
                    }
                };
                let bytes = sample.to_le_bytes();
                let off = i * 4;
                slice[off..off + 4].copy_from_slice(&bytes);
            }
            if underrun {
                tel_cb.record_audio_underrun();
            }

            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as i32;
            *chunk.size_mut() = (n_frames * stride) as u32;
        })
        .register()
    else {
        let _ = init_tx.send(false);
        return;
    };

    let mut audio_info = spa::param::audio::AudioInfoRaw::new();
    audio_info.set_format(spa::param::audio::AudioFormat::F32LE);
    audio_info.set_rate(cfg.sample_rate);
    audio_info.set_channels(cfg.channels as u32);

    let values: Vec<u8> = match spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object {
            type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
            id: spa::param::ParamType::EnumFormat.as_raw(),
            properties: audio_info.into(),
        }),
    ) {
        Ok((cursor, _)) => cursor.into_inner(),
        Err(_) => {
            let _ = init_tx.send(false);
            return;
        }
    };

    let Some(pod) = spa::pod::Pod::from_bytes(&values) else {
        let _ = init_tx.send(false);
        return;
    };

    let mut params = [pod];
    if stream
        .connect(
            spa::utils::Direction::Output,
            None,
            pw::stream::StreamFlags::AUTOCONNECT
                | pw::stream::StreamFlags::MAP_BUFFERS
                | pw::stream::StreamFlags::RT_PROCESS,
            &mut params,
        )
        .is_err()
    {
        let _ = init_tx.send(false);
        return;
    }

    let _ = init_tx.send(true);

    // Run PipeWire mainloop with periodic shutdown check so Stop exits cleanly without hanging.
    let mainloop_weak = mainloop.downgrade();
    let _timer = mainloop.loop_().add_timer(move |_| {
        if stop_flag.load(Ordering::Relaxed) {
            if let Some(ml) = mainloop_weak.upgrade() {
                ml.quit();
            }
        }
    });
    let _ = _timer.update_timer(
        Some(std::time::Duration::from_millis(50)),
        Some(std::time::Duration::from_millis(50)),
    );

    mainloop.run();
}
