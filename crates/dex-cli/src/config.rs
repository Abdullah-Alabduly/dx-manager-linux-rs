//! XDG-compliant TOML configuration loader (`~/.config/dx-manager/config.toml`).

use dex_core::protocol::scrcpy::{AudioCodec, VideoCodec};
use dex_core::{DisplayConfig, DisplayMode, FrameRatePolicy};
use dex_input::KeyTranslatorConfig;
use dex_media::DecoderPreference;
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub display_mode: DisplayMode,
    pub display: DisplayConfig,
    pub frame_rate_policy: FrameRatePolicy,
    pub video_codec: VideoCodec,
    pub audio_codec: AudioCodec,
    pub enable_audio: bool,
    pub decoder: String,
    pub export_dmabuf: bool,
    /// Clean Samsung DeX desktop with zero HUD clutter by default (toggle anytime with `Alt+I` or `--hud`).
    pub show_hud: bool,
    pub fullscreen: bool,
    pub dynamic_resize: bool,
    pub prefer_usb: bool,
    pub keep_bluetooth_audio: bool,
    pub restore_stay_awake_on_stop: bool,
    pub wifi_fallback: Option<String>,
    pub scrcpy_server_path: Option<PathBuf>,
    pub native_dex_jar_path: Option<PathBuf>,
    pub scroll_lock_enter_toggle: bool,
    pub hangul_to_shift_space: bool,
    pub right_shift_compat: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            display_mode: DisplayMode::NativeDex,
            display: DisplayConfig::default(),
            frame_rate_policy: FrameRatePolicy::default(),
            video_codec: VideoCodec::H264,
            audio_codec: AudioCodec::Opus,
            enable_audio: true,
            decoder: "auto".to_string(),
            export_dmabuf: true,
            show_hud: false,
            fullscreen: false,
            dynamic_resize: true,
            prefer_usb: true,
            keep_bluetooth_audio: true,
            restore_stay_awake_on_stop: true,
            wifi_fallback: None,
            scrcpy_server_path: None,
            native_dex_jar_path: None,
            scroll_lock_enter_toggle: true,
            hangul_to_shift_space: true,
            right_shift_compat: false,
        }
    }
}

impl AppConfig {
    pub fn default_path() -> PathBuf {
        if let Some(dirs) = ProjectDirs::from("io", "dx-manager", "dx-manager") {
            dirs.config_dir().join("config.toml")
        } else {
            PathBuf::from("dx-manager.toml")
        }
    }

    pub fn journal_dir() -> PathBuf {
        if let Some(dirs) = ProjectDirs::from("io", "dx-manager", "dx-manager") {
            dirs.config_dir().join("native-dex")
        } else {
            std::env::temp_dir().join("dx-manager-native-dex")
        }
    }

    pub fn load(path: Option<&Path>) -> anyhow::Result<Self> {
        let p = path.map(PathBuf::from).unwrap_or_else(Self::default_path);
        if !p.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&p)?;
        let cfg: Self = toml::from_str(&text)?;
        Ok(cfg)
    }

    pub fn save(&self, path: Option<&Path>) -> anyhow::Result<PathBuf> {
        let p = path.map(PathBuf::from).unwrap_or_else(Self::default_path);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        std::fs::write(&p, text)?;
        Ok(p)
    }

    pub fn decoder_preference(&self) -> DecoderPreference {
        match self.decoder.to_ascii_lowercase().as_str() {
            "vaapi" | "va-api" => DecoderPreference::VaApi,
            "nvdec" | "cuda" => DecoderPreference::Nvdec,
            "sw" | "software" | "cpu" => DecoderPreference::Software,
            _ => DecoderPreference::Auto,
        }
    }

    pub fn key_translator_config(&self) -> KeyTranslatorConfig {
        KeyTranslatorConfig {
            scroll_lock_enter_toggle: self.scroll_lock_enter_toggle,
            hangul_to_shift_space: self.hangul_to_shift_space,
            right_shift_compat: self.right_shift_compat,
        }
    }
}
