//! Protocol-compatible Rust port of DX-Manager's Native DeX wire protocol (`DXND1` v7),
//! helper release identity (`NativeDexHelperRelease.cs`), wake-readiness parser
//! (`NativeStartReadiness.cs`), and exact `NativeDexServer` command builders.

use crate::error::{DexError, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};

pub const NATIVE_DEX_PORT: u16 = 37125;
pub const PROTOCOL_VERSION: u32 = 7;
pub const DISCONNECT_GRACE_SECS: u64 = 30;
pub const HEARTBEAT_INTERVAL_MS: u64 = 500;
pub const NATIVE_DEX_HELPER_VERSION: &str = "13";
pub const NATIVE_DEX_HELPER_SHA256: &str =
    "fa143f8726ba08338ac907b868fdd31b742308bffa0e7106f81ecee83484d6ea";
const FRAME_PREFIX: &str = "DXND1";
const MAX_LINE_LEN: usize = 8192;

/// Validated 32-character lowercase hexadecimal session token.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
    /// matching upstream `NativeDexProtocol.PeerAddress` & `NativeIdentity.address`.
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

    /// Derive deterministic display name (`DXM-Native-<tok12>`) matching `NativeIdentity.name`.
    pub fn display_name(&self) -> String {
        format!("DXM-Native-{}", &self.0[0..12])
    }
}

/// Build the exact remote JAR path enforced by `NativeDexServer.java:166`:
/// `/data/local/tmp/dxm-github-native-<first16lowercaseHexOfSha256>.jar`.
pub fn native_helper_remote_path(sha256_hex: &str) -> Result<String> {
    let lower = sha256_hex.trim().to_ascii_lowercase();
    if lower.len() != 64 || !lower.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(DexError::Protocol(
            "invalid native DeX helper SHA-256 digest".into(),
        ));
    }
    Ok(format!(
        "/data/local/tmp/dxm-github-native-{}.jar",
        &lower[..16]
    ))
}

/// Validate that a remote JAR path matches `NativeDexSessionService.Command` & `NativeDexServer.launch`.
pub fn validate_remote_helper_path(path: &str) -> Result<()> {
    let prefix = "/data/local/tmp/dxm-github-native-";
    let suffix = ".jar";
    let Some(rest) = path
        .strip_prefix(prefix)
        .and_then(|s| s.strip_suffix(suffix))
    else {
        return Err(DexError::Protocol(format!(
            "remote helper path violates NativeDexServer regex: {path}"
        )));
    };
    if rest.len() != 16
        || !rest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(DexError::Protocol(format!(
            "remote helper hash suffix invalid: {path}"
        )));
    }
    Ok(())
}

/// Normalize `settings get global stay_on_while_plugged_in` matching `NativeDexSessionService.PowerRecoveryValue`.
pub fn power_recovery_value(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" || trimmed == "<missing>" || trimmed == "missing" {
        return Ok("missing".to_string());
    }
    let parsed: u32 = trimmed.parse().map_err(|_| {
        DexError::Protocol(format!(
            "invalid stay_on_while_plugged_in recovery value: `{trimmed}`"
        ))
    })?;
    Ok(parsed.to_string())
}

/// Build an exact `NativeDexServer` shell invocation (`status` / `recover` / `launch` prefix).
pub fn build_helper_command(remote_jar: &str, mode: &str, token: &SessionToken) -> Result<String> {
    validate_remote_helper_path(remote_jar)?;
    if !matches!(mode, "launch" | "recover" | "status") {
        return Err(DexError::Protocol(format!(
            "unsupported NativeDexServer mode: {mode}"
        )));
    }
    Ok(format!(
        "CLASSPATH={remote_jar} app_process / io.github.mazemei.dxmnativedex.NativeDexServer {mode} {}",
        token.as_str()
    ))
}

/// Build the exact 11-argument `launch` command matching `NativeDexSessionService.Start` lines 150-152.
#[allow(clippy::too_many_arguments)]
pub fn build_launch_command(
    remote_jar: &str,
    token: &SessionToken,
    width: u32,
    height: u32,
    dpi: u32,
    delay_secs: u32,
    restore_stay_awake: bool,
    power_original: &str,
    keep_bluetooth_audio: bool,
) -> Result<String> {
    let base = build_helper_command(remote_jar, "launch", token)?;
    let power = power_recovery_value(power_original)?;
    Ok(format!(
        "{base} {width} {height} {dpi} {delay_secs} basic {} {power} 0 {}",
        u8::from(restore_stay_awake),
        u8::from(keep_bluetooth_audio),
    ))
}

/// Phone wakefulness parsed from `adb shell dumpsys power` (1-to-1 port of `NativeStartReadiness.cs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhoneWakeState {
    Awake,
    Sleeping,
    Unknown,
}

/// Parse `dumpsys power` output for `mWakefulness=` or `mInteractive=`.
pub fn parse_phone_wake_state(dumpsys_power: &str) -> PhoneWakeState {
    for line in dumpsys_power.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("mWakefulness=") {
            let v = val.trim();
            if v.eq_ignore_ascii_case("Awake") || v.eq_ignore_ascii_case("Dreaming") {
                return PhoneWakeState::Awake;
            }
            if v.eq_ignore_ascii_case("Asleep") || v.eq_ignore_ascii_case("Dozing") {
                return PhoneWakeState::Sleeping;
            }
            return PhoneWakeState::Unknown;
        }
    }
    for line in dumpsys_power.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("mInteractive=") {
            let v = val.trim();
            if v.eq_ignore_ascii_case("true") {
                return PhoneWakeState::Awake;
            }
            if v.eq_ignore_ascii_case("false") {
                return PhoneWakeState::Sleeping;
            }
        }
    }
    PhoneWakeState::Unknown
}

/// Persisted session journal enabling seamless 30-second reattachment on USB replug
/// (matching `NativeDexSessionService.WriteJournal` / `ReadJournal`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NativeDexJournal {
    pub serial: String,
    pub token: SessionToken,
    pub peer_address: String,
    pub remote_jar: String,
    pub protocol_version: u32,
    pub display_id: u32,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub restore_stay_awake: bool,
    pub original_stay_awake: String,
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
    fn token_generation_and_peer_mac_match_dotnet() {
        let token = SessionToken::parse("0123456789abcdef0123456789abcdef").unwrap();
        assert_eq!(token.peer_address(), "02:01:23:45:67:89");
        assert_eq!(token.display_name(), "DXM-Native-0123456789ab");
        let random = SessionToken::generate().unwrap();
        assert_eq!(random.as_str().len(), 32);
    }

    #[test]
    fn remote_helper_path_matches_native_dex_server_regex() {
        let path = native_helper_remote_path(NATIVE_DEX_HELPER_SHA256).unwrap();
        assert_eq!(
            path,
            "/data/local/tmp/dxm-github-native-fa143f8726ba0833.jar"
        );
        validate_remote_helper_path(&path).unwrap();
        assert!(validate_remote_helper_path("/data/local/tmp/dxm-native-dex.jar").is_err());
    }

    #[test]
    fn launch_command_matches_dotnet_exact_argument_order() {
        let token = SessionToken::parse("0123456789abcdef0123456789abcdef").unwrap();
        let jar = native_helper_remote_path(NATIVE_DEX_HELPER_SHA256).unwrap();
        let cmd =
            build_launch_command(&jar, &token, 1920, 1080, 240, 30, true, "null", true).unwrap();
        assert_eq!(
            cmd,
            "CLASSPATH=/data/local/tmp/dxm-github-native-fa143f8726ba0833.jar app_process / io.github.mazemei.dxmnativedex.NativeDexServer launch 0123456789abcdef0123456789abcdef 1920 1080 240 30 basic 1 missing 0 1"
        );
    }

    #[test]
    fn configure_and_viewer_commands_match_wire_v7() {
        let token = SessionToken::parse("abcdef0123456789abcdef0123456789").unwrap();
        let cfg = NativeDexCommand::Configure {
            delay_secs: 30,
            companion: false,
            restore_power: true,
            original_power: "missing".into(),
            policy_enabled: false,
            browser_cleanup: false,
        };
        assert_eq!(
            cfg.encode_line(&token),
            "CONFIGURE abcdef0123456789abcdef0123456789 30 basic 1 missing 0 0\n"
        );
        assert_eq!(
            NativeDexCommand::Viewer {
                active: true,
                power_requested: false
            }
            .encode_line(&token),
            "VIEWER abcdef0123456789abcdef0123456789 1 0\n"
        );
        assert_eq!(
            NativeDexCommand::Ping.encode_line(&token),
            "PING abcdef0123456789abcdef0123456789\n"
        );
    }

    #[test]
    fn parses_dumpsys_power_wakefulness_and_interactive() {
        assert_eq!(
            parse_phone_wake_state("  mWakefulness=Awake\n  mInteractive=true\n"),
            PhoneWakeState::Awake
        );
        assert_eq!(
            parse_phone_wake_state("  mWakefulness=Asleep\n"),
            PhoneWakeState::Sleeping
        );
        assert_eq!(
            parse_phone_wake_state("  mInteractive=true\n"),
            PhoneWakeState::Awake
        );
    }

    #[test]
    fn ready_frame_parsing_rejects_display_zero() {
        let token = SessionToken::parse("abcdef0123456789abcdef0123456789").unwrap();
        let bad = format!("DXND1|{}|READY|0|1920|1080|240|1122|1123", token.as_str());
        assert!(parse_line(&token, &bad).is_err());

        let good = format!("DXND1|{}|READY|2|1920|1080|240|1122|1123", token.as_str());
        let ev = parse_line(&token, &good).unwrap().unwrap();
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
}
