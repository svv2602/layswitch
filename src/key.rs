//! Platform-independent key codes.
//!
//! Values and names follow Linux evdev (`input-event-codes.h`), so the Linux backend converts
//! with a plain cast; other backends map their native codes to these.

use std::fmt;
use std::str::FromStr;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyCode(u16);

impl KeyCode {
    /// First code outside the evdev range, for keys a backend cannot map.
    const PRIVATE: u16 = 0x1000;

    #[allow(dead_code)]
    pub const fn new(code: u16) -> KeyCode {
        KeyCode(code)
    }

    #[allow(dead_code)]
    pub const fn code(self) -> u16 {
        self.0
    }

    /// A key that has no evdev counterpart here; `native` is the backend's own code.
    #[allow(dead_code)]
    pub const fn unmapped(native: u16) -> KeyCode {
        KeyCode(Self::PRIVATE + native)
    }

    fn name(self) -> Option<&'static str> {
        NAMES.iter().find(|(_, k)| *k == self).map(|(n, _)| *n)
    }
}

macro_rules! keys {
    ($($name:ident = $code:expr),* $(,)?) => {
        #[allow(dead_code)]
        impl KeyCode {
            $(pub const $name: KeyCode = KeyCode($code);)*
        }
        const NAMES: &[(&str, KeyCode)] = &[$((stringify!($name), KeyCode::$name)),*];
    };
}

keys! {
    KEY_ESC = 1,
    KEY_1 = 2, KEY_2 = 3, KEY_3 = 4, KEY_4 = 5, KEY_5 = 6,
    KEY_6 = 7, KEY_7 = 8, KEY_8 = 9, KEY_9 = 10, KEY_0 = 11,
    KEY_MINUS = 12, KEY_EQUAL = 13, KEY_BACKSPACE = 14, KEY_TAB = 15,
    KEY_Q = 16, KEY_W = 17, KEY_E = 18, KEY_R = 19, KEY_T = 20,
    KEY_Y = 21, KEY_U = 22, KEY_I = 23, KEY_O = 24, KEY_P = 25,
    KEY_LEFTBRACE = 26, KEY_RIGHTBRACE = 27, KEY_ENTER = 28, KEY_LEFTCTRL = 29,
    KEY_A = 30, KEY_S = 31, KEY_D = 32, KEY_F = 33, KEY_G = 34,
    KEY_H = 35, KEY_J = 36, KEY_K = 37, KEY_L = 38,
    KEY_SEMICOLON = 39, KEY_APOSTROPHE = 40, KEY_GRAVE = 41, KEY_LEFTSHIFT = 42, KEY_BACKSLASH = 43,
    KEY_Z = 44, KEY_X = 45, KEY_C = 46, KEY_V = 47, KEY_B = 48, KEY_N = 49, KEY_M = 50,
    KEY_COMMA = 51, KEY_DOT = 52, KEY_SLASH = 53, KEY_RIGHTSHIFT = 54,
    KEY_LEFTALT = 56, KEY_SPACE = 57, KEY_CAPSLOCK = 58,
    KEY_F1 = 59, KEY_F2 = 60, KEY_F3 = 61, KEY_F4 = 62, KEY_F5 = 63,
    KEY_F6 = 64, KEY_F7 = 65, KEY_F8 = 66, KEY_F9 = 67, KEY_F10 = 68,
    KEY_102ND = 86, KEY_F11 = 87, KEY_F12 = 88,
    KEY_RIGHTCTRL = 97, KEY_RIGHTALT = 100,
    KEY_HOME = 102, KEY_UP = 103, KEY_PAGEUP = 104, KEY_LEFT = 105, KEY_RIGHT = 106,
    KEY_END = 107, KEY_DOWN = 108, KEY_PAGEDOWN = 109, KEY_DELETE = 111,
    KEY_PAUSE = 119, KEY_LEFTMETA = 125, KEY_RIGHTMETA = 126,
    KEY_F13 = 183, KEY_F14 = 184, KEY_F15 = 185, KEY_F16 = 186,
    KEY_F17 = 187, KEY_F18 = 188, KEY_F19 = 189, KEY_F20 = 190,
}

impl fmt::Debug for KeyCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name() {
            Some(name) => f.write_str(name),
            None => write!(f, "KEY_{:#x}", self.0),
        }
    }
}

/// Parses the evdev names of the keys listed above (`KEY_F13`, `KEY_RIGHTALT`...).
impl FromStr for KeyCode {
    type Err = ();

    fn from_str(s: &str) -> Result<KeyCode, ()> {
        NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(s)).map(|(_, k)| *k).ok_or(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_roundtrip() {
        assert_eq!("KEY_PAUSE".parse(), Ok(KeyCode::KEY_PAUSE));
        assert_eq!("key_rightalt".parse(), Ok(KeyCode::KEY_RIGHTALT));
        assert_eq!("KEY_NOPE".parse::<KeyCode>(), Err(()));
        assert_eq!(format!("{:?}", KeyCode::KEY_F13), "KEY_F13");
        assert_eq!(format!("{:?}", KeyCode::unmapped(3)), "KEY_0x1003");
    }
}
