//! Cross-platform host monitor resolution & DPI scaling detector
//! supporting Linux (Wayland & X11) and Windows, with safe headless fallback.

use serde::{Deserialize, Serialize};

/// Detected primary host monitor geometry & recommended Android DeX DPI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostMonitorInfo {
    pub width: u32,
    pub height: u32,
    pub scale_factor: f32,
    pub recommended_dpi: u32,
    pub source: String,
}

impl Default for HostMonitorInfo {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
            recommended_dpi: 160,
            source: "default-1080p".to_string(),
        }
    }
}

impl HostMonitorInfo {
    /// Detect the primary host monitor cleanly without ever panicking (even in headless CI).
    pub fn detect_primary() -> Self {
        if let Some(info) = detect_via_display_info() {
            return info;
        }
        #[cfg(target_os = "linux")]
        if let Some(info) = detect_linux_drm_mode() {
            return info;
        }
        Self::default()
    }

    pub fn label(&self) -> String {
        format!(
            "{}×{} @ {:.0}% (DPI {})",
            self.width,
            self.height,
            self.scale_factor * 100.0,
            self.recommended_dpi
        )
    }
}

/// Compute an ergonomic Samsung DeX / Android Desktop DPI for a given monitor size & OS scale.
pub fn recommended_dex_dpi(width: u32, height: u32, scale_factor: f32) -> u32 {
    let base = if width >= 3400 || height >= 2000 {
        260.0
    } else if width >= 2400 || height >= 1350 {
        200.0
    } else if width >= 1800 || height >= 1000 {
        160.0
    } else {
        140.0
    };
    let scale = if scale_factor.is_finite() && (0.75..=3.0).contains(&scale_factor) {
        scale_factor
    } else {
        1.0
    };
    // Blend base DPI gently with OS scale factor so HiDPI laptops stay sharp & readable.
    let blended = if scale > 1.05 {
        base * (1.0 + (scale - 1.0) * 0.65)
    } else {
        base
    };
    let rounded = ((blended / 10.0).round() as u32) * 10;
    rounded.clamp(120, 480)
}

fn detect_via_display_info() -> Option<HostMonitorInfo> {
    let displays = display_info::DisplayInfo::all().ok()?;
    let chosen = displays
        .iter()
        .find(|d| d.is_primary)
        .or_else(|| displays.first())?;
    let scale = if chosen.scale_factor.is_finite() && chosen.scale_factor > 0.25 {
        chosen.scale_factor
    } else {
        1.0
    };
    // Ensure even pixel dimensions (required by H.264/H.265/AV1 hardware encoders).
    let raw_w = chosen.width;
    let raw_h = chosen.height;
    if raw_w < 640 || raw_h < 480 {
        return None;
    }
    let width = (raw_w.clamp(640, 3840)) & !1;
    let height = (raw_h.clamp(480, 2160)) & !1;
    Some(HostMonitorInfo {
        width,
        height,
        scale_factor: scale,
        recommended_dpi: recommended_dex_dpi(width, height, scale),
        source: "display-info".to_string(),
    })
}

#[cfg(target_os = "linux")]
fn detect_linux_drm_mode() -> Option<HostMonitorInfo> {
    let entries = std::fs::read_dir("/sys/class/drm").ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let status = std::fs::read_to_string(path.join("status")).unwrap_or_default();
        if status.trim() != "connected" {
            continue;
        }
        let modes = std::fs::read_to_string(path.join("modes")).unwrap_or_default();
        if let Some(first_mode) = modes.lines().next() {
            if let Some((w, h)) = parse_wxh(first_mode) {
                let width = w.clamp(640, 3840) & !1;
                let height = h.clamp(480, 2160) & !1;
                return Some(HostMonitorInfo {
                    width,
                    height,
                    scale_factor: 1.0,
                    recommended_dpi: recommended_dex_dpi(width, height, 1.0),
                    source: "linux-drm".to_string(),
                });
            }
        }
    }
    None
}

/// Parse `"1920x1080"` or `"2560x1440p"` into `(width, height)`.
pub fn parse_wxh(raw: &str) -> Option<(u32, u32)> {
    let trimmed = raw.trim();
    let (w_str, h_rest) = trimmed
        .split_once('x')
        .or_else(|| trimmed.split_once('X'))?;
    let w_digits: String = w_str.chars().take_while(|c| c.is_ascii_digit()).collect();
    let h_digits: String = h_rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    let w = w_digits.parse::<u32>().ok()?;
    let h = h_digits.parse::<u32>().ok()?;
    if w >= 640 && h >= 480 {
        Some((w, h))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_ergonomic_dpi_for_common_monitors() {
        assert_eq!(recommended_dex_dpi(1920, 1080, 1.0), 160);
        assert_eq!(recommended_dex_dpi(2560, 1440, 1.0), 200);
        assert_eq!(recommended_dex_dpi(3840, 2160, 1.5), 340);
        assert_eq!(recommended_dex_dpi(1366, 768, 1.0), 140);
    }

    #[test]
    fn detects_monitor_or_falls_back_safely_without_panicking() {
        let info = HostMonitorInfo::detect_primary();
        assert!(info.width >= 640 && info.height >= 480);
        assert!(info.recommended_dpi >= 120 && info.recommended_dpi <= 480);
    }

    #[test]
    fn parses_drm_mode_strings() {
        assert_eq!(parse_wxh("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_wxh("2560x1440p"), Some((2560, 1440)));
        assert_eq!(parse_wxh("bad"), None);
    }
}
