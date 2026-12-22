# dx-manager-linux-rs

**100% Native Linux Rust rebuild of [DX-Manager](https://github.com/maze-mei/DX-Manager)** for Samsung DeX and Android Desktop Mode — zero Wine, zero Electron, zero Windows compatibility layers.

Built as a modular 7-crate Rust workspace targeting **sub-16ms** glass-to-glass pipeline latency using **VA-API (DMA-BUF zero-copy) / NVDEC**, **`wgpu` / Vulkan** on native **Wayland (`xdg-shell`) & X11**, **PipeWire** low-latency audio, pure-Rust **`nusb`** USB discovery, and full multilingual **English / Arabic / Korean** input & IME support.

---

## One-Command Install (Ubuntu / Debian)

```bash
curl -fsSL https://github.com/Abdullah-Alabduly/dx-manager-linux-rs/releases/download/v2.0.0/dx-manager-linux_2.0.0_amd64.deb -o /tmp/dx-manager.deb && sudo apt-get install -y /tmp/dx-manager.deb && rm -f /tmp/dx-manager.deb
```

The `.deb` package is **100% self-contained** (embeds the verified `dxm-native-dex.jar` Samsung DeX activator and `scrcpy-server` 3.3.4 — no external `scrcpy` install needed) and automatically installs:
- `/usr/bin/dx-manager` (LTO-optimized, stripped native binary)
- `/lib/udev/rules.d/99-android-dex.rules` (rootless USB/ADB access via `uaccess` + `plugdev`)
- `/usr/share/applications/dx-manager.desktop` & scalable SVG icon

### Portable Bundle / AppImage
Download `dx-manager-linux-2.0.0-x86_64.AppImage` or `dx-manager-linux-2.0.0-x86_64.tar.gz` and verify against `SHA256SUMS.txt` on the [Releases page](https://github.com/Abdullah-Alabduly/dx-manager-linux-rs/releases/tag/v2.0.0).

See [docs/DOTNET_REVERSE_ENGINEERING.md](docs/DOTNET_REVERSE_ENGINEERING.md) for the complete A-to-Z `.NET` reverse-engineering specification and 1-to-1 protocol mapping.

---

## Key Features

- **Zero-Copy Hardware Video Pipeline (`dex-media` + `dex-render`)**:
  - Automatic probe order: **VA-API (Intel/AMD DRM PRIME DMA-BUF)** → **NVDEC (NVIDIA CUDA)** → **multi-threaded software fallback** for `H.264`, `H.265/HEVC`, and `AV1`.
  - GPU-side **BT.709 NV12→RGB** WGSL fragment shader on **Vulkan (`wgpu`)** with zero CPU color conversion.
  - Bounded lock-free **`DropOldestRing`** (capacity 2) + pre-allocated **`FramePool`** eliminates latency drift and hot-path allocations.
  - Toggleable zero-allocation performance HUD (`Alt+I`) displaying live FPS, decode ms, render ms, E2E latency, dropped frames, codec/GPU path, and RSS RAM.
- **Native Wayland & X11 Desktop Integration (`dex-render` + `dex-input`)**:
  - Native Wayland (`xdg-shell`, fractional DPI scaling, pointer capture `Alt+M`) with automatic X11 fallback.
  - Dynamic Android virtual display resolution & DPI reconfiguration on window resize.
  - Complete mouse, scroll, touch, and multilingual keyboard/IME injection (**English**, **Arabic UTF-8/RTL** with layout-independent `Ctrl+C`/`Ctrl+V` shortcuts, and **Korean Hangul** `Shift+Space` + `Scroll Lock` Enter↔Shift+Enter toggle).
  - Bidirectional Wayland/X11 ↔ Android clipboard synchronization with loop prevention.
  - Drag-and-drop recursive file & folder transfer over native ADB `sync:` preserving Unicode filenames and automatic collision numbering.
- **Direct USB & Wireless Transport (`dex-transport`)**:
  - Pure-Rust `nusb` USB Android/ADB discovery + native async ADB smart-socket client (`127.0.0.1:5037`, `host:track-devices`, `shell:`, `sync:`, `localabstract:`).
  - Wi-Fi ADB fallback, Android 11+ 6-digit wireless pairing (`dx-manager pair`), and auto-reconnect within the 30-second Native DeX retention grace window.
  - Wire-compatible with upstream Samsung Native DeX (`DXND1` v7 on port 37125) and automatic fallback to Android Desktop Mode / Virtual Display (`overlay_display_devices`).
- **Low-Latency PipeWire Audio (`dex-audio`)**:
  - Opus (`libopus`) and raw S16LE PCM decoded directly into native **PipeWire** (`pw_stream` target quantum `256/48000` ≈ 5.3 ms) with graceful headless fallback.

---

## Quick Usage

```bash
# Run full hardware, GPU, codec, PipeWire, and IME diagnostics benchmark
dx-manager --benchmark

# Check Linux desktop readiness (Vulkan, VA-API/NVDEC, PipeWire, Wayland/X11, udev)
dx-manager doctor

# List USB (nusb) and ADB devices
dx-manager devices

# Launch Samsung DeX / Android Desktop Mode (1920x1080 @ 60 FPS)
dx-manager dex --resolution 1920x1080 --dpi 240 --fps 60

# Mirror phone primary display
dx-manager mirror

# Pair & connect wirelessly (Android 11+ Wireless Debugging)
dx-manager pair 192.168.1.42:37123 123456
dx-manager connect 192.168.1.42:5555

# Push a folder with Arabic/Unicode filenames via native ADB sync
dx-manager push ./Documents --remote /sdcard/Download/
```

### Desktop Shortcuts
| Shortcut | Action |
| --- | --- |
| `Alt+I` | Toggle zero-allocation Performance HUD overlay |
| `Alt+F` / `F11` | Toggle borderless fullscreen |
| `Alt+G` | Fit window 1:1 to video resolution |
| `Alt+M` | Toggle Wayland/X11 pointer capture/lock |
| `F8` | Capture lossless PNG screenshot |
| `Alt+O` / `Alt+Shift+O` | Turn phone screen off / on |
| `Scroll Lock` | Toggle Enter ↔ Shift+Enter mode |

---

## Workspace Architecture

| Crate | Responsibility |
| --- | --- |
| `crates/dex-core` | scrcpy v3/v5 & Native DeX `DXND1` v7 & `DXMR` protocol framing, session FSM, lock-free `DropOldestRing`, shared traits, and `/proc/self/statm` telemetry |
| `crates/dex-transport` | Pure-Rust `nusb` USB discovery, native async ADB smart-socket client, wireless pairing, auto-reconnect, and virtual display / Native DeX launcher |
| `crates/dex-media` | Scrcpy demuxer, FFmpeg `libavcodec` VA-API (DMA-BUF) / NVDEC / SW decoder (`H.264`, `H.265`, `AV1`), and pre-allocated `FramePool` |
| `crates/dex-audio` | `libopus` / PCM S16LE decoder feeding native PipeWire `pw_stream` |
| `crates/dex-input` | Wayland/X11 keyboard & EN/AR/KO IME translator, pointer/touch mapper, bidirectional clipboard sync, drag-and-drop planner, and Unix Domain Socket IPC |
| `crates/dex-render` | `wgpu`/Vulkan renderer with GPU NV12→RGB WGSL shader, embedded 8×8 HUD overlay, and headless Vulkan benchmark engine |
| `crates/dex-cli` | `dx-manager` CLI entrypoint, XDG TOML configuration, session orchestrator, and `--benchmark` diagnostics |

See [docs/ARCHITECTURE_AND_DECISIONS.md](docs/ARCHITECTURE_AND_DECISIONS.md) and [docs/DECISIONS.md](docs/DECISIONS.md) for the complete Windows-to-Linux subsystem replacement blueprint.

---

## Building from Source (Ubuntu 24.04+)

```bash
sudo apt-get update && sudo apt-get install -y \
  pkg-config libclang-dev libavcodec-dev libavutil-dev libavformat-dev libswscale-dev \
  libva-dev libdrm-dev libpipewire-0.3-dev libspa-0.2-dev libopus-dev \
  libwayland-dev libxkbcommon-dev libvulkan-dev libudev-dev \
  libx11-dev libxcursor-dev libxi-dev libxrandr-dev \
  libxcb1-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev

cargo build --release
./target/release/dx-manager --benchmark
```

---

## License & Attribution

Licensed under the **MIT License** — see [LICENSE](LICENSE) and [NOTICE.md](NOTICE.md).
Inspired by and wire-compatible with [maze-mei/DX-Manager](https://github.com/maze-mei/DX-Manager).
