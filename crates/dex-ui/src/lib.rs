//! Ultra-lightweight, purely event-driven native **GTK4 + Libadwaita** Control Center.
//!
//! Architectural guarantees:
//! - Runs strictly on GLib's blocking `GMainLoop` (`0.0%` idle CPU, `0%` idle GPU).
//! - Opens immediately **without** a connected phone so all settings & presets can be configured offline.
//! - Subscribes to `adb host:track-devices` via `async_channel` for instant USB/Wi-Fi plug-in updates.
//! - Cleanly tears down any spawned system `scrcpy` process & Native DeX session on Disconnect or window close.

use dex_core::{
    build_scrcpy_invocation, current_rss_mb, AppConfig, AudioCodec, DisplayMode, KeyboardMode,
    MouseMode, ScrcpyDisplayTarget, ScrcpyVersion, ShortcutMod, VideoCodec, RESOLUTION_PRESETS,
};
use dex_transport::{
    detect_adb_binary, detect_scrcpy_binary, format_tool_status, probe_scrcpy_version, AdbClient,
    AdbDevice, LogLevel, ScrcpyToolInfo, SessionEventMsg, SessionSupervisor,
};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

const APP_ID: &str = "io.github.abdullah_alabduly.DxManager";
const FPS_OPTIONS: &[u32] = &[30, 60, 120];
const BITRATE_OPTIONS: &[&str] = &["4M", "6M", "8M", "10M", "12M", "16M", "24M", "32M"];

enum UiEvent {
    DevicesUpdated(Vec<AdbDevice>),
    Session(SessionEventMsg),
    ToolProbed {
        scrcpy: Result<ScrcpyToolInfo, String>,
        adb_path: Option<std::path::PathBuf>,
    },
    Toast {
        message: String,
    },
    WirelessIpDetected {
        ip: String,
        port: u16,
    },
}

struct SharedState {
    config: RefCell<AppConfig>,
    devices: RefCell<Vec<AdbDevice>>,
    selected_serial: RefCell<Option<String>>,
    scrcpy_version: RefCell<Option<ScrcpyVersion>>,
    is_running: Cell<bool>,
    suppress_sync: Cell<bool>,
    rt: Arc<tokio::runtime::Runtime>,
    supervisor: Arc<SessionSupervisor>,
    ui_tx: async_channel::Sender<UiEvent>,
}

impl SharedState {
    fn adb_client(&self) -> AdbClient {
        let custom = self.config.borrow().paths.adb_path.clone();
        AdbClient::default().with_custom_adb_path(Some(custom))
    }

    fn persist_config(&self) {
        if self.suppress_sync.get() {
            return;
        }
        if let Err(e) = self.config.borrow().save_default() {
            let _ = self.ui_tx.try_send(UiEvent::Session(SessionEventMsg::Log {
                level: LogLevel::Warn,
                message: format!("[config] Failed to save config: {e}"),
            }));
        }
    }

    fn selected_device(&self) -> Option<AdbDevice> {
        let devices = self.devices.borrow();
        let wanted = self.selected_serial.borrow();
        if let Some(serial) = wanted.as_deref() {
            if let Some(found) = devices.iter().find(|d| d.serial == serial) {
                return Some(found.clone());
            }
        }
        devices
            .iter()
            .find(|d| d.is_authorized())
            .or_else(|| devices.first())
            .cloned()
    }
}

/// Launch the native GTK4 + Libadwaita Control Center (blocking on the main thread).
pub fn run_control_center(initial_config: AppConfig) -> i32 {
    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("dxm-async")
            .enable_all()
            .build()
            .expect("failed to initialize tokio runtime"),
    );

    let app = adw::Application::builder().application_id(APP_ID).build();

    let cfg_cell = Rc::new(RefCell::new(Some(initial_config)));
    let rt_for_activate = Arc::clone(&rt);

    app.connect_activate(move |app| {
        if let Some(existing) = app.active_window() {
            existing.present();
            return;
        }
        let cfg = cfg_cell
            .borrow_mut()
            .take()
            .unwrap_or_else(AppConfig::load_default);
        build_main_window(app, cfg, Arc::clone(&rt_for_activate));
    });

    // Pass empty argv so GTK doesn't reject our own CLI flags.
    let exit_code = app.run_with_args::<&str>(&[]);
    exit_code.into()
}

fn build_main_window(
    app: &adw::Application,
    initial_config: AppConfig,
    rt: Arc<tokio::runtime::Runtime>,
) {
    let (ui_tx, ui_rx) = async_channel::unbounded::<UiEvent>();
    let supervisor = Arc::new(SessionSupervisor::new());

    let state = Rc::new(SharedState {
        config: RefCell::new(initial_config),
        devices: RefCell::new(Vec::new()),
        selected_serial: RefCell::new(None),
        scrcpy_version: RefCell::new(None),
        is_running: Cell::new(false),
        suppress_sync: Cell::new(false),
        rt: Arc::clone(&rt),
        supervisor: Arc::clone(&supervisor),
        ui_tx: ui_tx.clone(),
    });

    // Start persistent event-driven ADB `host:track-devices` watcher (ZERO polling!).
    {
        let (dev_tx, dev_rx) = async_channel::unbounded::<Vec<AdbDevice>>();
        let adb = state.adb_client();
        let ui_tx_dev = ui_tx.clone();
        rt.spawn(async move {
            adb.spawn_device_tracker(dev_tx);
            while let Ok(devs) = dev_rx.recv().await {
                if ui_tx_dev.send(UiEvent::DevicesUpdated(devs)).await.is_err() {
                    break;
                }
            }
        });
    }

    // Initial asynchronous tool detection (`scrcpy --version` and `adb`).
    trigger_tool_probe(&state);

    // ── Window & Layout Shell ────────────────────────────────────────────────
    let toast_overlay = adw::ToastOverlay::new();
    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();

    let stack = adw::ViewStack::new();
    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    header.set_title_widget(Some(&switcher));

    let status_banner = adw::Banner::builder()
        .title("Ready — configure settings freely, then connect your phone")
        .revealed(false)
        .build();

    toolbar_view.add_top_bar(&header);

    // ── Page 1: Connect & Devices ────────────────────────────────────────────
    let connect_page = adw::PreferencesPage::new();

    // Live Device Group
    let device_group = adw::PreferencesGroup::builder()
        .title("Connected Devices")
        .description(
            "Live USB & Wi-Fi detection via event-driven ADB track-devices (0% idle polling)",
        )
        .build();

    let device_combo = adw::ComboRow::builder()
        .title("Target Android Device")
        .subtitle("No device connected — plug in your Samsung phone or connect via Wi-Fi below")
        .sensitive(false)
        .build();
    device_group.add(&device_combo);

    // Primary Connect / Disconnect action row
    let action_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(6)
        .halign(gtk4::Align::Fill)
        .homogeneous(true)
        .build();

    let connect_btn = gtk4::Button::builder()
        .label("Connect / Launch Desktop")
        .css_classes(["suggested-action", "pill"])
        .sensitive(false)
        .build();
    let disconnect_btn = gtk4::Button::builder()
        .label("Disconnect")
        .css_classes(["destructive-action", "pill"])
        .sensitive(false)
        .build();
    action_box.append(&connect_btn);
    action_box.append(&disconnect_btn);
    device_group.add(&action_box);

    let session_status_label = gtk4::Label::builder()
        .label("Status: Idle (Offline-ready)")
        .xalign(0.0)
        .margin_top(4)
        .css_classes(["dim-label", "caption"])
        .build();
    device_group.add(&session_status_label);
    connect_page.add(&device_group);

    // Presets Group
    let presets_group = adw::PreferencesGroup::builder()
        .title("Profiles & Presets")
        .description("Switch quickly between saved DeX / Desktop Mode configurations")
        .build();

    let preset_combo = adw::ComboRow::builder().title("Active Profile").build();
    presets_group.add(&preset_combo);

    let preset_name_entry = adw::EntryRow::builder()
        .title("Save Current Settings As Profile Name")
        .build();
    let save_preset_btn = gtk4::Button::builder()
        .label("Save")
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    let delete_preset_btn = gtk4::Button::builder()
        .label("Delete Active")
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    preset_name_entry.add_suffix(&save_preset_btn);
    preset_name_entry.add_suffix(&delete_preset_btn);
    presets_group.add(&preset_name_entry);
    connect_page.add(&presets_group);

    // Wireless ADB Group
    let wireless_group = adw::PreferencesGroup::builder()
        .title("Wireless ADB (Wi-Fi DeX)")
        .description("Enable TCP/IP over USB or pair directly with Android 11+ Wireless Debugging")
        .build();

    let wireless_expander = adw::ExpanderRow::builder()
        .title("Wireless Connection & Pairing")
        .subtitle("Connect over local Wi-Fi without keeping a USB cable attached")
        .build();

    let wireless_host_row = adw::EntryRow::builder()
        .title("Phone IP:Port (e.g. 192.168.1.50:5555)")
        .build();
    {
        let cfg = state.config.borrow();
        if !cfg.connection.wireless_host.is_empty() {
            wireless_host_row.set_text(&format!(
                "{}:{}",
                cfg.connection.wireless_host, cfg.connection.wireless_port
            ));
        }
    }
    let wifi_connect_btn = gtk4::Button::builder()
        .label("Connect")
        .valign(gtk4::Align::Center)
        .css_classes(["suggested-action"])
        .build();
    wireless_host_row.add_suffix(&wifi_connect_btn);
    wireless_expander.add_row(&wireless_host_row);

    let tcpip_row = adw::ActionRow::builder()
        .title("Enable Wi-Fi Mode on USB Phone")
        .subtitle("Runs `adb tcpip 5555` and auto-detects the phone's Wi-Fi IP")
        .build();
    let tcpip_btn = gtk4::Button::builder()
        .label("Enable TCP/IP")
        .valign(gtk4::Align::Center)
        .build();
    tcpip_row.add_suffix(&tcpip_btn);
    wireless_expander.add_row(&tcpip_row);

    let pair_endpoint_row = adw::EntryRow::builder()
        .title("Pairing IP:Port (from Wireless Debugging)")
        .build();
    let pair_code_row = adw::EntryRow::builder()
        .title("6-Digit Pairing Code")
        .build();
    let pair_btn = gtk4::Button::builder()
        .label("Pair")
        .valign(gtk4::Align::Center)
        .build();
    pair_code_row.add_suffix(&pair_btn);
    wireless_expander.add_row(&pair_endpoint_row);
    wireless_expander.add_row(&pair_code_row);

    wireless_group.add(&wireless_expander);
    connect_page.add(&wireless_group);

    // ── Page 2: Display & Media ──────────────────────────────────────────────
    let display_page = adw::PreferencesPage::new();

    let mode_group = adw::PreferencesGroup::builder()
        .title("Display & Desktop Mode")
        .description("Choose Samsung Native DeX or Android Virtual Display resolution & DPI")
        .build();

    let mode_labels: Vec<&str> = DisplayMode::ALL.iter().map(|m| m.label()).collect();
    let mode_combo = adw::ComboRow::builder()
        .title("Session Mode")
        .model(&gtk4::StringList::new(&mode_labels))
        .build();
    mode_group.add(&mode_combo);

    let mut res_labels: Vec<&str> = RESOLUTION_PRESETS.iter().map(|r| r.name).collect();
    res_labels.push("Custom Resolution");
    let res_preset_combo = adw::ComboRow::builder()
        .title("Resolution Preset")
        .model(&gtk4::StringList::new(&res_labels))
        .build();
    mode_group.add(&res_preset_combo);

    let width_spin = adw::SpinRow::with_range(640.0, 3840.0, 16.0);
    width_spin.set_title("Width (px)");
    mode_group.add(&width_spin);

    let height_spin = adw::SpinRow::with_range(480.0, 2160.0, 16.0);
    height_spin.set_title("Height (px)");
    mode_group.add(&height_spin);

    let dpi_spin = adw::SpinRow::with_range(120.0, 480.0, 10.0);
    dpi_spin.set_title("Display Density (DPI)");
    dpi_spin.set_subtitle("Lower DPI = more desktop workspace; 150–180 recommended for 1080p");
    mode_group.add(&dpi_spin);

    display_page.add(&mode_group);

    // Performance & Media Group
    let media_group = adw::PreferencesGroup::builder()
        .title("Video & Audio")
        .description("Streamed directly via your system scrcpy with hardware decoding")
        .build();

    let fps_labels: Vec<String> = FPS_OPTIONS.iter().map(|f| format!("{f} FPS")).collect();
    let fps_refs: Vec<&str> = fps_labels.iter().map(String::as_str).collect();
    let fps_combo = adw::ComboRow::builder()
        .title("Maximum Frame Rate")
        .subtitle("120 FPS keeps phone display on automatically to prevent Samsung throttling")
        .model(&gtk4::StringList::new(&fps_refs))
        .build();
    media_group.add(&fps_combo);

    let bitrate_combo = adw::ComboRow::builder()
        .title("Video Bitrate")
        .model(&gtk4::StringList::new(BITRATE_OPTIONS))
        .build();
    media_group.add(&bitrate_combo);

    let vcodec_labels: Vec<&str> = VideoCodec::ALL.iter().map(|c| c.label()).collect();
    let vcodec_combo = adw::ComboRow::builder()
        .title("Video Codec")
        .model(&gtk4::StringList::new(&vcodec_labels))
        .build();
    media_group.add(&vcodec_combo);

    let audio_switch = adw::SwitchRow::builder()
        .title("Forward Device Audio")
        .subtitle("Route phone & DeX audio to Linux speakers/headphones via scrcpy")
        .build();
    media_group.add(&audio_switch);

    let acodec_labels: Vec<&str> = AudioCodec::ALL.iter().map(|c| c.label()).collect();
    let acodec_combo = adw::ComboRow::builder()
        .title("Audio Codec")
        .model(&gtk4::StringList::new(&acodec_labels))
        .build();
    media_group.add(&acodec_combo);

    let keep_bt_switch = adw::SwitchRow::builder()
        .title("Keep Bluetooth Audio on Phone")
        .subtitle("Preserve Bluetooth headset routing during Samsung Native DeX sessions")
        .build();
    media_group.add(&keep_bt_switch);

    display_page.add(&media_group);

    // Window & Power Group
    let window_group = adw::PreferencesGroup::builder()
        .title("Window & Phone Power")
        .build();

    let screen_off_switch = adw::SwitchRow::builder()
        .title("Turn Phone Screen Off")
        .subtitle("Saves battery & OLED burn-in (`--turn-screen-off --no-power-on`)")
        .build();
    window_group.add(&screen_off_switch);

    let stay_awake_switch = adw::SwitchRow::builder()
        .title("Keep Phone Awake")
        .subtitle("Prevents sleep while plugged in (`--stay-awake` / `--keep-active`)")
        .build();
    window_group.add(&stay_awake_switch);

    let fullscreen_switch = adw::SwitchRow::builder().title("Start Fullscreen").build();
    window_group.add(&fullscreen_switch);

    let borderless_switch = adw::SwitchRow::builder().title("Borderless Window").build();
    window_group.add(&borderless_switch);

    let on_top_switch = adw::SwitchRow::builder().title("Always on Top").build();
    window_group.add(&on_top_switch);

    let start_app_entry = adw::EntryRow::builder()
        .title("Optional Start App Package (e.g. com.android.chrome)")
        .build();
    window_group.add(&start_app_entry);

    let force_stop_switch = adw::SwitchRow::builder()
        .title("Force-Stop Start App Before Launch")
        .subtitle("Prefixes `--start-app=+package` so the app opens cleanly on the virtual display")
        .build();
    window_group.add(&force_stop_switch);

    display_page.add(&window_group);

    // ── Page 3: Input & System ───────────────────────────────────────────────
    let input_page = adw::PreferencesPage::new();

    let input_group = adw::PreferencesGroup::builder()
        .title("Mouse, Keyboard & Clipboard")
        .description("Full Arabic & English layout support via UHID (physical) or SDK (host IME)")
        .build();

    let mouse_labels: Vec<&str> = MouseMode::ALL.iter().map(|m| m.label()).collect();
    let mouse_combo = adw::ComboRow::builder()
        .title("Mouse Mode")
        .model(&gtk4::StringList::new(&mouse_labels))
        .build();
    input_group.add(&mouse_combo);

    let kb_labels: Vec<&str> = KeyboardMode::ALL.iter().map(|k| k.label()).collect();
    let kb_combo = adw::ComboRow::builder()
        .title("Keyboard Mode")
        .subtitle("Use UHID for phone Arabic/English switching or SDK for Linux host IME")
        .model(&gtk4::StringList::new(&kb_labels))
        .build();
    input_group.add(&kb_combo);

    let clipboard_switch = adw::SwitchRow::builder()
        .title("Automatic Clipboard Sync")
        .subtitle("Sync copy/paste seamlessly between Linux and Android")
        .build();
    input_group.add(&clipboard_switch);

    let mod_labels: Vec<&str> = ShortcutMod::ALL.iter().map(|s| s.label()).collect();
    let shortcut_combo = adw::ComboRow::builder()
        .title("scrcpy Shortcut Modifier")
        .model(&gtk4::StringList::new(&mod_labels))
        .build();
    input_group.add(&shortcut_combo);

    input_page.add(&input_group);

    let system_group = adw::PreferencesGroup::builder()
        .title("System Binaries & Advanced Options")
        .description(
            "Uses your system-installed scrcpy & adb for whisper-quiet, zero-bloat performance",
        )
        .build();

    let scrcpy_status_row = adw::ActionRow::builder()
        .title("Detected scrcpy")
        .subtitle("Probing system PATH...")
        .build();
    let reprobe_btn = gtk4::Button::builder()
        .label("Re-detect")
        .valign(gtk4::Align::Center)
        .build();
    scrcpy_status_row.add_suffix(&reprobe_btn);
    system_group.add(&scrcpy_status_row);

    let adb_status_row = adw::ActionRow::builder()
        .title("Detected adb")
        .subtitle("Probing system PATH...")
        .build();
    system_group.add(&adb_status_row);

    let custom_scrcpy_row = adw::EntryRow::builder()
        .title("Custom scrcpy Binary Path (blank = auto-detect)")
        .build();
    system_group.add(&custom_scrcpy_row);

    let custom_adb_row = adw::EntryRow::builder()
        .title("Custom adb Binary Path (blank = auto-detect)")
        .build();
    system_group.add(&custom_adb_row);

    let window_title_row = adw::EntryRow::builder()
        .title("Window Title Prefix")
        .build();
    system_group.add(&window_title_row);

    let extra_args_row = adw::EntryRow::builder()
        .title("Extra scrcpy Arguments (optional)")
        .build();
    system_group.add(&extra_args_row);

    let tools_btn_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(12)
        .margin_top(12)
        .halign(gtk4::Align::End)
        .build();
    let preview_cmd_btn = gtk4::Button::builder()
        .label("Preview scrcpy Command")
        .build();
    let reset_defaults_btn = gtk4::Button::builder()
        .label("Reset Defaults")
        .css_classes(["destructive-action"])
        .build();
    tools_btn_box.append(&preview_cmd_btn);
    tools_btn_box.append(&reset_defaults_btn);
    system_group.add(&tools_btn_box);

    input_page.add(&system_group);

    // Register pages in ViewStack
    let p1 = stack.add_titled(&connect_page, Some("connect"), "Connect");
    p1.set_icon_name(Some("phone-symbolic"));
    let p2 = stack.add_titled(&display_page, Some("display"), "Display & Media");
    p2.set_icon_name(Some("video-display-symbolic"));
    let p3 = stack.add_titled(&input_page, Some("input"), "Input & System");
    p3.set_icon_name(Some("input-keyboard-symbolic"));

    // ── Expandable Diagnostics & Logs Drawer ─────────────────────────────────
    let logs_expander = gtk4::Expander::builder()
        .label("Diagnostics & Live Logs")
        .margin_start(12)
        .margin_end(12)
        .margin_top(6)
        .margin_bottom(8)
        .build();

    let logs_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .margin_top(6)
        .build();

    let logs_toolbar = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    let rss_label = gtk4::Label::builder()
        .label(format!("Controller RAM: {:.1} MB RSS", current_rss_mb()))
        .hexpand(true)
        .xalign(0.0)
        .css_classes(["dim-label", "caption"])
        .build();
    let refresh_rss_btn = gtk4::Button::builder()
        .label("Refresh RAM")
        .css_classes(["flat"])
        .build();
    let copy_logs_btn = gtk4::Button::builder()
        .label("Copy Logs")
        .css_classes(["flat"])
        .build();
    let clear_logs_btn = gtk4::Button::builder()
        .label("Clear")
        .css_classes(["flat"])
        .build();
    logs_toolbar.append(&rss_label);
    logs_toolbar.append(&refresh_rss_btn);
    logs_toolbar.append(&copy_logs_btn);
    logs_toolbar.append(&clear_logs_btn);

    let log_buffer = gtk4::TextBuffer::new(None);
    let log_view = gtk4::TextView::builder()
        .buffer(&log_buffer)
        .editable(false)
        .monospace(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .top_margin(6)
        .bottom_margin(6)
        .left_margin(8)
        .right_margin(8)
        .build();
    let log_scroll = gtk4::ScrolledWindow::builder()
        .child(&log_view)
        .min_content_height(150)
        .max_content_height(220)
        .vexpand(false)
        .build();

    logs_box.append(&logs_toolbar);
    logs_box.append(&log_scroll);
    logs_expander.set_child(Some(&logs_box));

    let main_vbox = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .build();
    main_vbox.append(&status_banner);
    stack.set_vexpand(true);
    main_vbox.append(&stack);
    main_vbox.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
    main_vbox.append(&logs_expander);

    toolbar_view.set_content(Some(&main_vbox));
    toast_overlay.set_child(Some(&toolbar_view));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("DX Manager — Linux Control Center")
        .default_width(860)
        .default_height(700)
        .content(&toast_overlay)
        .build();

    // ── Helper: Populate UI widgets from `state.config` ──────────────────────
    let sync_widgets_from_config = {
        let state = Rc::clone(&state);
        let preset_combo = preset_combo.clone();
        let mode_combo = mode_combo.clone();
        let res_preset_combo = res_preset_combo.clone();
        let width_spin = width_spin.clone();
        let height_spin = height_spin.clone();
        let dpi_spin = dpi_spin.clone();
        let fps_combo = fps_combo.clone();
        let bitrate_combo = bitrate_combo.clone();
        let vcodec_combo = vcodec_combo.clone();
        let audio_switch = audio_switch.clone();
        let acodec_combo = acodec_combo.clone();
        let keep_bt_switch = keep_bt_switch.clone();
        let screen_off_switch = screen_off_switch.clone();
        let stay_awake_switch = stay_awake_switch.clone();
        let fullscreen_switch = fullscreen_switch.clone();
        let borderless_switch = borderless_switch.clone();
        let on_top_switch = on_top_switch.clone();
        let start_app_entry = start_app_entry.clone();
        let force_stop_switch = force_stop_switch.clone();
        let mouse_combo = mouse_combo.clone();
        let kb_combo = kb_combo.clone();
        let clipboard_switch = clipboard_switch.clone();
        let shortcut_combo = shortcut_combo.clone();
        let custom_scrcpy_row = custom_scrcpy_row.clone();
        let custom_adb_row = custom_adb_row.clone();
        let window_title_row = window_title_row.clone();
        let extra_args_row = extra_args_row.clone();

        Rc::new(move || {
            state.suppress_sync.set(true);
            let cfg = state.config.borrow().clone();

            let preset_names: Vec<&str> = cfg.presets.iter().map(|p| p.name.as_str()).collect();
            preset_combo.set_model(Some(&gtk4::StringList::new(&preset_names)));
            let active_idx = cfg
                .presets
                .iter()
                .position(|p| p.name == cfg.active_preset)
                .unwrap_or(0) as u32;
            preset_combo.set_selected(active_idx);

            let s = &cfg.session;
            mode_combo.set_selected(s.mode.to_index());

            let res_idx = RESOLUTION_PRESETS
                .iter()
                .position(|r| r.width == s.width && r.height == s.height)
                .unwrap_or(RESOLUTION_PRESETS.len()) as u32;
            res_preset_combo.set_selected(res_idx);

            width_spin.set_value(s.width as f64);
            height_spin.set_value(s.height as f64);
            dpi_spin.set_value(s.dpi as f64);

            let fps_idx = FPS_OPTIONS
                .iter()
                .position(|&f| f == s.max_fps)
                .unwrap_or(1) as u32;
            fps_combo.set_selected(fps_idx);

            let br_idx = BITRATE_OPTIONS
                .iter()
                .position(|&b| b.eq_ignore_ascii_case(&s.bitrate))
                .unwrap_or(2) as u32;
            bitrate_combo.set_selected(br_idx);

            vcodec_combo.set_selected(s.video_codec.to_index());
            audio_switch.set_active(s.enable_audio);
            acodec_combo.set_selected(s.audio_codec.to_index());
            acodec_combo.set_sensitive(s.enable_audio);
            keep_bt_switch.set_active(s.keep_bluetooth_audio);

            screen_off_switch.set_active(s.turn_screen_off);
            stay_awake_switch.set_active(s.stay_awake);
            fullscreen_switch.set_active(s.fullscreen);
            borderless_switch.set_active(s.borderless);
            on_top_switch.set_active(s.always_on_top);
            start_app_entry.set_text(&s.start_app);
            force_stop_switch.set_active(s.force_stop_start_app);

            mouse_combo.set_selected(s.mouse_mode.to_index());
            kb_combo.set_selected(s.keyboard_mode.to_index());
            clipboard_switch.set_active(s.clipboard_autosync);
            shortcut_combo.set_selected(s.shortcut_mod.to_index());

            custom_scrcpy_row.set_text(&cfg.paths.scrcpy_path);
            custom_adb_row.set_text(&cfg.paths.adb_path);
            window_title_row.set_text(&s.window_title);
            extra_args_row.set_text(&s.extra_args);

            state.suppress_sync.set(false);
        })
    };

    sync_widgets_from_config();

    // ── Wire Signal Handlers (Purely Event-Driven) ───────────────────────────

    // Target device selection
    {
        let state = Rc::clone(&state);
        let connect_btn = connect_btn.clone();
        device_combo.connect_selected_notify(move |combo| {
            if state.suppress_sync.get() {
                return;
            }
            let idx = combo.selected() as usize;
            let devices = state.devices.borrow();
            if let Some(dev) = devices.get(idx) {
                *state.selected_serial.borrow_mut() = Some(dev.serial.clone());
                state.config.borrow_mut().connection.last_serial = dev.serial.clone();
                state.persist_config();
                connect_btn.set_sensitive(dev.is_authorized() && !state.is_running.get());
            }
        });
    }

    // Preset selection
    {
        let state = Rc::clone(&state);
        let sync_fn = Rc::clone(&sync_widgets_from_config);
        preset_combo.connect_selected_notify(move |combo| {
            if state.suppress_sync.get() {
                return;
            }
            let idx = combo.selected() as usize;
            let name = state
                .config
                .borrow()
                .presets
                .get(idx)
                .map(|p| p.name.clone());
            if let Some(name) = name {
                state.config.borrow_mut().apply_preset(&name);
                state.persist_config();
                sync_fn();
            }
        });
    }

    // Save custom preset
    {
        let state = Rc::clone(&state);
        let entry = preset_name_entry.clone();
        let sync_fn = Rc::clone(&sync_widgets_from_config);
        save_preset_btn.connect_clicked(move |_| {
            let name = entry.text().trim().to_string();
            if name.is_empty() {
                let _ = state.ui_tx.try_send(UiEvent::Toast {
                    message: "Enter a profile name first".to_string(),
                });
                return;
            }
            state.config.borrow_mut().save_preset(name.clone());
            state.persist_config();
            entry.set_text("");
            sync_fn();
            let _ = state.ui_tx.try_send(UiEvent::Toast {
                message: format!("Saved profile \"{name}\""),
            });
        });
    }

    // Delete active preset
    {
        let state = Rc::clone(&state);
        let sync_fn = Rc::clone(&sync_widgets_from_config);
        delete_preset_btn.connect_clicked(move |_| {
            let active = state.config.borrow().active_preset.clone();
            if state.config.borrow_mut().delete_preset(&active) {
                state.persist_config();
                sync_fn();
                let _ = state.ui_tx.try_send(UiEvent::Toast {
                    message: format!("Deleted profile \"{active}\""),
                });
            } else {
                let _ = state.ui_tx.try_send(UiEvent::Toast {
                    message: "At least one profile must remain".to_string(),
                });
            }
        });
    }

    // Display Mode
    {
        let state = Rc::clone(&state);
        mode_combo.connect_selected_notify(move |c| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.mode = DisplayMode::from_index(c.selected());
            state.persist_config();
        });
    }

    // Resolution Preset -> updates Width/Height/DPI spin rows
    {
        let state = Rc::clone(&state);
        let width_spin = width_spin.clone();
        let height_spin = height_spin.clone();
        let dpi_spin = dpi_spin.clone();
        res_preset_combo.connect_selected_notify(move |c| {
            if state.suppress_sync.get() {
                return;
            }
            let idx = c.selected() as usize;
            if let Some(preset) = RESOLUTION_PRESETS.get(idx) {
                state.suppress_sync.set(true);
                width_spin.set_value(preset.width as f64);
                height_spin.set_value(preset.height as f64);
                dpi_spin.set_value(preset.default_dpi as f64);
                state.suppress_sync.set(false);
                {
                    let mut cfg = state.config.borrow_mut();
                    cfg.session.width = preset.width;
                    cfg.session.height = preset.height;
                    cfg.session.dpi = preset.default_dpi;
                }
                state.persist_config();
            }
        });
    }

    // Width / Height / DPI spins
    {
        let state = Rc::clone(&state);
        let res_preset_combo = res_preset_combo.clone();
        width_spin.connect_value_notify(move |s| {
            if state.suppress_sync.get() {
                return;
            }
            let w = s.value().round() as u32;
            let h = state.config.borrow().session.height;
            state.config.borrow_mut().session.width = w;
            state.persist_config();
            let idx = RESOLUTION_PRESETS
                .iter()
                .position(|r| r.width == w && r.height == h)
                .unwrap_or(RESOLUTION_PRESETS.len()) as u32;
            state.suppress_sync.set(true);
            res_preset_combo.set_selected(idx);
            state.suppress_sync.set(false);
        });
    }
    {
        let state = Rc::clone(&state);
        let res_preset_combo = res_preset_combo.clone();
        height_spin.connect_value_notify(move |s| {
            if state.suppress_sync.get() {
                return;
            }
            let h = s.value().round() as u32;
            let w = state.config.borrow().session.width;
            state.config.borrow_mut().session.height = h;
            state.persist_config();
            let idx = RESOLUTION_PRESETS
                .iter()
                .position(|r| r.width == w && r.height == h)
                .unwrap_or(RESOLUTION_PRESETS.len()) as u32;
            state.suppress_sync.set(true);
            res_preset_combo.set_selected(idx);
            state.suppress_sync.set(false);
        });
    }
    {
        let state = Rc::clone(&state);
        dpi_spin.connect_value_notify(move |s| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.dpi = s.value().round() as u32;
            state.persist_config();
        });
    }

    // FPS, Bitrate, Video Codec, Audio
    {
        let state = Rc::clone(&state);
        fps_combo.connect_selected_notify(move |c| {
            if state.suppress_sync.get() {
                return;
            }
            let fps = FPS_OPTIONS
                .get(c.selected() as usize)
                .copied()
                .unwrap_or(60);
            state.config.borrow_mut().session.max_fps = fps;
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        bitrate_combo.connect_selected_notify(move |c| {
            if state.suppress_sync.get() {
                return;
            }
            let br = BITRATE_OPTIONS
                .get(c.selected() as usize)
                .copied()
                .unwrap_or("8M");
            state.config.borrow_mut().session.bitrate = br.to_string();
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        vcodec_combo.connect_selected_notify(move |c| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.video_codec = VideoCodec::from_index(c.selected());
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        let acodec_combo = acodec_combo.clone();
        audio_switch.connect_active_notify(move |sw| {
            if state.suppress_sync.get() {
                return;
            }
            let active = sw.is_active();
            acodec_combo.set_sensitive(active);
            state.config.borrow_mut().session.enable_audio = active;
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        acodec_combo.connect_selected_notify(move |c| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.audio_codec = AudioCodec::from_index(c.selected());
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        keep_bt_switch.connect_active_notify(move |sw| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.keep_bluetooth_audio = sw.is_active();
            state.persist_config();
        });
    }

    // Window & Power switches
    {
        let state = Rc::clone(&state);
        screen_off_switch.connect_active_notify(move |sw| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.turn_screen_off = sw.is_active();
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        stay_awake_switch.connect_active_notify(move |sw| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.stay_awake = sw.is_active();
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        fullscreen_switch.connect_active_notify(move |sw| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.fullscreen = sw.is_active();
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        borderless_switch.connect_active_notify(move |sw| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.borderless = sw.is_active();
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        on_top_switch.connect_active_notify(move |sw| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.always_on_top = sw.is_active();
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        start_app_entry.connect_changed(move |e| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.start_app = e.text().trim().to_string();
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        force_stop_switch.connect_active_notify(move |sw| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.force_stop_start_app = sw.is_active();
            state.persist_config();
        });
    }

    // Input controls
    {
        let state = Rc::clone(&state);
        mouse_combo.connect_selected_notify(move |c| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.mouse_mode = MouseMode::from_index(c.selected());
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        kb_combo.connect_selected_notify(move |c| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.keyboard_mode =
                KeyboardMode::from_index(c.selected());
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        clipboard_switch.connect_active_notify(move |sw| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.clipboard_autosync = sw.is_active();
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        shortcut_combo.connect_selected_notify(move |c| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.shortcut_mod = ShortcutMod::from_index(c.selected());
            state.persist_config();
        });
    }

    // Custom paths & advanced rows
    {
        let state = Rc::clone(&state);
        custom_scrcpy_row.connect_changed(move |e| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().paths.scrcpy_path = e.text().trim().to_string();
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        custom_adb_row.connect_changed(move |e| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().paths.adb_path = e.text().trim().to_string();
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        window_title_row.connect_changed(move |e| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.window_title = e.text().to_string();
            state.persist_config();
        });
    }
    {
        let state = Rc::clone(&state);
        extra_args_row.connect_changed(move |e| {
            if state.suppress_sync.get() {
                return;
            }
            state.config.borrow_mut().session.extra_args = e.text().to_string();
            state.persist_config();
        });
    }

    // Re-detect system tools
    {
        let state = Rc::clone(&state);
        reprobe_btn.connect_clicked(move |_| {
            trigger_tool_probe(&state);
        });
    }

    // Preview generated scrcpy CLI command
    {
        let state = Rc::clone(&state);
        let logs_expander = logs_expander.clone();
        preview_cmd_btn.connect_clicked(move |_| {
            let cfg = state.config.borrow().clone();
            let ver = state.scrcpy_version.borrow().clone().unwrap_or_default();
            let serial = state
                .selected_device()
                .map(|d| d.serial)
                .unwrap_or_else(|| "<DEVICE_SERIAL>".to_string());
            let label = state
                .selected_device()
                .map(|d| d.display_name())
                .unwrap_or_else(|| "Galaxy".to_string());
            let target = match cfg.session.mode {
                DisplayMode::NativeDex => ScrcpyDisplayTarget::ExistingDisplay(2),
                DisplayMode::VirtualDisplay | DisplayMode::SingleApp => {
                    ScrcpyDisplayTarget::NewVirtualDisplay {
                        width: cfg.session.width,
                        height: cfg.session.height,
                        dpi: cfg.session.dpi,
                    }
                }
                DisplayMode::Mirror => ScrcpyDisplayTarget::PrimaryMirror,
            };
            logs_expander.set_expanded(true);
            match build_scrcpy_invocation(&serial, &label, &cfg.session, &target, &ver) {
                Ok(inv) => {
                    let bin = detect_scrcpy_binary(Some(&cfg.paths.scrcpy_path))
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "scrcpy".to_string());
                    let _ = state.ui_tx.try_send(UiEvent::Session(SessionEventMsg::Log {
                        level: LogLevel::Info,
                        message: format!("[preview] (scrcpy {ver}) {bin} {}", inv.args.join(" ")),
                    }));
                }
                Err(e) => {
                    let _ = state.ui_tx.try_send(UiEvent::Session(SessionEventMsg::Log {
                        level: LogLevel::Error,
                        message: format!("[preview] Invalid configuration: {e}"),
                    }));
                }
            }
        });
    }

    // Reset defaults
    {
        let state = Rc::clone(&state);
        let sync_fn = Rc::clone(&sync_widgets_from_config);
        reset_defaults_btn.connect_clicked(move |_| {
            *state.config.borrow_mut() = AppConfig::default();
            state.persist_config();
            sync_fn();
            trigger_tool_probe(&state);
            let _ = state.ui_tx.try_send(UiEvent::Toast {
                message: "Settings reset to defaults".to_string(),
            });
        });
    }

    // Connect / Launch Desktop button
    {
        let state = Rc::clone(&state);
        let connect_btn_ref = connect_btn.clone();
        let status_label = session_status_label.clone();
        connect_btn.connect_clicked(move |_| {
            let Some(dev) = state.selected_device() else {
                let _ = state.ui_tx.try_send(UiEvent::Toast {
                    message: "Connect an authorized Android device first".to_string(),
                });
                return;
            };
            if !dev.is_authorized() {
                let _ = state.ui_tx.try_send(UiEvent::Toast {
                    message: "Authorize USB debugging on your phone first".to_string(),
                });
                return;
            }

            let cfg = state.config.borrow().clone();
            let adb = state.adb_client();
            let supervisor = Arc::clone(&state.supervisor);
            let ui_tx = state.ui_tx.clone();
            let (sess_tx, sess_rx) = async_channel::unbounded::<SessionEventMsg>();

            connect_btn_ref.set_sensitive(false);
            status_label.set_label(&format!(
                "Status: Launching session on {}...",
                dev.display_name()
            ));

            let ui_tx_fwd = ui_tx.clone();
            state.rt.spawn(async move {
                while let Ok(ev) = sess_rx.recv().await {
                    if ui_tx_fwd.send(UiEvent::Session(ev)).await.is_err() {
                        break;
                    }
                }
            });

            let scrcpy_custom = if cfg.paths.scrcpy_path.trim().is_empty() {
                None
            } else {
                Some(cfg.paths.scrcpy_path.clone())
            };
            let adb_custom = if cfg.paths.adb_path.trim().is_empty() {
                None
            } else {
                Some(cfg.paths.adb_path.clone())
            };
            let dev_label = dev.display_name();
            let serial = dev.serial.clone();
            state.rt.spawn(async move {
                if let Err(e) = supervisor
                    .start(
                        adb,
                        serial,
                        dev_label,
                        cfg.session,
                        scrcpy_custom,
                        adb_custom,
                        sess_tx.clone(),
                    )
                    .await
                {
                    let _ = sess_tx
                        .send(SessionEventMsg::Log {
                            level: LogLevel::Error,
                            message: format!("[launch] {e}"),
                        })
                        .await;
                    let _ = sess_tx
                        .send(SessionEventMsg::StatusChanged {
                            running: false,
                            summary: format!("Launch failed: {e}"),
                        })
                        .await;
                    let _ = ui_tx
                        .send(UiEvent::Toast {
                            message: format!("Launch failed: {e}"),
                        })
                        .await;
                }
            });
        });
    }

    // Disconnect button
    {
        let state = Rc::clone(&state);
        disconnect_btn.connect_clicked(move |_| {
            let supervisor = Arc::clone(&state.supervisor);
            state.rt.spawn(async move {
                supervisor.stop_and_wait().await;
            });
        });
    }

    // Wireless ADB buttons
    {
        let state = Rc::clone(&state);
        let host_entry = wireless_host_row.clone();
        wifi_connect_btn.connect_clicked(move |_| {
            let raw = host_entry.text().trim().to_string();
            if raw.is_empty() {
                let _ = state.ui_tx.try_send(UiEvent::Toast {
                    message: "Enter IP:Port (e.g. 192.168.1.50:5555)".to_string(),
                });
                return;
            }
            let endpoint = if raw.contains(':') {
                raw.clone()
            } else {
                format!("{raw}:5555")
            };
            if let Some((h, p)) = endpoint.rsplit_once(':') {
                let mut cfg = state.config.borrow_mut();
                cfg.connection.wireless_host = h.to_string();
                cfg.connection.wireless_port = p.parse().unwrap_or(5555);
            }
            state.persist_config();

            let adb = state.adb_client();
            let ui_tx = state.ui_tx.clone();
            state.rt.spawn(async move {
                match adb.connect_wireless(&endpoint).await {
                    Ok(reply) => {
                        let msg = reply.trim().to_string();
                        let _ = ui_tx
                            .send(UiEvent::Session(SessionEventMsg::Log {
                                level: LogLevel::Info,
                                message: format!("[wireless] connect {endpoint}: {msg}"),
                            }))
                            .await;
                        let _ = ui_tx.send(UiEvent::Toast { message: msg }).await;
                    }
                    Err(e) => {
                        let _ = ui_tx
                            .send(UiEvent::Session(SessionEventMsg::Log {
                                level: LogLevel::Error,
                                message: format!("[wireless] connect failed: {e}"),
                            }))
                            .await;
                        let _ = ui_tx
                            .send(UiEvent::Toast {
                                message: format!("Wireless connect failed: {e}"),
                            })
                            .await;
                    }
                }
            });
        });
    }

    {
        let state = Rc::clone(&state);
        tcpip_btn.connect_clicked(move |_| {
            let Some(dev) = state.selected_device() else {
                let _ = state.ui_tx.try_send(UiEvent::Toast {
                    message: "Plug in a USB phone first to enable TCP/IP mode".to_string(),
                });
                return;
            };
            let port = state.config.borrow().connection.tcpip_port;
            let adb = state.adb_client();
            let ui_tx = state.ui_tx.clone();
            state.rt.spawn(async move {
                let ip = adb.detect_wifi_ip(&dev.serial).await;
                match adb.enable_tcpip(&dev.serial, port).await {
                    Ok(msg) => {
                        let _ = ui_tx
                            .send(UiEvent::Session(SessionEventMsg::Log {
                                level: LogLevel::Info,
                                message: format!("[wireless] tcpip:{port} -> {msg}"),
                            }))
                            .await;
                        if let Some(ip) = ip {
                            let _ = ui_tx.send(UiEvent::WirelessIpDetected { ip, port }).await;
                        } else {
                            let _ = ui_tx
                                .send(UiEvent::Toast {
                                    message: format!("TCP/IP enabled on port {port}"),
                                })
                                .await;
                        }
                    }
                    Err(e) => {
                        let _ = ui_tx
                            .send(UiEvent::Toast {
                                message: format!("TCP/IP failed: {e}"),
                            })
                            .await;
                    }
                }
            });
        });
    }

    {
        let state = Rc::clone(&state);
        let pair_ep = pair_endpoint_row.clone();
        let pair_code = pair_code_row.clone();
        pair_btn.connect_clicked(move |_| {
            let endpoint = pair_ep.text().trim().to_string();
            let code = pair_code.text().trim().to_string();
            if endpoint.is_empty() || code.is_empty() {
                let _ = state.ui_tx.try_send(UiEvent::Toast {
                    message: "Enter both Pairing IP:Port and 6-digit code".to_string(),
                });
                return;
            }
            let adb = state.adb_client();
            let ui_tx = state.ui_tx.clone();
            state.rt.spawn(async move {
                match adb.pair_wireless(&endpoint, &code).await {
                    Ok(reply) => {
                        let msg = reply.trim().to_string();
                        let _ = ui_tx
                            .send(UiEvent::Session(SessionEventMsg::Log {
                                level: LogLevel::Info,
                                message: format!("[wireless] pair {endpoint}: {msg}"),
                            }))
                            .await;
                        let _ = ui_tx.send(UiEvent::Toast { message: msg }).await;
                    }
                    Err(e) => {
                        let _ = ui_tx
                            .send(UiEvent::Toast {
                                message: format!("Pairing failed: {e}"),
                            })
                            .await;
                    }
                }
            });
        });
    }

    // Diagnostics drawer toolbar buttons
    {
        let rss_label = rss_label.clone();
        refresh_rss_btn.connect_clicked(move |_| {
            rss_label.set_label(&format!("Controller RAM: {:.1} MB RSS", current_rss_mb()));
        });
    }
    {
        let log_buffer = log_buffer.clone();
        clear_logs_btn.connect_clicked(move |_| {
            log_buffer.set_text("");
        });
    }
    {
        let log_buffer = log_buffer.clone();
        let window_ref = window.clone();
        let toast_overlay_ref = toast_overlay.clone();
        copy_logs_btn.connect_clicked(move |_| {
            let (start, end) = log_buffer.bounds();
            let text = log_buffer.text(&start, &end, false);
            window_ref.clipboard().set_text(text.as_str());
            toast_overlay_ref.add_toast(adw::Toast::new("Copied diagnostics logs to clipboard"));
        });
    }

    // Guaranteed zero-zombie teardown on window close
    {
        let state = Rc::clone(&state);
        window.connect_close_request(move |_| {
            let supervisor = Arc::clone(&state.supervisor);
            state.rt.block_on(async move {
                supervisor.stop_and_wait().await;
            });
            glib::Propagation::Proceed
        });
    }

    // ── Purely Event-Driven Async UI Event Loop on GMainLoop (0% idle CPU) ──
    {
        let state = Rc::clone(&state);
        let device_combo = device_combo.clone();
        let connect_btn = connect_btn.clone();
        let disconnect_btn = disconnect_btn.clone();
        let session_status_label = session_status_label.clone();
        let status_banner = status_banner.clone();
        let scrcpy_status_row = scrcpy_status_row.clone();
        let adb_status_row = adb_status_row.clone();
        let toast_overlay = toast_overlay.clone();
        let log_buffer = log_buffer.clone();
        let log_view = log_view.clone();
        let rss_label = rss_label.clone();
        let wireless_host_row = wireless_host_row.clone();

        glib::spawn_future_local(async move {
            while let Ok(event) = ui_rx.recv().await {
                match event {
                    UiEvent::DevicesUpdated(devs) => {
                        state.suppress_sync.set(true);
                        let prev_serial = state.selected_serial.borrow().clone().or_else(|| {
                            let last = state.config.borrow().connection.last_serial.clone();
                            if last.is_empty() {
                                None
                            } else {
                                Some(last)
                            }
                        });

                        if devs.is_empty() {
                            device_combo.set_model(Some(&gtk4::StringList::new(&[
                                "No Android device detected",
                            ])));
                            device_combo.set_selected(0);
                            device_combo.set_sensitive(false);
                            device_combo.set_subtitle(
                                "Plug in your Samsung phone via USB (USB Debugging ON) or connect wirelessly below",
                            );
                            *state.selected_serial.borrow_mut() = None;
                            connect_btn.set_sensitive(false);
                        } else {
                            let labels: Vec<String> = devs
                                .iter()
                                .map(|d| {
                                    format!("{}  —  {}", d.display_name(), d.summary_subtitle())
                                })
                                .collect();
                            let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                            device_combo.set_model(Some(&gtk4::StringList::new(&refs)));
                            let idx = prev_serial
                                .as_deref()
                                .and_then(|s| devs.iter().position(|d| d.serial == s))
                                .or_else(|| devs.iter().position(|d| d.is_authorized()))
                                .unwrap_or(0);
                            device_combo.set_selected(idx as u32);
                            device_combo.set_sensitive(true);
                            let chosen = &devs[idx];
                            device_combo.set_subtitle(&chosen.summary_subtitle());
                            *state.selected_serial.borrow_mut() = Some(chosen.serial.clone());
                            connect_btn
                                .set_sensitive(chosen.is_authorized() && !state.is_running.get());
                        }

                        *state.devices.borrow_mut() = devs;
                        state.suppress_sync.set(false);
                    }
                    UiEvent::ToolProbed { scrcpy, adb_path } => {
                        match scrcpy {
                            Ok(info) => {
                                scrcpy_status_row.set_subtitle(&format_tool_status(
                                    Some(&info.path),
                                    Some(&info.version),
                                ));
                                *state.scrcpy_version.borrow_mut() = Some(info.version);
                                status_banner.set_revealed(false);
                            }
                            Err(err) => {
                                scrcpy_status_row.set_subtitle(&err);
                                *state.scrcpy_version.borrow_mut() = None;
                                status_banner.set_title(
                                    "scrcpy not found — install via `sudo apt install scrcpy` or set path in Input & System",
                                );
                                status_banner.set_revealed(true);
                            }
                        }
                        adb_status_row.set_subtitle(&format_tool_status(adb_path.as_deref(), None));
                    }
                    UiEvent::Session(msg) => match msg {
                        SessionEventMsg::Log { level, message } => {
                            append_log(&log_buffer, &log_view, level, &message);
                        }
                        SessionEventMsg::StatusChanged { running, summary } => {
                            state.is_running.set(running);
                            session_status_label.set_label(&format!("Status: {summary}"));
                            disconnect_btn.set_sensitive(running);
                            let has_ready_dev =
                                state.selected_device().is_some_and(|d| d.is_authorized());
                            connect_btn.set_sensitive(!running && has_ready_dev);
                            rss_label.set_label(&format!(
                                "Controller RAM: {:.1} MB RSS",
                                current_rss_mb()
                            ));
                        }
                        SessionEventMsg::SessionExited { reason, .. } => {
                            toast_overlay.add_toast(adw::Toast::new(&reason));
                        }
                    },
                    UiEvent::Toast { message } => {
                        toast_overlay.add_toast(adw::Toast::new(&message));
                    }
                    UiEvent::WirelessIpDetected { ip, port } => {
                        let endpoint = format!("{ip}:{port}");
                        wireless_host_row.set_text(&endpoint);
                        toast_overlay.add_toast(adw::Toast::new(&format!(
                            "TCP/IP ready at {endpoint} — unplug USB and click Connect"
                        )));
                    }
                }
            }
        });
    }

    window.present();
}

fn trigger_tool_probe(state: &Rc<SharedState>) {
    let custom_scrcpy = state.config.borrow().paths.scrcpy_path.clone();
    let custom_adb = state.config.borrow().paths.adb_path.clone();
    let ui_tx = state.ui_tx.clone();
    state.rt.spawn(async move {
        let scrcpy = probe_scrcpy_version(Some(&custom_scrcpy))
            .await
            .map_err(|e| e.to_string());
        let adb_path = detect_adb_binary(Some(&custom_adb));
        let _ = ui_tx.send(UiEvent::ToolProbed { scrcpy, adb_path }).await;
    });
}

fn append_log(buffer: &gtk4::TextBuffer, view: &gtk4::TextView, level: LogLevel, line: &str) {
    let mut end = buffer.end_iter();
    buffer.insert(&mut end, &format!("[{}] {line}\n", level.tag()));
    // Cap buffer at ~1000 lines so long sessions never leak memory.
    if buffer.line_count() > 1000 {
        let start = buffer.start_iter();
        if let Some(cut) = buffer.iter_at_line(buffer.line_count() - 800) {
            let mut s = start;
            let mut c = cut;
            buffer.delete(&mut s, &mut c);
        }
    }
    let mut new_end = buffer.end_iter();
    view.scroll_to_iter(&mut new_end, 0.0, false, 0.0, 0.0);
}
