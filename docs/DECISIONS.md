# Executive Architectural Decisions (ADR Log)

This document records autonomous architectural and crate-selection decisions made during the native Linux Rust rebuild of `maze-mei/DX-Manager`. For the full subsystem architecture diagram and Windows-to-Linux mapping table, see [ARCHITECTURE_AND_DECISIONS.md](ARCHITECTURE_AND_DECISIONS.md).

## ADR-001: Native Client vs. `scrcpy` Subprocess Wrapper
- **Decision:** Implement native Rust scrcpy protocol framing, media decoding, PipeWire audio, input injection, and `wgpu`/Vulkan rendering directly in-process instead of wrapping `scrcpy` + SDL3 binaries.
- **Rationale:** Eliminates subprocess IPC hops, SDL3 overhead, and extra frame copies; enables direct VA-API DMA-BUF zero-copy handoff to Vulkan, bounded drop-oldest backpressure, and an integrated zero-allocation performance HUD.

## ADR-002: Pure-Rust `nusb` + Native ADB Smart-Socket Protocol
- **Decision:** Use `nusb` (pure Rust Linux `usbfs`/`sysfs`) for direct USB ADB interface detection and implement the ADB smart-socket TCP client (`127.0.0.1:5037`, `host:track-devices`, `shell:`, `sync:`, `localabstract:`) in `dex-transport`, only invoking the system `adb` binary if the ADB daemon needs initial startup (`adb start-server`).
- **Rationale:** Zero C `libusb` dependency, instant cable replug detection, and zero process-spawn latency during streaming, virtual display resizing, or drag-and-drop file pushes.

## ADR-003: Runtime-Probed FFmpeg `libavcodec` FFI for VA-API / NVDEC / SW Decoding
- **Decision:** Dynamically link system `libavcodec` / `libavutil` / `libva-drm` via a tightly audited, `// SAFETY:`-documented FFI layer in `dex-media` with automatic probe order: **VA-API (DMA-BUF)** → **NVDEC (CUDA)** → **Multi-threaded Software Fallback** (`H.264`, `H.265`, `AV1`).
- **Rationale:** System FFmpeg ships on every Linux desktop (Ubuntu/Debian/Fedora/Arch) with full hardware acceleration and distro security updates, avoids fragile static FFmpeg compilation, and exports `AV_PIX_FMT_DRM_PRIME` DMA-BUF descriptors directly for zero-copy Vulkan import.

## ADR-004: `wgpu` (Vulkan Primary) + GPU NV12→RGB WGSL Shader + Embedded Bitmap HUD
- **Decision:** Render video via `wgpu` targeting Vulkan on Wayland (`xdg-shell`) with seamless X11 fallback, performing BT.709 NV12 YUV→RGB conversion inside a WGSL fragment shader and compositing the toggleable performance HUD (`Alt+I`) using an embedded 8×8 bitmap font atlas.
- **Rationale:** Eliminates CPU YUV conversion and external font-shaping/UI frameworks (no GTK/Qt/Electron bloat), keeps binary size tiny and RSS minimal, and guarantees zero per-frame heap allocations in the render loop.

## ADR-005: Native PipeWire Output with Headless Fallback + Unix Domain Socket IPC
- **Decision:** Stream decoded Opus/PCM audio directly to PipeWire (`libpipewire-0.3` / `pipewire-rs`, target latency `256/48000` ≈ 5.3 ms) with an automatic silent null-sink fallback in headless/CI environments; replace Windows Named Pipes (`\\.\pipe\DXM_*`) with `$XDG_RUNTIME_DIR` Unix Domain Sockets (`AF_UNIX`).
- **Rationale:** Matches modern Linux desktop audio standards (Ubuntu 24.04+, Fedora, Arch) while keeping `--benchmark` and automated tests 100% functional without a running audio daemon.
