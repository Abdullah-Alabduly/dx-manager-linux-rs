//! Native async ADB smart-socket client (`127.0.0.1:5037`) implementing `host:devices-l`,
//! `host:track-devices`, `shell:`, `localabstract:`, `tcp:`, `forward:`, wireless pairing,
//! and native binary `sync:` file push without spawning `adb` subprocesses on the hot path.

use dex_core::{DeviceTransport, DexError, Result};
use serde::Serialize;
use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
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
    fn parse(raw: &str) -> Self {
        match raw {
            "device" => Self::Device,
            "offline" => Self::Offline,
            "unauthorized" => Self::Unauthorized,
            "recovery" => Self::Recovery,
            "sideload" => Self::Sideload,
            _ => Self::Unknown,
        }
    }
}

/// Parsed device entry from `host:devices-l`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdbDevice {
    pub serial: String,
    pub state: AdbDeviceState,
    pub transport: AdbTransportKind,
    pub product: Option<String>,
    pub model: Option<String>,
    pub device: Option<String>,
    pub transport_id: Option<String>,
}

impl AdbDevice {
    pub fn is_authorized(&self) -> bool {
        self.state == AdbDeviceState::Device
    }

    pub fn display_name(&self) -> String {
        self.model
            .clone()
            .or_else(|| self.product.clone())
            .unwrap_or_else(|| self.serial.clone())
    }
}

/// Native async ADB smart-socket client.
#[derive(Debug, Clone)]
pub struct AdbClient {
    addr: SocketAddr,
    io_timeout: Duration,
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
        }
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
        info!(
            "ADB daemon not running on {}; invoking `adb start-server`",
            self.addr
        );
        let status = tokio::process::Command::new("adb")
            .arg("start-server")
            .status()
            .await
            .map_err(|e| {
                DexError::Transport(format!(
                    "failed to launch `adb start-server` (is android-tools-adb installed?): {e}"
                ))
            })?;
        if !status.success() {
            return Err(DexError::Transport(format!(
                "`adb start-server` exited with status {status}"
            )));
        }
        for _ in 0..20 {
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

    /// Open a persistent `host:track-devices` stream emitting updated device lists on plug/unplug.
    pub async fn track_devices(&self) -> Result<mpsc::Receiver<Vec<AdbDevice>>> {
        let mut stream = self.connect().await?;
        send_adb_request(&mut stream, "host:track-devices").await?;
        expect_okay(&mut stream).await?;
        let (tx, rx) = mpsc::channel(16);
        let client = self.clone();

        tokio::spawn(async move {
            loop {
                match read_hex_payload(&mut stream).await {
                    Ok(_) => match client.list_devices().await {
                        Ok(devs) => {
                            if tx.send(devs).await.is_err() {
                                break;
                            }
                        }
                        Err(e) => {
                            warn!("ADB list_devices refresh failed: {e}");
                        }
                    },
                    Err(e) => {
                        debug!("ADB track-devices stream closed: {e}");
                        break;
                    }
                }
            }
        });
        Ok(rx)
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

    /// Open a raw streaming connection to an Android abstract Unix socket (e.g. `scrcpy_<scid>`).
    pub async fn open_localabstract(&self, serial: &str, socket_name: &str) -> Result<TcpStream> {
        let mut stream = self.open_transport(serial).await?;
        send_adb_request(&mut stream, &format!("localabstract:{socket_name}")).await?;
        expect_okay(&mut stream).await?;
        Ok(stream)
    }

    /// Open a raw streaming connection to an Android device loopback TCP port (e.g. `37125` for Native DeX).
    pub async fn open_device_tcp(&self, serial: &str, port: u16) -> Result<TcpStream> {
        let mut stream = self.open_transport(serial).await?;
        send_adb_request(&mut stream, &format!("tcp:{port}")).await?;
        expect_okay(&mut stream).await?;
        Ok(stream)
    }

    /// Open a shell command stream and return the live `TcpStream` (used for long-running server processes).
    pub async fn spawn_shell_stream(&self, serial: &str, command: &str) -> Result<TcpStream> {
        let mut stream = self.open_transport(serial).await?;
        send_adb_request(&mut stream, &format!("shell:{command}")).await?;
        expect_okay(&mut stream).await?;
        Ok(stream)
    }

    /// Forward a host loopback TCP port to a device target spec (e.g. `tcp:37125` or `localabstract:scrcpy`).
    pub async fn forward_tcp(
        &self,
        serial: &str,
        local_port: u16,
        remote_spec: &str,
    ) -> Result<u16> {
        let mut stream = self.connect().await?;
        let cmd = format!("host-serial:{serial}:forward:tcp:{local_port};{remote_spec}");
        send_adb_request(&mut stream, &cmd).await?;
        expect_okay(&mut stream).await?;
        // When local_port == 0, ADB responds with the assigned port after a second OKAY.
        if local_port == 0 {
            expect_okay(&mut stream).await?;
            let port_str = read_hex_payload(&mut stream).await?;
            port_str
                .trim()
                .parse::<u16>()
                .map_err(|_| DexError::Protocol(format!("invalid forwarded port: {port_str}")))
        } else {
            Ok(local_port)
        }
    }

    /// Remove a previously created TCP forward rule.
    pub async fn remove_forward(&self, serial: &str, local_port: u16) -> Result<()> {
        let mut stream = self.connect().await?;
        let cmd = format!("host-serial:{serial}:killforward:tcp:{local_port}");
        send_adb_request(&mut stream, &cmd).await?;
        expect_okay(&mut stream).await?;
        Ok(())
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

    /// Connect to a wireless ADB endpoint (`host:port`).
    pub async fn connect_wireless(&self, endpoint: &str) -> Result<String> {
        let mut stream = self.connect().await?;
        send_adb_request(&mut stream, &format!("host:connect:{endpoint}")).await?;
        expect_okay(&mut stream).await?;
        read_hex_payload(&mut stream).await
    }

    /// Pair with Android 11+ Wireless Debugging using a 6-digit pairing code and `host:port`.
    pub async fn pair_wireless(&self, endpoint: &str, pairing_code: &str) -> Result<String> {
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

    /// Push an in-memory byte payload (e.g. embedded `dxm-native-dex.jar` or `scrcpy-server`)
    /// directly to `remote_path` via ADB's native binary `sync:` service.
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

/// Blocking handle implementing [`DeviceTransport`] for a bound device serial.
pub struct BoundAdbTransport {
    serial: String,
    client: AdbClient,
    runtime: tokio::runtime::Handle,
}

impl BoundAdbTransport {
    pub fn new(serial: String, client: AdbClient, runtime: tokio::runtime::Handle) -> Self {
        Self {
            serial,
            client,
            runtime,
        }
    }
}

impl DeviceTransport for BoundAdbTransport {
    fn serial(&self) -> &str {
        &self.serial
    }

    fn push_file(&self, local: &Path, remote: &str) -> Result<()> {
        self.runtime
            .block_on(self.client.sync_push(&self.serial, local, remote, 0o644))?;
        Ok(())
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
}
