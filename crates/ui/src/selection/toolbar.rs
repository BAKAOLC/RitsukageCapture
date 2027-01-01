use super::*;
use egui::{Area, Event, Frame, Key, PointerButton};

use crate::dashboard::color;

fn information_position(
    zone: Rect,
    region: Rect,
    size: Vec2,
    obstacles: &[Rect],
    (near, far): (f32, f32),
) -> Pos2 {
    let min = zone.min;
    let max = (zone.max - size).max(min);
    let first = min + Vec2::splat(8.);
    let last = max - Vec2::splat(8.);
    let left = region.left();
    let right = region.right() - size.x;
    let top = region.top();
    let bottom = region.bottom() - size.y;
    let mut best = min;
    let mut cost = f32::INFINITY;
    let coverage = |p: Pos2| {
        let rect = Rect::from_min_size(p, size).expand(4.);
        obstacles
            .iter()
            .map(|other| {
                let r = rect.intersect(*other);
                r.width().max(0.) * r.height().max(0.)
            })
            .sum::<f32>()
    };
    for candidate in [
        pos2(left, top - size.y - near),
        pos2(left - size.x - near, top),
        pos2(region.right() + far, top),
        pos2(left, region.bottom() + far),
        pos2(left, top),
        pos2(right, top),
        pos2(left, bottom),
        pos2(right, bottom),
        first,
        pos2(last.x, first.y),
        pos2(first.x, last.y),
        last,
    ] {
        let point = candidate.clamp(min, max);
        let delta = (candidate - point).abs();
        let score = coverage(point) * 1e6 + delta.x + delta.y;
        if score == 0. {
            return point;
        }
        if score < cost {
            cost = score;
            best = point;
        }
    }
    let axes = |axis: usize| {
        [
            region.min[axis],
            region.max[axis] - size[axis],
            first[axis],
            last[axis],
        ]
        .into_iter()
        .chain(
            obstacles
                .iter()
                .filter(|r| r.is_positive())
                .flat_map(move |r| [r.min[axis] - size[axis] - 14., r.max[axis] + 14.]),
        )
    };
    for x in axes(0) {
        for y in axes(1) {
            let point = pos2(x, y).clamp(min, max);
            if coverage(point) == 0. {
                return point;
            }
        }
    }
    best
}

fn click_action(value: u8) -> Option<Action> {
    // CaptureClickAction in the desktop capture preferences.
    match value {
        1 => Some(Action::Copy),
        2 => Some(Action::CopyText),
        3 => Some(Action::Save),
        4 => Some(Action::SaveAs),
        5 => Some(Action::Pin),
        _ => None,
    }
}

impl Selection {
    pub(super) fn moving_mark(&self) -> Option<usize> {
        match &self.drag {
            Some(Drag::Adjust { index, draft, .. })
                if draft.points != self.marks[*index].points =>
            {
                Some(*index)
            }
            _ => None,
        }
    }

    pub(super) fn preview_mark(&self) -> Option<&Mark> {
        match &self.drag {
            Some(Drag::Ink(mark)) => Some(mark),
            Some(Drag::Adjust { draft, .. }) if self.moving_mark().is_some() => Some(draft),
            _ => None,
        }
    }

    fn draw_mark_handles(&self, painter: &Painter, map: RectTransform) {
        if self.hide_marks || self.input.is_some() {
            return;
        }
        let mark = match &self.drag {
            Some(Drag::Adjust { draft, .. }) => draft,
            None => {
                let Some(index) = self.focused_mark else {
                    return;
                };
                &self.marks[index]
            }
            _ => return,
        };
        let area = mark.selection_bounds();
        let rect = map.transform_rect(area).expand(2.);
        let blue = Color32::from_rgb(0, 191, 255);
        painter.extend(egui::Shape::dashed_line(
            &[
                rect.left_top(),
                rect.right_top(),
                rect.right_bottom(),
                rect.left_bottom(),
                rect.left_top(),
            ],
            Stroke::new(1., blue),
            4.,
            3.,
        ));
        if self.annotation.control_point_visibility == 0
            && self.drag.is_none()
            && !self.hover.is_some_and(|p| area.expand(10.).contains(p))
        {
            return;
        }
        self.mark_handles(mark, |_, point| {
            let center = map.transform_pos(point);
            painter.circle_filled(center, 3.5, Color32::WHITE);
            painter.circle_stroke(center, 3.5, (1., blue));
        });
    }

    pub(super) fn auxiliary(&self, ctx: &Context) -> bool {
        self.capture.auxiliary_policy == 2
            || self.capture.auxiliary_policy == 1 && ctx.input(|i| i.modifiers.alt)
    }

    fn draw_guides(&self, painter: &Painter, map: RectTransform, viewport: Rect, pointer: Pos2) {
        if !self.auxiliary(painter.ctx()) {
            return;
        }
        let stroke = Stroke::new(1., Color32::from_rgba_unmultiplied(63, 179, 255, 178));
        let cross = |point: Pos2| {
            painter.hline(viewport.x_range(), point.y, stroke);
            painter.vline(point.x, viewport.y_range(), stroke);
        };
        if self.capture.guide_cursor && self.hover.is_some() {
            cross(map.transform_pos(pointer));
        }
        let Some(area) = self.selected else { return };
        let r = map.transform_rect(area);
        if self.capture.guide_selection_center {
            cross(r.center());
        }
        if self.capture.guide_selection_border {
            cross(r.min);
            cross(r.max);
        }
        if self.capture.guide_thirds {
            for t in [1. / 3., 2. / 3.] {
                painter.hline(r.x_range(), r.top() + r.height() * t, stroke);
                painter.vline(r.left() + r.width() * t, r.y_range(), stroke);
            }
        }
    }

    pub(super) fn paint_frame(
        &self,
        painter: &Painter,
        map: RectTransform,
        active: Option<Rect>,
        controls: [Rect; 2],
        guides: snapping::EdgeGuides,
    ) -> Rect {
        let viewport = map.transform_rect(self.clip);
        let ctx = painter.ctx();
        let style = appearance(ctx);
        let dim = color(style.mask);
        let Some(area) = active else {
            painter.rect_filled(viewport, 0., dim);
            self.draw_guides(painter, map, viewport, guides.pointer);
            guides.paint(painter, color(style.accent));
            return Rect::NOTHING;
        };
        let r = map.transform_rect(area);
        for mask in [
            Rect::from_min_max(viewport.min, pos2(viewport.right(), r.top())),
            Rect::from_min_max(pos2(viewport.left(), r.bottom()), viewport.max),
            Rect::from_min_max(pos2(viewport.left(), r.top()), r.left_bottom()),
            Rect::from_min_max(r.right_top(), pos2(viewport.right(), r.bottom())),
        ] {
            painter.rect_filled(mask, 0., dim);
        }
        if self.selected.is_some() && self.is_screenshot() {
            self.draw_decoration(painter, map, r);
        }
        self.draw_guides(painter, map, viewport, guides.pointer);
        self.draw_mark_handles(painter, map);
        let scale = if self.screen {
            ctx.pixels_per_point()
        } else {
            map.scale().x.recip()
        };
        let width = style.width.clamp(0., 20.) / scale;
        let border = color(style.border.unwrap_or(style.accent));
        let screenshot = self.is_screenshot();
        if self.selected.is_none() {
            let path = [
                r.left_top(),
                r.right_top(),
                r.right_bottom(),
                r.left_bottom(),
                r.left_top(),
            ];
            painter.extend(egui::Shape::dashed_line(
                &path,
                Stroke::new(width.max(1. / scale), color(style.locked)),
                6.,
                4.,
            ));
        } else if width > 0. {
            let opacity = if style.animate && self.drag.is_none() {
                let progress = (self.selected_at.elapsed().as_secs_f32() / 0.12).min(1.);
                if progress < 1. {
                    ctx.request_repaint_after(Duration::from_millis(16));
                }
                0.65 + 0.35 * progress
            } else {
                1.
            };
            painter.rect_stroke(
                r,
                if screenshot {
                    self.corner_radius() * map.scale().x
                } else {
                    0.
                },
                Stroke::new(width, border.gamma_multiply(opacity)),
                if screenshot {
                    StrokeKind::Outside
                } else {
                    StrokeKind::Middle
                },
            );
        }
        if self.selected.is_some()
            && self.drag.is_none()
            && self.tool == Tool::Move
            && self.fixed_size.is_none()
            && style.anchors > 0
        {
            let rectangle = screenshot && !self.outline.active();
            let handles = if rectangle { r.expand(width * 0.5) } else { r };
            let radius = if rectangle {
                5. * self.pointer_scale(area.center().ceil(), map) / scale
            } else {
                4.
            };
            let short = handles.width().min(handles.height());
            for (index, (_, pt)) in Grip::handles(handles).into_iter().enumerate() {
                if index >= 4
                    && (style.anchors == 1
                        || rectangle && (short < 2. * radius || r.width().min(r.height()) <= width))
                {
                    continue;
                }
                if rectangle
                    && index < 4
                    && (self.corner_radius() > 0. || short < 4. * radius + 10. / scale)
                {
                    continue;
                }
                let outline = if rectangle {
                    (radius / if index >= 4 { 4. } else { 3. }).max(1. / scale)
                } else {
                    1.5
                };
                painter.circle_filled(pt, radius + outline, Color32::WHITE);
                painter.circle_filled(pt, radius, border);
            }
        }
        guides.paint(
            painter,
            color(if self.selected.is_some() {
                style.locked
            } else {
                style.accent
            }),
        );
        if self.outline.pending.is_some() || controls[1].is_positive() {
            return Rect::NOTHING;
        }
        let caption = self.region_caption(ctx, area);
        if caption.is_empty() {
            return Rect::NOTHING;
        }
        let text = painter.layout_no_wrap(caption, FontId::proportional(13.), Color32::WHITE);
        let size = text.size() + vec2(16., 10.);
        let [vertical, horizontal] = guides.bounds();
        let point = information_position(
            viewport,
            r,
            size,
            &[controls[0], controls[1], vertical, horizontal],
            (14., 14.),
        );
        painter.rect_filled(
            Rect::from_min_size(point, size),
            5.,
            Color32::from_black_alpha(206),
        );
        painter.galley(point + vec2(8., 5.), text, Color32::WHITE);
        Rect::from_min_size(point, size)
    }

    fn region_caption(&self, ctx: &Context, area: Rect) -> String {
        let items = self.capture.information_items;
        if !self.capture.show_information || items == 0 {
            return String::new();
        }
        let coords = if self.screen {
            RectTransform::from_to(self.clip, self.bounds).transform_rect(area)
        } else {
            area
        };
        let density = self
            .monitors
            .iter()
            .find(|m| snapping::contains_pixel(monitor_rect(m), coords.center()))
            .map_or(self.scale, |m| m.scale_factor)
            .max(0.5);
        let logical = self.capture.information_unit == 1;
        let factor = match (cfg!(target_os = "macos") && self.screen, logical) {
            (true, false) => density,
            (false, true) => 1. / density,
            _ => 1.,
        };
        let mut parts = Vec::new();
        if items & 1 != 0 {
            parts.push(format!(
                "{}, {}",
                (coords.min.x * factor).round() as i32,
                (coords.min.y * factor).round() as i32
            ));
        }
        let measuring =
            self.capture.guide_measurements && self.selected.is_some() && self.auxiliary(ctx);
        if items & 2 != 0 && !measuring {
            parts.push(format!(
                "{} × {}",
                (coords.width() * factor).round() as i32,
                (coords.height() * factor).round() as i32
            ));
        }
        if items & 4 != 0 && !measuring {
            parts.push(if logical { "dp" } else { "px" }.to_owned());
        }
        parts.join(" ")
    }

    pub(super) fn region_edit_bar(
        &mut self,
        ctx: &Context,
        map: RectTransform,
        zone: Rect,
        panels: [Rect; 3],
    ) -> Rect {
        let Some(area) = self.selected else {
            return Rect::NOTHING;
        };
        let can_edit = self.outline.complete() && self.history_image.is_none();
        let caption = self.region_caption(ctx, area);
        let window = self.source.window.is_some();
        let information = self.capture.show_information
            && self.capture.selection_hints != 2
            && self.history_image.is_none()
            && (window || self.target_title.is_some());
        if caption.is_empty() && !can_edit && !information {
            return Rect::NOTHING;
        }
        let max_width = (zone.width() - 16.).clamp(1., 280.);
        let buttons = if can_edit { 56. } else { 0. };
        let measuring = self.capture.guide_measurements && self.auxiliary(ctx);
        let semantic = if !window {
            tr!(screen_coordinates)
        } else if self.is_screenshot() {
            tr!(window_content)
        } else {
            tr!(following_window)
        };
        let (text, details) = ctx.fonts_mut(|fonts| {
            let mut single_line = |text: String, font, color, width: f32| {
                let mut job = egui::text::LayoutJob::simple_singleline(
                    text,
                    FontId::proportional(font),
                    color,
                );
                job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(1.));
                fonts.layout_job(job)
            };
            let width = max_width - 20.;
            let text = single_line(caption, 13., Color32::WHITE, width - buttons);
            let title = self
                .target_title
                .as_ref()
                .filter(|_| information && !measuring)
                .map(|title| single_line(title.clone(), 12., Color32::WHITE, width));
            let source = information.then(|| {
                single_line(
                    semantic.into(),
                    12.,
                    Color32::from_rgb(204, 207, 212),
                    width,
                )
            });
            (text, [title, source])
        });
        let reserved = text.size().x.ceil();
        let mut size = vec2(20. + reserved + buttons, 34.);
        for detail in details.iter().flatten() {
            size.x = size.x.max(detail.size().x.ceil() + 20.);
            size.y += detail.size().y.ceil();
        }
        let offsets = if self.is_screenshot() && self.screen {
            let density = self.display_with_scale(area.center().ceil()).1;
            let pixels = (appearance(ctx).width * 1.5 + density * 4.).trunc();
            let scale = ctx.pixels_per_point();
            (pixels / scale, (pixels - 1.) / scale)
        } else {
            (14., 14.)
        };
        let anchor = information_position(zone, map.transform_rect(area), size, &panels, offsets);
        let mut edit = None;
        let panel = Area::new(egui::Id::unique("selection-region-edit"))
            .fixed_pos(anchor)
            .movable(false)
            .fade_in(false)
            .default_width(size.x)
            .show(ctx, |ui| {
                let (_, rect) = ui.allocate_space(size);
                ui.painter().rect(
                    rect,
                    5.,
                    Color32::from_rgba_unmultiplied(30, 32, 36, 250),
                    (1., Color32::from_rgb(104, 108, 116)),
                    StrokeKind::Inside,
                );
                let mut at = rect.min + vec2(10., 6.);
                for detail in details.into_iter().flatten() {
                    let height = detail.size().y.ceil();
                    ui.painter().galley(at, detail, Color32::WHITE);
                    at.y += height;
                }
                let center = at + vec2(0., 11.);
                if reserved > 0. {
                    let bounds = Rect::from_min_size(center - vec2(0., 11.), vec2(reserved, 22.));
                    let response = ui
                        .interact(bounds, ui.scope_id().with("geometry"), egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    ui.painter().with_clip_rect(bounds).galley(
                        center - vec2(0., text.size().y * 0.5),
                        text,
                        Color32::WHITE,
                    );
                    let manual = egui::Popup::from_toggle_button_response(&response)
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .width(296.)
                        .gap(4.);
                    if !response.clicked() && !manual.is_open() {
                        let display = egui::Popup::from_response(&response)
                            .id(response.id.with("display-options"))
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            .gap(4.);
                        palette::hover_panel(&response, display, |ui| {
                            ui.set_min_width(180.);
                            ui.horizontal(|ui| {
                                ui.radio_value(&mut self.capture.information_unit, 0, "px");
                                ui.radio_value(&mut self.capture.information_unit, 1, "dp");
                            });
                            ui.weak(tr!(capture_display_scaling_hint));
                            for (flag, label) in [(1, tr!(show_coordinates)), (4, tr!(show_unit))] {
                                let mut enabled = self.capture.information_items & flag != 0;
                                if ui.checkbox(&mut enabled, label).changed() {
                                    self.capture.information_items ^= flag;
                                }
                            }
                        });
                    }
                    manual.show(|ui| {
                        let width = (zone.width() - 44.).clamp(160., 280.);
                        ui.set_width(width);
                        self.size_controls(ui, width);
                    });
                }
                if !can_edit {
                    return;
                }
                for (subtract, x, tip) in
                    [(false, 12., tr!(add_area)), (true, 40., tr!(subtract_area))]
                {
                    let c = center + vec2(reserved + 4. + x, 0.);
                    let bounds = Rect::from_center_size(c, vec2(24., 22.));
                    let response = ui
                        .interact(bounds, ui.scope_id().with(subtract), egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(tip);
                    response
                        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
                    if response.hovered() {
                        ui.painter()
                            .rect_filled(bounds, 3., Color32::from_white_alpha(38));
                    }
                    let ink = Stroke::new(1.6, Color32::WHITE);
                    ui.painter().hline(c.x - 6. ..=c.x + 6., c.y, ink);
                    if !subtract {
                        ui.painter().vline(c.x, c.y - 6. ..=c.y + 6., ink);
                    }
                    if response.clicked() {
                        edit = Some(subtract);
                    }
                }
            });
        if let Some(subtract) = edit {
            self.outline.begin_edit(area, subtract);
            self.selected = None;
            self.status.clear();
        }
        panel.response.rect
    }

    fn color_at(&self, p: Pos2, active: Option<Rect>) -> (Color32, String) {
        let [r, g, b, a] = self
            .image
            .get_pixel(
                (p.x as u32).min(self.image.width() - 1),
                (p.y as u32).min(self.image.height() - 1),
            )
            .0;
        let color = Color32::from_rgb(r, g, b);
        let map =
            RectTransform::from_to(self.clip, if self.screen { self.bounds } else { self.clip });
        let point = map.transform_pos(p).floor();
        let area = active
            .map(|r| region(map.transform_rect(r).round()))
            .unwrap_or_default();
        (
            color,
            self.capture
                .format_rgba_at([r, g, b, a], [point.x as i32, point.y as i32], area),
        )
    }

    pub(super) fn magnifier(
        &self,
        painter: &Painter,
        map: RectTransform,
        p: Pos2,
        zone: Rect,
        active: Option<Rect>,
        guides: [Rect; 2],
    ) -> Rect {
        let visible = if self.auxiliary(painter.ctx()) {
            self.capture.guide_magnifier
        } else {
            self.capture.show_magnifier
                && (matches!(self.drag, Some(Drag::Select { .. }))
                    || self.outline.drawing()
                    || active.is_some_and(|rect| snapping::contains_pixel(rect, p)))
        };
        if !visible {
            return Rect::NOTHING;
        }
        let p = p.min(self.clip.max - Vec2::splat(1.));
        let q = map.transform_pos(p);
        let origin = if self.screen {
            self.bounds.min
        } else {
            Pos2::ZERO
        };
        let coordinates = self.is_screenshot()
            && active.is_some_and(|area| {
                area != self.display(p) && origin + area.min.to_vec2() != Pos2::ZERO
            });
        let shortcuts = [
            ("cyclecolorformat", tr!(cycle_color_format), true),
            ("copycolor", tr!(copy_color), true),
            ("togglecoordinatemode", tr!(toggle_coordinates), coordinates),
        ]
        .map(|(command, label, show)| {
            if !show || !self.capture.magnifier_shortcuts {
                return None;
            }
            let key = crate::input_runtime::selection_shortcuts(command);
            (!key.is_empty()).then_some((key, label))
        });
        let count = shortcuts.iter().flatten().count() as f32;
        let extra = if self.capture.magnifier_shortcuts {
            4. + 20. * count
        } else {
            0.
        };
        let coordinate_height = if self.capture.magnifier_coordinates {
            22.
        } else {
            0.
        };
        let size = vec2(198., 126. + 30. + coordinate_height + extra);
        if zone.width() < size.x + 16. || zone.height() < size.y + 16. {
            return Rect::NOTHING;
        }
        let scale = painter.ctx().pixels_per_point();
        let gap = (vec2(10., 20.) * scale).round() / scale;
        let mut anchor = q + gap;
        if anchor.x + size.x >= zone.right() - 1. / scale {
            anchor.x = q.x - size.x - gap.x;
        }
        if anchor.y + size.y >= zone.bottom() - 1. / scale {
            anchor.y = q.y - size.y - gap.y;
        }
        let mut frame = Rect::from_min_size(anchor.clamp(zone.min, zone.max - size), size);
        let overlaps = |r: Rect| guides.iter().any(|g| r.intersects(*g));
        if overlaps(frame) {
            let opposite = q + (q - anchor) - size;
            for pos in [
                pos2(opposite.x, anchor.y),
                pos2(anchor.x, opposite.y),
                opposite,
            ] {
                let candidate = Rect::from_min_size(pos, size);
                if zone.contains_rect(candidate) && !overlaps(candidate) {
                    frame = candidate;
                    break;
                }
            }
        }
        let anchor = frame.min;
        let outline = Stroke::new(1., Color32::from_rgb(104, 108, 116));
        painter.rect(
            frame,
            6.,
            Color32::from_rgba_unmultiplied(30, 32, 36, 250),
            outline,
            StrokeKind::Inside,
        );
        let lens = Rect::from_min_size(anchor, vec2(size.x, 126.));
        let center = lens.center();
        let zoom = self.capture.magnification.clamp(1, 100) as f32;
        let source = Rect::from_center_size(p + Vec2::splat(0.5), lens.size() / zoom);
        let projection = RectTransform::from_to(source, lens);
        let detail = painter.with_clip_rect(lens);
        detail.rect_filled(lens, 0., Color32::BLACK);
        for tile in &self.backdrop {
            if tile.area.intersects(source) {
                tile.paint(&detail, projection);
            }
        }
        if self.capture.magnifier_annotations && !self.hide_marks {
            for tile in &self.overlay {
                if tile.area.intersects(source) {
                    tile.paint(&detail, projection);
                }
            }
            if let Some(mark) = self.preview_mark() {
                mark.preview(&detail, projection);
            }
        }
        if self.capture.magnifier_annotation_controls {
            self.draw_mark_handles(&detail, projection);
        }
        if let Some(selection) = active {
            let bounds = projection.transform_rect(selection);
            let style = appearance(painter.ctx());
            let border = color(style.border.unwrap_or(style.accent));
            if self.capture.magnifier_selection_border && style.width > 0. {
                detail.rect_stroke(
                    bounds,
                    0.,
                    (zoom * style.width, border),
                    StrokeKind::Outside,
                );
            }
            if self.capture.magnifier_selection_handles
                && self.selected.is_some()
                && self.drag.is_none()
                && self.tool == Tool::Move
            {
                for (_, point) in Grip::handles(bounds) {
                    detail.circle_filled(point, 5. * zoom, border);
                }
            }
        }
        let cell = Rect::from_center_size(center, Vec2::splat(zoom));
        if self.capture.magnifier_crosshair {
            let axis = Color32::from_rgba_unmultiplied(48, 137, 255, 110);
            for r in [
                Rect::from_min_max(pos2(lens.left(), cell.top()), cell.left_bottom()),
                Rect::from_min_max(cell.right_top(), pos2(lens.right(), cell.bottom())),
                Rect::from_min_max(pos2(cell.left(), lens.top()), cell.right_top()),
                Rect::from_min_max(cell.left_bottom(), pos2(cell.right(), lens.bottom())),
            ] {
                detail.rect_filled(r, 0., axis);
            }
        }
        if self.capture.magnifier_grid {
            let grid = Stroke::new(0.5, color(self.capture.magnifier_grid_color));
            let mut x = cell.left() - (lens.width() / (zoom * 2.)).ceil() * zoom;
            let mut y = cell.top() - (lens.height() / (zoom * 2.)).ceil() * zoom;
            while x <= lens.right() {
                detail.vline(x, lens.y_range(), grid);
                x += zoom;
            }
            while y <= lens.bottom() {
                detail.hline(lens.x_range(), y, grid);
                y += zoom;
            }
        }
        if self.capture.magnifier_center_pixel {
            detail.rect_stroke(
                cell.expand(1.),
                0.,
                (2., Color32::WHITE),
                StrokeKind::Inside,
            );
            detail.rect_stroke(cell, 0., (1., Color32::BLACK), StrokeKind::Inside);
        }
        detail.rect_stroke(lens, 0., outline, StrokeKind::Inside);
        if self.capture.magnifier_coordinates {
            let location = if let Some(area) = active.filter(|_| self.relative) {
                p - area.min.to_vec2()
            } else {
                origin + p.to_vec2()
            }
            .floor();
            painter.text(
                lens.center_bottom() + vec2(0., 5.),
                Align2::CENTER_TOP,
                format!("({}, {})", location.x as i32, location.y as i32),
                FontId::proportional(12.),
                Color32::WHITE,
            );
        }
        let (color, value) = self.color_at(p, active);
        let label = painter.layout_no_wrap(value, FontId::proportional(12.), Color32::WHITE);
        let left = center.x - (label.size().x.min(size.x - 34.) + 24.) / 2.;
        let top = lens.bottom() + 6. + coordinate_height;
        painter.rect(
            Rect::from_min_size(pos2(left, top + 1.), Vec2::splat(15.)),
            0.,
            color,
            (1., Color32::WHITE),
            StrokeKind::Inside,
        );
        let captions = painter.with_clip_rect(frame.shrink(6.));
        captions.galley(pos2(left + 23., top), label, Color32::WHITE);
        let mut y = frame.bottom() - extra;
        for (keys, label) in shortcuts.into_iter().flatten() {
            captions.text(
                pos2(center.x, y),
                Align2::CENTER_TOP,
                format!("{keys}: {label}"),
                FontId::proportional(11.),
                Color32::from_rgb(204, 207, 212),
            );
            y += 20.;
        }
        frame
    }

    pub(super) fn clear_marks(&mut self) {
        if self.marks.is_empty() {
            return;
        }
        let undo = self.change(Change::Restore);
        self.undo.push(undo);
        self.redo.clear();
    }

    pub(super) fn text_input(&mut self, ctx: &Context, map: RectTransform) {
        let mut apply = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Enter));
        let mut cancel = ctx.input(|i| i.key_pressed(Key::Escape));
        let draft = self.input.as_mut().unwrap();
        let hint = match draft.tool {
            Tool::Arrow => tr!(enter_an_arrow_comment),
            Tool::Number => tr!(enter_a_number),
            _ => tr!(enter_text_or_a_watermark),
        };
        Area::new(egui::Id::unique("selection-text-input"))
            .fixed_pos(map.transform_pos(draft.points[0]))
            .fade_in(false)
            .show(ctx, |ui| {
                Frame::popup(ui.style()).show(ui, |ui| {
                    let response = ui.add(
                        egui::TextEdit::multiline(&mut draft.text)
                            .desired_rows(2)
                            .desired_width(290.)
                            .hint_text(hint)
                            .font(FontId::proportional(18.))
                            .char_limit(4096),
                    );
                    if !response.has_focus() {
                        response.request_focus();
                    }
                    ui.horizontal(|ui| {
                        apply |= ui
                            .button(tr!(apply))
                            .on_hover_text(if cfg!(target_os = "macos") {
                                "⌘+Enter"
                            } else {
                                "Ctrl+Enter"
                            })
                            .clicked();
                        cancel |= ui.button(tr!(cancel)).clicked();
                    });
                });
            });
        if apply || cancel {
            let draft = self.input.take().unwrap();
            let editing = self.editing.take();
            if apply && !cancel && (draft.tool == Tool::Arrow || !draft.text.trim().is_empty()) {
                if let Some(index) = editing {
                    self.modify(index, draft);
                } else {
                    self.add(draft);
                }
            }
        }
    }

    pub(super) fn display_keys(&mut self, ctx: &Context) {
        ctx.input(|i| {
            if i.modifiers.shift {
                let modifier = i.modifiers.command
                    || i.modifiers.alt
                    || i.events
                        .iter()
                        .any(|e| matches!(e, Event::Key { pressed: true, .. }));
                if modifier {
                    self.shift_down = None;
                } else if self.shift_pending.is_none() {
                    self.shift_down = Some(Instant::now());
                }
                let unmodified = !modifier
                    && !i.pointer.any_down()
                    && self.drag.is_none()
                    && self.line.is_none()
                    && !i.events.iter().any(|e| {
                        matches!(e, Event::PointerButton { .. } | Event::MouseWheel { .. })
                    });
                *self.shift_pending.get_or_insert(true) &= unmodified;
            } else {
                self.shift_down = None;
                if self.shift_pending.take() == Some(true)
                    && i.modifiers.is_none()
                    && crate::input_runtime::shift_cycles_color()
                {
                    self.capture.next_color_format();
                }
            }
            for event in &i.events {
                let Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    repeat: false,
                    ..
                } = event
                else {
                    continue;
                };
                if *key == Key::F1 && modifiers.is_none() {
                    self.capture.selection_hints = (self.capture.selection_hints + 1) % 3;
                }
                if *key == Key::Tab
                    && modifiers.shift
                    && !modifiers.command
                    && !modifiers.alt
                    && self.line.is_none()
                    && !matches!(self.drag, Some(Drag::Ink(_) | Drag::Adjust { .. }))
                {
                    self.capture.snapping_mode = (self.capture.snapping_mode + 1) % 4;
                    self.status = match self.capture.snapping_mode {
                        1 => tr!(snap_to_horizontal_edges),
                        2 => tr!(snap_to_vertical_edges),
                        3 => tr!(capture_snap_to_edges),
                        _ => tr!(edge_snapping_off),
                    }
                    .into();
                }
            }
        });
        if let Some(down) = self.shift_down {
            if let Some(delay) = Duration::from_millis(200).checked_sub(down.elapsed()) {
                ctx.request_repaint_after(delay);
            }
        }
    }

    pub(super) fn keys(
        &mut self,
        ctx: &Context,
        map: RectTransform,
        p: Pos2,
        blocked: bool,
        action: &mut Option<Action>,
    ) {
        if action.is_some() || ctx.memory(|m| m.top_modal_layer().is_some()) {
            return;
        }
        let (keys, copy, right) = ctx.input(|i| {
            let keys = i
                .events
                .iter()
                .filter_map(|e| {
                    if let Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        repeat,
                        physical_key,
                        ..
                    } = e
                    {
                        if *repeat {
                            let move_selection = matches!(
                                key,
                                Key::ArrowDown | Key::ArrowUp | Key::ArrowLeft | Key::ArrowRight
                            );
                            let move_pointer = !modifiers.command
                                && matches!(key, Key::W | Key::A | Key::S | Key::D);
                            if !move_selection && !move_pointer {
                                return None;
                            }
                        }
                        let key = if modifiers.shift && !modifiers.command {
                            match physical_key {
                                Some(
                                    k @ (Key::Num0
                                    | Key::Num1
                                    | Key::Num2
                                    | Key::Num3
                                    | Key::Num4
                                    | Key::Num5
                                    | Key::Num6
                                    | Key::Num7
                                    | Key::Num8
                                    | Key::Num9
                                    | Key::OpenBracket
                                    | Key::Minus
                                    | Key::Equals),
                                ) => *k,
                                _ => *key,
                            }
                        } else {
                            *key
                        };
                        Some((key, *modifiers))
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            (
                keys,
                i.events.contains(&Event::Copy),
                !blocked && i.pointer.secondary_pressed(),
            )
        });
        if right && self.line.is_some() {
            if self.line.as_ref().is_some_and(Mark::point_line) {
                self.line = None;
            } else {
                self.finish_line();
            }
            return;
        }
        let cancel = right
            || keys.iter().any(|(key, m)| {
                *key == Key::Escape
                    || (*key == Key::W && self.is_screenshot() && m.command && !m.shift && !m.alt)
            });
        let clear = keys
            .iter()
            .any(|(key, m)| matches!(key, Key::Delete | Key::Backspace) && m.is_none());
        if cancel || (clear && (self.drag.is_some() || self.line.is_some())) {
            self.back(action);
            return;
        }
        if self.drag.is_some() {
            return;
        }
        if let Some(index) = self.focused_mark.filter(|_| clear) {
            self.delete_stroke(index);
            return;
        }
        let tool = self.property_tool();
        if matches!(tool, Tool::Line | Tool::Polyline)
            && self.current_style(tool).line.pattern != ink::FILLED_PATH
            && keys.iter().any(|(key, m)| *key == Key::Tab && m.is_none())
        {
            let mut style = self.current_style(tool);
            style.line.toggle_endpoints(ctx);
            self.store_style(ctx, tool, style);
            return;
        }
        if let Some(line) = &self.line {
            if !line.point_line()
                && keys
                    .iter()
                    .any(|(key, m)| *key == Key::Enter && m.is_none())
            {
                self.finish_line();
            }
            return;
        }
        if copy && self.is_screenshot() {
            self.candidate_action(p, Action::Copy, action);
            return;
        }
        for (key, m) in keys {
            if key == Key::W && m.alt && !m.command && !m.shift && self.can_pin_window() {
                *action = Some(Action::WindowPin);
                return;
            }
            let arrows = matches!(
                key,
                Key::ArrowDown | Key::ArrowUp | Key::ArrowLeft | Key::ArrowRight
            );
            if m.alt && !arrows || m.command && m.shift && !matches!(key, Key::Z | Key::S) {
                continue;
            }
            if self.is_screenshot() {
                let output = match (key, m.command, m.shift) {
                    (Key::C, true, false) => Some(Action::Copy),
                    (Key::C, false, true) => Some(Action::CopyText),
                    (Key::P, true, false) => Some(Action::Print),
                    (Key::T, true, false) => Some(Action::Pin),
                    (Key::S, true, false) => Some(Action::SaveAs),
                    (Key::S, true, true) => Some(Action::Save),
                    (Key::G, false, false) => Some(Action::Record(Mode::Video)),
                    (Key::L, false, false) => Some(Action::Record(Mode::Scroll)),
                    (Key::Q, true, false) => Some(Action::Translate),
                    (Key::Q, false, true) => Some(Action::Table),
                    (Key::F, false, true) => Some(Action::Formula),
                    (Key::Q, false, false) => {
                        self.toggle_codes();
                        return;
                    }
                    _ => None,
                };
                if let Some(output) = output {
                    self.candidate_action(p, output, action);
                    return;
                }
            }
            match key {
                Key::Backtick
                    if m.is_none()
                        && self.history_image.is_none()
                        && (cfg!(windows) || !Snapshot::use_hdr(self.mode, &self.capture))
                        && !desktop::portal_session() =>
                {
                    self.toggle_cursor(action);
                    self.status = if self.source.cursor {
                        tr!(cursor_included)
                    } else {
                        tr!(cursor_hidden)
                    }
                    .into();
                }
                Key::F5 if m.is_none() && self.history_image.is_none() => {
                    *action = Some(Action::Refresh)
                }
                #[cfg(any(windows, target_os = "linux"))]
                Key::Tab
                    if !m.command
                        && !m.shift
                        && (!cfg!(target_os = "linux")
                            || self.screen && !desktop::portal_session()) =>
                {
                    self.snap = true;
                    self.controls = !self.controls;
                    self.remember_detection_mode();
                    self.status = if self.controls {
                        tr!(detect_controls)
                    } else {
                        tr!(detect_windows)
                    }
                    .into();
                }
                #[cfg(target_os = "macos")]
                Key::Tab if !m.command && !m.shift => {
                    self.toggle_controls(!self.controls);
                    self.remember_detection_mode();
                }
                #[cfg(not(any(windows, target_os = "macos")))]
                Key::Tab if m.is_none() => {
                    self.snap = !self.snap;
                    self.remember_detection_mode();
                    self.status = if self.snap {
                        tr!(detect_windows)
                    } else {
                        tr!(window_detection_off)
                    }
                    .into();
                }
                Key::Space if m.is_none() => self.show_bar = !self.show_bar,
                Key::P if m.is_none() => self.relative = !self.relative,
                Key::A if m.command => {
                    let monitor = self.display(p);
                    self.clear_target();
                    self.outline.reset();
                    self.overlay.clear();
                    if self.selected == Some(monitor) {
                        self.set_area(self.clip);
                    } else {
                        self.set_area(monitor);
                    }
                }
                Key::C if !m.command && !m.shift => {
                    let active = self
                        .selected
                        .or_else(|| self.snap.then(|| self.snap_rect(p)));
                    let color = self.color_at(self.snap_point(p), active).1;
                    ctx.copy_text(color.clone());
                    self.status = tr!(capture_color_copied, color);
                }
                Key::Comma | Key::Period if m.is_none() && self.is_screenshot() => {
                    self.browse_screenshot(ctx, key == Key::Comma);
                }
                Key::R if !m.command && self.marks.is_empty() => {
                    if let Some(switch) = self.recall(ctx, m.shift) {
                        *action = Some(switch);
                        return;
                    }
                }
                Key::H if m.is_none() => self.capture.next_color_format(),
                Key::W | Key::A | Key::S | Key::D if !m.command && !desktop::portal_session() => {
                    let delta = match key {
                        Key::W => -Vec2::Y,
                        Key::S => Vec2::Y,
                        Key::A => -Vec2::X,
                        _ => Vec2::X,
                    };
                    let q = (p + delta * if m.shift { 10. } else { 1. })
                        .max(self.clip.min)
                        .min(self.clip.max - Vec2::splat(1.));
                    ctx.send_viewport_cmd(ViewportCommand::CursorPosition(map.transform_pos(q)));
                }
                Key::Enter if m.is_none() => {
                    self.candidate_action(p, Action::Confirm, action);
                    return;
                }
                Key::Backspace | Key::Delete if m.is_none() => self.reset(),
                _ if self.selected.is_none() => {}
                Key::ArrowDown | Key::ArrowUp | Key::ArrowLeft | Key::ArrowRight => {
                    if self.fixed_size.is_some() && (m.command || m.shift) {
                        continue;
                    }
                    let dir = match key {
                        Key::ArrowDown => Vec2::Y,
                        Key::ArrowUp => -Vec2::Y,
                        Key::ArrowLeft => -Vec2::X,
                        _ => Vec2::X,
                    };
                    let d = dir * if m.alt { 10. } else { 1. };
                    if let Some(index) = self.focused_mark {
                        if !m.command && !m.shift {
                            let mark = &self.marks[index];
                            let area = Rect::from_points(&mark.points);
                            let clip = self.ink_clip();
                            let delta = d
                                .max((clip.min - area.min).min(Vec2::ZERO))
                                .min((clip.max - area.max).max(Vec2::ZERO));
                            if delta != Vec2::ZERO {
                                let mut moved = mark.clone();
                                for p in &mut moved.points {
                                    *p += delta;
                                }
                                self.modify(index, moved);
                            }
                        }
                        continue;
                    }
                    self.set_area(geometry::nudge(
                        self.selected.unwrap(),
                        d,
                        self.clip,
                        m.command,
                        m.shift,
                    ));
                }
                _ if !self.is_screenshot() => {}
                Key::E if m.command && self.annotation.secondary_editing != 2 => {
                    self.tool = if self.tool == Tool::Adjust {
                        Tool::Move
                    } else {
                        Tool::Adjust
                    }
                }
                Key::Minus if m.shift => self.tool = Tool::Watermark,
                Key::Plus | Key::Equals if m.shift => self.tool = Tool::Magnify,
                Key::OpenBracket | Key::OpenCurlyBracket if m.shift => {
                    *action = Some(Action::Privacy)
                }
                Key::Z if m.command && m.shift => self.clear_marks(),
                Key::Z if m.command => self.undo(),
                Key::Y if m.command => self.redo(),
                _ if m.shift => {
                    self.tool = match key {
                        Key::Num1 => Tool::Rectangle,
                        Key::Num2 => Tool::Polyline,
                        Key::Num3 => Tool::Arrow,
                        Key::Num4 => Tool::Number,
                        Key::Num5 => Tool::Pen,
                        Key::Num6 => Tool::Marker,
                        Key::Num7 => Tool::Mosaic,
                        Key::Num8 => Tool::Text,
                        Key::Num9 => Tool::Eraser,
                        Key::Num0 => Tool::Spotlight,
                        _ => self.tool,
                    };
                }
                _ => {}
            }
        }
    }

    fn candidate_action(&mut self, p: Pos2, output: Action, action: &mut Option<Action>) {
        if self.selected.is_none() && self.snap {
            self.remember_target(p);
            let mut area = self.snap_click_rect(p);
            if let Some(ratio) = self.ratio {
                area = geometry::fit_ratio(area, ratio, area.center());
            }
            self.set_area(area);
        }
        if self.selected.is_some() {
            *action = Some(output);
        }
    }

    fn finish_line(&mut self) {
        if let Some(mark) = self.line.take() {
            if mark.points.len() > 1 {
                self.add(mark);
            }
        }
    }

    fn back(&mut self, action: &mut Option<Action>) {
        if self.moving_mark().is_some() {
            self.overlay.clear();
        }
        if let Some(drag) = self.drag.take() {
            if let Drag::Select { base, .. } = drag {
                if base.is_positive() {
                    self.set_area(base);
                } else {
                    self.reset();
                }
            }
            return;
        }
        if self.line.take().is_some() || self.focused_mark.take().is_some() {
            return;
        }
        if self.tool != Tool::Move {
            self.tool = Tool::Move;
            self.drag = None;
        } else if self.selected.is_some() {
            self.reset();
        } else {
            *action = Some(Action::Cancel);
        }
    }

    pub(super) fn can_edit(&self, mark: &Mark) -> bool {
        self.annotation.secondary_editing != 2
            && (self.tool == Tool::Adjust || matches!(self.annotation.secondary_editing, 1 | 4))
            && (self.annotation.secondary_editing != 4 || mark.tool == Tool::Text)
            && (self.annotation.eraser_secondary_editing_enabled || mark.tool != Tool::Eraser)
            && (matches!(self.tool, Tool::Move | Tool::Adjust)
                || (!matches!(mark.tool, Tool::Pen | Tool::Watermark) && !mark.pixel_brush()))
    }

    fn editable_at(&self, p: Pos2) -> Option<usize> {
        if self.hide_marks
            || self.line.is_some()
            || matches!(self.tool, Tool::Pen | Tool::DeleteStroke)
            || self.tool == Tool::Eraser && !self.styles[self.tool].effect.rectangle
            || palette::canonical(self.tool) == Tool::Mosaic && self.styles[self.tool].effect.brush
        {
            return None;
        }
        if let Some(index) = self.focused_mark {
            if self.mark_handle_at(&self.marks[index], p).is_some() {
                return Some(index);
            }
        }
        self.marks.iter().rposition(|mark| {
            (matches!(self.tool, Tool::Move | Tool::Adjust)
                || palette::canonical(self.tool) == palette::canonical(mark.tool))
                && self.can_edit(mark)
                && (mark.near(p) || self.mark_handle_at(mark, p).is_some())
        })
    }

    pub(super) fn ink_clip(&self) -> Rect {
        if self.annotation.limit_to_selection {
            self.selected.unwrap_or(self.clip)
        } else {
            self.clip
        }
    }

    pub(super) fn wheel(&mut self, ctx: &Context, p: Pos2) {
        if self.drag.is_some() || self.line.is_some() || self.outline.drawing() {
            return;
        }
        let screenshot = self.is_screenshot();
        let delta = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                Event::MouseWheel {
                    delta, modifiers, ..
                } if delta.y != 0. && (screenshot || modifiers.is_none()) => {
                    Some((delta.y.signum(), true))
                }
                Event::Key {
                    key: Key::Equals | Key::Plus,
                    pressed: true,
                    modifiers,
                    ..
                } if screenshot && modifiers.is_none() => Some((1., false)),
                Event::Key {
                    key: Key::Minus,
                    pressed: true,
                    modifiers,
                    ..
                } if screenshot && modifiers.is_none() => Some((-1., false)),
                _ => None,
            })
        });
        let Some((delta, wheel)) = delta else { return };
        if !screenshot {
            if self.selected.is_none() && self.snap {
                self.cycle_candidate(p, delta);
            }
            return;
        }
        if self.selected.is_some() && (self.tool != Tool::Move || self.focused_mark.is_some()) {
            self.adjust_tool_wheel(ctx, delta);
            return;
        }
        if self.capture.disable_mouse_wheel {
            return;
        }
        if wheel {
            if self
                .last_wheel
                .is_some_and(|time| time.elapsed() < Duration::from_millis(50))
            {
                return;
            }
            self.last_wheel = Some(Instant::now());
        }
        if let Some(area) = self.selected {
            if self.fixed_size.is_none() && self.capture.wheel_functions & 2 != 0 {
                let next = area.expand(delta);
                if next.width() >= 5. && next.height() >= 5. && self.clip.contains_rect(next) {
                    self.set_area(next);
                }
            }
        } else if self.snap || self.outline.hover_window() {
            self.cycle_candidate(p, delta);
        }
    }

    pub(super) fn pointer(
        &mut self,
        ctx: &Context,
        map: RectTransform,
        p: Pos2,
        action: &mut Option<Action>,
    ) {
        if ctx.memory(|m| m.top_modal_layer().is_some()) {
            return;
        }
        let (start, held, release, double, shift, middle, secondary) = ctx.input(|i| {
            let button_pos = |pressed: bool| {
                i.events.iter().rev().find_map(|event| match event {
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: down,
                        ..
                    } if *down == pressed && (!pressed || map.to().contains(*pos)) => {
                        Some(map.inverse().transform_pos_clamped(*pos).round())
                    }
                    _ => None,
                })
            };
            (
                button_pos(true),
                i.pointer.primary_down(),
                button_pos(false),
                i.pointer.button_double_clicked(PointerButton::Primary),
                i.modifiers.shift,
                i.pointer.button_clicked(PointerButton::Middle),
                i.pointer.secondary_down() || i.pointer.secondary_pressed(),
            )
        });
        if secondary {
            return;
        }
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        self.update_controls(ctx, p);
        self.wheel(ctx, p);
        let released = release.is_some();
        let p = release.unwrap_or(p);
        let screenshot = self.is_screenshot() && !self.outline.complete();
        let fixed = self.fixed_size.is_some();
        let hit = |selection: &Selection, r: Rect, q: Pos2| {
            let grip = if screenshot {
                let radius = 5. * selection.pointer_scale(r.center().ceil(), map);
                Grip::screenshot(r, q, radius.max(8.))
            } else {
                Grip::at(r, q, 6. * selection.pointer_scale(q, map))
            };
            if fixed && grip != Grip::New {
                Grip::Move
            } else {
                grip
            }
        };
        let grip = self.selected.map_or(Grip::New, |r| hit(self, r, p));
        ctx.set_cursor_icon(if self.editable_at(p).is_some() {
            egui::CursorIcon::Move
        } else if self.tool == Tool::Move {
            grip.cursor()
        } else if self.tool == Tool::Pen && self.annotation.pencil_cursor == 2 {
            egui::CursorIcon::None
        } else {
            egui::CursorIcon::Crosshair
        });
        if self.tool == Tool::Pen && self.annotation.pencil_cursor != 1 {
            let painter = ctx.layer_painter(egui::LayerId::background());
            let radius = (map.scale().x * self.styles[Tool::Pen].width * 0.5).max(1.5);
            let center = map.transform_pos(p);
            painter.circle_stroke(center, radius + 1., (1., Color32::WHITE));
            painter.circle_stroke(center, radius, (1., Color32::BLACK));
        }
        if middle && self.is_screenshot() && self.drag.is_none() && self.line.is_none() {
            if let Some(output) = click_action(self.capture.middle_click_action) {
                self.candidate_action(p, output, action);
            }
            return;
        }
        let ink_clip = self.ink_clip();
        if let Some(line) = self.line.as_mut().filter(|mark| mark.point_line()) {
            if double {
                self.line = None;
                if self.is_screenshot() {
                    *action = click_action(self.capture.double_click_action);
                }
            } else if let Some(end) = start {
                line.update(end, shift, ink_clip);
                if line.end().distance(line.points[0]) > 2. {
                    self.finish_line();
                }
            }
            return;
        }
        if let Some(origin) = start {
            let grip = self.selected.map_or(Grip::New, |r| hit(self, r, origin));
            self.status.clear();
            self.focused_mark = self.editable_at(origin).filter(|_| {
                ink_clip.contains(origin) && (self.tool != Tool::Move || grip == Grip::Move)
            });
            if let Some(index) = self.focused_mark {
                self.drag = Some(Drag::Adjust {
                    index,
                    anchor: origin,
                    draft: self.marks[index].clone(),
                });
            } else if self.tool == Tool::Move || self.selected.is_none() {
                let base = self.selected.unwrap_or(Rect::NOTHING);
                if grip == Grip::New
                    && base.is_positive()
                    && (fixed
                        || self.outline.complete()
                        || (screenshot && !self.capture.expand_on_outside_click))
                {
                    return;
                }
                if grip == Grip::New && !(screenshot && base.is_positive()) {
                    self.remember_target(origin);
                }
                let hits = if grip == Grip::New && !base.is_positive() {
                    self.point_hits(origin)
                } else {
                    [None; 2]
                };
                self.drag = Some(Drag::Select {
                    grip,
                    base,
                    anchor: snapping::aligned_point(origin, hits),
                    hits,
                    pressed: origin,
                    candidate: (grip == Grip::New
                        && self.snap
                        && !(screenshot && base.is_positive()))
                    .then(|| self.snap_click_rect(origin)),
                    moved: false,
                });
            } else if ink_clip.contains(origin) {
                let mut mark = self.mark(origin);
                mark.options.line = self.styles[self.tool].line;
                mark.options.effect = self.styles[self.tool].effect;
                match self.tool {
                    Tool::Adjust => {}
                    Tool::Text | Tool::Watermark => self.input = Some(mark),
                    Tool::Number => {
                        mark.text = self.next_number();
                        self.drag = Some(Drag::Ink(mark));
                    }
                    Tool::DeleteStroke => {
                        if let Some(index) = self.marks.iter().rposition(|m| m.near(origin)) {
                            self.delete_stroke(index);
                        }
                    }
                    Tool::Polyline => {
                        if let Some(line) = self.line.as_mut() {
                            if line.points.last() != Some(&origin) {
                                line.points.push(origin);
                            }
                        } else {
                            self.line = Some(mark);
                        }
                    }
                    _ => self.drag = Some(Drag::Ink(mark)),
                }
            }
        }
        if let Some(mut drag) = self.drag.take() {
            match &mut drag {
                Drag::Select {
                    grip,
                    base,
                    anchor,
                    pressed,
                    candidate,
                    hits,
                    moved,
                } => {
                    let expanding = *grip == Grip::New && screenshot && base.is_positive();
                    let threshold = if screenshot && base.is_positive() {
                        0.
                    } else {
                        4. * self.pointer_scale(*pressed, map)
                    };
                    *moved |= (p - *pressed).length_sq() > threshold * threshold;
                    if *moved || expanding {
                        let mut delta = p - *anchor;
                        let (handle, initial) = if expanding {
                            let start = Rect::from_min_size(*anchor, Vec2::splat(1.));
                            (
                                Grip::outside(*base, *anchor),
                                base.union(start).intersect(self.clip),
                            )
                        } else {
                            (*grip, *base)
                        };
                        if handle == Grip::Move && shift && screenshot {
                            if delta.x.abs() > delta.y.abs() {
                                delta.y = 0.;
                            } else {
                                delta.x = 0.;
                            }
                        }
                        let (area, aligned) = self.snap_drag(handle, initial, *anchor, delta);
                        *hits = aligned;
                        if area.is_positive() {
                            self.set_area(area);
                        } else {
                            self.selected = None;
                            self.overlay.clear();
                        }
                    } else if released {
                        if let Some(mut area) = *candidate {
                            if let Some(ratio) = self.ratio {
                                area = geometry::fit_ratio(area, ratio, area.center());
                            }
                            self.set_area(area);
                        }
                    }
                    if released && self.selected.is_some() {
                        if self.mode.auto_publish() {
                            *action = Some(Action::Confirm);
                        } else if double && !shift && *grip != Grip::New {
                            self.set_area(*base);
                            *action = if self.is_screenshot() {
                                click_action(self.capture.double_click_action)
                            } else {
                                Some(Action::Confirm)
                            };
                        }
                    }
                }
                Drag::Ink(mark) => {
                    if shift && mark.tool == Tool::Pen {
                        let origin = mark.points[0];
                        let delta = p - origin;
                        let step: f32 = match self.annotation.pencil_shift_mode {
                            1 => 45.,
                            2 => 30.,
                            3 => 15.,
                            4 => 10.,
                            5 => 5.,
                            _ => 0.,
                        };
                        let end = if step == 0. {
                            p
                        } else {
                            let step = step.to_radians();
                            origin
                                + Vec2::angled((delta.angle() / step).round() * step)
                                    * delta.length()
                        };
                        mark.points.truncate(1);
                        mark.update(end, false, ink_clip);
                    } else {
                        if mark.freehand() {
                            ctx.input(|i| {
                                let mut active = start.is_none();
                                for event in &i.events {
                                    match event {
                                        Event::PointerButton {
                                            button: PointerButton::Primary,
                                            pressed,
                                            ..
                                        } => active = *pressed,
                                        Event::PointerMoved(pos) if active => {
                                            mark.update(
                                                map.inverse().transform_pos_clamped(*pos).round(),
                                                false,
                                                ink_clip,
                                            );
                                        }
                                        _ => {}
                                    }
                                }
                            });
                        }
                        mark.update(p, shift, ink_clip);
                    }
                    if released
                        && self.annotation.quick_settings_enabled
                        && matches!(mark.tool, Tool::Rectangle | Tool::Ellipse)
                        && mark.points[0].distance(p) < 3.
                        && self.window_at(p).is_some()
                    {
                        let area = self
                            .snap_click_rect(p)
                            .expand(self.annotation.quick_settings_padding)
                            .intersect(ink_clip);
                        if area.is_positive() {
                            mark.points = vec![area.min, area.max];
                        }
                    }
                }
                Drag::Adjust {
                    index,
                    anchor,
                    draft,
                } => {
                    let moved = draft.points != self.marks[*index].points;
                    self.drag_mark(&self.marks[*index], draft, *anchor, p, ink_clip);
                    if moved != (draft.points != self.marks[*index].points) {
                        self.overlay.clear();
                    }
                }
            }
            if held && !released {
                self.drag = Some(drag);
            } else if !released {
                self.drag = Some(drag);
                self.back(action);
            } else if let Drag::Ink(mark) = drag {
                if mark.point_line() && mark.end().distance(mark.points[0]) <= 2. {
                    self.line = Some(mark);
                } else if mark.freehand()
                    || mark.tool == Tool::Number
                    || mark.end() != mark.points[0]
                {
                    self.add(mark);
                }
            } else if let Drag::Adjust { index, draft, .. } = drag {
                if double
                    && draft.points == self.marks[index].points
                    && (matches!(draft.tool, Tool::Text | Tool::Watermark | Tool::Number)
                        || (draft.tool == Tool::Arrow
                            && self.annotation.arrow_double_click_comment_enabled))
                {
                    self.editing = Some(index);
                    self.input = Some(draft);
                } else if draft.points != self.marks[index].points {
                    self.modify(index, draft);
                }
            }
        }
        if double
            && self
                .line
                .as_ref()
                .is_some_and(|mark| mark.tool == Tool::Polyline)
        {
            self.finish_line();
        }
    }
}
