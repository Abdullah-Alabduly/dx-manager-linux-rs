//! Lock-free, zero-allocation performance telemetry collector (FPS, decode ms, render ms,
//! dropped frames, audio underruns, and Linux RSS RAM from `/proc/self/statm`).

use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const LATENCY_WINDOW: usize = 64;

/// Immutable telemetry snapshot rendered on the HUD and reported by `--benchmark`.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct TelemetrySnapshot {
    pub fps: f32,
    pub decode_avg_ms: f32,
    pub decode_p99_ms: f32,
    pub render_avg_ms: f32,
    pub render_p99_ms: f32,
    pub e2e_avg_ms: f32,
    pub frames_decoded: u64,
    pub frames_rendered: u64,
    pub dropped_frames: u64,
    pub audio_underruns: u64,
    pub rss_mb: f32,
}

/// Thread-safe, lock-free telemetry collector updated directly from media/render/audio hot paths.
pub struct TelemetryCollector {
    started_at: Instant,
    frames_decoded: AtomicU64,
    frames_rendered: AtomicU64,
    dropped_frames: AtomicU64,
    audio_underruns: AtomicU64,
    decode_ring: [AtomicU64; LATENCY_WINDOW],
    decode_idx: AtomicU64,
    render_ring: [AtomicU64; LATENCY_WINDOW],
    render_idx: AtomicU64,
    e2e_ring: [AtomicU64; LATENCY_WINDOW],
    e2e_idx: AtomicU64,
    fps_window_start_ms: AtomicU64,
    fps_window_frames: AtomicU64,
    last_fps_x100: AtomicU64,
}

impl Default for TelemetryCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetryCollector {
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            frames_decoded: AtomicU64::new(0),
            frames_rendered: AtomicU64::new(0),
            dropped_frames: AtomicU64::new(0),
            audio_underruns: AtomicU64::new(0),
            decode_ring: std::array::from_fn(|_| AtomicU64::new(0)),
            decode_idx: AtomicU64::new(0),
            render_ring: std::array::from_fn(|_| AtomicU64::new(0)),
            render_idx: AtomicU64::new(0),
            e2e_ring: std::array::from_fn(|_| AtomicU64::new(0)),
            e2e_idx: AtomicU64::new(0),
            fps_window_start_ms: AtomicU64::new(0),
            fps_window_frames: AtomicU64::new(0),
            last_fps_x100: AtomicU64::new(0),
        }
    }

    #[inline]
    pub fn record_decode_us(&self, us: u64) {
        self.frames_decoded.fetch_add(1, Ordering::Relaxed);
        let idx = self.decode_idx.fetch_add(1, Ordering::Relaxed) as usize % LATENCY_WINDOW;
        self.decode_ring[idx].store(us, Ordering::Relaxed);
    }

    #[inline]
    pub fn record_render_us(&self, render_us: u64, e2e_us: u64) {
        self.frames_rendered.fetch_add(1, Ordering::Relaxed);
        let r_idx = self.render_idx.fetch_add(1, Ordering::Relaxed) as usize % LATENCY_WINDOW;
        self.render_ring[r_idx].store(render_us, Ordering::Relaxed);

        let e_idx = self.e2e_idx.fetch_add(1, Ordering::Relaxed) as usize % LATENCY_WINDOW;
        self.e2e_ring[e_idx].store(e2e_us, Ordering::Relaxed);

        let now_ms = self.started_at.elapsed().as_millis() as u64;
        let frames = self.fps_window_frames.fetch_add(1, Ordering::Relaxed) + 1;
        let start_ms = self.fps_window_start_ms.load(Ordering::Relaxed);
        let elapsed_ms = now_ms.saturating_sub(start_ms);
        if elapsed_ms >= 500
            && self
                .fps_window_start_ms
                .compare_exchange(start_ms, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            self.fps_window_frames.store(0, Ordering::Relaxed);
            let fps_x100 = (frames * 100_000) / elapsed_ms.max(1);
            self.last_fps_x100.store(fps_x100, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn add_dropped_frames(&self, count: u64) {
        if count > 0 {
            self.dropped_frames.fetch_add(count, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn record_audio_underrun(&self) {
        self.audio_underruns.fetch_add(1, Ordering::Relaxed);
    }

    /// Capture an immutable telemetry snapshot (stack-allocated computation, zero heap allocs).
    pub fn snapshot(&self) -> TelemetrySnapshot {
        let frames_decoded = self.frames_decoded.load(Ordering::Relaxed);
        let frames_rendered = self.frames_rendered.load(Ordering::Relaxed);
        let (decode_avg_ms, decode_p99_ms) = summarize_ring(
            &self.decode_ring,
            frames_decoded.min(LATENCY_WINDOW as u64) as usize,
        );
        let (render_avg_ms, render_p99_ms) = summarize_ring(
            &self.render_ring,
            frames_rendered.min(LATENCY_WINDOW as u64) as usize,
        );
        let (e2e_avg_ms, _) = summarize_ring(
            &self.e2e_ring,
            frames_rendered.min(LATENCY_WINDOW as u64) as usize,
        );

        let cached_fps = self.last_fps_x100.load(Ordering::Relaxed);
        let fps = if cached_fps > 0 {
            cached_fps as f32 / 100.0
        } else {
            let secs = self.started_at.elapsed().as_secs_f32().max(0.001);
            frames_rendered as f32 / secs
        };

        TelemetrySnapshot {
            fps,
            decode_avg_ms,
            decode_p99_ms,
            render_avg_ms,
            render_p99_ms,
            e2e_avg_ms,
            frames_decoded,
            frames_rendered,
            dropped_frames: self.dropped_frames.load(Ordering::Relaxed),
            audio_underruns: self.audio_underruns.load(Ordering::Relaxed),
            rss_mb: read_linux_rss_mb(),
        }
    }
}

fn summarize_ring(ring: &[AtomicU64; LATENCY_WINDOW], count: usize) -> (f32, f32) {
    if count == 0 {
        return (0.0, 0.0);
    }
    let mut samples = [0u64; LATENCY_WINDOW];
    let mut sum = 0u64;
    for (dst, src) in samples.iter_mut().zip(ring.iter()).take(count) {
        let v = src.load(Ordering::Relaxed);
        *dst = v;
        sum = sum.saturating_add(v);
    }
    let slice = &mut samples[..count];
    slice.sort_unstable();
    let p99_idx = ((count - 1) * 99) / 100;
    let avg_ms = (sum as f32 / count as f32) / 1000.0;
    let p99_ms = slice[p99_idx] as f32 / 1000.0;
    (avg_ms, p99_ms)
}

/// Read current process resident set size (RSS) in MiB directly from Linux `/proc/self/statm`.
pub fn read_linux_rss_mb() -> f32 {
    let mut buf = [0u8; 128];
    let Ok(mut file) = std::fs::File::open("/proc/self/statm") else {
        return 0.0;
    };
    let Ok(n) = std::io::Read::read(&mut file, &mut buf) else {
        return 0.0;
    };
    let Ok(text) = std::str::from_utf8(&buf[..n]) else {
        return 0.0;
    };
    let Some(rss_pages) = text
        .split_ascii_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return 0.0;
    };
    // SAFETY: `sysconf(_SC_PAGESIZE)` is a read-only POSIX query with no pointer arguments.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page_bytes = if page_size > 0 {
        page_size as u64
    } else {
        4096
    };
    (rss_pages * page_bytes) as f32 / (1024.0 * 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_latencies_and_rss() {
        let t = TelemetryCollector::new();
        for us in [1000, 2000, 3000, 4000] {
            t.record_decode_us(us);
            t.record_render_us(us / 2, us + us / 2);
        }
        t.add_dropped_frames(2);
        let snap = t.snapshot();
        assert_eq!(snap.frames_decoded, 4);
        assert_eq!(snap.frames_rendered, 4);
        assert_eq!(snap.dropped_frames, 2);
        assert!((snap.decode_avg_ms - 2.5).abs() < 0.05);
        assert!(snap.rss_mb > 0.0);
    }
}
