//! Stable Win32 key codes. Only the tray owner registers shortcuts.
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hotkey {
    pub modifiers: u32,
    pub key: u32,
}
impl Hotkey {
    fn cap(self) -> Option<String> {
        let k = self.key;
        Some(match k {
            0x30..=0x39 | 0x41..=0x5a => char::from_u32(k)?.to_string(),
            0x70..=0x87 if k != 0x7b => format!("F{}", k - 0x70 + 1),
            0x60..=0x69 => format!("Num {}", k - 0x60),
            0x20 => "Space".into(),
            0x21 => "Page Up".into(),
            0x22 => "Page Down".into(),
            0x23 => "End".into(),
            0x24 => "Home".into(),
            0x25 => "←".into(),
            0x26 => "↑".into(),
            0x27 => "→".into(),
            0x28 => "↓".into(),
            0x2d => "Insert".into(),
            0x6a => "Num *".into(),
            0x6b => "Num +".into(),
            0x6d => "Num -".into(),
            0x6e => "Num .".into(),
            0x6f => "Num /".into(),
            0xba => ";".into(),
            0xbb => "=".into(),
            0xbc => ",".into(),
            0xbd => "-".into(),
            0xbe => ".".into(),
            0xbf => "/".into(),
            0xc0 => "\u{60}".into(),
            0xdb => "[".into(),
            0xdc => "\\".into(),
            0xdd => "]".into(),
            0xde => "'".into(),
            _ => return None,
        })
    }
    pub fn valid(self) -> bool {
        self.modifiers & !7 == 0
            && self.cap().is_some()
            && (self.modifiers & 3 != 0 || (0x70..=0x87).contains(&self.key))
            && !(self.key == 0x73 && self.modifiers & 1 != 0)
    }
    pub fn label(self) -> String {
        let mut label = String::new();
        for (mask, key) in [(2, "Ctrl"), (1, "Alt"), (4, "Shift")] {
            if self.modifiers & mask != 0 {
                label.push_str(key);
                label.push_str(" + ");
            }
        }
        label.push_str(&self.cap().unwrap_or_default());
        label
    }
}
#[test]
fn keys_and_reservations() {
    assert_eq!(
        Hotkey {
            modifiers: 3,
            key: 70
        }
        .label(),
        "Ctrl + Alt + F"
    );
    for (modifiers, key) in [
        (0, 65),
        (4, 65),
        (8, 88),
        (1, 0x73),
        (3, 0x7b),
        (7, 0x11),
        (0, 0),
    ] {
        assert!(!Hotkey { modifiers, key }.valid());
    }
    assert!(Hotkey {
        modifiers: 0,
        key: 0x78
    }
    .valid());
    assert!(Hotkey {
        modifiers: 6,
        key: 0x50
    }
    .valid());
}
