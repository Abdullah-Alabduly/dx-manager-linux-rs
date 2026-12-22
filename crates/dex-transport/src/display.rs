//! Android Virtual Display (`overlay_display_devices` + `dumpsys display`) manager
//! and Samsung Native DeX (`DXND1` v7 on loopback port 37125) control client.

use crate::adb::AdbClient;
use dex_core::protocol::native_dex::{
    parse_line, NativeDexCommand, NativeDexEvent, NativeDexReady, SessionToken, NATIVE_DEX_PORT,
};
use dex_core::{DexError, DisplayConfig, Result};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tracing::{debug, info, warn};

const OVERLAY_SETTING_KEY: &str = "overlay_display_devices";

/// Parsed display record from `adb shell dumpsys display`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayInfo {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub name: String,
    pub is_overlay: bool,
}

/// Active virtual display lease tracking cleanup responsibility.
#[derive(Debug, Clone)]
pub struct VirtualDisplayLease {
    pub serial: String,
    pub display_id: u32,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub is_native_dex: bool,
    pub owns_overlay_setting: bool,
}

/// Manages Android simulated secondary displays / Desktop Mode over native ADB sockets.
pub struct VirtualDisplayManager {
    adb: AdbClient,
}

impl VirtualDisplayManager {
    pub fn new(adb: AdbClient) -> Self {
        Self { adb }
    }

    pub async fn list_displays(&self, serial: &str) -> Result<Vec<DisplayInfo>> {
        let dump = self.adb.shell(serial, "dumpsys display").await?;
        Ok(parse_dumpsys_displays(&dump))
    }

    /// Create or reuse an Android secondary overlay display matching `cfg` (`<W>x<H>/<DPI>,hdmi`).
    pub async fn ensure_virtual_display(
        &self,
        serial: &str,
        cfg: &DisplayConfig,
        timeout: Duration,
    ) -> Result<VirtualDisplayLease> {
        let target_value = format!("{}x{}/{},hdmi", cfg.width, cfg.height, cfg.dpi);
        let current = self
            .adb
            .shell(
                serial,
                &format!("settings get global {OVERLAY_SETTING_KEY}"),
            )
            .await?
            .trim()
            .to_string();

        let before = self.list_displays(serial).await?;
        if current == target_value {
            if let Some(existing) = before.iter().find(|d| {
                d.id > 0 && d.is_overlay && d.width == cfg.width && d.height == cfg.height
            }) {
                info!(
                    "Reusing existing overlay display id={} ({}x{}@{}dpi)",
                    existing.id, existing.width, existing.height, existing.dpi
                );
                return Ok(VirtualDisplayLease {
                    serial: serial.to_string(),
                    display_id: existing.id,
                    width: existing.width,
                    height: existing.height,
                    dpi: existing.dpi,
                    is_native_dex: false,
                    owns_overlay_setting: true,
                });
            }
        }

        // Apply overlay display setting and poll `dumpsys display` for the created display ID.
        self.adb
            .shell(
                serial,
                &format!("settings put global {OVERLAY_SETTING_KEY} '{target_value}'"),
            )
            .await?;

        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let after = self.list_displays(serial).await?;
            if let Some(created) = after.iter().find(|d| {
                d.id > 0
                    && (d.is_overlay || !before.iter().any(|b| b.id == d.id))
                    && d.width == cfg.width
                    && d.height == cfg.height
            }) {
                info!(
                    "Created Android virtual display id={} ({}x{}@{}dpi)",
                    created.id, created.width, created.height, created.dpi
                );
                return Ok(VirtualDisplayLease {
                    serial: serial.to_string(),
                    display_id: created.id,
                    width: created.width,
                    height: created.height,
                    dpi: created.dpi,
                    is_native_dex: false,
                    owns_overlay_setting: true,
                });
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }

        // Clean up on timeout so we never leave a zombie overlay on the phone.
        let _ = self.release_overlay(serial).await;
        Err(DexError::Timeout(format!(
            "Android virtual display {target_value} did not appear within {}ms",
            timeout.as_millis()
        )))
    }

    /// Dynamically resize the active virtual display and adjust DPI when the Linux window resizes.
    pub async fn resize_display(
        &self,
        lease: &mut VirtualDisplayLease,
        width: u32,
        height: u32,
        dpi: u32,
    ) -> Result<()> {
        let w = width.clamp(640, 7680) & !1;
        let h = height.clamp(480, 4320) & !1;
        let d = dpi.clamp(120, 640);
        if lease.owns_overlay_setting {
            let value = format!("{w}x{h}/{d},hdmi");
            self.adb
                .shell(
                    &lease.serial,
                    &format!("settings put global {OVERLAY_SETTING_KEY} '{value}'"),
                )
                .await?;
        } else {
            let _ = self
                .adb
                .shell(
                    &lease.serial,
                    &format!("wm size {w}x{h} -d {}", lease.display_id),
                )
                .await;
            let _ = self
                .adb
                .shell(
                    &lease.serial,
                    &format!("wm density {d} -d {}", lease.display_id),
                )
                .await;
        }
        lease.width = w;
        lease.height = h;
        lease.dpi = d;
        Ok(())
    }

    /// Unconditionally remove `overlay_display_devices` matching upstream DX-Manager cleanup policy.
    pub async fn release_overlay(&self, serial: &str) -> Result<()> {
        self.adb
            .shell(
                serial,
                &format!("settings delete global {OVERLAY_SETTING_KEY}"),
            )
            .await?;
        Ok(())
    }
}

/// Live client speaking `DXND1` v7 to Samsung's `dxm-native-dex.jar` on loopback port 37125.
pub struct NativeDexClient {
    token: SessionToken,
    stream: BufReader<TcpStream>,
}

impl NativeDexClient {
    /// Push `dxm-native-dex.jar` (if provided) and launch or attach to the Native DeX helper.
    pub async fn launch_or_attach(
        adb: &AdbClient,
        serial: &str,
        helper_jar: Option<&Path>,
        cfg: &DisplayConfig,
        existing_token: Option<SessionToken>,
    ) -> Result<(Self, NativeDexReady)> {
        let remote_jar = "/data/local/tmp/dxm-native-dex.jar";
        let token = match existing_token {
            Some(tok) => tok,
            None => {
                let jar = helper_jar.ok_or_else(|| {
                    DexError::Transport(
                        "dxm-native-dex.jar not found; falling back to Android Virtual Display"
                            .into(),
                    )
                })?;
                adb.sync_push(serial, jar, remote_jar, 0o644).await?;
                let tok = SessionToken::generate()?;
                let launch_cmd = format!(
                    "CLASSPATH={remote_jar} app_process / io.github.mazemei.dxmnativedex.NativeDexServer launch {} {} {} {} 30 basic 0 0 0 0",
                    tok.as_str(),
                    cfg.width,
                    cfg.height,
                    cfg.dpi
                );
                let out = adb.shell(serial, &launch_cmd).await?;
                let launched = out
                    .lines()
                    .filter_map(|l| parse_line(&tok, l).ok().flatten())
                    .any(|ev| ev == NativeDexEvent::Launched);
                if !launched {
                    return Err(DexError::Transport(format!(
                        "Native DeX helper did not emit LAUNCHED|1 (output: {})",
                        out.trim()
                    )));
                }
                tok
            }
        };

        let tcp = adb.open_device_tcp(serial, NATIVE_DEX_PORT).await?;
        let mut client = Self {
            token,
            stream: BufReader::new(tcp),
        };
        let ready = client.attach().await?;
        Ok((client, ready))
    }

    pub fn token(&self) -> &SessionToken {
        &self.token
    }

    async fn send_command(&mut self, cmd: NativeDexCommand) -> Result<()> {
        let line = cmd.encode_line(&self.token);
        self.stream.get_mut().write_all(line.as_bytes()).await?;
        self.stream.get_mut().flush().await?;
        Ok(())
    }

    async fn attach(&mut self) -> Result<NativeDexReady> {
        self.send_command(NativeDexCommand::Attach).await?;
        let mut line = String::new();
        let deadline = Instant::now() + Duration::from_secs(40);
        while Instant::now() < deadline {
            line.clear();
            let n = tokio::time::timeout(Duration::from_secs(10), self.stream.read_line(&mut line))
                .await
                .map_err(|_| {
                    DexError::Timeout("timed out waiting for Native DeX READY".into())
                })??;
            if n == 0 {
                return Err(DexError::Transport(
                    "Native DeX control socket closed before READY".into(),
                ));
            }
            if let Some(ev) = parse_line(&self.token, &line)? {
                match ev {
                    NativeDexEvent::Ready(ready) => return Ok(ready),
                    NativeDexEvent::Error(msg) => {
                        return Err(DexError::Transport(format!("Native DeX error: {msg}")));
                    }
                    NativeDexEvent::PolicyLog(log) => debug!("NativeDeX policy: {log}"),
                    _ => {}
                }
            }
        }
        Err(DexError::Timeout("Native DeX activation timed out".into()))
    }

    pub async fn ping(&mut self) -> Result<()> {
        self.send_command(NativeDexCommand::Ping).await
    }

    pub async fn set_viewer(&mut self, active: bool, power_requested: bool) -> Result<()> {
        self.send_command(NativeDexCommand::Viewer {
            active,
            power_requested,
        })
        .await
    }

    pub async fn stop(&mut self) -> Result<bool> {
        self.send_command(NativeDexCommand::Stop).await?;
        let mut line = String::new();
        match tokio::time::timeout(Duration::from_secs(10), self.stream.read_line(&mut line)).await
        {
            Ok(Ok(n)) if n > 0 => {
                if let Some(NativeDexEvent::Stopped { clean }) = parse_line(&self.token, &line)? {
                    return Ok(clean);
                }
            }
            _ => warn!("Native DeX STOP reply not received before timeout"),
        }
        Ok(false)
    }
}

/// Parse Android `dumpsys display` output into unique [`DisplayInfo`] entries.
pub fn parse_dumpsys_displays(dump: &str) -> Vec<DisplayInfo> {
    let mut displays = Vec::new();
    let mut current: Option<DisplayInfo> = None;

    let flush = |acc: &mut Vec<DisplayInfo>, item: Option<DisplayInfo>| {
        if let Some(d) = item {
            if d.width > 0 && d.height > 0 {
                if let Some(existing) = acc.iter_mut().find(|e| e.id == d.id) {
                    if d.is_overlay && !existing.is_overlay {
                        *existing = d;
                    }
                } else {
                    acc.push(d);
                }
            }
        }
    };

    for line in dump.lines() {
        let trimmed = line.trim();
        if let Some(id) = extract_u32_after(trimmed, "mDisplayId=") {
            flush(&mut displays, current.take());
            current = Some(DisplayInfo {
                id,
                width: 0,
                height: 0,
                dpi: 240,
                name: String::new(),
                is_overlay: false,
            });
        }
        if let Some(ref mut info) = current {
            if trimmed.contains("overlay:")
                || trimmed.contains("type OVERLAY")
                || trimmed.contains("mType=OVERLAY")
            {
                info.is_overlay = true;
            }
            if info.name.is_empty() {
                if let Some(name) = extract_quoted_or_word(trimmed, "mName=") {
                    if name.to_ascii_lowercase().contains("overlay") {
                        info.is_overlay = true;
                    }
                    info.name = name;
                }
            }
            if info.width == 0 {
                if let Some((w, h)) = extract_WxH(trimmed) {
                    info.width = w;
                    info.height = h;
                }
            }
            if let Some(dpi) = extract_dpi(trimmed) {
                info.dpi = dpi;
            }
        }
    }
    flush(&mut displays, current.take());
    displays.sort_by_key(|d| d.id);
    displays
}

fn extract_u32_after(line: &str, key: &str) -> Option<u32> {
    let idx = line.find(key)?;
    let rest = line[idx + key.len()..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn extract_quoted_or_word(line: &str, key: &str) -> Option<String> {
    let idx = line.find(key)?;
    let rest = &line[idx + key.len()..];
    if let Some(stripped) = rest.strip_prefix('"') {
        let end = stripped.find('"')?;
        Some(stripped[..end].to_string())
    } else {
        let end = rest.find([',', '}', '\r', '\n']).unwrap_or(rest.len());
        Some(rest[..end].trim().to_string())
    }
}

#[allow(non_snake_case)]
fn extract_WxH(line: &str) -> Option<(u32, u32)> {
    let bytes = line.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'x' || bytes[i] == b'X' {
            let mut l = i;
            while l > 0 && bytes[l - 1].is_ascii_whitespace() {
                l -= 1;
            }
            let l_end = l;
            while l > 0 && bytes[l - 1].is_ascii_digit() {
                l -= 1;
            }
            let mut r = i + 1;
            while r < bytes.len() && bytes[r].is_ascii_whitespace() {
                r += 1;
            }
            let r_start = r;
            while r < bytes.len() && bytes[r].is_ascii_digit() {
                r += 1;
            }
            if l < l_end && r_start < r {
                if let (Ok(w), Ok(h)) = (
                    line[l..l_end].parse::<u32>(),
                    line[r_start..r].parse::<u32>(),
                ) {
                    if (320..=16384).contains(&w) && (240..=16384).contains(&h) {
                        return Some((w, h));
                    }
                }
            }
        }
    }
    None
}

fn extract_dpi(line: &str) -> Option<u32> {
    if let Some(idx) = line.find("density ") {
        let rest = line[idx + 8..].trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(d) = digits.parse::<u32>() {
            if (72..=1200).contains(&d) {
                return Some(d);
            }
        }
    }
    if let Some(idx) = line.find(" dpi") {
        let prefix = line[..idx].trim_end();
        let digits: String = prefix
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if let Ok(d) = digits.parse::<u32>() {
            if (72..=1200).contains(&d) {
                return Some(d);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_overlay_and_builtin_displays() {
        let dump = r#"
DisplayDeviceInfo:
  mDisplayId=0
  mName="Built-in Screen"
  real 1440 x 3120, density 560
DisplayDeviceInfo:
  mDisplayId=2
  mName="Overlay #1"
  mUniqueId="overlay:1"
  real 1920 x 1080, 240 dpi
"#;
        let displays = parse_dumpsys_displays(dump);
        assert_eq!(displays.len(), 2);
        assert_eq!(displays[0].id, 0);
        assert!(!displays[0].is_overlay);
        assert_eq!(displays[1].id, 2);
        assert!(displays[1].is_overlay);
        assert_eq!(displays[1].width, 1920);
        assert_eq!(displays[1].height, 1080);
        assert_eq!(displays[1].dpi, 240);
    }
}
