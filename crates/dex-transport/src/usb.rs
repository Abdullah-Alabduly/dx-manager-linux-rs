//! Pure-Rust Linux USB device discovery via `nusb` (direct `usbfs`/`sysfs`, zero `libusb` C dependency).

use dex_core::{DexError, Result};
use serde::Serialize;
use std::collections::HashMap;

/// USB interface class/subclass/protocol tuple identifying an Android ADB bulk interface.
pub const ADB_USB_CLASS: u8 = 0xFF;
pub const ADB_USB_SUBCLASS: u8 = 0x42;
pub const ADB_USB_PROTOCOL: u8 = 0x01;

/// Well-known Android OEM USB Vendor IDs.
pub const VID_SAMSUNG: u16 = 0x04E8;
pub const VID_GOOGLE: u16 = 0x18D1;
pub const VID_XIAOMI: u16 = 0x2717;
pub const VID_ONEPLUS: u16 = 0x2A70;
pub const VID_MOTOROLA: u16 = 0x22B8;
pub const VID_SONY: u16 = 0x0FCE;

/// Discovered USB Android device exposing an ADB interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UsbAndroidDevice {
    pub vendor_id: u16,
    pub product_id: u16,
    pub bus_number: u8,
    pub device_address: u8,
    pub serial: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub is_samsung: bool,
    pub has_adb_interface: bool,
}

impl UsbAndroidDevice {
    pub fn vendor_label(&self) -> &'static str {
        match self.vendor_id {
            VID_SAMSUNG => "Samsung",
            VID_GOOGLE => "Google",
            VID_XIAOMI => "Xiaomi",
            VID_ONEPLUS => "OnePlus",
            VID_MOTOROLA => "Motorola",
            VID_SONY => "Sony",
            _ => "Android OEM",
        }
    }
}

/// USB hotplug diff event emitted on cable plug / replug.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsbEvent {
    Attached(UsbAndroidDevice),
    Detached(UsbAndroidDevice),
}

/// Enumerate all connected USB devices exposing an Android ADB interface (`FF/42/01`)
/// or known Samsung/Android vendor IDs via native Linux `nusb`.
pub fn discover_usb_android_devices() -> Result<Vec<UsbAndroidDevice>> {
    let iter = match nusb::list_devices() {
        Ok(it) => it,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(DexError::Transport(format!(
                "nusb device enumeration failed: {e}"
            )));
        }
    };

    let mut found = Vec::new();
    for info in iter {
        let has_adb = info.interfaces().any(|iface| {
            iface.class() == ADB_USB_CLASS
                && iface.subclass() == ADB_USB_SUBCLASS
                && iface.protocol() == ADB_USB_PROTOCOL
        });
        let vid = info.vendor_id();
        let is_known_android = matches!(
            vid,
            VID_SAMSUNG | VID_GOOGLE | VID_XIAOMI | VID_ONEPLUS | VID_MOTOROLA | VID_SONY
        );

        if has_adb || is_known_android {
            found.push(UsbAndroidDevice {
                vendor_id: vid,
                product_id: info.product_id(),
                bus_number: info.bus_number(),
                device_address: info.device_address(),
                serial: info.serial_number().map(ToOwned::to_owned),
                manufacturer: info.manufacturer_string().map(ToOwned::to_owned),
                product: info.product_string().map(ToOwned::to_owned),
                is_samsung: vid == VID_SAMSUNG,
                has_adb_interface: has_adb,
            });
        }
    }
    Ok(found)
}

/// Stateful USB topology diff tracker used by `ReconnectSupervisor` to detect cable replugs.
#[derive(Default)]
pub struct UsbTopologyTracker {
    known: HashMap<(u8, u8), UsbAndroidDevice>,
}

impl UsbTopologyTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn poll_changes(&mut self) -> Result<Vec<UsbEvent>> {
        let current_list = discover_usb_android_devices()?;
        let mut current = HashMap::with_capacity(current_list.len());
        for dev in current_list {
            current.insert((dev.bus_number, dev.device_address), dev);
        }

        let mut events = Vec::new();
        for (key, old_dev) in &self.known {
            if !current.contains_key(key) {
                events.push(UsbEvent::Detached(old_dev.clone()));
            }
        }
        for (key, new_dev) in &current {
            if !self.known.contains_key(key) {
                events.push(UsbEvent::Attached(new_dev.clone()));
            }
        }
        self.known = current;
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_enumeration_does_not_panic_in_headless_vm() {
        // In container/VM environments without USB host controllers, enumeration may return empty or Ok.
        let res = discover_usb_android_devices();
        assert!(res.is_ok());
    }
}
