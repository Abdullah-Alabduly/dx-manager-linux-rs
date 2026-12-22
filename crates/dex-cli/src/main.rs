mod benchmark;
mod config;
mod session;

use crate::benchmark::{detect_display_server, run_benchmark};
use crate::config::AppConfig;
use crate::session::run_live_session;
use clap::{Parser, Subcommand};
use dex_audio::probe_pipewire;
use dex_core::protocol::scrcpy::{AudioCodec, VideoCodec};
use dex_core::DisplayMode;
use dex_input::plan_dropped_path;
use dex_media::probe_hardware_decoders;
use dex_render::probe_vulkan_adapter;
use dex_transport::{discover_usb_android_devices, AdbClient, VirtualDisplayManager};
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "dx-manager",
    version,
    about = "100% Native Linux Rust rebuild of DX-Manager for Samsung DeX & Android Desktop Mode"
)]
struct Cli {
    /// Path to custom TOML configuration file.
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    /// Target Android device serial (USB or host:port).
    #[arg(short, long, global = true)]
    serial: Option<String>,

    /// Run end-to-end native Linux GPU/codec/audio/IME pipeline diagnostics benchmark.
    #[arg(long)]
    benchmark: bool,

    /// Emit machine-readable JSON output (for `--benchmark` and `doctor`).
    #[arg(long, global = true)]
    json: bool,

    /// Benchmark / virtual display resolution (e.g. `1920x1080`, `2560x1440`).
    #[arg(long, default_value = "1920x1080", global = true)]
    resolution: String,

    /// Benchmark frame count.
    #[arg(long, default_value_t = 120)]
    frames: u32,

    /// Virtual display DPI.
    #[arg(long, global = true)]
    dpi: Option<u32>,

    /// Max frame rate cap (30, 60, or 120).
    #[arg(long, global = true)]
    fps: Option<u32>,

    /// Video codec (`h264`, `h265`, `av1`).
    #[arg(long, global = true)]
    codec: Option<String>,

    /// Hardware decoder backend (`auto`, `vaapi`, `nvdec`, `software`).
    #[arg(long, global = true)]
    decoder: Option<String>,

    /// Disable PipeWire audio forwarding.
    #[arg(long, global = true)]
    no_audio: bool,

    /// Start with performance HUD hidden (toggle anytime with Alt+I).
    #[arg(long, global = true)]
    no_hud: bool,

    /// Start window in borderless fullscreen (toggle with Alt+F / F11).
    #[arg(long, global = true)]
    fullscreen: bool,

    /// Explicit path to `scrcpy-server` binary.
    #[arg(long, global = true)]
    scrcpy_server: Option<PathBuf>,

    /// Explicit path to `dxm-native-dex.jar` for Samsung Native DeX.
    #[arg(long, global = true)]
    native_dex_jar: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Launch Samsung Native DeX (with automatic fallback to Android Desktop Mode virtual display).
    Dex {
        /// Force Android Virtual Display instead of Samsung Native DeX helper.
        #[arg(long)]
        virtual_display: bool,
    },
    /// Mirror the phone's primary display (display 0).
    Mirror,
    /// List connected Android devices discovered via pure-Rust `nusb` USB and ADB sockets.
    Devices,
    /// Check Linux environment readiness (Vulkan, VA-API/NVDEC, PipeWire, Wayland/X11, udev, ADB).
    Doctor,
    /// Pair with Android 11+ Wireless Debugging (`dx-manager pair 192.168.1.10:37123 123456`).
    Pair { endpoint: String, code: String },
    /// Connect to a wireless ADB endpoint (`dx-manager connect 192.168.1.10:5555`).
    Connect { endpoint: String },
    /// Switch a USB-connected phone to TCP/IP wireless ADB mode on port 5555.
    Tcpip {
        #[arg(default_value_t = 5555)]
        port: u16,
    },
    /// Push a local file or folder recursively to the phone via native ADB sync protocol.
    Push {
        local_path: PathBuf,
        #[arg(long, default_value = "/sdcard/Download/")]
        remote: String,
    },
    /// Remove stale `overlay_display_devices` virtual displays from the phone.
    Cleanup,
    /// Inspect or initialize the TOML configuration file.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
}

#[derive(Debug, Subcommand)]
enum ConfigAction {
    Init,
    Show,
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let cli = Cli::parse();
    let (res_w, res_h) = parse_resolution(&cli.resolution)?;

    if cli.benchmark {
        return run_benchmark(res_w, res_h, cli.frames, cli.json);
    }

    let mut cfg = AppConfig::load(cli.config.as_deref())?;
    cfg.display.width = res_w;
    cfg.display.height = res_h;
    if let Some(dpi) = cli.dpi {
        cfg.display.dpi = dpi;
    }
    if let Some(fps) = cli.fps {
        cfg.frame_rate_policy.apply_fps(fps);
        cfg.display.max_fps = cfg.frame_rate_policy.target_fps;
    }
    if let Some(ref c) = cli.codec {
        cfg.video_codec = match c.to_ascii_lowercase().as_str() {
            "h265" | "hevc" => VideoCodec::H265,
            "av1" => VideoCodec::Av1,
            _ => VideoCodec::H264,
        };
    }
    if let Some(ref dec) = cli.decoder {
        cfg.decoder = dec.clone();
    }
    if cli.no_audio {
        cfg.enable_audio = false;
    }
    if cli.no_hud {
        cfg.show_hud = false;
    }
    if cli.fullscreen {
        cfg.fullscreen = true;
    }
    if let Some(p) = cli.scrcpy_server {
        cfg.scrcpy_server_path = Some(p);
    }
    if let Some(p) = cli.native_dex_jar {
        cfg.native_dex_jar_path = Some(p);
    }
    let _ = AudioCodec::Opus; // Ensure audio codec enum linked cleanly.

    match cli.command {
        None => run_live_session(&cfg, cli.serial, None),
        Some(Commands::Dex { virtual_display }) => {
            let mode = if virtual_display {
                DisplayMode::VirtualDisplay
            } else {
                DisplayMode::NativeDex
            };
            run_live_session(&cfg, cli.serial, Some(mode))
        }
        Some(Commands::Mirror) => run_live_session(&cfg, cli.serial, Some(DisplayMode::Mirror)),
        Some(Commands::Devices) => cmd_devices(),
        Some(Commands::Doctor) => cmd_doctor(cli.json),
        Some(Commands::Pair { endpoint, code }) => cmd_pair(&endpoint, &code),
        Some(Commands::Connect { endpoint }) => cmd_connect(&endpoint),
        Some(Commands::Tcpip { port }) => cmd_tcpip(cli.serial, port),
        Some(Commands::Push { local_path, remote }) => cmd_push(cli.serial, &local_path, &remote),
        Some(Commands::Cleanup) => cmd_cleanup(cli.serial),
        Some(Commands::Config { action }) => match action {
            ConfigAction::Init => {
                let path = cfg.save(cli.config.as_deref())?;
                println!("Saved configuration to {}", path.display());
                Ok(())
            }
            ConfigAction::Show => {
                println!("{}", toml::to_string_pretty(&cfg)?);
                Ok(())
            }
        },
    }
}

fn parse_resolution(raw: &str) -> anyhow::Result<(u32, u32)> {
    let (w_s, h_s) = raw.split_once(['x', 'X']).ok_or_else(|| {
        anyhow::anyhow!("invalid resolution `{raw}` (expected WxH, e.g. 1920x1080)")
    })?;
    let w: u32 = w_s.parse()?;
    let h: u32 = h_s.parse()?;
    if !(320..=7680).contains(&w) || !(240..=4320).contains(&h) {
        anyhow::bail!("resolution {w}x{h} out of supported range");
    }
    Ok((w & !1, h & !1))
}

fn cmd_devices() -> anyhow::Result<()> {
    let usb = discover_usb_android_devices()?;
    println!("USB Android Devices (native nusb):");
    if usb.is_empty() {
        println!("  (none)");
    } else {
        for d in &usb {
            println!(
                "  bus {:03}:{:03}  {:04x}:{:04x}  {}  serial={}  adb_iface={}",
                d.bus_number,
                d.device_address,
                d.vendor_id,
                d.product_id,
                d.vendor_label(),
                d.serial.as_deref().unwrap_or("<unknown>"),
                d.has_adb_interface
            );
        }
    }

    let rt = tokio::runtime::Runtime::new()?;
    let adb = AdbClient::default();
    println!("\nADB Devices (127.0.0.1:5037):");
    match rt.block_on(async {
        adb.ensure_server_running().await?;
        adb.list_devices().await
    }) {
        Ok(list) if list.is_empty() => println!("  (none)"),
        Ok(list) => {
            for d in list {
                println!(
                    "  {:<24} {:<12?} {:<10?} model={}",
                    d.serial,
                    d.state,
                    d.transport,
                    d.display_name()
                );
            }
        }
        Err(e) => println!("  (ADB unavailable: {e})"),
    }
    Ok(())
}

fn cmd_doctor(json: bool) -> anyhow::Result<()> {
    let hw = probe_hardware_decoders();
    let gpu = probe_vulkan_adapter();
    let pw = probe_pipewire();
    let display = detect_display_server();
    let udev_installed = std::path::Path::new("/lib/udev/rules.d/99-android-dex.rules").exists()
        || std::path::Path::new("/etc/udev/rules.d/99-android-dex.rules").exists();

    if json {
        let obj = serde_json::json!({
            "display_server": display,
            "gpu_adapter": gpu,
            "hardware_decoders": hw,
            "pipewire": pw,
            "udev_rules_installed": udev_installed,
        });
        println!("{}", serde_json::to_string_pretty(&obj)?);
    } else {
        println!("dx-manager-linux-rs Environment Check");
        println!("  Display server : {display}");
        println!(
            "  Vulkan GPU     : {}",
            gpu.map(|g| format!("{} ({:?})", g.name, g.device_type))
                .unwrap_or_else(|| "Not detected".into())
        );
        println!(
            "  Video decode   : {} (VA-API={}, NVDEC={}, Codecs={})",
            hw.selected_backend.label(),
            hw.vaapi_available,
            hw.nvdec_available,
            hw.codecs_available.join(", ")
        );
        println!(
            "  PipeWire audio : {}",
            if pw {
                "Connected"
            } else {
                "Not running (will use silent fallback)"
            }
        );
        println!(
            "  USB udev rules : {}",
            if udev_installed {
                "Installed (99-android-dex.rules)"
            } else {
                "Not installed (install .deb or copy packaging/udev/99-android-dex.rules)"
            }
        );
    }
    Ok(())
}

fn cmd_pair(endpoint: &str, code: &str) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    let adb = AdbClient::default();
    let reply = rt.block_on(async {
        adb.ensure_server_running().await?;
        adb.pair_wireless(endpoint, code).await
    })?;
    println!("{reply}");
    Ok(())
}

fn cmd_connect(endpoint: &str) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    let adb = AdbClient::default();
    let reply = rt.block_on(async {
        adb.ensure_server_running().await?;
        adb.connect_wireless(endpoint).await
    })?;
    println!("{reply}");
    Ok(())
}

fn cmd_tcpip(serial: Option<String>, port: u16) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    let adb = AdbClient::default();
    let reply = rt.block_on(async {
        adb.ensure_server_running().await?;
        let target = resolve_serial(&adb, serial).await?;
        Ok::<String, anyhow::Error>(adb.enable_tcpip(&target, port).await?)
    })?;
    println!("TCP/IP mode enabled on port {port}: {reply}");
    Ok(())
}

fn cmd_push(
    serial: Option<String>,
    local_path: &std::path::Path,
    remote: &str,
) -> anyhow::Result<()> {
    let plan = plan_dropped_path(local_path, Some(remote))?;
    let rt = tokio::runtime::Runtime::new()?;
    let adb = AdbClient::default();
    rt.block_on(async {
        adb.ensure_server_running().await?;
        let target = resolve_serial(&adb, serial).await?;
        for entry in &plan.entries {
            let dest = format!("{}/{}", plan.remote_base_dir, entry.relative_remote_path);
            if entry.is_directory {
                adb.shell(&target, &format!("mkdir -p '{dest}'")).await?;
            } else {
                adb.sync_push(&target, &entry.local_path, &dest, 0o644)
                    .await?;
            }
        }
        Ok::<(), anyhow::Error>(())
    })?;
    println!(
        "Pushed '{}' ({} bytes) to {}",
        plan.root_name, plan.total_bytes, plan.remote_base_dir
    );
    Ok(())
}

fn cmd_cleanup(serial: Option<String>) -> anyhow::Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    let adb = AdbClient::default();
    rt.block_on(async {
        adb.ensure_server_running().await?;
        let target = resolve_serial(&adb, serial).await?;
        VirtualDisplayManager::new(adb)
            .release_overlay(&target)
            .await?;
        Ok::<(), anyhow::Error>(())
    })?;
    println!("Cleared Android virtual display overlay settings.");
    Ok(())
}

async fn resolve_serial(adb: &AdbClient, serial: Option<String>) -> anyhow::Result<String> {
    if let Some(s) = serial {
        return Ok(s);
    }
    let devs = adb.list_devices().await?;
    devs.into_iter()
        .find(|d| d.is_authorized())
        .map(|d| d.serial)
        .ok_or_else(|| anyhow::anyhow!("no authorized Android device connected"))
}
