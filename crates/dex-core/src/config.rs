//! Offline-first configuration, saved session presets, and TOML persistence
//! (`~/.config/dx-manager/config.toml`), faithfully porting upstream `AppSettings.cs`.

use crate::error::{DexError, Result};
use crate::state::{DisplayMode, FrameRatePolicy};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Video codec passed to system `scrcpy`.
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

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::H265,
            2 => Self::Av1,
            _ => Self::H264,
        }
    }

    pub const fn to_index(self) -> u32 {
        match self {
            Self::H264 => 0,
            Self::H265 => 1,
            Self::Av1 => 2,
        }
    }
}

/// Audio codec passed to system `scrcpy`.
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

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Aac,
            2 => Self::Flac,
            3 => Self::Raw,
            _ => Self::Opus,
        }
    }

    pub const fn to_index(self) -> u32 {
        match self {
            Self::Opus => 0,
            Self::Aac => 1,
            Self::Flac => 2,
            Self::Raw => 3,
        }
    }
}

/// Mouse injection mode for `scrcpy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MouseMode {
    /// Virtual USB HID mouse via kernel UHID (`--mouse=uhid`, seamless DeX cursor).
    #[default]
    Uhid,
    /// Android InputManager SDK injection (`--mouse=sdk`, no cursor lock).
    Sdk,
    /// Android Open Accessory HID (`--mouse=aoa`, USB-only hardware HID).
    Aoa,
}

impl MouseMode {
    pub const ALL: [Self; 3] = [Self::Uhid, Self::Sdk, Self::Aoa];

    pub const fn as_scrcpy_name(self) -> &'static str {
        match self {
            Self::Uhid => "uhid",
            Self::Sdk => "sdk",
            Self::Aoa => "aoa",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Uhid => "UHID (Native Desktop Cursor)",
            Self::Sdk => "SDK (Seamless Pointer / No Grab)",
            Self::Aoa => "AOA (USB Hardware HID)",
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Sdk,
            2 => Self::Aoa,
            _ => Self::Uhid,
        }
    }

    pub const fn to_index(self) -> u32 {
        match self {
            Self::Uhid => 0,
            Self::Sdk => 1,
            Self::Aoa => 2,
        }
    }
}

/// Keyboard injection mode for `scrcpy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum KeyboardMode {
    /// Virtual USB HID keyboard (`--keyboard=uhid`, full physical layouts including Arabic & English).
    #[default]
    Uhid,
    /// Android SDK text & key injection (`--keyboard=sdk`, host IME / Arabic & English Unicode).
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
            Self::Uhid => "UHID (Physical Keyboard / Phone Layouts)",
            Self::Sdk => "SDK (Host IME / Arabic & English Direct)",
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Sdk,
            _ => Self::Uhid,
        }
    }

    pub const fn to_index(self) -> u32 {
        match self {
            Self::Uhid => 0,
            Self::Sdk => 1,
        }
    }
}

/// Shortcut modifier key passed to `scrcpy --shortcut-mod`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ShortcutMod {
    #[default]
    Lalt,
    Lctrl,
    Lsuper,
    Ralt,
}

impl ShortcutMod {
    pub const ALL: [Self; 4] = [Self::Lalt, Self::Lctrl, Self::Lsuper, Self::Ralt];

    pub const fn as_scrcpy_name(self) -> &'static str {
        match self {
            Self::Lalt => "lalt",
            Self::Lctrl => "lctrl",
            Self::Lsuper => "lsuper",
            Self::Ralt => "ralt",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Lalt => "Left Alt (lalt)",
            Self::Lctrl => "Left Ctrl (lctrl)",
            Self::Lsuper => "Left Super / Win (lsuper)",
            Self::Ralt => "Right Alt (ralt)",
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Lctrl,
            2 => Self::Lsuper,
            3 => Self::Ralt,
            _ => Self::Lalt,
        }
    }

    pub const fn to_index(self) -> u32 {
        match self {
            Self::Lalt => 0,
            Self::Lctrl => 1,
            Self::Lsuper => 2,
            Self::Ralt => 3,
        }
    }
}

/// Common display resolution presets matching upstream DX-Manager.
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
        name: "1600×900 (HD+ Default)",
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
        default_dpi: 220,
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
            bitrate_bps: 8_000_000,
        }
    }
}

/// All session-tunable parameters that can be saved/loaded as a named preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionSettings {
    pub mode: DisplayMode,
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
            width: 1920,
            height: 1080,
            dpi: 160,
            max_fps: 60,
            bitrate: "8M".to_string(),
            video_codec: VideoCodec::H264,
            enable_audio: true,
            audio_codec: AudioCodec::Opus,
            keep_bluetooth_audio: false,
            turn_screen_off: true,
            stay_awake: true,
            fullscreen: false,
            borderless: false,
            always_on_top: false,
            mouse_mode: MouseMode::Uhid,
            keyboard_mode: KeyboardMode::Uhid,
            clipboard_autosync: true,
            shortcut_mod: ShortcutMod::Lalt,
            window_title: "DX Manager - DeX Station".to_string(),
            start_app: String::new(),
            force_stop_start_app: false,
            extra_args: String::new(),
        }
    }
}

impl SessionSettings {
    /// Convert geometry/FPS/bitrate into [`DisplayConfig`] for Native DeX helper launch.
    pub fn to_display_config(&self) -> DisplayConfig {
        DisplayConfig {
            width: self.width.clamp(640, 3840),
            height: self.height.clamp(480, 2160),
            dpi: self.dpi.clamp(120, 480),
            max_fps: self.max_fps.clamp(15, 120),
            bitrate_bps: parse_bitrate_bps(&self.bitrate).unwrap_or(8_000_000),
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

/// Custom tool binary paths (empty = auto-detect on `PATH`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PathsConfig {
    pub scrcpy_path: String,
    pub adb_path: String,
}

/// Top-level persistent configuration stored at `~/.config/dx-manager/config.toml`.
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
    /// Default XDG config path (`~/.config/dx-manager/config.toml`).
    pub fn default_path() -> PathBuf {
        if let Some(dirs) = ProjectDirs::from("io.github.abdullah_alabduly", "", "dx-manager") {
            return dirs.config_dir().join("config.toml");
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        home.join(".config").join("dx-manager").join("config.toml")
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

    /// Load configuration from the default XDG path.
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

    /// Save configuration to the default XDG path.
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

/// Built-in presets matching common Samsung DeX & Android Desktop scenarios.
pub fn default_presets() -> Vec<SessionPreset> {
    vec![
        SessionPreset {
            name: "Samsung DeX 1080p".to_string(),
            settings: SessionSettings {
                mode: DisplayMode::NativeDex,
                width: 1920,
                height: 1080,
                dpi: 160,
                max_fps: 60,
                bitrate: "10M".to_string(),
                ..SessionSettings::default()
            },
        },
        SessionPreset {
            name: "Samsung DeX 1600×900 (Classic)".to_string(),
            settings: SessionSettings {
                mode: DisplayMode::NativeDex,
                width: 1600,
                height: 900,
                dpi: 150,
                max_fps: 60,
                bitrate: "8M".to_string(),
                ..SessionSettings::default()
            },
        },
        SessionPreset {
            name: "Android Desktop 1080p (Virtual Display)".to_string(),
            settings: SessionSettings {
                mode: DisplayMode::VirtualDisplay,
                width: 1920,
                height: 1080,
                dpi: 160,
                max_fps: 60,
                bitrate: "10M".to_string(),
                ..SessionSettings::default()
            },
        },
        SessionPreset {
            name: "Low Latency 720p (Wi-Fi Friendly)".to_string(),
            settings: SessionSettings {
                mode: DisplayMode::NativeDex,
                width: 1280,
                height: 720,
                dpi: 140,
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
                width: 1920,
                height: 1080,
                dpi: 160,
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
    fn config_round_trips_via_toml_file() {
        let dir = std::env::temp_dir().join(format!("dx-manager-cfg-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        let mut cfg = AppConfig::default();
        cfg.session.width = 2560;
        cfg.session.height = 1440;
        cfg.session.dpi = 220;
        cfg.session.keyboard_mode = KeyboardMode::Sdk;
        cfg.save_preset("Ultra Sharp QHD");
        cfg.save_to(&path).unwrap();

        let loaded = AppConfig::load_from(&path).unwrap();
        assert_eq!(loaded.session.width, 2560);
        assert_eq!(loaded.session.height, 1440);
        assert_eq!(loaded.session.dpi, 220);
        assert_eq!(loaded.session.keyboard_mode, KeyboardMode::Sdk);
        assert_eq!(loaded.active_preset, "Ultra Sharp QHD");
        assert!(loaded.presets.iter().any(|p| p.name == "Ultra Sharp QHD"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preset_apply_and_delete_preserves_at_least_one() {
        let mut cfg = AppConfig::default();
        assert!(cfg.apply_preset("Low Latency 720p (Wi-Fi Friendly)"));
        assert_eq!(cfg.session.width, 1280);
        assert_eq!(cfg.session.bitrate, "4M");
        assert!(cfg.delete_preset("Mirror Phone"));
        assert!(!cfg.presets.iter().any(|p| p.name == "Mirror Phone"));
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
