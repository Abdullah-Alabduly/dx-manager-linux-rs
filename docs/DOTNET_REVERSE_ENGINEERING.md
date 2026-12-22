# Exhaustive .NET Reverse Engineering Blueprint (`maze-mei/DX-Manager`)

This document is the complete A-to-Z static reverse-engineering analysis of the original Windows `.NET Framework 4.6.2` application ([maze-mei/DX-Manager](https://github.com/maze-mei/DX-Manager) v3.0.1) and its Android-side Java payload (`NativeDex`), establishing the exact 1-to-1 protocol and architectural specification implemented in `dx-manager-linux-rs` v2.0.0.

---

## 1. Original `.NET` Solution & Component Inventory

| Solution / Project | Target Runtime | Entrypoint / Role |
| --- | --- | --- |
| `DexManager.sln` → `DexManager/DexManager.csproj` | `.NET Framework 4.6.2` (`WinExe`, x64) | `DexManager/Program.cs`: WinForms UI (`MainForm`, `SettingsForm`), tray icon, Win32 keyboard hook, session orchestrator, Native DeX controller, virtual display service, file transfer coordinator |
| `DexManager.AdbProxy/DexManager.AdbProxy.csproj` | `.NET Framework 4.6.2` (`Exe`) | `DexManager.AdbProxy/Program.cs`: Intercepts `scrcpy.exe`'s `adb push` calls and forwards them over Windows Named Pipes (`\\.\pipe\DXM_*`) to `FileTransferCoordinator` |
| `DexManager.Core` / `DexManager.Mac` | `.NET 8.0` | Cross-platform shared abstractions for the macOS TUI/CLI port |
| `NativeDex/` → `DexManager/tools/native-dex/dxm-native-dex.jar` (48 KiB) | Android ART (`app_process`) | Build `13`, wire protocol `7`, SHA-256 `FA143F8726BA08338AC907B868FDD31B742308BFFA0E7106F81ECEE83484D6EA`. Activates **real Samsung Native DeX** via loopback Wi-Fi Display (`127.0.0.1:7236` RTSP) with zero root, zero Wi-Fi, and zero phone-side overlay |
| `DexManager/tools/scrcpy/scrcpy-server` (5.0.1) & `tools/scrcpy/scrcpy-server` (3.3.4, 89 KiB) | Android ART (`app_process`) | Video/Audio encoder & input injector targeting the specific `display_id > 0` created by `NativeDexServer` |

### Win32 P/Invoke Surface Audited (`DexManager/Utils/NativeMethods.cs` & UI)
- `kernel32.dll`: `GetErrorMode`, `SetErrorMode`, `GetModuleHandle`
- `user32.dll`: `SetWindowsHookEx(WH_KEYBOARD_LL)`, `UnhookWindowsHookEx`, `CallNextHookEx`, `SendInput`, `keybd_event`, `RegisterHotKey`, `UnregisterHotKey`, `GetForegroundWindow`, `GetWindowThreadProcessId`, `GetWindowRect`, `GetClientRect`, `ClientToScreen`, `ClipCursor`, `ShowWindow`, `SetForegroundWindow`
- `dwmapi.dll`: `DwmGetWindowAttribute(DWMWA_EXTENDED_FRAME_BOUNDS)`
- `gdi32.dll`: `AddFontMemResourceEx` (embedded UI font loading)

---

## 2. Exact Step-by-Step Execution & Protocol Trace (Plug-in → Samsung DeX Desktop)

When a user plugs in a Samsung Galaxy phone and launches **Native DeX** in the original `.NET` app (`DexOrchestrator.StartCore` → `NativeDexSessionService.Start` → `NativeDexProcessController` → `ScrcpyService.Start`), the exact byte-level sequence is:

```
┌───────────────────────────────────────────────────────────────────────────────┐
│ PC Host (Original: C# .NET 4.6.2  |  Port: Native Linux Rust dx-manager)      │
└───────────────────────────────────────┬───────────────────────────────────────┘
                                        │
  1. Remove any stale overlay           │  adb shell settings delete global overlay_display_devices
  2. Check journal / retained display   │  CLASSPATH=/data/local/tmp/dxm-github-native-<sha16>.jar
                                        │  app_process / io.github.mazemei.dxmnativedex.NativeDexServer status <token32>
                                        │  → DXND1|<token>|PRESENCE|PRESENT|ABSENT|STALE
  3. Wait for phone awake               │  adb shell dumpsys power  (mWakefulness=Awake || mInteractive=true)
  4. Capture original power setting     │  adb shell settings get global stay_on_while_plugged_in
                                        │  (normalize "" / "null" → "missing")
  5. Upload & SHA-256 verify JAR        │  adb push → /data/local/tmp/dxm-github-native-fa143f8726ba0833.jar
                                        │  adb shell sha256sum /data/local/tmp/dxm-github-native-fa143f8726ba0833.jar
                                        │  (MUST match exact regex ^/data/local/tmp/dxm-github-native-[0-9a-f]{16}\.jar$)
  6. Launch detached Android owner      │  CLASSPATH=/data/local/tmp/dxm-github-native-fa143f8726ba0833.jar
                                        │  app_process / io.github.mazemei.dxmnativedex.NativeDexServer
                                        │  launch <token32> <W> <H> <DPI> 30 basic <restore:0|1> <powerOriginal> 0 <keepBt:0|1>
                                        │  ← DXND1|<token>|LAUNCHED|1
                                        ▼
┌───────────────────────────────────────────────────────────────────────────────┐
│ On-Device Android Process (`NativeDexServer serve` + `DexActivator.java`)     │
│  • Calls Os.setsid() (survives USB disconnect for 30s reconnect grace)        │
│  • Spawns independent crash-cleanup watchdog (`NativeDexGuardian`)            │
│  • Opens loopback TCP control server on 127.0.0.1:37125                       │
│  • Builds `android.hardware.display.SemWifiDisplayConfig$Builder`:            │
│      setApConnection("127.0.0.1", "7236", "DXM-Native-<tok12>", "02:xx:..")   │
│      setMode(2)  // MODE_WIRELESS_DEX                                         │
│  • Calls Samsung DisplayManagerService.connectWifiDisplayWithConfig()         │
│  • Completes WFD Miracast RTSP M1–M7 handshake on 127.0.0.1:7236 + UDP drain  │
│  • system_server creates REAL independent Samsung DeX display (displayId > 0, │
│    FLAG_WIRELESS_DEX_DISPLAY 0x4000000 | FLAG_EXTERNAL_DEX_HOSTING 0x20000)   │
│  • Applies & verifies resolution/DPI via `wm size WxH -d <id>` / `wm density` │
└───────────────────────────────────────┬───────────────────────────────────────┘
                                        │
  7. Attach control channel (tcp:37125) │  → "ATTACH <token32>\n"
                                        │  ← "DXND1|<token>|READY|<displayId>|<W>|<H>|<DPI>|<helperPid>|<guardPid>\n"
  8. Acknowledge policy (2nd tcp:37125) │  → "CONFIGURE <token32> 30 basic <restore:0|1> <powerOriginal> 0 0\n"
                                        │  ← "DXND1|<token>|CONFIGURED|30\n"
  9. Live heartbeat loop (every 500ms)  │  → "VIEWER <token32> 1 <stayAwake:0|1>\n"
                                        │  → "PING <token32>\n"  (every 500ms!)
 10. Stream ONLY DeX displayId (> 0)    │  Push embedded scrcpy-server (3.3.4) → /data/local/tmp/scrcpy-server.jar
                                        │  Launch: com.genymobile.scrcpy.Server 3.3.4 scid=<hex>
                                        │    tunnel_forward=true send_dummy_byte=true send_device_meta=true
                                        │    send_codec_meta=true send_frame_meta=true display_id=<displayId>
                                        │    video=true audio=true control=true power_on=false ...
                                        │  Connect localabstract:scrcpy_<scid> (video, audio, control):
                                        │    Video socket: read 1-byte dummy 0x00 → 64B DeviceMeta → 12B VideoHeader
                                        │    → [8B pts_flags | 4B size | payload] → VA-API/NVDEC/SW → Vulkan window
                                        │    Control socket: mouse/scroll/EN+AR+KO IME targeted strictly to displayId
 11. Clean Shutdown                     │  → "STOP <token32>\n"  ← "DXND1|<token>|STOPPED|1\n"
                                        │  (fallback: `NativeDexServer recover <token32>` ← `DXND1|<token>|RECOVERED|1`)
```

---

## 3. Root-Cause Diagnosis of Previous Overlay / Screen-Mirror Failure (`v1.0.0`)

Our audit identified **six exact root causes** in `v1.0.0` that prevented real Samsung Native DeX from launching and caused fallback to a phone-side overlay / broken stream:

1. **Missing Embedded Android Payloads (`dxm-native-dex.jar` & `scrcpy-server`):** `v1.0.0` expected users to supply `--native-dex-jar` and install external `scrcpy`. With `native_dex_jar_path = None`, Native DeX immediately failed and silently fell back to `settings put global overlay_display_devices`, which draws an Android Developer Options floating overlay on the phone screen instead of Samsung DeX.
2. **Rejected Helper Remote Classpath:** `v1.0.0` pushed the JAR to `/data/local/tmp/dxm-native-dex.jar`. `NativeDexServer.java:166` explicitly rejects any classpath not matching `^/data/local/tmp/dxm-github-native-[0-9a-f]{16}\.jar$`.
3. **Missing `CONFIGURE`, `VIEWER`, and 500ms `PING` Heartbeat:** `v1.0.0` never sent the `CONFIGURE <token> 30 basic ...` second-channel acknowledgement, never sent `VIEWER <token> 1 ...`, and never ran the 500ms `PING <token>` loop required by `NativeRetentionState` to keep the DeX session alive.
4. **Missing `send_dummy_byte` Handshake & Version Mismatch on `scrcpy-server`:** `v1.0.0` hardcoded `scrcpy-server` version `"3.1"` and did not consume the 1-byte `0x00` dummy byte sent by `scrcpy-server` when `tunnel_forward=true` (shifting `DeviceMetaHeader` and `VideoStreamHeader` by 1 byte).
5. **Silent Fallback to Phone Overlay:** In upstream `DexOrchestrator.cs`, Native DeX mode (`DexDisplayMode.Native`) NEVER silently falls back to `overlay_display_devices`; legacy overlay requires explicit opt-in (`--legacy-overlay`).
6. **Debug HUD Enabled by Default:** `v1.0.0` enabled the telemetry HUD overlay on startup (`show_hud = true`) instead of presenting a clean Samsung DeX desktop window (`show_hud = false`, opt-in via `Alt+I` or `--hud`).

Every single one of these 6 defects is eliminated in **`v2.0.0`**.

---

## 4. 1-to-1 Mapping Table (`.NET` Windows → Native Linux Rust)

| Original C# Class / Windows API / Protocol Step | Native Linux Rust Equivalent (`dx-manager-linux-rs` v2.0.0) | Crate |
| --- | --- | --- |
| `DexManager.Services.NativeDexProtocol` (`DXND1` v7) | `dex_core::protocol::native_dex` (`SessionToken`, `NativeDexCommand`, `NativeDexEvent`, `parse_line`, `power_recovery_value`) | `dex-core` |
| `DexManager.Services.NativeDexHelperRelease` (SHA-256 `FA143F87...`) | Embedded `dxm-native-dex.jar` (`include_bytes!`) + SHA-256 verification + exact `/data/local/tmp/dxm-github-native-fa143f8726ba0833.jar` path | `dex-transport` |
| `DexManager.Services.NativeStartReadiness` (`dumpsys power`) | `dex_transport::display::wait_for_phone_awake` + `parse_wake_state` (`Awake`/`Sleeping`/`Unknown`) | `dex-transport` |
| `DexManager.Services.NativeDexSessionService` & `NativeDexProcessController` | `dex_transport::display::NativeDexSession` (journal persistence, `status` presence check, `launch`, `ATTACH`, `CONFIGURE`, 500ms `PING`/`VIEWER` loop, clean `STOP` + `recover`) | `dex-transport` |
| `DexManager.Services.VirtualDisplayService` (`overlay_display_devices`) | `dex_transport::display::VirtualDisplayManager` (clears stale overlays before Native DeX; explicit `--legacy-overlay` opt-in only) | `dex-transport` |
| `DexManager.Services.AdbService` (`adb.exe` + `AdbWinUsbApi.dll`) | Pure-Rust `nusb` USB discovery + native async `AdbClient` smart-socket (`127.0.0.1:5037`, `host:track-devices`, `shell:`, `sync:`, `localabstract:`, `tcp:`) | `dex-transport` |
| `DexManager.Services.ScrcpyService` (`scrcpy.exe` + `SDL3.dll` + Direct3D/DXGI) | Embedded `scrcpy-server` `3.3.4` (`include_bytes!`) launched via `launch_scrcpy_session` (`send_dummy_byte=true`, `display_id=<dex_id>`, `power_on=false`) + in-process `FfmpegVideoDecoder` (VA-API DMA-BUF / NVDEC / SW) + `WgpuVideoEngine` (Vulkan on Wayland `xdg-shell` / X11) | `dex-transport`, `dex-media`, `dex-render` |
| Windows WASAPI audio (via SDL3) | `dex_audio::OpusDecoder` (`libopus`) / `PcmS16Decoder` → native Linux **PipeWire** (`pipewire 0.9.2`, `256/48000` ≈ 5.3ms) | `dex-audio` |
| `DexManager.Services.KeyMappingService` (`SetWindowsHookEx` / `SendInput`) | `dex_input::InputTranslator` (Wayland/X11 native events → Android `AKEYCODE_*` + UTF-8 `InjectText` for Arabic/English/Korean, `Scroll Lock` Enter↔Shift+Enter, Hangul `Shift+Space`) | `dex-input` |
| `DexManager.AdbProxy` + `Shared/FileTransferProtocol.cs` (Named Pipes) | `dex_input::file_drop` (Linux Unix Domain Sockets `$XDG_RUNTIME_DIR/dx-manager-*.sock` + recursive Unicode `plan_dropped_path` + native ADB `sync:`) | `dex-core`, `dex-input` |
| `DexManager.Services.CaptureService` (Win32 GDI/DXGI) | `dex_render::gpu::save_nv12_screenshot_png` (`F8`) | `dex-render` |
