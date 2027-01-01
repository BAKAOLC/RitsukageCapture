//! Temporary display of navigation keys and shortcut chords. Plain text input
//! does not enter the feedback queue.
use super::{rgba_color, InputEffects, InputEvent, InputEventKind};
use image::{Pixel, Rgba, RgbaImage};
use ritsukage_locale::{english, tr};
use std::cell::RefCell;

pub(super) const CTRL: u32 = 1 << 8;
pub(super) const ALT: u32 = 1 << 9;
pub(super) const SHIFT: u32 = 1 << 10;
pub(super) const WIN: u32 = 1 << 11;

pub(super) fn modifier(vk: u32) -> u32 {
    match vk {
        0x10 | 0xa0 | 0xa1 => SHIFT,
        0x11 | 0xa2 | 0xa3 => CTRL,
        0x12 | 0xa4 | 0xa5 => ALT,
        0x5b | 0x5c => WIN,
        _ => 0,
    }
}

fn named_key(vk: u32) -> Option<&'static str> {
    Some(match vk {
        0x08 => tr!(backspace),
        0x09 => tr!(tab),
        0x0d => tr!(enter),
        0x13 => tr!(pause),
        0x14 => tr!(caps_lock),
        0x1b => tr!(esc),
        0x20 => tr!(space),
        0x21 => tr!(page_up),
        0x22 => tr!(page_down),
        0x23 => tr!(end),
        0x24 => tr!(key_home),
        0x25 => tr!(key_left),
        0x26 => tr!(up),
        0x27 => tr!(key_right),
        0x28 => tr!(down),
        0x2c => tr!(print_screen),
        0x2d => tr!(insert),
        0x2e => tr!(delete),
        0x5d => tr!(menu),
        0x90 => tr!(num_lock),
        0x91 => tr!(scroll_lock),
        _ => return None,
    })
}

pub(super) fn shortcut(vk: u32, modifiers: u32) -> Option<u32> {
    if modifier(vk) != 0 {
        return Some(modifiers);
    }
    let chord = modifiers & (CTRL | ALT | WIN);
    let printable = matches!(vk,0x30..=0x39 | 0x41..=0x5a);
    if named_key(vk).is_some()
        || (0x70..=0x87).contains(&vk)
        || (printable && chord != 0 && chord != (CTRL | ALT))
    {
        Some(modifiers | vk)
    } else {
        None
    }
}

fn label(code: u32) -> String {
    let mut result = String::new();
    let mut add = |name: &str| {
        if !result.is_empty() {
            result.push_str(" + ");
        }
        result.push_str(name);
    };
    let meta = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Win"
    };
    for (flag, name) in [(CTRL, "Ctrl"), (ALT, "Alt"), (SHIFT, "Shift"), (WIN, meta)] {
        if code & flag != 0 {
            add(name);
        }
    }
    let vk = code & 255;
    if let Some(name) = named_key(vk) {
        add(name);
    } else if (0x70..=0x87).contains(&vk) {
        add(&format!("F{}", vk - 0x70 + 1));
    } else if code & (CTRL | ALT | WIN) != 0 && (vk as u8).is_ascii_alphanumeric() {
        add(&(vk as u8 as char).to_string());
    }
    result
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Entry {
    code: u32,
    repeats: u16,
    // Only shortcut symbols already accepted by shortcut() are combined here.
    symbols: [u8; 50],
    length: usize,
}

impl Entry {
    fn new(code: u32) -> Self {
        let mut entry = Self {
            code,
            repeats: 1,
            symbols: [0; 50],
            length: 0,
        };
        if (code & (CTRL | ALT | WIN)) != 0 && (code as u8).is_ascii_alphanumeric() {
            entry.symbols[0] = code as u8;
            entry.length = 1;
        }
        entry
    }

    fn merge(&mut self, code: u32, limit: usize) -> bool {
        // A modifier is already displayed as part of the following chord.
        if code & 255 == 0 && code & self.code == code {
            return true;
        }
        if self.code == code && self.length <= 1 {
            self.repeats = self.repeats.saturating_add(1);
            return true;
        }
        if self.repeats == 1
            && self.length > 0
            && self.length < limit
            && self.code & !255 == code & !255
            && (code as u8).is_ascii_alphanumeric()
        {
            self.symbols[self.length] = code as u8;
            self.length += 1;
            return true;
        }
        false
    }

    fn title(self) -> String {
        let mut result = label(self.code);
        if self.length > 1 {
            result.pop();
            result.extend(
                self.symbols[..self.length]
                    .iter()
                    .rev()
                    .map(|&s| char::from(s)),
            );
        }
        if self.repeats > 1 {
            result.push_str(&format!(" ×{}", self.repeats));
        }
        result
    }
}

struct Badge {
    entry: Entry,
    english: bool,
    image: RgbaImage,
}

fn badge(entry: Entry, effects: InputEffects) -> Option<Badge> {
    let title = entry.title();
    if title.is_empty() {
        return None;
    }
    let glyphs = ritsukage_annotation_core::text_image(
        &title,
        f32::from(effects.keyboard_font_size.clamp(12, 48)),
        rgba_color(effects.keyboard_text_color),
    )
    .ok()?;
    let (width, height) = (glyphs.width() + 16, glyphs.height() + 16);
    let background = Rgba(rgba_color(effects.keyboard_background));
    let mut image = RgbaImage::from_fn(width, height, |x, y| {
        let dx = 4u32.saturating_sub(x.min(width - 1 - x));
        let dy = 4u32.saturating_sub(y.min(height - 1 - y));
        if dx * dx + dy * dy <= 16 {
            background
        } else {
            Rgba([0; 4])
        }
    });
    image::imageops::overlay(&mut image, &glyphs, 8, 8);
    Some(Badge {
        entry,
        english: english(),
        image,
    })
}

#[derive(Default)]
struct Badges {
    effects: InputEffects,
    tiles: std::collections::VecDeque<Badge>,
}

thread_local! {
    static BADGES: RefCell<Badges> = RefCell::new(Badges::default());
}

pub(super) fn draw(
    data: &mut [u8],
    width: u32,
    height: u32,
    now_ns: u64,
    events: &[InputEvent],
    effects: InputEffects,
) {
    let max = usize::from(effects.keyboard_max_history.clamp(1, 10));
    let limit = usize::from(effects.keyboard_max_characters.clamp(1, 50));
    let mut entries = [Entry::new(0); 10];
    let mut used: usize = 0;
    for event in events.iter().rev() {
        if now_ns.saturating_sub(event.timestamp_ns) >= effects.key_lifetime() {
            break;
        }
        if event.kind != InputEventKind::KeyDown {
            continue;
        }
        let Some(code) = event.key_code else { continue };
        let category = if code & 255 == 0 {
            8 // modifier
        } else if code > 255 {
            1 // shortcut
        } else {
            2 // function or named key
        };
        if effects.keyboard_categories & category == 0 {
            continue;
        }
        if used > 0 && entries[used - 1].merge(code, limit) {
            continue;
        }
        if used == max {
            break;
        }
        entries[used] = Entry::new(code);
        used += 1;
    }
    if used == 0 {
        return;
    }
    BADGES.with_borrow_mut(|cache| {
        if cache.effects != effects {
            cache.effects = effects;
            cache.tiles.clear();
        }
        let en = english();
        let mut bottom = height.saturating_sub(4);
        for &entry in &entries[..used] {
            if let Some(i) = cache
                .tiles
                .iter()
                .position(|b| b.english == en && b.entry == entry)
            {
                cache.tiles.swap(0, i);
            } else {
                let Some(tile) = badge(entry, effects) else {
                    continue;
                };
                cache.tiles.push_front(tile);
                cache.tiles.truncate(10);
            }
            let tile = &cache.tiles[0].image;
            if tile.height() > bottom && bottom < height.saturating_sub(4) {
                break;
            }
            let extent = width.saturating_sub(tile.width());
            let x = match effects.keyboard_position {
                1 => extent / 2,
                3 => extent.saturating_sub(4),
                _ => extent.min(4),
            };
            let y = bottom.saturating_sub(tile.height());
            for (row, line) in tile.rows().take(height as usize).enumerate() {
                let start = ((row as u32 + y) * width + x) as usize * 4;
                let end = start + tile.width().min(width) as usize * 4;
                for (pixel, source) in data[start..end].chunks_exact_mut(4).zip(line) {
                    Rgba::from_slice_mut(pixel).blend(source);
                }
            }
            bottom = y.saturating_sub(4);
            if bottom == 0 {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_labels_navigation_and_shortcuts_only() {
        assert_eq!(label(shortcut(0x70, 0).unwrap()), "F1");
        assert_eq!(
            label(shortcut(0x53, CTRL | SHIFT).unwrap()),
            "Ctrl + Shift + S"
        );
        assert_eq!(
            label(shortcut(0x25, WIN).unwrap()),
            if cfg!(target_os = "macos") {
                tr!(input_cmd_left)
            } else {
                tr!(input_win_left)
            }
        );
        assert_eq!(label(shortcut(0xa2, CTRL).unwrap()), "Ctrl");
        for plain in [0, SHIFT, CTRL | ALT] {
            assert!(shortcut(0x41, plain).is_none());
            assert!(shortcut(0x33, plain).is_none());
        }
    }
}
