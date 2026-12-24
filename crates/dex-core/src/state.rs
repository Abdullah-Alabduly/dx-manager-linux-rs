//! Deterministic session lifecycle state machine and upstream-compatible frame-rate / display policies.

use crate::error::{DexError, Result};
use crate::protocol::native_dex::DISCONNECT_GRACE_SECS;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Android desktop display launch mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum DisplayMode {
    /// Samsung Native DeX via `DXND1` v7 helper (true secondary DeX desktop display).
    #[default]
    NativeDex,
    /// Android Desktop Mode / Virtual Display (`scrcpy --new-display=WxH/DPI`).
    VirtualDisplay,
    /// Dedicated Single-App virtual display window (`scrcpy --new-display=... --start-app=...`).
    SingleApp,
    /// Mirror physical device display 0.
    Mirror,
}

impl DisplayMode {
    pub const ALL: [Self; 4] = [
        Self::NativeDex,
        Self::VirtualDisplay,
        Self::SingleApp,
        Self::Mirror,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::NativeDex => "Samsung Native DeX (True Desktop)",
            Self::VirtualDisplay => "Android Desktop / Virtual Display (--new-display)",
            Self::SingleApp => "Single App Window (--new-display + --start-app)",
            Self::Mirror => "Mirror Phone Screen (Display 0)",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::NativeDex => "Samsung DeX",
            Self::VirtualDisplay => "Android Desktop",
            Self::SingleApp => "Single App",
            Self::Mirror => "Mirror",
        }
    }
}

impl std::fmt::Display for DisplayMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// Strictly non-blocking UI/Actor session controller state machine:
/// `Disconnected` -> `Connecting` -> `Connected` -> `Switching` -> `Disconnecting`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ControllerState {
    #[default]
    Disconnected,
    Connecting {
        serial: String,
        mode: DisplayMode,
    },
    Connected {
        serial: String,
        mode: DisplayMode,
        display_id: Option<u32>,
        summary: String,
    },
    Switching {
        serial: String,
        from_mode: DisplayMode,
        to_mode: DisplayMode,
    },
    Disconnecting {
        serial: String,
    },
}

impl ControllerState {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Connecting { .. } | Self::Switching { .. } | Self::Disconnecting { .. }
        )
    }

    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected { .. })
    }

    pub fn active_serial(&self) -> Option<&str> {
        match self {
            Self::Disconnected => None,
            Self::Connecting { serial, .. }
            | Self::Connected { serial, .. }
            | Self::Switching { serial, .. }
            | Self::Disconnecting { serial } => Some(serial.as_str()),
        }
    }

    pub fn active_mode(&self) -> Option<DisplayMode> {
        match self {
            Self::Disconnected | Self::Disconnecting { .. } => None,
            Self::Connecting { mode, .. } | Self::Connected { mode, .. } => Some(*mode),
            Self::Switching { to_mode, .. } => Some(*to_mode),
        }
    }

    pub fn status_text(&self) -> String {
        match self {
            Self::Disconnected => "Idle (Offline-ready)".to_string(),
            Self::Connecting { serial, mode } => {
                format!("Connecting to {serial} ({})...", mode.short_label())
            }
            Self::Connected { summary, .. } => summary.clone(),
            Self::Switching {
                from_mode, to_mode, ..
            } => format!(
                "Switching mode: {} -> {}...",
                from_mode.short_label(),
                to_mode.short_label()
            ),
            Self::Disconnecting { serial } => format!("Disconnecting {serial}..."),
        }
    }
}

/// Frame-rate policy preserving upstream DX-Manager 120 FPS safety rules:
/// 120 FPS requires phone screen-on and simulated virtual display, and restores the prior
/// screen-off setting when returning to 30 or 60 FPS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameRatePolicy {
    pub target_fps: u32,
    pub turn_screen_off: bool,
    pub prior_turn_screen_off: Option<bool>,
}

impl Default for FrameRatePolicy {
    fn default() -> Self {
        Self {
            target_fps: 60,
            turn_screen_off: true,
            prior_turn_screen_off: None,
        }
    }
}

impl FrameRatePolicy {
    pub fn apply_fps(&mut self, fps: u32) {
        let clamped = match fps {
            0..=45 => 30,
            46..=90 => 60,
            _ => 120,
        };
        if clamped >= 120 {
            if self.prior_turn_screen_off.is_none() {
                self.prior_turn_screen_off = Some(self.turn_screen_off);
            }
            self.turn_screen_off = false;
        } else if let Some(prev) = self.prior_turn_screen_off.take() {
            self.turn_screen_off = prev;
        }
        self.target_fps = clamped;
    }

    pub const fn requires_screen_on(&self) -> bool {
        self.target_fps >= 120
    }
}

/// High-level session lifecycle state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionState {
    Disconnected,
    Discovering,
    Connecting {
        serial: String,
    },
    LaunchingDisplay {
        serial: String,
        mode: DisplayMode,
    },
    Streaming {
        serial: String,
        display_id: u32,
        mode: DisplayMode,
        width: u32,
        height: u32,
        dpi: u32,
    },
    /// Transport lost while a Native DeX display is still alive on the phone (30s grace).
    ReconnectingGrace {
        serial: String,
        display_id: u32,
        mode: DisplayMode,
        started_at: Instant,
        grace: Duration,
    },
    Stopping {
        serial: String,
    },
    Failed {
        reason: String,
    },
}

impl SessionState {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::Discovering => "discovering",
            Self::Connecting { .. } => "connecting",
            Self::LaunchingDisplay { .. } => "launching-display",
            Self::Streaming { .. } => "streaming",
            Self::ReconnectingGrace { .. } => "reconnecting-grace",
            Self::Stopping { .. } => "stopping",
            Self::Failed { .. } => "failed",
        }
    }
}

/// Events driving the session finite state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    StartDiscovery,
    DeviceSelected {
        serial: String,
    },
    TransportConnected {
        mode: DisplayMode,
    },
    DisplayReady {
        display_id: u32,
        width: u32,
        height: u32,
        dpi: u32,
    },
    DisplayResized {
        width: u32,
        height: u32,
        dpi: u32,
    },
    TransportLost,
    Reattached {
        display_id: u32,
        width: u32,
        height: u32,
        dpi: u32,
    },
    GraceExpired,
    StopRequested,
    Stopped,
    FatalError(String),
}

/// Session finite state machine tracking transitions and active session invariants.
#[derive(Debug)]
pub struct SessionMachine {
    state: SessionState,
}

impl Default for SessionMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionMachine {
    pub fn new() -> Self {
        Self {
            state: SessionState::Disconnected,
        }
    }

    pub fn state(&self) -> &SessionState {
        &self.state
    }

    pub fn transition(&mut self, event: SessionEvent) -> Result<&SessionState> {
        let next = match (&self.state, event) {
            (
                SessionState::Disconnected | SessionState::Failed { .. },
                SessionEvent::StartDiscovery,
            ) => SessionState::Discovering,
            (
                SessionState::Disconnected
                | SessionState::Discovering
                | SessionState::Failed { .. },
                SessionEvent::DeviceSelected { serial },
            ) => SessionState::Connecting { serial },
            (SessionState::Connecting { serial }, SessionEvent::TransportConnected { mode }) => {
                SessionState::LaunchingDisplay {
                    serial: serial.clone(),
                    mode,
                }
            }
            (
                SessionState::LaunchingDisplay { serial, mode },
                SessionEvent::DisplayReady {
                    display_id,
                    width,
                    height,
                    dpi,
                },
            ) => SessionState::Streaming {
                serial: serial.clone(),
                display_id,
                mode: *mode,
                width,
                height,
                dpi,
            },
            (
                SessionState::Streaming {
                    serial,
                    display_id,
                    mode,
                    ..
                },
                SessionEvent::DisplayResized { width, height, dpi },
            ) => SessionState::Streaming {
                serial: serial.clone(),
                display_id: *display_id,
                mode: *mode,
                width,
                height,
                dpi,
            },
            (
                SessionState::Streaming {
                    serial,
                    display_id,
                    mode,
                    ..
                },
                SessionEvent::TransportLost,
            ) => SessionState::ReconnectingGrace {
                serial: serial.clone(),
                display_id: *display_id,
                mode: *mode,
                started_at: Instant::now(),
                grace: Duration::from_secs(DISCONNECT_GRACE_SECS),
            },
            (
                SessionState::ReconnectingGrace { serial, mode, .. },
                SessionEvent::Reattached {
                    display_id,
                    width,
                    height,
                    dpi,
                },
            ) => SessionState::Streaming {
                serial: serial.clone(),
                display_id,
                mode: *mode,
                width,
                height,
                dpi,
            },
            (SessionState::ReconnectingGrace { .. }, SessionEvent::GraceExpired) => {
                SessionState::Disconnected
            }
            (
                SessionState::Connecting { serial }
                | SessionState::LaunchingDisplay { serial, .. }
                | SessionState::Streaming { serial, .. }
                | SessionState::ReconnectingGrace { serial, .. },
                SessionEvent::StopRequested,
            ) => SessionState::Stopping {
                serial: serial.clone(),
            },
            (SessionState::Stopping { .. } | SessionState::Discovering, SessionEvent::Stopped) => {
                SessionState::Disconnected
            }
            (_, SessionEvent::FatalError(reason)) => SessionState::Failed { reason },
            (from, ev) => {
                return Err(DexError::InvalidTransition {
                    from: from.label().to_string(),
                    event: format!("{ev:?}"),
                });
            }
        };
        self.state = next;
        Ok(&self.state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_lifecycle_and_reconnect_grace() {
        let mut fsm = SessionMachine::new();
        fsm.transition(SessionEvent::StartDiscovery).unwrap();
        fsm.transition(SessionEvent::DeviceSelected {
            serial: "R5CT0001".into(),
        })
        .unwrap();
        fsm.transition(SessionEvent::TransportConnected {
            mode: DisplayMode::NativeDex,
        })
        .unwrap();
        fsm.transition(SessionEvent::DisplayReady {
            display_id: 2,
            width: 1920,
            height: 1080,
            dpi: 240,
        })
        .unwrap();
        fsm.transition(SessionEvent::TransportLost).unwrap();
        assert_eq!(fsm.state().label(), "reconnecting-grace");
        fsm.transition(SessionEvent::Reattached {
            display_id: 2,
            width: 2560,
            height: 1440,
            dpi: 240,
        })
        .unwrap();
        assert_eq!(fsm.state().label(), "streaming");
        fsm.transition(SessionEvent::StopRequested).unwrap();
        fsm.transition(SessionEvent::Stopped).unwrap();
        assert_eq!(fsm.state().label(), "disconnected");
    }

    #[test]
    fn high_fps_restores_screen_off_preference() {
        let mut policy = FrameRatePolicy::default();
        assert!(policy.turn_screen_off);
        policy.apply_fps(120);
        assert!(!policy.turn_screen_off);
        assert!(policy.requires_screen_on());
        policy.apply_fps(60);
        assert!(policy.turn_screen_off);
        assert!(!policy.requires_screen_on());
    }
}
