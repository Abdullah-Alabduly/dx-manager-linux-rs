//! Complete Linux XKB/Wayland/X11 keycode & IME Unicode -> Android `AKEYCODE_*` / `InjectText`
//! translator with full English, Arabic (UTF-8 + layout-independent Ctrl/Alt shortcuts), and
//! Korean Hangul parity with upstream DX-Manager.

use dex_core::protocol::scrcpy::{AndroidKeyAction, ControlMessage, MAX_INJECT_TEXT_BYTES};
use winit::event::ElementState;
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

// Android `AMETA_*` modifier bitflags (`android/input.h`).
pub const AMETA_NONE: u32 = 0;
pub const AMETA_ALT_ON: u32 = 0x02;
pub const AMETA_ALT_LEFT_ON: u32 = 0x10;
pub const AMETA_SHIFT_ON: u32 = 0x01;
pub const AMETA_SHIFT_LEFT_ON: u32 = 0x40;
pub const AMETA_CTRL_ON: u32 = 0x1000;
pub const AMETA_CTRL_LEFT_ON: u32 = 0x2000;
pub const AMETA_META_ON: u32 = 0x1_0000;
pub const AMETA_META_LEFT_ON: u32 = 0x2_0000;

// Selected Android `AKEYCODE_*` constants (`android/keycodes.h`).
pub const AKEYCODE_HOME: u32 = 3;
pub const AKEYCODE_BACK: u32 = 4;
pub const AKEYCODE_0: u32 = 7;
pub const AKEYCODE_A: u32 = 29;
pub const AKEYCODE_TAB: u32 = 61;
pub const AKEYCODE_SPACE: u32 = 62;
pub const AKEYCODE_ENTER: u32 = 66;
pub const AKEYCODE_DEL: u32 = 67;
pub const AKEYCODE_GRAVE: u32 = 68;
pub const AKEYCODE_MINUS: u32 = 69;
pub const AKEYCODE_EQUALS: u32 = 70;
pub const AKEYCODE_LEFT_BRACKET: u32 = 71;
pub const AKEYCODE_RIGHT_BRACKET: u32 = 72;
pub const AKEYCODE_BACKSLASH: u32 = 73;
pub const AKEYCODE_SEMICOLON: u32 = 74;
pub const AKEYCODE_APOSTROPHE: u32 = 75;
pub const AKEYCODE_SLASH: u32 = 76;
pub const AKEYCODE_COMMA: u32 = 55;
pub const AKEYCODE_PERIOD: u32 = 56;
pub const AKEYCODE_ALT_LEFT: u32 = 57;
pub const AKEYCODE_ALT_RIGHT: u32 = 58;
pub const AKEYCODE_SHIFT_LEFT: u32 = 59;
pub const AKEYCODE_SHIFT_RIGHT: u32 = 60;
pub const AKEYCODE_ESCAPE: u32 = 111;
pub const AKEYCODE_FORWARD_DEL: u32 = 112;
pub const AKEYCODE_CTRL_LEFT: u32 = 113;
pub const AKEYCODE_CTRL_RIGHT: u32 = 114;
pub const AKEYCODE_CAPS_LOCK: u32 = 115;
pub const AKEYCODE_META_LEFT: u32 = 117;
pub const AKEYCODE_META_RIGHT: u32 = 118;
pub const AKEYCODE_MOVE_HOME: u32 = 122;
pub const AKEYCODE_MOVE_END: u32 = 123;
pub const AKEYCODE_INSERT: u32 = 124;
pub const AKEYCODE_PAGE_UP: u32 = 92;
pub const AKEYCODE_PAGE_DOWN: u32 = 93;
pub const AKEYCODE_DPAD_UP: u32 = 19;
pub const AKEYCODE_DPAD_DOWN: u32 = 20;
pub const AKEYCODE_DPAD_LEFT: u32 = 21;
pub const AKEYCODE_DPAD_RIGHT: u32 = 22;
pub const AKEYCODE_F1: u32 = 131;

/// Host-side desktop shortcuts intercepted by `dx-manager` (matching upstream DX-Manager).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostShortcut {
    ToggleHud,
    ToggleFullscreen,
    FitWindowOneToOne,
    TogglePointerCapture,
    CaptureScreenshot,
    ScreenOff,
    ScreenOn,
}

/// Output of translating a Linux keyboard/IME event.
#[derive(Debug, Clone, PartialEq)]
pub enum TranslatedInput {
    None,
    Shortcut(HostShortcut),
    Messages(Vec<ControlMessage>),
}

/// Ergonomic key-mapping rules matching upstream `KeyMappingService.cs`.
#[derive(Debug, Clone)]
pub struct KeyTranslatorConfig {
    /// Scroll Lock toggles Enter <-> Shift+Enter (useful for AI chat apps).
    pub scroll_lock_enter_toggle: bool,
    /// Map Korean Hangul / Lang1 key to `Shift+Space`.
    pub hangul_to_shift_space: bool,
    /// Map Right Shift to Left Shift for compatibility with Android IMEs.
    pub right_shift_compat: bool,
}

impl Default for KeyTranslatorConfig {
    fn default() -> Self {
        Self {
            scroll_lock_enter_toggle: true,
            hangul_to_shift_space: true,
            right_shift_compat: false,
        }
    }
}

/// Stateful keyboard & IME translator supporting English, Arabic, and Korean seamlessly.
pub struct InputTranslator {
    config: KeyTranslatorConfig,
    modifiers: ModifiersState,
    enter_shift_mode: bool,
}

impl InputTranslator {
    pub fn new(config: KeyTranslatorConfig) -> Self {
        Self {
            config,
            modifiers: ModifiersState::empty(),
            enter_shift_mode: false,
        }
    }

    pub fn set_modifiers(&mut self, modifiers: ModifiersState) {
        self.modifiers = modifiers;
    }

    pub fn enter_shift_mode(&self) -> bool {
        self.enter_shift_mode
    }

    /// Translate an IME committed Unicode string (Arabic, Korean, Emoji, composed Latin)
    /// into chunked `InjectText` control messages safe for the 300-byte wire limit.
    pub fn translate_ime_commit(&self, text: &str) -> TranslatedInput {
        if text.is_empty() {
            return TranslatedInput::None;
        }
        let msgs = chunk_inject_text(text);
        if msgs.is_empty() {
            TranslatedInput::None
        } else {
            TranslatedInput::Messages(msgs)
        }
    }

    /// Translate a `winit` keyboard event into host shortcuts or Android control messages.
    pub fn translate_key(
        &mut self,
        physical: PhysicalKey,
        logical: &Key,
        state: ElementState,
        repeat: bool,
    ) -> TranslatedInput {
        let pressed = state == ElementState::Pressed;
        let action = if pressed {
            AndroidKeyAction::Down
        } else {
            AndroidKeyAction::Up
        };
        let code = match physical {
            PhysicalKey::Code(c) => Some(c),
            PhysicalKey::Unidentified(_) => None,
        };

        // 1. Host shortcuts (intercepted on key down only).
        if pressed && !repeat {
            if let Some(sc) = self.detect_shortcut(code) {
                return TranslatedInput::Shortcut(sc);
            }
            if self.config.scroll_lock_enter_toggle && code == Some(KeyCode::ScrollLock) {
                self.enter_shift_mode = !self.enter_shift_mode;
                return TranslatedInput::None;
            }
        }

        // 2. Korean Hangul / Lang1 -> Shift+Space parity with DX-Manager.
        if self.config.hangul_to_shift_space
            && matches!(code, Some(KeyCode::Lang1 | KeyCode::Convert))
        {
            if pressed && !repeat {
                return TranslatedInput::Messages(vec![
                    ControlMessage::InjectKeycode {
                        action: AndroidKeyAction::Down,
                        keycode: AKEYCODE_SPACE,
                        repeat: 0,
                        metastate: AMETA_SHIFT_ON | AMETA_SHIFT_LEFT_ON,
                    },
                    ControlMessage::InjectKeycode {
                        action: AndroidKeyAction::Up,
                        keycode: AKEYCODE_SPACE,
                        repeat: 0,
                        metastate: AMETA_SHIFT_ON | AMETA_SHIFT_LEFT_ON,
                    },
                ]);
            }
            return TranslatedInput::None;
        }

        // 3. Manual Enter <-> Shift+Enter mode toggled via Scroll Lock.
        if self.enter_shift_mode
            && code == Some(KeyCode::Enter)
            && !self.modifiers.control_key()
            && !self.modifiers.alt_key()
        {
            let meta = android_metastate(self.modifiers) | AMETA_SHIFT_ON | AMETA_SHIFT_LEFT_ON;
            return TranslatedInput::Messages(vec![ControlMessage::InjectKeycode {
                action,
                keycode: AKEYCODE_ENTER,
                repeat: u32::from(repeat),
                metastate: meta,
            }]);
        }

        let shortcut_mod =
            self.modifiers.control_key() || self.modifiers.alt_key() || self.modifiers.super_key();

        // 4. Non-ASCII Unicode characters (Arabic, Arabic-Indic digits, Korean, diacritics)
        // when no Ctrl/Alt/Super shortcut modifier is held -> direct UTF-8 `InjectText`.
        if !shortcut_mod {
            if let Key::Character(ref s) = logical {
                let text = s.as_str();
                if !text.is_empty() && !text.is_ascii() {
                    if pressed {
                        return self.translate_ime_commit(text);
                    }
                    return TranslatedInput::None;
                }
            }
        }

        // 5. Physical keycode mapping (guarantees Ctrl+C / Ctrl+V / Alt+Tab work identically
        // when the user's Linux keyboard layout is set to Arabic or Korean!).
        if let Some(kc) = code {
            if let Some(mut android_code) = physical_to_android_keycode(kc) {
                if self.config.right_shift_compat && android_code == AKEYCODE_SHIFT_RIGHT {
                    android_code = AKEYCODE_SHIFT_LEFT;
                }
                return TranslatedInput::Messages(vec![ControlMessage::InjectKeycode {
                    action,
                    keycode: android_code,
                    repeat: u32::from(repeat),
                    metastate: android_metastate(self.modifiers),
                }]);
            }
        }

        // 6. Named key fallback (e.g. virtual keyboards / Wayland layouts without physical scancode).
        if let Key::Named(named) = logical {
            if let Some(android_code) = named_to_android_keycode(*named) {
                return TranslatedInput::Messages(vec![ControlMessage::InjectKeycode {
                    action,
                    keycode: android_code,
                    repeat: u32::from(repeat),
                    metastate: android_metastate(self.modifiers),
                }]);
            }
        }

        TranslatedInput::None
    }

    fn detect_shortcut(&self, code: Option<KeyCode>) -> Option<HostShortcut> {
        let alt = self.modifiers.alt_key() && !self.modifiers.control_key();
        match code? {
            KeyCode::F11 => Some(HostShortcut::ToggleFullscreen),
            KeyCode::F8 if !alt => Some(HostShortcut::CaptureScreenshot),
            KeyCode::KeyF if alt => Some(HostShortcut::ToggleFullscreen),
            KeyCode::KeyG if alt => Some(HostShortcut::FitWindowOneToOne),
            KeyCode::KeyI if alt => Some(HostShortcut::ToggleHud),
            KeyCode::KeyM if alt => Some(HostShortcut::TogglePointerCapture),
            KeyCode::KeyO if alt && self.modifiers.shift_key() => Some(HostShortcut::ScreenOn),
            KeyCode::KeyO if alt => Some(HostShortcut::ScreenOff),
            _ => None,
        }
    }
}

/// Split arbitrary UTF-8 strings (including multi-byte Arabic/Korean text) cleanly on
/// character boundaries into scrcpy `InjectText` frames (`<= 300` UTF-8 bytes each).
pub fn chunk_inject_text(text: &str) -> Vec<ControlMessage> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut end = (start + MAX_INJECT_TEXT_BYTES).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            break;
        }
        out.push(ControlMessage::InjectText {
            text: text[start..end].to_string(),
        });
        start = end;
    }
    out
}

pub fn android_metastate(mods: ModifiersState) -> u32 {
    let mut m = AMETA_NONE;
    if mods.shift_key() {
        m |= AMETA_SHIFT_ON | AMETA_SHIFT_LEFT_ON;
    }
    if mods.control_key() {
        m |= AMETA_CTRL_ON | AMETA_CTRL_LEFT_ON;
    }
    if mods.alt_key() {
        m |= AMETA_ALT_ON | AMETA_ALT_LEFT_ON;
    }
    if mods.super_key() {
        m |= AMETA_META_ON | AMETA_META_LEFT_ON;
    }
    m
}

pub fn physical_to_android_keycode(code: KeyCode) -> Option<u32> {
    use KeyCode::*;
    let k = match code {
        Digit0 => AKEYCODE_0,
        Digit1 => AKEYCODE_0 + 1,
        Digit2 => AKEYCODE_0 + 2,
        Digit3 => AKEYCODE_0 + 3,
        Digit4 => AKEYCODE_0 + 4,
        Digit5 => AKEYCODE_0 + 5,
        Digit6 => AKEYCODE_0 + 6,
        Digit7 => AKEYCODE_0 + 7,
        Digit8 => AKEYCODE_0 + 8,
        Digit9 => AKEYCODE_0 + 9,
        KeyA => AKEYCODE_A,
        KeyB => AKEYCODE_A + 1,
        KeyC => AKEYCODE_A + 2,
        KeyD => AKEYCODE_A + 3,
        KeyE => AKEYCODE_A + 4,
        KeyF => AKEYCODE_A + 5,
        KeyG => AKEYCODE_A + 6,
        KeyH => AKEYCODE_A + 7,
        KeyI => AKEYCODE_A + 8,
        KeyJ => AKEYCODE_A + 9,
        KeyK => AKEYCODE_A + 10,
        KeyL => AKEYCODE_A + 11,
        KeyM => AKEYCODE_A + 12,
        KeyN => AKEYCODE_A + 13,
        KeyO => AKEYCODE_A + 14,
        KeyP => AKEYCODE_A + 15,
        KeyQ => AKEYCODE_A + 16,
        KeyR => AKEYCODE_A + 17,
        KeyS => AKEYCODE_A + 18,
        KeyT => AKEYCODE_A + 19,
        KeyU => AKEYCODE_A + 20,
        KeyV => AKEYCODE_A + 21,
        KeyW => AKEYCODE_A + 22,
        KeyX => AKEYCODE_A + 23,
        KeyY => AKEYCODE_A + 24,
        KeyZ => AKEYCODE_A + 25,
        Comma => AKEYCODE_COMMA,
        Period => AKEYCODE_PERIOD,
        AltLeft => AKEYCODE_ALT_LEFT,
        AltRight => AKEYCODE_ALT_RIGHT,
        ShiftLeft => AKEYCODE_SHIFT_LEFT,
        ShiftRight => AKEYCODE_SHIFT_RIGHT,
        Tab => AKEYCODE_TAB,
        Space => AKEYCODE_SPACE,
        Enter | NumpadEnter => AKEYCODE_ENTER,
        Backspace => AKEYCODE_DEL,
        Backquote => AKEYCODE_GRAVE,
        Minus => AKEYCODE_MINUS,
        Equal => AKEYCODE_EQUALS,
        BracketLeft => AKEYCODE_LEFT_BRACKET,
        BracketRight => AKEYCODE_RIGHT_BRACKET,
        Backslash => AKEYCODE_BACKSLASH,
        Semicolon => AKEYCODE_SEMICOLON,
        Quote => AKEYCODE_APOSTROPHE,
        Slash => AKEYCODE_SLASH,
        Escape => AKEYCODE_ESCAPE,
        Delete => AKEYCODE_FORWARD_DEL,
        ControlLeft => AKEYCODE_CTRL_LEFT,
        ControlRight => AKEYCODE_CTRL_RIGHT,
        CapsLock => AKEYCODE_CAPS_LOCK,
        SuperLeft => AKEYCODE_META_LEFT,
        SuperRight => AKEYCODE_META_RIGHT,
        Home => AKEYCODE_MOVE_HOME,
        End => AKEYCODE_MOVE_END,
        Insert => AKEYCODE_INSERT,
        PageUp => AKEYCODE_PAGE_UP,
        PageDown => AKEYCODE_PAGE_DOWN,
        ArrowUp => AKEYCODE_DPAD_UP,
        ArrowDown => AKEYCODE_DPAD_DOWN,
        ArrowLeft => AKEYCODE_DPAD_LEFT,
        ArrowRight => AKEYCODE_DPAD_RIGHT,
        F1 => AKEYCODE_F1,
        F2 => AKEYCODE_F1 + 1,
        F3 => AKEYCODE_F1 + 2,
        F4 => AKEYCODE_F1 + 3,
        F5 => AKEYCODE_F1 + 4,
        F6 => AKEYCODE_F1 + 5,
        F7 => AKEYCODE_F1 + 6,
        F8 => AKEYCODE_F1 + 7,
        F9 => AKEYCODE_F1 + 8,
        F10 => AKEYCODE_F1 + 9,
        F11 => AKEYCODE_F1 + 10,
        F12 => AKEYCODE_F1 + 11,
        BrowserBack => AKEYCODE_BACK,
        BrowserHome => AKEYCODE_HOME,
        _ => return None,
    };
    Some(k)
}

fn named_to_android_keycode(named: NamedKey) -> Option<u32> {
    let k = match named {
        NamedKey::Enter => AKEYCODE_ENTER,
        NamedKey::Tab => AKEYCODE_TAB,
        NamedKey::Space => AKEYCODE_SPACE,
        NamedKey::Backspace => AKEYCODE_DEL,
        NamedKey::Escape => AKEYCODE_ESCAPE,
        NamedKey::Delete => AKEYCODE_FORWARD_DEL,
        NamedKey::ArrowUp => AKEYCODE_DPAD_UP,
        NamedKey::ArrowDown => AKEYCODE_DPAD_DOWN,
        NamedKey::ArrowLeft => AKEYCODE_DPAD_LEFT,
        NamedKey::ArrowRight => AKEYCODE_DPAD_RIGHT,
        NamedKey::Home => AKEYCODE_MOVE_HOME,
        NamedKey::End => AKEYCODE_MOVE_END,
        NamedKey::PageUp => AKEYCODE_PAGE_UP,
        NamedKey::PageDown => AKEYCODE_PAGE_DOWN,
        _ => return None,
    };
    Some(k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arabic_typing_uses_utf8_inject_text() {
        let mut tr = InputTranslator::new(KeyTranslatorConfig::default());
        let res = tr.translate_key(
            PhysicalKey::Code(KeyCode::KeyH),
            &Key::Character("ا".into()),
            ElementState::Pressed,
            false,
        );
        assert_eq!(
            res,
            TranslatedInput::Messages(vec![ControlMessage::InjectText {
                text: "ا".to_string()
            }])
        );
    }

    #[test]
    fn arabic_layout_ctrl_c_maps_via_physical_scancode() {
        let mut tr = InputTranslator::new(KeyTranslatorConfig::default());
        tr.set_modifiers(ModifiersState::CONTROL);
        let res = tr.translate_key(
            PhysicalKey::Code(KeyCode::KeyC),
            &Key::Character("ؤ".into()),
            ElementState::Pressed,
            false,
        );
        assert_eq!(
            res,
            TranslatedInput::Messages(vec![ControlMessage::InjectKeycode {
                action: AndroidKeyAction::Down,
                keycode: AKEYCODE_A + 2, // AKEYCODE_C
                repeat: 0,
                metastate: AMETA_CTRL_ON | AMETA_CTRL_LEFT_ON,
            }])
        );
    }

    #[test]
    fn scroll_lock_toggles_shift_enter_and_alt_i_toggles_hud() {
        let mut tr = InputTranslator::new(KeyTranslatorConfig::default());
        tr.translate_key(
            PhysicalKey::Code(KeyCode::ScrollLock),
            &Key::Named(NamedKey::ScrollLock),
            ElementState::Pressed,
            false,
        );
        assert!(tr.enter_shift_mode());
        let res = tr.translate_key(
            PhysicalKey::Code(KeyCode::Enter),
            &Key::Named(NamedKey::Enter),
            ElementState::Pressed,
            false,
        );
        assert!(matches!(
            res,
            TranslatedInput::Messages(ref v)
                if matches!(v[0], ControlMessage::InjectKeycode { metastate, .. } if (metastate & AMETA_SHIFT_ON) != 0)
        ));

        tr.set_modifiers(ModifiersState::ALT);
        let hud = tr.translate_key(
            PhysicalKey::Code(KeyCode::KeyI),
            &Key::Character("i".into()),
            ElementState::Pressed,
            false,
        );
        assert_eq!(hud, TranslatedInput::Shortcut(HostShortcut::ToggleHud));
    }
}
