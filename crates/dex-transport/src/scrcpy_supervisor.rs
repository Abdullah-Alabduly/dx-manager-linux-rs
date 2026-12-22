//! Managed system `scrcpy` binary discovery, `--version` probing, Samsung Native DeX +
//! `scrcpy` orchestration, async stdout/stderr log streaming, and guaranteed zero-zombie teardown.

use crate::adb::{detect_adb_binary, find_in_path, AdbClient};
use crate::display::{NativeDexClient, NativeDexLaunchOptions};
use dex_core::{
    build_scrcpy_invocation, AppConfig, DexError, DisplayMode, Result, ScrcpyDisplayTarget,
    ScrcpyVersion, SessionSettings,
};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, Mutex};
use tracing::{info, warn};

/// Severity tag for structured diagnostics log lines streamed to the UI/CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

/// Real-time events emitted by [`SessionSupervisor`] to the event-driven GTK4 UI or CLI.
#[derive(Debug, Clone)]
pub enum SessionEventMsg {
    Log {
        level: LogLevel,
        message: String,
    },
    StatusChanged {
        running: bool,
        summary: String,
    },
    SessionExited {
        exit_code: Option<i32>,
        reason: String,
    },
}

/// Detected system `scrcpy` installation details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrcpyToolInfo {
    pub path: PathBuf,
    pub version: ScrcpyVersion,
}

/// Locate the system `scrcpy` binary via optional custom path, `PATH`, or standard Linux prefixes.
pub fn detect_scrcpy_binary(custom_path: Option<&str>) -> Option<PathBuf> {
    if let Some(custom) = custom_path {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(found) = find_in_path("scrcpy") {
        return Some(found);
    }
    for candidate in [
        "/usr/bin/scrcpy",
        "/usr/local/bin/scrcpy",
        "/snap/bin/scrcpy",
        "/var/lib/flatpak/exports/bin/scrcpy",
    ] {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Run `<scrcpy> --version` with a short timeout and parse its capabilities.
pub async fn probe_scrcpy_version(custom_path: Option<&str>) -> Result<ScrcpyToolInfo> {
    let path = detect_scrcpy_binary(custom_path).ok_or_else(|| {
        DexError::Config(
            "system `scrcpy` binary not found in PATH — install it (e.g. `sudo apt install scrcpy`) \
             or set a custom scrcpy path in Settings"
                .into(),
        )
    })?;

    let output = tokio::time::timeout(
        Duration::from_secs(4),
        Command::new(&path)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| DexError::Timeout(format!("`{} --version` timed out", path.display())))??;

    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let version = ScrcpyVersion::parse(&combined).unwrap_or_default();
    Ok(ScrcpyToolInfo { path, version })
}

struct RunningHandle {
    stop_tx: oneshot::Sender<()>,
    done_rx: oneshot::Receiver<()>,
}

/// Event-driven session supervisor owning the `scrcpy` child process and optional
/// `NativeDexClient` inside a single `tokio::select!` task — ZERO polling, ZERO zombies!
pub struct SessionSupervisor {
    running: Mutex<Option<RunningHandle>>,
}

impl Default for SessionSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionSupervisor {
    pub fn new() -> Self {
        Self {
            running: Mutex::new(None),
        }
    }

    pub async fn is_running(&self) -> bool {
        self.running.lock().await.is_some()
    }

    /// Launch Samsung Native DeX (when selected) and spawn system `scrcpy`, streaming all
    /// stdout/stderr lines asynchronously into `events`.
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        self: &Arc<Self>,
        adb: AdbClient,
        serial: String,
        device_label: String,
        settings: SessionSettings,
        custom_scrcpy_path: Option<String>,
        custom_adb_path: Option<String>,
        events: async_channel::Sender<SessionEventMsg>,
    ) -> Result<()> {
        // Ensure any prior session is fully stopped before launching a new one.
        self.stop_and_wait().await;
        adb.ensure_server_running().await?;

        let tool = probe_scrcpy_version(custom_scrcpy_path.as_deref()).await?;
        emit_log(
            &events,
            LogLevel::Info,
            format!(
                "[system] Detected scrcpy {} at {}",
                tool.version,
                tool.path.display()
            ),
        );

        let mut native_dex: Option<NativeDexClient> = None;
        let target = match settings.mode {
            DisplayMode::NativeDex => {
                emit_log(
                    &events,
                    LogLevel::Info,
                    format!(
                        "[native-dex] Starting Samsung Native DeX ({}×{} @ {} DPI) on {serial}...",
                        settings.width, settings.height, settings.dpi
                    ),
                );
                let disp_cfg = settings.to_display_config();
                let journal_dir = AppConfig::default_path()
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(std::env::temp_dir)
                    .join("journals");
                let opts = NativeDexLaunchOptions {
                    custom_jar_path: None,
                    journal_dir,
                    stay_awake: settings.stay_awake,
                    restore_stay_awake: true,
                    keep_bluetooth_audio: settings.keep_bluetooth_audio,
                };
                match NativeDexClient::start(&adb, &serial, &disp_cfg, &opts).await {
                    Ok(client) => {
                        let ready = client.ready();
                        client.set_viewer_active(true, settings.stay_awake);
                        emit_log(
                            &events,
                            LogLevel::Info,
                            format!(
                                "[native-dex] Samsung DeX active on display_id={} ({}×{} @ {} DPI, helper pid={})",
                                ready.display_id, ready.width, ready.height, ready.dpi, ready.helper_pid
                            ),
                        );
                        native_dex = Some(client);
                        ScrcpyDisplayTarget::ExistingDisplay(ready.display_id)
                    }
                    Err(e) => {
                        if tool.version.supports_new_display() {
                            emit_log(
                                &events,
                                LogLevel::Warn,
                                format!(
                                    "[native-dex] Native DeX failed ({e}); falling back to Android Virtual Display (--new-display)"
                                ),
                            );
                            ScrcpyDisplayTarget::NewVirtualDisplay {
                                width: settings.width,
                                height: settings.height,
                                dpi: settings.dpi,
                            }
                        } else {
                            return Err(e);
                        }
                    }
                }
            }
            DisplayMode::VirtualDisplay | DisplayMode::SingleApp => {
                ScrcpyDisplayTarget::NewVirtualDisplay {
                    width: settings.width,
                    height: settings.height,
                    dpi: settings.dpi,
                }
            }
            DisplayMode::Mirror => ScrcpyDisplayTarget::PrimaryMirror,
        };

        let invocation =
            build_scrcpy_invocation(&serial, &device_label, &settings, &target, &tool.version)?;
        for w in &invocation.warnings {
            emit_log(&events, LogLevel::Warn, format!("[scrcpy] {w}"));
        }

        emit_log(
            &events,
            LogLevel::Info,
            format!(
                "[scrcpy] Launch: {} {}",
                tool.path.display(),
                invocation.args.join(" ")
            ),
        );

        let mut cmd = Command::new(&tool.path);
        cmd.args(&invocation.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(adb_bin) = detect_adb_binary(custom_adb_path.as_deref()) {
            cmd.env("ADB", adb_bin);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                if let Some(mut dex) = native_dex.take() {
                    let _ = dex.stop().await;
                }
                return Err(DexError::Transport(format!(
                    "failed to spawn `{}`: {e}",
                    tool.path.display()
                )));
            }
        };

        let pid = child.id();
        info!(
            "scrcpy launched (pid={:?}, mode={:?}, target={:?})",
            pid, settings.mode, target
        );

        if let Some(stdout) = child.stdout.take() {
            let ev = events.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        emit_log(&ev, LogLevel::Info, format!("[scrcpy] {line}"));
                    }
                }
            });
        }
        if let Some(stderr) = child.stderr.take() {
            let ev = events.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        let lvl = if line.contains("ERROR:") || line.contains("FATAL:") {
                            LogLevel::Error
                        } else if line.contains("WARN:") {
                            LogLevel::Warn
                        } else {
                            LogLevel::Info
                        };
                        emit_log(&ev, lvl, format!("[scrcpy] {line}"));
                    }
                }
            });
        }

        let summary = match target {
            ScrcpyDisplayTarget::ExistingDisplay(id) => format!(
                "Connected — {device_label} • Samsung DeX (display #{id}, {}×{} @ {} FPS)",
                settings.width, settings.height, settings.max_fps
            ),
            ScrcpyDisplayTarget::NewVirtualDisplay { width, height, dpi } => format!(
                "Connected — {device_label} • Virtual Display ({width}×{height}/{dpi} @ {} FPS)",
                settings.max_fps
            ),
            ScrcpyDisplayTarget::PrimaryMirror => format!(
                "Connected — {device_label} • Mirror (@ {} FPS)",
                settings.max_fps
            ),
        };

        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let (done_tx, done_rx) = oneshot::channel::<()>();
        {
            let mut guard = self.running.lock().await;
            *guard = Some(RunningHandle { stop_tx, done_rx });
        }

        let _ = events
            .send(SessionEventMsg::StatusChanged {
                running: true,
                summary,
            })
            .await;

        let supervisor = Arc::clone(self);
        tokio::spawn(async move {
            let mut exit_code = None;
            let reason;

            tokio::select! {
                res = child.wait() => {
                    match res {
                        Ok(status) => {
                            exit_code = status.code();
                            reason = if status.success() {
                                "scrcpy window closed".to_string()
                            } else {
                                format!("scrcpy exited with {status}")
                            };
                        }
                        Err(e) => {
                            reason = format!("scrcpy wait error: {e}");
                        }
                    }
                }
                _ = stop_rx => {
                    terminate_child_gracefully(&mut child).await;
                    reason = "Disconnected by user".to_string();
                }
            }

            if let Some(mut dex) = native_dex.take() {
                emit_log(
                    &events,
                    LogLevel::Info,
                    format!(
                        "[native-dex] Tearing down Samsung DeX display #{} cleanly...",
                        dex.ready().display_id
                    ),
                );
                let _ = dex.stop().await;
            }

            {
                let mut guard = supervisor.running.lock().await;
                *guard = None;
            }

            emit_log(&events, LogLevel::Info, format!("[session] {reason}"));
            let _ = events
                .send(SessionEventMsg::StatusChanged {
                    running: false,
                    summary: "Disconnected".to_string(),
                })
                .await;
            let _ = events
                .send(SessionEventMsg::SessionExited { exit_code, reason })
                .await;
            let _ = done_tx.send(());
        });

        Ok(())
    }

    /// Request graceful stop and wait up to 3 seconds for `scrcpy` + Native DeX teardown to finish.
    pub async fn stop_and_wait(&self) {
        let handle = self.running.lock().await.take();
        if let Some(h) = handle {
            let _ = h.stop_tx.send(());
            let _ = tokio::time::timeout(Duration::from_secs(3), h.done_rx).await;
        }
    }
}

/// Send `SIGTERM` to our spawned child, wait up to 800 ms for graceful exit, then `SIGKILL`.
async fn terminate_child_gracefully(child: &mut Child) {
    if let Some(pid) = child.id() {
        if let Ok(raw_pid) = i32::try_from(pid) {
            // SAFETY: `libc::kill` sends SIGTERM to our own child PID returned by `Child::id()`.
            unsafe {
                libc::kill(raw_pid, libc::SIGTERM);
            }
        }
    }
    match tokio::time::timeout(Duration::from_millis(800), child.wait()).await {
        Ok(Ok(_)) => return,
        Ok(Err(e)) => warn!("waiting for scrcpy after SIGTERM failed: {e}"),
        Err(_) => warn!("scrcpy did not exit within 800ms after SIGTERM; sending SIGKILL"),
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

fn emit_log(tx: &async_channel::Sender<SessionEventMsg>, level: LogLevel, msg: impl Into<String>) {
    let _ = tx.try_send(SessionEventMsg::Log {
        level,
        message: msg.into(),
    });
}

/// Format an optional tool path cleanly for diagnostics displays.
pub fn format_tool_status(path: Option<&Path>, version: Option<&ScrcpyVersion>) -> String {
    match (path, version) {
        (Some(p), Some(v)) => format!("{} — scrcpy {v}", p.display()),
        (Some(p), None) => p.display().to_string(),
        (None, _) => "Not found in PATH".to_string(),
    }
}
