//! Store editable strokes in source pixels. Re-render the crop only after a
//! gesture ends, so dragging on a 4K display never creates a full-frame undo log.
use super::geometry::region;
use super::{Change, Selection};
use egui::{
    vec2, Align2, Color32, Context, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2,
};
use image::{imageops, Pixel, Rgba, RgbaImage};
use ritsukage_settings_core::AnnotationSettings;
use std::sync::atomic::{AtomicU32, Ordering};
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, PixmapMut, Transform};

mod effects;
mod strokes;
pub(super) use effects::EffectStyle;
pub(super) use strokes::{LineStyle, FILLED_PATH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Tool {
    #[default]
    Move,
    Rectangle,
    Ellipse,
    Arrow,
    Line,
    Pen,
    Marker,
    Text,
    Number,
    Mosaic,
    Blur,
    Spotlight,
    Magnify,
    Eraser,
    Watermark,
    Polyline,
    SmartErase,
    DeleteStroke,
    Adjust,
}

impl Tool {
    const COUNT: usize = Self::Adjust as usize + 1;

    // Cell numbers refer to the original screenshot icon atlas.
    pub(crate) fn info(self) -> (usize, &'static str, &'static str) {
        match self {
            Self::Move => (0, tr!(move_item), tr!(capture_selection_move_resize_hint)),
            Self::Rectangle => (1, tr!(rectangle), "Shift+1"),
            Self::Ellipse => (2, tr!(ellipse), tr!(hold_shift_for_a_circle)),
            Self::Arrow => (3, tr!(arrow), "Shift+3"),
            Self::Line => (4, tr!(line), tr!(hold_shift_to_snap_angles)),
            Self::Polyline => (5, tr!(polyline), tr!(capture_polyline_hint)),
            Self::Pen => (6, tr!(pen), "Shift+5"),
            Self::Marker => (7, tr!(highlighter), "Shift+6"),
            Self::Text => (8, tr!(text_tool), tr!(capture_text_entry_hint)),
            Self::Number => (9, tr!(number), "Shift+4"),
            Self::Mosaic => (10, tr!(mosaic), "Shift+7"),
            Self::Blur => (11, tr!(blur), tr!(capture_blur_hint)),
            Self::Spotlight => (12, tr!(spotlight_tool), "Shift+0"),
            Self::Magnify => (13, tr!(magnifier_tool), tr!(capture_magnifier_hint)),
            Self::Watermark => (14, tr!(watermark), tr!(capture_watermark_text_hint)),
            Self::Eraser => (15, tr!(drawing_eraser), tr!(capture_eraser_hint)),
            Self::DeleteStroke => (16, tr!(delete_mark), tr!(click_a_mark_to_delete_it)),
            Self::SmartErase => (17, tr!(smart_erase), tr!(capture_smart_erase_hint)),
            Self::Adjust => (18, tr!(edit_marks), tr!(capture_edit_annotations_hint)),
        }
    }

    pub fn freehand(self) -> bool {
        matches!(self, Self::Pen | Self::Marker | Self::Eraser)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Style {
    pub color: Color32,
    pub width: f32,
    pub fill: bool,
    pub(super) line: LineStyle,
    pub(super) effect: EffectStyle,
}

#[derive(Clone, Copy)]
pub(crate) struct Styles([Style; Tool::COUNT]);

impl Default for Styles {
    fn default() -> Self {
        let mut entries = [Style {
            color: Color32::from_rgb(255, 15, 0),
            width: 12.,
            fill: false,
            line: LineStyle::default(),
            effect: EffectStyle::default(),
        }; Tool::COUNT];
        entries[Tool::Marker as usize].color = Color32::YELLOW;
        entries[Tool::Marker as usize].width = 1.75;
        entries[Tool::Eraser as usize].width = 1.75;
        entries[Tool::Pen as usize].width = 16.;
        entries[Tool::Mosaic as usize].width = 5. / 3.;
        for tool in [Tool::Mosaic, Tool::Blur, Tool::SmartErase] {
            entries[tool as usize].effect.brush = true;
        }
        entries[Tool::Blur as usize].width = 10. / 1.6;
        entries[Tool::Spotlight as usize].width = 7.;
        entries[Tool::Spotlight as usize].effect.thickness = 6.;
        entries[Tool::Magnify as usize].width = 2.;
        entries[Tool::Number as usize].width = 4.;
        entries[Tool::Text as usize].width = 6.;
        entries[Tool::Watermark as usize].width = 2.;
        Self(entries)
    }
}

fn argb(value: u32) -> Color32 {
    let [a, r, g, b] = value.to_be_bytes();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}
impl Styles {
    pub(super) fn set_color(&mut self, color: Color32) {
        for style in &mut self.0 {
            style.color = color;
        }
    }
    pub(crate) fn from_preferences(settings: &AnnotationSettings) -> Self {
        let mut result = Self::default();
        for (name, entry) in &settings.tool_styles {
            let tool = match name.as_str() {
                "Geometry" => Tool::Rectangle,
                "Marker" => Tool::Marker,
                "BrokenLine" => Tool::Polyline,
                "Mosaic" => Tool::Mosaic,
                _ => from_name(name),
            };
            if tool == Tool::Move {
                continue;
            }
            let style = &mut result[tool];
            style.color = argb(entry.color);
            style.fill = entry.properties["Filled"].as_bool().unwrap_or(false);
            style.line = LineStyle::from_preferences(entry);
            style.effect.load(entry, tool);
            style.width = match tool {
                Tool::Spotlight => entry.properties["Opacity"]
                    .as_f64()
                    .map_or(7., |a| a as f32 * 10.),
                Tool::Magnify => entry.properties["Magnification"].as_f64().unwrap_or(2.) as f32,
                Tool::Blur => entry.properties["BlurRadius"].as_f64().unwrap_or(10.) as f32 / 1.6,
                Tool::Text | Tool::Watermark | Tool::Number => {
                    ((entry.font_size - 12.) / 3.).max(1. / 3.)
                }
                Tool::Eraser | Tool::Marker => ((entry.thickness - 5.) / 4.).max(0.25),
                Tool::Mosaic => entry.mosaic_size as f32 / 3.,
                _ => entry.thickness,
            };
            if tool == Tool::Mosaic {
                let effect = style.effect;
                result[Tool::Blur].effect = effect;
                result[Tool::SmartErase].effect = effect;
                if !settings.tool_styles.contains_key("Blur") {
                    result[Tool::Blur].width =
                        entry.properties["BlurRadius"].as_f64().unwrap_or(10.) as f32 / 1.6;
                }
            }
        }
        if settings.shared_color {
            result.set_color(argb(settings.color));
        }
        result
    }
}
pub(crate) fn tool_name(tool: Tool) -> &'static str {
    match tool {
        Tool::Pen => "Brush",
        Tool::Marker => "Highlight",
        Tool::Arrow => "Arrow",
        Tool::Rectangle => "Rectangle",
        Tool::Ellipse => "Ellipse",
        Tool::Text => "Text",
        Tool::Mosaic => "Mosaic",
        Tool::Line => "Line",
        Tool::Polyline => "Polyline",
        Tool::Number => "Number",
        Tool::Eraser => "Eraser",
        Tool::Spotlight => "Spotlight",
        Tool::Magnify => "Magnifier",
        Tool::Watermark => "Watermark",
        Tool::DeleteStroke => "StrokeEraser",
        Tool::Blur => "Blur",
        Tool::SmartErase => "SmartErase",
        _ => "Select",
    }
}
pub(crate) fn from_name(name: &str) -> Tool {
    match name {
        "Brush" => Tool::Pen,
        "Highlight" => Tool::Marker,
        "Arrow" => Tool::Arrow,
        "Rectangle" => Tool::Rectangle,
        "Ellipse" => Tool::Ellipse,
        "Text" => Tool::Text,
        "Mosaic" => Tool::Mosaic,
        "Line" => Tool::Line,
        "Polyline" => Tool::Polyline,
        "Number" => Tool::Number,
        "Eraser" => Tool::Eraser,
        "Spotlight" => Tool::Spotlight,
        "Magnifier" => Tool::Magnify,
        "Watermark" => Tool::Watermark,
        "StrokeEraser" => Tool::DeleteStroke,
        "Blur" => Tool::Blur,
        "SmartErase" => Tool::SmartErase,
        _ => Tool::Move,
    }
}

impl Selection {
    pub(crate) fn update_annotation_settings(
        &self,
        ctx: &Context,
        settings: &mut ritsukage_settings_core::Settings,
    ) {
        if !self.is_screenshot() || !self.positioned {
            return;
        }
        settings
            .capture
            .magnifier_color_format_id
            .clone_from(&self.capture.magnifier_color_format_id);
        let prefs = &mut settings.annotation;
        prefs.tool_order.clone_from(&self.annotation.tool_order);
        prefs.tool_columns.clone_from(&self.annotation.tool_columns);
        prefs
            .column_values
            .clone_from(&self.annotation.column_values);
        prefs.action_order.clone_from(&self.annotation.action_order);
        prefs.action_visibility = self.annotation.action_visibility;
        if prefs.remember_last_tool {
            if let Some(tool) =
                ctx.data(|d| d.get_temp::<Tool>(egui::Id::unique("selection-last-tool")))
            {
                prefs.last_tool = tool_name(tool).into();
            }
        }
        let previous = Styles::from_preferences(&self.annotation);
        let pack = |color: Color32| {
            let [r, g, b, a] = color.to_srgba_unmultiplied();
            u32::from_be_bytes([a, r, g, b])
        };
        if prefs.shared_color {
            prefs.color = pack(self.styles[Tool::Pen].color);
        }
        for tool in [
            Tool::Pen,
            Tool::Marker,
            Tool::Eraser,
            Tool::Rectangle,
            Tool::Arrow,
            Tool::Polyline,
            Tool::Text,
            Tool::Number,
            Tool::Mosaic,
            Tool::Blur,
            Tool::Spotlight,
            Tool::Magnify,
            Tool::Watermark,
        ] {
            let style = self.styles[tool];
            if style == previous[tool] {
                continue;
            }
            let key = match tool {
                Tool::Marker => "Marker",
                Tool::Rectangle => "Geometry",
                Tool::Polyline => "BrokenLine",
                Tool::Blur if !prefs.tool_styles.contains_key("Blur") => "Mosaic",
                _ => tool_name(tool),
            };
            let entry = prefs.tool_styles.entry(key.to_owned()).or_default();
            entry.color = pack(style.color);
            if style.line != previous[tool].line {
                style.line.save(entry, tool);
            }
            match tool {
                Tool::Mosaic => entry.mosaic_size = (style.width * 3.).round() as u32,
                Tool::Marker | Tool::Eraser => entry.thickness = style.width * 4. + 5.,
                Tool::Text | Tool::Number | Tool::Watermark => {
                    entry.font_size = style.width * 3. + 12.
                }
                Tool::Spotlight => entry.properties["Opacity"] = (style.width / 10.).into(),
                Tool::Magnify => entry.properties["Magnification"] = style.width.into(),
                Tool::Blur => {
                    entry.properties["BlurRadius"] = ((style.width * 1.6).round() as u32).into()
                }
                _ => entry.thickness = style.width,
            }
            if tool == Tool::Rectangle {
                entry.properties["Filled"] = style.fill.into();
            }
            style.effect.save(entry, tool);
        }
        if let Some(mark) = self.marks.iter().rev().find(|m| m.tool == Tool::Watermark) {
            let watermark = prefs.tool_styles.entry("Watermark".into()).or_default();
            watermark.properties["WatermarkText"] = mark.text.clone().into();
            watermark.font_size = mark.font_size();
            watermark.color = pack(mark.color);
        }
        ctx.data_mut(|d| {
            d.remove::<Tool>(egui::Id::unique("selection-last-tool"));
            d.remove::<Styles>(egui::Id::unique("selection-styles"));
        });
    }

    pub(super) fn configure_styles(&mut self, ctx: &Context) {
        self.styles = ctx
            .data(|data| data.get_temp(egui::Id::unique("selection-styles")))
            .unwrap_or_else(|| Styles::from_preferences(&self.annotation));
        self.styles[Tool::Pen].width = self.styles[Tool::Pen]
            .width
            .min(self.annotation.maximum_brush_thickness);
        if self.annotation.shared_color {
            let color = self.styles[Tool::Pen].color;
            self.styles.set_color(color);
        }
        if self.is_screenshot() && self.annotation.remember_last_tool {
            self.tool = ctx
                .data(|data| data.get_temp(egui::Id::unique("selection-last-tool")))
                .unwrap_or_else(|| from_name(&self.annotation.last_tool));
        }
        if self.annotation.auto_add_watermark && self.is_screenshot() {
            if let Some(text) = self
                .annotation
                .tool_styles
                .get("Watermark")
                .and_then(|s| s.properties["WatermarkText"].as_str())
                .filter(|s| !s.is_empty())
            {
                let mut mark = self.mark(self.clip.min);
                mark.tool = Tool::Watermark;
                mark.width = self.styles[Tool::Watermark].width;
                mark.color = self.styles[Tool::Watermark].color;
                mark.text = text.to_owned();
                self.add(mark);
                self.focused_mark = None;
            }
        }
    }
    pub(super) fn adjust_tool_wheel(&mut self, ctx: &Context, delta: f32) {
        if self.annotation.disable_wheel_tool_adjustment {
            return;
        }
        let tool = self.property_tool();
        let mut style = self.current_style(tool);
        if matches!(tool, Tool::Mosaic | Tool::Blur | Tool::SmartErase) && style.effect.brush {
            style.effect.thickness =
                (style.effect.thickness + delta).clamp(1., self.annotation.maximum_brush_thickness);
            self.store_style(ctx, tool, style);
            return;
        }
        let (scale, min, max) = match tool {
            Tool::Move | Tool::Adjust | Tool::DeleteStroke | Tool::SmartErase => return,
            Tool::Pen => (1., 1., self.annotation.maximum_brush_thickness),
            Tool::Text | Tool::Watermark => (1.5, 1. / 3., 24.),
            Tool::Number => (3., 1. / 3., 24.),
            Tool::Marker | Tool::Eraser => (4., 0.25, 24.),
            Tool::Blur => (1.6, 3. / 1.6, 50. / 1.6),
            Tool::Spotlight => (2., 0.1, 10.),
            Tool::Magnify => (10., 1.1, 10.),
            Tool::Mosaic => (3., 2. / 3., 28. / 3.),
            _ => (1., 1., 24.),
        };
        style.width = (style.width + delta / scale).clamp(min, max);
        self.store_style(ctx, tool, style);
    }
    pub(super) fn next_number(&self) -> String {
        static GLOBAL: AtomicU32 = AtomicU32::new(0);
        let start = u32::from(!self.annotation.number_starts_at_zero);
        let number = if self.annotation.global_number_counter {
            GLOBAL.fetch_add(1, Ordering::Relaxed) + start
        } else {
            self.marks
                .iter()
                .filter(|m| m.tool == Tool::Number)
                .filter_map(|m| m.text.parse::<u32>().ok())
                .max()
                .map_or(start, |n| n.saturating_add(1))
        };
        number.min(999_999).to_string()
    }
    pub(super) fn delete_stroke(&mut self, index: usize) {
        let deleted = &self.marks[index];
        let number = if self.annotation.renumber_on_delete && deleted.tool == Tool::Number {
            deleted.text.parse::<u32>().ok()
        } else {
            None
        };
        let removed = self.change(Change::Add(index));
        let mut changes = vec![removed];
        if let Some(removed_number) = number {
            let labels = self
                .marks
                .iter()
                .enumerate()
                .filter(|(_, m)| m.tool == Tool::Number)
                .filter_map(|(index, m)| {
                    let n = m.text.parse::<u32>().ok()?;
                    (n > removed_number).then(|| (index, (n - 1).to_string()))
                })
                .collect::<Vec<_>>();
            if !labels.is_empty() {
                changes.push(self.change(Change::Renumber(labels)));
            }
        }
        self.undo.push(if changes.len() == 1 {
            changes.pop().unwrap()
        } else {
            Change::Batch(changes)
        });
        self.redo.clear();
    }
}

impl Tool {
    fn style_index(self) -> usize {
        // The legacy tool catalog shares the geometry and broken-line styles.
        let key = match self {
            Tool::Ellipse => Tool::Rectangle,
            Tool::Line => Tool::Polyline,
            other => other,
        };
        key as usize
    }
}

impl std::ops::Index<Tool> for Styles {
    type Output = Style;
    fn index(&self, tool: Tool) -> &Style {
        &self.0[tool.style_index()]
    }
}
impl std::ops::IndexMut<Tool> for Styles {
    fn index_mut(&mut self, tool: Tool) -> &mut Style {
        &mut self.0[tool.style_index()]
    }
}

#[derive(Clone, Copy)]
pub(crate) struct MarkOptions {
    pub(super) line: LineStyle,
    pub(super) effect: EffectStyle,
    smooth: bool,
    join: LineJoin,
    cap: LineCap,
    foreground: Option<Color32>,
    number_text_size: u8,
    number_arrow_size: u8,
    wrap: bool,
}
impl From<&AnnotationSettings> for MarkOptions {
    fn from(a: &AnnotationSettings) -> Self {
        Self {
            line: LineStyle::default(),
            effect: EffectStyle::default(),
            smooth: a.smooth_brush,
            join: match a.polyline_join {
                0 => LineJoin::Bevel,
                1 => LineJoin::Miter,
                _ => LineJoin::Round,
            },
            cap: match a.polyline_cap {
                0 => LineCap::Butt,
                2 => LineCap::Square,
                _ => LineCap::Round,
            },
            foreground: if a.number_foreground_uses_default {
                None
            } else {
                a.number_foreground_color.map(argb)
            },
            number_text_size: a.number_text_size,
            number_arrow_size: a.number_arrow_size,
            wrap: a.text_wrap_mode == 0,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Mark {
    pub options: MarkOptions,
    pub tool: Tool,
    pub points: Vec<Pos2>,
    pub width: f32,
    pub color: Color32,
    pub fill: bool,
    pub text: String,
}

impl Mark {
    pub(super) fn point_line(&self) -> bool {
        matches!(self.tool, Tool::Line | Tool::Arrow)
            || self.tool == Tool::Marker && !self.options.effect.rectangle
    }

    pub(super) fn style(&self) -> Style {
        Style {
            color: self.color,
            width: self.width,
            fill: self.fill,
            line: self.options.line,
            effect: self.options.effect,
        }
    }

    pub(super) fn selection_bounds(&self) -> Rect {
        let bounds = Rect::from_points(&self.points);
        match self.tool {
            Tool::Text => {
                let width = self
                    .text
                    .lines()
                    .map(|line| line.chars().count())
                    .max()
                    .unwrap_or(1);
                Rect::from_min_size(
                    bounds.min,
                    vec2(width as f32, self.text.lines().count().max(1) as f32) * self.font_size(),
                )
            }
            Tool::Number => bounds.union(Rect::from_center_size(
                self.points[0],
                Vec2::splat(self.font_size() + 8.),
            )),
            _ if self.freehand()
                || matches!(
                    self.tool,
                    Tool::Line | Tool::Polyline | Tool::Arrow | Tool::Marker
                ) =>
            {
                bounds.expand(self.stroke_width() * 0.5)
            }
            _ => bounds,
        }
    }

    pub fn end(&self) -> Pos2 {
        *self.points.last().unwrap()
    }
    pub fn update(&mut self, mut p: Pos2, shift: bool, clip: Rect) {
        let anchor = self.points[0];
        if shift {
            let d = p - anchor;
            if matches!(self.tool, Tool::Rectangle | Tool::Ellipse) {
                p = anchor + d.x.abs().min(d.y.abs()) * vec2(d.x.signum(), d.y.signum());
            } else if self.point_line() {
                let step = std::f32::consts::FRAC_PI_4;
                p = anchor + Vec2::angled((d.angle() / step).round() * step) * d.length();
            }
        }
        p = clip.clamp(p);
        if self.freehand() {
            if self.end().distance(p) >= 0.75 {
                self.points.push(p);
            }
        } else if self.points.len() == 1 {
            self.points.push(p);
        } else {
            *self.points.last_mut().unwrap() = p;
        }
    }
    fn curve(&self, t: f32) -> Pos2 {
        let [a, c, b] = [self.points[0], self.points[1], self.points[2]];
        a.lerp(c, t).lerp(c.lerp(b, t), t)
    }
    fn number_ink(&self) -> Color32 {
        self.options.foreground.unwrap_or_else(|| {
            let [r, g, b, _] = self.color.to_srgba_unmultiplied();
            if 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b) > 150000 {
                Color32::BLACK
            } else {
                Color32::WHITE
            }
        })
    }
    pub(super) fn number_arrow(&self) -> bool {
        self.tool == Tool::Number && self.points[0].distance(self.end()) > self.font_size()
    }
    pub fn near(&self, p: Pos2) -> bool {
        let r = Rect::from_points(&self.points);
        let tolerance = (self.stroke_width() * 0.5 + 5.).max(10.);
        if self.points.len() == 1 && p.distance(self.points[0]) <= tolerance {
            return true;
        }
        match self.tool {
            Tool::Text | Tool::Watermark => Rect::from_min_size(
                r.min,
                vec2(self.text.chars().count() as f32, 1.) * self.font_size(),
            )
            .expand(5.)
            .contains(p),
            Tool::Number if self.points[0].distance(p) < self.font_size() => true,
            Tool::Arrow | Tool::Line if self.points.len() == 3 => {
                if !r.expand(tolerance).contains(p) {
                    return false;
                }
                let n = ((self.points[0].distance(self.points[1])
                    + self.points[1].distance(self.end()))
                    / tolerance)
                    .ceil()
                    .max(1.) as usize;
                (0..=n).any(|i| self.curve(i as f32 / n as f32).distance(p) < tolerance)
            }
            Tool::Marker | Tool::Eraser if self.options.effect.rectangle => {
                r.expand(tolerance).contains(p)
            }
            tool if self.freehand()
                || matches!(
                    tool,
                    Tool::Marker | Tool::Line | Tool::Arrow | Tool::Polyline | Tool::Number
                ) =>
            {
                let curved;
                let points = if tool == Tool::Polyline
                    && self.options.line.curved
                    && self.points.len() > 2
                {
                    curved = strokes::spline(&self.points, 1.);
                    &curved
                } else {
                    &self.points
                };
                points.windows(2).any(|pair| {
                    let d = pair[1] - pair[0];
                    let t = ((p - pair[0]).dot(d) / d.length_sq().max(0.01)).clamp(0., 1.);
                    p.distance(pair[0] + t * d) < tolerance
                })
            }
            Tool::Rectangle if !self.fill => {
                r.expand(tolerance).contains(p) && !r.shrink(tolerance).contains(p)
            }
            _ => r.expand(tolerance).contains(p),
        }
    }
    fn font_size(&self) -> f32 {
        let size = 12. + self.width * 3.;
        match self.tool {
            Tool::Number => size * size_factor(self.options.number_text_size),
            Tool::Arrow => 18.,
            _ => size,
        }
    }
    fn has_text(&self) -> bool {
        matches!(self.tool, Tool::Text | Tool::Watermark | Tool::Number)
            || self.tool == Tool::Arrow && !self.text.is_empty()
    }
    fn stroke_width(&self) -> f32 {
        match self.tool {
            Tool::Marker => self.width * 4. + 5.,
            Tool::Eraser => self.width * 4. + 5.,
            Tool::Mosaic | Tool::Blur | Tool::SmartErase if self.options.effect.brush => {
                self.options.effect.thickness
            }
            Tool::Number => self.width * size_factor(self.options.number_arrow_size),
            _ => self.width,
        }
    }
    fn styled_path(&self) -> bool {
        let style = self.options.line;
        self.points.len() > 1
            && match self.tool {
                Tool::Arrow | Tool::Line | Tool::Polyline => true,
                Tool::Rectangle => style.radius > 0. || style.pattern != 1,
                Tool::Ellipse | Tool::Pen => style.pattern != 1,
                _ => false,
            }
    }
    pub fn preview(&self, painter: &Painter, transform: egui::emath::RectTransform) {
        let scale = transform.scale().x;
        let pts: Vec<_> = self
            .points
            .iter()
            .map(|p| transform.transform_pos(*p))
            .collect();
        let rect = Rect::from_points(&pts);
        let mut color = self.color;
        if self.tool == Tool::Marker {
            color = color.gamma_multiply(if self.options.effect.translucent {
                self.options.effect.opacity
            } else {
                0.55
            });
        }
        let stroke = Stroke::new(self.stroke_width() * scale, color);
        if self.preview_effect(painter, &pts, rect, stroke, transform) {
            return;
        }
        if self.styled_path() {
            let style = self.options.line;
            if self.tool == Tool::Arrow && !self.text.is_empty() {
                painter.text(
                    pts[0],
                    Align2::LEFT_BOTTOM,
                    &self.text,
                    FontId::proportional(self.font_size() * scale),
                    color,
                );
            }
            style.preview(painter, self.tool, pts, stroke, self.fill, scale);
            return;
        }
        let fill = if self.fill {
            color
        } else {
            Color32::TRANSPARENT
        };
        match self.tool {
            Tool::Rectangle => {
                painter.rect(
                    rect,
                    0.,
                    fill,
                    if self.fill { Stroke::NONE } else { stroke },
                    StrokeKind::Middle,
                );
            }
            Tool::Ellipse => {
                if self.fill {
                    painter.add(Shape::ellipse_filled(
                        rect.center(),
                        rect.size() * 0.5,
                        fill,
                    ));
                } else {
                    painter.add(Shape::ellipse_stroke(
                        rect.center(),
                        rect.size() * 0.5,
                        stroke,
                    ));
                }
            }
            Tool::Number => {
                if self.number_arrow() {
                    self.options.line.preview(
                        painter,
                        Tool::Arrow,
                        pts.clone(),
                        stroke,
                        false,
                        scale,
                    );
                }
                let text = painter.layout_no_wrap(
                    self.text.clone(),
                    FontId::proportional(self.font_size() * scale),
                    self.number_ink(),
                );
                painter.circle_filled(pts[0], text.size().max_elem() * 0.5 + 4. * scale, color);
                painter.galley(pts[0] - text.size() * 0.5, text, self.number_ink());
            }
            Tool::Text | Tool::Watermark => {
                painter.text(
                    pts[0],
                    Align2::LEFT_TOP,
                    &self.text,
                    FontId::proportional(self.font_size() * scale),
                    color,
                );
            }
            Tool::Arrow | Tool::Pen | Tool::Line | Tool::Polyline | Tool::Marker | Tool::Eraser => {
                let stroke = if self.tool == Tool::Eraser {
                    Stroke::new(stroke.width, Color32::from_white_alpha(100))
                } else {
                    stroke
                };
                if pts.len() == 1 {
                    painter.circle_filled(pts[0], stroke.width * 0.5, stroke.color);
                } else {
                    painter.add(Shape::line(pts, stroke));
                }
            }
            _ => {
                painter.rect(
                    rect,
                    0.,
                    Color32::from_black_alpha(90),
                    Stroke::new(1., Color32::WHITE),
                    StrokeKind::Inside,
                );
            }
        }
    }

    fn render(
        &self,
        text: Option<&mut PreparedText>,
        origin: Pos2,
        img: &mut RgbaImage,
        original: &RgbaImage,
    ) {
        let pts: Vec<_> = self.points.iter().map(|&p| p - origin.to_vec2()).collect();
        let (w, h) = img.dimensions();
        let bounds = Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32));
        let area = self
            .effect_bounds()
            .translate(-origin.to_vec2())
            .intersect(bounds)
            .round();
        let mut paint = Paint::default();
        let [r, g, b, a] = self.color.to_srgba_unmultiplied();
        paint.set_color_rgba8(
            r,
            g,
            b,
            if self.tool == Tool::Marker && self.options.effect.translucent {
                (a as f32 * self.options.effect.opacity).round() as u8
            } else {
                a
            },
        );
        if self.tool == Tool::Marker && !self.options.effect.translucent {
            paint.blend_mode = tiny_skia::BlendMode::Multiply;
        }
        if self.tool == Tool::Spotlight {
            self.spotlight(img, pts, paint);
            return;
        }
        if matches!(
            self.tool,
            Tool::Mosaic | Tool::Blur | Tool::Magnify | Tool::SmartErase
        ) {
            if area.is_positive() {
                if self.pixel_brush() {
                    self.apply_brush(img, area, pts);
                } else {
                    effect(img, area, self.tool, self.width);
                }
            }
            return;
        }
        if self.has_text() && self.tool != Tool::Arrow {
            let is_number = self.tool == Tool::Number;
            let text = draw_text(
                text.unwrap(),
                if is_number {
                    self.number_ink()
                } else {
                    self.color
                },
                (w, h),
            );
            if self.tool == Tool::Watermark {
                let mut text = text;
                for p in text.pixels_mut() {
                    p[3] /= 3;
                }
                for (row, y) in (0..h).step_by((text.height() + 80) as usize).enumerate() {
                    let step = text.width() + 80;
                    for x in (0..w).step_by(step as usize) {
                        imageops::overlay(
                            img,
                            &text,
                            (x + if row % 2 == 0 { 0 } else { step / 2 }) as i64,
                            y as i64,
                        );
                    }
                }
            } else {
                let mut pos = pts[0];
                if is_number {
                    if self.number_arrow() {
                        let mut leader = self.clone();
                        leader.tool = Tool::Arrow;
                        leader.text.clear();
                        leader.width = self.stroke_width();
                        leader.render(None, origin, img, original);
                    }
                    let radius = 0.5 * (text.width().max(text.height()) as f32) + 4.;
                    if let Some(disc) = PathBuilder::from_circle(pos.x, pos.y, radius) {
                        PixmapMut::from_bytes(img, w, h).unwrap().fill_path(
                            &disc,
                            &paint,
                            FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
                    }
                    pos -= vec2(text.width() as f32, text.height() as f32) * 0.5;
                }
                imageops::overlay(img, &text, pos.x.round() as i64, pos.y.round() as i64);
            }
            return;
        }
        let mut path = PathBuilder::new();
        let p = pts[0];
        let dot = pts.len() == 1 || pts.iter().all(|v| *v == p);
        if !dot && self.styled_path() {
            self.options.line.render(
                &mut PixmapMut::from_bytes(img, w, h).unwrap(),
                &paint,
                self.tool,
                pts,
                self.stroke_width(),
                self.fill,
                self.options,
            );
            if self.tool == Tool::Arrow && !self.text.is_empty() {
                let label = draw_text(text.unwrap(), self.color, (w, h));
                imageops::overlay(
                    img,
                    &label,
                    p.x.round() as i64,
                    p.y.round() as i64 - i64::from(label.height()),
                );
            }
            return;
        }
        let block =
            matches!(self.tool, Tool::Marker | Tool::Eraser) && self.options.effect.rectangle;
        if block {
            if let Some(rect) =
                tiny_skia::Rect::from_xywh(area.min.x, area.min.y, area.width(), area.height())
            {
                path.push_rect(rect);
            }
        } else if dot {
            path.push_circle(p.x, p.y, self.stroke_width() * 0.5);
        } else if matches!(self.tool, Tool::Rectangle | Tool::Ellipse) {
            let rect = Rect::from_points(&pts);
            if let Some(rect) =
                tiny_skia::Rect::from_xywh(rect.min.x, rect.min.y, rect.width(), rect.height())
            {
                if self.tool == Tool::Ellipse {
                    path.push_oval(rect);
                } else {
                    path.push_rect(rect);
                }
            }
        } else {
            path.move_to(p.x, p.y);
            if self.tool == Tool::Pen && self.options.smooth && pts.len() > 2 {
                for pair in pts[1..].windows(2) {
                    let mid = pair[0].lerp(pair[1], 0.5);
                    path.quad_to(pair[0].x, pair[0].y, mid.x, mid.y);
                }
                let end = pts.last().unwrap();
                path.line_to(end.x, end.y);
            } else {
                for pt in pts.iter().skip(1) {
                    path.line_to(pt.x, pt.y);
                }
            }
        }
        let Some(path) = path.finish() else {
            return;
        };
        let stroke = tiny_skia::Stroke {
            width: self.stroke_width(),
            line_cap: if matches!(self.tool, Tool::Line | Tool::Polyline) {
                self.options.cap
            } else {
                LineCap::Round
            },
            line_join: if self.tool == Tool::Polyline {
                self.options.join
            } else {
                LineJoin::Round
            },
            ..Default::default()
        };
        let mut canvas = PixmapMut::from_bytes(img, w, h).unwrap();
        if self.tool == Tool::Eraser {
            // Sample the frozen source in place. The shader maps crop-local
            // pixels back to the desktop with the inverse of this translation.
            paint.shader = tiny_skia::Pattern::new(
                tiny_skia::PixmapRef::from_bytes(original, original.width(), original.height())
                    .unwrap(),
                tiny_skia::SpreadMode::Pad,
                tiny_skia::FilterQuality::Nearest,
                1.,
                Transform::from_translate(-origin.x, -origin.y),
            );
            paint.blend_mode = tiny_skia::BlendMode::Source;
        }
        if dot || block || (self.fill && matches!(self.tool, Tool::Rectangle | Tool::Ellipse)) {
            canvas.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        } else {
            canvas.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
        if self.tool == Tool::Arrow && !self.text.is_empty() {
            let label = draw_text(text.unwrap(), self.color, (w, h));
            imageops::overlay(
                img,
                &label,
                p.x.round() as i64,
                p.y.round() as i64 - i64::from(label.height()),
            );
        }
    }
}

fn size_factor(level: u8) -> f32 {
    match level {
        1 => 0.8,
        2 => 0.6,
        _ => 1.,
    }
}

fn effect(img: &mut RgbaImage, area: Rect, tool: Tool, width: f32) {
    let [x, y, w, h] = region(area).map(|v| v as u32);
    match tool {
        Tool::SmartErase => {
            let left = x.saturating_sub(1);
            let right = (x + w).min(img.width() - 1);
            let top = y.saturating_sub(1);
            let bottom = (y + h).min(img.height() - 1);
            let before = imageops::crop_imm(img, left, top, right - left + 1, bottom - top + 1);
            let before = before.to_image();
            for py in y..y + h {
                for px in x..x + w {
                    let dx = px - left;
                    let dy = py - top;
                    let a = before.get_pixel(0, dy);
                    let b = before.get_pixel(right - left, dy);
                    let c = before.get_pixel(dx, 0);
                    let d = before.get_pixel(dx, bottom - top);
                    let u = (dx as f32) / (right - left).max(1) as f32;
                    let v = (dy as f32) / (bottom - top).max(1) as f32;
                    let weight = w as f32 / (w + h) as f32;
                    let out = std::array::from_fn(|k| {
                        ((a[k] as f32 * (1. - u) + b[k] as f32 * u) * (1. - weight)
                            + (c[k] as f32 * (1. - v) + d[k] as f32 * v) * weight)
                            .round() as u8
                    });
                    img.put_pixel(px, py, Rgba(out));
                }
            }
        }
        Tool::Mosaic => {
            let cell = (width * 3.).round().max(2.) as u32;
            for row in (y..y + h).step_by(cell as usize) {
                for col in (x..x + w).step_by(cell as usize) {
                    let right = (col + cell).min(x + w);
                    let bottom = (row + cell).min(y + h);
                    let mut sum = [0u32; 4];
                    for j in row..bottom {
                        for i in col..right {
                            for (k, ch) in img.get_pixel(i, j).0.iter().enumerate() {
                                sum[k] += *ch as u32;
                            }
                        }
                    }
                    let avg = Rgba(sum.map(|s| (s / ((right - col) * (bottom - row))) as u8));
                    for j in row..bottom {
                        for i in col..right {
                            img.put_pixel(i, j, avg);
                        }
                    }
                }
            }
        }
        Tool::Magnify => {
            let factor = width.clamp(1.1, 10.);
            let [sw, sh] = [w, h].map(|n| ((n as f32 / factor).round() as u32).max(1));
            let zoom = imageops::crop_imm(img, x + (w - sw) / 2, y + (h - sh) / 2, sw, sh);
            let enlarged = imageops::resize(&*zoom, w, h, imageops::FilterType::Triangle);
            imageops::replace(img, &enlarged, x.into(), y.into());
        }
        Tool::Blur => {
            let crop = imageops::crop_imm(img, x, y, w, h).to_image();
            let blurred = imageops::fast_blur(&crop, width * 1.6);
            imageops::replace(img, &blurred, x.into(), y.into());
        }
        _ => {}
    }
}

struct PreparedText {
    ppp: f32,
    atlas: egui::ColorImage,
    layouts: std::vec::IntoIter<std::sync::Arc<egui::Galley>>,
}

impl PreparedText {
    fn prepare<'a>(
        ctx: &Context,
        marks: impl Iterator<Item = &'a Mark>,
        selection: Rect,
    ) -> Option<Self> {
        let mut labels = marks.filter(|m| m.has_text()).peekable();
        labels.peek()?;
        let ppp = ctx.pixels_per_point();
        // egui copies the whole atlas on image(). Lay out all labels before
        // reading it, then share one snapshot across text, numbers and watermarks.
        Some(ctx.fonts_mut(|fonts| {
            let layouts = labels
                .map(|m| {
                    let width = if m.tool == Tool::Text && m.options.wrap {
                        (selection.right() - m.points[0].x).max(m.font_size()) / ppp
                    } else {
                        f32::INFINITY
                    };
                    fonts.layout(
                        m.text.clone(),
                        FontId::proportional(m.font_size() / ppp),
                        m.color,
                        width,
                    )
                })
                .collect::<Vec<_>>()
                .into_iter();
            Self {
                ppp,
                atlas: fonts.image(),
                layouts,
            }
        }))
    }
}

fn draw_text(prepared: &mut PreparedText, color: Color32, limit: (u32, u32)) -> RgbaImage {
    let ppp = prepared.ppp;
    let atlas = &prepared.atlas;
    let layout = prepared.layouts.next().unwrap();
    let mut img = RgbaImage::new(
        (layout.size().x * ppp).ceil().clamp(1., limit.0 as f32) as u32,
        (layout.size().y * ppp).ceil().clamp(1., limit.1 as f32) as u32,
    );
    for row in &layout.rows {
        for glyph in &row.glyphs {
            let uv = glyph.uv_rect;
            let p = (row.pos + glyph.pos.to_vec2() + uv.offset).to_vec2() * ppp;
            for y in uv.min[1]..uv.max[1] {
                for x in uv.min[0]..uv.max[0] {
                    let px = (p.x.round() as i32 + i32::from(x - uv.min[0])) as u32;
                    let py = (p.y.round() as i32 + i32::from(y - uv.min[1])) as u32;
                    if let Some(pixel) = img.get_pixel_mut_checked(px, py) {
                        let alpha = atlas[(x as usize, y as usize)];
                        let rgba = if glyph.is_color {
                            alpha.to_srgba_unmultiplied()
                        } else {
                            [color.r(), color.g(), color.b(), alpha.a()]
                        };
                        pixel.blend(&Rgba(rgba));
                    }
                }
            }
        }
    }
    img
}

pub(super) fn crop(original: &RgbaImage, selection: Rect) -> RgbaImage {
    let [x, y, w, h] = region(selection).map(|v| v as u32);
    imageops::crop_imm(original, x, y, w, h).to_image()
}

// Comparing SDR colors alone cannot detect white paint over clipped HDR
// highlights. Retain a compact coverage mask for ordinary painted marks.
#[cfg(not(target_os = "linux"))]
pub(crate) fn paint_coverage(
    ctx: &Context,
    original: &RgbaImage,
    selection: Rect,
    marks: &[Mark],
) -> Option<Vec<bool>> {
    let mut paint = marks
        .iter()
        .filter(|m| {
            m.pixel_brush()
                || !matches!(
                    m.tool,
                    Tool::Mosaic
                        | Tool::Blur
                        | Tool::SmartErase
                        | Tool::Magnify
                        | Tool::Spotlight
                        | Tool::Eraser
                )
        })
        .peekable();
    paint.peek()?;
    let [_, _, w, h] = region(selection);
    let mut overlay = RgbaImage::new(w as u32, h as u32);
    let mut text = PreparedText::prepare(ctx, marks.iter(), selection);
    for mark in paint {
        if mark.pixel_brush() {
            if let Some(path) = mark.brush_path(&mark.points) {
                let mut ink = Paint::default();
                ink.anti_alias = false;
                PixmapMut::from_bytes(&mut overlay, w as u32, h as u32)
                    .unwrap()
                    .fill_path(
                        &path,
                        &ink,
                        FillRule::Winding,
                        Transform::from_translate(-selection.min.x, -selection.min.y),
                        None,
                    );
            }
        } else {
            mark.render(text.as_mut(), selection.min, &mut overlay, original);
        }
    }
    Some(overlay.pixels().map(|pixel| pixel[3] != 0).collect())
}

pub(crate) fn render(
    ctx: &Context,
    original: &RgbaImage,
    selection: Rect,
    marks: &[Mark],
) -> RgbaImage {
    render_marks(ctx, original, selection, marks, None)
}

pub(super) fn render_marks(
    ctx: &Context,
    original: &RgbaImage,
    selection: Rect,
    marks: &[Mark],
    omit: Option<usize>,
) -> RgbaImage {
    let mut image = crop(original, selection);
    let marks = marks
        .iter()
        .enumerate()
        .filter_map(|(index, mark)| (Some(index) != omit).then_some(mark));
    let mut text = PreparedText::prepare(ctx, marks.clone(), selection);
    for mark in marks {
        mark.render(text.as_mut(), selection.min, &mut image, original);
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;
    #[test]
    fn redaction_only_changes_selection() {
        let mut image = RgbaImage::from_fn(5, 4, |x, y| Rgba([x as u8 * 40, y as u8, 0, 255]));
        let area = Rect::from_min_max(pos2(1., 1.), pos2(4., 3.));
        effect(&mut image, area, Tool::Mosaic, 3.);
        assert_eq!(image.get_pixel(1, 1).0, [80, 1, 0, 255]);
        assert_eq!(image.get_pixel(3, 2).0, [80, 1, 0, 255]);
        assert_eq!(image.get_pixel(4, 2).0, [160, 2, 0, 255]);
    }
    #[test]
    fn erasing_restores_only_target_pixels() {
        let original = RgbaImage::from_fn(60, 60, |x, y| Rgba([x as u8, y as u8, 0, 255]));
        let area = Rect::from_min_max(pos2(10., 10.), pos2(50., 50.));
        let pen = Mark {
            options: MarkOptions::from(&AnnotationSettings::default()),
            tool: Tool::Line,
            points: vec![pos2(11., 30.), pos2(48., 30.)],
            width: 4.,
            color: Color32::RED,
            fill: false,
            text: String::new(),
        };
        let eraser = Mark {
            tool: Tool::Eraser,
            points: vec![pos2(30., 30.)],
            ..pen.clone()
        };
        let result = render(&Context::default(), &original, area, &[pen, eraser]);
        assert_eq!(result.get_pixel(20, 20).0, [30, 30, 0, 255]);
        assert_eq!(result.get_pixel(3, 20).0, [255, 0, 0, 255]);
    }
}
