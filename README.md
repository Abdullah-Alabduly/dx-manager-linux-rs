# DX Manager for Linux (`dx-manager-linux-rs` v3.0.0)

Ultra-lightweight, whisper-quiet native Linux Rust rebuild of [`maze-mei/DX-Manager`](https://github.com/maze-mei/DX-Manager) for **Samsung DeX** and **Android Desktop Mode** — built with **native GTK4 + Libadwaita** and powered by your system-installed **`scrcpy`**.

Designed specifically for **Ubuntu / Debian `amd64`** (including Intel integrated GPUs) with **0.0% idle CPU**, **0% idle GPU spin**, and **< 35 MB idle RAM**.

---

## Why `v3.0.0` Is Whisper-Quiet

- **Zero Idle GPU/CPU Spin:** Purely event-driven native **GTK4 + Libadwaita** (`GMainLoop`) — zero continuous redraw loops (`ControlFlow::Poll` removed completely).
- **Zero Polling Loops:** Uses persistent **`adb host:track-devices`** sockets for instant USB & Wi-Fi plug/unplug detection without ever spawning `adb devices` in a loop.
- **Delegates Video/Audio/Input to System `scrcpy`:** Automatically detects your installed `scrcpy` binary (`PATH` or custom path), parses `scrcpy --version`, and dynamically adapts CLI flags across `scrcpy` 2.x, 3.x, 4.x, and 5.x.
- **Offline-First Control Center:** Opens immediately **without** a phone connected so you can configure presets, resolution, DPI, bitrate, FPS, codecs, mouse/keyboard modes, and wireless settings first, then plug in and click **Connect**.
- **True Samsung Native DeX:** Embeds the verified `dxm-native-dex.jar` (`DXND1` v7 loopback `SemWifiDisplayConfig` protocol) to launch an independent Samsung DeX secondary display (`display_id > 0`) — never accidental phone-screen mirroring or overlays.

---

## One-Line Ubuntu / Debian Install or Upgrade (`v3.0.0`)

```bash
curl -fsSL https://github.com/Abdullah-Alabduly/dx-manager-linux-rs/releases/download/v3.0.0/dx-manager-linux_3.0.0_amd64.deb -o /tmp/dx-manager.deb && sudo apt-get update && sudo apt-get install -y /tmp/dx-manager.deb scrcpy adb
```

Or run the portable AppImage (`x86_64`):

```bash
curl -fsSL https://github.com/Abdullah-Alabduly/dx-manager-linux-rs/releases/download/v3.0.0/dx-manager-linux-3.0.0-x86_64.AppImage -o dx-manager.AppImage && chmod +x dx-manager.AppImage && ./dx-manager.AppImage
```

---

## Features

- **Offline-First Control Center (`dx-manager`):**
  - **Connect & Devices:** Instant USB & Wi-Fi device panel (model, serial, Android version, transport badge), **Connect / Launch Desktop** & **Disconnect** buttons, saved **Profiles & Presets**, and **Wireless ADB** (`Enable TCP/IP`, `Pair`, `Connect`).
  - **Display & Media:** Samsung Native DeX, Android Virtual Display (`--new-display=WxH/DPI`), Single-App Window (`--start-app`), or Mirror; resolution presets (`720p`, `1600×900`, `1080p`, `1440p`, Custom `W×H`), DPI (`120–480`), FPS (`30`/`60`/`120` with Samsung 120 FPS safety policy), bitrate (`4M–32M`), video codec (`H.264`/`H.265`/`AV1`), audio forwarding & codec (`Opus`/`AAC`/`FLAC`/`Raw`), Keep Bluetooth Audio, Turn Phone Screen Off, Stay Awake, Fullscreen, Borderless, Always-on-Top.
  - **Input & System:** Mouse (`UHID`/`SDK`/`AOA`), Keyboard (`UHID`/`SDK` with full Arabic & English layout/IME support), automatic clipboard sync, shortcut modifier, custom `scrcpy`/`adb` paths, extra CLI args (with reserved-flag guard), and **Preview Command**.
  - **Expandable Diagnostics & Live Logs:** Real-time `scrcpy` + Native DeX + ADB log streaming, Copy/Clear buttons, and on-demand RSS memory readout.
  - **Persistent Config:** Saved automatically to `~/.config/dx-manager/config.toml`.
- **Full CLI Support:**
  - `dx-manager` / `dx-manager gui` — open the native Control Center
  - `dx-manager connect --preset "Samsung DeX 1080p"` — launch directly from terminal
  - `dx-manager devices` — list USB & Wi-Fi ADB devices
  - `dx-manager doctor --self-check` — verify `scrcpy`, `adb`, config, and idle CPU/RAM budgets
  - `dx-manager tcpip` / `dx-manager pair <IP:PORT> <CODE>` / `dx-manager wireless-connect <IP:PORT>`
  - `dx-manager cleanup` — clear stale `overlay_display_devices` state

---

## Build From Source

```bash
sudo apt-get install -y pkg-config libgtk-4-dev libadwaita-1-dev scrcpy adb
cargo build --release
./target/release/dx-manager doctor --self-check
./target/release/dx-manager
```

---

## Architecture & Engineering Documentation

- [Full `.NET` Audit & `v3.0.0` Architecture](docs/FULL_ENGINEERING_AUDIT.md)
- [`.NET` Reverse Engineering Blueprint](docs/DOTNET_REVERSE_ENGINEERING.md)
- [Licensing & Attribution (`MIT` + `Apache-2.0`)](NOTICE.md)
