//! Pure-Rust event-driven async ADB smart-socket client (`127.0.0.1:5037`) implementing
//! persistent `host:track-devices` (zero polling), `host:devices-l`, `shell:`, `tcp:`,
//! wireless pairing/connect/tcpip, and native binary `sync:` file push.

use dex_core::{DexError, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tracing::{debug, info, warn};

pub const DEFAULT_ADB_ADDR: &str = "127.0.0.1:5037";
const SYNC_DATA_MAX: usize = 64 * 1024;

/// Transport link type for an ADB device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum AdbTransportKind {
    Usb,
    Wireless,
    Emulator,
}

impl AdbTransportKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Usb => "USB",
            Self::Wireless => "Wi-Fi",
            Self::Emulator => "Emulator",
        }
    }
}

/// Connection authorization state reported by ADB.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum AdbDeviceState {
    Device,
    Offline,
    Unauthorized,
    Recovery,
    Sideload,
    Unknown,
}

impl AdbDeviceState {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "device" => Self::Device,
            "offline" => Self::Offline,
            "unauthorized" => Self::Unauthorized,
            "recovery" => Self::Recovery,
            "sideload" => Self::Sideload,
            _ => Self::Unknown,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Device => "Ready",
            Self::Offline => "Offline",
            Self::Unauthorized => "Unauthorized (Accept USB prompt on phone)",
            Self::Recovery => "Recovery",
            Self::Sideload => "Sideload",
            Self::Unknown => "Unknown",
        }
    }
}

/// Parsed device entry from `host:devices-l`, enriched with Android version & manufacturer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdbDevice {
    pub serial: String,
    pub state: AdbDeviceState,
    pub transport: AdbTransportKind,
    pub product: Option<String>,
    pub model: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,
    pub android_version: Option<String>,
    pub manufacturer: Option<String>,
}

impl AdbDevice {
    pub fn is_authorized(&self) -> bool {
        self.state == AdbDeviceState::Device
    }

    pub fn display_name(&self) -> String {
        let model = self
            .model
            .as_deref()
            .map(|m| m.replace('_', " "))
            .or_else(|| self.product.clone());
        match (self.manufacturer.as_deref(), model) {
            (Some(mfg), Some(m))
                if !m
                    .to_ascii_lowercase()
                    .starts_with(&mfg.to_ascii_lowercase()) =>
            {
                format!("{mfg} {m}")
            }
            (_, Some(m)) => m,
            _ => self.serial.clone(),
        }
    }

    pub fn summary_subtitle(&self) -> String {
        let mut parts = vec![self.transport.label().to_string(), self.serial.clone()];
        if let Some(ver) = &self.android_version {
            if !ver.is_empty() {
                parts.push(format!("Android {ver}"));
            }
        }
        if !self.is_authorized() {
            parts.push(self.state.label().to_string());
        }
        parts.join(" • ")
    }
}

/// Auto-detect the `adb` executable via custom path, `PATH`, or common Linux SDK locations.
pub fn detect_adb_binary(custom_path: Option<&str>) -> Option<PathBuf> {
    if let Some(custom) = custom_path {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(found) = find_in_path("adb") {
        return Some(found);
    }
    for candidate in [
        "/usr/bin/adb",
        "/usr/local/bin/adb",
        "/opt/android-sdk/platform-tools/adb",
        "/snap/bin/adb",
    ] {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

pub(crate) fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Pure-Rust async ADB smart-socket client (`127.0.0.1:5037`).
#[derive(Debug, Clone)]
pub struct AdbClient {
    addr: SocketAddr,
    io_timeout: Duration,
    custom_adb_path: Option<String>,
}

impl Default for AdbClient {
    fn default() -> Self {
        Self::new(DEFAULT_ADB_ADDR.parse().expect("valid loopback addr"))
    }
}

impl AdbClient {
    pub fn new(addr: SocketAddr) -> Self {
        Self {
            addr,
            io_timeout: Duration::from_secs(10),
            custom_adb_path: None,
        }
    }

    pub fn with_custom_adb_path(mut self, path: Option<String>) -> Self {
        self.custom_adb_path = path.filter(|s| !s.trim().is_empty());
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.io_timeout = timeout;
        self
    }

    /// Ensure the local ADB daemon is listening on `self.addr`; if not, bootstrap it via `adb start-server`.
    pub async fn ensure_server_running(&self) -> Result<()> {
        if TcpStream::connect(self.addr).await.is_ok() {
            return Ok(());
        }
        let adb_bin = detect_adb_binary(self.custom_adb_path.as_deref())
            .unwrap_or_else(|| PathBuf::from("adb"));
        info!(
            "ADB daemon not running on {}; invoking `{} start-server`",
            self.addr,
            adb_bin.display()
        );
        let status = tokio::process::Command::new(&adb_bin)
            .arg("start-server")
            .status()
            .await
            .map_err(|e| {
                DexError::Transport(format!(
                    "failed to launch `{} start-server` (install `adb` via `sudo apt install adb`): {e}",
                    adb_bin.display()
                ))
            })?;
        if !status.success() {
            return Err(DexError::Transport(format!(
                "`adb start-server` exited with status {status}"
            )));
        }
        for _ in 0..25 {
            if TcpStream::connect(self.addr).await.is_ok() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(DexError::Timeout(format!(
            "ADB daemon did not open {} after start-server",
            self.addr
        )))
    }

    async fn connect(&self) -> Result<TcpStream> {
        let stream = tokio::time::timeout(self.io_timeout, TcpStream::connect(self.addr))
            .await
            .map_err(|_| DexError::Timeout(format!("ADB connect to {} timed out", self.addr)))?
            .map_err(|e| DexError::Transport(format!("ADB connect failed: {e}")))?;
        let _ = stream.set_nodelay(true);
        Ok(stream)
    }

    /// Query `host:devices-l` and return structured device metadata.
    pub async fn list_devices(&self) -> Result<Vec<AdbDevice>> {
        let mut stream = self.connect().await?;
        send_adb_request(&mut stream, "host:devices-l").await?;
        expect_okay(&mut stream).await?;
        let payload = read_hex_payload(&mut stream).await?;
        Ok(parse_devices_long(&payload))
    }

    /// Query `host:devices-l` and enrich authorized devices once with Android version & manufacturer.
    pub async fn list_devices_enriched(&self) -> Result<Vec<AdbDevice>> {
        let mut devices = self.list_devices().await?;
        for dev in &mut devices {
            if dev.is_authorized() {
                self.enrich_device(dev).await;
            }
        }
        Ok(devices)
    }

    /// Fetch `ro.build.version.release` & `ro.product.manufacturer` in a single shell call.
    pub async fn enrich_device(&self, dev: &mut AdbDevice) {
        let cmd = "echo \"VER=$(getprop ro.build.version.release)\"; echo \"MFG=$(getprop ro.product.manufacturer)\"; echo \"MODEL=$(getprop ro.product.model)\"";
        if let Ok(out) = self.shell(&dev.serial, cmd).await {
            for line in out.lines() {
                if let Some(v) = line.strip_prefix("VER=") {
                    let v = v.trim();
                    if !v.is_empty() {
                        dev.android_version = Some(v.to_string());
                    }
                } else if let Some(v) = line.strip_prefix("MFG=") {
                    let v = v.trim();
                    if !v.is_empty() {
                        dev.manufacturer = Some(capitalize_first(v));
                    }
                } else if let Some(v) = line.strip_prefix("MODEL=") {
                    let v = v.trim();
                    if !v.is_empty() {
                        dev.model = Some(v.to_string());
                    }
                }
            }
        }
    }

    /// Open a persistent event-driven `host:track-devices` TCP stream that emits updated device
    /// snapshots strictly when ADB notifies a plug/unplug/state change (ZERO polling!).
    /// Caches Android version/manufacturer per serial so properties are only queried once per device.
    pub fn spawn_device_tracker(&self, tx: async_channel::Sender<Vec<AdbDevice>>) {
        let client = self.clone();
        tokio::spawn(async move {
            #[derive(Default)]
            struct CachedMeta {
                android_version: Option<String>,
                manufacturer: Option<String>,
                model: Option<String>,
            }
            let mut metadata_cache: HashMap<String, CachedMeta> = HashMap::new();
            let mut initial_bootstrapped = false;

            loop {
                if tx.is_closed() {
                    break;
                }
                if !initial_bootstrapped {
                    initial_bootstrapped = true;
                    let _ = client.ensure_server_running().await;
                }

                let stream_res = async {
                    let mut stream = client.connect().await?;
                    send_adb_request(&mut stream, "host:track-devices").await?;
                    expect_okay(&mut stream).await?;
                    Ok::<TcpStream, DexError>(stream)
                }
                .await;

                match stream_res {
                    Ok(mut stream) => {
                        debug!("Connected persistent ADB host:track-devices stream");
                        loop {
                            match read_hex_payload(&mut stream).await {
                                Ok(_track_payload) => {
                                    // Refresh structured metadata only when ADB pushes a change event.
                                    let mut devices = match client.list_devices().await {
                                        Ok(d) => d,
                                        Err(e) => {
                                            warn!("ADB host:devices-l refresh failed: {e}");
                                            continue;
                                        }
                                    };
                                    for dev in &mut devices {
                                        if dev.is_authorized() {
                                            if let Some(meta) = metadata_cache.get(&dev.serial) {
                                                dev.android_version = meta.android_version.clone();
                                                dev.manufacturer = meta.manufacturer.clone();
                                                if meta.model.is_some() {
                                                    dev.model = meta.model.clone();
                                                }
                                            } else {
                                                client.enrich_device(dev).await;
                                                metadata_cache.insert(
                                                    dev.serial.clone(),
                                                    CachedMeta {
                                                        android_version: dev
                                                            .android_version
                                                            .clone(),
                                                        manufacturer: dev.manufacturer.clone(),
                                                        model: dev.model.clone(),
                                                    },
                                                );
                                            }
                                        }
                                    }
                                    if tx.send(devices).await.is_err() {
                                        return;
                                    }
                                }
                                Err(e) => {
                                    debug!("ADB host:track-devices stream ended: {e}");
                                    let _ = tx.send(Vec::new()).await;
                                    break;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        debug!("ADB server unavailable for track-devices ({e}); waiting 5s before retry");
                        let _ = tx.send(Vec::new()).await;
                    }
                }

                // Gentle 5s backoff only if the local ADB daemon itself crashed or isn't installed yet.
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        });
    }

    /// Execute an Android shell command on a specific device serial and capture stdout/stderr.
    pub async fn shell(&self, serial: &str, command: &str) -> Result<String> {
        let mut stream = self.open_transport(serial).await?;
        send_adb_request(&mut stream, &format!("shell:{command}")).await?;
        expect_okay(&mut stream).await?;
        let mut out = Vec::with_capacity(4096);
        tokio::time::timeout(self.io_timeout, stream.read_to_end(&mut out))
            .await
            .map_err(|_| DexError::Timeout(format!("shell `{command}` timed out")))??;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    /// Open a raw streaming connection to an Android device loopback TCP port (e.g. `37125` for Native DeX).
    pub async fn open_device_tcp(&self, serial: &str, port: u16) -> Result<TcpStream> {
        let mut stream = self.open_transport(serial).await?;
        send_adb_request(&mut stream, &format!("tcp:{port}")).await?;
        expect_okay(&mut stream).await?;
        Ok(stream)
    }

    /// Open a shell command stream and return the live `TcpStream` (used for long-running helper processes).
    pub async fn spawn_shell_stream(&self, serial: &str, command: &str) -> Result<TcpStream> {
        let mut stream = self.open_transport(serial).await?;
        send_adb_request(&mut stream, &format!("shell:{command}")).await?;
        expect_okay(&mut stream).await?;
        Ok(stream)
    }

    /// Switch a USB-connected device to TCP/IP wireless ADB mode on `port` (default 5555).
    pub async fn enable_tcpip(&self, serial: &str, port: u16) -> Result<String> {
        let mut stream = self.open_transport(serial).await?;
        send_adb_request(&mut stream, &format!("tcpip:{port}")).await?;
        expect_okay(&mut stream).await?;
        let mut out = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut out)).await;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    /// Query a USB device's current Wi-Fi IPv4 address via `ip route` for one-click wireless setup.
    pub async fn detect_wifi_ip(&self, serial: &str) -> Option<String> {
        let out = self.shell(serial, "ip route").await.ok()?;
        for line in out.lines() {
            if line.contains("wlan0") {
                let tokens: Vec<&str> = line.split_whitespace().collect();
                if let Some(pos) = tokens.iter().position(|&t| t == "src") {
                    if let Some(ip) = tokens.get(pos + 1) {
                        return Some((*ip).to_string());
                    }
                }
            }
        }
        None
    }

    /// Connect to a wireless ADB endpoint (`host:port`).
    pub async fn connect_wireless(&self, endpoint: &str) -> Result<String> {
        self.ensure_server_running().await?;
        let mut stream = self.connect().await?;
        send_adb_request(&mut stream, &format!("host:connect:{endpoint}")).await?;
        expect_okay(&mut stream).await?;
        read_hex_payload(&mut stream).await
    }

    /// Disconnect a wireless ADB endpoint (`host:port`).
    pub async fn disconnect_wireless(&self, endpoint: &str) -> Result<String> {
        let mut stream = self.connect().await?;
        send_adb_request(&mut stream, &format!("host:disconnect:{endpoint}")).await?;
        expect_okay(&mut stream).await?;
        read_hex_payload(&mut stream).await
    }

    /// Pair with Android 11+ Wireless Debugging using a 6-digit pairing code and `host:port`.
    pub async fn pair_wireless(&self, endpoint: &str, pairing_code: &str) -> Result<String> {
        self.ensure_server_running().await?;
        let mut stream = self.connect().await?;
        send_adb_request(&mut stream, &format!("host:pair:{pairing_code}:{endpoint}")).await?;
        expect_okay(&mut stream).await?;
        read_hex_payload(&mut stream).await
    }

    /// Push a local file to `remote_path` using ADB's native binary `sync:` service (`SEND`/`DATA`/`DONE`).
    pub async fn sync_push(
        &self,
        serial: &str,
        local_path: &Path,
        remote_path: &str,
        unix_mode: u32,
    ) -> Result<u64> {
        let metadata = tokio::fs::metadata(local_path).await?;
        let mtime = metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as u32)
            .unwrap_or(0);

        let mut stream = self.open_transport(serial).await?;
        send_adb_request(&mut stream, "sync:").await?;
        expect_okay(&mut stream).await?;

        let spec = format!("{remote_path},{unix_mode}");
        stream.write_all(b"SEND").await?;
        stream.write_all(&(spec.len() as u32).to_le_bytes()).await?;
        stream.write_all(spec.as_bytes()).await?;

        let mut file = tokio::fs::File::open(local_path).await?;
        let mut chunk = vec![0u8; SYNC_DATA_MAX];
        let mut total_bytes = 0u64;
        loop {
            let n = file.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            stream.write_all(b"DATA").await?;
            stream.write_all(&(n as u32).to_le_bytes()).await?;
            stream.write_all(&chunk[..n]).await?;
            total_bytes += n as u64;
        }

        stream.write_all(b"DONE").await?;
        stream.write_all(&mtime.to_le_bytes()).await?;
        stream.flush().await?;

        let mut resp = [0u8; 8];
        stream.read_exact(&mut resp).await?;
        if &resp[0..4] == b"OKAY" {
            let _ = stream.write_all(b"QUIT\0\0\0\0").await;
            Ok(total_bytes)
        } else {
            let msg_len = u32::from_le_bytes([resp[4], resp[5], resp[6], resp[7]]) as usize;
            let mut err_buf = vec![0u8; msg_len.min(4096)];
            let _ = stream.read_exact(&mut err_buf).await;
            Err(DexError::Transport(format!(
                "ADB sync push failed: {}",
                String::from_utf8_lossy(&err_buf)
            )))
        }
    }

    /// Push an in-memory byte payload (embedded `dxm-native-dex.jar`) directly via ADB `sync:`.
    pub async fn sync_push_bytes(
        &self,
        serial: &str,
        bytes: &[u8],
        remote_path: &str,
        unix_mode: u32,
    ) -> Result<u64> {
        let mut stream = self.open_transport(serial).await?;
        send_adb_request(&mut stream, "sync:").await?;
        expect_okay(&mut stream).await?;

        let spec = format!("{remote_path},{unix_mode}");
        stream.write_all(b"SEND").await?;
        stream.write_all(&(spec.len() as u32).to_le_bytes()).await?;
        stream.write_all(spec.as_bytes()).await?;

        for chunk in bytes.chunks(SYNC_DATA_MAX) {
            stream.write_all(b"DATA").await?;
            stream
                .write_all(&(chunk.len() as u32).to_le_bytes())
                .await?;
            stream.write_all(chunk).await?;
        }

        let mtime = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as u32)
            .unwrap_or(0);
        stream.write_all(b"DONE").await?;
        stream.write_all(&mtime.to_le_bytes()).await?;
        stream.flush().await?;

        let mut resp = [0u8; 8];
        stream.read_exact(&mut resp).await?;
        if &resp[0..4] == b"OKAY" {
            let _ = stream.write_all(b"QUIT\0\0\0\0").await;
            Ok(bytes.len() as u64)
        } else {
            let msg_len = u32::from_le_bytes([resp[4], resp[5], resp[6], resp[7]]) as usize;
            let mut err_buf = vec![0u8; msg_len.min(4096)];
            let _ = stream.read_exact(&mut err_buf).await;
            Err(DexError::Transport(format!(
                "ADB sync_push_bytes failed: {}",
                String::from_utf8_lossy(&err_buf)
            )))
        }
    }

    async fn open_transport(&self, serial: &str) -> Result<TcpStream> {
        let mut stream = self.connect().await?;
        send_adb_request(&mut stream, &format!("host:transport:{serial}")).await?;
        expect_okay(&mut stream).await?;
        Ok(stream)
    }
}

async fn send_adb_request(stream: &mut TcpStream, cmd: &str) -> Result<()> {
    let header = format!("{:04x}{cmd}", cmd.len());
    stream.write_all(header.as_bytes()).await?;
    Ok(())
}

async fn expect_okay(stream: &mut TcpStream) -> Result<()> {
    let mut status = [0u8; 4];
    stream.read_exact(&mut status).await?;
    if &status == b"OKAY" {
        return Ok(());
    }
    if &status == b"FAIL" {
        let reason = read_hex_payload(stream).await.unwrap_or_default();
        return Err(DexError::Transport(format!("ADB FAIL: {reason}")));
    }
    Err(DexError::Protocol(format!(
        "unexpected ADB status header: {:?}",
        String::from_utf8_lossy(&status)
    )))
}

async fn read_hex_payload(stream: &mut TcpStream) -> Result<String> {
    let mut len_hex = [0u8; 4];
    stream.read_exact(&mut len_hex).await?;
    let len_str = std::str::from_utf8(&len_hex)
        .map_err(|_| DexError::Protocol("non-UTF8 ADB hex length".into()))?;
    let len = usize::from_str_radix(len_str, 16)
        .map_err(|_| DexError::Protocol(format!("invalid ADB hex length: {len_str}")))?;
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).await?;
    Ok(String::from_utf8_lossy(&payload).into_owned())
}

/// Parse `host:track-devices` compact event payload (`<serial>\t<state>\n`).
pub fn parse_track_devices_payload(raw: &str) -> Vec<(String, AdbDeviceState)> {
    let mut result = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        if let (Some(serial), Some(state)) = (parts.next(), parts.next()) {
            result.push((serial.to_string(), AdbDeviceState::parse(state)));
        }
    }
    result
}

/// Parse `host:devices-l` text payload into structured [`AdbDevice`] records.
pub fn parse_devices_long(raw: &str) -> Vec<AdbDevice> {
    let mut devices = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(serial) = parts.next() else {
            continue;
        };
        let Some(state_str) = parts.next() else {
            continue;
        };

        let mut product = None;
        let mut model = None;
        let mut device = None;
        let mut transport_id = None;

        for token in parts {
            if let Some((k, v)) = token.split_once(':') {
                match k {
                    "product" => product = Some(v.to_string()),
                    "model" => model = Some(v.to_string()),
                    "device" => device = Some(v.to_string()),
                    "transport_id" => transport_id = Some(v.to_string()),
                    _ => {}
                }
            }
        }

        let transport = classify_serial(serial);
        devices.push(AdbDevice {
            serial: serial.to_string(),
            state: AdbDeviceState::parse(state_str),
            transport,
            product,
            model,
            device,
            transport_id,
            android_version: None,
            manufacturer: None,
        });
    }
    devices
}

pub fn classify_serial(serial: &str) -> AdbTransportKind {
    if serial.starts_with("emulator-") {
        AdbTransportKind::Emulator
    } else if serial.contains(':') || serial.contains("_adb-tls-connect._tcp") {
        AdbTransportKind::Wireless
    } else {
        AdbTransportKind::Usb
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_devices_long_usb_and_wifi() {
        let sample = "\
R5CT100AABB            device usb:1-2 product:dm3qxxx model:SM_S918B device:dm3q transport_id:4
192.168.1.42:5555      device product:dm3qxxx model:SM_S918B device:dm3q transport_id:7
emulator-5554          offline transport_id:9
";
        let list = parse_devices_long(sample);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].transport, AdbTransportKind::Usb);
        assert_eq!(list[0].model.as_deref(), Some("SM_S918B"));
        assert!(list[0].is_authorized());
        assert_eq!(list[1].transport, AdbTransportKind::Wireless);
        assert_eq!(list[2].transport, AdbTransportKind::Emulator);
        assert!(!list[2].is_authorized());
    }

    #[test]
    fn parses_track_devices_stream_frames() {
        let frame = "R5CT100AABB\tdevice\n192.168.1.42:5555\tunauthorized\n";
        let events = parse_track_devices_payload(frame);
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0],
            ("R5CT100AABB".to_string(), AdbDeviceState::Device)
        );
        assert_eq!(
            events[1],
            (
                "192.168.1.42:5555".to_string(),
                AdbDeviceState::Unauthorized
            )
        );
    }
}
