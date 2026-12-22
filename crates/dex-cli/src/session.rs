//! Live Samsung Native DeX session orchestrator implementing the exact 1-to-1 `.NET`
//! `DexOrchestrator` + `NativeDexSessionService` + `ScrcpyService` flow while separating
//! Tokio control-plane tasks from dedicated OS media, audio, and Vulkan/Wayland render threads.

use crate::config::AppConfig;
use dex_audio::{run_audio_stream_loop, AudioOutputHandle, AudioSinkConfig};
use dex_core::protocol::scrcpy::{ControlMessage, DeviceMessage};
use dex_core::{DisplayMode, DropOldestRing, SessionEvent, SessionMachine, TelemetryCollector};
use dex_input::{plan_dropped_path, ClipboardSync, ControlChannel};
use dex_media::{run_video_demux_loop, FramePool};
use dex_render::{run_display_window, DexWindowConfig, WindowCallbacks};
use dex_transport::{
    launch_scrcpy_session, AdbClient, DeviceSelectionPolicy, NativeDexClient,
    NativeDexLaunchOptions, ReconnectEvent, ReconnectSupervisor, ScrcpyLaunchOptions,
    VirtualDisplayLease, VirtualDisplayManager, EMBEDDED_SCRCPY_VERSION,
};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};

/// Launch a Samsung Native DeX session (or explicit `--legacy-overlay` / `mirror` session).
pub fn run_live_session(
    cfg: &AppConfig,
    serial_override: Option<String>,
    mode_override: Option<DisplayMode>,
) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("dex-control-tokio")
        .enable_all()
        .build()?;

    let mut fsm = SessionMachine::new();
    fsm.transition(SessionEvent::StartDiscovery)?;

    let adb = AdbClient::default();
    rt.block_on(adb.ensure_server_running())?;

    let devices = rt.block_on(adb.list_devices())?;
    let policy = DeviceSelectionPolicy {
        preferred_serial: serial_override,
        wifi_fallback_endpoint: cfg.wifi_fallback.clone(),
        prefer_usb: cfg.prefer_usb,
    };
    let device = policy.pick(&devices).cloned().ok_or_else(|| {
        anyhow::anyhow!(
            "no authorized Android device found over USB or Wi-Fi ADB (run `dx-manager devices` or approve USB debugging on your Galaxy phone)"
        )
    })?;
    let serial = device.serial.clone();
    info!(
        "Selected device: {} ({}, {:?})",
        device.display_name(),
        serial,
        device.transport
    );
    fsm.transition(SessionEvent::DeviceSelected {
        serial: serial.clone(),
    })?;

    let mode = mode_override.unwrap_or(cfg.display_mode);
    if mode == DisplayMode::NativeDex && cfg.frame_rate_policy.requires_screen_on() {
        anyhow::bail!(
            "Samsung Native DeX supports up to 60 FPS; use `--legacy-overlay --fps 120` for experimental 120 FPS (matching DX-Manager)"
        );
    }
    fsm.transition(SessionEvent::TransportConnected { mode })?;

    let vd_mgr = Arc::new(VirtualDisplayManager::new(adb.clone()));
    let mut native_client: Option<NativeDexClient> = None;

    // 1-to-1 with `DexOrchestrator.StartCore`:
    // Native DeX mode is FAIL-CLOSED and NEVER silently falls back to a phone-side overlay or display 0.
    let lease: VirtualDisplayLease = match mode {
        DisplayMode::NativeDex => {
            let opts = NativeDexLaunchOptions {
                custom_jar_path: cfg.native_dex_jar_path.clone(),
                journal_dir: AppConfig::journal_dir(),
                stay_awake: !cfg.frame_rate_policy.turn_screen_off,
                restore_stay_awake: cfg.restore_stay_awake_on_stop,
                keep_bluetooth_audio: cfg.keep_bluetooth_audio,
            };
            let client = rt.block_on(NativeDexClient::start(&adb, &serial, &cfg.display, &opts))?;
            let ready = client.ready();
            native_client = Some(client);
            VirtualDisplayLease {
                serial: serial.clone(),
                display_id: ready.display_id,
                width: ready.width,
                height: ready.height,
                dpi: ready.dpi,
                is_native_dex: true,
                owns_overlay_setting: false,
            }
        }
        DisplayMode::VirtualDisplay => rt.block_on(vd_mgr.ensure_virtual_display(
            &serial,
            &cfg.display,
            Duration::from_secs(10),
        ))?,
        DisplayMode::Mirror => VirtualDisplayLease {
            serial: serial.clone(),
            display_id: 0,
            width: cfg.display.width,
            height: cfg.display.height,
            dpi: cfg.display.dpi,
            is_native_dex: false,
            owns_overlay_setting: false,
        },
    };

    fsm.transition(SessionEvent::DisplayReady {
        display_id: lease.display_id,
        width: lease.width,
        height: lease.height,
        dpi: lease.dpi,
    })?;

    let server_override =
        ScrcpyLaunchOptions::discover_override_path(cfg.scrcpy_server_path.as_deref());
    let require_secondary = mode != DisplayMode::Mirror;
    let stay_awake = !cfg.frame_rate_policy.turn_screen_off;

    let launch_opts = ScrcpyLaunchOptions {
        server_path: server_override,
        server_version: EMBEDDED_SCRCPY_VERSION.to_string(),
        display_id: lease.display_id,
        require_secondary_display: require_secondary,
        display_config: cfg.display.clone(),
        video_codec: cfg.video_codec,
        audio_codec: cfg.audio_codec,
        enable_audio: cfg.enable_audio,
        stay_awake,
        power_on: false, // Matches `-S --no-power-on` in ScrcpyService.cs
        scid: (std::process::id() ^ 0x5A3C_91E7) & 0x7FFF_FFFF,
    };

    let streams = match rt.block_on(launch_scrcpy_session(&adb, &serial, &launch_opts)) {
        Ok(s) => s,
        Err(err) => {
            // Fail-closed cleanup: tear down Native DeX or overlay if stream setup fails.
            if let Some(mut nc) = native_client {
                let _ = rt.block_on(nc.stop());
            }
            if lease.owns_overlay_setting {
                let _ = rt.block_on(vd_mgr.release_overlay(&serial));
            }
            return Err(err.into());
        }
    };

    // Notify NativeControlServer that our viewer is live (`VIEWER <token> 1 <power>`).
    if let Some(ref nc) = native_client {
        nc.set_viewer_active(true, stay_awake);
    }

    let stop_flag = Arc::new(AtomicBool::new(false));
    let telemetry = Arc::new(TelemetryCollector::new());
    let pool = Arc::new(FramePool::preallocated(
        4,
        lease.width,
        lease.height,
        dex_core::HwAccelKind::Software,
    ));
    let frame_ring = Arc::new(DropOldestRing::new(2));

    // Dedicated OS thread: Video demux + VA-API/NVDEC/SW decode -> DropOldestRing.
    let video_stop = stop_flag.clone();
    let video_ring = frame_ring.clone();
    let video_pool = pool.clone();
    let video_tel = telemetry.clone();
    let dec_pref = cfg.decoder_preference();
    let export_dmabuf = cfg.export_dmabuf;
    let video_thread = std::thread::Builder::new()
        .name("dex-video-rx".to_string())
        .spawn(move || {
            if let Err(e) = run_video_demux_loop(
                streams.video,
                dec_pref,
                export_dmabuf,
                video_ring,
                video_pool,
                video_tel,
                video_stop,
            ) {
                warn!("Video pipeline exited: {e}");
            }
        })?;

    // Dedicated OS thread: Opus/PCM decode -> native PipeWire low-latency audio sink.
    let audio_thread = if let Some(audio_stream) = streams.audio {
        let audio_stop = stop_flag.clone();
        let audio_tel = telemetry.clone();
        Some(
            std::thread::Builder::new()
                .name("dex-audio-rx".to_string())
                .spawn(move || {
                    match AudioOutputHandle::start(AudioSinkConfig::default(), audio_tel) {
                        Ok(sink) => {
                            if let Err(e) = run_audio_stream_loop(audio_stream, &sink, audio_stop) {
                                warn!("Audio pipeline exited: {e}");
                            }
                        }
                        Err(e) => warn!("Audio output initialization failed: {e}"),
                    }
                })?,
        )
    } else {
        None
    };

    // Bidirectional clipboard + control channel strictly bound to the DeX display stream.
    let clipboard_rx = Arc::new(Mutex::new(ClipboardSync::new()));
    let cb_for_dev = clipboard_rx.clone();
    let control = Arc::new(ControlChannel::start(
        streams.control,
        stop_flag.clone(),
        move |dev_msg| {
            if let DeviceMessage::Clipboard { text } = dev_msg {
                if let Err(e) = cb_for_dev.lock().apply_from_device(&text) {
                    warn!("Failed to apply Android clipboard to Linux: {e}");
                }
            }
        },
    )?);

    // Match `-S` (`TurnScreenOff`) in ScrcpyService.cs: turn off the physical phone display while
    // keeping Samsung DeX running independently inside our Linux window.
    if cfg.frame_rate_policy.turn_screen_off && !cfg.frame_rate_policy.requires_screen_on() {
        let _ = control.send(&ControlMessage::SetDisplayPower { on: false });
    }

    // Control-plane Tokio task: monitor USB/ADB disconnect & 30s Native DeX reconnect grace.
    let sup_adb = adb.clone();
    let sup_stop = stop_flag.clone();
    rt.spawn(async move {
        let supervisor = ReconnectSupervisor::new(sup_adb, policy);
        if let Ok(mut rx) = supervisor.start().await {
            while let Some(ev) = rx.recv().await {
                if sup_stop.load(Ordering::Relaxed) {
                    break;
                }
                match ev {
                    ReconnectEvent::DeviceLost { serial, .. } => {
                        warn!("Transport lost for {serial}; Native DeX retained for 30s reconnect grace");
                    }
                    ReconnectEvent::DeviceReady(dev) => {
                        info!("Device {} online ({:?})", dev.serial, dev.transport);
                    }
                    ReconnectEvent::GraceExpired { serial } => {
                        warn!("30s reconnect grace expired for {serial}; closing display window");
                        sup_stop.store(true, Ordering::Relaxed);
                        break;
                    }
                    ReconnectEvent::UsbHotplug(uev) => {
                        info!("USB hotplug event: {uev:?}");
                    }
                }
            }
        }
    });

    // Control-plane callbacks from Wayland/X11 window.
    let lease_shared = Arc::new(tokio::sync::Mutex::new(lease.clone()));
    let rt_handle = rt.handle().clone();
    let vd_resize = vd_mgr.clone();
    let lease_resize = lease_shared.clone();
    let on_resize: Arc<dyn Fn(u32, u32, u32) + Send + Sync> = Arc::new(move |w, h, dpi| {
        let vd = vd_resize.clone();
        let l = lease_resize.clone();
        rt_handle.spawn(async move {
            let mut guard = l.lock().await;
            if let Err(e) = vd.resize_display(&mut guard, w, h, dpi).await {
                warn!("Dynamic DeX display resize failed: {e}");
            }
        });
    });

    let adb_drop = adb.clone();
    let serial_drop = serial.clone();
    let rt_drop = rt.handle().clone();
    let on_file_drop: Arc<dyn Fn(PathBuf) + Send + Sync> = Arc::new(move |path| {
        let adb_c = adb_drop.clone();
        let ser = serial_drop.clone();
        rt_drop.spawn(async move {
            match plan_dropped_path(&path, None) {
                Ok(plan) => {
                    info!(
                        "Pushing dropped '{}' ({} bytes, {} items) to {}",
                        plan.root_name,
                        plan.total_bytes,
                        plan.entries.len(),
                        plan.remote_base_dir
                    );
                    for entry in &plan.entries {
                        let remote =
                            format!("{}/{}", plan.remote_base_dir, entry.relative_remote_path);
                        if entry.is_directory {
                            let _ = adb_c.shell(&ser, &format!("mkdir -p '{remote}'")).await;
                        } else if let Err(e) = adb_c
                            .sync_push(&ser, &entry.local_path, &remote, 0o644)
                            .await
                        {
                            warn!("Failed pushing {}: {e}", entry.local_path.display());
                        }
                    }
                }
                Err(e) => warn!("Dropped file planning failed: {e}"),
            }
        });
    });

    let ctrl_cb = control.clone();
    let on_control: Arc<dyn Fn(ControlMessage) + Send + Sync> = Arc::new(move |msg| {
        let _ = ctrl_cb.send(&msg);
    });

    let title_mode = match mode {
        DisplayMode::NativeDex => "Samsung DeX",
        DisplayMode::VirtualDisplay => "Android Desktop (Legacy Overlay)",
        DisplayMode::Mirror => "Mirror",
    };

    let win_cfg = DexWindowConfig {
        title: format!(
            "DX Manager - {title_mode} — {} ({}x{})",
            device.display_name(),
            lease.width,
            lease.height
        ),
        width: lease.width,
        height: lease.height,
        fullscreen: cfg.fullscreen,
        show_hud: cfg.show_hud,
        dynamic_resize: cfg.dynamic_resize,
        key_config: cfg.key_translator_config(),
    };

    let window_result = run_display_window(
        win_cfg,
        frame_ring,
        pool,
        telemetry,
        stop_flag.clone(),
        WindowCallbacks {
            on_control,
            on_resize,
            on_file_drop,
        },
    );

    // Graceful teardown: stop media threads, send STOP on NativeControlServer, clean up phone state.
    stop_flag.store(true, Ordering::Relaxed);
    control.stop();
    let _ = video_thread.join();
    if let Some(at) = audio_thread {
        let _ = at.join();
    }
    if let Some(mut nc) = native_client {
        let _ = rt.block_on(nc.stop());
    }
    if lease.owns_overlay_setting {
        let _ = rt.block_on(vd_mgr.release_overlay(&serial));
    }

    window_result?;
    Ok(())
}
