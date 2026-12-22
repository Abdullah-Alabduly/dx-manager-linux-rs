//! Native Linux Wayland (`zwlr_data_control`) / X11 bidirectional clipboard synchronizer
//! with sequence-based anti-echo loop prevention.

use dex_core::protocol::scrcpy::ControlMessage;
use dex_core::{ClipboardBackend, DexError, Result};
use std::sync::atomic::{AtomicU64, Ordering};
use tracing::debug;

/// Bidirectional Host <-> Android clipboard synchronizer.
pub struct ClipboardSync {
    inner: Option<arboard::Clipboard>,
    last_host_text: String,
    last_device_text: String,
    sequence: AtomicU64,
}

impl Default for ClipboardSync {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardSync {
    /// Initialize native Wayland/X11 clipboard access, degrading gracefully in headless environments.
    pub fn new() -> Self {
        let inner = match arboard::Clipboard::new() {
            Ok(cb) => Some(cb),
            Err(e) => {
                debug!("Clipboard backend unavailable (headless session): {e}");
                None
            }
        };
        Self {
            inner,
            last_host_text: String::new(),
            last_device_text: String::new(),
            sequence: AtomicU64::new(1),
        }
    }

    pub fn is_available(&self) -> bool {
        self.inner.is_some()
    }

    /// Poll host Linux clipboard; if changed since last sync, returns a `SetClipboard` control message.
    pub fn poll_host_change(&mut self, auto_paste: bool) -> Option<ControlMessage> {
        let current = self.get_text().ok().flatten()?;
        if current.is_empty() || current == self.last_host_text || current == self.last_device_text
        {
            return None;
        }
        self.last_host_text = current.clone();
        let seq = self.sequence.fetch_add(1, Ordering::Relaxed);
        Some(ControlMessage::SetClipboard {
            sequence: seq,
            paste: auto_paste,
            text: current,
        })
    }

    /// Apply text received from Android (`DeviceMessage::Clipboard`) to the Linux desktop clipboard.
    pub fn apply_from_device(&mut self, text: &str) -> Result<()> {
        if text == self.last_device_text || text == self.last_host_text {
            return Ok(());
        }
        self.last_device_text = text.to_string();
        self.last_host_text = text.to_string();
        self.set_text(text)
    }
}

impl ClipboardBackend for ClipboardSync {
    fn get_text(&mut self) -> Result<Option<String>> {
        let Some(ref mut cb) = self.inner else {
            return Ok(None);
        };
        match cb.get_text() {
            Ok(t) => Ok(Some(t)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(e) => Err(DexError::Input(format!("clipboard read failed: {e}"))),
        }
    }

    fn set_text(&mut self, text: &str) -> Result<()> {
        let Some(ref mut cb) = self.inner else {
            return Ok(());
        };
        cb.set_text(text.to_string())
            .map_err(|e| DexError::Input(format!("clipboard write failed: {e}")))
    }
}
