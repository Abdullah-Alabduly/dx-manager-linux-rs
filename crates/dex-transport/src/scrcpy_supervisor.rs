//! Cross-platform bundled & system `scrcpy` binary discovery, `--version` probing,
//! Samsung Native DeX + `scrcpy` orchestration, and a strictly non-blocking asynchronous
//! [`SessionActorHandle`] that eliminates mode-switching freezes, pipe deadlocks, and zombie processes.

use crate::adb::AdbClient;
use crate::bundled::{
    configure_background_command, resolve_adb, resolve_scrcpy, ResolvedTool, ToolSource,
};
use crate::display::{NativeDexClient, NativeDexLaunchOptions};
use dex_core::{
    build_scrcpy_invocation, AppConfig, ControllerState, DexError, DisplayMode, HostMonitorInfo,
    Result, ScrcpyDisplayTarget, ScrcpyVersion, SessionSettings,
};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, Mutex};
use tokio::task::JoinHandle;
use tracing::info;

/// Strict graceful-shutdown window before escalating to forced process kill (1.5s).
const GRACEFUL_STOP_TIMEOUT: Duration = Duration::from_millis(1500);
/// Bounded Native DeX stop timeout during teardown/switching so an unresponsive phone never hangs the UI.
const NATIVE_DEX_STOP_TIMEOUT: Duration = Duration::from_millis(2500);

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

/// Real-time events emitted by the session supervisor/actor to the reactive UI or CLI.
#[derive(Debug, Clone)]
pub enum SessionEventMsg {
    Log {
        level: LogLevel,
        message: String,
    },
    StateChanged(ControllerState),
    StatusChanged {
        running: bool,
        summary: String,
    },
    SessionExited {
        exit_code: Option<i32>,
        reason: String,
    },
    ErrorToast(String),
}

/// Detected `scrcpy` installation details (bundled, custom, or system).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrcpyToolInfo {
    pub path: PathBuf,
    pub source: ToolSource,
    pub server_path: Option<PathBuf>,
    pub version: ScrcpyVersion,
}

/// Locate the `scrcpy` binary via custom path -> bundled runtime -> system `PATH`.
pub fn detect_scrcpy_binary(custom_path: Option<&str>) -> Option<PathBuf> {
    resolve_scrcpy(custom_path).map(|t| t.path)
}

/// Run `<scrcpy> --version` with a short timeout and parse its capabilities.
pub async fn probe_scrcpy_version(custom_path: Option<&str>) -> Result<ScrcpyToolInfo> {
    let resolved: ResolvedTool = resolve_scrcpy(custom_path).ok_or_else(|| {
        DexError::Config(
            "scrcpy runtime not found (neither bundled nor in PATH) — reinstall package or set a custom path in Settings"
                .into(),
        )
    })?;

    let mut cmd = Command::new(&resolved.path);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_background_command(&mut cmd);

    let output = tokio::time::timeout(Duration::from_secs(4), cmd.output())
        .await
        .map_err(|_| {
            DexError::Timeout(format!("`{} --version` timed out", resolved.path.display()))
        })??;

    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let version = ScrcpyVersion::parse(&combined).unwrap_or_default();
    Ok(ScrcpyToolInfo {
        path: resolved.path,
        source: resolved.source,
        server_path: resolved.server_path,
        version,
    })
}

/// Commands dispatched asynchronously from the UI thread to the background session actor
/// (ZERO blocking I/O or mutex locks ever touch the UI thread!).
#[derive(Debug, Clone)]
pub enum SessionCommand {
    Connect {
        adb: AdbClient,
        serial: String,
        device_label: String,
        settings: SessionSettings,
        monitor: HostMonitorInfo,
        custom_scrcpy_path: Option<String>,
        custom_adb_path: Option<String>,
    },
    /// Smoothly tear down the active stream (1.5s graceful timeout -> forced kill -> reap)
    /// and launch the newly selected mode/settings while keeping the UI 100% responsive.
    SwitchMode {
        adb: AdbClient,
        serial: String,
        device_label: String,
        settings: SessionSettings,
        monitor: HostMonitorInfo,
        custom_scrcpy_path: Option<String>,
        custom_adb_path: Option<String>,
    },
    Disconnect,
    Shutdown,
}

struct RunningChild {
    serial: String,
    mode: DisplayMode,
    child: Child,
    native_dex: Option<NativeDexClient>,
    stdout_task: Option<JoinHandle<()>>,
    stderr_task: Option<JoinHandle<()>>,
}

impl RunningChild {
    /// Cleanly abort pipe readers, send graceful SIGTERM (1.5s timeout -> SIGKILL), reap child
    /// (zero zombies), and tear down Native DeX with a bounded timeout.
    async fn teardown(mut self, events: &async_channel::Sender<SessionEventMsg>) {
        // Abort pipe drainers first so closed pipes never deadlock child termination.
        if let Some(h) = self.stdout_task.take() {
            h.abort();
        }
        if let Some(h) = self.stderr_task.take() {
            h.abort();
        }

        terminate_child_gracefully(&mut self.child).await;

        if let Some(mut dex) = self.native_dex.take() {
            let disp_id = dex.ready().display_id;
            emit_log(
                events,
                LogLevel::Info,
                format!("[native-dex] Tearing down Samsung DeX display #{disp_id}..."),
            );
            match tokio::time::timeout(NATIVE_DEX_STOP_TIMEOUT, dex.stop()).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => {
                    emit_log(
                        events,
                        LogLevel::Warn,
                        format!("[native-dex] Stop warning: {e}"),
                    );
                }
                Err(_) => {
                    emit_log(
                        events,
                        LogLevel::Warn,
                        "[native-dex] Stop timed out after 2.5s; proceeding cleanly".to_string(),
                    );
                }
            }
        }
    }
}

/// Non-blocking handle to the background Session Actor task.
/// Safe to clone and call `try_send` / `send` directly from the UI thread without ever blocking.
#[derive(Clone)]
pub struct SessionActorHandle {
    cmd_tx: async_channel::Sender<SessionCommand>,
}

impl SessionActorHandle {
    /// Spawn the background Session Actor on the current Tokio runtime.
    pub fn spawn(events: async_channel::Sender<SessionEventMsg>) -> Self {
        let (cmd_tx, cmd_rx) = async_channel::unbounded::<SessionCommand>();
        tokio::spawn(run_session_actor(cmd_rx, events));
        Self { cmd_tx }
    }

    /// Enqueue a command without blocking the caller.
    pub fn send(&self, cmd: SessionCommand) {
        let _ = self.cmd_tx.try_send(cmd);
    }

    pub fn disconnect(&self) {
        self.send(SessionCommand::Disconnect);
    }

    pub fn shutdown(&self) {
        self.send(SessionCommand::Shutdown);
    }
}

async fn run_session_actor(
    cmd_rx: async_channel::Receiver<SessionCommand>,
    events: async_channel::Sender<SessionEventMsg>,
) {
    let mut active: Option<RunningChild> = None;

    loop {
        if let Some(mut running) = active.take() {
            // Concurrently await either a user command (SwitchMode / Disconnect / Shutdown)
            // OR spontaneous `scrcpy` window exit — ZERO polling!
            tokio::select! {
                biased;
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Ok(SessionCommand::Disconnect) => {
                            let serial = running.serial.clone();
                            emit_state(&events, ControllerState::Disconnecting { serial });
                            running.teardown(&events).await;
                            emit_log(&events, LogLevel::Info, "[session] Disconnected by user");
                            emit_disconnected(&events, None, "Disconnected by user");
                        }
                        Ok(SessionCommand::Shutdown) | Err(_) => {
                            running.teardown(&events).await;
                            break;
                        }
                        Ok(cmd @ (SessionCommand::Connect { .. } | SessionCommand::SwitchMode { .. })) => {
                            // Coalesce rapid mode switches: drain any newer queued commands so
                            // rapid clicking never creates a backlog of stale launches!
                            let latest = drain_to_latest_command(cmd, &cmd_rx);
                            match latest {
                                SessionCommand::Disconnect => {
                                    let serial = running.serial.clone();
                                    emit_state(&events, ControllerState::Disconnecting { serial });
                                    running.teardown(&events).await;
                                    emit_disconnected(&events, None, "Disconnected by user");
                                }
                                SessionCommand::Shutdown => {
                                    running.teardown(&events).await;
                                    break;
                                }
                                SessionCommand::Connect {
                                    adb,
                                    serial,
                                    device_label,
                                    settings,
                                    monitor,
                                    custom_scrcpy_path,
                                    custom_adb_path,
                                }
                                | SessionCommand::SwitchMode {
                                    adb,
                                    serial,
                                    device_label,
                                    settings,
                                    monitor,
                                    custom_scrcpy_path,
                                    custom_adb_path,
                                } => {
                                    let from_mode = running.mode;
                                    let to_mode = settings.mode;
                                    emit_state(
                                        &events,
                                        ControllerState::Switching {
                                            serial: serial.clone(),
                                            from_mode,
                                            to_mode,
                                        },
                                    );
                                    emit_log(
                                        &events,
                                        LogLevel::Info,
                                        format!(
                                            "[session] Switching mode: {} -> {}...",
                                            from_mode.short_label(),
                                            to_mode.short_label()
                                        ),
                                    );
                                    running.teardown(&events).await;

                                    // Check once more if user clicked Disconnect or another mode during teardown!
                                    if let Ok(newer) = cmd_rx.try_recv() {
                                        let coalesced = drain_to_latest_command(newer, &cmd_rx);
                                        match coalesced {
                                            SessionCommand::Disconnect => {
                                                emit_disconnected(&events, None, "Disconnected");
                                                continue;
                                            }
                                            SessionCommand::Shutdown => break,
                                            SessionCommand::Connect {
                                                adb,
                                                serial,
                                                device_label,
                                                settings,
                                                monitor,
                                                custom_scrcpy_path,
                                                custom_adb_path,
                                            }
                                            | SessionCommand::SwitchMode {
                                                adb,
                                                serial,
                                                device_label,
                                                settings,
                                                monitor,
                                                custom_scrcpy_path,
                                                custom_adb_path,
                                            } => {
                                                active = launch_child(
                                                    &adb,
                                                    serial,
                                                    device_label,
                                                    settings,
                                                    monitor,
                                                    custom_scrcpy_path,
                                                    custom_adb_path,
                                                    &events,
                                                )
                                                .await;
                                                continue;
                                            }
                                        }
                                    }

                                    active = launch_child(
                                        &adb,
                                        serial,
                                        device_label,
                                        settings,
                                        monitor,
                                        custom_scrcpy_path,
                                        custom_adb_path,
                                        &events,
                                    )
                                    .await;
                                }
                            }
                        }
                    }
                }
                wait_res = running.child.wait() => {
                    let (exit_code, reason) = match wait_res {
                        Ok(status) => {
                            let msg = if status.success() {
                                "scrcpy window closed".to_string()
                            } else {
                                format!("scrcpy exited with {status}")
                            };
                            (status.code(), msg)
                        }
                        Err(e) => (None, format!("scrcpy wait error: {e}")),
                    };
                    if let Some(h) = running.stdout_task.take() {
                        h.abort();
                    }
                    if let Some(h) = running.stderr_task.take() {
                        h.abort();
                    }
                    if let Some(mut dex) = running.native_dex.take() {
                        let _ = tokio::time::timeout(NATIVE_DEX_STOP_TIMEOUT, dex.stop()).await;
                    }
                    emit_log(&events, LogLevel::Info, format!("[session] {reason}"));
                    emit_disconnected(&events, exit_code, &reason);
                }
            }
        } else {
            // Idle: sleep cleanly awaiting the next command (0.0% CPU!)
            let Ok(cmd) = cmd_rx.recv().await else {
                break;
            };
            let latest = drain_to_latest_command(cmd, &cmd_rx);
            match latest {
                SessionCommand::Disconnect => {
                    emit_disconnected(&events, None, "Disconnected");
                }
                SessionCommand::Shutdown => break,
                SessionCommand::Connect {
                    adb,
                    serial,
                    device_label,
                    settings,
                    monitor,
                    custom_scrcpy_path,
                    custom_adb_path,
                }
                | SessionCommand::SwitchMode {
                    adb,
                    serial,
                    device_label,
                    settings,
                    monitor,
                    custom_scrcpy_path,
                    custom_adb_path,
                } => {
                    emit_state(
                        &events,
                        ControllerState::Connecting {
                            serial: serial.clone(),
                            mode: settings.mode,
                        },
                    );
                    active = launch_child(
                        &adb,
                        serial,
                        device_label,
                        settings,
                        monitor,
                        custom_scrcpy_path,
                        custom_adb_path,
                        &events,
                    )
                    .await;
                }
            }
        }
    }
}

fn drain_to_latest_command(
    mut current: SessionCommand,
    rx: &async_channel::Receiver<SessionCommand>,
) -> SessionCommand {
    while let Ok(next) = rx.try_recv() {
        current = next;
        if matches!(current, SessionCommand::Shutdown) {
            break;
        }
    }
    current
}

#[allow(clippy::too_many_arguments)]
async fn launch_child(
    adb: &AdbClient,
    serial: String,
    device_label: String,
    settings: SessionSettings,
    monitor: HostMonitorInfo,
    custom_scrcpy_path: Option<String>,
    custom_adb_path: Option<String>,
    events: &async_channel::Sender<SessionEventMsg>,
) -> Option<RunningChild> {
    match launch_child_inner(
        adb,
        &serial,
        &device_label,
        &settings,
        &monitor,
        custom_scrcpy_path.as_deref(),
        custom_adb_path.as_deref(),
        events,
    )
    .await
    {
        Ok((running, state)) => {
            emit_state(events, state);
            Some(running)
        }
        Err(e) => {
            let msg = format!("{e}");
            emit_log(events, LogLevel::Error, format!("[launch] {msg}"));
            let _ = events.try_send(SessionEventMsg::ErrorToast(msg.clone()));
            emit_disconnected(events, None, &format!("Launch failed: {msg}"));
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn launch_child_inner(
    adb: &AdbClient,
    serial: &str,
    device_label: &str,
    settings: &SessionSettings,
    monitor: &HostMonitorInfo,
    custom_scrcpy_path: Option<&str>,
    custom_adb_path: Option<&str>,
    events: &async_channel::Sender<SessionEventMsg>,
) -> Result<(RunningChild, ControllerState)> {
    adb.ensure_server_running().await?;

    let tool = probe_scrcpy_version(custom_scrcpy_path).await?;
    emit_log(
        events,
        LogLevel::Info,
        format!(
            "[runtime] Using {} scrcpy {} at {}",
            tool.source.label(),
            tool.version,
            tool.path.display()
        ),
    );

    let (eff_w, eff_h, eff_dpi) = settings.resolved_geometry(monitor);
    let mut native_dex: Option<NativeDexClient> = None;

    let target = match settings.mode {
        DisplayMode::NativeDex => {
            emit_log(
                events,
                LogLevel::Info,
                format!(
                    "[native-dex] Starting Samsung Native DeX ({eff_w}×{eff_h} @ {eff_dpi} DPI) on {serial}..."
                ),
            );
            let disp_cfg = settings.to_display_config(monitor);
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
            match NativeDexClient::start(adb, serial, &disp_cfg, &opts).await {
                Ok(client) => {
                    let ready = client.ready();
                    client.set_viewer_active(true, settings.stay_awake);
                    emit_log(
                        events,
                        LogLevel::Info,
                        format!(
                            "[native-dex] Samsung DeX ready on display_id={} ({}×{} @ {} DPI, helper pid={})",
                            ready.display_id, ready.width, ready.height, ready.dpi, ready.helper_pid
                        ),
                    );
                    native_dex = Some(client);
                    ScrcpyDisplayTarget::ExistingDisplay(ready.display_id)
                }
                Err(e) => {
                    if tool.version.supports_new_display() {
                        emit_log(
                            events,
                            LogLevel::Warn,
                            format!(
                                "[native-dex] Native DeX unavailable ({e}); falling back to Android Desktop (--new-display)"
                            ),
                        );
                        ScrcpyDisplayTarget::NewVirtualDisplay {
                            width: eff_w,
                            height: eff_h,
                            dpi: eff_dpi,
                        }
                    } else {
                        return Err(e);
                    }
                }
            }
        }
        DisplayMode::VirtualDisplay | DisplayMode::SingleApp => {
            ScrcpyDisplayTarget::NewVirtualDisplay {
                width: eff_w,
                height: eff_h,
                dpi: eff_dpi,
            }
        }
        DisplayMode::Mirror => ScrcpyDisplayTarget::PrimaryMirror,
    };

    let invocation =
        build_scrcpy_invocation(serial, device_label, settings, &target, &tool.version)?;
    for w in &invocation.warnings {
        emit_log(events, LogLevel::Warn, format!("[scrcpy] {w}"));
    }

    emit_log(
        events,
        LogLevel::Info,
        format!(
            "[scrcpy] Spawn: {} {}",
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

    // Ensure `scrcpy` finds its sibling `scrcpy-server` and `adb` regardless of `cwd` or `$PATH`!
    if let Some(parent) = tool.path.parent() {
        cmd.current_dir(parent);
    }
    if let Some(server) = &tool.server_path {
        cmd.env("SCRCPY_SERVER_PATH", server);
    }
    if let Some(adb_tool) = resolve_adb(custom_adb_path) {
        cmd.env("ADB", adb_tool.path);
    }
    configure_background_command(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            if let Some(mut dex) = native_dex.take() {
                let _ = tokio::time::timeout(NATIVE_DEX_STOP_TIMEOUT, dex.stop()).await;
            }
            return Err(DexError::Transport(format!(
                "failed to spawn `{}`: {e}",
                tool.path.display()
            )));
        }
    };

    info!(
        "scrcpy launched (pid={:?}, mode={:?}, target={:?})",
        child.id(),
        settings.mode,
        target
    );

    let stdout_task = child.stdout.take().map(|stdout| {
        let ev = events.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    emit_log(&ev, LogLevel::Info, format!("[scrcpy] {line}"));
                }
            }
        })
    });

    let stderr_task = child.stderr.take().map(|stderr| {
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
        })
    });

    let (display_id, summary) = match target {
        ScrcpyDisplayTarget::ExistingDisplay(id) => (
            Some(id),
            format!(
                "Connected — {device_label} • Samsung DeX (display #{id}, {eff_w}×{eff_h} @ {} FPS)",
                settings.max_fps
            ),
        ),
        ScrcpyDisplayTarget::NewVirtualDisplay { width, height, dpi } => (
            None,
            format!(
                "Connected — {device_label} • Android Desktop ({width}×{height}/{dpi} @ {} FPS)",
                settings.max_fps
            ),
        ),
        ScrcpyDisplayTarget::PrimaryMirror => (
            None,
            format!(
                "Connected — {device_label} • Mirror (@ {} FPS)",
                settings.max_fps
            ),
        ),
    };

    let state = ControllerState::Connected {
        serial: serial.to_string(),
        mode: settings.mode,
        display_id,
        summary,
    };

    let running = RunningChild {
        serial: serial.to_string(),
        mode: settings.mode,
        child,
        native_dex,
        stdout_task,
        stderr_task,
    };

    Ok((running, state))
}

/// Legacy thin wrapper retained for CLI `dx-manager connect` single-session runs.
pub struct SessionSupervisor {
    actor: Mutex<Option<(SessionActorHandle, oneshot::Sender<()>)>>,
}

impl Default for SessionSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionSupervisor {
    pub fn new() -> Self {
        Self {
            actor: Mutex::new(None),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        self: &Arc<Self>,
        adb: AdbClient,
        serial: String,
        device_label: String,
        settings: SessionSettings,
        monitor: HostMonitorInfo,
        custom_scrcpy_path: Option<String>,
        custom_adb_path: Option<String>,
        events: async_channel::Sender<SessionEventMsg>,
    ) -> Result<()> {
        let handle = SessionActorHandle::spawn(events);
        handle.send(SessionCommand::Connect {
            adb,
            serial,
            device_label,
            settings,
            monitor,
            custom_scrcpy_path,
            custom_adb_path,
        });
        let (tx, _rx) = oneshot::channel();
        *self.actor.lock().await = Some((handle, tx));
        Ok(())
    }

    pub async fn stop_and_wait(&self) {
        if let Some((handle, _)) = self.actor.lock().await.take() {
            handle.shutdown();
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

/// Cross-platform graceful termination (SIGTERM on Unix with 1.5s timeout -> SIGKILL + wait reap).
async fn terminate_child_gracefully(child: &mut Child) {
    #[cfg(unix)]
    {
        if let Some(pid) = child.id() {
            if let Ok(raw_pid) = i32::try_from(pid) {
                // SAFETY: `libc::kill` sends SIGTERM strictly to our own spawned child process PID.
                unsafe {
                    libc::kill(raw_pid, libc::SIGTERM);
                }
            }
        }
        match tokio::time::timeout(GRACEFUL_STOP_TIMEOUT, child.wait()).await {
            Ok(Ok(_)) => return,
            Ok(Err(e)) => tracing::warn!("waiting for scrcpy after SIGTERM failed: {e}"),
            Err(_) => {
                tracing::warn!(
                    "scrcpy did not exit within 1.5s after SIGTERM; escalating to SIGKILL"
                )
            }
        }
    }

    // Windows (and Unix escalation after 1.5s timeout): force kill & ALWAYS reap via wait().
    let _ = child.kill().await;
    let _ = tokio::time::timeout(GRACEFUL_STOP_TIMEOUT, child.wait()).await;
}

fn emit_log(tx: &async_channel::Sender<SessionEventMsg>, level: LogLevel, msg: impl Into<String>) {
    let _ = tx.try_send(SessionEventMsg::Log {
        level,
        message: msg.into(),
    });
}

fn emit_state(tx: &async_channel::Sender<SessionEventMsg>, state: ControllerState) {
    let running = state.is_connected();
    let summary = state.status_text();
    let _ = tx.try_send(SessionEventMsg::StateChanged(state));
    let _ = tx.try_send(SessionEventMsg::StatusChanged { running, summary });
}

fn emit_disconnected(
    tx: &async_channel::Sender<SessionEventMsg>,
    exit_code: Option<i32>,
    reason: &str,
) {
    emit_state(tx, ControllerState::Disconnected);
    let _ = tx.try_send(SessionEventMsg::SessionExited {
        exit_code,
        reason: reason.to_string(),
    });
}

/// Format an optional resolved tool cleanly for Diagnostics & Settings display.
pub fn format_tool_status(
    path: Option<&Path>,
    source: Option<ToolSource>,
    version: Option<&ScrcpyVersion>,
) -> String {
    match (path, source, version) {
        (Some(p), Some(src), Some(v)) => {
            format!("[{}] {} — scrcpy {v}", src.label(), p.display())
        }
        (Some(p), Some(src), None) => format!("[{}] {}", src.label(), p.display()),
        (Some(p), None, Some(v)) => format!("{} — scrcpy {v}", p.display()),
        (Some(p), None, None) => p.display().to_string(),
        (None, _, _) => "Not found".to_string(),
    }
}
