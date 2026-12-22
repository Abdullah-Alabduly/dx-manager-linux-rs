//! Native Linux Wayland/X11 input translation (English, Arabic, Korean IME & scancodes),
//! pointer & touch coordinate projection, bidirectional clipboard sync, and drag-and-drop
//! file transfer planning over Unix Domain Sockets.

pub mod channel;
pub mod clipboard;
pub mod file_drop;
pub mod keymap;
pub mod pointer;

pub use channel::ControlChannel;
pub use clipboard::ClipboardSync;
pub use file_drop::{plan_dropped_path, resolve_collision_name, FileDropPlan, TransferEntry};
pub use keymap::{HostShortcut, InputTranslator, KeyTranslatorConfig, TranslatedInput};
pub use pointer::{PointerState, ViewportRect};
