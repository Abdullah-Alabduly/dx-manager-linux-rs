//! Cross-platform bundled & system binary resolver for `scrcpy`, `scrcpy-server`, and `adb`.
//!
//! Lookup order (zero reliance on `cwd` or interactive shell `$PATH` when launched from desktop icons):
//! 1. Explicit user-configured custom path in Settings (if non-empty and exists).
//! 2. Bundled runtime directory shipped with the app (resolved strictly relative to `current_exe()`
//!    or standard Linux FHS install directories `/usr/lib/dx-manager/runtime/`).
//! 3. System `PATH` and standard OS installation directories.

use std::path::{Path, PathBuf};

/// Origin of a resolved runtime executable (`scrcpy` or `adb`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolSource {
    Custom,
    Bundled,
    System,
}

impl ToolSource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Custom => "Custom",
            Self::Bundled => "Bundled",
            Self::System => "System",
        }
    }
}

/// Resolved executable path with its discovery source and optional sibling `scrcpy-server`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTool {
    pub path: PathBuf,
    pub source: ToolSource,
    pub server_path: Option<PathBuf>,
}

/// Platform executable filename for `scrcpy`.
pub const fn scrcpy_exe_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "scrcpy.exe"
    }
    #[cfg(not(target_os = "windows"))]
    {
        "scrcpy"
    }
}

/// Platform executable filename for `adb`.
pub const fn adb_exe_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "adb.exe"
    }
    #[cfg(not(target_os = "windows"))]
    {
        "adb"
    }
}

/// Candidate bundled runtime directories derived strictly from `exe_path` and FHS paths
/// (never from `std::env::current_dir()`).
pub fn bundled_runtime_dirs_for_exe(exe_path: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(exe) = exe_path {
        if let Some(exe_dir) = exe.parent() {
            // Portable Windows/Linux archive & Windows installer: `<app_dir>/runtime/`
            dirs.push(exe_dir.join("runtime"));
            // Directly beside executable (e.g., extracted zip)
            dirs.push(exe_dir.to_path_buf());
            // Linux .deb & AppImage FHS layout: `<prefix>/bin/dx-manager` -> `<prefix>/lib/dx-manager/runtime`
            if let Some(prefix) = exe_dir.parent() {
                dirs.push(prefix.join("lib").join("dx-manager").join("runtime"));
                dirs.push(prefix.join("share").join("dx-manager").join("runtime"));
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        dirs.push(PathBuf::from("/usr/lib/dx-manager/runtime"));
        dirs.push(PathBuf::from("/usr/share/dx-manager/runtime"));
        dirs.push(PathBuf::from("/usr/local/lib/dx-manager/runtime"));
    }
    dirs
}

/// Resolve `scrcpy` following: Custom -> Bundled -> System PATH/FHS.
pub fn resolve_scrcpy(custom_path: Option<&str>) -> Option<ResolvedTool> {
    let exe = std::env::current_exe().ok();
    resolve_tool_with_dirs(
        scrcpy_exe_name(),
        custom_path,
        &bundled_runtime_dirs_for_exe(exe.as_deref()),
        true,
    )
}

/// Resolve `adb` following: Custom -> Bundled -> System PATH/FHS.
pub fn resolve_adb(custom_path: Option<&str>) -> Option<ResolvedTool> {
    let exe = std::env::current_exe().ok();
    resolve_tool_with_dirs(
        adb_exe_name(),
        custom_path,
        &bundled_runtime_dirs_for_exe(exe.as_deref()),
        false,
    )
}

/// Deterministic testable resolver accepting explicit bundled search directories.
pub fn resolve_tool_with_dirs(
    bin_name: &str,
    custom_path: Option<&str>,
    bundled_dirs: &[PathBuf],
    find_scrcpy_server: bool,
) -> Option<ResolvedTool> {
    // 1. User-configured custom path
    if let Some(custom) = custom_path {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                let server_path = find_scrcpy_server
                    .then(|| find_sibling_server(&p))
                    .flatten();
                return Some(ResolvedTool {
                    path: p,
                    source: ToolSource::Custom,
                    server_path,
                });
            }
        }
    }

    // 2. Bundled runtime directory (ships with .deb, AppImage, Windows installer, and zip)
    for dir in bundled_dirs {
        let candidate = dir.join(bin_name);
        if is_usable_binary(&candidate) {
            let server_path = find_scrcpy_server
                .then(|| find_sibling_server(&candidate))
                .flatten();
            return Some(ResolvedTool {
                path: candidate,
                source: ToolSource::Bundled,
                server_path,
            });
        }
    }

    // 3. System PATH and common fallback directories
    if let Some(found) = find_in_path(bin_name) {
        let server_path = find_scrcpy_server
            .then(|| find_sibling_server(&found))
            .flatten();
        return Some(ResolvedTool {
            path: found,
            source: ToolSource::System,
            server_path,
        });
    }

    for candidate in system_fallback_candidates(bin_name) {
        if is_usable_binary(&candidate) {
            let server_path = find_scrcpy_server
                .then(|| find_sibling_server(&candidate))
                .flatten();
            return Some(ResolvedTool {
                path: candidate,
                source: ToolSource::System,
                server_path,
            });
        }
    }

    None
}

fn find_sibling_server(scrcpy_bin: &Path) -> Option<PathBuf> {
    let dir = scrcpy_bin.parent()?;
    let direct = dir.join("scrcpy-server");
    if direct.is_file() {
        return Some(direct);
    }
    let share = dir
        .parent()
        .map(|p| p.join("share").join("scrcpy").join("scrcpy-server"));
    share.filter(|p| p.is_file())
}

#[cfg(unix)]
fn is_usable_binary(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    if !path.is_file() {
        return false;
    }
    std::fs::metadata(path)
        .map(|meta| meta.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_usable_binary(path: &Path) -> bool {
    path.is_file()
}

pub(crate) fn find_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if is_usable_binary(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn system_fallback_candidates(bin_name: &str) -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        vec![
            PathBuf::from("/usr/bin").join(bin_name),
            PathBuf::from("/usr/local/bin").join(bin_name),
            PathBuf::from("/opt/android-sdk/platform-tools").join(bin_name),
            PathBuf::from("/snap/bin").join(bin_name),
            PathBuf::from("/var/lib/flatpak/exports/bin").join(bin_name),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        let mut list = Vec::new();
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            list.push(PathBuf::from(&pf).join("scrcpy").join(bin_name));
            list.push(
                PathBuf::from(&pf)
                    .join("DX Manager")
                    .join("runtime")
                    .join(bin_name),
            );
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            list.push(
                PathBuf::from(local)
                    .join("Android")
                    .join("Sdk")
                    .join("platform-tools")
                    .join(bin_name),
            );
        }
        list
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        vec![
            PathBuf::from("/usr/local/bin").join(bin_name),
            PathBuf::from("/opt/homebrew/bin").join(bin_name),
        ]
    }
}

/// Apply Windows `CREATE_NO_WINDOW` flag to prevent flashing console popups on helper subprocesses.
#[cfg(target_os = "windows")]
pub(crate) fn configure_background_command(cmd: &mut tokio::process::Command) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn configure_background_command(_cmd: &mut tokio::process::Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_takes_priority_over_system_and_resolves_scrcpy_server() {
        let dir = std::env::temp_dir().join(format!("dxm-bundle-test-{}", std::process::id()));
        let runtime = dir.join("runtime");
        std::fs::create_dir_all(&runtime).unwrap();

        let scrcpy = runtime.join(scrcpy_exe_name());
        let server = runtime.join("scrcpy-server");
        std::fs::write(&scrcpy, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::write(&server, "server-payload").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&scrcpy, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let resolved = resolve_tool_with_dirs(
            scrcpy_exe_name(),
            None,
            std::slice::from_ref(&runtime),
            true,
        )
        .unwrap();
        assert_eq!(resolved.source, ToolSource::Bundled);
        assert_eq!(resolved.path, scrcpy);
        assert_eq!(resolved.server_path.as_deref(), Some(server.as_path()));

        // Explicit custom override wins when provided and valid
        let custom = dir.join("custom-scrcpy");
        std::fs::write(&custom, "#!/bin/sh\nexit 0\n").unwrap();
        let resolved_custom = resolve_tool_with_dirs(
            scrcpy_exe_name(),
            Some(custom.to_str().unwrap()),
            &[runtime],
            true,
        )
        .unwrap();
        assert_eq!(resolved_custom.source, ToolSource::Custom);
        assert_eq!(resolved_custom.path, custom);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn computes_fhs_and_portable_runtime_dirs_from_exe_path() {
        let base = Path::new("app_prefix");
        let exe = base.join("bin").join("dx-manager");
        let dirs = bundled_runtime_dirs_for_exe(Some(&exe));
        assert!(dirs.contains(&base.join("bin").join("runtime")));
        assert!(dirs.contains(&base.join("lib").join("dx-manager").join("runtime")));
    }
}
