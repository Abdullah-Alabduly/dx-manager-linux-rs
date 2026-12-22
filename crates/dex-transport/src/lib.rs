//! Event-driven ADB smart-socket transport (`host:track-devices`), Samsung Native DeX
//! (`DXND1` v7) controller, and managed system `scrcpy` process supervisor.

pub mod adb;
pub mod display;
pub mod scrcpy_supervisor;

pub use adb::{
    classify_serial, detect_adb_binary, parse_devices_long, parse_track_devices_payload, AdbClient,
    AdbDevice, AdbDeviceState, AdbTransportKind, DEFAULT_ADB_ADDR,
};
pub use display::{
    parse_dumpsys_displays, sha256_hex, DisplayInfo, NativeDexClient, NativeDexLaunchOptions,
    VirtualDisplayLease, VirtualDisplayManager, EMBEDDED_NATIVE_DEX_JAR,
};
pub use scrcpy_supervisor::{
    detect_scrcpy_binary, format_tool_status, probe_scrcpy_version, LogLevel, ScrcpyToolInfo,
    SessionEventMsg, SessionSupervisor,
};
