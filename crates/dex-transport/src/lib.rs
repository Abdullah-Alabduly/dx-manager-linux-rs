//! Native Linux USB (`nusb`) and ADB smart-socket transport, wireless ADB pairing,
//! auto-reconnect supervision, faithful 1-to-1 Native DeX (`DXND1` v7) controller with embedded
//! `dxm-native-dex.jar`, and embedded `scrcpy-server` 3.3.4 launcher.

pub mod adb;
pub mod display;
pub mod reconnect;
pub mod scrcpy_launcher;
pub mod usb;

pub use adb::{AdbClient, AdbDevice, AdbDeviceState, AdbTransportKind};
pub use display::{
    parse_dumpsys_displays, sha256_hex, DisplayInfo, NativeDexClient, NativeDexLaunchOptions,
    VirtualDisplayLease, VirtualDisplayManager, EMBEDDED_NATIVE_DEX_JAR,
};
pub use reconnect::{DeviceSelectionPolicy, ReconnectEvent, ReconnectSupervisor};
pub use scrcpy_launcher::{
    launch_scrcpy_session, ScrcpyLaunchOptions, ScrcpyStreams, EMBEDDED_SCRCPY_SERVER,
    EMBEDDED_SCRCPY_VERSION,
};
pub use usb::{discover_usb_android_devices, UsbAndroidDevice, UsbEvent};
