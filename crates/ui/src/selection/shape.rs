use super::*;
use egui::{Key, PointerButton, Shape};
use tiny_skia::{FillRule, Mask, PathBuilder, Transform};
mod edit;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Form {
    #[default]
    Rect,
    Freehand,
    Polygon,
    Windows,
    Oval,
}

impl Form {
    fn name(self) -> &'static str {
        match self {
            Self::Rect => tr!(rectangle),
            Self::Freehand => tr!(freehand),
            Self::Polygon => tr!(polygon),
            Self::Windows => tr!(multi_window),
            Self::Oval => tr!(ellipse),
        }
    }
    fn icon(self, painter: &Painter, center: Pos2, scale: f32, color: Color32) {
        let unit = 40. * scale / 24.;
        let at = |x: f32, y: f32| center + vec2(x - 12., y - 12.) * unit;
        let stroke = Stroke::new(1.6 * unit, color);
        match self {
            Self::Rect => {
                painter.rect_stroke(
                    Rect::from_min_max(at(4., 4.), at(20., 20.)),
                    0.,
                    stroke,
                    StrokeKind::Middle,
                );
            }
            Self::Windows => {
                painter.rect_stroke(
                    Rect::from_min_max(at(3., 3.), at(15., 15.)),
                    0.,
                    stroke,
                    StrokeKind::Middle,
                );
                painter.add(Shape::line(
                    vec![at(9., 9.), at(21., 9.), at(21., 21.), at(9., 21.)],
                    stroke,
                ));
                painter.line_segment([at(3., 7.), at(15., 7.)], stroke);
                painter.line_segment([at(15., 13.), at(21., 13.)], stroke);
            }
            Self::Polygon => {
                painter.add(Shape::closed_line(
                    vec![
                        at(4., 4.),
                        at(19., 6.),
                        at(21., 18.),
                        at(10., 21.),
                        at(3., 13.),
                    ],
                    stroke,
                ));
            }
            Self::Freehand => {
                let mut start = at(5., 6.);
                for (a, b, end) in [
                    (at(2., 10.), at(6., 11.), at(4., 16.)),
                    (at(3., 21.), at(13., 19.), at(16., 20.)),
                    (at(22., 21.), at(22., 14.), at(18., 11.)),
                    (at(14., 9.), at(15., 3.), at(10., 4.)),
                    (at(8., 5.), at(6., 4.), at(5., 6.)),
                ] {
                    painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                        [start, a, b, end],
                        false,
                        Color32::TRANSPARENT,
                        stroke,
                    ));
                    start = end;
                }
            }
            Self::Oval => {
                painter.add(Shape::ellipse_stroke(center, vec2(9., 7.) * unit, stroke));
            }
        }
    }
}
const FORMS: [Form; 4] = [Form::Rect, Form::Freehand, Form::Polygon, Form::Windows];

#[derive(Default)]
pub(super) struct Outline {
    pub(super) form: Form,
    pub(super) preview: Option<Form>,
    pub(super) path: Vec<Pos2>,
    pub(super) windows: Vec<(u32, Rect)>,
    pub(super) wheel_candidate: Option<(u32, Rect)>,
    pub(super) source: Option<Rect>,
    pub(super) corner_radius: Option<u32>,
    pub(super) edits: Vec<(bool, Vec<Pos2>)>,
    pub(super) pending: Option<Box<edit::Pending>>,
}

impl Outline {
    pub(super) fn active(&self) -> bool {
        self.form != Form::Rect
    }
    pub(super) fn drawing(&self) -> bool {
        !self.complete()
            && !self.path.is_empty()
            && matches!(self.form, Form::Freehand | Form::Oval)
    }
    pub(super) fn complete(&self) -> bool {
        self.source.is_some()
    }
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
    pub(super) fn cancel_pending(&mut self) -> bool {
        let pending = !self.path.is_empty() || !self.windows.is_empty();
        self.path.clear();
        self.windows.clear();
        pending
    }
    pub(super) fn hint(&self) -> &'static str {
        match self.form {
            Form::Freehand => tr!(capture_freehand_selection_hint),
            Form::Polygon => tr!(capture_polygon_selection_hint),
            Form::Windows => tr!(capture_multi_window_selection_hint),
            Form::Oval => tr!(drag_to_draw_an_ellipse),
            Form::Rect => "",
        }
    }
    pub(super) fn mode_picker(&mut self, ctx: &Context, zone: Rect, windows: bool) -> Rect {
        if !self.path.is_empty() || egui::Popup::is_any_open(ctx) || ctx.text_edit_focused() {
            self.preview = None;
            return Rect::NOTHING;
        }
        let (held, step, reverse) = ctx.input(|i| {
            (
                i.modifiers.command,
                i.key_pressed(Key::Tab),
                i.modifiers.shift,
            )
        });
        if held && step {
            let current = self.preview.unwrap_or(self.form);
            let index = FORMS.iter().position(|f| *f == current).unwrap_or_default();
            let count = if windows { 4 } else { 3 };
            self.preview = Some(FORMS[(index + if reverse { count - 1 } else { 1 }) % count]);
        }
        let Some(preview) = self.preview else {
            return Rect::NOTHING;
        };
        if ctx.input_mut(|i| i.consume_key(i.modifiers, Key::Escape)) {
            self.preview = None;
            return Rect::NOTHING;
        }
        if !held {
            self.reset();
            self.form = preview;
            return Rect::NOTHING;
        }
        let scale = (zone.width() / 472.).min(zone.height() / 116.).min(1.);
        let size = vec2(472., 100.) * scale;
        let start = pos2(
            zone.center().x - size.x * 0.5,
            (zone.top() + zone.height() * 0.9 - size.y * 0.5)
                .clamp(zone.top(), (zone.bottom() - 116. * scale).max(zone.top())),
        );
        let mut picked = None;
        egui::Area::new(egui::Id::unique("selection-shape-picker"))
            .fixed_pos(start)
            .order(egui::Order::Foreground)
            .movable(false)
            .fade_in(false)
            .show(ctx, |ui| {
                ui.set_min_size(size);
                let origin = ui.min_rect().min;
                for (index, form) in FORMS.into_iter().enumerate() {
                    let rect = Rect::from_min_size(
                        origin + vec2(index as f32 * 124. * scale, 0.),
                        Vec2::splat(100. * scale),
                    );
                    let enabled = form != Form::Windows || windows;
                    let response = ui.interact(
                        rect,
                        ui.scope_id().with(index),
                        if enabled {
                            egui::Sense::click()
                        } else {
                            egui::Sense::hover()
                        },
                    );
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, enabled, form.name())
                    });
                    if enabled && response.clicked() {
                        picked = Some(form);
                    }
                    if form == Form::Rect {
                        if response.secondary_clicked() {
                            picked = Some(Form::Oval);
                        }
                        response
                            .clone()
                            .on_hover_text(tr!(right_click_for_an_ellipse));
                    }
                    let visuals = ui.visuals();
                    let selected = form == preview;
                    let accent = visuals.hyperlink_color;
                    let fill = if selected {
                        visuals.panel_fill.lerp_to_gamma(accent, 0.15)
                    } else if enabled && response.hovered() {
                        visuals.widgets.hovered.weak_bg_fill
                    } else {
                        visuals.panel_fill
                    };
                    let ink = if enabled {
                        visuals.text_color()
                    } else {
                        visuals.weak_text_color()
                    };
                    let border = if selected {
                        accent
                    } else {
                        visuals.widgets.noninteractive.bg_stroke.color
                    };
                    ui.painter()
                        .rect(rect, 8. * scale, fill, (scale, border), StrokeKind::Inside);
                    form.icon(
                        ui.painter(),
                        rect.center_top() + vec2(0., 31. * scale),
                        scale,
                        ink,
                    );
                    ui.painter().text(
                        rect.center_top() + vec2(0., 72. * scale),
                        Align2::CENTER_CENTER,
                        form.name(),
                        FontId::proportional(10. * scale),
                        ink,
                    );
                    if enabled && response.hovered() {
                        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                }
            });
        if let Some(form) = picked {
            self.reset();
            self.form = form;
        }
        Rect::from_min_size(start, size)
    }
    pub(super) fn hover_window(&self) -> bool {
        self.form == Form::Windows
    }
    pub(super) fn paint(&self, painter: &Painter, map: RectTransform, p: Pos2) {
        let subtract = self.pending.as_ref().is_some_and(|edit| edit.subtract);
        let stroke = Stroke::new(
            1.8,
            if subtract {
                Color32::from_rgb(242, 89, 89)
            } else {
                Color32::from_rgb(48, 174, 255)
            },
        );
        if self.form == Form::Windows {
            for (_, r) in &self.windows {
                painter.rect(
                    map.transform_rect(*r),
                    0.,
                    Color32::from_white_alpha(32),
                    stroke,
                    StrokeKind::Inside,
                );
            }
            return;
        }
        if self.path.is_empty() {
            return;
        }
        let mut path = self
            .path
            .iter()
            .map(|q| map.transform_pos(*q))
            .collect::<Vec<_>>();
        if self.form == Form::Polygon {
            for q in &path {
                painter.circle_filled(*q, 3.5, Color32::WHITE);
            }
            path.push(map.transform_pos(p));
        }
        if self.form == Form::Oval {
            let rect = Rect::from_two_pos(path[0], *path.last().unwrap());
            painter.add(Shape::ellipse_stroke(
                rect.center(),
                rect.size() * 0.5,
                stroke,
            ));
        } else if path.len() >= 2 {
            painter.add(Shape::closed_line(path, stroke));
        }
    }

    pub(super) fn input(
        &mut self,
        ctx: &Context,
        map: RectTransform,
        clip: Rect,
        window: Option<(u32, Rect)>,
        radius: u32,
    ) -> Option<Rect> {
        if self.wheel_candidate.map(|(id, _)| id) != window.map(|(id, _)| id) {
            self.wheel_candidate = None;
        }
        let (events, enter, double, back, right) = ctx.input(|i| {
            let events = i
                .events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        ..
                    } if !*pressed || map.to().contains(*pos) => Some((
                        map.inverse().transform_pos_clamped(*pos).round(),
                        Some(*pressed),
                    )),
                    egui::Event::PointerMoved(pos) => {
                        Some((map.inverse().transform_pos_clamped(*pos).round(), None))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            (
                events,
                i.key_pressed(Key::Enter),
                i.pointer.button_double_clicked(PointerButton::Primary),
                i.key_pressed(Key::Backspace),
                i.pointer.secondary_pressed(),
            )
        });
        let close_polygon = right && self.form == Form::Polygon && !self.path.is_empty();
        if back || (right && !close_polygon) {
            if self.pending.is_some() && (right || self.path.is_empty()) {
                return self.cancel_edit();
            }
            match self.form {
                Form::Windows if !self.windows.is_empty() => {
                    self.windows.pop();
                }
                Form::Polygon if !self.path.is_empty() => {
                    self.path.pop();
                }
                _ if self.drawing() => self.path.clear(),
                _ => self.reset(),
            }
            return None;
        }
        let mut finish = enter || close_polygon || (double && self.form == Form::Polygon);
        for (pos, state) in events {
            match self.form {
                Form::Windows if state == Some(true) => {
                    let Some(window) =
                        window.filter(|(_, area)| snapping::contains_pixel(*area, pos))
                    else {
                        continue;
                    };
                    if let Some(index) = self.windows.iter().position(|(id, _)| *id == window.0) {
                        self.windows.remove(index);
                    } else {
                        self.windows.push(window);
                    }
                    finish |= self.pending.is_some();
                }
                Form::Freehand | Form::Oval => {
                    if state == Some(true) {
                        self.path = vec![pos];
                    } else if !self.path.is_empty() {
                        if self.form == Form::Oval {
                            self.path.truncate(1);
                        }
                        if self.path.last() != Some(&pos) {
                            self.path.push(pos);
                        }
                        if state == Some(false) {
                            finish = true;
                        }
                    }
                }
                Form::Polygon if state == Some(true) => {
                    if self.path.len() > 2 && pos.distance(self.path[0]) < 4. {
                        finish = true;
                    } else if self.path.last() != Some(&pos) {
                        self.path.push(pos);
                    }
                }
                _ => {}
            }
        }
        if !finish {
            return None;
        }
        let r = if self.form == Form::Windows {
            self.windows
                .iter()
                .map(|&(_, area)| area)
                .fold(Rect::NOTHING, Rect::union)
        } else if self.form == Form::Oval || self.path.len() >= 3 {
            Rect::from_points(&self.path)
        } else {
            Rect::NOTHING
        };
        let r = r.round().intersect(clip);
        if r.is_positive() {
            if self.pending.is_some() {
                return self.commit_edit(r, radius);
            }
            self.source = Some(r);
            Some(r)
        } else {
            if self.drawing() || close_polygon {
                self.path.clear();
            }
            None
        }
    }
    pub(super) fn mask(&self, img: &mut RgbaImage, preview: bool, corner_radius: f32) {
        let Some(source) = self.source else {
            return;
        };
        let (width, height) = img.dimensions();
        let size = vec2(width as f32, height as f32);
        let map = RectTransform::from_to(source, Rect::from_min_size(Pos2::ZERO, size));
        let mask = self.coverage(map, corner_radius);
        for (pixel, &opacity) in img.pixels_mut().zip(mask.data()) {
            if preview {
                let strength = 149 + 106 * opacity as u16 / 255;
                for ch in &mut pixel.0[..3] {
                    *ch = (*ch as u16 * strength / 255) as u8;
                }
            } else if opacity == 0 {
                *pixel = image::Rgba([0; 4]);
            } else {
                pixel[3] = (pixel[3] as u16 * opacity as u16 / 255) as u8;
            }
        }
    }
    fn coverage(&self, map: RectTransform, corner_radius: f32) -> Mask {
        let size = map.to().size();
        let mut mask = Mask::new(size.x as u32, size.y as u32).unwrap();
        let radius = self.corner_radius.map_or(corner_radius, |r| r as f32);
        self.fill(&mut mask, map, radius, &self.path);
        for (subtract, points) in &self.edits {
            // Inverting around source-over computes A × (1 - B) in place.
            if *subtract {
                mask.invert();
            }
            self.fill(&mut mask, map, radius, points);
            if *subtract {
                mask.invert();
            }
        }
        mask
    }
    fn fill(&self, mask: &mut Mask, map: RectTransform, corner_radius: f32, points: &[Pos2]) {
        let mut path = PathBuilder::new();
        match self.form {
            Form::Windows => {
                for (_, r) in &self.windows {
                    let r = map.transform_rect(*r);
                    if let Some(rect) =
                        tiny_skia::Rect::from_xywh(r.min.x, r.min.y, r.width(), r.height())
                    {
                        path.push_rect(rect);
                    }
                }
            }
            Form::Oval => {
                // A recalled ellipse can be partially outside a reconfigured desktop.
                let r = if points.len() == 2 {
                    map.transform_rect(Rect::from_points(points))
                } else {
                    *map.to()
                };
                if let Some(oval) =
                    tiny_skia::Rect::from_xywh(r.left(), r.top(), r.width(), r.height())
                {
                    path.push_oval(oval);
                }
            }
            Form::Polygon if corner_radius > 0. => {
                let n = points.len();
                for (index, vertex) in points.iter().enumerate() {
                    let vertex = map.transform_pos(*vertex);
                    let tangent = |neighbor| {
                        let delta = map.transform_pos(points[neighbor]) - vertex;
                        vertex + delta.normalized() * corner_radius.min(delta.length() * 0.5)
                    };
                    let entry = tangent((index + n - 1) % n);
                    let exit = tangent((index + 1) % n);
                    if index == 0 {
                        path.move_to(entry.x, entry.y);
                    } else {
                        path.line_to(entry.x, entry.y);
                    }
                    path.quad_to(vertex.x, vertex.y, exit.x, exit.y);
                }
                path.close();
            }
            Form::Freehand | Form::Polygon => {
                for (i, p) in points.iter().enumerate() {
                    let q = map.transform_pos(*p);
                    if i == 0 {
                        path.move_to(q.x, q.y);
                    } else {
                        path.line_to(q.x, q.y);
                    }
                }
                path.close();
            }
            Form::Rect => return,
        }
        if let Some(path) = path.finish() {
            let fill = if self.form == Form::Windows {
                FillRule::Winding
            } else {
                FillRule::EvenOdd
            };
            mask.fill_path(&path, fill, true, Transform::identity());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn external_pixels_are_removed_even_without_alpha() {
        let mut image = RgbaImage::from_pixel(40, 20, image::Rgba([37, 38, 39, 255]));
        let source = Rect::from_min_size(pos2(11., 14.), vec2(80., 40.));
        let outline = Outline {
            form: Form::Oval,
            source: Some(source),
            ..Default::default()
        };
        outline.mask(&mut image, false, 0.);
        assert_eq!(image.get_pixel(0, 0).0, [0; 4]);
        assert_eq!(image.get_pixel(20, 10).0, [37, 38, 39, 255]);
    }
}
