//! Zero-overhead on-demand Linux process resource profiler reading `/proc/self/statm`
//! and `/proc/self/stat`. Never runs background polling threads.

use serde::Serialize;

/// Lightweight process resource snapshot (read on-demand only).
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct ProcessMetrics {
    pub rss_mb: f32,
    pub cpu_user_ms: u64,
    pub cpu_sys_ms: u64,
}

/// Read current process resident set size (MiB) from Linux `/proc/self/statm`.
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

/// Read cumulative process user + system CPU time (ms) from `/proc/self/stat`.
pub fn current_cpu_ms() -> (u64, u64) {
    let Ok(stat) = std::fs::read_to_string("/proc/self/stat") else {
        return (0, 0);
    };
    // Fields after the closing `)` of comm: index 0 is state (field 3), utime is index 11 (field 14), stime is index 12 (field 15).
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

/// Capture an on-demand snapshot of process RSS and cumulative CPU time.
pub fn sample_process_metrics() -> ProcessMetrics {
    let (cpu_user_ms, cpu_sys_ms) = current_cpu_ms();
    ProcessMetrics {
        rss_mb: current_rss_mb(),
        cpu_user_ms,
        cpu_sys_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_nonzero_rss_on_linux() {
        let m = sample_process_metrics();
        assert!(m.rss_mb > 0.1 && m.rss_mb < 1024.0);
    }
}
