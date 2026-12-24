//! Core Native DeX `DXND1` v7 protocol, offline-first TOML config & presets,
//! host monitor detector, Authentic DeX `scrcpy` CLI builder, async session state machine,
//! and cross-platform resource profiler.

pub mod config;
pub mod error;
pub mod metrics;
pub mod monitor;
pub mod protocol;
pub mod scrcpy;
pub mod state;

pub use config::{
    AppConfig, AudioCodec, ConnectionConfig, DisplayConfig, KeyboardMode, MouseMode, PathsConfig,
    ResolutionPreset, SessionPreset, SessionSettings, ShortcutMod, VideoCodec, RESOLUTION_PRESETS,
};
pub use error::{DexError, Result};
pub use metrics::{current_cpu_ms, current_rss_mb, sample_process_metrics, ProcessMetrics};
pub use monitor::{parse_wxh, recommended_dex_dpi, HostMonitorInfo};
pub use scrcpy::{
    build_scrcpy_invocation, parse_and_validate_extra_args, ScrcpyDisplayTarget, ScrcpyInvocation,
    ScrcpyVersion,
};
pub use state::{
    ControllerState, DisplayMode, FrameRatePolicy, SessionEvent, SessionMachine, SessionState,
};
