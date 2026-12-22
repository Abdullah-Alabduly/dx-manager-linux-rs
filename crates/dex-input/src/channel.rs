//! Dedicated zero-allocation scrcpy control channel writer + background device message reader.

use dex_core::protocol::scrcpy::{ControlMessage, DeviceMessage};
use dex_core::{InputBackend, Result};
use parking_lot::Mutex;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tracing::{debug, warn};

/// Thread-safe handle for sending host input/clipboard messages to `scrcpy-server`
/// using a pre-allocated reusable serialization buffer (zero hot-path allocations).
pub struct ControlChannel {
    writer: Mutex<(TcpStream, Vec<u8>)>,
    stop_flag: Arc<AtomicBool>,
}

impl ControlChannel {
    /// Wrap a connected scrcpy control `TcpStream`, spawning a lightweight reader thread
    /// that invokes `on_device_msg` for incoming Android clipboard / UHID events.
    pub fn start<F>(
        stream: TcpStream,
        stop_flag: Arc<AtomicBool>,
        mut on_device_msg: F,
    ) -> Result<Self>
    where
        F: FnMut(DeviceMessage) + Send + 'static,
    {
        let mut reader = stream.try_clone()?;
        let stop_rx = stop_flag.clone();
        std::thread::Builder::new()
            .name("dex-ctrl-rx".to_string())
            .spawn(move || {
                let mut accum = Vec::with_capacity(4096);
                let mut tmp = [0u8; 4096];
                while !stop_rx.load(Ordering::Relaxed) {
                    match reader.read(&mut tmp) {
                        Ok(0) => {
                            debug!("scrcpy control channel closed by device");
                            break;
                        }
                        Ok(n) => {
                            accum.extend_from_slice(&tmp[..n]);
                            loop {
                                match DeviceMessage::try_decode(&accum) {
                                    Ok(Some((msg, consumed))) => {
                                        accum.drain(..consumed);
                                        on_device_msg(msg);
                                    }
                                    Ok(None) => break,
                                    Err(e) => {
                                        warn!("Control device message decode error: {e}");
                                        accum.clear();
                                        break;
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            if !stop_rx.load(Ordering::Relaxed) {
                                debug!("Control reader exited: {e}");
                            }
                            break;
                        }
                    }
                }
            })?;

        Ok(Self {
            writer: Mutex::new((stream, Vec::with_capacity(512))),
            stop_flag,
        })
    }

    pub fn send(&self, msg: &ControlMessage) -> Result<()> {
        let mut guard = self.writer.lock();
        let (stream, scratch) = &mut *guard;
        msg.encode_into(scratch)?;
        stream.write_all(scratch)?;
        Ok(())
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

impl InputBackend for ControlChannel {
    fn push_control(&mut self, msg: ControlMessage) -> Result<()> {
        self.send(&msg)
    }
}
