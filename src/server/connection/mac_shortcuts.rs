use base::message_proto::{key_event, ControlKey, KeyEvent, KeyboardMode, MouseEvent};

use rdev::Key;
use std::collections::HashSet;

const SHORTCUTS: &str = "CXVAZFSNOPTW";

#[derive(Default)]
pub(super) struct Keyboard {
    pending: Option<KeyEvent>,
    used: bool,
    modifiers: HashSet<Key>,
    mapped: HashSet<Key>,
}

fn physical_key(event: &KeyEvent) -> Option<Key> {
    let mode = event.mode.enum_value_or_default();
    match &event.union {
        Some(key_event::Union::ControlKey(key)) => Some(match key.enum_value_or_default() {
            ControlKey::Meta => Key::MetaLeft,
            ControlKey::RWin => Key::MetaRight,
            ControlKey::Control => Key::ControlLeft,
            ControlKey::RControl => Key::ControlRight,
            ControlKey::Shift => Key::ShiftLeft,
            ControlKey::RShift => Key::ShiftRight,
            ControlKey::Alt => Key::Alt,
            ControlKey::RAlt => Key::AltGr,
            _ => return None,
        }),
        Some(key_event::Union::Chr(code)) if mode == KeyboardMode::Map => {
            Some(rdev::win_key_from_scancode(*code))
        }
        Some(key_event::Union::Chr(code)) if mode == KeyboardMode::Translate => {
            Some(rdev::get_win_key(code >> 16, code & 0xffff))
        }
        Some(key_event::Union::Chr(code)) => letter(char::from_u32(*code)?),
        Some(key_event::Union::Seq(text)) if mode == KeyboardMode::Translate && text.len() == 1 => {
            letter(text.chars().next()?)
        }
        _ => None,
    }
}

fn letter(c: char) -> Option<Key> {
    c.is_ascii_alphabetic()
        .then(|| rdev::win_key_from_keycode(c.to_ascii_uppercase() as u32))
}

fn enabled(option: &str) -> &str {
    if option.is_empty() {
        SHORTCUTS
    } else {
        option.strip_prefix('+').unwrap_or_default()
    }
}

impl Keyboard {
    pub(super) fn mouse(&mut self, mouse: &MouseEvent, send: impl Fn(&KeyEvent)) {
        if mouse.mask & crate::input::MOUSE_TYPE_MASK != crate::input::MOUSE_TYPE_DOWN {
            return;
        }
        if let Some(win) = self.pending.take() {
            if mouse.modifiers.iter().any(|m| {
                matches!(
                    m.enum_value_or_default(),
                    ControlKey::Meta | ControlKey::RWin
                )
            }) {
                send(&win);
            }
        }
    }

    pub(super) fn forward(
        &mut self,
        event: &KeyEvent,
        option: impl Fn() -> String,
        mut send: impl FnMut(&KeyEvent),
    ) {
        let key = physical_key(event);
        if matches!(key, Some(Key::MetaLeft | Key::MetaRight)) {
            if self
                .pending
                .as_ref()
                .is_some_and(|win| physical_key(win) == key)
            {
                if !event.down {
                    if let Some(win) = self.pending.take() {
                        if !self.used {
                            send(&win);
                            send(event);
                        }
                    }
                }
                return;
            }
            // Do not inject Win until the chord is known. Releasing an unused Win opens Start.
            if event.down
                && self.pending.is_none()
                && self.modifiers.is_empty()
                && !enabled(&option()).is_empty()
            {
                self.pending = Some(event.clone());
                self.used = false;
                return;
            }
        }
        if let Some(k) = key {
            if self.mapped.remove(&k) && !event.down {
                return;
            }
            if crate::keyboard::is_modifier(&k) {
                if event.down {
                    self.modifiers.insert(k);
                } else {
                    self.modifiers.remove(&k);
                }
            }
        }
        if !event.down || self.pending.is_none() {
            send(event);
            return;
        }
        if let Some(k) = key {
            let ch = rdev::win_code_from_key(k).and_then(char::from_u32);
            if ch.is_some_and(|c| SHORTCUTS.contains(c) && enabled(&option()).contains(c)) {
                if let Some(scan) = rdev::win_scancode_from_key(k) {
                    // Keep the entire Ctrl stroke in this input turn, even if the peer drops.
                    let mut stroke = KeyEvent::new();
                    stroke.mode = KeyboardMode::Map.into();
                    for (code, down) in [(0x1d, true), (scan, true), (scan, false), (0x1d, false)] {
                        stroke.set_chr(code);
                        stroke.down = down;
                        send(&stroke);
                    }
                    self.used = true;
                    self.mapped.insert(k);
                    return;
                }
            }
        }
        if let Some(win) = self.pending.take() {
            send(&win);
        }
        send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sequence(option: &str, inputs: &[(u32, bool)]) -> Vec<(u32, bool)> {
        let mut keyboard = Keyboard::default();
        let mut sent = Vec::new();
        for &(code, down) in inputs {
            let mut event = KeyEvent::new();
            event.mode = KeyboardMode::Map.into();
            event.set_chr(code);
            event.down = down;
            keyboard.forward(
                &event,
                || option.to_owned(),
                |k| sent.push((k.chr(), k.down)),
            );
        }
        sent
    }

    #[test]
    fn held_command_copies_then_pastes_without_start_or_stuck_control() {
        let input = [
            (0xe05b, true),
            (46, true),
            (46, false),
            (47, true),
            (47, false),
            (0xe05b, false),
        ];
        assert_eq!(
            sequence("", &input),
            [
                (29, true),
                (46, true),
                (46, false),
                (29, false),
                (29, true),
                (47, true),
                (47, false),
                (29, false)
            ]
        );
    }

    #[test]
    fn unchecked_or_disabled_shortcuts_keep_windows_behavior() {
        let input = [(0xe05c, true), (46, true), (46, false), (0xe05c, false)];
        for option in ["+V", "-CV", "+"] {
            assert_eq!(sequence(option, &input), input);
        }
        let ctrl = [(29, true), (46, true), (46, false), (29, false)];
        assert_eq!(sequence("", &ctrl), ctrl);
        assert_eq!(sequence("+C", &input), ctrl);
        assert_eq!(
            sequence("", &[(0xe05b, true), (0xe05b, false)]),
            [(0xe05b, true), (0xe05b, false)]
        );
    }
}
