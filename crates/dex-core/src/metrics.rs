//! Zero-overhead on-demand process resource profiler reading `/proc/self/statm`
//! and `/proc/self/stat` on Linux with safe cross-platform fallbacks on Windows/macOS.
//! Never runs background polling threads.

use serde::Serialize;

/// Lightweight process resource snapshot (read on-demand only).
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct ProcessMetrics {
    pub rss_mb: f32,
    pub cpu_user_ms: u64,
    pub cpu_sys_ms: u64,
}

/// Read current process resident set size (MiB).
#[cfg(target_os = "linux")]
pub fn current_rss_mb() -> f32 {
    let Ok(statm) = std::fs::read_to_string("/proc/self/statm") else {
        return 0.0;
    };
    let Some(resident_pages) = statm
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u64>().ok())
    else {
        return 0.0;
    };
    // SAFETY: `sysconf(_SC_PAGESIZE)` is a read-only POSIX query with no memory safety preconditions.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
    (resident_pages * page_size) as f32 / (1024.0 * 1024.0)
}

#[cfg(not(target_os = "linux"))]
pub fn current_rss_mb() -> f32 {
    0.0
}

/// Read cumulative process user + system CPU time (ms).
#[cfg(target_os = "linux")]
pub fn current_cpu_ms() -> (u64, u64) {
    let Ok(stat) = std::fs::read_to_string("/proc/self/stat") else {
        return (0, 0);
    };
    let Some((_, after_comm)) = stat.rsplit_once(')') else {
        return (0, 0);
    };
    let mut fields = after_comm.split_whitespace();
    let utime = fields
        .nth(11)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let stime = fields
        .next()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    // SAFETY: `sysconf(_SC_CLK_TCK)` is a read-only POSIX query.
    let ticks_per_sec = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    (
        (utime * 1000) / ticks_per_sec,
        (stime * 1000) / ticks_per_sec,
    )
}

#[cfg(not(target_os = "linux"))]
pub fn current_cpu_ms() -> (u64, u64) {
    (0, 0)
}

/// Capture an on-demand snapshot of process RSS and cumulative CPU time.
pub fn sample_process_metrics() -> ProcessMetrics {
    let (cpu_user_ms, cpu_sys_ms) = current_cpu_ms();
    ProcessMetrics {
        rss_mb: current_rss_mb(),
        cpu_user_ms,
        cpu_sys_ms,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn reads_nonzero_rss_on_linux() {
        let m = sample_process_metrics();
        assert!(m.rss_mb > 0.1 && m.rss_mb < 1024.0);
    }
}
