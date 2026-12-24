//! Event-driven ADB smart-socket transport (`host:track-devices`), bundled `scrcpy`/`adb`
//! resolver, Samsung Native DeX (`DXND1` v7) controller, and non-blocking async session actor.

pub mod adb;
pub mod bundled;
pub mod display;
pub mod scrcpy_supervisor;

pub use adb::{
    classify_serial, detect_adb_binary, parse_devices_long, parse_track_devices_payload, AdbClient,
    AdbDevice, AdbDeviceState, AdbTransportKind, DEFAULT_ADB_ADDR,
};
pub use bundled::{
    adb_exe_name, bundled_runtime_dirs_for_exe, resolve_adb, resolve_scrcpy,
    resolve_tool_with_dirs, scrcpy_exe_name, ResolvedTool, ToolSource,
};
pub use display::{
    parse_dumpsys_displays, sha256_hex, DisplayInfo, NativeDexClient, NativeDexLaunchOptions,
    VirtualDisplayLease, VirtualDisplayManager, EMBEDDED_NATIVE_DEX_JAR,
};
pub use scrcpy_supervisor::{
    detect_scrcpy_binary, format_tool_status, probe_scrcpy_version, LogLevel, ScrcpyToolInfo,
    SessionActorHandle, SessionCommand, SessionEventMsg, SessionSupervisor,
};
