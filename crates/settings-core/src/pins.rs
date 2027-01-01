use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const IMAGES: u8 = 1;
pub const TEXT: u8 = 2;
pub const FILES: u8 = 4;
pub const COLOR: u8 = 8;
pub const FORMULA: u8 = 16;
pub const ALL: u8 = IMAGES | TEXT | FILES | COLOR | FORMULA;

pub const LOCK_MOVE: u8 = 1;
pub const LOCK_POINTER_CLOSE: u8 = 2;
pub const LOCK_KEY_CLOSE: u8 = 4;
pub const LOCK_DROP: u8 = 8;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase", from = "StoredPinGroup")]
pub struct PinGroup {
    pub id: String,
    pub name: String,
    pub color: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct StoredPinGroup {
    id: Option<String>,
    name: String,
    color: Option<u32>,
}

impl From<StoredPinGroup> for PinGroup {
    fn from(value: StoredPinGroup) -> Self {
        // Older pin sessions used the display name as their group key.
        Self {
            id: value.id.unwrap_or_else(|| value.name.clone()),
            name: value.name,
            color: value.color,
        }
    }
}

impl PinGroup {
    pub fn new(name: String, color: Option<u32>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            name,
            color,
        }
    }
}

fn parse_color(text: &str) -> Option<u32> {
    let hex = text.strip_prefix('#')?;
    let color = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        6 => Some(color | 0xff000000),
        8 => Some(color),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct PinsSettings {
    pub restore_on_start: bool,
    pub supported_content_kinds: u8,
    pub display_position: u8,
    pub show_window_shadow: bool,
    pub topmost: bool,
    pub auto_fit: bool,
    pub show_taskbar_when_not_topmost: bool,
    pub opacity: f32,
    pub title_position: u8,
    pub maximum_window_size: u32,
    pub replacement_action: u8,
    pub selectable_text: bool,
    pub resize_from_border: bool,
    pub show_lock_indicator: bool,
    pub lock_restrictions: u8,
    pub show_menu_shortcuts: bool,
    pub hide_others_on_shake: bool,
    pub keep_others_hidden_on_new_pin: bool,
    pub activate_on_new_pin: bool,
    pub flash_on_new_pin: bool,
    pub flash_after_group_switch: bool,
    pub translucent_on_attention: bool,
    pub active_group: String,
    pub groups: Vec<PinGroup>,
    pub output_content: u8,
    pub thumbnail_wheel_zoom: bool,
    pub thumbnail_selectable_text: bool,
    pub quick_thumbnail_width: Option<u32>,
    pub quick_thumbnail_height: Option<u32>,
    pub zoom_step: f32,
    pub fine_zoom_step: f32,
    pub opacity_step: f32,
    pub mouse_through_opacity: f32,
    pub show_mouse_through_toolbar: bool,
    pub wheel_zoom_anchor: u8,
    pub reset_zoom_anchor: u8,
    pub history_limit: usize,
    pub duplicate_behavior: u8,
    pub restore_order: u8,
    pub smooth_scaling: bool,
    pub transparent_layer: u8,
    pub show_text_popup_menu: bool,
    pub text_highlight_colors: Vec<u32>,
    pub confirm_long_text_paste: bool,
}

impl Default for PinsSettings {
    fn default() -> Self {
        Self {
            restore_on_start: true,
            supported_content_kinds: ALL,
            display_position: 0,
            show_window_shadow: true,
            topmost: true,
            auto_fit: true,
            show_taskbar_when_not_topmost: true,
            opacity: 1.,
            title_position: 0,
            maximum_window_size: 12000,
            replacement_action: 0,
            selectable_text: true,
            resize_from_border: true,
            show_lock_indicator: true,
            lock_restrictions: 0,
            show_menu_shortcuts: true,
            hide_others_on_shake: false,
            keep_others_hidden_on_new_pin: false,
            activate_on_new_pin: true,
            flash_on_new_pin: false,
            flash_after_group_switch: false,
            translucent_on_attention: true,
            active_group: String::new(),
            groups: Vec::new(),
            output_content: 0,
            thumbnail_wheel_zoom: true,
            thumbnail_selectable_text: false,
            quick_thumbnail_width: None,
            quick_thumbnail_height: None,
            zoom_step: 0.1,
            fine_zoom_step: 0.01,
            opacity_step: 0.05,
            mouse_through_opacity: 0.5,
            show_mouse_through_toolbar: false,
            wheel_zoom_anchor: 0,
            reset_zoom_anchor: 1,
            history_limit: 100,
            duplicate_behavior: 0,
            restore_order: 0,
            smooth_scaling: false,
            transparent_layer: 2,
            show_text_popup_menu: true,
            text_highlight_colors: vec![0xffff909c, 0xffb89fff, 0xff74b4ff, 0xff5ad8a6, 0xfff6bd16],
            confirm_long_text_paste: true,
        }
    }
}

impl PinsSettings {
    pub fn from_legacy(settings: &Value) -> Self {
        let restore_on_start = crate::property(settings, "RestorePinnedImages")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let Some(raw) = crate::property(settings, "PinnedImages") else {
            return Self {
                restore_on_start,
                ..Self::default()
            };
        };
        let mut normalized = serde_json::to_value(Self::default()).unwrap();
        for (key, slot) in normalized.as_object_mut().unwrap() {
            let Some(value) = crate::property(raw, key) else {
                continue;
            };
            if key == "Groups" || key == "ActiveGroup" {
                continue;
            } else if key == "TextHighlightColors" {
                if let Some(values) = value.as_array() {
                    let colors: Vec<_> = values
                        .iter()
                        .filter_map(|item| parse_color(item.as_str()?))
                        .collect();
                    if !colors.is_empty() {
                        *slot = serde_json::json!(colors);
                    }
                }
            } else {
                *slot = value.clone();
            }
        }
        let mut pins: Self = serde_json::from_value(normalized).unwrap_or_default();
        pins.restore_on_start = restore_on_start;
        let active = crate::property(raw, "ActiveGroup").and_then(Value::as_str);
        if let Some(groups) = crate::property(raw, "Groups").and_then(Value::as_array) {
            for entry in groups {
                let Some(name) = crate::property(entry, "Name").and_then(Value::as_str) else {
                    continue;
                };
                let id = crate::property(entry, "Id")
                    .and_then(Value::as_str)
                    .unwrap_or(name);
                if (name.is_empty() && !id.is_empty())
                    || pins
                        .groups
                        .iter()
                        .any(|group| group.id == id || group.name == name)
                {
                    continue;
                }
                if Some(id) == active {
                    pins.active_group = id.to_owned();
                }
                let color = crate::property(entry, "Color")
                    .and_then(Value::as_str)
                    .and_then(parse_color);
                pins.groups.push(PinGroup {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    color,
                });
            }
        }
        pins.normalize();
        pins
    }

    pub fn normalize(&mut self) {
        if !self.active_group.is_empty()
            && !self
                .groups
                .iter()
                .any(|group| group.id == self.active_group)
        {
            self.active_group.clear();
        }
        self.supported_content_kinds &= ALL;
        self.lock_restrictions &= LOCK_MOVE | LOCK_POINTER_CLOSE | LOCK_KEY_CLOSE | LOCK_DROP;
        self.maximum_window_size = self.maximum_window_size.clamp(100, 100000);
        self.opacity = self.opacity.clamp(0.1, 1.);
        self.zoom_step = self.zoom_step.clamp(0.01, 1.);
        self.fine_zoom_step = self.fine_zoom_step.clamp(0.001, 0.1);
        self.opacity_step = self.opacity_step.clamp(0.01, 0.5);
        self.mouse_through_opacity = self.mouse_through_opacity.clamp(0.15, 1.);
        self.quick_thumbnail_width = self.quick_thumbnail_width.map(|v| v.max(1));
        self.quick_thumbnail_height = self.quick_thumbnail_height.map(|v| v.max(1));
        if self.text_highlight_colors.is_empty() {
            self.text_highlight_colors = Self::default().text_highlight_colors;
        }
    }
}

pub fn parse_pin_color(text: &str) -> Option<[u8; 4]> {
    let source = text.trim();
    if source.len() > 128 {
        return None;
    }
    if let Some(hex) = source.strip_prefix('#') {
        let n = u32::from_str_radix(hex, 16).ok()?;
        return match hex.len() {
            3 => Some([
                ((n >> 8) & 15) as u8 * 17,
                ((n >> 4) & 15) as u8 * 17,
                (n & 15) as u8 * 17,
                255,
            ]),
            6 => Some([(n >> 16) as u8, (n >> 8) as u8, n as u8, 255]),
            8 => Some(n.to_be_bytes()),
            _ => None,
        };
    }
    let text = source.to_ascii_lowercase();
    if text == "transparent" {
        return Some([255, 255, 255, 0]);
    }
    if text.bytes().all(|c| c.is_ascii_alphabetic()) {
        let name = match text.as_str() {
            "cyan" => "aqua",
            "magenta" => "fuchsia",
            name => name,
        };
        let [_, r, g, b] = crate::capture::named_rgb(&name.replace("grey", "gray"))?.to_be_bytes();
        return Some([r, g, b, 255]);
    }
    let (kind, body) = if let Some((name, values)) = text.split_once('(') {
        let name = name.trim();
        if !matches!(name, "rgb" | "rgba" | "hsl" | "hsla") {
            return None;
        }
        (name, values.strip_suffix(')')?)
    } else {
        ("", text.as_str())
    };
    let parts: Vec<_> = body
        .split([' ', ',', '\t'])
        .filter(|v| !v.is_empty())
        .collect();
    let valid = match kind {
        "" => matches!(parts.len(), 3 | 4),
        "hsla" | "rgba" => parts.len() == 4,
        _ => parts.len() == 3,
    };
    if !valid {
        return None;
    }
    let normalized = kind.is_empty() && parts.iter().any(|v| v.contains(['.', 'e']));
    let hsl = kind.starts_with("hsl");
    let mut channels = [0., 0., 0., 1.];
    for (index, v) in parts.into_iter().enumerate() {
        let percent = v.ends_with('%');
        let value = v.strip_suffix('%').unwrap_or(v).parse::<f64>().ok()?;
        if !value.is_finite() {
            return None;
        }
        if hsl && index == 0 {
            if percent {
                return None;
            }
            channels[index] = value.rem_euclid(360.);
        } else {
            let scale = if percent {
                100.
            } else if hsl || normalized || index == 3 && !kind.is_empty() {
                1.
            } else {
                255.
            };
            if !(0. ..=scale).contains(&value) {
                return None;
            }
            channels[index] = value / scale;
        }
    }
    if hsl {
        let [h, s, l, a] = channels;
        let c = (1. - (2. * l - 1.).abs()) * s;
        let x = c * (1. - ((h / 60.) % 2. - 1.).abs());
        let m = l - c / 2.;
        let (r, g, b) = match (h / 60.) as u8 {
            0 => (c, x, 0.),
            1 => (x, c, 0.),
            2 => (0., c, x),
            3 => (0., x, c),
            4 => (x, 0., c),
            _ => (c, 0., x),
        };
        channels = [r + m, g + m, b + m, a];
    }
    Some(channels.map(|c| (c * 255.).round() as u8))
}

pub fn describe_color([r, g, b, a]: [u8; 4]) -> String {
    let [red, green, blue] = [r, g, b].map(|n| f64::from(n) / 255.);
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let delta = max - min;
    let light = (max + min) / 2.;
    let hue = if delta == 0. {
        0.
    } else if max == red {
        ((green - blue) / delta).rem_euclid(6.)
    } else if max == green {
        (blue - red) / delta + 2.
    } else {
        (red - green) / delta + 4.
    };
    let hue = (hue * 60.).round() as u32;
    let hsv = if max == 0. { 0. } else { delta / max };
    let hsl = if delta == 0. {
        0.
    } else {
        delta / (1. - (2. * light - 1.).abs())
    };
    let [s, v, t, l] = [hsv, max, hsl, light].map(|c| (c * 100.).round() as u32);
    let (rgb, hex) = if a == 255 {
        (
            format!("RGB: {r:>4} {g:>4} {b:>4}"),
            format!("{r:02X}{g:02X}{b:02X}"),
        )
    } else {
        (
            format!("RGBA: {r:>4} {g:>4} {b:>4} {:.3}", a as f64 / 255.),
            format!("{r:02X}{g:02X}{b:02X}{a:02X}"),
        )
    };
    format!("{rgb}\nHSV: {hue:>4} {s:>4} {v:>4}\nHSL: {hue:>4} {t:>4} {l:>4}\nHEX:   {hex}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_color_input_uses_rgba_and_supports_hsl_and_fractional_rgb() {
        assert_eq!(parse_pin_color("LightGrey"), Some([211, 211, 211, 255]));
        assert_eq!(
            parse_pin_color("hsla(-120, 100%, 50%, 0.5)"),
            Some([0, 0, 255, 128])
        );
        assert_eq!(parse_pin_color("#13ff3300"), Some([19, 255, 51, 0]));
        assert_eq!(parse_pin_color("0.5 1 0"), Some([128, 255, 0, 255]));
        assert_eq!(parse_pin_color("rgb(350, 0, 0)"), None);
    }

    #[test]
    fn migrate_active_group_and_top_level_restore_preference() {
        let pins = PinsSettings::from_legacy(&serde_json::json!({
            "RestorePinnedImages":false,
            "PinnedImages":{
                "Groups":[
                    {"Id":"c45429005fb14724958cc4ba59e5505c","Name":"笔记","Color":"#123456"},
                    {"Id":"","Name":"常用","Color":"#FF8090A0"}
                ],
                "ActiveGroup":"c45429005fb14724958cc4ba59e5505c",
                "TextHighlightColors":["#80335599"]
            }
        }));
        assert!(!pins.restore_on_start);
        assert_eq!(pins.active_group, "c45429005fb14724958cc4ba59e5505c");
        assert_eq!(pins.groups[0].name, "笔记");
        assert_eq!(pins.groups[0].color, Some(0xff123456));
        assert_eq!(pins.groups[1].id, "");
        assert_eq!(pins.groups[1].name, "常用");
        assert_eq!(pins.text_highlight_colors, [0x80335599]);
    }

    #[test]
    fn legacy_rust_group_key_survives_a_rename() {
        let mut group: PinGroup = serde_json::from_str(r#"{"Name":"Notes","Color":null}"#).unwrap();
        group.name = "Work".to_owned();
        let restored: PinGroup =
            serde_json::from_value(serde_json::to_value(group).unwrap()).unwrap();
        assert_eq!(restored.id, "Notes");
        assert_eq!(restored.name, "Work");
    }
}
