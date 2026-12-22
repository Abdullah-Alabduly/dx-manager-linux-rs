//! Drag-and-drop recursive file transfer planner (preserving folder hierarchy, Arabic/Korean
//! Unicode filenames, and automatic collision numbering) plus Linux Unix Domain Socket IPC
//! replacing Windows Named Pipes.

use dex_core::protocol::transfer::{
    read_ipc_message, write_ipc_message, FileTransferRequest, FileTransferResponse,
    DEFAULT_REMOTE_DIRECTORY,
};
use dex_core::{DexError, Result};
use std::collections::HashSet;
use std::fs;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

/// Android filesystem filename byte limit (ext4/f2fs/sdcardfs).
pub const MAX_FILENAME_BYTES: usize = 255;

/// Single file or directory planned for transfer to Android.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferEntry {
    pub local_path: PathBuf,
    pub relative_remote_path: String,
    pub size_bytes: u64,
    pub is_directory: bool,
}

/// Complete validated drag-and-drop transfer plan.
#[derive(Debug, Clone)]
pub struct FileDropPlan {
    pub root_name: String,
    pub remote_base_dir: String,
    pub total_bytes: u64,
    pub entries: Vec<TransferEntry>,
}

/// Build a recursive, symlink-safe drag-and-drop transfer plan matching upstream `FileTransferPlanner.cs`.
pub fn plan_dropped_path(local_path: &Path, remote_base_dir: Option<&str>) -> Result<FileDropPlan> {
    let meta = fs::symlink_metadata(local_path)?;
    if meta.file_type().is_symlink() {
        return Err(DexError::Input(
            "symlinks are skipped during drag-and-drop transfers for safety".into(),
        ));
    }
    let root_name = local_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| DexError::Input("dropped path has non-UTF8 filename".into()))?
        .to_string();
    validate_component(&root_name)?;

    let base = remote_base_dir
        .unwrap_or(DEFAULT_REMOTE_DIRECTORY)
        .trim_end_matches('/')
        .to_string();

    if meta.is_file() {
        let size = meta.len();
        return Ok(FileDropPlan {
            root_name: root_name.clone(),
            remote_base_dir: base,
            total_bytes: size,
            entries: vec![TransferEntry {
                local_path: local_path.to_path_buf(),
                relative_remote_path: root_name,
                size_bytes: size,
                is_directory: false,
            }],
        });
    }

    let mut entries = Vec::new();
    let mut total_bytes = 0u64;
    let mut stack = vec![(local_path.to_path_buf(), root_name.clone())];

    while let Some((dir_path, rel_prefix)) = stack.pop() {
        entries.push(TransferEntry {
            local_path: dir_path.clone(),
            relative_remote_path: rel_prefix.clone(),
            size_bytes: 0,
            is_directory: true,
        });

        let mut children: Vec<PathBuf> = fs::read_dir(&dir_path)?
            .filter_map(|r| r.ok().map(|e| e.path()))
            .collect();
        children.sort();

        for child in children {
            let child_meta = fs::symlink_metadata(&child)?;
            if child_meta.file_type().is_symlink() {
                continue;
            }
            let Some(name) = child.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            validate_component(name)?;
            let child_rel = format!("{rel_prefix}/{name}");
            if child_meta.is_dir() {
                stack.push((child, child_rel));
            } else if child_meta.is_file() {
                let sz = child_meta.len();
                total_bytes = total_bytes.saturating_add(sz);
                entries.push(TransferEntry {
                    local_path: child,
                    relative_remote_path: child_rel,
                    size_bytes: sz,
                    is_directory: false,
                });
            }
        }
    }

    // Directories first so remote creation precedes file pushes deterministically.
    entries.sort_by(|a, b| {
        b.is_directory
            .cmp(&a.is_directory)
            .then_with(|| a.relative_remote_path.cmp(&b.relative_remote_path))
    });

    Ok(FileDropPlan {
        root_name,
        remote_base_dir: base,
        total_bytes,
        entries,
    })
}

/// Generate a collision-safe target filename (`file (1).ext`, `ملف (1).pdf`) when a remote sibling exists.
pub fn resolve_collision_name(desired: &str, existing: &HashSet<String>) -> String {
    if !existing.contains(desired) {
        return desired.to_string();
    }
    let path = Path::new(desired);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(desired);
    let ext = path.extension().and_then(|e| e.to_str());

    for n in 1u32..100_000 {
        let candidate = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({n}).{e}"),
            _ => format!("{stem} ({n})"),
        };
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    format!("{desired}.copy")
}

fn validate_component(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(DexError::Input(format!("invalid path component: {name}")));
    }
    if name.len() > MAX_FILENAME_BYTES {
        return Err(DexError::Input(format!(
            "filename exceeds {MAX_FILENAME_BYTES} UTF-8 bytes: {name}"
        )));
    }
    Ok(())
}

/// Return the default Linux Unix Domain Socket path (`$XDG_RUNTIME_DIR/dx-manager-<session>.sock`).
pub fn unix_ipc_socket_path(session_id: &str) -> PathBuf {
    let base = std::env::var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    base.join(format!("dx-manager-{session_id}.sock"))
}

/// Bind a Unix Domain Socket listener for file-transfer IPC (replacing Windows Named Pipes).
pub fn bind_ipc_listener(socket_path: &Path) -> Result<UnixListener> {
    if socket_path.exists() {
        let _ = fs::remove_file(socket_path);
    }
    let listener = UnixListener::bind(socket_path)?;
    Ok(listener)
}

/// Send a single file-transfer request over a Linux Unix Domain Socket and read its response.
pub fn send_ipc_request(
    socket_path: &Path,
    request: &FileTransferRequest,
) -> Result<FileTransferResponse> {
    let mut stream = UnixStream::connect(socket_path)?;
    write_ipc_message(&mut stream, request)?;
    read_ipc_message(&mut stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collision_numbering_preserves_arabic_and_extension() {
        let mut existing = HashSet::new();
        existing.insert("تقرير.pdf".to_string());
        existing.insert("تقرير (1).pdf".to_string());
        assert_eq!(
            resolve_collision_name("تقرير.pdf", &existing),
            "تقرير (2).pdf"
        );
    }

    #[test]
    fn plans_temp_directory_recursively() {
        let dir = std::env::temp_dir().join("dx-manager-drop-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("hello.txt"), b"abc").unwrap();
        fs::write(dir.join("sub/ملف.txt"), b"12345").unwrap();

        let plan = plan_dropped_path(&dir, None).unwrap();
        assert_eq!(plan.total_bytes, 8);
        assert!(plan
            .entries
            .iter()
            .any(|e| e.relative_remote_path.ends_with("sub/ملف.txt")));
        let _ = fs::remove_dir_all(&dir);
    }
}
