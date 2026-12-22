//! Native Linux USB (`nusb`) and ADB smart-socket transport, wireless ADB pairing,
//! auto-reconnect supervision, Native DeX (`DXND1` v7) control client, and Android
//! virtual display / scrcpy-server session launching.

pub mod adb;
pub mod display;
pub mod reconnect;
pub mod scrcpy_launcher;
pub mod usb;

pub use adb::{AdbClient, AdbDevice, AdbDeviceState, AdbTransportKind};
pub use display::{
    parse_dumpsys_displays, DisplayInfo, NativeDexClient, VirtualDisplayLease,
    VirtualDisplayManager,
};
pub use reconnect::{DeviceSelectionPolicy, ReconnectEvent, ReconnectSupervisor};
pub use scrcpy_launcher::{launch_scrcpy_session, ScrcpyLaunchOptions, ScrcpyStreams};
pub use usb::{discover_usb_android_devices, UsbAndroidDevice, UsbEvent};
