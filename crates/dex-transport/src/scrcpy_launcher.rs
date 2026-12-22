//! Launches the embedded Apache-2.0 `scrcpy-server` (3.3.4) over native ADB sockets targeting
//! strictly the Samsung Native DeX `display_id > 0`, performing the exact `tunnel_forward=true`
//! `send_dummy_byte` (`0x00`) handshake before handing aligned streams to dedicated OS media threads.

use crate::adb::AdbClient;
use dex_core::protocol::scrcpy::{AudioCodec, VideoCodec};
use dex_core::{DexError, DisplayConfig, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tracing::info;

const REMOTE_SCRCPY_SERVER: &str = "/data/local/tmp/dxm-scrcpy-server.jar";

/// Embedded official Genymobile `scrcpy-server` 3.3.4 (Apache-2.0 — see `licenses/scrcpy-LICENSE.txt`).
pub const EMBEDDED_SCRCPY_SERVER: &[u8] = include_bytes!("../assets/scrcpy-server-3.3.4");
pub const EMBEDDED_SCRCPY_VERSION: &str = "3.3.4";

/// Options configuring an Android `scrcpy-server` session targeting an explicit `display_id`.
#[derive(Debug, Clone)]
pub struct ScrcpyLaunchOptions {
    /// Optional external `scrcpy-server` override; when `None`, uses the embedded 3.3.4 server.
    pub server_path: Option<PathBuf>,
    pub server_version: String,
    pub display_id: u32,
    /// When `true`, strictly rejects `display_id == 0` so Native DeX never mirrors the phone screen.
    pub require_secondary_display: bool,
    pub display_config: DisplayConfig,
    pub video_codec: VideoCodec,
    pub audio_codec: AudioCodec,
    pub enable_audio: bool,
    pub stay_awake: bool,
    pub power_on: bool,
    pub scid: u32,
}

impl ScrcpyLaunchOptions {
    /// Build the exact `app_process` server command string targeting `self.display_id`.
    pub fn build_server_command(&self) -> Result<String> {
        if self.require_secondary_display && self.display_id == 0 {
            return Err(DexError::Protocol(
                "refusing to launch DeX stream on display_id=0 (phone primary screen)".into(),
            ));
        }
        let scid_hex = format!("{:08x}", self.scid & 0x7FFF_FFFF);
        // For secondary DeX displays, max_size=0 preserves native 1:1 DeX desktop pixels.
        let max_size = if self.display_id > 0 {
            0
        } else {
            self.display_config.width.max(self.display_config.height)
        };
        Ok(format!(
            "CLASSPATH={REMOTE_SCRCPY_SERVER} app_process / com.genymobile.scrcpy.Server {} \
             scid={scid_hex} log_level=info tunnel_forward=true send_dummy_byte=true \
             send_device_meta=true send_codec_meta=true send_frame_meta=true \
             video=true video_codec={} video_bit_rate={} max_fps={} max_size={} display_id={} \
             audio={} audio_codec={} control=true stay_awake={} power_on={} cleanup=true",
            self.server_version,
            self.video_codec.as_scrcpy_name(),
            self.display_config.bitrate_bps,
            self.display_config.max_fps,
            max_size,
            self.display_id,
            self.enable_audio,
            self.audio_codec.as_scrcpy_name(),
            self.stay_awake,
            self.power_on,
        ))
    }

    pub fn discover_override_path(override_path: Option<&Path>) -> Option<PathBuf> {
        override_path.filter(|p| p.exists()).map(Path::to_path_buf)
    }
}

/// Connected stream bundle returned once `scrcpy-server` completes the dummy-byte handshake
/// and accepts video, audio, and control sockets.
pub struct ScrcpyStreams {
    pub video: std::net::TcpStream,
    pub audio: Option<std::net::TcpStream>,
    pub control: std::net::TcpStream,
    /// Keeps the remote `app_process` shell stream alive; dropping shuts down the server cleanly.
    pub _server_shell: TcpStream,
}

/// Push embedded (or custom) `scrcpy-server`, launch it via `app_process`, verify the exact
/// `tunnel_forward=true` 1-byte `0x00` handshake on the video socket, and open audio + control sockets.
pub async fn launch_scrcpy_session(
    adb: &AdbClient,
    serial: &str,
    opts: &ScrcpyLaunchOptions,
) -> Result<ScrcpyStreams> {
    let cmd = opts.build_server_command()?;

    match opts.server_path.as_deref() {
        Some(custom) => {
            info!(
                "Pushing custom scrcpy-server {} to {serial}:{REMOTE_SCRCPY_SERVER}",
                custom.display()
            );
            adb.sync_push(serial, custom, REMOTE_SCRCPY_SERVER, 0o644)
                .await?;
        }
        None => {
            info!(
                "Pushing embedded scrcpy-server {} ({} bytes) to {serial}:{REMOTE_SCRCPY_SERVER}",
                EMBEDDED_SCRCPY_VERSION,
                EMBEDDED_SCRCPY_SERVER.len()
            );
            adb.sync_push_bytes(serial, EMBEDDED_SCRCPY_SERVER, REMOTE_SCRCPY_SERVER, 0o644)
                .await?;
        }
    }

    let scid_hex = format!("{:08x}", opts.scid & 0x7FFF_FFFF);
    let socket_name = format!("scrcpy_{scid_hex}");
    let server_shell = adb.spawn_shell_stream(serial, &cmd).await?;

    // First socket MUST consume the 1-byte dummy handshake (0x00) sent by scrcpy-server when
    // `tunnel_forward=true` & `send_dummy_byte=true` so `DeviceMetaHeader` is byte-aligned!
    let video_async = connect_first_socket_with_dummy_byte(adb, serial, &socket_name, 50).await?;

    let audio_async = if opts.enable_audio {
        Some(connect_with_retry(adb, serial, &socket_name, 20).await?)
    } else {
        None
    };
    let control_async = connect_with_retry(adb, serial, &socket_name, 20).await?;

    let video = into_blocking_stream(video_async)?;
    let audio = match audio_async {
        Some(s) => Some(into_blocking_stream(s)?),
        None => None,
    };
    let control = into_blocking_stream(control_async)?;

    Ok(ScrcpyStreams {
        video,
        audio,
        control,
        _server_shell: server_shell,
    })
}

async fn connect_first_socket_with_dummy_byte(
    adb: &AdbClient,
    serial: &str,
    socket_name: &str,
    attempts: usize,
) -> Result<TcpStream> {
    let mut last_err = None;
    for _ in 0..attempts {
        match adb.open_localabstract(serial, socket_name).await {
            Ok(mut stream) => {
                let mut dummy = [0u8; 1];
                match tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut dummy))
                    .await
                {
                    Ok(Ok(_)) => return Ok(stream),
                    Ok(Err(e)) => {
                        last_err = Some(DexError::Io(e));
                    }
                    Err(_) => {
                        last_err = Some(DexError::Timeout(
                            "timed out waiting for scrcpy dummy handshake byte".into(),
                        ));
                    }
                }
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    Err(last_err.unwrap_or_else(|| {
        DexError::Timeout(format!(
            "failed scrcpy dummy-byte handshake on localabstract:{socket_name}"
        ))
    }))
}

async fn connect_with_retry(
    adb: &AdbClient,
    serial: &str,
    socket_name: &str,
    attempts: usize,
) -> Result<TcpStream> {
    let mut last_err = None;
    for _ in 0..attempts {
        match adb.open_localabstract(serial, socket_name).await {
            Ok(s) => return Ok(s),
            Err(e) => {
                last_err = Some(e);
                tokio::time::sleep(Duration::from_millis(75)).await;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        DexError::Timeout(format!(
            "failed to connect to localabstract:{socket_name} on {serial}"
        ))
    }))
}

fn into_blocking_stream(stream: TcpStream) -> Result<std::net::TcpStream> {
    let std_stream = stream.into_std()?;
    std_stream.set_nonblocking(false)?;
    std_stream.set_nodelay(true)?;
    Ok(std_stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_scrcpy_server_is_present_and_rejects_display_zero_in_dex_mode() {
        assert!(EMBEDDED_SCRCPY_SERVER.len() > 50_000);
        let mut opts = ScrcpyLaunchOptions {
            server_path: None,
            server_version: EMBEDDED_SCRCPY_VERSION.to_string(),
            display_id: 0,
            require_secondary_display: true,
            display_config: DisplayConfig::default(),
            video_codec: VideoCodec::H264,
            audio_codec: AudioCodec::Opus,
            enable_audio: true,
            stay_awake: true,
            power_on: false,
            scid: 0x1234_5678,
        };
        assert!(opts.build_server_command().is_err());

        opts.display_id = 2;
        let cmd = opts.build_server_command().unwrap();
        assert!(cmd.contains("display_id=2"));
        assert!(cmd.contains("send_dummy_byte=true"));
        assert!(cmd.contains("send_codec_meta=true"));
        assert!(cmd.contains("power_on=false"));
        assert!(cmd.contains("max_size=0"));
    }
}
