//! File transfer IPC framing (Linux Unix Domain Sockets replacing Windows Named Pipes)
//! and Phone Transfer (`DXMR` / `0x44584D52`) protocol framing matching upstream DX-Manager.

use crate::error::{DexError, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

pub const FILE_TRANSFER_PROTOCOL_VERSION: u32 = 1;
pub const MAX_IPC_MESSAGE_BYTES: usize = 64 * 1024;
pub const DEFAULT_REMOTE_DIRECTORY: &str = "/sdcard/Download/";

pub const PHONE_TRANSFER_MAGIC: u32 = 0x4458_4D52; // "DXMR"
pub const PHONE_TRANSFER_VERSION: u32 = 1;
pub const PHONE_TRANSFER_MAX_ITEMS: u32 = 100_000;
pub const PHONE_TRANSFER_MAX_STRING_BYTES: usize = 1024 * 1024;
pub const PHONE_TRANSFER_STATUS_PROBE_BATCH: &str = "__DXM_STATUS_PROBE__";

/// File transfer IPC request sent over `$XDG_RUNTIME_DIR/dx-manager-<session>.sock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransferRequest {
    pub version: u32,
    pub token: String,
    pub session_id: String,
    pub request_id: String,
    pub serial: String,
    pub local_path: String,
    pub remote_directory: String,
}

/// File transfer IPC response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransferResponse {
    pub version: u32,
    pub success: bool,
    pub canceled: bool,
    pub exit_code: i32,
    pub message: String,
    pub final_file_name: String,
}

/// Write a length-prefixed JSON IPC frame (`[len: u32 LE][utf8 json]`).
pub fn write_ipc_message<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> Result<()> {
    let payload = serde_json::to_vec(msg)
        .map_err(|e| DexError::Protocol(format!("IPC JSON serialize failed: {e}")))?;
    if payload.len() > MAX_IPC_MESSAGE_BYTES {
        return Err(DexError::Protocol(
            "IPC message exceeds 64 KiB limit".into(),
        ));
    }
    writer.write_all(&(payload.len() as u32).to_le_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
}

/// Read a length-prefixed JSON IPC frame (`[len: u32 LE][utf8 json]`).
pub fn read_ipc_message<R: Read, T: for<'de> Deserialize<'de>>(reader: &mut R) -> Result<T> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_IPC_MESSAGE_BYTES {
        return Err(DexError::Protocol(format!(
            "invalid IPC message length: {len}"
        )));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    serde_json::from_slice(&payload)
        .map_err(|e| DexError::Protocol(format!("IPC JSON deserialize failed: {e}")))
}

/// Header of a phone-to-PC transfer stream (`DXMR` big-endian framing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneTransferHeader {
    pub version: u32,
    pub batch_id: String,
    pub item_count: u32,
}

impl PhoneTransferHeader {
    pub fn read_from<R: Read>(reader: &mut R) -> Result<Self> {
        let magic = read_be_u32(reader)?;
        if magic != PHONE_TRANSFER_MAGIC {
            return Err(DexError::Protocol(format!(
                "invalid phone transfer magic: 0x{magic:08x}"
            )));
        }
        let version = read_be_u32(reader)?;
        if version != PHONE_TRANSFER_VERSION {
            return Err(DexError::Protocol(format!(
                "unsupported phone transfer version: {version}"
            )));
        }
        let batch_id = read_be_string(reader)?;
        let item_count = read_be_u32(reader)?;
        if item_count > PHONE_TRANSFER_MAX_ITEMS {
            return Err(DexError::Protocol(format!(
                "phone transfer item count {item_count} exceeds limit"
            )));
        }
        Ok(Self {
            version,
            batch_id,
            item_count,
        })
    }

    pub fn is_status_probe(&self) -> bool {
        self.batch_id == PHONE_TRANSFER_STATUS_PROBE_BATCH
    }
}

pub fn write_phone_transfer_response<W: Write>(
    writer: &mut W,
    success: bool,
    message: &str,
) -> Result<()> {
    writer.write_all(&[u8::from(success)])?;
    let bytes = message.as_bytes();
    writer.write_all(&(bytes.len() as u32).to_be_bytes())?;
    writer.write_all(bytes)?;
    writer.flush()?;
    Ok(())
}

fn read_be_u32<R: Read>(reader: &mut R) -> Result<u32> {
    let mut buf = [0u8; 4];
    reader.read_exact(&mut buf)?;
    Ok(u32::from_be_bytes(buf))
}

fn read_be_string<R: Read>(reader: &mut R) -> Result<String> {
    let len = read_be_u32(reader)? as usize;
    if len > PHONE_TRANSFER_MAX_STRING_BYTES {
        return Err(DexError::Protocol(format!(
            "phone transfer UTF-8 string length {len} exceeds limit"
        )));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    String::from_utf8(buf)
        .map_err(|e| DexError::Protocol(format!("invalid UTF-8 in phone transfer: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn ipc_roundtrip_unicode() {
        let req = FileTransferRequest {
            version: FILE_TRANSFER_PROTOCOL_VERSION,
            token: "tok".into(),
            session_id: "sess-1".into(),
            request_id: "req-1".into(),
            serial: "R5CT123456".into(),
            local_path: "/home/user/ملف_اختبار.pdf".into(),
            remote_directory: DEFAULT_REMOTE_DIRECTORY.into(),
        };
        let mut buf = Vec::new();
        write_ipc_message(&mut buf, &req).unwrap();
        let mut cursor = Cursor::new(buf);
        let decoded: FileTransferRequest = read_ipc_message(&mut cursor).unwrap();
        assert_eq!(req, decoded);
    }

    #[test]
    fn phone_transfer_probe_header() {
        let mut wire = Vec::new();
        wire.extend_from_slice(&PHONE_TRANSFER_MAGIC.to_be_bytes());
        wire.extend_from_slice(&PHONE_TRANSFER_VERSION.to_be_bytes());
        let batch = PHONE_TRANSFER_STATUS_PROBE_BATCH.as_bytes();
        wire.extend_from_slice(&(batch.len() as u32).to_be_bytes());
        wire.extend_from_slice(batch);
        wire.extend_from_slice(&0u32.to_be_bytes());

        let hdr = PhoneTransferHeader::read_from(&mut Cursor::new(wire)).unwrap();
        assert!(hdr.is_status_probe());
        assert_eq!(hdr.item_count, 0);
    }
}
