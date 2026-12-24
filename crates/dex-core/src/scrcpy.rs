//! Bundled & system `scrcpy` version detection parser and version-adaptive CLI argument builder,
//! applying the Authentic Samsung DeX Input profile (`--keyboard=uhid`, `--mouse-bind=++++:bhsn`,
//! `--shortcut-mod=rctrl`) across `scrcpy` 2.x, 3.x, 4.x, and 5.x seamlessly.

use crate::config::{KeyboardMode, MouseMode, SessionSettings};
use crate::error::{DexError, Result};
use crate::state::DisplayMode;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Parsed `scrcpy --version` runtime capabilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrcpyVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    pub sdl_major: u32,
    pub raw: String,
}

impl Default for ScrcpyVersion {
    fn default() -> Self {
        Self {
            major: 5,
            minor: 2,
            patch: 0,
            sdl_major: 3,
            raw: "5.2".to_string(),
        }
    }
}

impl fmt::Display for ScrcpyVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}.{}.{} (SDL {})",
            self.major, self.minor, self.patch, self.sdl_major
        )
    }
}

impl ScrcpyVersion {
    /// Parse `scrcpy --version` stdout/stderr (supports 2.x, 3.x, 4.x, and bundled 5.2).
    pub fn parse(output: &str) -> Option<Self> {
        let mut major = None;
        let mut minor = 0u32;
        let mut patch = 0u32;
        let mut raw = String::new();
        let mut sdl_major = None;

        for line in output.lines() {
            let trimmed = line.trim();
            if major.is_none() {
                if let Some(rest) = strip_ascii_prefix_ignore_case(trimmed, "scrcpy ") {
                    let token = rest.split_whitespace().next().unwrap_or("");
                    let clean = token.trim_start_matches('v');
                    let mut nums = clean.split('.');
                    if let (Some(maj_s), Some(min_s)) = (nums.next(), nums.next()) {
                        let maj_digits: String =
                            maj_s.chars().take_while(|c| c.is_ascii_digit()).collect();
                        let min_digits: String =
                            min_s.chars().take_while(|c| c.is_ascii_digit()).collect();
                        if let (Ok(maj), Ok(min)) =
                            (maj_digits.parse::<u32>(), min_digits.parse::<u32>())
                        {
                            let pat = nums
                                .next()
                                .and_then(|p| {
                                    let d: String =
                                        p.chars().take_while(|c| c.is_ascii_digit()).collect();
                                    d.parse::<u32>().ok()
                                })
                                .unwrap_or(0);
                            major = Some(maj);
                            minor = min;
                            patch = pat;
                            raw = clean.to_string();
                        }
                    }
                }
            }
            if sdl_major.is_none() {
                if let Some(idx) = trimmed.to_ascii_lowercase().find("sdl:") {
                    let after = trimmed[idx + 4..].trim();
                    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if let Ok(sdl) = digits.parse::<u32>() {
                        sdl_major = Some(sdl);
                    }
                }
            }
        }

        let major = major?;
        let sdl_major = sdl_major.unwrap_or(if major >= 4 { 3 } else { 2 });
        Some(Self {
            major,
            minor,
            patch,
            sdl_major,
            raw,
        })
    }

    pub const fn at_least(&self, major: u32, minor: u32) -> bool {
        self.major > major || (self.major == major && self.minor >= minor)
    }

    /// `--new-display=WxH/DPI` and `--start-app=` were introduced in scrcpy 3.0.
    pub const fn supports_new_display(&self) -> bool {
        self.major >= 3
    }

    /// `--mouse=uhid`, `--keyboard=uhid`, and `--mouse-bind` were introduced in scrcpy 2.4.
    pub const fn supports_uhid(&self) -> bool {
        self.at_least(2, 4)
    }

    /// `--mouse-bind=++++:bhsn` (fixes Right-Click = Back in SDK mouse mode) requires scrcpy >= 2.4.
    pub const fn supports_mouse_bind(&self) -> bool {
        self.at_least(2, 4)
    }

    /// `--no-power-on` was introduced in scrcpy 2.1.
    pub const fn supports_no_power_on(&self) -> bool {
        self.at_least(2, 1)
    }

    /// `scrcpy` v4+ uses `--keep-active` instead of `--stay-awake`.
    pub const fn supports_keep_active(&self) -> bool {
        self.major >= 4
    }

    /// `scrcpy` v5+ supports `--hwdec=auto`.
    pub const fn supports_hwdec_auto(&self) -> bool {
        self.major >= 5
    }

    /// `--no-clipboard-autosync` is supported from scrcpy 1.24+.
    pub const fn supports_no_clipboard_autosync(&self) -> bool {
        self.at_least(1, 24)
    }
}

/// Target display specification resolved before invoking `scrcpy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrcpyDisplayTarget {
    /// Samsung Native DeX secondary display created by `dxm-native-dex.jar` (`display_id > 0`).
    ExistingDisplay(u32),
    /// Virtual Display / Android Desktop Mode via `--new-display=WxH/DPI`.
    NewVirtualDisplay { width: u32, height: u32, dpi: u32 },
    /// Standard mirror of the phone's primary display.
    PrimaryMirror,
}

/// Built invocation ready for `tokio::process::Command`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrcpyInvocation {
    pub args: Vec<String>,
    pub warnings: Vec<String>,
}

const RESERVED_LONG_OPTIONS: &[&str] = &[
    "--serial",
    "--select-usb",
    "--select-tcpip",
    "--tcpip",
    "--display-id",
    "--new-display",
    "--no-window",
    "--no-video",
    "--no-video-playback",
    "--no-playback",
    "--no-cleanup",
    "--kill-adb-on-close",
    "--otg",
    "--turn-screen-off",
    "--no-power-on",
    "--max-fps",
    "--stay-awake",
    "--keep-active",
];

const RESERVED_SHORT_OPTIONS: &[char] = &['s', 'S', 'd', 'e', 'w'];

/// Validate user-supplied `extra_args` and split into argv tokens safely (respecting quotes).
pub fn parse_and_validate_extra_args(raw: &str) -> Result<Vec<String>> {
    let tokens = tokenize_shell_args(raw)?;
    for token in &tokens {
        let opt = token.split('=').next().unwrap_or(token.as_str());
        if RESERVED_LONG_OPTIONS
            .iter()
            .any(|r| r.eq_ignore_ascii_case(opt))
        {
            return Err(DexError::Config(format!(
                "extra argument `{token}` is managed by DX Manager; configure it in the UI instead"
            )));
        }
        if opt.starts_with('-') && !opt.starts_with("--") && opt.len() >= 2 {
            for ch in opt[1..].chars() {
                if RESERVED_SHORT_OPTIONS.contains(&ch) {
                    return Err(DexError::Config(format!(
                        "extra short flag `{token}` is managed by DX Manager; configure it in the UI instead"
                    )));
                }
            }
        }
    }
    Ok(tokens)
}

/// Build a version-adapted `scrcpy` CLI argument vector implementing Authentic Samsung DeX Input.
pub fn build_scrcpy_invocation(
    serial: &str,
    device_label: &str,
    settings: &SessionSettings,
    target: &ScrcpyDisplayTarget,
    version: &ScrcpyVersion,
) -> Result<ScrcpyInvocation> {
    let serial = serial.trim();
    if serial.is_empty() {
        return Err(DexError::Config("device serial must not be empty".into()));
    }

    let extra_tokens = parse_and_validate_extra_args(&settings.extra_args)?;
    let mut args = Vec::with_capacity(30);
    let mut warnings = Vec::new();

    // 1. Target device serial.
    args.push("--serial".to_string());
    args.push(serial.to_string());

    // 2. Display target (Native DeX / Virtual Display / Single-App / Mirror).
    match target {
        ScrcpyDisplayTarget::ExistingDisplay(display_id) => {
            if *display_id == 0 && settings.mode == DisplayMode::NativeDex {
                return Err(DexError::Protocol(
                    "refusing to launch Samsung Native DeX on display_id=0 (phone screen)".into(),
                ));
            }
            args.push("--display-id".to_string());
            args.push(display_id.to_string());
        }
        ScrcpyDisplayTarget::NewVirtualDisplay { width, height, dpi } => {
            if !version.supports_new_display() {
                return Err(DexError::Config(format!(
                    "Virtual Display (--new-display) requires scrcpy >= 3.0, but detected scrcpy {}.",
                    version.raw
                )));
            }
            args.push(format!("--new-display={width}x{height}/{dpi}"));
        }
        ScrcpyDisplayTarget::PrimaryMirror => {}
    }

    // 3. Video codec, bitrate & max FPS.
    args.push(format!(
        "--video-codec={}",
        settings.video_codec.as_scrcpy_name()
    ));

    let bitrate = settings.bitrate.trim();
    if !bitrate.is_empty() {
        args.push(format!("--video-bit-rate={bitrate}"));
    }

    if settings.max_fps > 0 {
        args.push(format!("--max-fps={}", settings.max_fps.clamp(15, 120)));
    }

    // 4. Audio forwarding or mute.
    if !settings.enable_audio {
        args.push("--no-audio".to_string());
    } else {
        args.push(format!(
            "--audio-codec={}",
            settings.audio_codec.as_scrcpy_name()
        ));
    }

    // 5. Window presentation flags.
    let title = if settings.window_title.trim().is_empty() {
        if device_label.trim().is_empty() {
            "DX Manager - DeX Station".to_string()
        } else {
            format!("DX Manager - {}", device_label.trim())
        }
    } else if device_label.trim().is_empty() {
        settings.window_title.trim().to_string()
    } else {
        format!("{} ({})", settings.window_title.trim(), device_label.trim())
    };
    args.push("--window-title".to_string());
    args.push(title);

    if settings.fullscreen {
        args.push("--fullscreen".to_string());
    }
    if settings.borderless {
        args.push("--window-borderless".to_string());
    }
    if settings.always_on_top {
        args.push("--always-on-top".to_string());
    }

    // 6. Hardware decoding auto-hint on scrcpy v5+ (unless user explicitly passed --hwdec).
    if version.supports_hwdec_auto()
        && !extra_tokens
            .iter()
            .any(|t| t == "--hwdec" || t.starts_with("--hwdec="))
    {
        args.push("--hwdec=auto".to_string());
    }

    // 7. Authentic Samsung DeX Input: Mouse + `--mouse-bind=++++:bhsn` (fixes Right-Click = Back!)
    match settings.mouse_mode {
        MouseMode::Uhid => {
            if version.supports_uhid() {
                args.push("--mouse=uhid".to_string());
            } else {
                warnings.push(format!(
                    "scrcpy {} does not support --mouse=uhid; falling back to --mouse=sdk",
                    version.raw
                ));
                args.push("--mouse=sdk".to_string());
            }
        }
        MouseMode::Sdk => args.push("--mouse=sdk".to_string()),
        MouseMode::Aoa => args.push("--mouse=aoa".to_string()),
    }

    if settings.authentic_dex_mouse_bind
        && version.supports_mouse_bind()
        && !extra_tokens
            .iter()
            .any(|t| t == "--mouse-bind" || t.starts_with("--mouse-bind="))
    {
        // Forward Right-Click/Middle-Click natively to Samsung DeX context menus; Shift+Right-Click = Back.
        args.push("--mouse-bind=++++:bhsn".to_string());
    }

    // 8. Authentic Samsung DeX Keyboard: `--keyboard=uhid` by default (Ctrl+S/C/V/Z/A, Alt+Tab, AR/EN).
    match settings.keyboard_mode {
        KeyboardMode::Uhid => {
            if version.supports_uhid() {
                args.push("--keyboard=uhid".to_string());
            } else {
                warnings.push(format!(
                    "scrcpy {} does not support --keyboard=uhid; falling back to --keyboard=sdk",
                    version.raw
                ));
                args.push("--keyboard=sdk".to_string());
            }
        }
        KeyboardMode::Sdk => args.push("--keyboard=sdk".to_string()),
    }

    // 9. Clipboard auto-sync & non-intrusive shortcut modifier (`rctrl` by default!).
    if !settings.clipboard_autosync && version.supports_no_clipboard_autosync() {
        args.push("--no-clipboard-autosync".to_string());
    }
    args.push(format!(
        "--shortcut-mod={}",
        settings.shortcut_mod.as_scrcpy_name()
    ));

    // 10. Power & screen management (preserving upstream 120 FPS safety policy).
    if settings.stay_awake {
        if version.supports_keep_active() {
            args.push("--keep-active".to_string());
        } else {
            args.push("--stay-awake".to_string());
        }
    }

    if settings.effective_turn_screen_off() {
        args.push("--turn-screen-off".to_string());
        if version.supports_no_power_on() {
            args.push("--no-power-on".to_string());
        }
    } else if settings.turn_screen_off && settings.max_fps >= 120 {
        warnings.push(
            "120 FPS mode keeps the phone display on to prevent Samsung refresh-rate throttling"
                .to_string(),
        );
    }

    // 11. Optional Single-App launcher (`--start-app=[+]pkg`, scrcpy >= 3.0).
    let start_app = settings.start_app.trim();
    if !start_app.is_empty() {
        if version.supports_new_display() {
            let formatted = if settings.force_stop_start_app && !start_app.starts_with('+') {
                format!("+{start_app}")
            } else {
                start_app.to_string()
            };
            args.push(format!("--start-app={formatted}"));
        } else {
            warnings.push(format!(
                "scrcpy {} does not support --start-app; ignoring `{start_app}`",
                version.raw
            ));
        }
    }

    // 12. Validated user extra arguments.
    args.extend(extra_tokens);

    Ok(ScrcpyInvocation { args, warnings })
}

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() {
        return None;
    }
    if s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes()) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn tokenize_shell_args(raw: &str) -> Result<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;

    for ch in raw.chars() {
        if escape {
            current.push(ch);
            escape = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escape = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }

    if in_single || in_double {
        return Err(DexError::Config(
            "unclosed quote in extra scrcpy arguments".into(),
        ));
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ShortcutMod;

    #[test]
    fn parses_scrcpy_versions_across_generations() {
        let v24 = ScrcpyVersion::parse(
            "scrcpy 2.4 <https://github.com/Genymobile/scrcpy>\nDependencies:\n - SDL: 2.30.0",
        )
        .unwrap();
        assert_eq!(
            (v24.major, v24.minor, v24.patch, v24.sdl_major),
            (2, 4, 0, 2)
        );
        assert!(v24.supports_uhid());
        assert!(v24.supports_mouse_bind());
        assert!(!v24.supports_new_display());

        let v52 = ScrcpyVersion::parse(
            "scrcpy 5.2 <https://github.com/Genymobile/scrcpy>\n - SDL: 3.4.22 / 3.4.22",
        )
        .unwrap();
        assert_eq!(
            (v52.major, v52.minor, v52.patch, v52.sdl_major),
            (5, 2, 0, 3)
        );
        assert!(v52.supports_keep_active());
        assert!(v52.supports_hwdec_auto());
        assert!(v52.supports_new_display());
    }

    #[test]
    fn emits_authentic_samsung_dex_input_flags_and_protects_laptop_shortcuts() {
        let settings = SessionSettings::default();
        let v52 = ScrcpyVersion::default();

        // Rejects display_id=0 in Native DeX mode
        assert!(build_scrcpy_invocation(
            "R5CT100",
            "Galaxy S24",
            &settings,
            &ScrcpyDisplayTarget::ExistingDisplay(0),
            &v52,
        )
        .is_err());

        let inv = build_scrcpy_invocation(
            "R5CT100",
            "Galaxy S24",
            &settings,
            &ScrcpyDisplayTarget::ExistingDisplay(3),
            &v52,
        )
        .unwrap();
        assert!(inv.args.windows(2).any(|w| w == ["--display-id", "3"]));
        assert!(inv.args.contains(&"--keyboard=uhid".to_string()));
        assert!(inv.args.contains(&"--mouse=sdk".to_string()));
        assert!(inv.args.contains(&"--mouse-bind=++++:bhsn".to_string()));
        assert!(inv.args.contains(&"--shortcut-mod=rctrl".to_string()));
        assert!(inv.args.contains(&"--fullscreen".to_string()));
        assert!(inv.args.contains(&"--hwdec=auto".to_string()));
        assert!(inv.args.contains(&"--keep-active".to_string()));
        assert!(!inv.args.contains(&"--no-clipboard-autosync".to_string()));
    }

    #[test]
    fn supports_compound_shortcut_mod_and_v3_adaptation() {
        let settings = SessionSettings {
            mode: DisplayMode::VirtualDisplay,
            shortcut_mod: ShortcutMod::LctrlLalt,
            enable_audio: false,
            clipboard_autosync: false,
            start_app: "com.android.chrome".to_string(),
            force_stop_start_app: true,
            ..SessionSettings::default()
        };
        let target = ScrcpyDisplayTarget::NewVirtualDisplay {
            width: 2560,
            height: 1440,
            dpi: 200,
        };
        let v31 = ScrcpyVersion::parse("scrcpy 3.1.1\n - SDL: 2.30.8").unwrap();
        let inv = build_scrcpy_invocation("SER", "S24", &settings, &target, &v31).unwrap();
        assert!(inv
            .args
            .contains(&"--new-display=2560x1440/200".to_string()));
        assert!(inv.args.contains(&"--shortcut-mod=lctrl+lalt".to_string()));
        assert!(inv.args.contains(&"--stay-awake".to_string()));
        assert!(!inv.args.contains(&"--hwdec=auto".to_string()));
        assert!(inv.args.contains(&"--no-audio".to_string()));
        assert!(inv.args.contains(&"--no-clipboard-autosync".to_string()));
        assert!(inv
            .args
            .contains(&"--start-app=+com.android.chrome".to_string()));
    }

    #[test]
    fn rejects_reserved_extra_arguments() {
        assert!(parse_and_validate_extra_args("--video-buffer=20").is_ok());
        assert!(parse_and_validate_extra_args("--display-id=0").is_err());
        assert!(parse_and_validate_extra_args("-S").is_err());
        assert!(parse_and_validate_extra_args("--new-display=1920x1080").is_err());
    }
}
