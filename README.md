# DX Manager (`dx-manager-linux-rs` v4.0.0 — Linux Debian/Ubuntu & Windows)

Ultra-lightweight, whisper-quiet, **self-contained** cross-platform Rust rebuild of [`maze-mei/DX-Manager`](https://github.com/maze-mei/DX-Manager) for **Samsung DeX** and **Android Desktop Mode**.

Ships with **bundled open-source `scrcpy 5.2`, `scrcpy-server`, and `adb`** (Apache-2.0) — works **out of the box** on **Debian, Ubuntu 22.04/24.04+, and Windows `x86_64`** with **0% idle GPU spin** and **< 1% idle CPU**.

---

## Highlights in `v4.0.0`

- **Self-Contained Bundled `scrcpy 5.2` + `adb`:** Zero external dependencies — resolves bundled runtime relative to the installed executable (never breaks when launched from a desktop menu icon!).
- **Identical Reactive Cross-Platform UI (`iced` `tiny-skia`):** Pure event-driven software 2D UI across **Debian**, **Ubuntu**, and **Windows** (`0.0%` idle CPU, `0%` idle GPU spin, `< 35 MB` RSS).
- **Offline-First Startup (< 500ms):** Opens immediately without a connected phone; all settings & presets are editable offline and auto-saved, while event-driven `adb host:track-devices` detects USB/Wi-Fi devices automatically.
- **Zero-Freeze Asynchronous Mode Switching:** Strict background `SessionActor` state machine (`Disconnected` → `Connecting` → `Connected` → `Switching` → `Disconnecting`) with 1.5s graceful `SIGTERM` → forced kill → child reaping and rapid switch coalescing.
- **Auto Host Monitor Fullscreen:** Automatically detects primary monitor resolution & scaling factor on Linux (Wayland/X11) and Windows, defaulting to **"Auto (Match Monitor & Fullscreen)"**.
- **Authentic Samsung DeX Input & Shortcuts:** Built directly from our [Samsung DeX Input & Shortcut Study](docs/SAMSUNG_DEX_INPUT_STUDY.md):
  - `--keyboard=uhid` (native `Ctrl+C`, `Ctrl+V`, `Ctrl+S`, `Ctrl+X`, `Ctrl+A`, `Ctrl+Z`, `Alt+Tab`, `Super`, and Arabic/English physical layouts via `Right Ctrl + K`).
  - `--shortcut-mod=rctrl` (so `scrcpy` NEVER steals Left Ctrl, Left Alt, or Left Super!).
  - `--mouse=sdk --mouse-bind=++++:bhsn` (seamless cursor with genuine Samsung DeX Right-Click context menus instead of Back!).
- **Persistent Startup & Crash Logging:** Automatically logs to `~/.local/state/dx-manager/app.log` (Linux) or `%LOCALAPPDATA%\dx-manager\app.log` (Windows).

---

## One-Line Debian / Ubuntu Install or Upgrade (`v4.0.0`)

```bash
curl -fsSL https://github.com/Abdullah-Alabduly/dx-manager-linux-rs/releases/download/v4.0.0/dx-manager-linux_4.0.0_amd64.deb -o /tmp/dx-manager.deb && sudo apt-get update && sudo apt-get install -y /tmp/dx-manager.deb
```

> No separate `scrcpy` or `adb` installation is required — both are bundled and verified inside `/usr/lib/dx-manager/runtime/`.

### Portable Linux `AppImage` (`x86_64`)

```bash
curl -fsSL https://github.com/Abdullah-Alabduly/dx-manager-linux-rs/releases/download/v4.0.0/dx-manager-linux-4.0.0-x86_64.AppImage -o dx-manager.AppImage && chmod +x dx-manager.AppImage && ./dx-manager.AppImage
```

### Windows (`x86_64`)

Download the **Windows Installer (`.exe`)** or **Portable `.zip`** from the [v4.0.0 Release Page](https://github.com/Abdullah-Alabduly/dx-manager-linux-rs/releases/tag/v4.0.0). Both include bundled `scrcpy.exe`, `scrcpy-server`, and `adb.exe`.

---

## Documentation

- [Samsung DeX Input & Shortcut Study](docs/SAMSUNG_DEX_INPUT_STUDY.md)
- [Full `.NET` Audit & Architecture](docs/FULL_ENGINEERING_AUDIT.md)
- [Licensing & Attribution (`MIT` + `Apache-2.0`)](NOTICE.md)
