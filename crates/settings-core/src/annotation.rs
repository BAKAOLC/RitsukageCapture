use crate::capture::{legacy_color, read_preferences};
use crate::property;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum ToolbarTool {
    Rectangle,
    Spotlight,
    Brush,
    Highlight,
    Arrow,
    Polyline,
    Magnifier,
    Text,
    Watermark,
    Number,
    Mosaic,
    AutoMosaic,
    Eraser,
}

impl ToolbarTool {
    pub const COLUMNS: [&'static [Self]; 7] = [
        &[Self::Rectangle, Self::Spotlight],
        &[Self::Brush, Self::Highlight],
        &[Self::Arrow, Self::Polyline, Self::Magnifier],
        &[Self::Text, Self::Watermark],
        &[Self::Number],
        &[Self::Mosaic, Self::AutoMosaic],
        &[Self::Eraser],
    ];

    fn legacy(value: &Value) -> Option<Self> {
        Some(match value.as_u64()? {
            1 => Self::Brush,
            2 => Self::Arrow,
            3 => Self::Rectangle,
            5 => Self::Highlight,
            6 => Self::Text,
            7 => Self::Mosaic,
            9 => Self::Polyline,
            10 => Self::Number,
            11 => Self::Eraser,
            12 => Self::Spotlight,
            13 => Self::Magnifier,
            14 => Self::Watermark,
            18 => Self::AutoMosaic,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum ButtonVisibility {
    Toolbar,
    MoreMenu,
    Hidden,
}

// The first six indices retain the original Rust action order.
pub const ACTION_COUNT: usize = 18;
pub const DEFAULT_VISIBILITY: [ButtonVisibility; ACTION_COUNT] = {
    use ButtonVisibility::*;
    [
        Toolbar, Toolbar, Toolbar, Toolbar, Toolbar, Toolbar, MoreMenu, MoreMenu, MoreMenu,
        MoreMenu, MoreMenu, MoreMenu, Hidden, Hidden, Hidden, Hidden, Hidden, Hidden,
    ]
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct AnnotationSettings {
    pub color: u32,
    pub remember_last_tool: bool,
    pub limit_to_selection: bool,
    pub last_tool: String,
    pub shared_color: bool,
    pub tool_styles: BTreeMap<String, AnnotationToolStyle>,
    pub color_palette: Vec<u32>,
    pub secondary_editing: u8,
    pub quick_settings_enabled: bool,
    pub pencil_cursor: u8,
    pub maximum_brush_thickness: f32,
    pub remember_pinned_tool: bool,
    pub pinned_last_tool: String,
    pub disable_wheel_tool_adjustment: bool,
    pub quick_settings_padding: f32,
    pub control_point_visibility: u8,
    pub renumber_on_delete: bool,
    pub number_starts_at_zero: bool,
    pub global_number_counter: bool,
    pub number_foreground_uses_default: bool,
    pub number_foreground_color: Option<u32>,
    pub number_text_size: u8,
    pub number_arrow_size: u8,
    pub smooth_brush: bool,
    pub pencil_shift_mode: u8,
    pub polyline_join: u8,
    pub polyline_cap: u8,
    pub arrow_double_click_comment_enabled: bool,
    pub arrow_curve_control_points: bool,
    pub text_wrap_mode: u8,
    pub eraser_secondary_editing_enabled: bool,
    pub auto_select_privacy_mosaic: bool,
    pub auto_add_watermark: bool,
    pub tool_order: Vec<u8>,
    pub tool_columns: Option<Vec<Vec<ToolbarTool>>>,
    pub column_values: BTreeMap<ToolbarTool, ToolbarTool>,
    pub action_order: Vec<u8>,
    pub action_visibility: [ButtonVisibility; ACTION_COUNT],
}

impl Default for AnnotationSettings {
    fn default() -> Self {
        Self {
            color: 0xffd84a2f,
            remember_last_tool: false,
            limit_to_selection: true,
            last_tool: "Select".into(),
            shared_color: false,
            tool_styles: Default::default(),
            color_palette: vec![
                0xffff0000, 0xffffa500, 0xffffff00, 0xff008000, 0xff00bfff, 0xff800080, 0xffffffff,
                0xff000000,
            ],
            secondary_editing: 1,
            quick_settings_enabled: true,
            pencil_cursor: 0,
            maximum_brush_thickness: 100.,
            remember_pinned_tool: false,
            pinned_last_tool: "Select".into(),
            disable_wheel_tool_adjustment: false,
            quick_settings_padding: 0.,
            control_point_visibility: 0,
            renumber_on_delete: true,
            number_starts_at_zero: false,
            global_number_counter: false,
            number_foreground_uses_default: true,
            number_foreground_color: None,
            number_text_size: 0,
            number_arrow_size: 0,
            smooth_brush: true,
            pencil_shift_mode: 0,
            polyline_join: 2,
            polyline_cap: 1,
            arrow_double_click_comment_enabled: true,
            arrow_curve_control_points: true,
            text_wrap_mode: 0,
            eraser_secondary_editing_enabled: true,
            auto_select_privacy_mosaic: true,
            auto_add_watermark: false,
            tool_order: Default::default(),
            tool_columns: None,
            column_values: Default::default(),
            action_order: Default::default(),
            action_visibility: DEFAULT_VISIBILITY,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "PascalCase")]
pub struct AnnotationToolStyle {
    pub color: u32,
    pub thickness: f32,
    pub font_size: f32,
    pub mosaic_size: u32,
    pub properties: Value,
}

impl Default for AnnotationToolStyle {
    fn default() -> Self {
        Self {
            color: 0xffff0000,
            thickness: 4.,
            font_size: 24.,
            mosaic_size: 5,
            properties: Default::default(),
        }
    }
}

impl AnnotationSettings {
    pub fn set_tool_columns(&mut self, mut columns: Vec<Vec<ToolbarTool>>) {
        let mut seen = [false; 13];
        for column in &mut columns {
            column.retain(|tool| !std::mem::replace(&mut seen[*tool as usize], true));
        }
        columns.retain(|c| !c.is_empty());
        self.column_values.retain(|key, value| {
            key != value && columns.iter().any(|c| c[0] == *key && c.contains(value))
        });
        self.tool_order.clear();
        for column in &columns {
            let group = ToolbarTool::COLUMNS
                .iter()
                .position(|group| group.contains(&column[0]))
                .unwrap() as u8;
            if !self.tool_order.contains(&group) {
                self.tool_order.push(group);
            }
        }
        self.tool_columns = Some(columns);
    }

    pub fn from_legacy(settings: &Value) -> Self {
        let Some(raw) = property(settings, "Annotation") else {
            return Self::default();
        };
        let mut result: Self = read_preferences(raw, |name, source| match name {
            "Color" | "NumberForegroundColor" => {
                legacy_color(property(source, name)?).map(Into::into)
            }
            "ColorPalette" => Some(
                property(source, name)?
                    .as_array()?
                    .iter()
                    .filter_map(legacy_color)
                    .collect(),
            ),
            "ToolStyles" => {
                let mut styles = serde_json::Map::new();
                for (key, style) in property(source, name)?.as_object()? {
                    let entry: AnnotationToolStyle = read_preferences(style, |field, object| {
                        if field == "Color" {
                            legacy_color(property(object, field)?).map(Into::into)
                        } else {
                            None
                        }
                    });
                    styles.insert(key.to_owned(), serde_json::to_value(entry).ok()?);
                }
                Some(Value::Object(styles))
            }
            _ => None,
        });
        if let Some(toolbar) = property(raw, "Toolbar")
            .filter(|t| property(t, "SchemaRevision").is_none_or(|v| v.as_u64() == Some(1)))
        {
            if let Some(columns) = property(toolbar, "Columns").and_then(Value::as_array) {
                result.tool_columns = Some(
                    columns
                        .iter()
                        .filter_map(Value::as_array)
                        .map(|column| column.iter().filter_map(ToolbarTool::legacy).collect())
                        .collect(),
                );
                if let Some(values) = property(toolbar, "ColumnValues") {
                    for &tool in ToolbarTool::COLUMNS.iter().copied().flatten() {
                        if let Some(value) =
                            property(values, &format!("{tool:?}")).and_then(ToolbarTool::legacy)
                        {
                            result.column_values.insert(tool, value);
                        }
                    }
                }
            }
            if let Some(actions) = property(toolbar, "Actions").and_then(Value::as_array) {
                const LEGACY: [u64; 14] = [1, 16, 2, 3, 5, 4, 17, 15, 18, 21, 11, 14, 20, 22];
                result.action_order.clear();
                for action in actions {
                    let Some(index) = property(action, "Id")
                        .and_then(Value::as_u64)
                        .and_then(|id| LEGACY.iter().position(|&x| x == id))
                    else {
                        continue;
                    };
                    if result.action_order.contains(&(index as u8)) {
                        continue;
                    }
                    result.action_order.push(index as u8);
                    result.action_visibility[index] =
                        match property(action, "Visibility").and_then(Value::as_u64) {
                            Some(0) => ButtonVisibility::Toolbar,
                            Some(1) => ButtonVisibility::MoreMenu,
                            Some(2) => ButtonVisibility::Hidden,
                            _ => DEFAULT_VISIBILITY[index],
                        };
                }
            }
        }
        result.normalize();
        result
    }
    pub fn normalize(&mut self) {
        if let Some(columns) = self.tool_columns.take() {
            self.set_tool_columns(columns);
        }
        self.maximum_brush_thickness = self.maximum_brush_thickness.clamp(1., 1024.);
        self.quick_settings_padding = self.quick_settings_padding.clamp(0., 64.);
        if !matches!(self.secondary_editing, 0 | 1 | 2 | 4) {
            self.secondary_editing = 1;
        }
        self.color_palette.truncate(32);
        if self.color_palette.is_empty() {
            self.color_palette = Self::default().color_palette;
        }
        for style in self.tool_styles.values_mut() {
            style.thickness = style.thickness.clamp(1., 1024.);
            style.font_size = style.font_size.clamp(1., 1024.);
            style.mosaic_size = style.mosaic_size.clamp(2, 28);
        }
    }
}
