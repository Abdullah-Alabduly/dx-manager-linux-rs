//! Zero-allocation toggleable performance HUD overlay rendered via an embedded 5x7/8x8 bitmap
//! font atlas directly inside the `wgpu` pass (`Alt+I`).

use bytemuck::{Pod, Zeroable};
use dex_core::{HwAccelKind, TelemetrySnapshot};
use std::fmt::Write as _;

pub const MAX_HUD_INSTANCES: usize = 256;
const ATLAS_COLS: u32 = 16;
const ATLAS_ROWS: u32 = 6;
const CELL_PX: u32 = 8;
pub const ATLAS_WIDTH: u32 = ATLAS_COLS * CELL_PX;
pub const ATLAS_HEIGHT: u32 = ATLAS_ROWS * CELL_PX;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, Pod, Zeroable)]
pub struct GlyphInstance {
    pub rect_px: [f32; 4],
    pub uv_rect: [f32; 4],
    pub color: [f32; 4],
}

/// Fixed-capacity stack string writer guaranteeing zero heap allocations when formatting HUD text.
struct StackText {
    buf: [u8; 160],
    len: usize,
}

impl StackText {
    fn new() -> Self {
        Self {
            buf: [0u8; 160],
            len: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl std::fmt::Write for StackText {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let bytes = s.as_bytes();
        let avail = self.buf.len().saturating_sub(self.len);
        let n = bytes.len().min(avail);
        self.buf[self.len..self.len + n].copy_from_slice(&bytes[..n]);
        self.len += n;
        Ok(())
    }
}

/// Pre-allocated HUD instance generator (zero heap allocations per frame).
pub struct HudOverlay {
    pub visible: bool,
    instances: [GlyphInstance; MAX_HUD_INSTANCES],
    count: usize,
}

impl HudOverlay {
    pub fn new(visible: bool) -> Self {
        Self {
            visible,
            instances: [GlyphInstance::default(); MAX_HUD_INSTANCES],
            count: 0,
        }
    }

    /// Populate instanced quads for the HUD telemetry banner without allocating.
    pub fn build(
        &mut self,
        telemetry: &TelemetrySnapshot,
        video_w: u32,
        video_h: u32,
        backend: HwAccelKind,
        scale: f32,
    ) -> &[GlyphInstance] {
        self.count = 0;
        if !self.visible {
            return &[];
        }

        let mut line1 = StackText::new();
        let _ = write!(
            line1,
            "DX-MGR  FPS:{:5.1}  DEC:{:4.1}ms  RND:{:4.1}ms  E2E:{:4.1}ms",
            telemetry.fps, telemetry.decode_avg_ms, telemetry.render_avg_ms, telemetry.e2e_avg_ms
        );

        let mut line2 = StackText::new();
        let _ = write!(
            line2,
            "DROP:{:<4}  RSS:{:5.1}MB  {}x{}  {}",
            telemetry.dropped_frames,
            telemetry.rss_mb,
            video_w,
            video_h,
            backend.label()
        );

        let s = scale.clamp(1.0, 3.0);
        let glyph_w = 8.0 * s;
        let glyph_h = 10.0 * s;
        let pad_x = 12.0 * s;
        let pad_y = 10.0 * s;
        let max_cols = line1.as_bytes().len().max(line2.as_bytes().len()) as f32;
        let box_w = max_cols * glyph_w + pad_x * 2.0;
        let box_h = glyph_h * 2.0 + pad_y * 2.5;

        // Translucent dark slate background pill.
        self.push_instance(GlyphInstance {
            rect_px: [14.0 * s, 14.0 * s, box_w, box_h],
            uv_rect: [-1.0, -1.0, 0.0, 0.0],
            color: [0.05, 0.08, 0.13, 0.84],
        });

        // Accent left status bar (emerald green when E2E < 16ms, amber otherwise).
        let bar_color = if telemetry.e2e_avg_ms <= 16.0 {
            [0.18, 0.85, 0.56, 0.98]
        } else {
            [0.98, 0.72, 0.20, 0.98]
        };
        self.push_instance(GlyphInstance {
            rect_px: [14.0 * s, 14.0 * s, 4.0 * s, box_h],
            uv_rect: [-1.0, -1.0, 0.0, 0.0],
            color: bar_color,
        });

        self.emit_line(
            line1.as_bytes(),
            14.0 * s + pad_x,
            14.0 * s + pad_y,
            glyph_w,
            glyph_h,
            [0.92, 0.97, 1.0, 1.0],
        );
        self.emit_line(
            line2.as_bytes(),
            14.0 * s + pad_x,
            14.0 * s + pad_y + glyph_h + 4.0 * s,
            glyph_w,
            glyph_h,
            [0.65, 0.86, 0.98, 1.0],
        );

        &self.instances[..self.count]
    }

    fn emit_line(
        &mut self,
        bytes: &[u8],
        start_x: f32,
        y: f32,
        glyph_w: f32,
        glyph_h: f32,
        color: [f32; 4],
    ) {
        for (i, &b) in bytes.iter().enumerate() {
            if b == b' ' {
                continue;
            }
            let idx = b.clamp(32, 126) - 32;
            let col = (idx as u32) % ATLAS_COLS;
            let row = (idx as u32) / ATLAS_COLS;
            let u0 = (col * CELL_PX) as f32 / ATLAS_WIDTH as f32;
            let v0 = (row * CELL_PX) as f32 / ATLAS_HEIGHT as f32;
            let u1 = ((col + 1) * CELL_PX) as f32 / ATLAS_WIDTH as f32;
            let v1 = ((row + 1) * CELL_PX) as f32 / ATLAS_HEIGHT as f32;
            self.push_instance(GlyphInstance {
                rect_px: [start_x + (i as f32) * glyph_w, y, glyph_w, glyph_h],
                uv_rect: [u0, v0, u1, v1],
                color,
            });
        }
    }

    #[inline]
    fn push_instance(&mut self, inst: GlyphInstance) {
        if self.count < MAX_HUD_INSTANCES {
            self.instances[self.count] = inst;
            self.count += 1;
        }
    }
}

/// Rasterize the crisp embedded 8x8 ASCII bitmap font into an `R8Unorm` texture atlas (uploaded once).
pub fn build_font_atlas_r8() -> Vec<u8> {
    let mut atlas = vec![0u8; (ATLAS_WIDTH * ATLAS_HEIGHT) as usize];
    for ch in 32u8..=126u8 {
        let idx = (ch - 32) as u32;
        let col = idx % ATLAS_COLS;
        let row = idx / ATLAS_COLS;
        let glyph = glyph_5x7(ch);
        for (gy, &bits) in glyph.iter().enumerate() {
            for gx in 0..5u32 {
                if (bits & (1 << (4 - gx))) != 0 {
                    let px = col * CELL_PX + gx + 1;
                    let py = row * CELL_PX + (gy as u32);
                    atlas[(py * ATLAS_WIDTH + px) as usize] = 255;
                }
            }
        }
    }
    atlas
}

/// Minimal crisp 5x7 monochrome glyph bitmap for ASCII `32..=126` (zero external font files).
fn glyph_5x7(ch: u8) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        b'0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        b'1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        b'3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        b'4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        b'5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        b'6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        b'7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        b'8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        b'9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        b'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        b'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        b'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        b'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        b'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        b'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        b'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        b'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        b'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        b'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        b'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        b'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        b'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        b'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        b'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        b'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        b'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        b'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        b'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        b'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        b'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        b'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        b'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        b':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        b'.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x06],
        b'-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        b'/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        b'%' => [0x19, 0x19, 0x02, 0x04, 0x08, 0x13, 0x13],
        b'(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        b')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        _ => [0x00; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_builds_instances_without_exceeding_capacity() {
        let mut hud = HudOverlay::new(true);
        let snap = TelemetrySnapshot {
            fps: 60.0,
            decode_avg_ms: 1.4,
            render_avg_ms: 0.7,
            e2e_avg_ms: 2.2,
            dropped_frames: 0,
            rss_mb: 31.5,
            ..Default::default()
        };
        let quads = hud.build(&snap, 1920, 1080, HwAccelKind::VaApiDmaBuf, 1.0);
        assert!(quads.len() > 20 && quads.len() <= MAX_HUD_INSTANCES);
    }
}
