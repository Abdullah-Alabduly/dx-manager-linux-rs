//! Native Rust implementation of the scrcpy v3/v5 binary streaming and control protocol.

use crate::error::{DexError, Result};
use bytes::{Buf, BufMut};

/// Fixed length of the scrcpy device metadata header (null-padded UTF-8 device name).
pub const DEVICE_NAME_LEN: usize = 64;
/// Bit flag in packet PTS field marking codec configuration data (SPS/PPS/VPS/OBU seq header).
pub const PACKET_FLAG_CONFIG: u64 = 1u64 << 63;
/// Bit flag in packet PTS field marking a random-access keyframe (IDR).
pub const PACKET_FLAG_KEYFRAME: u64 = 1u64 << 62;
/// Mask extracting the 62-bit microsecond presentation timestamp.
pub const PACKET_PTS_MASK: u64 = !(PACKET_FLAG_CONFIG | PACKET_FLAG_KEYFRAME);
/// Maximum sane media packet size (32 MiB) to guard against corrupt framing.
pub const MAX_PACKET_SIZE: usize = 32 * 1024 * 1024;
/// Maximum UTF-8 bytes allowed in a single `InjectText` control packet.
pub const MAX_INJECT_TEXT_BYTES: usize = 300;
/// Maximum UTF-8 bytes allowed in clipboard synchronization messages.
pub const MAX_CLIPBOARD_BYTES: usize = 256 * 1024;

/// Supported scrcpy video codecs (big-endian FourCC on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum VideoCodec {
    H264,
    H265,
    Av1,
}

impl VideoCodec {
    pub const FOURCC_H264: u32 = 0x6832_3634; // "h264"
    pub const FOURCC_H265: u32 = 0x6832_3635; // "h265"
    pub const FOURCC_AV1: u32 = 0x0061_7631; // "\0av1"

    pub fn from_fourcc(code: u32) -> Result<Self> {
        match code {
            Self::FOURCC_H264 => Ok(Self::H264),
            Self::FOURCC_H265 => Ok(Self::H265),
            Self::FOURCC_AV1 => Ok(Self::Av1),
            other => Err(DexError::Protocol(format!(
                "unsupported video codec fourcc: 0x{other:08x}"
            ))),
        }
    }

    pub const fn to_fourcc(self) -> u32 {
        match self {
            Self::H264 => Self::FOURCC_H264,
            Self::H265 => Self::FOURCC_H265,
            Self::Av1 => Self::FOURCC_AV1,
        }
    }

    pub const fn as_scrcpy_name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::H265 => "h265",
            Self::Av1 => "av1",
        }
    }
}

/// Supported scrcpy audio codecs (big-endian FourCC on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum AudioCodec {
    Opus,
    Raw,
    Aac,
    Flac,
}

impl AudioCodec {
    pub const FOURCC_OPUS: u32 = 0x6f70_7573; // "opus"
    pub const FOURCC_RAW: u32 = 0x0072_6177; // "\0raw"
    pub const FOURCC_AAC: u32 = 0x0061_6163; // "\0aac"
    pub const FOURCC_FLAC: u32 = 0x666c_6163; // "flac"

    pub fn from_fourcc(code: u32) -> Result<Self> {
        match code {
            Self::FOURCC_OPUS => Ok(Self::Opus),
            Self::FOURCC_RAW => Ok(Self::Raw),
            Self::FOURCC_AAC => Ok(Self::Aac),
            Self::FOURCC_FLAC => Ok(Self::Flac),
            other => Err(DexError::Protocol(format!(
                "unsupported audio codec fourcc: 0x{other:08x}"
            ))),
        }
    }

    pub const fn to_fourcc(self) -> u32 {
        match self {
            Self::Opus => Self::FOURCC_OPUS,
            Self::Raw => Self::FOURCC_RAW,
            Self::Aac => Self::FOURCC_AAC,
            Self::Flac => Self::FOURCC_FLAC,
        }
    }

    pub const fn as_scrcpy_name(self) -> &'static str {
        match self {
            Self::Opus => "opus",
            Self::Raw => "raw",
            Self::Aac => "aac",
            Self::Flac => "flac",
        }
    }
}

/// Parsed 64-byte device metadata header sent once at stream start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceMetaHeader {
    pub device_name: String,
}

impl DeviceMetaHeader {
    pub fn decode(bytes: &[u8; DEVICE_NAME_LEN]) -> Self {
        let nul = bytes
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(DEVICE_NAME_LEN);
        let device_name = String::from_utf8_lossy(&bytes[..nul]).into_owned();
        Self { device_name }
    }
}

/// 12-byte video stream header sent before packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoStreamHeader {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
}

impl VideoStreamHeader {
    pub const WIRE_LEN: usize = 12;

    pub fn decode(mut bytes: &[u8]) -> Result<Self> {
        if bytes.len() < Self::WIRE_LEN {
            return Err(DexError::Protocol("video stream header truncated".into()));
        }
        let codec = VideoCodec::from_fourcc(bytes.get_u32())?;
        let width = bytes.get_u32();
        let height = bytes.get_u32();
        if width == 0 || height == 0 || width > 16384 || height > 16384 {
            return Err(DexError::Protocol(format!(
                "invalid video stream dimensions: {width}x{height}"
            )));
        }
        Ok(Self {
            codec,
            width,
            height,
        })
    }

    pub fn encode(&self, out: &mut [u8; Self::WIRE_LEN]) {
        out[0..4].copy_from_slice(&self.codec.to_fourcc().to_be_bytes());
        out[4..8].copy_from_slice(&self.width.to_be_bytes());
        out[8..12].copy_from_slice(&self.height.to_be_bytes());
    }
}

/// 4-byte audio stream header sent before audio packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioStreamHeader {
    pub codec: AudioCodec,
}

impl AudioStreamHeader {
    pub const WIRE_LEN: usize = 4;

    pub fn decode(bytes: &[u8; Self::WIRE_LEN]) -> Result<Self> {
        let code = u32::from_be_bytes(*bytes);
        if code == 0 || code == 1 {
            return Err(DexError::Protocol(
                "audio stream disabled or errored on device".into(),
            ));
        }
        Ok(Self {
            codec: AudioCodec::from_fourcc(code)?,
        })
    }
}

/// 12-byte media packet framing header (`[pts_flags: u64 BE][size: u32 BE]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketHeader {
    pub pts_us: u64,
    pub is_config: bool,
    pub is_keyframe: bool,
    pub size: u32,
}

impl PacketHeader {
    pub const WIRE_LEN: usize = 12;

    pub fn decode(bytes: &[u8; Self::WIRE_LEN]) -> Result<Self> {
        let pts_flags = u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        let size = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        if (size as usize) > MAX_PACKET_SIZE {
            return Err(DexError::Protocol(format!(
                "packet size {size} exceeds maximum {MAX_PACKET_SIZE}"
            )));
        }
        Ok(Self {
            pts_us: pts_flags & PACKET_PTS_MASK,
            is_config: (pts_flags & PACKET_FLAG_CONFIG) != 0,
            is_keyframe: (pts_flags & PACKET_FLAG_KEYFRAME) != 0,
            size,
        })
    }

    pub fn encode(&self, out: &mut [u8; Self::WIRE_LEN]) {
        let mut pts_flags = self.pts_us & PACKET_PTS_MASK;
        if self.is_config {
            pts_flags |= PACKET_FLAG_CONFIG;
        }
        if self.is_keyframe {
            pts_flags |= PACKET_FLAG_KEYFRAME;
        }
        out[0..8].copy_from_slice(&pts_flags.to_be_bytes());
        out[8..12].copy_from_slice(&self.size.to_be_bytes());
    }
}

/// Android key action constants (`AKEY_EVENT_ACTION_*`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndroidKeyAction {
    Down = 0,
    Up = 1,
}

/// Android motion event actions (`AMOTION_EVENT_ACTION_*`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndroidMotionAction {
    Down = 0,
    Up = 1,
    Move = 2,
    Cancel = 3,
    PointerDown = 5,
    PointerUp = 6,
    HoverMove = 7,
    HoverEnter = 9,
    HoverExit = 10,
}

/// Android copy key hint when requesting device clipboard.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyKey {
    None = 0,
    Copy = 1,
    Cut = 2,
}

/// Host -> Android control channel messages (scrcpy wire format).
#[derive(Debug, Clone, PartialEq)]
pub enum ControlMessage {
    InjectKeycode {
        action: AndroidKeyAction,
        keycode: u32,
        repeat: u32,
        metastate: u32,
    },
    InjectText {
        text: String,
    },
    InjectTouchEvent {
        action: AndroidMotionAction,
        pointer_id: u64,
        x: i32,
        y: i32,
        screen_width: u16,
        screen_height: u16,
        /// Normalized pressure in `0.0..=1.0`.
        pressure: f32,
        action_button: u32,
        buttons: u32,
    },
    InjectScrollEvent {
        x: i32,
        y: i32,
        screen_width: u16,
        screen_height: u16,
        /// Normalized scroll deltas in `-1.0..=1.0` (encoded as signed Q15 fixed-point).
        hscroll: f32,
        vscroll: f32,
        buttons: u32,
    },
    BackOrScreenOn {
        action: AndroidKeyAction,
    },
    ExpandNotificationPanel,
    ExpandSettingsPanel,
    CollapsePanels,
    GetClipboard {
        copy_key: CopyKey,
    },
    SetClipboard {
        sequence: u64,
        paste: bool,
        text: String,
    },
    SetDisplayPower {
        on: bool,
    },
    RotateDevice,
    StartApp {
        name: String,
    },
    ResetVideo,
}

impl ControlMessage {
    /// Serialize directly into a reusable caller-owned byte buffer (`out.clear()` is called).
    /// Avoids per-message heap allocations on the input hot path.
    pub fn encode_into(&self, out: &mut Vec<u8>) -> Result<()> {
        out.clear();
        match self {
            Self::InjectKeycode {
                action,
                keycode,
                repeat,
                metastate,
            } => {
                out.put_u8(0);
                out.put_u8(*action as u8);
                out.put_u32(*keycode);
                out.put_u32(*repeat);
                out.put_u32(*metastate);
            }
            Self::InjectText { text } => {
                let bytes = text.as_bytes();
                if bytes.len() > MAX_INJECT_TEXT_BYTES {
                    return Err(DexError::Protocol(format!(
                        "InjectText payload too large ({} > {MAX_INJECT_TEXT_BYTES})",
                        bytes.len()
                    )));
                }
                out.put_u8(1);
                out.put_u32(bytes.len() as u32);
                out.extend_from_slice(bytes);
            }
            Self::InjectTouchEvent {
                action,
                pointer_id,
                x,
                y,
                screen_width,
                screen_height,
                pressure,
                action_button,
                buttons,
            } => {
                out.put_u8(2);
                out.put_u8(*action as u8);
                out.put_u64(*pointer_id);
                out.put_i32(*x);
                out.put_i32(*y);
                out.put_u16(*screen_width);
                out.put_u16(*screen_height);
                out.put_u16(float_to_u16_fixed(*pressure));
                out.put_u32(*action_button);
                out.put_u32(*buttons);
            }
            Self::InjectScrollEvent {
                x,
                y,
                screen_width,
                screen_height,
                hscroll,
                vscroll,
                buttons,
            } => {
                out.put_u8(3);
                out.put_i32(*x);
                out.put_i32(*y);
                out.put_u16(*screen_width);
                out.put_u16(*screen_height);
                out.put_i16(float_to_i16_fixed(*hscroll));
                out.put_i16(float_to_i16_fixed(*vscroll));
                out.put_u32(*buttons);
            }
            Self::BackOrScreenOn { action } => {
                out.put_u8(4);
                out.put_u8(*action as u8);
            }
            Self::ExpandNotificationPanel => out.put_u8(5),
            Self::ExpandSettingsPanel => out.put_u8(6),
            Self::CollapsePanels => out.put_u8(7),
            Self::GetClipboard { copy_key } => {
                out.put_u8(8);
                out.put_u8(*copy_key as u8);
            }
            Self::SetClipboard {
                sequence,
                paste,
                text,
            } => {
                let bytes = text.as_bytes();
                if bytes.len() > MAX_CLIPBOARD_BYTES {
                    return Err(DexError::Protocol(format!(
                        "SetClipboard payload too large ({} > {MAX_CLIPBOARD_BYTES})",
                        bytes.len()
                    )));
                }
                out.put_u8(9);
                out.put_u64(*sequence);
                out.put_u8(u8::from(*paste));
                out.put_u32(bytes.len() as u32);
                out.extend_from_slice(bytes);
            }
            Self::SetDisplayPower { on } => {
                out.put_u8(10);
                out.put_u8(u8::from(*on));
            }
            Self::RotateDevice => out.put_u8(11),
            Self::StartApp { name } => {
                let bytes = name.as_bytes();
                if bytes.len() > 255 {
                    return Err(DexError::Protocol("StartApp name exceeds 255 bytes".into()));
                }
                out.put_u8(16);
                out.put_u8(bytes.len() as u8);
                out.extend_from_slice(bytes);
            }
            Self::ResetVideo => out.put_u8(17),
        }
        Ok(())
    }
}

/// Android -> Host control channel messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceMessage {
    Clipboard { text: String },
    AckClipboard { sequence: u64 },
    UhidOutput { id: u16, data: Vec<u8> },
}

impl DeviceMessage {
    /// Attempt to decode a message from `buf`, returning `Ok(Some((msg, consumed)))`
    /// when a complete frame is available, or `Ok(None)` if more bytes are needed.
    pub fn try_decode(buf: &[u8]) -> Result<Option<(Self, usize)>> {
        if buf.is_empty() {
            return Ok(None);
        }
        match buf[0] {
            0 => {
                // Clipboard: [type: u8][len: u32 BE][utf8 bytes]
                if buf.len() < 5 {
                    return Ok(None);
                }
                let len = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
                if len > MAX_CLIPBOARD_BYTES {
                    return Err(DexError::Protocol(format!(
                        "incoming clipboard payload too large: {len}"
                    )));
                }
                if buf.len() < 5 + len {
                    return Ok(None);
                }
                let text = String::from_utf8_lossy(&buf[5..5 + len]).into_owned();
                Ok(Some((Self::Clipboard { text }, 5 + len)))
            }
            1 => {
                // AckClipboard: [type: u8][sequence: u64 BE]
                if buf.len() < 9 {
                    return Ok(None);
                }
                let sequence = u64::from_be_bytes([
                    buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8],
                ]);
                Ok(Some((Self::AckClipboard { sequence }, 9)))
            }
            2 => {
                // UhidOutput: [type: u8][id: u16 BE][len: u16 BE][data]
                if buf.len() < 5 {
                    return Ok(None);
                }
                let id = u16::from_be_bytes([buf[1], buf[2]]);
                let len = u16::from_be_bytes([buf[3], buf[4]]) as usize;
                if buf.len() < 5 + len {
                    return Ok(None);
                }
                let data = buf[5..5 + len].to_vec();
                Ok(Some((Self::UhidOutput { id, data }, 5 + len)))
            }
            other => Err(DexError::Protocol(format!(
                "unknown device control message type: {other}"
            ))),
        }
    }
}

#[inline]
fn float_to_u16_fixed(v: f32) -> u16 {
    let clamped = v.clamp(0.0, 1.0);
    if clamped >= 1.0 {
        u16::MAX
    } else {
        (clamped * 65536.0) as u16
    }
}

#[inline]
fn float_to_i16_fixed(v: f32) -> i16 {
    let clamped = v.clamp(-1.0, 1.0);
    if clamped >= 1.0 {
        i16::MAX
    } else if clamped <= -1.0 {
        i16::MIN
    } else {
        (clamped * 32768.0) as i16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_header_roundtrip() {
        let hdr = VideoStreamHeader {
            codec: VideoCodec::H265,
            width: 2560,
            height: 1440,
        };
        let mut buf = [0u8; VideoStreamHeader::WIRE_LEN];
        hdr.encode(&mut buf);
        let decoded = VideoStreamHeader::decode(&buf).unwrap();
        assert_eq!(hdr, decoded);
    }

    #[test]
    fn packet_header_flags_roundtrip() {
        let hdr = PacketHeader {
            pts_us: 12_345_678,
            is_config: false,
            is_keyframe: true,
            size: 65536,
        };
        let mut buf = [0u8; PacketHeader::WIRE_LEN];
        hdr.encode(&mut buf);
        let decoded = PacketHeader::decode(&buf).unwrap();
        assert_eq!(hdr, decoded);
    }

    #[test]
    fn inject_arabic_text_encoding() {
        let mut buf = Vec::with_capacity(64);
        let msg = ControlMessage::InjectText {
            text: "مرحبا بالعالم".to_string(),
        };
        msg.encode_into(&mut buf).unwrap();
        assert_eq!(buf[0], 1);
        let len = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
        assert_eq!(
            std::str::from_utf8(&buf[5..5 + len]).unwrap(),
            "مرحبا بالعالم"
        );
    }

    #[test]
    fn device_clipboard_decode() {
        let payload = "Hello مرحبا";
        let mut wire = Vec::new();
        wire.push(0u8);
        wire.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        wire.extend_from_slice(payload.as_bytes());
        let (msg, used) = DeviceMessage::try_decode(&wire).unwrap().unwrap();
        assert_eq!(used, wire.len());
        assert_eq!(
            msg,
            DeviceMessage::Clipboard {
                text: payload.to_string()
            }
        );
    }
}
