# Third-Party Notices & Attribution

`dx-manager-linux-rs` is an independent, 100% native Linux Rust rebuild inspired by
and protocol-compatible with [DX-Manager](https://github.com/maze-mei/DX-Manager).

## Upstream Attribution

### DX-Manager
- **Source:** https://github.com/maze-mei/DX-Manager
- **Copyright:** Copyright (c) 2026 maze (`https://github.com/maze-mei`)
- **License:** MIT License
- **Scope:** Protocol compatibility for Native DeX control (`DXND1` wire protocol v7),
  Phone Transfer (`DXMR` framing), File Transfer IPC message schema (migrated from
  Windows Named Pipes to Linux Unix Domain Sockets), virtual display management rules,
  and keyboard/shortcut ergonomics.

### scrcpy Protocol & Server Compatibility
- **Source:** https://github.com/Genymobile/scrcpy
- **Copyright:** Copyright (C) 2018 Genymobile; Copyright (C) 2018-2026 Romain Vimont
- **License:** Apache License, Version 2.0
- **Scope:** `dx-manager-linux-rs` implements a native Rust client for the scrcpy
  video/audio/control socket protocol (H.264/H.265/AV1, Opus/PCM, input/clipboard
  control messages). No scrcpy C source code or SDL binaries are bundled.

### ScrcpyDeX Protocol Reference
- **Source:** https://github.com/Aureliano021/ScrcpyDex
- **Copyright:** Aureliano Peixoto and ScrcpyDeX contributors
- **License:** Apache License, Version 2.0
- **Scope:** Referenced via upstream `NativeDex` helper wire protocol (`DXND1`).

### Android Debug Bridge (ADB) Protocol
- **Source:** https://android.googlesource.com/platform/packages/modules/adb/
- **License:** Apache License, Version 2.0
- **Scope:** Native Rust implementation of the ADB smart-socket client protocol
  (`127.0.0.1:5037`, `host:track-devices`, `shell:`, `sync:`, `localabstract:`, `tcp:`).

## Dynamic Linux System Libraries
`dx-manager-linux-rs` dynamically links standard Linux system libraries when present:
- **FFmpeg (`libavcodec`, `libavutil`)** — LGPL-2.1-or-later (hardware VA-API/NVDEC & software video decoding)
- **libva / libva-drm / libdrm** — MIT License (VA-API DMA-BUF zero-copy hardware acceleration)
- **PipeWire (`libpipewire-0.3`)** — MIT License (low-latency native Linux audio streaming)
- **libopus** — BSD 3-Clause License (low-latency Opus audio decoding)
- **Vulkan / Wayland / X11 / xkbcommon** — Apache-2.0 / MIT Licenses

## Trademark Notice
Samsung and Samsung DeX are trademarks of Samsung Electronics Co., Ltd.
Android is a trademark of Google LLC. This project is not affiliated with,
sponsored by, or endorsed by Samsung Electronics or Google LLC.
