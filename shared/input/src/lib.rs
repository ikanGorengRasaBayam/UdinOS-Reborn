// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]

use core::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};

pub const SCANCODE_QUEUE_CAPACITY: usize = 128;
const SCANCODE_QUEUE_MASK: usize = SCANCODE_QUEUE_CAPACITY - 1;

const _: () = assert!(SCANCODE_QUEUE_CAPACITY.is_power_of_two());

/// Bounded single-producer/single-consumer queue; one slot distinguishes full from empty.
pub struct ScancodeQueue {
    bytes: [AtomicU8; SCANCODE_QUEUE_CAPACITY],
    head: AtomicUsize,
    tail: AtomicUsize,
    dropped: AtomicU64,
}

impl ScancodeQueue {
    pub const fn new() -> Self {
        Self {
            bytes: [const { AtomicU8::new(0) }; SCANCODE_QUEUE_CAPACITY],
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
        }
    }

    pub fn push(&self, scancode: u8) -> bool {
        let head = self.head.load(Ordering::Relaxed);
        let next = head.wrapping_add(1) & SCANCODE_QUEUE_MASK;
        if next == self.tail.load(Ordering::Acquire) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        self.bytes[head].store(scancode, Ordering::Relaxed);
        self.head.store(next, Ordering::Release);
        true
    }

    pub fn pop(&self) -> Option<u8> {
        let tail = self.tail.load(Ordering::Relaxed);
        if tail == self.head.load(Ordering::Acquire) {
            return None;
        }
        let scancode = self.bytes[tail].load(Ordering::Relaxed);
        self.tail.store(
            tail.wrapping_add(1) & SCANCODE_QUEUE_MASK,
            Ordering::Release,
        );
        Some(scancode)
    }

    pub fn take_dropped(&self) -> u64 {
        self.dropped.swap(0, Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum KeyCode {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Escape,
    Backspace,
    Tab,
    Enter,
    Space,
    Minus,
    Equal,
    LeftBracket,
    RightBracket,
    Backslash,
    Semicolon,
    Apostrophe,
    Grave,
    Comma,
    Period,
    Slash,
    LeftShift,
    RightShift,
    LeftControl,
    RightControl,
    LeftAlt,
    RightAlt,
    CapsLock,
    NumLock,
    ScrollLock,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    KeypadEnter,
    KeypadSlash,
    KeypadAsterisk,
    KeypadMinus,
    KeypadPlus,
    Keypad0,
    Keypad1,
    Keypad2,
    Keypad3,
    Keypad4,
    Keypad5,
    Keypad6,
    Keypad7,
    Keypad8,
    Keypad9,
    KeypadDecimal,
}

const _: () = assert!((KeyCode::KeypadDecimal as usize) < 128);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: KeyCode,
    pub pressed: bool,
    pub repeat: bool,
    pub modifiers: Modifiers,
    pub text: Option<u8>,
}

/// Decodes 8042-translated PS/2 Set 1 scancodes into key and text events.
pub struct KeyboardDecoder {
    down: [u64; 2],
    caps_lock: bool,
    num_lock: bool,
    extended: bool,
    pause_bytes_remaining: u8,
}

impl KeyboardDecoder {
    pub const fn new() -> Self {
        Self {
            down: [0; 2],
            caps_lock: false,
            num_lock: false,
            extended: false,
            pause_bytes_remaining: 0,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn feed(&mut self, scancode: u8) -> Option<KeyEvent> {
        if self.pause_bytes_remaining != 0 {
            self.pause_bytes_remaining -= 1;
            return None;
        }
        match scancode {
            0xe0 => {
                self.extended = true;
                return None;
            }
            0xe1 => {
                self.extended = false;
                self.pause_bytes_remaining = 5;
                return None;
            }
            _ => {}
        }

        let extended = core::mem::replace(&mut self.extended, false);
        let pressed = scancode & 0x80 == 0;
        let code = scancode & 0x7f;
        let key = map_scancode(code, extended)?;
        let was_down = self.is_down(key);
        self.set_down(key, pressed);
        if pressed && !was_down {
            match key {
                KeyCode::CapsLock => self.caps_lock = !self.caps_lock,
                KeyCode::NumLock => self.num_lock = !self.num_lock,
                _ => {}
            }
        }
        let modifiers = self.modifiers();
        let text = if pressed {
            key.to_ascii(modifiers)
        } else {
            None
        };
        Some(KeyEvent {
            key,
            pressed,
            repeat: pressed && was_down,
            modifiers,
            text,
        })
    }

    fn is_down(&self, key: KeyCode) -> bool {
        let index = key as usize;
        self.down[index / 64] & (1 << (index % 64)) != 0
    }

    fn set_down(&mut self, key: KeyCode, pressed: bool) {
        let index = key as usize;
        let mask = 1 << (index % 64);
        if pressed {
            self.down[index / 64] |= mask;
        } else {
            self.down[index / 64] &= !mask;
        }
    }

    fn modifiers(&self) -> Modifiers {
        Modifiers {
            shift: self.is_down(KeyCode::LeftShift) || self.is_down(KeyCode::RightShift),
            control: self.is_down(KeyCode::LeftControl) || self.is_down(KeyCode::RightControl),
            alt: self.is_down(KeyCode::LeftAlt) || self.is_down(KeyCode::RightAlt),
            caps_lock: self.caps_lock,
            num_lock: self.num_lock,
        }
    }
}

impl KeyCode {
    fn to_ascii(self, modifiers: Modifiers) -> Option<u8> {
        if modifiers.control || modifiers.alt {
            return None;
        }
        let shifted = modifiers.shift;
        let letter = match self {
            Self::A => Some(b'a'),
            Self::B => Some(b'b'),
            Self::C => Some(b'c'),
            Self::D => Some(b'd'),
            Self::E => Some(b'e'),
            Self::F => Some(b'f'),
            Self::G => Some(b'g'),
            Self::H => Some(b'h'),
            Self::I => Some(b'i'),
            Self::J => Some(b'j'),
            Self::K => Some(b'k'),
            Self::L => Some(b'l'),
            Self::M => Some(b'm'),
            Self::N => Some(b'n'),
            Self::O => Some(b'o'),
            Self::P => Some(b'p'),
            Self::Q => Some(b'q'),
            Self::R => Some(b'r'),
            Self::S => Some(b's'),
            Self::T => Some(b't'),
            Self::U => Some(b'u'),
            Self::V => Some(b'v'),
            Self::W => Some(b'w'),
            Self::X => Some(b'x'),
            Self::Y => Some(b'y'),
            Self::Z => Some(b'z'),
            _ => None,
        };
        if let Some(letter) = letter {
            return Some(if modifiers.shift ^ modifiers.caps_lock {
                letter.to_ascii_uppercase()
            } else {
                letter
            });
        }
        Some(match self {
            Self::Digit0 => {
                if shifted {
                    b')'
                } else {
                    b'0'
                }
            }
            Self::Digit1 => {
                if shifted {
                    b'!'
                } else {
                    b'1'
                }
            }
            Self::Digit2 => {
                if shifted {
                    b'@'
                } else {
                    b'2'
                }
            }
            Self::Digit3 => {
                if shifted {
                    b'#'
                } else {
                    b'3'
                }
            }
            Self::Digit4 => {
                if shifted {
                    b'$'
                } else {
                    b'4'
                }
            }
            Self::Digit5 => {
                if shifted {
                    b'%'
                } else {
                    b'5'
                }
            }
            Self::Digit6 => {
                if shifted {
                    b'^'
                } else {
                    b'6'
                }
            }
            Self::Digit7 => {
                if shifted {
                    b'&'
                } else {
                    b'7'
                }
            }
            Self::Digit8 => {
                if shifted {
                    b'*'
                } else {
                    b'8'
                }
            }
            Self::Digit9 => {
                if shifted {
                    b'('
                } else {
                    b'9'
                }
            }
            Self::Enter => b'\n',
            Self::Backspace => 0x08,
            Self::Tab => b'\t',
            Self::Space => b' ',
            Self::Minus => {
                if shifted {
                    b'_'
                } else {
                    b'-'
                }
            }
            Self::Equal => {
                if shifted {
                    b'+'
                } else {
                    b'='
                }
            }
            Self::LeftBracket => {
                if shifted {
                    b'{'
                } else {
                    b'['
                }
            }
            Self::RightBracket => {
                if shifted {
                    b'}'
                } else {
                    b']'
                }
            }
            Self::Backslash => {
                if shifted {
                    b'|'
                } else {
                    b'\\'
                }
            }
            Self::Semicolon => {
                if shifted {
                    b':'
                } else {
                    b';'
                }
            }
            Self::Apostrophe => {
                if shifted {
                    b'"'
                } else {
                    b'\''
                }
            }
            Self::Grave => {
                if shifted {
                    b'~'
                } else {
                    b'`'
                }
            }
            Self::Comma => {
                if shifted {
                    b'<'
                } else {
                    b','
                }
            }
            Self::Period => {
                if shifted {
                    b'>'
                } else {
                    b'.'
                }
            }
            Self::Slash => {
                if shifted {
                    b'?'
                } else {
                    b'/'
                }
            }
            Self::KeypadEnter => b'\n',
            Self::KeypadSlash => b'/',
            Self::KeypadAsterisk => b'*',
            Self::KeypadMinus => b'-',
            Self::KeypadPlus => b'+',
            Self::Keypad0 if modifiers.num_lock => b'0',
            Self::Keypad1 if modifiers.num_lock => b'1',
            Self::Keypad2 if modifiers.num_lock => b'2',
            Self::Keypad3 if modifiers.num_lock => b'3',
            Self::Keypad4 if modifiers.num_lock => b'4',
            Self::Keypad5 if modifiers.num_lock => b'5',
            Self::Keypad6 if modifiers.num_lock => b'6',
            Self::Keypad7 if modifiers.num_lock => b'7',
            Self::Keypad8 if modifiers.num_lock => b'8',
            Self::Keypad9 if modifiers.num_lock => b'9',
            Self::KeypadDecimal if modifiers.num_lock => b'.',
            _ => return None,
        })
    }
}

fn map_scancode(code: u8, extended: bool) -> Option<KeyCode> {
    if extended {
        return Some(match code {
            0x1c => KeyCode::KeypadEnter,
            0x1d => KeyCode::RightControl,
            0x35 => KeyCode::KeypadSlash,
            0x38 => KeyCode::RightAlt,
            0x47 => KeyCode::Home,
            0x48 => KeyCode::ArrowUp,
            0x49 => KeyCode::PageUp,
            0x4b => KeyCode::ArrowLeft,
            0x4d => KeyCode::ArrowRight,
            0x4f => KeyCode::End,
            0x50 => KeyCode::ArrowDown,
            0x51 => KeyCode::PageDown,
            0x52 => KeyCode::Insert,
            0x53 => KeyCode::Delete,
            _ => return None,
        });
    }
    Some(match code {
        0x01 => KeyCode::Escape,
        0x02 => KeyCode::Digit1,
        0x03 => KeyCode::Digit2,
        0x04 => KeyCode::Digit3,
        0x05 => KeyCode::Digit4,
        0x06 => KeyCode::Digit5,
        0x07 => KeyCode::Digit6,
        0x08 => KeyCode::Digit7,
        0x09 => KeyCode::Digit8,
        0x0a => KeyCode::Digit9,
        0x0b => KeyCode::Digit0,
        0x0c => KeyCode::Minus,
        0x0d => KeyCode::Equal,
        0x0e => KeyCode::Backspace,
        0x0f => KeyCode::Tab,
        0x10 => KeyCode::Q,
        0x11 => KeyCode::W,
        0x12 => KeyCode::E,
        0x13 => KeyCode::R,
        0x14 => KeyCode::T,
        0x15 => KeyCode::Y,
        0x16 => KeyCode::U,
        0x17 => KeyCode::I,
        0x18 => KeyCode::O,
        0x19 => KeyCode::P,
        0x1a => KeyCode::LeftBracket,
        0x1b => KeyCode::RightBracket,
        0x1c => KeyCode::Enter,
        0x1d => KeyCode::LeftControl,
        0x1e => KeyCode::A,
        0x1f => KeyCode::S,
        0x20 => KeyCode::D,
        0x21 => KeyCode::F,
        0x22 => KeyCode::G,
        0x23 => KeyCode::H,
        0x24 => KeyCode::J,
        0x25 => KeyCode::K,
        0x26 => KeyCode::L,
        0x27 => KeyCode::Semicolon,
        0x28 => KeyCode::Apostrophe,
        0x29 => KeyCode::Grave,
        0x2a => KeyCode::LeftShift,
        0x2b => KeyCode::Backslash,
        0x2c => KeyCode::Z,
        0x2d => KeyCode::X,
        0x2e => KeyCode::C,
        0x2f => KeyCode::V,
        0x30 => KeyCode::B,
        0x31 => KeyCode::N,
        0x32 => KeyCode::M,
        0x33 => KeyCode::Comma,
        0x34 => KeyCode::Period,
        0x35 => KeyCode::Slash,
        0x36 => KeyCode::RightShift,
        0x37 => KeyCode::KeypadAsterisk,
        0x38 => KeyCode::LeftAlt,
        0x39 => KeyCode::Space,
        0x3a => KeyCode::CapsLock,
        0x3b => KeyCode::F1,
        0x3c => KeyCode::F2,
        0x3d => KeyCode::F3,
        0x3e => KeyCode::F4,
        0x3f => KeyCode::F5,
        0x40 => KeyCode::F6,
        0x41 => KeyCode::F7,
        0x42 => KeyCode::F8,
        0x43 => KeyCode::F9,
        0x44 => KeyCode::F10,
        0x45 => KeyCode::NumLock,
        0x46 => KeyCode::ScrollLock,
        0x47 => KeyCode::Keypad7,
        0x48 => KeyCode::Keypad8,
        0x49 => KeyCode::Keypad9,
        0x4a => KeyCode::KeypadMinus,
        0x4b => KeyCode::Keypad4,
        0x4c => KeyCode::Keypad5,
        0x4d => KeyCode::Keypad6,
        0x4e => KeyCode::KeypadPlus,
        0x4f => KeyCode::Keypad1,
        0x50 => KeyCode::Keypad2,
        0x51 => KeyCode::Keypad3,
        0x52 => KeyCode::Keypad0,
        0x53 => KeyCode::KeypadDecimal,
        0x57 => KeyCode::F11,
        0x58 => KeyCode::F12,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_set1_letter_make_break_and_repeat() {
        let mut decoder = KeyboardDecoder::new();
        let make = decoder.feed(0x1e).unwrap();
        assert_eq!(make.key, KeyCode::A);
        assert!(make.pressed);
        assert!(!make.repeat);
        assert_eq!(make.text, Some(b'a'));

        let repeat = decoder.feed(0x1e).unwrap();
        assert!(repeat.repeat);
        assert_eq!(repeat.text, Some(b'a'));

        let release = decoder.feed(0x9e).unwrap();
        assert!(!release.pressed);
        assert_eq!(release.text, None);
        assert_eq!(decoder.feed(0x1e).unwrap().text, Some(b'a'));
    }

    #[test]
    fn applies_shift_caps_lock_and_us_punctuation() {
        let mut decoder = KeyboardDecoder::new();
        decoder.feed(0x3a).unwrap();
        decoder.feed(0xba).unwrap();
        assert_eq!(decoder.feed(0x1e).unwrap().text, Some(b'A'));
        decoder.feed(0x9e).unwrap();

        decoder.feed(0x2a).unwrap();
        assert_eq!(decoder.feed(0x1e).unwrap().text, Some(b'a'));
        decoder.feed(0x9e).unwrap();
        assert_eq!(decoder.feed(0x02).unwrap().text, Some(b'!'));
        decoder.feed(0x82).unwrap();
        decoder.feed(0xaa).unwrap();

        assert_eq!(decoder.feed(0x0c).unwrap().text, Some(b'-'));
        decoder.feed(0x8c).unwrap();
    }

    #[test]
    fn decodes_extended_navigation_and_modifier_keys() {
        let mut decoder = KeyboardDecoder::new();
        assert_eq!(decoder.feed(0xe0), None);
        let control = decoder.feed(0x1d).unwrap();
        assert_eq!(control.key, KeyCode::RightControl);
        assert!(control.modifiers.control);
        assert_eq!(decoder.feed(0x1e).unwrap().text, None);
        decoder.feed(0x9e).unwrap();

        decoder.feed(0xe0);
        let arrow = decoder.feed(0x48).unwrap();
        assert_eq!(arrow.key, KeyCode::ArrowUp);
        assert!(arrow.pressed);
        assert_eq!(arrow.text, None);
        decoder.feed(0xe0);
        assert_eq!(decoder.feed(0xc8).unwrap().key, KeyCode::ArrowUp);
        decoder.feed(0xe0);
        decoder.feed(0x9d).unwrap();
        assert!(!decoder.feed(0x1e).unwrap().modifiers.control);
    }

    #[test]
    fn ignores_pause_sequence_and_caps_repeat_does_not_toggle() {
        let mut decoder = KeyboardDecoder::new();
        for scancode in [0xe1, 0x1d, 0x45, 0xe1, 0x9d, 0xc5] {
            assert_eq!(decoder.feed(scancode), None);
        }
        assert_eq!(decoder.feed(0x3a).unwrap().modifiers.caps_lock, true);
        let repeat = decoder.feed(0x3a).unwrap();
        assert!(repeat.repeat);
        assert!(repeat.modifiers.caps_lock);
        decoder.feed(0xba);
        assert_eq!(decoder.feed(0x1e).unwrap().text, Some(b'A'));
    }

    #[test]
    fn num_lock_enables_keypad_text() {
        let mut decoder = KeyboardDecoder::new();
        assert_eq!(decoder.feed(0x4f).unwrap().text, None);
        decoder.feed(0x45).unwrap();
        decoder.feed(0xc5).unwrap();
        assert_eq!(decoder.feed(0x4f).unwrap().text, Some(b'1'));
    }

    #[test]
    fn scancode_queue_preserves_fifo_and_reports_overflow() {
        let queue = ScancodeQueue::new();
        for scancode in 0..127u8 {
            assert!(queue.push(scancode));
        }
        assert!(!queue.push(0xff));
        assert_eq!(queue.take_dropped(), 1);
        for scancode in 0..64u8 {
            assert_eq!(queue.pop(), Some(scancode));
        }
        for scancode in 128..192u8 {
            assert!(queue.push(scancode));
        }
        for scancode in 64..127u8 {
            assert_eq!(queue.pop(), Some(scancode));
        }
        for scancode in 128..192u8 {
            assert_eq!(queue.pop(), Some(scancode));
        }
        assert_eq!(queue.pop(), None);
        assert_eq!(queue.take_dropped(), 0);
    }
}
