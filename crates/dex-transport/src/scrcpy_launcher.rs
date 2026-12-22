//! Launches `scrcpy-server` on the Android device over native ADB sockets and connects
//! dedicated video, audio, and control TCP streams (converting to blocking `std::net::TcpStream`
//! for dedicated OS media/audio threads).

use crate::adb::AdbClient;
use dex_core::protocol::scrcpy::{AudioCodec, VideoCodec};
use dex_core::{DexError, DisplayConfig, Result};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::net::TcpStream;
use tracing::info;

const REMOTE_SCRCPY_SERVER: &str = "/data/local/tmp/scrcpy-server.jar";

/// Options configuring an Android `scrcpy-server` session.
#[derive(Debug, Clone)]
pub struct ScrcpyLaunchOptions {
    pub server_path: PathBuf,
    pub server_version: String,
    pub display_id: u32,
    pub display_config: DisplayConfig,
    pub video_codec: VideoCodec,
    pub audio_codec: AudioCodec,
    pub enable_audio: bool,
    pub stay_awake: bool,
    pub scid: u32,
}

impl ScrcpyLaunchOptions {
    /// Locate a system or user-installed `scrcpy-server` binary automatically.
    pub fn discover_server_path(override_path: Option<&Path>) -> Option<PathBuf> {
        if let Some(p) = override_path {
            if p.exists() {
                return Some(p.to_path_buf());
            }
        }
        let candidates = [
            PathBuf::from("/usr/share/scrcpy/scrcpy-server"),
            PathBuf::from("/usr/local/share/scrcpy/scrcpy-server"),
            PathBuf::from("/usr/lib/scrcpy/scrcpy-server"),
        ];
        for c in candidates {
            if c.exists() {
                return Some(c);
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let local = PathBuf::from(home).join(".local/share/dx-manager/scrcpy-server");
            if local.exists() {
                return Some(local);
            }
        }
        None
    }
}

/// Connected stream bundle returned once `scrcpy-server` accepts video, audio, and control sockets.
pub struct ScrcpyStreams {
    pub video: std::net::TcpStream,
    pub audio: Option<std::net::TcpStream>,
    pub control: std::net::TcpStream,
    /// Keeps the remote `app_process` shell stream alive; dropping shuts down the server cleanly.
    pub _server_shell: TcpStream,
}

/// Push `scrcpy-server`, spawn it via `app_process`, and open video/audio/control streams.
pub async fn launch_scrcpy_session(
    adb: &AdbClient,
    serial: &str,
    opts: &ScrcpyLaunchOptions,
) -> Result<ScrcpyStreams> {
    if !opts.server_path.exists() {
        return Err(DexError::Transport(format!(
            "scrcpy-server not found at {} (install `scrcpy` or pass --scrcpy-server)",
            opts.server_path.display()
        )));
    }

    info!("Pushing scrcpy-server to {serial}:{REMOTE_SCRCPY_SERVER} via native ADB sync");
    adb.sync_push(serial, &opts.server_path, REMOTE_SCRCPY_SERVER, 0o644)
        .await?;

    let scid_hex = format!("{:08x}", opts.scid & 0x7FFF_FFFF);
    let max_size = opts.display_config.width.max(opts.display_config.height);
    let cmd = format!(
        "CLASSPATH={REMOTE_SCRCPY_SERVER} app_process / com.genymobile.scrcpy.Server {} \
         scid={scid_hex} log_level=info tunnel_forward=true \
         video=true video_codec={} video_bit_rate={} max_fps={} max_size={} display_id={} \
         audio={} audio_codec={} control=true send_device_meta=true send_frame_meta=true \
         stay_awake={} cleanup=true",
        opts.server_version,
        opts.video_codec.as_scrcpy_name(),
        opts.display_config.bitrate_bps,
        opts.display_config.max_fps,
        max_size,
        opts.display_id,
        opts.enable_audio,
        opts.audio_codec.as_scrcpy_name(),
        opts.stay_awake,
    );

    let server_shell = adb.spawn_shell_stream(serial, &cmd).await?;
    let socket_name = format!("scrcpy_{scid_hex}");

    // Retry connecting to the abstract socket while `app_process` initializes.
    let video_async = connect_with_retry(adb, serial, &socket_name, 40).await?;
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
