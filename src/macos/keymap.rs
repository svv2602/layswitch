//! macOS virtual key codes (`kVK_*` from HIToolbox/Events.h) <-> `KeyCode`.

use crate::key::KeyCode;

const MAP: &[(u16, KeyCode)] = &[
    (0, KeyCode::KEY_A),
    (1, KeyCode::KEY_S),
    (2, KeyCode::KEY_D),
    (3, KeyCode::KEY_F),
    (4, KeyCode::KEY_H),
    (5, KeyCode::KEY_G),
    (6, KeyCode::KEY_Z),
    (7, KeyCode::KEY_X),
    (8, KeyCode::KEY_C),
    (9, KeyCode::KEY_V),
    (10, KeyCode::KEY_102ND), // kVK_ISO_Section
    (11, KeyCode::KEY_B),
    (12, KeyCode::KEY_Q),
    (13, KeyCode::KEY_W),
    (14, KeyCode::KEY_E),
    (15, KeyCode::KEY_R),
    (16, KeyCode::KEY_Y),
    (17, KeyCode::KEY_T),
    (18, KeyCode::KEY_1),
    (19, KeyCode::KEY_2),
    (20, KeyCode::KEY_3),
    (21, KeyCode::KEY_4),
    (22, KeyCode::KEY_6),
    (23, KeyCode::KEY_5),
    (24, KeyCode::KEY_EQUAL),
    (25, KeyCode::KEY_9),
    (26, KeyCode::KEY_7),
    (27, KeyCode::KEY_MINUS),
    (28, KeyCode::KEY_8),
    (29, KeyCode::KEY_0),
    (30, KeyCode::KEY_RIGHTBRACE),
    (31, KeyCode::KEY_O),
    (32, KeyCode::KEY_U),
    (33, KeyCode::KEY_LEFTBRACE),
    (34, KeyCode::KEY_I),
    (35, KeyCode::KEY_P),
    (36, KeyCode::KEY_ENTER),
    (37, KeyCode::KEY_L),
    (38, KeyCode::KEY_J),
    (39, KeyCode::KEY_APOSTROPHE),
    (40, KeyCode::KEY_K),
    (41, KeyCode::KEY_SEMICOLON),
    (42, KeyCode::KEY_BACKSLASH),
    (43, KeyCode::KEY_COMMA),
    (44, KeyCode::KEY_SLASH),
    (45, KeyCode::KEY_N),
    (46, KeyCode::KEY_M),
    (47, KeyCode::KEY_DOT),
    (48, KeyCode::KEY_TAB),
    (49, KeyCode::KEY_SPACE),
    (50, KeyCode::KEY_GRAVE),
    (51, KeyCode::KEY_BACKSPACE),
    (53, KeyCode::KEY_ESC),
    (54, KeyCode::KEY_RIGHTMETA),
    (55, KeyCode::KEY_LEFTMETA),
    (56, KeyCode::KEY_LEFTSHIFT),
    (57, KeyCode::KEY_CAPSLOCK),
    (58, KeyCode::KEY_LEFTALT),
    (59, KeyCode::KEY_LEFTCTRL),
    (60, KeyCode::KEY_RIGHTSHIFT),
    (61, KeyCode::KEY_RIGHTALT),
    (62, KeyCode::KEY_RIGHTCTRL),
    (64, KeyCode::KEY_F17),
    (79, KeyCode::KEY_F18),
    (80, KeyCode::KEY_F19),
    (90, KeyCode::KEY_F20),
    (96, KeyCode::KEY_F5),
    (97, KeyCode::KEY_F6),
    (98, KeyCode::KEY_F7),
    (99, KeyCode::KEY_F3),
    (100, KeyCode::KEY_F8),
    (101, KeyCode::KEY_F9),
    (103, KeyCode::KEY_F11),
    (105, KeyCode::KEY_F13),
    (106, KeyCode::KEY_F16),
    (107, KeyCode::KEY_F14),
    (109, KeyCode::KEY_F10),
    (111, KeyCode::KEY_F12),
    (113, KeyCode::KEY_F15),
    (115, KeyCode::KEY_HOME),
    (116, KeyCode::KEY_PAGEUP),
    (117, KeyCode::KEY_DELETE),
    (118, KeyCode::KEY_F4),
    (119, KeyCode::KEY_END),
    (120, KeyCode::KEY_F2),
    (121, KeyCode::KEY_PAGEDOWN),
    (122, KeyCode::KEY_F1),
    (123, KeyCode::KEY_LEFT),
    (124, KeyCode::KEY_RIGHT),
    (125, KeyCode::KEY_DOWN),
    (126, KeyCode::KEY_UP),
];

/// Keys without an entry get a private code, so the engine treats them as "something else".
pub fn from_native(vk: u16) -> KeyCode {
    MAP.iter().find(|(n, _)| *n == vk).map_or(KeyCode::unmapped(vk), |(_, k)| *k)
}

pub fn to_native(key: KeyCode) -> Option<u16> {
    MAP.iter().find(|(_, k)| *k == key).map(|(n, _)| *n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_is_one_to_one() {
        for (i, (vk, key)) in MAP.iter().enumerate() {
            assert!(MAP[..i].iter().all(|(v, k)| v != vk && k != key), "duplicate {vk} / {key:?}");
            assert_eq!(to_native(from_native(*vk)), Some(*vk));
        }
        assert_eq!(to_native(from_native(200)), None);
    }
}
