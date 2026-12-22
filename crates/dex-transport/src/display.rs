//! Faithful 1-to-1 Rust port of DX-Manager's `NativeDexSessionService`, `NativeDexProcessController`,
//! `NativeStartReadiness`, and `VirtualDisplayService` (`overlay_display_devices`).

use crate::adb::AdbClient;
use dex_core::protocol::native_dex::{
    build_helper_command, build_launch_command, native_helper_remote_path, parse_line,
    parse_phone_wake_state, power_recovery_value, NativeDexCommand, NativeDexEvent,
    NativeDexJournal, NativeDexReady, NativePresence, PhoneWakeState, SessionToken,
    DISCONNECT_GRACE_SECS, HEARTBEAT_INTERVAL_MS, NATIVE_DEX_HELPER_SHA256, NATIVE_DEX_PORT,
    PROTOCOL_VERSION,
};
use dex_core::{DexError, DisplayConfig, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tracing::{debug, info, warn};

const OVERLAY_SETTING_KEY: &str = "overlay_display_devices";

/// Embedded verified `dxm-native-dex.jar` (build 13, protocol v7, SHA-256 `FA143F87...`).
/// Licensed under MIT + Apache-2.0 (`ScrcpyDeX` v1.1 — see `licenses/ScrcpyDex-NOTICE.txt`).
pub const EMBEDDED_NATIVE_DEX_JAR: &[u8] = include_bytes!("../assets/dxm-native-dex.jar");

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

/// Active display lease tracking ownership and cleanup responsibility.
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

/// Manages Android legacy simulated secondary displays (`overlay_display_devices`)
/// and clears stale overlays before starting Samsung Native DeX.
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

    /// Clear any stale `overlay_display_devices` simulation left on the phone before starting Native DeX
    /// (1-to-1 port of `VirtualDisplayService.RemoveOverlayForNativeDex`).
    pub async fn remove_overlay_for_native_dex(&self, serial: &str) -> Result<()> {
        let current = self
            .adb
            .shell(
                serial,
                &format!("settings get global {OVERLAY_SETTING_KEY}"),
            )
            .await?
            .trim()
            .to_string();
        if current.is_empty()
            || current.eq_ignore_ascii_case("null")
            || current.eq_ignore_ascii_case("none")
        {
            return Ok(());
        }
        info!("Clearing stale simulated overlay_display_devices (`{current}`) before Native DeX");
        self.release_overlay(serial).await?;
        // Wait briefly for Android DisplayManagerService to tear down the overlay display.
        for _ in 0..20 {
            let displays = self.list_displays(serial).await?;
            if !displays.iter().any(|d| d.id > 0 && d.is_overlay) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        Ok(())
    }

    /// Explicit opt-in legacy overlay virtual display (`--legacy-overlay`, matching `DexDisplayMode.LegacyOverlay`).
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
                    "Created legacy overlay virtual display id={} ({}x{}@{}dpi)",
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

        let _ = self.release_overlay(serial).await;
        Err(DexError::Timeout(format!(
            "Android virtual display {target_value} did not appear within {}ms",
            timeout.as_millis()
        )))
    }

    /// Dynamically resize the active DeX / virtual display (`wm size` / `wm density` for Native DeX).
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
        } else if lease.display_id > 0 {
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

    /// Unconditionally remove `overlay_display_devices` matching upstream cleanup policy.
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

/// Configuration options for launching a Samsung Native DeX session.
#[derive(Debug, Clone)]
pub struct NativeDexLaunchOptions {
    pub custom_jar_path: Option<PathBuf>,
    pub journal_dir: PathBuf,
    pub stay_awake: bool,
    pub restore_stay_awake: bool,
    pub keep_bluetooth_audio: bool,
}

/// Live Samsung Native DeX session handle maintaining the 500ms `PING`/`VIEWER` heartbeat
/// loop on `tcp:37125` (`NativeDexProcessController.cs`) and clean `STOP` teardown.
pub struct NativeDexClient {
    serial: String,
    token: SessionToken,
    remote_jar: String,
    journal_path: PathBuf,
    ready: NativeDexReady,
    viewer_active: Arc<AtomicBool>,
    power_requested: Arc<AtomicBool>,
    stop_tx: Option<oneshot::Sender<()>>,
    done_rx: Option<oneshot::Receiver<bool>>,
    adb: AdbClient,
}

impl NativeDexClient {
    /// Execute the exact 1-to-1 `.NET` `NativeDexSessionService.Start` protocol:
    /// 1. Clear stale `overlay_display_devices`.
    /// 2. Check journal & `status` for a surviving Native DeX session (30s grace reattach).
    /// 3. Wait for phone awake (`dumpsys power`).
    /// 4. Capture `stay_on_while_plugged_in` (`PowerRecoveryValue`).
    /// 5. Push embedded `dxm-native-dex.jar` to `/data/local/tmp/dxm-github-native-<sha16>.jar` & verify `sha256sum`.
    /// 6. Launch detached `NativeDexServer launch ...` and verify `DXND1|<token>|LAUNCHED|1`.
    /// 7. Connect `tcp:37125`, send `ATTACH <token>`, await `READY` (`display_id > 0`).
    /// 8. Send `CONFIGURE <token> 30 basic ...` on a second control socket and await `CONFIGURED|30`.
    /// 9. Spawn live 500ms `PING` + `VIEWER` heartbeat task.
    pub async fn start(
        adb: &AdbClient,
        serial: &str,
        cfg: &DisplayConfig,
        opts: &NativeDexLaunchOptions,
    ) -> Result<Self> {
        // Step 1: Never allow a phone-side overlay to coexist with Native DeX.
        VirtualDisplayManager::new(adb.clone())
            .remove_overlay_for_native_dex(serial)
            .await?;

        let journal_path = journal_file_path(&opts.journal_dir, serial);
        let (remote_jar, expected_sha) =
            ensure_native_helper(adb, serial, opts.custom_jar_path.as_deref()).await?;
        debug!("Verified Native DeX helper at {remote_jar} (sha256={expected_sha})");

        // Step 2: Check for an existing surviving Native DeX session in the 30s grace window.
        let mut resumed_journal: Option<NativeDexJournal> = None;
        if let Some(prev) = read_journal(&journal_path) {
            let status_cmd = build_helper_command(&remote_jar, "status", &prev.token)?;
            let status_out = adb.shell(serial, &status_cmd).await.unwrap_or_default();
            let presence = status_out
                .lines()
                .filter_map(|l| parse_line(&prev.token, l).ok().flatten())
                .find_map(|ev| match ev {
                    NativeDexEvent::Presence(p) => Some(p),
                    _ => None,
                });
            match presence {
                Some(NativePresence::Present) => {
                    info!(
                        "Reattaching to surviving Samsung Native DeX display {} (within 30s grace)",
                        prev.display_id
                    );
                    resumed_journal = Some(prev);
                }
                Some(NativePresence::Stale) => {
                    warn!(
                        "Recovering stale Samsung Native DeX owner before creating fresh display"
                    );
                    let rec_cmd = build_helper_command(&remote_jar, "recover", &prev.token)?;
                    let _ = adb.shell(serial, &rec_cmd).await;
                    let _ = std::fs::remove_file(&journal_path);
                }
                _ => {
                    let _ = std::fs::remove_file(&journal_path);
                }
            }
        }

        let (token, restore_stay_awake, original_power) = if let Some(prev) = resumed_journal {
            (
                prev.token,
                prev.restore_stay_awake,
                prev.original_stay_awake,
            )
        } else {
            // Step 3: Ensure phone is awake before creating a fresh Native DeX display.
            wait_for_phone_awake(adb, serial, Duration::from_secs(30)).await?;

            // Step 4: Capture original `stay_on_while_plugged_in` power setting.
            let raw_power = adb
                .shell(serial, "settings get global stay_on_while_plugged_in")
                .await?;
            let original_power = power_recovery_value(&raw_power)?;
            let restore = opts.stay_awake && opts.restore_stay_awake;

            // Step 5 & 6: Generate 32-hex session token and launch detached NativeDexServer daemon.
            let token = SessionToken::generate()?;
            let launch_cmd = build_launch_command(
                &remote_jar,
                &token,
                cfg.width,
                cfg.height,
                cfg.dpi,
                DISCONNECT_GRACE_SECS as u32,
                restore,
                &original_power,
                opts.keep_bluetooth_audio,
            )?;

            info!(
                "Launching Samsung Native DeX ({}x{}@{}dpi) via loopback WFD activator...",
                cfg.width, cfg.height, cfg.dpi
            );
            let launch_out = adb.shell(serial, &launch_cmd).await?;
            let launched = launch_out
                .lines()
                .filter_map(|l| parse_line(&token, l).ok().flatten())
                .any(|ev| ev == NativeDexEvent::Launched);
            if !launched {
                return Err(DexError::Transport(format!(
                    "Samsung Native DeX helper did not launch cleanly (output: `{}`). Ensure this is a Samsung Galaxy device with DeX support.",
                    launch_out.trim()
                )));
            }
            (token, restore, original_power)
        };

        // Step 7: Open persistent control socket on phone loopback port 37125 and send ATTACH.
        let mut attach_stream = connect_control_with_retry(adb, serial, 25).await?;
        let attach_line = NativeDexCommand::Attach.encode_line(&token);
        attach_stream.write_all(attach_line.as_bytes()).await?;
        attach_stream.flush().await?;

        let (read_half, write_half) = attach_stream.into_split();
        let mut reader = BufReader::new(read_half);
        let ready = await_ready_frame(&mut reader, &token, Duration::from_secs(45)).await?;

        if ready.display_id == 0 {
            return Err(DexError::Protocol(
                "Native DeX reported display_id=0; refusing to mirror phone screen".into(),
            ));
        }

        info!(
            "Samsung Native DeX READY: display_id={} ({}x{}@{}dpi, helper_pid={}, guard_pid={})",
            ready.display_id,
            ready.width,
            ready.height,
            ready.dpi,
            ready.helper_pid,
            ready.guard_pid
        );

        // Step 8: Send CONFIGURE acknowledgement on a dedicated policy socket (matching `ConfigurePhonePolicy`).
        configure_phone_policy(adb, serial, &token, restore_stay_awake, &original_power).await?;

        // Persist journal for 30-second reconnect recovery.
        let journal = NativeDexJournal {
            serial: serial.to_string(),
            token: token.clone(),
            peer_address: token.peer_address(),
            remote_jar: remote_jar.clone(),
            protocol_version: PROTOCOL_VERSION,
            display_id: ready.display_id,
            width: ready.width,
            height: ready.height,
            dpi: ready.dpi,
            restore_stay_awake,
            original_stay_awake: original_power,
        };
        let _ = write_journal(&journal_path, &journal);

        // Step 9: Spawn background 500ms PING + VIEWER heartbeat loop on the live ATTACH socket.
        let viewer_active = Arc::new(AtomicBool::new(false));
        let power_requested = Arc::new(AtomicBool::new(opts.stay_awake));
        let (stop_tx, stop_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();

        spawn_control_heartbeat_loop(
            reader,
            write_half,
            token.clone(),
            viewer_active.clone(),
            power_requested.clone(),
            stop_rx,
            done_tx,
        );

        Ok(Self {
            serial: serial.to_string(),
            token,
            remote_jar,
            journal_path,
            ready,
            viewer_active,
            power_requested,
            stop_tx: Some(stop_tx),
            done_rx: Some(done_rx),
            adb: adb.clone(),
        })
    }

    pub fn ready(&self) -> NativeDexReady {
        self.ready
    }

    pub fn token(&self) -> &SessionToken {
        &self.token
    }

    /// Notify `NativeControlServer` that the Linux viewer is actively displaying the DeX screen.
    pub fn set_viewer_active(&self, active: bool, power_requested: bool) {
        self.viewer_active.store(active, Ordering::Relaxed);
        self.power_requested
            .store(power_requested, Ordering::Relaxed);
    }

    /// Cleanly stop the owned Samsung Native DeX session via `STOP <token>` (with `recover` fallback).
    pub async fn stop(&mut self) -> Result<bool> {
        self.viewer_active.store(false, Ordering::Relaxed);
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        let mut clean = false;
        if let Some(rx) = self.done_rx.take() {
            if let Ok(Ok(res)) = tokio::time::timeout(Duration::from_secs(12), rx).await {
                clean = res;
            }
        }
        if !clean {
            if let Ok(rec_cmd) = build_helper_command(&self.remote_jar, "recover", &self.token) {
                if let Ok(out) = self.adb.shell(&self.serial, &rec_cmd).await {
                    clean = out
                        .lines()
                        .filter_map(|l| parse_line(&self.token, l).ok().flatten())
                        .any(|ev| ev == NativeDexEvent::Recovered);
                }
            }
        }
        if clean {
            let _ = std::fs::remove_file(&self.journal_path);
            info!("Samsung Native DeX session cleanly terminated and display removed");
        } else {
            warn!("Native DeX stop unconfirmed; journal preserved for automatic recovery");
        }
        Ok(clean)
    }
}

async fn ensure_native_helper(
    adb: &AdbClient,
    serial: &str,
    custom_path: Option<&Path>,
) -> Result<(String, String)> {
    let (bytes_owned, expected_sha): (Option<Vec<u8>>, String) = match custom_path {
        Some(p) => {
            let data = tokio::fs::read(p).await?;
            let sha = sha256_hex(&data);
            (Some(data), sha)
        }
        None => {
            let embedded_sha = sha256_hex(EMBEDDED_NATIVE_DEX_JAR);
            if !embedded_sha.eq_ignore_ascii_case(NATIVE_DEX_HELPER_SHA256) {
                return Err(DexError::Protocol(format!(
                    "embedded dxm-native-dex.jar SHA-256 mismatch: got {embedded_sha}"
                )));
            }
            (None, embedded_sha)
        }
    };

    let remote_jar = native_helper_remote_path(&expected_sha)?;
    let payload: &[u8] = bytes_owned.as_deref().unwrap_or(EMBEDDED_NATIVE_DEX_JAR);

    // Skip upload if the exact SHA-256 verified JAR is already present on the phone.
    let precheck = adb
        .shell(serial, &format!("sha256sum {remote_jar} 2>/dev/null"))
        .await
        .unwrap_or_default();
    if !matches_sha256_output(&precheck, &expected_sha) {
        info!(
            "Uploading dxm-native-dex.jar ({} bytes) to {remote_jar} via native ADB sync",
            payload.len()
        );
        adb.sync_push_bytes(serial, payload, &remote_jar, 0o644)
            .await?;
        let verify = adb
            .shell(serial, &format!("sha256sum {remote_jar}"))
            .await?;
        if !matches_sha256_output(&verify, &expected_sha) {
            return Err(DexError::Transport(format!(
                "uploaded dxm-native-dex.jar failed SHA-256 integrity verification (output: `{}`)",
                verify.trim()
            )));
        }
    }

    Ok((remote_jar, expected_sha))
}

async fn wait_for_phone_awake(adb: &AdbClient, serial: &str, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let mut waited = false;
    let mut awake_samples = 0u32;

    while Instant::now() < deadline {
        let out = adb.shell(serial, "dumpsys power").await?;
        match parse_phone_wake_state(&out) {
            PhoneWakeState::Awake => {
                if !waited || awake_samples >= 1 {
                    if waited {
                        info!("Phone is awake; proceeding with Native DeX activation");
                    }
                    return Ok(());
                }
                awake_samples += 1;
            }
            PhoneWakeState::Unknown => {
                if !waited {
                    return Ok(());
                }
                return Err(DexError::Transport(
                    "phone wake state became unavailable while waiting".into(),
                ));
            }
            PhoneWakeState::Sleeping => {
                awake_samples = 0;
                if !waited {
                    waited = true;
                    info!(
                        "Phone screen is asleep; waking phone briefly for Native DeX activation..."
                    );
                    let _ = adb.shell(serial, "input keyevent 224").await; // KEYCODE_WAKEUP
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    Err(DexError::Timeout(
        "timed out waiting for phone to wake up before Native DeX start".into(),
    ))
}

async fn connect_control_with_retry(
    adb: &AdbClient,
    serial: &str,
    attempts: usize,
) -> Result<TcpStream> {
    let mut last_err = None;
    for _ in 0..attempts {
        match adb.open_device_tcp(serial, NATIVE_DEX_PORT).await {
            Ok(s) => return Ok(s),
            Err(e) => {
                last_err = Some(e);
                tokio::time::sleep(Duration::from_millis(120)).await;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        DexError::Timeout("failed to connect to NativeControlServer on tcp:37125".into())
    }))
}

async fn await_ready_frame(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    token: &SessionToken,
    timeout: Duration,
) -> Result<NativeDexReady> {
    let deadline = Instant::now() + timeout;
    let mut line = String::new();
    while Instant::now() < deadline {
        line.clear();
        let remaining = deadline.saturating_duration_since(Instant::now());
        let n = tokio::time::timeout(remaining, reader.read_line(&mut line))
            .await
            .map_err(|_| DexError::Timeout("Native DeX READY timed out".into()))??;
        if n == 0 {
            return Err(DexError::Transport(
                "Native DeX control socket closed before READY".into(),
            ));
        }
        if let Some(ev) = parse_line(token, &line)? {
            match ev {
                NativeDexEvent::Ready(r) => return Ok(r),
                NativeDexEvent::Error(msg) => {
                    return Err(DexError::Transport(format!("Native DeX error: {msg}")));
                }
                NativeDexEvent::PolicyLog(msg) => debug!("[NativeDeX] {msg}"),
                _ => {}
            }
        }
    }
    Err(DexError::Timeout("Native DeX activation timed out".into()))
}

async fn configure_phone_policy(
    adb: &AdbClient,
    serial: &str,
    token: &SessionToken,
    restore_power: bool,
    original_power: &str,
) -> Result<()> {
    let stream = adb.open_device_tcp(serial, NATIVE_DEX_PORT).await?;
    let mut reader = BufReader::new(stream);
    let cmd = NativeDexCommand::Configure {
        delay_secs: DISCONNECT_GRACE_SECS as u32,
        companion: false,
        restore_power,
        original_power: original_power.to_string(),
        policy_enabled: false,
        browser_cleanup: false,
    };
    let wire = cmd.encode_line(token);
    reader.get_mut().write_all(wire.as_bytes()).await?;
    reader.get_mut().flush().await?;

    let mut reply = String::new();
    tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut reply))
        .await
        .map_err(|_| {
            DexError::Timeout("Native DeX CONFIGURE acknowledgement timed out".into())
        })??;

    match parse_line(token, &reply)? {
        Some(NativeDexEvent::Configured { delay_secs })
            if delay_secs == DISCONNECT_GRACE_SECS as u32 =>
        {
            Ok(())
        }
        other => Err(DexError::Protocol(format!(
            "unexpected Native DeX CONFIGURE reply: {other:?}"
        ))),
    }
}

fn spawn_control_heartbeat_loop(
    mut reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    mut writer: tokio::net::tcp::OwnedWriteHalf,
    token: SessionToken,
    viewer_active: Arc<AtomicBool>,
    power_requested: Arc<AtomicBool>,
    mut stop_rx: oneshot::Receiver<()>,
    done_tx: oneshot::Sender<bool>,
) {
    tokio::spawn(async move {
        let mut last_viewer: Option<(bool, bool)> = None;
        let mut ticker = tokio::time::interval(Duration::from_millis(HEARTBEAT_INTERVAL_MS));
        let mut line = String::new();
        let mut clean_stop = false;

        loop {
            tokio::select! {
                _ = &mut stop_rx => {
                    let stop_cmd = NativeDexCommand::Stop.encode_line(&token);
                    if writer.write_all(stop_cmd.as_bytes()).await.is_ok() {
                        let _ = writer.flush().await;
                        let wait_deadline = Instant::now() + Duration::from_secs(10);
                        while Instant::now() < wait_deadline {
                            line.clear();
                            match tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line)).await {
                                Ok(Ok(0)) | Err(_) => break,
                                Ok(Ok(_)) => {
                                    if let Ok(Some(NativeDexEvent::Stopped { clean })) = parse_line(&token, &line) {
                                        clean_stop = clean;
                                        break;
                                    }
                                }
                                Ok(Err(_)) => break,
                            }
                        }
                    }
                    break;
                }
                _ = ticker.tick() => {
                    let cur = (
                        viewer_active.load(Ordering::Relaxed),
                        power_requested.load(Ordering::Relaxed),
                    );
                    if last_viewer != Some(cur) {
                        let v_cmd = NativeDexCommand::Viewer {
                            active: cur.0,
                            power_requested: cur.1,
                        }
                        .encode_line(&token);
                        if writer.write_all(v_cmd.as_bytes()).await.is_err() {
                            break;
                        }
                        last_viewer = Some(cur);
                    }
                    let ping = NativeDexCommand::Ping.encode_line(&token);
                    if writer.write_all(ping.as_bytes()).await.is_err()
                        || writer.flush().await.is_err()
                    {
                        debug!("Native DeX heartbeat write closed");
                        break;
                    }
                }
                read_res = reader.read_line(&mut line) => {
                    match read_res {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if let Ok(Some(ev)) = parse_line(&token, &line) {
                                match ev {
                                    NativeDexEvent::PolicyLog(msg) => debug!("[NativeDeX] {msg}"),
                                    NativeDexEvent::Stopped { clean } => {
                                        clean_stop = clean;
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                            line.clear();
                        }
                    }
                }
            }
        }
        let _ = done_tx.send(clean_stop);
    });
}

fn journal_file_path(dir: &Path, serial: &str) -> PathBuf {
    let safe_id = sha256_hex(serial.as_bytes());
    dir.join(format!("{}.json", &safe_id[..16]))
}

fn read_journal(path: &Path) -> Option<NativeDexJournal> {
    let text = std::fs::read_to_string(path).ok()?;
    let j: NativeDexJournal = serde_json::from_str(&text).ok()?;
    if j.protocol_version == PROTOCOL_VERSION
        && j.token.peer_address().eq_ignore_ascii_case(&j.peer_address)
    {
        Some(j)
    } else {
        None
    }
}

fn write_journal(path: &Path, journal: &NativeDexJournal) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.new");
    let data = serde_json::to_vec_pretty(journal)
        .map_err(|e| DexError::Protocol(format!("journal encode error: {e}")))?;
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn matches_sha256_output(output: &str, expected_hex: &str) -> bool {
    let trimmed = output.trim();
    trimmed
        .split_whitespace()
        .next()
        .is_some_and(|first| first.eq_ignore_ascii_case(expected_hex))
}

/// Pure-Rust SHA-256 implementation (FIPS 180-4) used for exact `dxm-native-dex.jar` integrity verification.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let (blocks, _) = padded.as_chunks::<64>();
    for block in blocks {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(hex, "{word:08x}");
    }
    hex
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
                if let Some((w, h)) = extract_w_x_h(trimmed) {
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

fn extract_w_x_h(line: &str) -> Option<(u32, u32)> {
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
    fn embedded_native_dex_jar_matches_dotnet_sha256() {
        assert_eq!(
            sha256_hex(EMBEDDED_NATIVE_DEX_JAR),
            NATIVE_DEX_HELPER_SHA256
        );
    }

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
