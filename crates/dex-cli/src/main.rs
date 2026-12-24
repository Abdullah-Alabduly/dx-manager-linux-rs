#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

//! `dx-manager` — Cross-platform ultra-lightweight Rust Control Center & CLI for Samsung DeX
//! and Android Desktop Mode, shipping with bundled `scrcpy` + `adb`.
//!
//! Invoking `dx-manager` with no subcommand opens the offline-first Control Center immediately
//! (zero dependency on `cwd`, shell `$PATH`, or a connected phone) and records all startup &
//! panic diagnostics to `~/.local/state/dx-manager/app.log` (Linux) or
//! `%LOCALAPPDATA%\dx-manager\app.log` (Windows).

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use dex_core::{
    sample_process_metrics, AppConfig, DisplayMode, HostMonitorInfo, KeyboardMode, MouseMode,
    VideoCodec,
};
use dex_transport::{
    probe_scrcpy_version, resolve_adb, AdbClient, SessionEventMsg, SessionSupervisor,
    VirtualDisplayManager, EMBEDDED_NATIVE_DEX_JAR,
};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "dx-manager",
    version,
    about = "Ultra-lightweight cross-platform Control Center for Samsung DeX & Android Desktop Mode",
    long_about = None
)]
struct Cli {
    /// Optional path to config.toml.
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    /// Enable verbose diagnostic logging (`RUST_LOG` overrides).
    #[arg(short, long, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliMode {
    NativeDex,
    VirtualDisplay,
    SingleApp,
    Mirror,
}

impl From<CliMode> for DisplayMode {
    fn from(m: CliMode) -> Self {
        match m {
            CliMode::NativeDex => Self::NativeDex,
            CliMode::VirtualDisplay => Self::VirtualDisplay,
            CliMode::SingleApp => Self::SingleApp,
            CliMode::Mirror => Self::Mirror,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliCodec {
    H264,
    H265,
    Av1,
}

impl From<CliCodec> for VideoCodec {
    fn from(c: CliCodec) -> Self {
        match c {
            CliCodec::H264 => Self::H264,
            CliCodec::H265 => Self::H265,
            CliCodec::Av1 => Self::Av1,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliMouse {
    Uhid,
    Sdk,
    Aoa,
}

impl From<CliMouse> for MouseMode {
    fn from(m: CliMouse) -> Self {
        match m {
            CliMouse::Uhid => Self::Uhid,
            CliMouse::Sdk => Self::Sdk,
            CliMouse::Aoa => Self::Aoa,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliKeyboard {
    Uhid,
    Sdk,
}

impl From<CliKeyboard> for KeyboardMode {
    fn from(k: CliKeyboard) -> Self {
        match k {
            CliKeyboard::Uhid => Self::Uhid,
            CliKeyboard::Sdk => Self::Sdk,
        }
    }
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Launch the offline-first cross-platform Control Center (default when no subcommand is given).
    Gui,

    /// Connect directly to a device from the terminal and launch Samsung DeX / Virtual Display.
    Connect {
        #[arg(short, long)]
        serial: Option<String>,
        #[arg(long)]
        preset: Option<String>,
        #[arg(long, value_enum)]
        mode: Option<CliMode>,
        #[arg(long)]
        width: Option<u32>,
        #[arg(long)]
        height: Option<u32>,
        #[arg(long)]
        dpi: Option<u32>,
        #[arg(long)]
        fps: Option<u32>,
        #[arg(long)]
        bitrate: Option<String>,
        #[arg(long, value_enum)]
        codec: Option<CliCodec>,
        #[arg(long, value_enum)]
        mouse: Option<CliMouse>,
        #[arg(long, value_enum)]
        keyboard: Option<CliKeyboard>,
        #[arg(long)]
        no_audio: bool,
        #[arg(long)]
        windowed: bool,
        #[arg(long)]
        fullscreen: bool,
        #[arg(long)]
        start_app: Option<String>,
    },

    /// List currently connected USB & Wi-Fi ADB devices.
    Devices {
        #[arg(long)]
        json: bool,
    },

    /// Inspect bundled/system scrcpy & adb, host monitor, config, log path, and idle CPU/RAM self-check.
    Doctor {
        /// Run a 1-second idle event-loop benchmark verifying <1% idle CPU & <35 MB RSS.
        #[arg(long)]
        self_check: bool,
        #[arg(long)]
        json: bool,
    },

    /// Enable Wireless ADB (TCP/IP) on a USB-connected phone and show its Wi-Fi IP.
    Tcpip {
        #[arg(short, long)]
        serial: Option<String>,
        #[arg(long, default_value_t = 5555)]
        port: u16,
    },

    /// Pair with Android 11+ Wireless Debugging (`host:port` + 6-digit code).
    Pair { endpoint: String, code: String },

    /// Connect to a Wireless ADB endpoint (`host:port`).
    WirelessConnect { endpoint: String },

    /// Clean up any stale `overlay_display_devices` state on a device.
    Cleanup {
        #[arg(short, long)]
        serial: Option<String>,
    },
}

/// On Windows release builds (`windows_subsystem = "windows"`), attach to the parent console
/// if invoked from PowerShell/cmd/CI so CLI output prints cleanly while desktop clicks stay silent.
#[cfg(target_os = "windows")]
fn attach_parent_console_if_cli() {
    if std::env::args_os().len() > 1 {
        const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
        extern "system" {
            fn AttachConsole(dw_process_id: u32) -> i32;
        }
        // SAFETY: Win32 `AttachConsole(ATTACH_PARENT_PROCESS)` is a standard process console query;
        // failure (e.g. no parent console) is harmless and ignored.
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn attach_parent_console_if_cli() {}

fn main() -> Result<()> {
    attach_parent_console_if_cli();
    let log_path = AppConfig::log_file_path();
    install_crash_and_startup_log(&log_path);

    let cli = Cli::parse();
    init_logging(cli.verbose);

    let exe_path = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "<unknown>".to_string());
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "<unknown>".to_string());
    append_app_log(
        &log_path,
        &format!(
            "STARTUP v{} exe={exe_path} cwd={cwd} cmd={:?}",
            env!("CARGO_PKG_VERSION"),
            cli.command
        ),
    );

    let cfg = match &cli.config {
        Some(path) => AppConfig::load_from(path)
            .with_context(|| format!("failed to load config from {}", path.display()))?,
        None => AppConfig::load_default(),
    };

    match cli.command.unwrap_or(Command::Gui) {
        Command::Gui => {
            let code = dex_ui::run_control_center(cfg);
            append_app_log(&log_path, &format!("GUI_EXIT code={code}"));
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        other => {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?;
            let res = rt.block_on(run_cli_command(other, cfg));
            if let Err(ref e) = res {
                append_app_log(&log_path, &format!("CLI_ERROR {e:#}"));
            }
            res
        }
    }
}

fn install_crash_and_startup_log(log_path: &Path) {
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let panic_path = log_path.to_path_buf();
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        append_app_log(&panic_path, &format!("PANIC {info}"));
        prev_hook(info);
    }));
}

fn append_app_log(path: &Path, line: &str) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "[{ts}] {line}");
    }
}

fn init_logging(verbose: bool) {
    let default_level = if verbose { "debug" } else { "info" };
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}

async fn run_cli_command(cmd: Command, mut cfg: AppConfig) -> Result<()> {
    let adb = AdbClient::default().with_custom_adb_path(Some(cfg.paths.adb_path.clone()));
    let monitor = HostMonitorInfo::detect_primary();

    match cmd {
        Command::Gui => unreachable!(),
        Command::Devices { json } => {
            adb.ensure_server_running().await?;
            let devices = adb.list_devices_enriched().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&devices)?);
            } else if devices.is_empty() {
                println!("No ADB devices connected.");
            } else {
                for d in devices {
                    println!(
                        "{:<24} {:<12} {}",
                        d.serial,
                        d.state.label(),
                        d.display_name()
                    );
                }
            }
            Ok(())
        }
        Command::Doctor { self_check, json } => {
            let scrcpy_probe = probe_scrcpy_version(Some(&cfg.paths.scrcpy_path)).await;
            let adb_resolved = resolve_adb(Some(&cfg.paths.adb_path));
            let cfg_path = AppConfig::default_path();
            let log_path = AppConfig::log_file_path();

            let (idle_cpu_pct, rss_mb) = if self_check {
                let before = sample_process_metrics();
                tokio::time::sleep(Duration::from_secs(1)).await;
                let after = sample_process_metrics();
                let delta_cpu_ms = (after.cpu_user_ms + after.cpu_sys_ms)
                    .saturating_sub(before.cpu_user_ms + before.cpu_sys_ms);
                let pct = (delta_cpu_ms as f32) / 10.0;
                (Some(pct), after.rss_mb)
            } else {
                (None, sample_process_metrics().rss_mb)
            };

            if json {
                let report = serde_json::json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "host_monitor": monitor,
                    "scrcpy": scrcpy_probe.as_ref().ok().map(|t| serde_json::json!({
                        "source": t.source.label(),
                        "path": t.path,
                        "server_path": t.server_path,
                        "version": t.version.to_string(),
                        "supports_new_display": t.version.supports_new_display(),
                        "supports_uhid": t.version.supports_uhid(),
                    })),
                    "scrcpy_error": scrcpy_probe.as_ref().err().map(ToString::to_string),
                    "adb": adb_resolved.as_ref().map(|a| serde_json::json!({
                        "source": a.source.label(),
                        "path": a.path,
                    })),
                    "config_path": cfg_path,
                    "log_path": log_path,
                    "embedded_native_dex_jar_bytes": EMBEDDED_NATIVE_DEX_JAR.len(),
                    "rss_mb": rss_mb,
                    "idle_cpu_pct": idle_cpu_pct,
                });
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("DX Manager v{} — System Doctor", env!("CARGO_PKG_VERSION"));
                println!("  host monitor:   {} ({})", monitor.label(), monitor.source);
                match &scrcpy_probe {
                    Ok(t) => println!(
                        "  scrcpy:         [{}] {} (v{}, new-display={}, uhid={})",
                        t.source.label(),
                        t.path.display(),
                        t.version,
                        t.version.supports_new_display(),
                        t.version.supports_uhid()
                    ),
                    Err(e) => println!("  scrcpy:         MISSING ({e})"),
                }
                match &adb_resolved {
                    Some(a) => println!(
                        "  adb:            [{}] {}",
                        a.source.label(),
                        a.path.display()
                    ),
                    None => println!("  adb:            NOT FOUND"),
                }
                println!("  config:         {}", cfg_path.display());
                println!("  app log:        {}", log_path.display());
                println!(
                    "  native-dex.jar: embedded ({} bytes)",
                    EMBEDDED_NATIVE_DEX_JAR.len()
                );
                if rss_mb > 0.0 {
                    println!("  memory (RSS):   {rss_mb:.2} MB (budget < 35 MB)");
                }
                if let Some(cpu) = idle_cpu_pct {
                    println!("  idle CPU (1s):  {cpu:.2}% (budget < 1.0%)");
                }
            }

            if let Some(cpu) = idle_cpu_pct {
                if cpu >= 1.0 {
                    bail!("idle CPU self-check exceeded 1.0% budget ({cpu:.2}%)");
                }
                if rss_mb >= 35.0 {
                    bail!("idle RSS self-check exceeded 35.0 MB budget ({rss_mb:.2} MB)");
                }
            }
            Ok(())
        }
        Command::Tcpip { serial, port } => {
            adb.ensure_server_running().await?;
            let dev = resolve_target_device(&adb, serial.as_deref()).await?;
            let wifi_ip = adb.detect_wifi_ip(&dev.serial).await;
            let resp = adb.enable_tcpip(&dev.serial, port).await?;
            println!("Enabled TCP/IP on {} (port {port}): {resp}", dev.serial);
            if let Some(ip) = wifi_ip {
                println!("Connect wirelessly with: dx-manager wireless-connect {ip}:{port}");
            }
            Ok(())
        }
        Command::Pair { endpoint, code } => {
            let resp = adb.pair_wireless(&endpoint, &code).await?;
            println!("{resp}");
            Ok(())
        }
        Command::WirelessConnect { endpoint } => {
            let resp = adb.connect_wireless(&endpoint).await?;
            println!("{resp}");
            Ok(())
        }
        Command::Cleanup { serial } => {
            adb.ensure_server_running().await?;
            let dev = resolve_target_device(&adb, serial.as_deref()).await?;
            let vdm = VirtualDisplayManager::new(adb.clone());
            let _ = vdm.release_overlay(&dev.serial).await;
            println!(
                "Cleaned up overlay_display_devices state on {}.",
                dev.serial
            );
            Ok(())
        }
        Command::Connect {
            serial,
            preset,
            mode,
            width,
            height,
            dpi,
            fps,
            bitrate,
            codec,
            mouse,
            keyboard,
            no_audio,
            windowed,
            fullscreen,
            start_app,
        } => {
            if let Some(name) = preset {
                if !cfg.apply_preset(&name) {
                    bail!("preset `{name}` not found in config");
                }
            }
            if let Some(m) = mode {
                cfg.session.mode = m.into();
            }
            if let Some(w) = width {
                cfg.session.auto_resolution = false;
                cfg.session.width = w;
            }
            if let Some(h) = height {
                cfg.session.auto_resolution = false;
                cfg.session.height = h;
            }
            if let Some(d) = dpi {
                cfg.session.auto_resolution = false;
                cfg.session.dpi = d;
            }
            if let Some(f) = fps {
                cfg.session.max_fps = f;
            }
            if let Some(b) = bitrate {
                cfg.session.bitrate = b;
            }
            if let Some(c) = codec {
                cfg.session.video_codec = c.into();
            }
            if let Some(m) = mouse {
                cfg.session.mouse_mode = m.into();
            }
            if let Some(k) = keyboard {
                cfg.session.keyboard_mode = k.into();
            }
            if no_audio {
                cfg.session.enable_audio = false;
            }
            if windowed {
                cfg.session.fullscreen = false;
            }
            if fullscreen {
                cfg.session.fullscreen = true;
            }
            if let Some(app) = start_app {
                cfg.session.start_app = app;
            }

            adb.ensure_server_running().await?;
            let dev = resolve_target_device(&adb, serial.as_deref()).await?;

            let (tx, rx) = async_channel::unbounded::<SessionEventMsg>();
            let supervisor = Arc::new(SessionSupervisor::new());
            let scrcpy_custom =
                (!cfg.paths.scrcpy_path.is_empty()).then_some(cfg.paths.scrcpy_path);
            let adb_custom = (!cfg.paths.adb_path.is_empty()).then_some(cfg.paths.adb_path);

            supervisor
                .start(
                    adb,
                    dev.serial.clone(),
                    dev.display_name(),
                    cfg.session,
                    monitor,
                    scrcpy_custom,
                    adb_custom,
                    tx,
                )
                .await?;

            loop {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {
                        println!("\nShutting down cleanly...");
                        supervisor.stop_and_wait().await;
                        break;
                    }
                    msg = rx.recv() => {
                        match msg {
                            Ok(SessionEventMsg::Log { level, message }) => {
                                println!("[{}] {message}", level.tag());
                            }
                            Ok(SessionEventMsg::StatusChanged { summary, .. }) => {
                                println!("[STATUS] {summary}");
                            }
                            Ok(SessionEventMsg::ErrorToast(err)) => {
                                eprintln!("[ERROR] {err}");
                            }
                            Ok(SessionEventMsg::SessionExited { .. }) | Err(_) => {
                                break;
                            }
                            Ok(SessionEventMsg::StateChanged(_)) => {}
                        }
                    }
                }
            }
            Ok(())
        }
    }
}

async fn resolve_target_device(
    adb: &AdbClient,
    serial: Option<&str>,
) -> Result<dex_transport::AdbDevice> {
    let devices = adb.list_devices_enriched().await?;
    if let Some(wanted) = serial {
        devices
            .into_iter()
            .find(|d| d.serial == wanted)
            .with_context(|| format!("device `{wanted}` not found in ADB"))
    } else {
        devices
            .into_iter()
            .find(|d| d.is_authorized())
            .context("no authorized ADB device found (plug in your phone and accept USB debugging)")
    }
}
