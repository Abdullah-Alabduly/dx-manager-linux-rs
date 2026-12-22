//! Protocol-compatible Rust implementation of DX-Manager's Native DeX control wire protocol (`DXND1` v7).
//!
//! Matches upstream `NativeDexProtocol.cs` and `NativeControlServer.java` so `dx-manager-linux-rs`
//! can interoperate directly with Samsung devices running `dxm-native-dex.jar` on loopback port 37125.

use crate::error::{DexError, Result};
use base64::Engine;

pub const NATIVE_DEX_PORT: u16 = 37125;
pub const PROTOCOL_VERSION: u32 = 7;
pub const DISCONNECT_GRACE_SECS: u64 = 30;
const FRAME_PREFIX: &str = "DXND1";
const MAX_LINE_LEN: usize = 8192;

/// Validated 32-character lowercase hexadecimal session token.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SessionToken(String);

impl SessionToken {
    /// Generate a cryptographically random 128-bit session token (32 lowercase hex characters).
    pub fn generate() -> Result<Self> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes)
            .map_err(|e| DexError::Protocol(format!("CSPRNG failed: {e}")))?;
        let mut hex = String::with_capacity(32);
        const LUT: &[u8; 16] = b"0123456789abcdef";
        for b in bytes {
            hex.push(LUT[(b >> 4) as usize] as char);
            hex.push(LUT[(b & 0x0f) as usize] as char);
        }
        Ok(Self(hex))
    }

    pub fn parse(token: impl Into<String>) -> Result<Self> {
        let s = token.into();
        if s.len() != 32
            || !s
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(DexError::Protocol(
                "invalid native DeX session token (expected 32 lowercase hex chars)".into(),
            ));
        }
        Ok(Self(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Derive deterministic locally-administered peer MAC address (`02:xx:xx:xx:xx:xx`)
    /// matching upstream `NativeDexProtocol.PeerAddress`.
    pub fn peer_address(&self) -> String {
        let s = self.0.as_str();
        format!(
            "02:{}:{}:{}:{}:{}",
            &s[0..2],
            &s[2..4],
            &s[4..6],
            &s[6..8],
            &s[8..10]
        )
    }
}

/// Geometry and helper identity reported by `DXND1|<token>|READY|...`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeDexReady {
    pub display_id: u32,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub helper_pid: u32,
    pub guard_pid: u32,
}

/// Presence reported by helper status query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativePresence {
    Present,
    Absent,
    Stale,
}

/// Host -> Android `NativeControlServer` commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeDexCommand {
    Attach,
    Ping,
    Viewer {
        active: bool,
        power_requested: bool,
    },
    Status,
    Configure {
        delay_secs: u32,
        companion: bool,
        restore_power: bool,
        original_power: String,
        policy_enabled: bool,
        browser_cleanup: bool,
    },
    Policy {
        delay_secs: u32,
    },
    Stop,
}

impl NativeDexCommand {
    pub fn encode_line(&self, token: &SessionToken) -> String {
        let tok = token.as_str();
        match self {
            Self::Attach => format!("ATTACH {tok}\n"),
            Self::Ping => format!("PING {tok}\n"),
            Self::Viewer {
                active,
                power_requested,
            } => format!(
                "VIEWER {tok} {} {}\n",
                u8::from(*active),
                u8::from(*power_requested)
            ),
            Self::Status => format!("STATUS {tok}\n"),
            Self::Configure {
                delay_secs,
                companion,
                restore_power,
                original_power,
                policy_enabled,
                browser_cleanup,
            } => format!(
                "CONFIGURE {tok} {delay_secs} {} {} {} {} {}\n",
                if *companion { "companion" } else { "basic" },
                u8::from(*restore_power),
                original_power,
                u8::from(*policy_enabled),
                u8::from(*browser_cleanup),
            ),
            Self::Policy { delay_secs } => format!("POLICY {tok} {delay_secs}\n"),
            Self::Stop => format!("STOP {tok}\n"),
        }
    }
}

/// Parsed Android -> Host `DXND1` wire events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeDexEvent {
    Ready(NativeDexReady),
    Error(String),
    PolicyLog(String),
    ViewerAck { revision: Option<u64> },
    Configured { delay_secs: u32 },
    Policy { delay_secs: u32 },
    Stopped { clean: bool },
    Recovered,
    Launched,
    Presence(NativePresence),
    Unknown { kind: String, fields: Vec<String> },
}

/// Parse a single `DXND1|<token>|<kind>|<fields...>` response line.
pub fn parse_line(expected_token: &SessionToken, line: &str) -> Result<Option<NativeDexEvent>> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() || trimmed.len() > MAX_LINE_LEN {
        return Ok(None);
    }
    let fields: Vec<&str> = trimmed.split('|').collect();
    if fields.len() < 4 || fields[0] != FRAME_PREFIX || fields[1] != expected_token.as_str() {
        return Ok(None);
    }
    let kind = fields[2];
    let data = &fields[3..];

    let event = match kind {
        "READY" => {
            if data.len() != 6 {
                return Err(DexError::Protocol("invalid native READY frame".into()));
            }
            let vals: Vec<u32> = data
                .iter()
                .map(|s| {
                    s.parse::<u32>()
                        .map_err(|_| DexError::Protocol("non-numeric READY field".into()))
                })
                .collect::<Result<_>>()?;
            if vals.contains(&0)
                || vals[1] > 16384
                || vals[2] > 16384
                || vals[3] > 2400
                || vals[4] == vals[5]
            {
                return Err(DexError::Protocol(
                    "native READY display/process bounds invalid".into(),
                ));
            }
            NativeDexEvent::Ready(NativeDexReady {
                display_id: vals[0],
                width: vals[1],
                height: vals[2],
                dpi: vals[3],
                helper_pid: vals[4],
                guard_pid: vals[5],
            })
        }
        "ERROR" => {
            let msg = decode_b64_utf8(data.first().copied().unwrap_or_default());
            NativeDexEvent::Error(msg)
        }
        "POLICY_LOG" => {
            let msg = decode_b64_utf8(data.first().copied().unwrap_or_default());
            NativeDexEvent::PolicyLog(msg)
        }
        "VIEWER" => {
            let rev = data.first().and_then(|s| s.parse::<u64>().ok());
            NativeDexEvent::ViewerAck { revision: rev }
        }
        "CONFIGURED" => {
            let delay_secs = data
                .first()
                .and_then(|s| s.parse::<u32>().ok())
                .ok_or_else(|| DexError::Protocol("invalid CONFIGURED frame".into()))?;
            NativeDexEvent::Configured { delay_secs }
        }
        "POLICY" => {
            let delay_secs = data
                .first()
                .and_then(|s| s.parse::<u32>().ok())
                .ok_or_else(|| DexError::Protocol("invalid POLICY frame".into()))?;
            NativeDexEvent::Policy { delay_secs }
        }
        "STOPPED" => NativeDexEvent::Stopped {
            clean: data.first().copied() == Some("1"),
        },
        "RECOVERED" => {
            if data.first().copied() == Some("1") {
                NativeDexEvent::Recovered
            } else {
                NativeDexEvent::Unknown {
                    kind: kind.to_string(),
                    fields: data.iter().map(|s| (*s).to_string()).collect(),
                }
            }
        }
        "LAUNCHED" if data.first().copied() == Some("1") => NativeDexEvent::Launched,
        "PRESENCE" => match data.first().copied() {
            Some("PRESENT") => NativeDexEvent::Presence(NativePresence::Present),
            Some("ABSENT") => NativeDexEvent::Presence(NativePresence::Absent),
            Some("STALE") => NativeDexEvent::Presence(NativePresence::Stale),
            _ => NativeDexEvent::Unknown {
                kind: kind.to_string(),
                fields: data.iter().map(|s| (*s).to_string()).collect(),
            },
        },
        _ => NativeDexEvent::Unknown {
            kind: kind.to_string(),
            fields: data.iter().map(|s| (*s).to_string()).collect(),
        },
    };
    Ok(Some(event))
}

fn decode_b64_utf8(raw: &str) -> String {
    match base64::engine::general_purpose::STANDARD.decode(raw) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => format!("invalid base64 payload: {raw}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_generation_and_peer_mac() {
        let token = SessionToken::parse("0123456789abcdef0123456789abcdef").unwrap();
        assert_eq!(token.peer_address(), "02:01:23:45:67:89");
        let random = SessionToken::generate().unwrap();
        assert_eq!(random.as_str().len(), 32);
    }

    #[test]
    fn ready_frame_parsing() {
        let token = SessionToken::parse("abcdef0123456789abcdef0123456789").unwrap();
        let line = format!("DXND1|{}|READY|2|1920|1080|240|1122|1123", token.as_str());
        let ev = parse_line(&token, &line).unwrap().unwrap();
        assert_eq!(
            ev,
            NativeDexEvent::Ready(NativeDexReady {
                display_id: 2,
                width: 1920,
                height: 1080,
                dpi: 240,
                helper_pid: 1122,
                guard_pid: 1123,
            })
        );
    }

    #[test]
    fn error_frame_base64() {
        let token = SessionToken::parse("abcdef0123456789abcdef0123456789").unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode("DeX busy");
        let line = format!("DXND1|{}|ERROR|{encoded}", token.as_str());
        assert_eq!(
            parse_line(&token, &line).unwrap().unwrap(),
            NativeDexEvent::Error("DeX busy".into())
        );
    }
}
