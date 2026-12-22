//! Live Android DeX / Desktop Mode / Mirror session orchestrator separating Tokio control-plane
//! tasks from dedicated OS media, audio, and render threads.

use crate::config::AppConfig;
use dex_audio::{run_audio_stream_loop, AudioOutputHandle, AudioSinkConfig};
use dex_core::protocol::scrcpy::DeviceMessage;
use dex_core::{DisplayMode, DropOldestRing, SessionEvent, SessionMachine, TelemetryCollector};
use dex_input::{plan_dropped_path, ClipboardSync, ControlChannel};
use dex_media::{run_video_demux_loop, FramePool};
use dex_render::{run_display_window, DexWindowConfig, WindowCallbacks};
use dex_transport::{
    launch_scrcpy_session, AdbClient, DeviceSelectionPolicy, NativeDexClient, ReconnectEvent,
    ReconnectSupervisor, ScrcpyLaunchOptions, VirtualDisplayLease, VirtualDisplayManager,
};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};

/// Launch an interactive Android DeX / Desktop Mode / Mirror session.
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
            "no authorized Android device found over USB or Wi-Fi ADB (run `dx-manager devices` or connect a phone with USB debugging enabled)"
        )
    })?;
    let serial = device.serial.clone();
    info!(
        "Connecting to {} ({}, {:?})",
        device.display_name(),
        serial,
        device.transport
    );
    fsm.transition(SessionEvent::DeviceSelected {
        serial: serial.clone(),
    })?;

    let mode = mode_override.unwrap_or(cfg.display_mode);
    fsm.transition(SessionEvent::TransportConnected { mode })?;

    let vd_mgr = Arc::new(VirtualDisplayManager::new(adb.clone()));
    let mut native_client: Option<NativeDexClient> = None;

    let lease: VirtualDisplayLease = match mode {
        DisplayMode::NativeDex => {
            let helper = cfg.native_dex_jar_path.as_deref();
            match rt.block_on(NativeDexClient::launch_or_attach(
                &adb,
                &serial,
                helper,
                &cfg.display,
                None,
            )) {
                Ok((client, ready)) => {
                    info!(
                        "Samsung Native DeX active on display {} ({}x{}@{}dpi)",
                        ready.display_id, ready.width, ready.height, ready.dpi
                    );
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
                Err(e) => {
                    warn!("Native DeX helper unavailable ({e}); falling back to Android Virtual Display");
                    rt.block_on(vd_mgr.ensure_virtual_display(
                        &serial,
                        &cfg.display,
                        Duration::from_secs(10),
                    ))?
                }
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

    let server_path = ScrcpyLaunchOptions::discover_server_path(cfg.scrcpy_server_path.as_deref())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "scrcpy-server not found. Install `scrcpy` (`sudo apt install scrcpy`) or specify `--scrcpy-server /path/to/scrcpy-server`"
            )
        })?;

    let launch_opts = ScrcpyLaunchOptions {
        server_path,
        server_version: "3.1".to_string(),
        display_id: lease.display_id,
        display_config: cfg.display.clone(),
        video_codec: cfg.video_codec,
        audio_codec: cfg.audio_codec,
        enable_audio: cfg.enable_audio,
        stay_awake: !cfg.frame_rate_policy.turn_screen_off,
        scid: (std::process::id() ^ 0x5A3C_91E7) & 0x7FFF_FFFF,
    };

    let streams = rt.block_on(launch_scrcpy_session(&adb, &serial, &launch_opts))?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let telemetry = Arc::new(TelemetryCollector::new());
    let pool = Arc::new(FramePool::preallocated(
        4,
        lease.width,
        lease.height,
        dex_core::HwAccelKind::Software,
    ));
    let frame_ring = Arc::new(DropOldestRing::new(2));

    // Dedicated OS thread: Video demux + hardware/SW decode -> DropOldestRing.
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

    // Dedicated OS thread: Opus/PCM decode -> PipeWire low-latency audio sink.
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

    // Bidirectional clipboard + control channel.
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

    // Control-plane Tokio task: monitor USB/ADB disconnect & auto-reconnect grace window.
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
                        warn!("Transport lost for {serial}; awaiting replug within 30s grace");
                    }
                    ReconnectEvent::DeviceReady(dev) => {
                        info!("Device {} online ({:?})", dev.serial, dev.transport);
                    }
                    ReconnectEvent::GraceExpired { serial } => {
                        warn!("Reconnect grace expired for {serial}; closing display window");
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
                warn!("Dynamic virtual display resize failed: {e}");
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
    let on_control: Arc<dyn Fn(dex_core::protocol::scrcpy::ControlMessage) + Send + Sync> =
        Arc::new(move |msg| {
            let _ = ctrl_cb.send(&msg);
        });

    let win_cfg = DexWindowConfig {
        title: format!(
            "DX-Manager Linux — {} ({}x{})",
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

    // Graceful teardown: stop threads and clean up Android display state.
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
