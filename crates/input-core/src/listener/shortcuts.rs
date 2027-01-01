//! Project the current desktop state into displayable commands. Neither
//! backend subscribes to keyboard events or asks for text or input methods.
#[cfg(not(windows))]
use super::{InputEvent, InputEventKind, Output};
use crate::keys::{shortcut, ALT, CTRL, WIN};

// Overlay key, macOS ANSI position, X11 keysym. Restrict unmodified keys to
// navigation and functions. Space, digits, punctuation and editing text are
// intentionally absent from this map.
pub(super) const NAVIGATION: &[(u8, u16, u32)] = &[
    (0x1b, 53, 0xff1b), // Esc
    (0x21, 116, 0xff55),
    (0x22, 121, 0xff56), // Page up/down
    (0x23, 119, 0xff57),
    (0x24, 115, 0xff50), // End/Home
    (0x25, 123, 0xff51),
    (0x26, 126, 0xff52), // Left/Up
    (0x27, 124, 0xff53),
    (0x28, 125, 0xff54), // Right/Down
    (0x70, 122, 0xffbe),
    (0x71, 120, 0xffbf),
    (0x72, 99, 0xffc0),
    (0x73, 118, 0xffc1),
    (0x74, 96, 0xffc2),
    (0x75, 97, 0xffc3),
    (0x76, 98, 0xffc4),
    (0x77, 100, 0xffc5),
    (0x78, 101, 0xffc6),
    (0x79, 109, 0xffc7),
    (0x7a, 103, 0xffc8),
    (0x7b, 111, 0xffc9),
    (0x7c, 105, 0xffca),
    (0x7d, 107, 0xffcb),
    (0x7e, 113, 0xffcc),
    (0x7f, 106, 0xffcd),
    (0x80, 64, 0xffce),
    (0x81, 79, 0xffcf),
    (0x82, 80, 0xffd0),
    (0x83, 90, 0xffd1),
];

// Common editing and window commands. Never inspect these positions during
// plain typing, Shift, Option or AltGr input.
pub(super) const COMMANDS: &[(u8, u16, u32)] = &[
    (b'A', 0, 0x61),
    (b'C', 8, 0x63),
    (b'V', 9, 0x76),
    (b'X', 7, 0x78),
    (b'Z', 6, 0x7a),
    (b'Y', 16, 0x79),
    (b'S', 1, 0x73),
    (b'F', 3, 0x66),
    (b'P', 35, 0x70),
    (b'O', 31, 0x6f),
    (b'N', 45, 0x6e),
    (b'W', 13, 0x77),
    (b'T', 17, 0x74),
    (b'R', 15, 0x72),
    (0x09, 48, 0xff09),
];

#[derive(Default)]
pub(super) struct Shortcuts {
    held: Option<u64>,
    modifiers: u32,
}

impl Shortcuts {
    pub(super) fn sample(
        &mut self,
        modifiers: u32,
        mut down: impl FnMut(usize, u16) -> bool,
        mut show: impl FnMut(u32),
    ) {
        let chord = modifiers & (CTRL | WIN) != 0 && modifiers & ALT == 0;
        let commands = if chord { COMMANDS } else { &[] };
        let mut held = 0;
        for (index, &(vk, mac, _)) in NAVIGATION.iter().chain(commands).enumerate() {
            if down(index, mac) {
                let bit = 1u64 << index;
                held |= bit;
                if self.held.is_some_and(|old| old & bit == 0) {
                    if let Some(key) = shortcut(vk.into(), modifiers) {
                        show(key);
                    }
                }
            }
        }
        if self.held.is_some() && chord && modifiers & !self.modifiers != 0 && held == 0 {
            show(modifiers);
        }
        self.held = Some(held);
        self.modifiers = modifiers;
    }
}

#[cfg(not(windows))]
impl Output {
    pub(super) fn shortcut(&self, code: u32) {
        self.send(InputEvent {
            kind: InputEventKind::KeyDown,
            x: 0.,
            y: 0.,
            key_code: Some(code),
            timestamp_ns: crate::monotonic_timestamp_ns(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::SHIFT;

    #[test]
    fn only_command_chords_enable_command_positions() {
        let mut state = Shortcuts::default();
        let mut shown = Vec::new();
        for modifiers in [0, SHIFT, ALT, CTRL | ALT] {
            state.sample(
                modifiers,
                |index, _| {
                    assert!(index < NAVIGATION.len());
                    false
                },
                |key| shown.push(key),
            );
        }
        assert!(shown.is_empty());
        for _ in 0..2 {
            state.sample(CTRL, |_, mac| mac == 8, |key| shown.push(key));
        }
        assert_eq!(shown, [CTRL | u32::from(b'C')]);
    }
}
