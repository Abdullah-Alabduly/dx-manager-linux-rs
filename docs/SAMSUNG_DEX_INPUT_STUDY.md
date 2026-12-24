# Deep Analytical Study: Official Samsung DeX Input, Keyboard & Shortcut Architecture vs. `scrcpy`

**Author:** Swarm Agent 2 — Samsung DeX Input & UX Researcher  
**Target:** `dx-manager-linux-rs` v4.0.0 (Linux Debian/Ubuntu `amd64` + Windows `x86_64`)

---

## 1. How Official Samsung DeX Handles Keyboard, Mouse & Shortcuts

When a user connects a Samsung Galaxy phone to an official USB-C HDMI DeX Dock (or Samsung DeX for PC), Samsung OneUI registers the host keyboard and mouse as **true hardware HID peripherals** inside Android's Linux kernel input subsystem (`/dev/input/event*` via USB HID or Samsung's virtual HID bridge).

Because Android's `InputReader` / `PhoneWindowManager` / Samsung's `DexPolicy` sees a real **`InputDevice.SOURCE_KEYBOARD`** with a full hardware `KeyCharacterMap` (`.kcm`) and scancode layout (`.kl`):

1. **Application Shortcuts (`Ctrl+C`, `Ctrl+V`, `Ctrl+X`, `Ctrl+S`, `Ctrl+A`, `Ctrl+Z`, `Ctrl+F`, `Ctrl+W`, `Ctrl+T`):**
   - Delivered directly as raw USB HID scancodes + `META_CTRL_ON` modifier state into the focused DeX window (`EditText`, Chrome, VS Code Web, Termux, Microsoft Office, Samsung Notes).
   - Apps receive exact `KeyEvent` key-down/key-up pairs with `isCtrlPressed() == true` and hardware scancode intact.
2. **System & Window-Manager Shortcuts (`Alt+Tab`, `Alt+F4`, `Meta/Super`, `Meta+D`, `Meta+Left/Right`):**
   - Intercepted by Samsung's `PhoneWindowManager` / `DesktopMode` handler only when arriving from a physical/HID keyboard device targeting the DeX secondary display (`display_id > 0`).
3. **Mouse Interaction (Right-Click Context Menus, Hover, Scroll Wheel, Drag-and-Drop):**
   - Delivered as `SOURCE_MOUSE` with `BUTTON_PRIMARY`, `BUTTON_SECONDARY` (context menu), `BUTTON_TERTIARY`, `AXIS_VSCROLL` / `AXIS_HSCROLL`, and `ACTION_HOVER_MOVE`.
   - Right-click NEVER triggers Android `KEYCODE_BACK` in official DeX; it opens desktop context menus on files, taskbar icons, browser links, and text fields.
4. **Multilingual Input (Arabic + English Switching):**
   - Hardware HID keyboards switch active layouts on the phone using Android's Physical Keyboard language list (`Shift+Space`, `Ctrl+Space`, or `Alt+Shift` configured in *Settings → General Management → Physical Keyboard*).
   - Pressing keys emits USB HID usage codes (independent of host OS layout), which Android maps cleanly to either English (QWERTY) or Arabic (101/102) without broken dead keys or missing diacritics.

---

## 2. Why Naive `scrcpy` Setups Break Laptop Shortcuts & DeX Ergonomics

Running `scrcpy` with default flags causes five distinct input failures that break the Samsung DeX experience:

| # | Symptom in Naive `scrcpy` | Exact Technical Root Cause |
|---|---|---|
| 1 | **`Ctrl+S`, `Ctrl+Z`, `Ctrl+A`, `Ctrl+F`, `Alt+Tab` fail or behave inconsistently** | Default `scrcpy` uses `--keyboard=sdk`, which synthesizes high-level Android `KeyEvent`s via `InputManager.injectInputEvent()` rather than a physical HID device. Many Android/OneUI apps and `PhoneWindowManager` desktop shortcuts ignore synthetic SDK modifier chords or strip non-printable control combos. |
| 2 | **`scrcpy` steals `Left Alt`, `Left Super`, `Alt+F`, `Alt+C`, `Alt+V`, `Super+...`** | `scrcpy`'s default shortcut modifier is `--shortcut-mod=lalt,lsuper`. Any shortcut involving Left Alt or Left Super/Windows key is intercepted on the host by SDL/scrcpy before reaching Android — breaking `Alt+Tab`, `Alt+Shift` (language switch), and `Super` (DeX App Launcher). |
| 3 | **Right-click triggers Android "Back" instead of a DeX context menu** | In `--mouse=sdk` mode, `scrcpy` defaults to `--mouse-bind=bhsn:++++`, mapping the secondary (right) mouse button to `b` (`BACK`) instead of `+` (forward native right-click to Android). |
| 4 | **Cursor trapped inside window or awkward dual-cursor** | Pure `--mouse=uhid` locks/captures the host mouse pointer in SDL relative mode (requiring `LAlt`/`LSuper` to ungrab), which feels unfamiliar on multi-monitor desktops unless the user explicitly wants hardware HID mouse capture. |
| 5 | **Arabic/English typing produces garbled text or ignores host layout** | Under `--keyboard=sdk`, `scrcpy` sends ASCII characters via `KeyEvent` and falls back to `INJECT_TEXT` only for Latin/printable strings; Arabic Unicode characters often fail to inject unless either UHID physical Arabic layout is enabled on Android OR SDK IME clipboard injection is used. |

---

## 3. The "Authentic Samsung DeX Input" Engine Profile (`v4.0.0`)

Based on this study, `dx-manager-linux-rs` v4.0.0 implements an **Authentic Samsung DeX Input** default configuration in `crates/dex-core/src/config.rs` and `crates/dex-core/src/scrcpy.rs`:

### 3.1 Keyboard: `--keyboard=uhid` by Default (+ One-Click `--keyboard=sdk` Fallback)
- **`--keyboard=uhid`** creates a genuine Linux kernel virtual USB HID keyboard inside Android (`/dev/uhid`).
- Result: **`Ctrl+C`, `Ctrl+V`, `Ctrl+X`, `Ctrl+S`, `Ctrl+A`, `Ctrl+Z`, `Ctrl+Y`, `Ctrl+F`, `Ctrl+W`, `Alt+Tab`, `Alt+F4`, `Super` (DeX Launcher), `Super+D`, `Super+Arrow`** all behave identically to official Samsung DeX!
- **One-click SDK fallback:** Available in the **Input & System** tab (`Keyboard Mode -> SDK`) for older Android devices without kernel UHID or users who prefer host-side Linux/Windows IME composition.

### 3.2 Shortcut Non-Interception: `--shortcut-mod=rctrl` Default
- Default `scrcpy` shortcut modifier is remapped from `lalt,lsuper` to **`rctrl`** (Right Ctrl) — with `lctrl+lalt`, `ralt`, `rsuper`, and `lalt` selectable in the UI.
- Why `rctrl`?
  - **Zero collision with standard laptop shortcuts:** Left `Ctrl`, Left `Alt`, and Left `Super`/`Win` are **100% free** and forwarded straight to Samsung DeX!
  - `scrcpy` host actions remain easily accessible via Right Ctrl:
    - `Right Ctrl + F`: Toggle Fullscreen
    - `Right Ctrl + K`: Open Android **Physical Keyboard Settings** directly on the phone (one shortcut to add Arabic + English layouts!)
    - `Right Ctrl + C` / `Right Ctrl + V`: Explicit host↔device clipboard copy/paste (on top of automatic bidirectional clipboard sync).

### 3.3 Mouse: Authentic Right-Click Context Menus in Both Modes
- **UHID Mouse (`--mouse=uhid`):** Hardware USB HID mouse with native Samsung DeX right-click context menus, scroll wheel, drag-and-drop, and `--mouse-bind=++++:bhsn` (Shift+Right-Click still accesses Back if desired).
- **Seamless Desktop Mouse (`--mouse=sdk --mouse-bind=++++:bhsn`):** Default for multi-monitor/windowed comfort! Zero pointer capture/lock so your cursor glides seamlessly between Linux/Windows apps and the DeX desktop, **while explicitly overriding `--mouse-bind=++++:bhsn` so Right-Click opens Samsung DeX context menus instead of triggering Android Back!**

### 3.4 Arabic & English Bilingual Workflow
1. **Recommended (UHID mode — Authentic DeX):**
   - Connect to DeX and press **`Right Ctrl + K`** once to open Android's *Physical Keyboard* settings.
   - Add **English** and **Arabic (101)** layouts under Samsung Keyboard / Gboard.
   - Switch instantly between Arabic and English inside DeX using **`Shift+Space`** or **`Ctrl+Space`** (zero interference from `scrcpy` because `--shortcut-mod=rctrl` never intercepts Left Ctrl/Alt/Shift!).
2. **Bidirectional Clipboard Sync:**
   - Enabled by default (never passes `--no-clipboard-autosync` unless the user opts out), so copying Arabic or English text on Linux/Windows and pressing `Ctrl+V` inside DeX pastes seamlessly.

---

## 4. Exact Resulting `scrcpy` Command Profile (Authentic DeX)

```sh
scrcpy \
  --serial <SERIAL> \
  --display-id <DEX_DISPLAY_ID> \
  --video-codec=h264 \
  --video-bit-rate=12M \
  --max-fps=60 \
  --audio-codec=opus \
  --hwdec=auto \
  --keyboard=uhid \
  --mouse=sdk \
  --mouse-bind=++++:bhsn \
  --shortcut-mod=rctrl \
  --keep-active \
  --turn-screen-off \
  --no-power-on \
  --fullscreen
```

Every flag above is dynamically adapted to the detected `scrcpy` version (e.g., bundled `scrcpy 5.2` uses `--keep-active` and `--hwdec=auto`, while older system `scrcpy 3.x` automatically uses `--stay-awake` and omits `--hwdec=auto`) and verified by automated unit tests in `crates/dex-core/src/scrcpy.rs`.
