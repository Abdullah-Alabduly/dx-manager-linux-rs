# Architecture & Windows-to-Linux Engineering Decisions

## 1. Upstream Audit Summary (`maze-mei/DX-Manager`)

The upstream Windows application (`DX-Manager` v3.0.1, MIT License) is a C# / .NET Framework 4.6.2
WinForms desktop orchestrator for Samsung DeX and Android single-app virtual displays. Its Windows
implementation relies on:

| Upstream Component (Windows) | Windows API / Dependency | Limitations on Linux |
| --- | --- | --- |
| UI & Window Management (`DexManager`) | WinForms / Win32 `HWND`, `User32.dll`, `Shell_NotifyIcon` | Windows-only |
| Display Streaming (`ScrcpyService`) | Spawns `scrcpy.exe` + `SDL3.dll` + Direct3D/DXGI | Subprocess wrapper, extra IPC hops, no native DMA-BUF zero-copy |
| Video Decode (bundled in `scrcpy.exe`) | D3D11VA / DXVA2 / Media Foundation | Windows-only |
| Audio Playback | WASAPI via SDL3 | Windows-only |
| USB & ADB (`AdbService`, `DXMAdbProxy`) | Spawns `adb.exe` + `AdbWinApi.dll` + `WinUSB` | Process spawn overhead per command, Windows drivers |
| Keyboard Hook (`KeyMappingService`) | `SetWindowsHookEx(WH_KEYBOARD_LL)` + `SendInput` | Win32 global hooks do not exist on Wayland |
| File Transfer IPC (`FileTransferProtocol`) | Windows Named Pipes (`\\.\pipe\DXM_*`) | Windows-only kernel object |
| Screen Capture (`CaptureCoordinator`) | Win32 GDI / DXGI Desktop Duplication | Windows-only |
| Native DeX Control (`NativeDexProtocol`) | TCP loopback `127.0.0.1:37125`, `DXND1` wire v7 | Cross-platform wire protocol — **preserved 100%** |
| Virtual Display (`VirtualDisplayService`) | ADB `settings put global overlay_display_devices` + `dumpsys display` | Cross-platform ADB protocol — **preserved 100%** |
| Phone Transfer (`PhoneTransferProtocol`) | TCP reverse tunnel, `DXMR` (`0x44584D52`) framing | Cross-platform wire protocol — **preserved 100%** |

---

## 2. Target Native Linux Rust Architecture (`dx-manager-linux-rs`)

`dx-manager-linux-rs` eliminates every Windows dependency and replaces the external `scrcpy.exe` /
SDL3 subprocess pipeline with a unified, zero-copy native Linux Rust workspace delivering **sub-16ms**
glass-to-glass pipeline latency.

```
┌──────────────────────────────────────────────────────────────────────────────┐
│                        dx-manager (crates/dex-cli)                           │
│  CLI (clap) · Config (TOML) · Diagnostics (--benchmark / doctor)             │
└───────────────────┬────────────────────────────────────────┬─────────────────┘
                    │ Control Plane (Tokio Async Runtime)    │ Hot Path (Dedicated OS Threads)
        ┌───────────▼───────────┐                ┌───────────▼───────────────────────────────────┐
        │   crates/dex-transport│                │ Media Thread (dex-media)                      │
        │  • nusb (Linux usbfs) │───Video/Audio──▶  Demuxer (H.264/H.265/AV1)                    │
        │  • Native ADB socket  │    Streams     │  Decoder: VA-API (DMA-BUF) → NVDEC → SW       │
        │  • Wi-Fi ADB + Pair   │                │  FramePool (pre-allocated, zero hot alloc)    │
        │  • Native DeX (DXND1) │                └───────────────────┬───────────────────────────┘
        │  • Virtual Display    │                                    │ DropOldestRing<PooledFrame>
        │  • Auto-reconnect 30s │                                    │ (bounded cap=2, lock-free)
        └───────────▲───────────┘                ┌───────────────────▼───────────────────────────┐
                    │ Control & File Sync        │ Render Thread (dex-render)                    │
        ┌───────────┴───────────┐                │  wgpu / Vulkan (Wayland xdg-shell + X11)      │
        │   crates/dex-input    │◀──Events───────│  DMA-BUF import / GPU NV12→RGB WGSL shader    │
        │  • Wayland/X11 capture│                │  Embedded 8×8 HUD overlay (Alt+I, 0 allocs)   │
        │  • EN/AR/KO IME+keys  │                └───────────────────────────────────────────────┘
        │  • Bidirectional Clip │                ┌───────────────────────────────────────────────┐
        │  • Drag&Drop Transfer │                │ Audio Thread (dex-audio)                      │
        └───────────────────────┘                │  Opus / PCM → PipeWire pw_stream (~5.3ms)     │
                                                 └───────────────────────────────────────────────┘
```

---

## 3. Windows-to-Linux Subsystem Replacements

| Subsystem | Windows Original | Native Linux Rust Replacement | Crate |
| --- | --- | --- | --- |
| USB Discovery | `WinUSB` / `AdbWinUsbApi.dll` | Pure-Rust `nusb` (Linux `usbfs` / `sysfs`) + `udev` rootless rules (`99-android-dex.rules`) | `dex-transport` |
| ADB Transport | Spawning `adb.exe` processes | Native async ADB smart-socket client (`127.0.0.1:5037`, `host:track-devices`, `shell:`, `sync:`, `localabstract:`, `tcp:`) with automatic `adb start-server` bootstrap | `dex-transport` |
| IPC (File Drop) | Windows Named Pipes | Linux Unix Domain Sockets (`$XDG_RUNTIME_DIR/dx-manager-*.sock`) with identical length-prefixed JSON wire format | `dex-core`, `dex-input` |
| Video Decode | D3D11VA / DXVA2 / Media Foundation | `libavcodec` FFI with hardware probe priority: **VA-API (DRM PRIME DMA-BUF)** → **NVDEC (CUDA)** → **Multi-threaded SW fallback** (`H.264`, `H.265/HEVC`, `AV1`) | `dex-media` |
| Zero-Copy Frame Sharing | DXGI Shared Surfaces | Linux **DMA-BUF** file descriptors (`DRM_FORMAT_NV12`/`P010`) exported from VA-API + pre-allocated `FramePool` + lock-free `DropOldestRing` (bounded capacity 2) | `dex-media`, `dex-core` |
| GPU Renderer | Direct3D 11 / SDL3 | **`wgpu` on Vulkan** (Wayland `xdg-shell` primary, X11 seamless fallback), GPU-side NV12→RGB BT.709 WGSL fragment shader, zero-alloc embedded bitmap HUD | `dex-render` |
| Audio Output | WASAPI | Native **PipeWire** (`libpipewire-0.3` / `pipewire-rs`) low-latency stream (`256/48000` ≈ 5.3ms) + `libopus` / PCM S16LE/F32LE decoder + headless null fallback | `dex-audio` |
| Input & IME | `SetWindowsHookEx(WH_KEYBOARD_LL)` | Native `winit` Wayland/X11 window input + full XKB/Unicode → Android `AKEYCODE_*` + `INJECT_TEXT` IME pipeline (English, Arabic UTF-8/RTL, Korean Hangul `Shift+Space`, Scroll Lock Enter/Shift+Enter, Right-Shift fix) | `dex-input` |
| Clipboard | Win32 `OpenClipboard` | `arboard` native Wayland data-control / X11 CLIPBOARD bidirectional sync with sequence-based anti-echo loop guard | `dex-input` |
| Screen Capture | DXGI / GDI | Direct GPU framebuffer / latest decoded frame PNG snapshot (`F8`) | `dex-render` |

---

## 4. Threading Model & Sub-16ms Latency Guarantees

1. **Strict Plane Separation:**
   - **`tokio` Multi-Thread Runtime** runs **only** the control plane: ADB device tracking (`host:track-devices`), USB hotplug polling, Wi-Fi ADB reconnection, Native DeX `DXND1` keepalive (`PING`), Unix socket file transfer IPC, and clipboard synchronization.
   - **Dedicated OS Threads** handle latency-critical loops:
     - `dex-video-rx`: Blocking socket read + demux + hardware/software decode into pre-allocated `FramePool` slots.
     - `dex-render`: Main `winit` Wayland/X11 event loop + `wgpu` Vulkan render pass + HUD overlay.
     - `dex-audio`: Dedicated audio decode & PipeWire mainloop thread.
2. **Bounded Drop-Oldest Backpressure (`DropOldestRing<T>`):**
   - Video frames pass from `dex-media` to `dex-render` through a fixed-capacity ring buffer (default capacity `2` frames).
   - If the renderer is busy when a new frame arrives, the **oldest unpresented frame is atomically evicted** and immediately returned to the `FramePool`, incrementing `telemetry.dropped_frames`. Queue latency can never grow unboundedly.
3. **Zero Hot-Path Heap Allocations:**
   - Video packet read buffers (`Vec<u8>`), decoded plane buffers (`FramePool`), audio PCM scratch buffers (`[f32; 5760 * 2]`), HUD vertex/instance buffers, and telemetry atomics are pre-allocated once on stream start/reconfiguration and reused across every frame.

---

## 5. Proprietary OEM & Platform Workarounds

1. **Samsung Native DeX (`dxm-native-dex.jar`):**
   - Samsung's proprietary DeX desktop activation uses hidden Android framework APIs invoked on-device by `dxm-native-dex.jar` (originally from upstream `NativeDex` / `ScrcpyDeX`).
   - On Linux, `dx-manager` speaks the **exact same `DXND1` v7 protocol** over ADB `tcp:37125` (`ATTACH`, `PING`, `VIEWER`, `CONFIGURE`, `POLICY`, `STATUS`, `STOP`) and automatically pushes a user-supplied or bundled `dxm-native-dex.jar` if present.
   - **Automatic Fallback:** On non-Samsung Android devices (Pixel, OnePlus, Xiaomi, AOSP 13–17) or when `dxm-native-dex.jar` is absent, `dx-manager` seamlessly falls back to **Android Desktop Mode / Simulated Secondary Display** (`settings put global overlay_display_devices <W>x<H>/<DPI>,hdmi` + `scrcpy-server` virtual display `--new-display`), preserving full dynamic window resize and clean RAII teardown on exit.
2. **Wayland Global Keyhooks Restriction:**
   - Wayland intentionally forbids global keyloggers (`SetWindowsHookEx` equivalents). Because `dx-manager` renders the Android display inside its own native `winit` Wayland window, all keyboard/mouse/IME/shortcut events are captured directly with zero privilege escalation and zero global hooks, supporting Wayland pointer-constraints (`Locked`/`Confined`) and fractional DPI scaling cleanly.
3. **Multilingual Input (Arabic, English, Korean):**
   - Latin ASCII keys use direct `SC_CONTROL_MSG_TYPE_INJECT_KEYCODE` with exact Android `AMETA_*` modifiers for gaming/shortcuts.
   - Non-ASCII Unicode characters — including **Arabic script (`U+0600..U+06FF`, `U+0750..U+077F`, Arabic Presentation Forms)** and **Korean Hangul** — are dispatched via scrcpy `SC_CONTROL_MSG_TYPE_INJECT_TEXT` (UTF-8) and IME commit events, while physical Arabic keyboard layouts still map modifier shortcuts (`Ctrl+C`, `Ctrl+V`, `Alt+Tab`) via physical evdev/XKB scancodes so shortcuts work regardless of active keyboard layout!
   - Upstream DX-Manager's Korean/English `Hangul` key (`Shift+Space`) and `Scroll Lock` Enter↔Shift+Enter toggle are faithfully preserved.
