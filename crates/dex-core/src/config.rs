//! Offline-first configuration, Authentic Samsung DeX presets, host-monitor auto-resolution,
//! and cross-platform TOML + persistent log path resolution.

use crate::error::{DexError, Result};
use crate::monitor::HostMonitorInfo;
use crate::state::{DisplayMode, FrameRatePolicy};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

/// Video codec passed to `scrcpy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    #[default]
    H264,
    H265,
    Av1,
}

impl VideoCodec {
    pub const ALL: [Self; 3] = [Self::H264, Self::H265, Self::Av1];

    pub const fn as_scrcpy_name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::H265 => "h265",
            Self::Av1 => "av1",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264 (Fastest / Universal)",
            Self::H265 => "H.265 / HEVC (Sharper)",
            Self::Av1 => "AV1 (Best Compression)",
        }
    }
}

impl fmt::Display for VideoCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Audio codec passed to `scrcpy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AudioCodec {
    #[default]
    Opus,
    Aac,
    Flac,
    Raw,
}

impl AudioCodec {
    pub const ALL: [Self; 4] = [Self::Opus, Self::Aac, Self::Flac, Self::Raw];

    pub const fn as_scrcpy_name(self) -> &'static str {
        match self {
            Self::Opus => "opus",
            Self::Aac => "aac",
            Self::Flac => "flac",
            Self::Raw => "raw",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Opus => "Opus (Low Latency)",
            Self::Aac => "AAC",
            Self::Flac => "FLAC (Lossless)",
            Self::Raw => "Raw PCM",
        }
    }
}

impl fmt::Display for AudioCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Mouse injection mode for `scrcpy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MouseMode {
    /// Seamless pointer (`--mouse=sdk` + `--mouse-bind=++++:bhsn`): zero cursor lock + genuine DeX right-click menus!
    #[default]
    Sdk,
    /// Hardware USB HID mouse (`--mouse=uhid`): relative pointer capture with native DeX right-click menus.
    Uhid,
    /// Android Open Accessory HID (`--mouse=aoa`, USB-only hardware HID).
    Aoa,
}

impl MouseMode {
    pub const ALL: [Self; 3] = [Self::Sdk, Self::Uhid, Self::Aoa];

    pub const fn as_scrcpy_name(self) -> &'static str {
        match self {
            Self::Sdk => "sdk",
            Self::Uhid => "uhid",
            Self::Aoa => "aoa",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Sdk => "Seamless DeX Mouse (SDK + Right-Click Menus)",
            Self::Uhid => "UHID Hardware Mouse (Relative Capture)",
            Self::Aoa => "AOA Hardware Mouse (USB Only)",
        }
    }
}

impl fmt::Display for MouseMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Keyboard injection mode for `scrcpy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum KeyboardMode {
    /// Authentic Samsung DeX physical USB HID keyboard (`--keyboard=uhid`): native Ctrl+C/V/S/Z/A, Alt+Tab, Arabic/English layouts!
    #[default]
    Uhid,
    /// Android SDK fallback (`--keyboard=sdk`): host IME composition for older devices.
    Sdk,
}

impl KeyboardMode {
    pub const ALL: [Self; 2] = [Self::Uhid, Self::Sdk];

    pub const fn as_scrcpy_name(self) -> &'static str {
        match self {
            Self::Uhid => "uhid",
            Self::Sdk => "sdk",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Uhid => "UHID (Authentic DeX: Ctrl+S/C/V, Alt+Tab, AR/EN)",
            Self::Sdk => "SDK Fallback (Host OS IME)",
        }
    }
}

impl fmt::Display for KeyboardMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Shortcut modifier key passed to `scrcpy --shortcut-mod`.
/// Default is `Rctrl` so `scrcpy` NEVER steals Left Ctrl, Left Alt, or Left Super!
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ShortcutMod {
    #[default]
    Rctrl,
    LctrlLalt,
    Ralt,
    Rsuper,
    Lalt,
    Lsuper,
}

impl ShortcutMod {
    pub const ALL: [Self; 6] = [
        Self::Rctrl,
        Self::LctrlLalt,
        Self::Ralt,
        Self::Rsuper,
        Self::Lalt,
        Self::Lsuper,
    ];

    pub const fn as_scrcpy_name(self) -> &'static str {
        match self {
            Self::Rctrl => "rctrl",
            Self::LctrlLalt => "lctrl+lalt",
            Self::Ralt => "ralt",
            Self::Rsuper => "rsuper",
            Self::Lalt => "lalt",
            Self::Lsuper => "lsuper",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Rctrl => "Right Ctrl (Recommended — never steals Left Ctrl/Alt/Super)",
            Self::LctrlLalt => "Left Ctrl + Left Alt (lctrl+lalt)",
            Self::Ralt => "Right Alt (ralt)",
            Self::Rsuper => "Right Super (rsuper)",
            Self::Lalt => "Left Alt (lalt)",
            Self::Lsuper => "Left Super (lsuper)",
        }
    }
}

impl fmt::Display for ShortcutMod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Common display resolution presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolutionPreset {
    pub name: &'static str,
    pub width: u32,
    pub height: u32,
    pub default_dpi: u32,
}

pub const RESOLUTION_PRESETS: &[ResolutionPreset] = &[
    ResolutionPreset {
        name: "1280×720 (720p HD)",
        width: 1280,
        height: 720,
        default_dpi: 140,
    },
    ResolutionPreset {
        name: "1600×900 (HD+ Classic)",
        width: 1600,
        height: 900,
        default_dpi: 150,
    },
    ResolutionPreset {
        name: "1920×1080 (1080p Full HD)",
        width: 1920,
        height: 1080,
        default_dpi: 160,
    },
    ResolutionPreset {
        name: "2560×1440 (1440p QHD)",
        width: 2560,
        height: 1440,
        default_dpi: 200,
    },
    ResolutionPreset {
        name: "3840×2160 (4K UHD)",
        width: 3840,
        height: 2160,
        default_dpi: 260,
    },
];

/// Display geometry & bitrate specification passed into Native DeX and `scrcpy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayConfig {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub max_fps: u32,
    pub bitrate_bps: u32,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            dpi: 160,
            max_fps: 60,
            bitrate_bps: 12_000_000,
        }
    }
}

/// All session-tunable parameters that can be saved/loaded as a named preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSettings {
    pub mode: DisplayMode,
    /// When `true`, automatically matches primary host monitor resolution & recommended DPI.
    pub auto_resolution: bool,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub max_fps: u32,
    pub bitrate: String,
    pub video_codec: VideoCodec,
    pub enable_audio: bool,
    pub audio_codec: AudioCodec,
    pub keep_bluetooth_audio: bool,
    pub turn_screen_off: bool,
    pub stay_awake: bool,
    pub fullscreen: bool,
    pub borderless: bool,
    pub always_on_top: bool,
    pub mouse_mode: MouseMode,
    /// Emit `--mouse-bind=++++:bhsn` so Right-Click opens DeX context menus instead of Android Back.
    pub authentic_dex_mouse_bind: bool,
    pub keyboard_mode: KeyboardMode,
    pub clipboard_autosync: bool,
    pub shortcut_mod: ShortcutMod,
    pub window_title: String,
    pub start_app: String,
    pub force_stop_start_app: bool,
    pub extra_args: String,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            mode: DisplayMode::NativeDex,
            auto_resolution: true,
            width: 1920,
            height: 1080,
            dpi: 160,
            max_fps: 60,
            bitrate: "12M".to_string(),
            video_codec: VideoCodec::H264,
            enable_audio: true,
            audio_codec: AudioCodec::Opus,
            keep_bluetooth_audio: false,
            turn_screen_off: true,
            stay_awake: true,
            fullscreen: true,
            borderless: false,
            always_on_top: false,
            mouse_mode: MouseMode::Sdk,
            authentic_dex_mouse_bind: true,
            keyboard_mode: KeyboardMode::Uhid,
            clipboard_autosync: true,
            shortcut_mod: ShortcutMod::Rctrl,
            window_title: "DX Manager - DeX Station".to_string(),
            start_app: String::new(),
            force_stop_start_app: false,
            extra_args: String::new(),
        }
    }
}

impl SessionSettings {
    /// Resolve effective `(width, height, dpi)` honoring `auto_resolution` when enabled.
    pub fn resolved_geometry(&self, monitor: &HostMonitorInfo) -> (u32, u32, u32) {
        if self.auto_resolution {
            (
                monitor.width.clamp(640, 3840) & !1,
                monitor.height.clamp(480, 2160) & !1,
                monitor.recommended_dpi.clamp(120, 480),
            )
        } else {
            (
                self.width.clamp(640, 3840) & !1,
                self.height.clamp(480, 2160) & !1,
                self.dpi.clamp(120, 480),
            )
        }
    }

    /// Convert geometry/FPS/bitrate into [`DisplayConfig`] for Native DeX helper launch.
    pub fn to_display_config(&self, monitor: &HostMonitorInfo) -> DisplayConfig {
        let (width, height, dpi) = self.resolved_geometry(monitor);
        DisplayConfig {
            width,
            height,
            dpi,
            max_fps: self.max_fps.clamp(15, 120),
            bitrate_bps: parse_bitrate_bps(&self.bitrate).unwrap_or(12_000_000),
        }
    }

    /// Return effective `turn_screen_off` honoring upstream `FrameRateRules` (120 FPS requires screen on).
    pub fn effective_turn_screen_off(&self) -> bool {
        let mut policy = FrameRatePolicy {
            target_fps: self.max_fps,
            turn_screen_off: self.turn_screen_off,
            prior_turn_screen_off: None,
        };
        policy.apply_fps(self.max_fps);
        policy.turn_screen_off
    }
}

/// Named user or built-in preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPreset {
    pub name: String,
    pub settings: SessionSettings,
}

/// Wireless ADB settings remembered across launches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionConfig {
    pub last_serial: String,
    pub wireless_host: String,
    pub wireless_port: u16,
    pub tcpip_port: u16,
}

impl Default for ConnectionConfig {
    fn default() -> Self {
        Self {
            last_serial: String::new(),
            wireless_host: String::new(),
            wireless_port: 5555,
            tcpip_port: 5555,
        }
    }
}

/// Custom tool binary paths (empty = prefer bundled `scrcpy`/`adb`, then system `PATH`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PathsConfig {
    pub scrcpy_path: String,
    pub adb_path: String,
}

/// Top-level persistent configuration stored at `~/.config/dx-manager/config.toml` (Linux)
/// or `%APPDATA%\dx-manager\config.toml` (Windows).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub active_preset: String,
    pub session: SessionSettings,
    pub paths: PathsConfig,
    pub connection: ConnectionConfig,
    pub presets: Vec<SessionPreset>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let presets = default_presets();
        Self {
            active_preset: presets[0].name.clone(),
            session: presets[0].settings.clone(),
            paths: PathsConfig::default(),
            connection: ConnectionConfig::default(),
            presets,
        }
    }
}

impl AppConfig {
    /// Cross-platform config file path (`~/.config/dx-manager/config.toml` on Linux,
    /// `%APPDATA%\dx-manager\config.toml` on Windows).
    pub fn default_path() -> PathBuf {
        if let Some(dirs) = ProjectDirs::from("io.github.abdullah_alabduly", "", "dx-manager") {
            return dirs.config_dir().join("config.toml");
        }
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join(".config").join("dx-manager").join("config.toml")
    }

    /// Persistent startup/crash log file path:
    /// - Linux: `~/.local/state/dx-manager/app.log` (honoring `$XDG_STATE_HOME`)
    /// - Windows: `%LOCALAPPDATA%\dx-manager\app.log`
    pub fn log_file_path() -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                return PathBuf::from(local).join("dx-manager").join("app.log");
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            if let Some(xdg) = std::env::var_os("XDG_STATE_HOME") {
                if !xdg.is_empty() {
                    return PathBuf::from(xdg).join("dx-manager").join("app.log");
                }
            }
            if let Some(home) = std::env::var_os("HOME") {
                return PathBuf::from(home)
                    .join(".local")
                    .join("state")
                    .join("dx-manager")
                    .join("app.log");
            }
        }
        if let Some(dirs) = ProjectDirs::from("io.github.abdullah_alabduly", "", "dx-manager") {
            return dirs
                .state_dir()
                .unwrap_or_else(|| dirs.data_local_dir())
                .join("app.log");
        }
        std::env::temp_dir().join("dx-manager-app.log")
    }

    /// Load configuration from `path` (or defaults if missing).
    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)?;
        let mut cfg: Self = toml::from_str(&raw)
            .map_err(|e| DexError::Config(format!("invalid config TOML: {e}")))?;
        if cfg.presets.is_empty() {
            cfg.presets = default_presets();
        }
        Ok(cfg)
    }

    /// Load configuration from the default cross-platform path.
    pub fn load_default() -> Self {
        let path = Self::default_path();
        Self::load_from(&path).unwrap_or_default()
    }

    /// Atomically persist configuration to `path`.
    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let serialized = toml::to_string_pretty(self)
            .map_err(|e| DexError::Config(format!("failed to serialize config: {e}")))?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, serialized)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Save configuration to the default cross-platform path.
    pub fn save_default(&self) -> Result<PathBuf> {
        let path = Self::default_path();
        self.save_to(&path)?;
        Ok(path)
    }

    /// Upsert a named preset with current session settings.
    pub fn save_preset(&mut self, name: impl Into<String>) {
        let name = name.into().trim().to_string();
        if name.is_empty() {
            return;
        }
        if let Some(existing) = self.presets.iter_mut().find(|p| p.name == name) {
            existing.settings = self.session.clone();
        } else {
            self.presets.push(SessionPreset {
                name: name.clone(),
                settings: self.session.clone(),
            });
        }
        self.active_preset = name;
    }

    /// Apply a preset by name if found.
    pub fn apply_preset(&mut self, name: &str) -> bool {
        if let Some(preset) = self.presets.iter().find(|p| p.name == name) {
            self.session = preset.settings.clone();
            self.active_preset = preset.name.clone();
            true
        } else {
            false
        }
    }

    /// Delete a preset by name (keeps at least 1 preset).
    pub fn delete_preset(&mut self, name: &str) -> bool {
        if self.presets.len() <= 1 {
            return false;
        }
        let before = self.presets.len();
        self.presets.retain(|p| p.name != name);
        let removed = self.presets.len() < before;
        if removed && self.active_preset == name {
            self.active_preset = self.presets[0].name.clone();
        }
        removed
    }
}

/// Built-in presets starting with **Auto (Match Monitor & Fullscreen)** and Authentic DeX Input.
pub fn default_presets() -> Vec<SessionPreset> {
    vec![
        SessionPreset {
            name: "Auto (Match Monitor & Fullscreen)".to_string(),
            settings: SessionSettings {
                mode: DisplayMode::NativeDex,
                auto_resolution: true,
                fullscreen: true,
                max_fps: 60,
                bitrate: "12M".to_string(),
                ..SessionSettings::default()
            },
        },
        SessionPreset {
            name: "Samsung DeX 1080p (Windowed)".to_string(),
            settings: SessionSettings {
                mode: DisplayMode::NativeDex,
                auto_resolution: false,
                width: 1920,
                height: 1080,
                dpi: 160,
                fullscreen: false,
                max_fps: 60,
                bitrate: "10M".to_string(),
                ..SessionSettings::default()
            },
        },
        SessionPreset {
            name: "Android Desktop Auto Fullscreen".to_string(),
            settings: SessionSettings {
                mode: DisplayMode::VirtualDisplay,
                auto_resolution: true,
                fullscreen: true,
                max_fps: 60,
                bitrate: "12M".to_string(),
                ..SessionSettings::default()
            },
        },
        SessionPreset {
            name: "Low Latency 720p (Wi-Fi Friendly)".to_string(),
            settings: SessionSettings {
                mode: DisplayMode::NativeDex,
                auto_resolution: false,
                width: 1280,
                height: 720,
                dpi: 140,
                fullscreen: false,
                max_fps: 60,
                bitrate: "4M".to_string(),
                video_codec: VideoCodec::H264,
                ..SessionSettings::default()
            },
        },
        SessionPreset {
            name: "Mirror Phone".to_string(),
            settings: SessionSettings {
                mode: DisplayMode::Mirror,
                auto_resolution: false,
                width: 1920,
                height: 1080,
                dpi: 160,
                fullscreen: false,
                max_fps: 60,
                bitrate: "8M".to_string(),
                turn_screen_off: false,
                ..SessionSettings::default()
            },
        },
    ]
}

/// Parse bitrate strings like `"8M"`, `"12m"`, `"8000K"`, or raw bps `"8000000"`.
pub fn parse_bitrate_bps(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let last = trimmed.chars().last()?;
    if last.is_ascii_alphabetic() {
        let num: f64 = trimmed[..trimmed.len() - 1].trim().parse().ok()?;
        let mult = match last.to_ascii_uppercase() {
            'K' => 1_000.0,
            'M' => 1_000_000.0,
            'G' => 1_000_000_000.0,
            _ => return None,
        };
        let val = (num * mult).round();
        if val > 0.0 && val <= u32::MAX as f64 {
            Some(val as u32)
        } else {
            None
        }
    } else {
        trimmed.parse::<u32>().ok().filter(|&v| v > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_preset_is_auto_fullscreen_with_authentic_dex_input() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.active_preset, "Auto (Match Monitor & Fullscreen)");
        assert!(cfg.session.auto_resolution);
        assert!(cfg.session.fullscreen);
        assert_eq!(cfg.session.keyboard_mode, KeyboardMode::Uhid);
        assert_eq!(cfg.session.mouse_mode, MouseMode::Sdk);
        assert!(cfg.session.authentic_dex_mouse_bind);
        assert_eq!(cfg.session.shortcut_mod, ShortcutMod::Rctrl);
    }

    #[test]
    fn config_round_trips_via_toml_file() {
        let dir = std::env::temp_dir().join(format!("dx-manager-cfg-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        let mut cfg = AppConfig::default();
        cfg.session.auto_resolution = false;
        cfg.session.width = 2560;
        cfg.session.height = 1440;
        cfg.session.dpi = 200;
        cfg.session.keyboard_mode = KeyboardMode::Sdk;
        cfg.save_preset("Ultra Sharp QHD");
        cfg.save_to(&path).unwrap();

        let loaded = AppConfig::load_from(&path).unwrap();
        assert!(!loaded.session.auto_resolution);
        assert_eq!(loaded.session.width, 2560);
        assert_eq!(loaded.session.height, 1440);
        assert_eq!(loaded.session.dpi, 200);
        assert_eq!(loaded.session.keyboard_mode, KeyboardMode::Sdk);
        assert_eq!(loaded.active_preset, "Ultra Sharp QHD");
        assert!(loaded.presets.iter().any(|p| p.name == "Ultra Sharp QHD"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_resolution_resolves_from_host_monitor() {
        let mon = HostMonitorInfo {
            width: 2560,
            height: 1440,
            scale_factor: 1.25,
            recommended_dpi: 230,
            source: "test".to_string(),
        };
        let mut s = SessionSettings {
            auto_resolution: true,
            ..SessionSettings::default()
        };
        assert_eq!(s.resolved_geometry(&mon), (2560, 1440, 230));
        s.auto_resolution = false;
        s.width = 1600;
        s.height = 900;
        s.dpi = 150;
        assert_eq!(s.resolved_geometry(&mon), (1600, 900, 150));
    }

    #[test]
    fn parses_bitrate_units() {
        assert_eq!(parse_bitrate_bps("8M"), Some(8_000_000));
        assert_eq!(parse_bitrate_bps("12.5m"), Some(12_500_000));
        assert_eq!(parse_bitrate_bps("4000K"), Some(4_000_000));
        assert_eq!(parse_bitrate_bps("16000000"), Some(16_000_000));
        assert_eq!(parse_bitrate_bps("bad"), None);
    }

    #[test]
    fn fps_120_enforces_screen_on_policy() {
        let mut s = SessionSettings {
            turn_screen_off: true,
            max_fps: 60,
            ..SessionSettings::default()
        };
        assert!(s.effective_turn_screen_off());
        s.max_fps = 120;
        assert!(!s.effective_turn_screen_off());
    }
}
