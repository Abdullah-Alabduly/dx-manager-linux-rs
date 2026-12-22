//! Core Native DeX `DXND1` v7 protocol, offline-first TOML config & presets,
//! version-adaptive system `scrcpy` CLI builder, session FSM, and lightweight Linux metrics.

pub mod config;
pub mod error;
pub mod metrics;
pub mod protocol;
pub mod scrcpy;
pub mod state;

pub use config::{
    AppConfig, AudioCodec, ConnectionConfig, DisplayConfig, KeyboardMode, MouseMode, PathsConfig,
    ResolutionPreset, SessionPreset, SessionSettings, ShortcutMod, VideoCodec, RESOLUTION_PRESETS,
};
pub use error::{DexError, Result};
pub use metrics::{current_cpu_ms, current_rss_mb, sample_process_metrics, ProcessMetrics};
pub use scrcpy::{
    build_scrcpy_invocation, parse_and_validate_extra_args, ScrcpyDisplayTarget, ScrcpyInvocation,
    ScrcpyVersion,
};
pub use state::{DisplayMode, FrameRatePolicy, SessionEvent, SessionMachine, SessionState};
