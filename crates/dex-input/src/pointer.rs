//! Mouse, scroll wheel, and multi-touch coordinate projection with Wayland/X11 fractional DPI
//! scaling and letterboxed viewport mapping to Android display coordinates.

use dex_core::protocol::scrcpy::{AndroidMotionAction, ControlMessage};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, Touch, TouchPhase};

/// Android `POINTER_ID_MOUSE` sentinel used by scrcpy for mouse pointer injection.
pub const POINTER_ID_MOUSE: u64 = u64::MAX - 1;

// Android `AMOTION_EVENT_BUTTON_*` bitflags.
pub const AMOTION_BUTTON_PRIMARY: u32 = 1 << 0;
pub const AMOTION_BUTTON_SECONDARY: u32 = 1 << 1;
pub const AMOTION_BUTTON_TERTIARY: u32 = 1 << 2;
pub const AMOTION_BUTTON_BACK: u32 = 1 << 3;
pub const AMOTION_BUTTON_FORWARD: u32 = 1 << 4;

/// Aspect-ratio-preserving video rectangle inside the host Linux window (physical pixels).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub video_width: u16,
    pub video_height: u16,
}

impl ViewportRect {
    /// Compute centered letterbox viewport fitting `video_w x video_h` into `win_w x win_h`.
    pub fn fit_letterbox(win_w: u32, win_h: u32, video_w: u32, video_h: u32) -> Self {
        let vw = video_w.max(1) as f64;
        let vh = video_h.max(1) as f64;
        let ww = win_w.max(1) as f64;
        let wh = win_h.max(1) as f64;

        let scale = (ww / vw).min(wh / vh);
        let draw_w = vw * scale;
        let draw_h = vh * scale;
        let x = (ww - draw_w) * 0.5;
        let y = (wh - draw_h) * 0.5;

        Self {
            x,
            y,
            width: draw_w.max(1.0),
            height: draw_h.max(1.0),
            video_width: video_w.min(u16::MAX as u32) as u16,
            video_height: video_h.min(u16::MAX as u32) as u16,
        }
    }

    /// Map a window physical pixel coordinate `(px, py)` into clamped Android video coordinates.
    #[inline]
    pub fn map_point(&self, px: f64, py: f64) -> (i32, i32) {
        let nx = ((px - self.x) / self.width).clamp(0.0, 1.0);
        let ny = ((py - self.y) / self.height).clamp(0.0, 1.0);
        let ax = (nx * f64::from(self.video_width.saturating_sub(1))).round() as i32;
        let ay = (ny * f64::from(self.video_height.saturating_sub(1))).round() as i32;
        (ax, ay)
    }
}

/// Tracks active mouse buttons and cursor position to synthesize accurate Android motion events.
#[derive(Debug, Default)]
pub struct PointerState {
    pub cursor_x: f64,
    pub cursor_y: f64,
    pub buttons: u32,
}

impl PointerState {
    pub fn on_cursor_moved(&mut self, px: f64, py: f64, viewport: &ViewportRect) -> ControlMessage {
        self.cursor_x = px;
        self.cursor_y = py;
        let (x, y) = viewport.map_point(px, py);
        let action = if self.buttons != 0 {
            AndroidMotionAction::Move
        } else {
            AndroidMotionAction::HoverMove
        };
        ControlMessage::InjectTouchEvent {
            action,
            pointer_id: POINTER_ID_MOUSE,
            x,
            y,
            screen_width: viewport.video_width,
            screen_height: viewport.video_height,
            pressure: if self.buttons != 0 { 1.0 } else { 0.0 },
            action_button: 0,
            buttons: self.buttons,
        }
    }

    pub fn on_mouse_button(
        &mut self,
        button: MouseButton,
        state: ElementState,
        viewport: &ViewportRect,
    ) -> Option<ControlMessage> {
        let bit = map_mouse_button(button)?;
        let (action, pressure) = match state {
            ElementState::Pressed => {
                self.buttons |= bit;
                (AndroidMotionAction::Down, 1.0)
            }
            ElementState::Released => {
                self.buttons &= !bit;
                (AndroidMotionAction::Up, 0.0)
            }
        };
        let (x, y) = viewport.map_point(self.cursor_x, self.cursor_y);
        Some(ControlMessage::InjectTouchEvent {
            action,
            pointer_id: POINTER_ID_MOUSE,
            x,
            y,
            screen_width: viewport.video_width,
            screen_height: viewport.video_height,
            pressure,
            action_button: bit,
            buttons: self.buttons,
        })
    }

    pub fn on_scroll(&self, delta: MouseScrollDelta, viewport: &ViewportRect) -> ControlMessage {
        let (dx, dy) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (x * 0.25, y * 0.25),
            MouseScrollDelta::PixelDelta(pos) => ((pos.x as f32) / 120.0, (pos.y as f32) / 120.0),
        };
        let (x, y) = viewport.map_point(self.cursor_x, self.cursor_y);
        ControlMessage::InjectScrollEvent {
            x,
            y,
            screen_width: viewport.video_width,
            screen_height: viewport.video_height,
            hscroll: dx.clamp(-1.0, 1.0),
            vscroll: dy.clamp(-1.0, 1.0),
            buttons: self.buttons,
        }
    }

    pub fn on_touch(&self, touch: Touch, viewport: &ViewportRect) -> ControlMessage {
        let (action, pressure) = match touch.phase {
            TouchPhase::Started => (AndroidMotionAction::Down, 1.0),
            TouchPhase::Moved => (AndroidMotionAction::Move, 1.0),
            TouchPhase::Ended => (AndroidMotionAction::Up, 0.0),
            TouchPhase::Cancelled => (AndroidMotionAction::Cancel, 0.0),
        };
        let (x, y) = viewport.map_point(touch.location.x, touch.location.y);
        ControlMessage::InjectTouchEvent {
            action,
            pointer_id: touch.id,
            x,
            y,
            screen_width: viewport.video_width,
            screen_height: viewport.video_height,
            pressure,
            action_button: 0,
            buttons: 0,
        }
    }
}

fn map_mouse_button(button: MouseButton) -> Option<u32> {
    match button {
        MouseButton::Left => Some(AMOTION_BUTTON_PRIMARY),
        MouseButton::Right => Some(AMOTION_BUTTON_SECONDARY),
        MouseButton::Middle => Some(AMOTION_BUTTON_TERTIARY),
        MouseButton::Back => Some(AMOTION_BUTTON_BACK),
        MouseButton::Forward => Some(AMOTION_BUTTON_FORWARD),
        MouseButton::Other(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letterbox_maps_center_and_clamps_edges() {
        let vp = ViewportRect::fit_letterbox(2560, 1440, 1920, 1080);
        let (cx, cy) = vp.map_point(1280.0, 720.0);
        assert!((cx - 960).abs() <= 1);
        assert!((cy - 540).abs() <= 1);
        assert_eq!(vp.map_point(-100.0, -50.0), (0, 0));
    }
}
