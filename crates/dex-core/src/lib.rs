//! Core protocol framing, lock-free drop-oldest ring buffer, session state machine,
//! shared traits, and real-time performance telemetry for `dx-manager-linux-rs`.

pub mod error;
pub mod protocol;
pub mod ring;
pub mod state;
pub mod telemetry;
pub mod traits;

pub use error::{DexError, Result};
pub use ring::DropOldestRing;
pub use state::{DisplayMode, FrameRatePolicy, SessionEvent, SessionMachine, SessionState};
pub use telemetry::{TelemetryCollector, TelemetrySnapshot};
pub use traits::{
    AudioDecoder, ClipboardBackend, DecodedAudioFrame, DeviceTransport, DisplayConfig,
    DmaBufDescriptor, DmaBufPlane, FrameRenderer, HwAccelKind, InputBackend, PixelFormat,
    VideoDecoder,
};
