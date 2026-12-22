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

### scrcpy Server (v3.3.4)
- **Source:** https://github.com/Genymobile/scrcpy
- **Copyright:** Copyright (C) 2018 Genymobile; Copyright (C) 2018-2026 Romain Vimont
- **License:** Apache License, Version 2.0 (see `licenses/scrcpy-LICENSE.txt`)
- **Scope:** `dx-manager-linux-rs` embeds the unmodified Apache-2.0 Android-side `scrcpy-server`
  (v3.3.4) DEX payload pushed to Android via ADB and implements a 100% native Rust client
  for its video/audio/control sockets. No scrcpy C client or SDL binaries are bundled.

### ScrcpyDeX / Native DeX Helper (`dxm-native-dex.jar` build 13)
- **Source:** https://github.com/Aureliano021/ScrcpyDex (adapted by `maze-mei/DX-Manager`)
- **Copyright:** Aureliano Peixoto and ScrcpyDeX contributors; maze (`DX-Manager`)
- **License:** Apache License, Version 2.0 (see `licenses/ScrcpyDex-APACHE-2.0.txt` and `licenses/ScrcpyDex-NOTICE.txt`)
- **Scope:** `dx-manager-linux-rs` embeds the unmodified `dxm-native-dex.jar` helper
  (SHA-256 `fa143f8726ba08338ac907b868fdd31b742308bffa0e7106f81ecee83484d6ea`) pushed to
  Android to activate Samsung's loopback Wireless DeX display (`DXND1` wire protocol v7).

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
