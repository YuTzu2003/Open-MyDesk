//! Keys travel as Windows virtual keys. Elsewhere they are pressed where they
//! are on the keyboard, so that the input methods over there understand them.

/// Virtual key, Linux key code, and macOS key code.
const KEYS: &[(u16, u16, Option<u16>)] = &[
    (0x08, 14, Some(51)),   // Backspace
    (0x09, 15, Some(48)),   // Tab
    (0x0D, 28, Some(36)),   // Enter
    (0x10, 42, Some(56)),   // Shift
    (0x11, 29, Some(59)),   // Ctrl
    (0x12, 56, Some(58)),   // Alt
    (0x13, 119, None),      // Pause
    (0x14, 58, Some(57)),   // Caps Lock
    (0x1B, 1, Some(53)),    // Escape
    (0x20, 57, Some(49)),   // Space
    (0x21, 104, Some(116)), // Page Up
    (0x22, 109, Some(121)), // Page Down
    (0x23, 107, Some(119)), // End
    (0x24, 102, Some(115)), // Home
    (0x25, 105, Some(123)), // Left
    (0x26, 103, Some(126)), // Up
    (0x27, 106, Some(124)), // Right
    (0x28, 108, Some(125)), // Down
    (0x2C, 99, None),       // Print Screen
    (0x2D, 110, Some(114)), // Insert
    (0x2E, 111, Some(117)), // Delete
    (0x30, 11, Some(29)),
    (0x31, 2, Some(18)),
    (0x32, 3, Some(19)),
    (0x33, 4, Some(20)),
    (0x34, 5, Some(21)),
    (0x35, 6, Some(23)),
    (0x36, 7, Some(22)),
    (0x37, 8, Some(26)),
    (0x38, 9, Some(28)),
    (0x39, 10, Some(25)),
    (0x41, 30, Some(0)), // A
    (0x42, 48, Some(11)),
    (0x43, 46, Some(8)),
    (0x44, 32, Some(2)),
    (0x45, 18, Some(14)),
    (0x46, 33, Some(3)),
    (0x47, 34, Some(5)),
    (0x48, 35, Some(4)),
    (0x49, 23, Some(34)),
    (0x4A, 36, Some(38)),
    (0x4B, 37, Some(40)),
    (0x4C, 38, Some(37)),
    (0x4D, 50, Some(46)),
    (0x4E, 49, Some(45)),
    (0x4F, 24, Some(31)),
    (0x50, 25, Some(35)),
    (0x51, 16, Some(12)),
    (0x52, 19, Some(15)),
    (0x53, 31, Some(1)),
    (0x54, 20, Some(17)),
    (0x55, 22, Some(32)),
    (0x56, 47, Some(9)),
    (0x57, 17, Some(13)),
    (0x58, 45, Some(7)),
    (0x59, 21, Some(16)),
    (0x5A, 44, Some(6)),   // Z
    (0x5B, 125, Some(55)), // Windows, Command
    (0x5C, 126, Some(54)),
    (0x5D, 127, Some(110)), // Menu
    (0x60, 82, Some(82)),   // Number pad
    (0x61, 79, Some(83)),
    (0x62, 80, Some(84)),
    (0x63, 81, Some(85)),
    (0x64, 75, Some(86)),
    (0x65, 76, Some(87)),
    (0x66, 77, Some(88)),
    (0x67, 71, Some(89)),
    (0x68, 72, Some(91)),
    (0x69, 73, Some(92)),
    (0x6A, 55, Some(67)),
    (0x6B, 78, Some(69)),
    (0x6D, 74, Some(78)),
    (0x6E, 83, Some(65)),
    (0x6F, 98, Some(75)),
    (0x70, 59, Some(122)), // F1
    (0x71, 60, Some(120)),
    (0x72, 61, Some(99)),
    (0x73, 62, Some(118)),
    (0x74, 63, Some(96)),
    (0x75, 64, Some(97)),
    (0x76, 65, Some(98)),
    (0x77, 66, Some(100)),
    (0x78, 67, Some(101)),
    (0x79, 68, Some(109)),
    (0x7A, 87, Some(103)),
    (0x7B, 88, Some(111)), // F12
    (0x90, 69, Some(71)),  // Num Lock
    (0x91, 70, None),      // Scroll Lock
    (0xA0, 42, Some(56)),  // Left and right Shift, Ctrl, Alt
    (0xA1, 54, Some(60)),
    (0xA2, 29, Some(59)),
    (0xA3, 97, Some(62)),
    (0xA4, 56, Some(58)),
    (0xA5, 100, Some(61)),
    (0xBA, 39, Some(41)), // ;
    (0xBB, 13, Some(24)), // =
    (0xBC, 51, Some(43)), // ,
    (0xBD, 12, Some(27)), // -
    (0xBE, 52, Some(47)), // .
    (0xBF, 53, Some(44)), // /
    (0xC0, 41, Some(50)), // `
    (0xDB, 26, Some(33)), // [
    (0xDC, 43, Some(42)), // \
    (0xDD, 27, Some(30)), // ]
    (0xDE, 40, Some(39)), // '
    (0xE2, 86, Some(10)), // Between Shift and Z
];

fn find(virtual_key: u16) -> Option<&'static (u16, u16, Option<u16>)> {
    KEYS.iter().find(|(key, ..)| *key == virtual_key)
}

/// X11 counts from 8.
pub fn x11(virtual_key: u16) -> Option<u16> {
    find(virtual_key).map(|(_, code, _)| code + 8)
}

pub fn evdev(virtual_key: u16) -> Option<u16> {
    find(virtual_key).map(|(_, code, _)| *code)
}

pub fn macos(virtual_key: u16) -> Option<u16> {
    find(virtual_key)?.2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_keys_are_the_same() {
        let sided = |key: u16| !matches!(key, 0x10..=0x12);
        for (index, (key, linux, mac)) in KEYS.iter().enumerate() {
            for (other, other_linux, other_mac) in &KEYS[index + 1..] {
                assert!(key < other, "{other:#x} is out of order");
                if sided(*key) {
                    assert_ne!(linux, other_linux, "{key:#x} {other:#x}");
                    assert!(mac.is_none() || mac != other_mac, "{key:#x} {other:#x}");
                }
            }
        }
        assert_eq!((x11(0x41), macos(0x41)), (Some(38), Some(0)));
        assert_eq!((x11(0xFF), macos(0xFF)), (None, None));
    }
}
