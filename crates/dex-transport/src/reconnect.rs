//! Auto-reconnect supervisor handling USB cable replug, USB-first / Wi-Fi fallback selection,
//! and Native DeX 30-second retention grace periods.

use crate::adb::{AdbClient, AdbDevice, AdbTransportKind};
use crate::usb::{UsbEvent, UsbTopologyTracker};
use dex_core::protocol::native_dex::DISCONNECT_GRACE_SECS;
use dex_core::Result;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tracing::{info, warn};

/// Selection preference matching upstream DX-Manager (`PhysicalDeviceRegistry`):
/// prefer authorized USB transport, falling back to authorized wireless ADB.
#[derive(Debug, Clone, Default)]
pub struct DeviceSelectionPolicy {
    pub preferred_serial: Option<String>,
    pub wifi_fallback_endpoint: Option<String>,
    pub prefer_usb: bool,
}

impl DeviceSelectionPolicy {
    pub fn pick<'a>(&self, devices: &'a [AdbDevice]) -> Option<&'a AdbDevice> {
        if let Some(ref target) = self.preferred_serial {
            if let Some(exact) = devices
                .iter()
                .find(|d| d.serial == *target && d.is_authorized())
            {
                return Some(exact);
            }
        }
        if self.prefer_usb {
            if let Some(usb) = devices
                .iter()
                .find(|d| d.transport == AdbTransportKind::Usb && d.is_authorized())
            {
                return Some(usb);
            }
        }
        devices.iter().find(|d| d.is_authorized())
    }
}

/// High-level reconnection events sent to the session orchestrator.
#[derive(Debug, Clone)]
pub enum ReconnectEvent {
    DeviceReady(AdbDevice),
    DeviceLost {
        serial: String,
        grace_deadline: Instant,
    },
    UsbHotplug(UsbEvent),
    GraceExpired {
        serial: String,
    },
}

/// Monitors both ADB `host:track-devices` and native Linux USB topology (`nusb`)
/// so cable unplug/replug automatically resumes sessions within the 30s grace window.
pub struct ReconnectSupervisor {
    adb: AdbClient,
    policy: DeviceSelectionPolicy,
}

impl ReconnectSupervisor {
    pub fn new(adb: AdbClient, policy: DeviceSelectionPolicy) -> Self {
        Self { adb, policy }
    }

    pub async fn start(self) -> Result<mpsc::Receiver<ReconnectEvent>> {
        let mut adb_rx = self.adb.track_devices().await?;
        let (tx, rx) = mpsc::channel(32);

        tokio::spawn(async move {
            let mut usb_tracker = UsbTopologyTracker::new();
            let mut active_serial: Option<String> = None;
            let mut lost_since: Option<(String, Instant)> = None;
            let mut poll_interval = tokio::time::interval(Duration::from_millis(750));

            loop {
                tokio::select! {
                    maybe_devices = adb_rx.recv() => {
                        let Some(devices) = maybe_devices else {
                            warn!("ADB device tracker channel ended");
                            break;
                        };
                        if let Some(chosen) = self.policy.pick(&devices) {
                            let changed = active_serial.as_deref() != Some(chosen.serial.as_str());
                            if changed || lost_since.is_some() {
                                info!("Selected authorized device {} ({:?})", chosen.serial, chosen.transport);
                                active_serial = Some(chosen.serial.clone());
                                lost_since = None;
                                if tx.send(ReconnectEvent::DeviceReady(chosen.clone())).await.is_err() {
                                    break;
                                }
                            }
                        } else if let Some(prev) = active_serial.take() {
                            let deadline = Instant::now() + Duration::from_secs(DISCONNECT_GRACE_SECS);
                            lost_since = Some((prev.clone(), deadline));
                            warn!("Device {prev} disconnected; entering {DISCONNECT_GRACE_SECS}s reconnect grace");
                            if tx.send(ReconnectEvent::DeviceLost { serial: prev, grace_deadline: deadline }).await.is_err() {
                                break;
                            }
                            if let Some(ref endpoint) = self.policy.wifi_fallback_endpoint {
                                info!("Attempting Wi-Fi ADB fallback to {endpoint}");
                                let _ = self.adb.connect_wireless(endpoint).await;
                            }
                        }
                    }
                    _ = poll_interval.tick() => {
                        if let Ok(usb_events) = usb_tracker.poll_changes() {
                            for ev in usb_events {
                                if tx.send(ReconnectEvent::UsbHotplug(ev)).await.is_err() {
                                    return;
                                }
                            }
                        }
                        if let Some((ref serial, deadline)) = lost_since {
                            if Instant::now() >= deadline {
                                let expired_serial = serial.clone();
                                lost_since = None;
                                if tx.send(ReconnectEvent::GraceExpired { serial: expired_serial }).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        });
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adb::AdbDeviceState;

    #[test]
    fn policy_prefers_usb_over_wireless() {
        let devices = vec![
            AdbDevice {
                serial: "192.168.1.50:5555".into(),
                state: AdbDeviceState::Device,
                transport: AdbTransportKind::Wireless,
                product: None,
                model: Some("SM_S928B".into()),
                device: None,
                transport_id: None,
            },
            AdbDevice {
                serial: "R5CT999".into(),
                state: AdbDeviceState::Device,
                transport: AdbTransportKind::Usb,
                product: None,
                model: Some("SM_S928B".into()),
                device: None,
                transport_id: None,
            },
        ];
        let policy = DeviceSelectionPolicy {
            preferred_serial: None,
            wifi_fallback_endpoint: Some("192.168.1.50:5555".into()),
            prefer_usb: true,
        };
        assert_eq!(policy.pick(&devices).unwrap().serial, "R5CT999");
    }
}
