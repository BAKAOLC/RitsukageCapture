use crate::property;
use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt::Write;

mod names;
pub use names::named_rgb;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct CaptureSettings {
    pub color_mode: u8,
    pub tone_map: u8,
    pub quit_on_foreign_activation: bool,
    pub cycle_region_history: bool,
    pub disable_mouse_wheel: bool,
    pub blocked_windows_keys: u8,
    pub persist_history: bool,
    pub double_click_action: u8,
    pub middle_click_action: u8,
    pub wheel_functions: u8,
    pub pin_and_copy: bool,
    pub show_secondary_buttons: bool,
    pub polygon_corner_radius: u32,
    pub sound_timing: u8,
    pub snapping_mode: u8,
    pub snap_radius: u32,
    pub edge_threshold: u32,
    pub selection_hints: u8,
    pub detection_mode: u8,
    pub element_margin: u32,
    pub expand_on_outside_click: bool,
    pub cursor_policy: u8,
    pub auxiliary_policy: u8,
    pub guide_cursor: bool,
    pub guide_selection_center: bool,
    pub guide_selection_border: bool,
    pub guide_thirds: bool,
    pub guide_measurements: bool,
    pub guide_magnifier: bool,
    pub relative_coordinates: bool,
    pub show_information: bool,
    pub information_unit: u8,
    pub information_items: u8,
    pub show_magnifier: bool,
    pub show_shortcut_hints: bool,
    pub code_detection: u8,
    pub region_history_capacity: u32,
    pub screenshot_history_capacity: u32,
    #[serde(rename = "ScreenshotHistoryMaximumMiB")]
    pub screenshot_history_maximum_mib: u32,
    pub magnification: u32,
    pub magnifier_grid: bool,
    pub magnifier_crosshair: bool,
    pub magnifier_center_pixel: bool,
    pub magnifier_selection_border: bool,
    pub magnifier_selection_handles: bool,
    pub magnifier_annotations: bool,
    pub magnifier_annotation_controls: bool,
    pub magnifier_coordinates: bool,
    pub magnifier_shortcuts: bool,
    pub magnifier_grid_color: u32,
    pub color_formats: Vec<ColorFormat>,
    pub magnifier_color_format_id: String,
    pub smooth_magnifier: bool,
    pub keep_decoration: bool,
    pub frame_decoration: FrameDecoration,
    pub frame_round_enabled: bool,
    pub frame_round_radius: f32,
    pub scroll_initial_action: u8,
    pub scroll_respond_shortcuts: bool,
    pub scroll_auto_crop_on_reverse: bool,
    pub scroll_skip_clear_confirmation: bool,
    pub scroll_skip_file_only_warning: bool,
    pub scroll_skip_match_failure_warning: bool,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            color_mode: 0,
            tone_map: 0,
            quit_on_foreign_activation: false,
            cycle_region_history: false,
            disable_mouse_wheel: false,
            blocked_windows_keys: 0,
            persist_history: true,
            double_click_action: 1,
            middle_click_action: 5,
            wheel_functions: 3,
            pin_and_copy: false,
            show_secondary_buttons: true,
            polygon_corner_radius: 5,
            sound_timing: 0,
            snapping_mode: 3,
            snap_radius: 12,
            edge_threshold: 150,
            selection_hints: 0,
            detection_mode: 2,
            element_margin: 0,
            expand_on_outside_click: true,
            cursor_policy: 0,
            auxiliary_policy: 1,
            guide_cursor: true,
            guide_selection_center: true,
            guide_selection_border: true,
            guide_thirds: false,
            guide_measurements: true,
            guide_magnifier: true,
            relative_coordinates: false,
            show_information: true,
            information_unit: 0,
            information_items: 7,
            show_magnifier: true,
            show_shortcut_hints: true,
            code_detection: 2,
            region_history_capacity: 100,
            screenshot_history_capacity: 100,
            screenshot_history_maximum_mib: 128,
            magnification: 11,
            magnifier_grid: true,
            magnifier_crosshair: true,
            magnifier_center_pixel: true,
            magnifier_selection_border: true,
            magnifier_selection_handles: false,
            magnifier_annotations: true,
            magnifier_annotation_controls: true,
            magnifier_coordinates: true,
            magnifier_shortcuts: true,
            magnifier_grid_color: 0x80808080,
            color_formats: default_formats(),
            magnifier_color_format_id: "rgb".into(),
            smooth_magnifier: false,
            keep_decoration: false,
            frame_decoration: Default::default(),
            frame_round_enabled: false,
            frame_round_radius: 0.,
            scroll_initial_action: 1,
            scroll_respond_shortcuts: true,
            scroll_auto_crop_on_reverse: false,
            scroll_skip_clear_confirmation: false,
            scroll_skip_file_only_warning: false,
            scroll_skip_match_failure_warning: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct FrameDecoration {
    pub kind: u8,
    pub shadow_strength: u32,
    pub shadow_color: u32,
    pub border_strength: u32,
    pub border_color: u32,
}

impl Default for FrameDecoration {
    fn default() -> Self {
        Self {
            kind: 1,
            shadow_strength: 8,
            shadow_color: 0xffa0a0a4,
            border_strength: 8,
            border_color: 0xffffffff,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct ColorFormat {
    pub id: String,
    pub name: String,
    pub template: String,
    pub enabled: bool,
}

impl Default for ColorFormat {
    fn default() -> Self {
        Self {
            id: Default::default(),
            name: Default::default(),
            template: Default::default(),
            enabled: true,
        }
    }
}

fn default_formats() -> Vec<ColorFormat> {
    [
        ("rgb", "RGB", "rgb(%Re, %Gr, %Bl)"),
        ("bgr", "BGR", "bgr(%Bl, %Gr, %Re)"),
        ("hex", "HEX", "%Rex%Grx%Blx"),
        ("hash-hex", "#HEX", "#%Rex%Grx%Blx"),
        ("hsv", "HSV", "hsv(%Hu, %Sb%, %Va%)"),
        ("hsl", "HSL", "hsl(%Hu, %Sl%, %Ll%)"),
    ]
    .into_iter()
    .map(|(id, name, template)| ColorFormat {
        id: id.into(),
        name: name.into(),
        template: template.into(),
        enabled: true,
    })
    .collect()
}

pub(crate) fn legacy_color(value: &Value) -> Option<u32> {
    if let Some(color) = value.as_u64() {
        return u32::try_from(color).ok();
    }
    let digits = value.as_str()?.strip_prefix('#')?;
    let color = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        8 => Some(color),
        6 => Some(color | 0xff000000),
        _ => None,
    }
}

pub(crate) fn read_preferences<T: Default + Serialize + serde::de::DeserializeOwned>(
    source: &Value,
    update: impl Fn(&str, &Value) -> Option<Value>,
) -> T {
    let mut json = serde_json::to_value(T::default()).unwrap();
    for (name, out) in json.as_object_mut().unwrap() {
        if let Some(value) = update(name, source) {
            *out = value;
        } else if let Some(value) = property(source, name).filter(|value| {
            out.is_null() || std::mem::discriminant(out) == std::mem::discriminant(*value)
        }) {
            *out = value.clone();
        }
    }
    serde_json::from_value(json).unwrap_or_default()
}

impl CaptureSettings {
    pub fn from_legacy(settings: &Value) -> Self {
        let cap = property(settings, "CapturePreferences").unwrap_or(&Value::Null);
        let mut result: Self = read_preferences(cap, |name, source| {
            if let Some(field) = name.strip_prefix("Scroll") {
                return property(property(settings, "ScrollCapture")?, field).cloned();
            }
            match name {
                "ColorMode" => property(settings, "CaptureColorMode").cloned(),
                "ToneMap" => property(settings, "CaptureToneMap").cloned(),
                "MagnifierGridColor" => legacy_color(property(source, name)?).map(Into::into),
                "CursorPolicy" => property(source, name)?
                    .as_str()
                    .map(|s| Value::from(u8::from(s.eq_ignore_ascii_case("Visible")))),
                _ => None,
            }
        });
        if let Some(mode) = property(settings, "SelectionSnappingMode").and_then(Value::as_i64) {
            result.snapping_mode = mode.clamp(0, 3) as u8;
        }
        if let Some(radius) = property(settings, "SnapRadius").and_then(Value::as_i64) {
            result.snap_radius = radius.clamp(0, 50) as u32;
        }
        if let Some(threshold) = property(settings, "EdgeThreshold").and_then(Value::as_i64) {
            result.edge_threshold = threshold.clamp(1, 765) as u32;
        }
        if let Some(hints) = property(settings, "SelectionHints") {
            result.selection_hints = match (hints.as_u64(), hints.as_str()) {
                (Some(1), _) | (_, Some("Compact")) => 1,
                (Some(2), _) | (_, Some("Hidden")) => 2,
                _ => 0,
            };
        }
        if let Some(cursor) = crate::bool_property(settings, "Cursor") {
            result.cursor_policy = u8::from(cursor);
        }
        result.normalize();
        result
    }
    pub fn normalize(&mut self) {
        if self.color_mode > 2 {
            self.color_mode = 0;
        }
        if self.tone_map > 1 {
            self.tone_map = 0;
        }
        self.snapping_mode = self.snapping_mode.min(3);
        self.snap_radius = self.snap_radius.min(50);
        self.edge_threshold = self.edge_threshold.clamp(1, 765);
        if self.selection_hints > 2 {
            self.selection_hints = 0;
        }
        self.wheel_functions &= 3;
        self.blocked_windows_keys &= 3;
        self.information_items &= 7;
        self.sound_timing &= 31;
        self.element_margin = self.element_margin.min(999);
        self.polygon_corner_radius = self.polygon_corner_radius.min(10);
        self.region_history_capacity = self.region_history_capacity.min(99_999);
        self.screenshot_history_capacity = self.screenshot_history_capacity.min(99_999);
        self.screenshot_history_maximum_mib = self.screenshot_history_maximum_mib.min(512);
        self.magnification = self.magnification.clamp(1, 100);
        self.frame_round_radius = self.frame_round_radius.clamp(0., 60.);
        self.frame_decoration.border_strength = self.frame_decoration.border_strength.clamp(1, 50);
        self.frame_decoration.shadow_strength = self.frame_decoration.shadow_strength.clamp(1, 50);
        if self.scroll_initial_action > 3 {
            self.scroll_initial_action = 1;
        }
        if self.double_click_action > 5 {
            self.double_click_action = 1;
        }
        if self.middle_click_action > 5 {
            self.middle_click_action = 5;
        }
        if self.code_detection > 3 {
            self.code_detection = 2;
        }
        if self.detection_mode > 2 {
            self.detection_mode = 2;
        }
        if self.auxiliary_policy > 2 {
            self.auxiliary_policy = 1;
        }
        let mut ids = std::collections::HashSet::new();
        self.color_formats.retain(|f| {
            !f.id.trim().is_empty()
                && !f.name.trim().is_empty()
                && !f.template.is_empty()
                && f.preview().is_ok()
                && ids.insert(f.id.clone())
        });
        if self.color_formats.is_empty() {
            self.color_formats = default_formats();
        }
        self.magnifier_color_format_id = self.color_formats[self.format_index()].id.clone();
    }
    fn format_index(&self) -> usize {
        self.color_formats
            .iter()
            .position(|f| f.enabled && f.id == self.magnifier_color_format_id)
            .or_else(|| self.color_formats.iter().position(|f| f.enabled))
            .unwrap_or(0)
    }
    pub fn next_color_format(&mut self) {
        let start = self.format_index();
        let n = self.color_formats.len();
        if let Some(format) = (1..n)
            .map(|step| &self.color_formats[(start + step) % n])
            .find(|f| f.enabled)
        {
            self.magnifier_color_format_id = format.id.clone();
        }
    }
    pub fn format_color(&self, rgb: [u8; 3]) -> String {
        self.format_color_at(rgb, [0; 2], [0; 4])
    }
    pub fn format_color_at(&self, rgb: [u8; 3], pointer: [i32; 2], selection: [i32; 4]) -> String {
        let [r, g, b] = rgb;
        self.format_rgba_at([r, g, b, 255], pointer, selection)
    }
    pub fn format_rgba_at(&self, rgba: [u8; 4], pointer: [i32; 2], selection: [i32; 4]) -> String {
        let Some(format) = self.color_formats.get(self.format_index()) else {
            return String::new();
        };
        format
            .render_checked(rgba, pointer, selection)
            .unwrap_or_default()
    }
}

impl ColorFormat {
    pub fn preview(&self) -> Result<String, String> {
        self.render_checked([84, 139, 209, 255], [120, 173], [0, 0, 640, 480])
    }
    fn render_checked(
        &self,
        rgba: [u8; 4],
        pointer: [i32; 2],
        selection: [i32; 4],
    ) -> Result<String, String> {
        let [red, green, blue, alpha] = rgba;
        let rgb = [red, green, blue];
        let mut out = String::with_capacity(self.template.len());
        let mut rest = self.template.as_str();
        let [r, g, b] = rgb.map(|c| f64::from(c) / 255.);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;
        let hue = if delta == 0. {
            0.
        } else if max == r {
            60. * ((g - b) / delta).rem_euclid(6.)
        } else if max == g {
            60. * ((b - r) / delta + 2.)
        } else {
            60. * ((r - g) / delta + 4.)
        };
        let ratio = |x: f64, y: f64| if y == 0. { 0. } else { x / y };
        let mut converted = None;
        while let Some((prefix, tail)) = rest.split_once('%') {
            out.push_str(prefix);
            rest = tail;
            let position = || {
                self.template[..self.template.len() - tail.len() - 1]
                    .chars()
                    .count()
                    + 1
            };
            let Some(id) = rest.get(..2) else {
                if rest.len() > 1 && rest.as_bytes()[0].is_ascii_alphabetic() {
                    let id: String = rest.chars().take(2).collect();
                    let at = position();
                    return Err(tr!(color_unknown_parameter, id, at));
                }
                out.push('%');
                continue;
            };
            let mut byte = None;
            let mut style = b'p';
            let v = match id {
                "Re" | "Gr" | "Bl" | "Al" => {
                    let c = match id {
                        "Re" => rgb[0],
                        "Gr" => rgb[1],
                        "Bl" => rgb[2],
                        _ => alpha,
                    };
                    style = b'b';
                    byte = Some(c);
                    f64::from(c) / 255.
                }
                "Hu" | "Hn" => {
                    style = if id == "Hn" { b's' } else { b'i' };
                    hue
                }
                "Na" | "Dr" | "Dv" => {
                    style = if id == "Na" { b's' } else { b'i' };
                    let [r, g, b] = rgb;
                    f64::from(u32::from_be_bytes(if id == "Dv" {
                        [0, b, g, r]
                    } else {
                        [0, r, g, b]
                    }))
                }
                "Mx" | "My" | "Rx" | "Ry" | "Rw" | "Rh" => {
                    style = b'i';
                    f64::from(match id {
                        "Mx" => pointer[0],
                        "My" => pointer[1],
                        "Rx" => selection[0],
                        "Ry" => selection[1],
                        "Rw" => selection[2],
                        _ => selection[3],
                    })
                }
                "Sl" => ratio(delta, 1. - (max + min - 1.).abs()),
                "Sb" => ratio(delta, max),
                "Ll" | "Li" => (max + min) * 0.5,
                "Va" | "Br" => max,
                "In" => (r + g + b) / 3.,
                "Si" => ratio(r + g + b - 3. * min, r + g + b),
                "Cy" => ratio(max - r, max),
                "Ma" => ratio(max - g, max),
                "Ye" => ratio(max - b, max),
                "Bk" | "Bn" => 1. - max,
                "Wh" => min,
                "Lc" | "Ca" | "Cb" | "Xv" | "Yv" | "Zv" | "Lo" | "Oa" | "Ob" | "Oc" | "Oh" => {
                    let [x, y, z, l, a, b, lo, oa, ob] =
                        *converted.get_or_insert_with(|| color_spaces([r, g, b]));
                    style = if id == "Oh" { b'i' } else { b'f' };
                    match id {
                        "Xv" => x,
                        "Yv" => y,
                        "Zv" => z,
                        "Lc" => l,
                        "Ca" => a,
                        "Cb" => b,
                        "Lo" => lo,
                        "Oa" => oa,
                        "Ob" => ob,
                        "Oc" => oa.hypot(ob),
                        _ if delta == 0. => 0.,
                        _ => ob.atan2(oa).to_degrees().rem_euclid(360.),
                    }
                }
                _ => {
                    if id.as_bytes()[0].is_ascii_alphabetic() {
                        let at = position();
                        return Err(tr!(color_unknown_parameter, id, at));
                    }
                    out.push('%');
                    continue;
                }
            };
            rest = &tail[2..];
            let styles: &[u8] = match style {
                b'b' => b"bhHxXfF",
                b'p' => b"ipfF",
                b's' => b"s",
                _ => b"ifF",
            };
            if let Some(&s) = rest
                .as_bytes()
                .first()
                .filter(|s| b"bxXhHfFpis".contains(s))
            {
                if !styles.contains(&s) {
                    let s = s as char;
                    let at = position();
                    return Err(tr!(color_invalid_parameter_format, s, id, at));
                }
                style = s;
                rest = &rest[1..];
            }
            let _ = match style {
                b'b' => write!(out, "{}", byte.unwrap()),
                b'h' => write!(out, "{:x}", byte.unwrap() >> 4),
                b'H' => write!(out, "{:X}", byte.unwrap() >> 4),
                b'x' => write!(out, "{:02x}", byte.unwrap()),
                b'X' => write!(out, "{:02X}", byte.unwrap()),
                b'f' | b'F' => {
                    let text = format!("{v:.6}");
                    let text = text.trim_end_matches('0').trim_end_matches('.');
                    out.push_str(if text == "-0" {
                        "0"
                    } else if style == b'F' && text.starts_with("0.") {
                        &text[1..]
                    } else {
                        text
                    });
                    Ok(())
                }
                b'p' => write!(out, "{}", (v * 100.).round() as i64),
                b's' if id == "Hn" => write!(
                    out,
                    "{}{}",
                    b"RYGCBM"[(hue / 60.) as usize] as char,
                    ((hue % 60.) / 0.6).round() as u32
                ),
                b's' => match names::exact(v as u32) {
                    Some(name) => out.write_str(name),
                    None => write!(out, "#{:06X}", v as u32),
                },
                _ => write!(out, "{}", v.round() as i64),
            };
        }
        out.push_str(rest);
        Ok(out)
    }
}

fn color_spaces(rgb: [f64; 3]) -> [f64; 9] {
    let [r, g, b] = rgb.map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let x = 0.4124564 * r + 0.3575761 * g + 0.1804375 * b;
    let y = 0.2126729 * r + 0.7151522 * g + 0.072175 * b;
    let z = 0.0193339 * r + 0.119192 * g + 0.9503041 * b;
    let [fx, fy, fz] = [x / 0.95047, y, z / 1.08883].map(|v| {
        if v > 216. / 24389. {
            v.cbrt()
        } else {
            (v * (24389. / 27.) + 16.) / 116.
        }
    });
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        x,
        y,
        z,
        116. * fy - 16.,
        500. * (fx - fy),
        200. * (fy - fz),
        0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_parameters_match_names_alpha_and_template_diagnostics() {
        let mut c = CaptureSettings::default();
        assert_eq!(c.format_color([105, 163, 199]), "rgb(105, 163, 199)");
        c.color_formats[0].template = "%Na %AlX %Hu %Va% %Mx,%My".into();
        assert_eq!(
            c.format_rgba_at([0, 255, 255, 128], [-7, 13], [0; 4]),
            "aqua 80 180 100% -7,13"
        );
        c.color_formats[0].template = "颜色 %Rei".into();
        assert!(c.color_formats[0].preview().unwrap_err().contains('4'));
        c.color_formats[0].template = "%Qq".into();
        assert!(c.color_formats[0].preview().is_err());
    }

    #[test]
    fn legacy_preferences_keep_non_contiguous_modes_and_color_formats() {
        let settings = serde_json::json!({
             "CapturePreferences":{"MiddleClickAction":3,"MagnifierGridColor":"#82203040",
                 "ScreenshotHistoryMaximumMiB":16,"MagnifierColorFormatId":"hex"},
             "ScrollCapture":{"InitialAction":3,"RespondShortcuts":false},
             "SelectionSnappingMode":2,"SnapRadius":21,"EdgeThreshold":512,"SelectionHints":1,
             "Annotation":{"SecondaryEditing":4,"ColorPalette":["#3579de","#81ff8300"],
                 "ToolStyles":{"Geometry":{"Color":"#ffaccdd9","Thickness":8,"Properties":{"Filled":true}}}}
        });
        let mut capture = CaptureSettings::from_legacy(&settings);
        assert_eq!(capture.middle_click_action, 3);
        assert_eq!(capture.snapping_mode, 2);
        assert_eq!(capture.snap_radius, 21);
        assert_eq!(capture.edge_threshold, 512);
        assert_eq!(capture.selection_hints, 1);
        assert_eq!(capture.magnifier_grid_color, 0x82203040);
        assert_eq!(capture.screenshot_history_maximum_mib, 16);
        assert_eq!(capture.scroll_initial_action, 3);
        assert!(!capture.scroll_respond_shortcuts);
        assert_eq!(capture.format_color([10, 235, 255]), "0aebff");
        capture.next_color_format();
        assert_eq!(capture.format_color([10, 235, 255]), "#0aebff");
        let annotation = crate::AnnotationSettings::from_legacy(&settings);
        assert_eq!(annotation.secondary_editing, 4);
        assert_eq!(annotation.color_palette, [0xff3579de, 0x81ff8300]);
        assert_eq!(
            annotation.tool_styles["Geometry"].properties["Filled"],
            true
        );
    }
}
