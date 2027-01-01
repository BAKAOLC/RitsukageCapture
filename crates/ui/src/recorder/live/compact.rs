use super::*;
use crate::selection::{
    atlas,
    ink::{tool_name, Styles},
    palette::{canonical, order, variants, COLUMNS},
    uv,
};
use ritsukage_settings_core::AnnotationSettings;

pub(super) struct Compact {
    icons: TextureHandle,
    choices: [Tool; COLUMNS.len()],
    styles: Styles,
    watermark: String,
    first_number: usize,
    foreground: Option<Color32>,
}

fn color(argb: u32) -> Color32 {
    let [a, r, g, b] = argb.to_be_bytes();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

impl Compact {
    fn new(ctx: &Context, settings: &AnnotationSettings) -> Self {
        Self {
            icons: atlas(ctx),
            choices: COLUMNS.map(|column| column[0]),
            styles: Styles::from_preferences(settings),
            watermark: settings
                .tool_styles
                .get("Watermark")
                .and_then(|entry| entry.properties["WatermarkText"].as_str())
                .unwrap_or_default()
                .into(),
            first_number: usize::from(!settings.number_starts_at_zero),
            foreground: if settings.number_foreground_uses_default {
                None
            } else {
                settings.number_foreground_color.map(color)
            },
        }
    }
}

pub(super) fn shortcut(i: &egui::InputState) -> Option<Tool> {
    [
        (Key::Num1, Tool::Rectangle),
        (Key::Num2, Tool::Polyline),
        (Key::Num3, Tool::Arrow),
        (Key::Num4, Tool::Number),
        (Key::Num5, Tool::Pen),
        (Key::Num6, Tool::Marker),
        (Key::Num7, Tool::Mosaic),
        (Key::Num8, Tool::Text),
        (Key::Num9, Tool::Eraser),
        (Key::Num0, Tool::Spotlight),
    ]
    .into_iter()
    .find_map(|(key, tool)| i.key_pressed(key).then_some(tool))
}

impl Mark {
    fn badge(
        pos: Pos2,
        number: usize,
        size: f32,
        color: Color32,
        foreground: Option<Color32>,
    ) -> Result<Self, String> {
        let ink = foreground.unwrap_or_else(|| {
            if color.intensity() < 0.56 {
                Color32::WHITE
            } else {
                Color32::BLACK
            }
        });
        let label = Self::text(Pos2::ZERO, &number.to_string(), size, ink)?;
        let Content::Text(text) = label.content else {
            unreachable!()
        };
        let diameter = text.width().max(text.height()) + 8;
        let radius = diameter as f32 * 0.5;
        let mut badge = Pixmap::new(diameter, diameter).unwrap();
        let mut paint = Paint::default();
        let [r, g, b, a] = color.to_srgba_unmultiplied();
        paint.set_color_rgba8(r, g, b, a);
        let path = PathBuilder::from_circle(radius, radius, radius).unwrap();
        badge.fill_path(
            &path,
            &paint,
            tiny_skia::FillRule::Winding,
            Transform::identity(),
            None,
        );
        badge.draw_pixmap(
            ((diameter - text.width()) / 2) as i32,
            ((diameter - text.height()) / 2) as i32,
            text.as_ref(),
            &Default::default(),
            Transform::identity(),
            None,
        );
        Ok(Self {
            area: Rect::from_center_size(pos, Vec2::splat(diameter as f32)),
            content: Content::Number(number, badge),
        })
    }

    fn covers(&self, point: Pos2) -> bool {
        if !self.area.contains(point) {
            return false;
        }
        let mut sample = Pixmap::new(5, 5).unwrap();
        self.draw(&mut sample, point - Vec2::splat(2.));
        sample.pixels().iter().any(|p| p.alpha() > 0)
    }
}

impl Live {
    pub(super) fn compact_press(&mut self, point: Pos2, scale: f32, shift: bool) {
        let prefs = self.compact.as_ref().unwrap();
        let style = prefs.styles[self.tool];
        let area = Rect::from_min_size(
            Pos2::ZERO,
            vec2(self.canvas.size[0] as f32, self.canvas.size[1] as f32),
        );
        let edits = &self.canvas.history[..self.canvas.cursor];
        let mark = match self.tool {
            Tool::DeleteStroke => {
                let hit = visible_marks(edits)
                    .rev()
                    .find_map(|(index, mark)| mark.covers(point).then_some(index));
                if let Some(index) = hit {
                    self.canvas.push(Edit::Remove(index));
                }
                return;
            }
            Tool::Number => {
                let number = visible_marks(edits)
                    .rev()
                    .find_map(|(_, mark)| match &mark.content {
                        Content::Number(value, _) => Some(value + 1),
                        _ => None,
                    })
                    .unwrap_or(prefs.first_number);
                Mark::badge(
                    point,
                    number,
                    (style.width * 3. + 12.) * scale,
                    style.color,
                    prefs.foreground,
                )
            }
            Tool::Text | Tool::Watermark => {
                let text = if self.tool == Tool::Watermark {
                    &prefs.watermark
                } else {
                    &self.text
                };
                if text.trim().is_empty() {
                    self.error = Some(tr!(enter_text_first).into());
                    return;
                }
                Mark::text(point, text, (style.width * 3. + 12.) * scale, style.color).map(
                    |mut mark| {
                        if self.tool == Tool::Watermark {
                            let Content::Text(bitmap) = mark.content else {
                                unreachable!()
                            };
                            mark.area = area;
                            mark.content = Content::Watermark(bitmap);
                        }
                        mark
                    },
                )
            }
            Tool::Polyline if self.canvas.draft.is_some() => {
                let draft = self.canvas.draft.as_mut().unwrap();
                draft.extend(point, shift);
                let end = *draft.points.last().unwrap();
                draft.points.push(end);
                self.canvas.dirty = true;
                return;
            }
            _ => {
                let width = match self.tool {
                    Tool::Spotlight => style.width,
                    Tool::Marker | Tool::Eraser => (style.width + 1.25) * scale,
                    _ => style.width * scale,
                };
                self.canvas.draft = Some(Draft {
                    tool: self.tool,
                    color: style.color,
                    width,
                    points: vec![point],
                    rendered_points: 0,
                    fill: matches!(self.tool, Tool::Rectangle | Tool::Ellipse) && style.fill,
                    size: self.canvas.size,
                });
                self.canvas.dirty = true;
                return;
            }
        };
        match mark {
            Ok(mark) => self.canvas.push(Edit::Add(mark)),
            Err(error) => self.error = Some(error),
        }
    }

    pub(super) fn choose_tool(&mut self, tool: Tool) -> bool {
        if matches!(tool, Tool::Mosaic | Tool::Magnify) {
            self.error = Some(tr!(recording_tool_unavailable).into());
            return false;
        }
        let compact = self.compact.as_mut().unwrap();
        if let Some(index) = COLUMNS
            .iter()
            .position(|col| col.contains(&canonical(tool)))
        {
            compact.choices[index] = tool;
        }
        self.tool = tool;
        self.error = None;
        true
    }

    pub(in crate::recorder) fn take_notice(&mut self) -> Option<String> {
        self.error.take()
    }

    pub(in crate::recorder) fn compact_strip(
        &mut self,
        ui: &mut Ui,
        drawing: &mut bool,
        settings: &AnnotationSettings,
        wheel: bool,
    ) -> Option<egui::Response> {
        self.compact
            .get_or_insert_with(|| Box::new(Compact::new(ui.ctx(), settings)));
        if ui.is_enabled() {
            let select = ui.input(|i| {
                (i.modifiers.shift && !i.modifiers.command)
                    .then(|| shortcut(i))
                    .flatten()
            });
            if let Some(tool) = select {
                self.canvas.commit();
                if self.choose_tool(tool) {
                    *drawing = true;
                }
            }
        }
        let mut property = None;
        ui.spacing_mut().interact_size = vec2(22., 28.);
        ui.spacing_mut().button_padding = Vec2::splat(1.);
        for index in order::<{ COLUMNS.len() }>(&settings.tool_order) {
            let compact = self.compact.as_ref().unwrap();
            let tool = compact.choices[index];
            let group = COLUMNS[index];
            let (cell, name, shortcut) = tool.info();
            let selected = *drawing && self.tool == tool;
            let has_menu = group.len() > 1;
            let width = if has_menu { 32. } else { 24. };
            let (rect, hit) = ui.allocate_exact_size(vec2(width, 28.), Sense::click());
            if selected || hit.hovered() {
                ui.painter().rect_filled(
                    rect,
                    4.,
                    if selected {
                        ui.visuals().hyperlink_color.gamma_multiply(0.14)
                    } else {
                        ui.visuals().widgets.hovered.weak_bg_fill
                    },
                );
            }
            let tint = if tool == Tool::Mosaic {
                ui.visuals().weak_text_color()
            } else if hit.hovered() || selected {
                ui.visuals().hyperlink_color
            } else {
                ui.visuals().text_color()
            };
            let icon = Rect::from_center_size(rect.left_center() + vec2(12., 0.), Vec2::splat(18.));
            ui.painter().image(compact.icons.id(), icon, uv(cell), tint);
            if has_menu {
                let p = rect.right_center() - vec2(5., 0.);
                ui.painter().add(egui::Shape::line(
                    vec![p - vec2(3., 1.5), p + vec2(0., 1.5), p + vec2(3., -1.5)],
                    (1.3, tint),
                ));
            }
            hit.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name)
            });
            let hit = hit.on_hover_text(format!("{name}    {shortcut}"));
            if has_menu && wheel && hit.hovered() {
                let delta = ui.input(|i| {
                    i.events.iter().find_map(|event| match event {
                        Event::MouseWheel { delta, .. } if delta.y != 0. => Some(delta.y),
                        _ => None,
                    })
                });
                if let Some(delta) = delta {
                    let current = group.iter().position(|&t| t == canonical(tool)).unwrap();
                    let step = if delta > 0. { group.len() - 1 } else { 1 };
                    let next = (1..=group.len())
                        .map(|n| group[(current + n * step) % group.len()])
                        .find(|&candidate| candidate != Tool::Magnify)
                        .unwrap();
                    if selected {
                        self.canvas.commit();
                        self.choose_tool(next);
                    } else {
                        self.compact.as_mut().unwrap().choices[index] = next;
                    }
                }
            }
            let menu = hit.secondary_clicked()
                || (has_menu
                    && hit.clicked()
                    && hit
                        .interact_pointer_pos()
                        .is_some_and(|p| p.x > rect.right() - 10.));
            if hit.clicked() || menu {
                self.canvas.commit();
                if self.choose_tool(tool) {
                    *drawing = !selected || menu;
                }
            }
            if *drawing && self.tool == tool && (hit.hovered() || menu) {
                property = Some(hit);
            }
        }
        for (redo, icon, tip, available) in [
            (
                false,
                Icon::Undo,
                tr!(pin_undo_shortcut),
                self.canvas.cursor > 0,
            ),
            (
                true,
                Icon::Redo,
                tr!(recording_annotation_redo_shortcut),
                self.canvas.cursor < self.canvas.history.len(),
            ),
        ] {
            if icon
                .show(ui, "", false, available)
                .on_hover_text(tip)
                .clicked()
            {
                self.canvas.move_history(redo);
            }
        }
        if Icon::Delete
            .show(ui, "", false, !self.canvas.tiles.is_empty())
            .on_hover_text(tr!(clear_annotations))
            .clicked()
        {
            self.canvas.push(Edit::Clear);
        }
        property
    }

    pub(in crate::recorder) fn compact_properties(
        &mut self,
        ui: &mut Ui,
        settings: &mut AnnotationSettings,
        picker: &mut bool,
    ) {
        let group = COLUMNS
            .iter()
            .find(|g| g.contains(&canonical(self.tool)))
            .unwrap();
        let mut changed = false;
        ui.horizontal(|ui| {
            for &tool in *group {
                let choices = variants(tool);
                let tools = if choices.is_empty() {
                    std::slice::from_ref(&tool)
                } else {
                    choices
                };
                for &choice in tools {
                    let (index, label, _) = choice.info();
                    let icons = self.compact.as_ref().unwrap().icons.id();
                    let icon = egui::Image::new((icons, Vec2::splat(18.))).uv(uv(index));
                    if ui
                        .add(
                            egui::Button::image(icon)
                                .image_tint_follows_text_color(true)
                                .selected(choice == self.tool),
                        )
                        .on_hover_text(label)
                        .clicked()
                    {
                        self.canvas.commit();
                        self.choose_tool(choice);
                        *picker = false;
                    }
                }
            }
            if matches!(self.tool, Tool::Rectangle | Tool::Ellipse) {
                let filled = &mut self.compact.as_mut().unwrap().styles[self.tool].fill;
                changed |= ui.checkbox(filled, tr!(fill)).changed();
            }
        });
        if self.tool == Tool::DeleteStroke {
            return;
        }
        let compact = self.compact.as_mut().unwrap();
        let tool = canonical(self.tool);
        let key = match tool {
            Tool::Rectangle => "Geometry",
            Tool::Polyline => "BrokenLine",
            Tool::Marker => "Marker",
            _ => tool_name(tool),
        };
        let style = &mut compact.styles[tool];
        let original = *style;
        if !matches!(tool, Tool::Eraser | Tool::Spotlight) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.;
                for &value in settings.color_palette.iter().take(8) {
                    let color = color(value);
                    let (rect, hit) = ui.allocate_exact_size(Vec2::splat(21.), Sense::click());
                    if hit.clicked() {
                        style.color = color;
                    }
                    ui.painter().circle(
                        rect.center(),
                        7.,
                        color,
                        ui.visuals().widgets.noninteractive.bg_stroke,
                    );
                    if style.color == color || hit.hovered() {
                        ui.painter().circle_stroke(
                            rect.center(),
                            9.5,
                            (1.5, ui.visuals().hyperlink_color),
                        );
                    }
                }
                let (rect, hit) = ui.allocate_exact_size(Vec2::splat(21.), Sense::click());
                ui.painter().rect(
                    rect.shrink(1.),
                    3.,
                    style.color,
                    ui.visuals().widgets.noninteractive.bg_stroke,
                    egui::StrokeKind::Inside,
                );
                if hit.on_hover_text(tr!(custom_color)).clicked() {
                    *picker = !*picker;
                    ui.ctx().request_repaint_of(ViewportId::ROOT);
                }
            });
        }
        match tool {
            Tool::Spotlight => {
                let mut opacity = style.width * 10.;
                if ui
                    .add(egui::Slider::new(&mut opacity, 0.0..=100.).suffix("%"))
                    .changed()
                {
                    style.width = opacity / 10.;
                }
            }
            Tool::Number | Tool::Text | Tool::Watermark => {
                let mut size = style.width * 3. + 12.;
                if ui
                    .add(egui::Slider::new(&mut size, 13.0..=128.).suffix(" px"))
                    .changed()
                {
                    style.width = (size - 12.) / 3.;
                }
            }
            Tool::Eraser | Tool::Marker => {
                let mut width = style.width * 4. + 5.;
                if ui
                    .add(
                        egui::Slider::new(
                            &mut width,
                            6.0..=settings.maximum_brush_thickness.max(6.),
                        )
                        .suffix(" px"),
                    )
                    .changed()
                {
                    style.width = (width - 5.) / 4.;
                }
            }
            _ => {
                ui.add(
                    egui::Slider::new(
                        &mut style.width,
                        1.0..=settings.maximum_brush_thickness.max(1.),
                    )
                    .suffix(" px"),
                );
            }
        }
        if matches!(tool, Tool::Text | Tool::Watermark) {
            let text = if tool == Tool::Watermark {
                &mut compact.watermark
            } else {
                &mut self.text
            };
            if ui
                .add(
                    egui::TextEdit::singleline(text)
                        .hint_text(tr!(recording_annotation_text_hint))
                        .char_limit(256),
                )
                .changed()
                && tool == Tool::Watermark
            {
                changed = true;
                settings
                    .tool_styles
                    .entry(key.into())
                    .or_default()
                    .properties["WatermarkText"] = compact.watermark.clone().into();
            }
        }
        if *picker && !matches!(tool, Tool::Eraser | Tool::Spotlight) {
            ui.spacing_mut().slider_width = 224.;
            egui::color_picker::color_picker_color32(
                ui,
                &mut style.color,
                egui::color_picker::Alpha::OnlyBlend,
            );
        }
        if !changed && *style == original {
            return;
        }
        let [r, g, b, a] = style.color.to_srgba_unmultiplied();
        let entry = settings.tool_styles.entry(key.into()).or_default();
        entry.color = u32::from_be_bytes([a, r, g, b]);
        match tool {
            Tool::Spotlight => entry.properties["Opacity"] = (style.width / 10.).into(),
            Tool::Number | Tool::Text | Tool::Watermark => entry.font_size = style.width * 3. + 12.,
            Tool::Eraser | Tool::Marker => entry.thickness = style.width * 4. + 5.,
            _ => entry.thickness = style.width,
        }
        if tool == Tool::Rectangle {
            entry.properties["Filled"] = style.fill.into();
        }
        if settings.shared_color && entry.color != settings.color {
            settings.color = entry.color;
            compact.styles = Styles::from_preferences(settings);
        }
    }
}
