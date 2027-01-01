use super::*;
use egui::{Area, Frame, Sense};
use ritsukage_recognition_core::RecognitionItem;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

const PADDING: f32 = 4.;
const GAP: f32 = 3.;

fn place(zone: Rect, size: Vec2, selected: Option<Rect>, toolbar: Rect) -> Pos2 {
    // Match SelectionOptionsBar's six anchors. Keep resize handles accessible
    // even when the selection spans the entire display.
    let center = zone.center().x - size.x * 0.5;
    let min = zone.min + Vec2::splat(12.);
    let max = (zone.max - size - Vec2::splat(12.)).max(min);
    let mut best = min;
    let mut best_score = (f32::INFINITY, usize::MAX, f32::INFINITY);
    for y in [min.y, max.y] {
        for x in [center, min.x, max.x] {
            let at = pos2(x.clamp(min.x, max.x), y);
            let frame = Rect::from_min_size(at, size);
            let overlap = |r: Rect| r.width().max(0.) * r.height().max(0.);
            let blocked = overlap(frame.expand(6.).intersect(toolbar));
            let (handles, covered) = selected.map_or((0, 0.), |r| {
                let handles = Grip::handles(r)
                    .iter()
                    .filter(|(_, point)| frame.expand(10.).contains(*point))
                    .count();
                (handles, overlap(frame.expand(12.).intersect(r)))
            });
            let score = (blocked, handles, covered);
            if score < best_score {
                best_score = score;
                best = at;
            }
        }
    }
    best
}

#[derive(Clone, Copy)]
enum OptionButton {
    Cursor,
    Detect,
    Source,
    Geometry,
}

impl OptionButton {
    fn content(self, selection: &Selection) -> (&'static str, bool, &'static str) {
        let window = selection.pick_window || selection.return_screen.is_some();
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        let controls = selection.controls;
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        let controls = false;
        let can_detect = cfg!(any(windows, target_os = "macos", target_os = "linux"));
        match self {
            Self::Cursor => (tr!(cursor), selection.source.cursor, tr!(show_cursor)),
            Self::Detect => (
                if can_detect { tr!(controls) } else { tr!(snap) },
                selection.snap && (!can_detect || controls),
                if can_detect {
                    tr!(recognize_controls)
                } else {
                    tr!(auto_detect_windows)
                },
            ),
            Self::Source => (
                if window { tr!(window) } else { tr!(screen) },
                window,
                tr!(region_capture_source),
            ),
            Self::Geometry => (
                tr!(region_geometry),
                selection.show_size,
                tr!(position_and_size),
            ),
        }
    }

    fn icon_size(self, height: f32) -> f32 {
        if matches!(self, Self::Geometry) {
            14.
        } else {
            (height - 18.).max(10.)
        }
    }

    fn show(self, selection: &mut Selection, ui: &Ui, rect: Rect, action: &mut Option<Action>) {
        let (label, active, tip) = self.content(selection);
        let enabled = match self {
            Self::Geometry => selection.selected.is_some() && !selection.pick_window,
            Self::Source => selection.marks.is_empty() && !selection.outline.complete(),
            _ => true,
        };
        let response = ui.interact(
            rect,
            ui.scope_id().with(label),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let response = response.on_hover_ui(|ui| {
            let command = match self {
                Self::Cursor => "togglecursor",
                Self::Detect => "togglecontrols",
                Self::Source => "togglesource",
                Self::Geometry => "",
            };
            let keys = crate::input_runtime::selection_shortcuts(command);
            if keys.is_empty() {
                ui.label(tip);
            } else {
                ui.label(format!("{tip} ({keys})"));
            }
            if matches!(self, Self::Detect) && selection.capture.wheel_functions & 1 != 0 {
                ui.label(tr!(capture_control_hierarchy_hint));
            }
        });
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
        let painter = ui.painter();
        if enabled && active {
            painter.rect_filled(rect, 4., Color32::from_rgb(48, 108, 184));
        } else if enabled && response.hovered() {
            painter.rect_filled(rect, 4., Color32::from_white_alpha(26));
        }
        let extent = self.icon_size(rect.height());
        let icon = Rect::from_center_size(
            rect.left_center() + vec2(6. + extent / 2., 0.),
            Vec2::splat(extent),
        );
        let ink = if enabled {
            Color32::WHITE
        } else {
            Color32::from_white_alpha(104)
        };
        let stroke = Stroke::new(1.3, ink);
        match self {
            Self::Source => {
                painter.rect_stroke(icon.shrink2(vec2(0., 2.)), 1., stroke, StrokeKind::Inside);
                let foot = icon.center_bottom() - vec2(0., 0.5);
                painter.line_segment([foot - vec2(3., 0.), foot + vec2(3., 0.)], stroke);
            }
            Self::Geometry => {
                let icons = selection
                    .toolbar_icons
                    .get_or_insert_with(|| palette::atlas(ui.ctx()));
                painter.image(icons.id(), icon, palette::uv(21), ink);
            }
            _ if active => {
                let c = icon.center();
                painter.add(egui::Shape::line(
                    vec![c - vec2(4., 0.), c + vec2(-1., 3.), c + vec2(4., -3.)],
                    stroke,
                ));
            }
            _ => {}
        }
        painter.text(
            icon.right_center() + vec2(5., 0.),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(12.),
            ink,
        );
        if !enabled {
            return;
        }
        if response.clicked() {
            match self {
                Self::Cursor => {
                    selection.toggle_cursor(action);
                }
                Self::Detect => {
                    selection.status.clear();
                    #[cfg(any(windows, target_os = "linux"))]
                    {
                        selection.controls = !(selection.snap && selection.controls);
                        selection.snap = true;
                    }
                    #[cfg(target_os = "macos")]
                    selection.toggle_controls(!(selection.snap && selection.controls));
                    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
                    {
                        selection.snap = !selection.snap;
                    }
                    selection.remember_detection_mode();
                }
                Self::Source => {
                    selection.status.clear();
                    if let Some(mut target) = selection.return_screen {
                        target.cursor = selection.source.cursor;
                        *action = Some(Action::SwitchSource(target));
                    } else {
                        selection.outline.reset();
                        selection.pick_window = !selection.pick_window;
                    }
                }
                Self::Geometry => selection.show_size = !selection.show_size,
            }
        }
    }
}

impl Selection {
    pub(super) fn options(
        &mut self,
        ctx: &Context,
        zone: Rect,
        map: RectTransform,
        action: &mut Option<Action>,
    ) -> Rect {
        let selecting = self.selected.is_none();
        let windows = self.history_image.is_none() && self.screen && !self.windows.is_empty();
        let mode_picker = if self.is_screenshot() && selecting && !self.pick_window {
            self.outline.mode_picker(ctx, zone, windows)
        } else {
            Rect::NOTHING
        };
        let live = self.history_image.is_none()
            && (cfg!(windows) || !Snapshot::use_hdr(self.mode, &self.capture));
        let geometry = self.selected.is_some()
            && !self.pick_window
            && (!self.capture.show_information
                || self.capture.information_items == 0
                || (self.capture.guide_measurements
                    && self.auxiliary(ctx)
                    && self.capture.information_items & 1 == 0));
        let buttons = [
            (!desktop::portal_session() && live).then_some(OptionButton::Cursor),
            (windows && !self.pick_window && !self.outline.active())
                .then_some(OptionButton::Detect),
            (live && (windows || self.return_screen.is_some())).then_some(OptionButton::Source),
            geometry.then_some(OptionButton::Geometry),
        ];
        if buttons.iter().all(Option::is_none) {
            return mode_picker;
        }
        let height: f32 = match appearance(ctx).toolbar_size {
            0 => 26.,
            2 => 38.,
            _ => 30.,
        };
        let usable = (zone.width() - 24. - 2. * PADDING).max(1.);
        let mut row = Vec2::ZERO;
        let mut panel_width = 0_f32;
        let layout = ctx.fonts_mut(|fonts| {
            buttons.map(|item| {
                let button = item?;
                let text = fonts.layout_no_wrap(
                    button.content(self).0.into(),
                    FontId::proportional(12.),
                    Color32::WHITE,
                );
                let width = text.size().x.ceil() + button.icon_size(height) + 17.;
                if row.x > 0. && row.x + width > usable {
                    row.x = 0.;
                    row.y += height + GAP;
                }
                let rect = Rect::from_min_size(Pos2::ZERO + row, vec2(width, height));
                panel_width = panel_width.max(rect.right());
                row.x += width + GAP;
                Some((button, rect))
            })
        });
        let expanded = self.show_size && geometry;
        let rows_height = row.y + height;
        let mut panel_height = rows_height;
        if expanded {
            panel_width = panel_width.max(288_f32.min(usable));
            panel_height += GAP + Self::geometry_height(panel_width);
        }
        let size = vec2(panel_width, panel_height) + Vec2::splat(2. * PADDING);
        let anchor = place(
            zone,
            size,
            self.selected.map(|area| map.transform_rect(area)),
            self.toolbar_bounds(ctx, map, zone),
        );
        // The original options bar stays dark against arbitrary desktop pixels.
        let options = Area::new(egui::Id::unique("selection-options"))
            .fade_in(false)
            .movable(false)
            .fixed_pos(anchor)
            .default_width(size.x)
            .constrain_to(zone.shrink(8.))
            .show(ctx, |ui| {
                Frame::NONE
                    .inner_margin(3)
                    .corner_radius(6)
                    .fill(Color32::from_rgb(32, 34, 38))
                    .stroke(Stroke::new(1., Color32::from_rgb(74, 78, 84)))
                    .show(ui, |ui| {
                        ui.set_width(panel_width);
                        ui.spacing_mut().item_spacing = Vec2::splat(GAP);
                        ui.spacing_mut().interact_size.y = height;
                        let (_, row) = ui.allocate_space(vec2(panel_width, rows_height));
                        for (button, rect) in layout.into_iter().flatten() {
                            button.show(self, ui, rect.translate(row.min.to_vec2()), action);
                        }
                        if expanded {
                            self.size_controls(ui, panel_width);
                        }
                    });
            })
            .response
            .rect;
        if ctx
            .pointer_interact_pos()
            .is_some_and(|p| mode_picker.contains(p))
        {
            mode_picker
        } else {
            options
        }
    }

    fn geometry_height(width: f32) -> f32 {
        if width < 270. {
            132.
        } else {
            100.
        }
    }

    pub(super) fn size_controls(&mut self, ui: &mut Ui, width: f32) {
        let source = if self.screen { self.bounds } else { self.clip };
        let map = RectTransform::from_to(self.clip, source);
        let selected = map.transform_rect(self.selected.unwrap()).round();
        let mut values = region(selected);
        let mut changed = [false; 4];
        let labels = ["X", "Y", tr!(region_width), tr!(height)];
        let limits = [
            source.left() as i32..=source.right() as i32 - 1,
            source.top() as i32..=source.bottom() as i32 - 1,
            1..=source.width() as i32,
            1..=source.height() as i32,
        ];
        ui.spacing_mut().button_padding = vec2(4., 3.);
        ui.style_mut().visuals = egui::Visuals::dark();
        let (_, panel) = ui.allocate_space(vec2(width, Self::geometry_height(width)));
        let col = (width - 14.) / 2.;
        let label_width = ui.fonts_mut(|f| {
            labels
                .iter()
                .map(|label| {
                    f.layout_no_wrap((*label).into(), FontId::proportional(12.), Color32::WHITE)
                        .size()
                        .x
                })
                .fold(0., f32::max)
                .ceil()
                + 6.
        });
        for (i, limit) in limits.into_iter().enumerate() {
            let at = panel.min + vec2(4. + (i % 2) as f32 * (col + 6.), 4. + (i / 2) as f32 * 32.);
            ui.painter().text(
                at + vec2(0., 14.),
                Align2::LEFT_CENTER,
                labels[i],
                FontId::proportional(12.),
                Color32::WHITE,
            );
            let rect = Rect::from_min_size(
                at + vec2(label_width, 0.),
                vec2((col - label_width).max(40.), 28.),
            );
            let (mut field, step) = rect.split_left_right_at_x(rect.right() - 16.);
            if field.width() < 48. {
                field = rect;
            }
            let response = ui.place(
                field,
                egui::DragValue::new(&mut values[i])
                    .min_size(field.size())
                    .range(limit.clone())
                    .update_while_editing(false),
            );
            changed[i] = response.changed();
            if response.lost_focus() {
                ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            }
            if field != rect {
                let (top, bottom) = step.split_top_bottom_at_fraction(0.5);
                for (up, button) in [(true, top), (false, bottom)] {
                    let hit = ui.interact(button, ui.scope_id().with((i, up)), Sense::click());
                    let ink = if hit.hovered() {
                        Color32::WHITE
                    } else {
                        Color32::LIGHT_GRAY
                    };
                    ui.painter().rect_filled(
                        button,
                        2.,
                        if hit.hovered() {
                            Color32::from_gray(84)
                        } else {
                            Color32::from_gray(57)
                        },
                    );
                    let c = button.center();
                    let dy = if up { 1.5 } else { -1.5 };
                    ui.painter().add(egui::Shape::line(
                        vec![c + vec2(-3., dy), c - vec2(0., dy), c + vec2(3., dy)],
                        (1.3, ink),
                    ));
                    if hit.clicked() {
                        values[i] = (values[i] + if up { 1 } else { -1 })
                            .clamp(*limit.start(), *limit.end());
                        changed[i] = true;
                    }
                }
            }
        }
        let at = panel.min + vec2(4., 68.);
        let compact = width < 270.;
        let options_width = if compact { width - 8. } else { width - 96. };
        let ratio_width = (options_width - 4.) * 0.58;
        let option = |label: &str, enabled| {
            egui::Button::new(egui::RichText::new(label).size(12.)).selected(enabled)
        };
        if ui
            .place(
                Rect::from_min_size(at, vec2(ratio_width, 28.)),
                option(tr!(region_lock_aspect_ratio), self.ratio.is_some()),
            )
            .clicked()
        {
            self.ratio = self
                .ratio
                .is_none()
                .then(|| selected.width() / selected.height());
        }
        if ui
            .place(
                Rect::from_min_size(
                    at + vec2(ratio_width + 4., 0.),
                    vec2(options_width - ratio_width - 4., 28.),
                ),
                option(tr!(fixed_size), self.fixed_size.is_some()),
            )
            .clicked()
        {
            self.fixed_size = self
                .fixed_size
                .is_none()
                .then(|| self.selected.unwrap().size());
        }
        let bottom = pos2(panel.right() - 4., at.y + if compact { 32. } else { 0. });
        let rect = Rect::from_min_size(bottom - vec2(84., 0.), Vec2::splat(28.));
        let button = ui.interact(rect, ui.scope_id().with("swap"), Sense::click());
        let c = rect.center();
        if button.hovered() {
            ui.painter()
                .rect_filled(rect, 4., Color32::from_white_alpha(32));
        }
        for sign in [-1., 1.] {
            ui.painter().add(egui::Shape::line(
                vec![
                    c + vec2(-7., -3.) * sign,
                    c + vec2(7., -3.) * sign,
                    c + vec2(3., -7.) * sign,
                ],
                Stroke::new(1.5, Color32::WHITE),
            ));
        }
        let swap = button.on_hover_text(tr!(swap_width_and_height)).clicked();
        let apply = ui
            .place(
                Rect::from_min_size(bottom - vec2(52., 0.), vec2(52., 28.)),
                egui::Button::new(egui::RichText::new(tr!(apply)).size(12.)),
            )
            .clicked();
        if swap {
            values.swap(2, 3);
            self.ratio = self.ratio.map(f32::recip);
        } else if !apply && !changed.contains(&true) {
            return;
        }
        let mut size = vec2(values[2] as f32, values[3] as f32);
        if let Some(ratio) = self.ratio {
            if changed[3] {
                size.x = size.y * ratio;
            } else {
                size.y = size.x / ratio;
            }
            size *= 1_f32
                .min(source.width() / size.x)
                .min(source.height() / size.y);
        }
        let size = size.round().max(Vec2::splat(1.)).min(source.size());
        let origin = pos2(values[0] as f32, values[1] as f32)
            .max(source.min)
            .min(source.max - size);
        let next = map
            .inverse()
            .transform_rect(Rect::from_min_size(origin, size))
            .round();
        if self.fixed_size.is_some() {
            self.fixed_size = Some(next.size());
        }
        self.set_area(next);
    }
}

fn frame_position(zone: Rect, selection: Rect, size: Vec2, occupied: [Rect; 2]) -> Pos2 {
    let min = zone.min + Vec2::splat(4.);
    let max = (zone.max - size - Vec2::splat(4.)).max(min);
    let right = selection.right() + 10.;
    let left = selection.left() - size.x - 10.;
    let top = selection.top();
    let bottom = selection.bottom() - size.y;
    let mut best = min;
    let mut best_score = (f32::INFINITY, f32::INFINITY, f32::INFINITY);
    let mut consider = |x: f32, y: f32| {
        let anchor = pos2(x, y).max(min).min(max);
        let rect = Rect::from_min_size(anchor, size);
        let overlap = |r: Rect| r.width().max(0.) * r.height().max(0.);
        let blocked: f32 = occupied
            .iter()
            .map(|other| overlap(rect.expand(4.).intersect(*other)))
            .sum();
        let covered = overlap(rect.intersect(selection));
        let score = (
            blocked,
            covered,
            (anchor.x - right).abs() + (anchor.y - top).abs(),
        );
        if score < best_score {
            best_score = score;
            best = anchor;
        }
        (blocked == 0. && covered == 0.).then_some(anchor)
    };
    for (x, y) in [
        (right, top),
        (left, top),
        (right, bottom),
        (left, bottom),
        (selection.right() - size.x - 10., top + 10.),
        (selection.left() + 10., top + 10.),
    ] {
        if let Some(clear) = consider(x, y) {
            return clear;
        }
    }
    let [options, toolbar] = occupied;
    for x in [
        right,
        left,
        toolbar.right() + 10.,
        toolbar.left() - size.x - 10.,
        options.right() + 10.,
        options.left() - size.x - 10.,
        min.x,
        max.x,
    ] {
        for y in [
            top,
            bottom,
            selection.top() - size.y - 10.,
            selection.bottom() + 10.,
            toolbar.bottom() + 10.,
            toolbar.top() - size.y - 10.,
            options.bottom() + 10.,
            options.top() - size.y - 10.,
            min.y,
            max.y,
        ] {
            consider(x, y);
        }
    }
    best
}

#[derive(Clone, Copy, PartialEq)]
enum FrameControl {
    Round,
    Ratio,
    Decoration,
    Codes,
    Refresh,
}

impl FrameControl {
    fn draw(self, ui: &mut Ui, selection: &Selection) -> egui::Response {
        let (tip, enabled) = match self {
            Self::Round => (tr!(rounded_corners), selection.capture.frame_round_enabled),
            Self::Ratio => (tr!(region_keep_aspect_ratio), selection.ratio.is_some()),
            Self::Decoration => (tr!(shadow_or_border), selection.decoration_enabled),
            Self::Codes => (
                tr!(capture_toggle_codes_shortcut),
                selection.codes.enabled(selection.capture.code_detection),
            ),
            Self::Refresh => (
                if cfg!(windows) {
                    tr!(hold_to_refresh_f5)
                } else {
                    tr!(refresh_screenshot_f5)
                },
                false,
            ),
        };
        let (rect, hit) = ui.allocate_exact_size(Vec2::splat(32.), Sense::click());
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
        let v = ui.visuals();
        let painter = ui.painter();
        let fill = if enabled {
            v.hyperlink_color
        } else if hit.hovered() {
            v.widgets.hovered.weak_bg_fill
        } else {
            v.window_fill
        };
        let ink = if enabled {
            if fill.intensity() > 0.6 {
                Color32::BLACK
            } else {
                Color32::WHITE
            }
        } else {
            v.widgets.noninteractive.fg_stroke.color
        };
        let icon = rect.shrink(7.);
        let stroke = Stroke::new(1.6, ink);
        painter.circle_filled(rect.center(), 16., fill);
        match self {
            Self::Round => {
                painter.rect_stroke(icon.shrink(1.), 5., stroke, StrokeKind::Inside);
            }
            Self::Ratio => {
                let lock = icon.shrink2(vec2(2.5, 4.)).translate(vec2(0., 3.5));
                let top = lock.shrink2(vec2(2.5, 0.)).translate(vec2(0., -6.5));
                painter.rect_stroke(top, 4., stroke, StrokeKind::Inside);
                painter.rect_filled(lock, 2., fill);
                painter.rect_stroke(lock, 2., stroke, StrokeKind::Inside);
                painter.line_segment([lock.center() - Vec2::Y, lock.center() + Vec2::Y], stroke);
            }
            Self::Decoration => {
                let shape = Rect::from_min_max(icon.min, icon.max - Vec2::splat(4.));
                painter.rect_filled(
                    shape.translate(Vec2::splat(4.)),
                    2.,
                    ink.gamma_multiply(0.55),
                );
                painter.rect(shape, 2., fill, stroke, StrokeKind::Inside);
            }
            Self::Codes | Self::Refresh => {
                if let Some(texture) = &selection.toolbar_icons {
                    let index = if self == Self::Codes { 27 } else { 22 };
                    painter.image(texture.id(), icon, palette::uv(index), ink);
                }
            }
        }
        if matches!(self, Self::Round | Self::Decoration) {
            hit
        } else {
            hit.on_hover_text(tip)
        }
    }
}

impl Selection {
    pub(super) fn can_pin_window(&self) -> bool {
        self.is_screenshot()
            && self.selected.is_some()
            && self.history_image.is_none()
            && !self.outline.complete()
            && !desktop::portal_session()
            && (self.source.window.is_some() || self.screen && !self.windows.is_empty())
    }

    pub(super) fn live_pin_request(&self) -> Result<crate::live_pin::Request, String> {
        let unavailable = tr!(pin_area_outside_source_window);
        if !self.can_pin_window() {
            return Err(unavailable.into());
        }
        let area = self.selected.ok_or(unavailable)?;
        let bounds = self.selected_bounds().ok_or(unavailable)?;
        crate::live_pin::Request::new(
            self.source.window,
            bounds,
            self.source.cursor,
            area,
            &self.image,
        )
    }

    pub(super) fn toggle_codes(&mut self) {
        if self.capture.code_detection != 0 && self.selected.is_some() && !self.outline.complete() {
            self.codes.visible = Some(!self.codes.enabled(self.capture.code_detection));
        }
    }

    pub(super) fn frame_controls(
        &mut self,
        ctx: &Context,
        zone: Rect,
        map: RectTransform,
        occupied: [Rect; 2],
        action: &mut Option<Action>,
    ) -> Rect {
        use FrameControl::*;
        if !self.is_screenshot() {
            return Rect::NOTHING;
        }
        let Some(selected) = self.selected else {
            return Rect::NOTHING;
        };
        let rectangular = !self.outline.complete();
        let detected = rectangular
            && self.capture.code_detection != 0
            && self
                .codes
                .update(ctx, &self.image, selected, self.selected_at);
        if !self.capture.show_secondary_buttons {
            return Rect::NOTHING;
        }
        let controls = [
            rectangular.then_some(Round),
            rectangular.then_some(Ratio),
            Some(Decoration),
            detected.then_some(Codes),
            self.history_image.is_none().then_some(Refresh),
        ];
        let size = vec2(32., controls.iter().flatten().count() as f32 * 36. - 4.);
        let anchor = frame_position(zone, map.transform_rect(selected), size, occupied);
        let key = egui::Id::unique("selection-frame-options");
        let now = ctx.input(|i| i.time);
        let mut popup = ctx.data(|d| d.get_temp::<(FrameControl, f64)>(key));
        let area = Area::new(egui::Id::unique("selection-frame-controls"))
            .fade_in(false)
            .movable(false)
            .fixed_pos(anchor)
            .default_width(size.x)
            .constrain_to(zone.shrink(4.))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 4.;
                for control in controls.into_iter().flatten() {
                    let hit = control.draw(ui, self);
                    if hit.hovered() {
                        popup = matches!(control, Round | Decoration).then_some((control, now));
                    }
                    if control == Refresh
                        && cfg!(windows)
                        && hit.is_pointer_button_down_on()
                        && ui.input(|i| i.pointer.primary_pressed())
                    {
                        *action = Some(Action::RefreshHold);
                    }
                    if !hit.clicked() {
                        continue;
                    }
                    match control {
                        Round => {
                            self.capture.frame_round_enabled = !self.capture.frame_round_enabled;
                            if self.capture.frame_round_enabled
                                && self.capture.frame_round_radius == 0.
                            {
                                self.capture.frame_round_radius = 8.;
                            }
                        }
                        Ratio => {
                            self.ratio = self
                                .ratio
                                .is_none()
                                .then(|| selected.width() / selected.height());
                        }
                        Decoration => self.decoration_enabled = !self.decoration_enabled,
                        Codes => self.toggle_codes(),
                        Refresh if !matches!(*action, Some(Action::RefreshHold)) => {
                            *action = Some(Action::Refresh)
                        }
                        Refresh => {}
                    }
                }
            });
        let mut bounds = area.response.rect;
        popup = popup.filter(|(kind, _)| *kind != Round || rectangular);
        if let Some((which, last)) = popup {
            let size = vec2(256., if which == Round { 50. } else { 119. });
            let anchor = frame_position(zone, bounds, size, occupied);
            let panel = Area::new(egui::Id::unique("selection-decoration-panel"))
                .fade_in(false)
                .movable(false)
                .fixed_pos(anchor)
                .default_width(size.x)
                .constrain_to(zone.shrink(4.))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    Frame::popup(ui.style())
                        .inner_margin(10)
                        .corner_radius(6)
                        .show(ui, |ui| {
                            ui.set_width(234.);
                            ui.spacing_mut().slider_width = 100.;
                            ui.spacing_mut().item_spacing = Vec2::splat(6.);
                            if which == Round {
                                if ui
                                    .add(
                                        egui::Slider::new(
                                            &mut self.capture.frame_round_radius,
                                            0.0..=60.,
                                        )
                                        .integer()
                                        .text(tr!(corner_radius_short)),
                                    )
                                    .changed()
                                {
                                    self.capture.frame_round_enabled =
                                        self.capture.frame_round_radius > 0.;
                                }
                            } else {
                                self.decoration_settings(ui);
                            }
                        });
                });
            let rect = panel.response.rect;
            bounds = bounds.union(rect);
            if ctx
                .pointer_hover_pos()
                .is_some_and(|point| rect.expand(5.).contains(point))
                || egui::Popup::is_any_open(ctx)
            {
                popup = Some((which, now));
            } else if now - last >= 0.2 {
                popup = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
        ctx.data_mut(|data| {
            if let Some(value) = popup {
                data.insert_temp(key, value);
            } else {
                data.remove::<(FrameControl, f64)>(key);
            }
        });
        bounds
    }

    fn decoration_settings(&mut self, ui: &mut Ui) {
        let style = &mut self.capture.frame_decoration;
        ui.horizontal(|ui| {
            for (kind, label, color) in [
                (1, tr!(shadow), &mut style.shadow_color),
                (2, tr!(border), &mut style.border_color),
            ] {
                if ui.radio_value(&mut style.kind, kind, label).clicked() {
                    self.decoration_enabled = true;
                }
                let mut selected = crate::dashboard::color(*color);
                if ui.color_edit_button_srgba(&mut selected).changed() {
                    let [r, g, b, a] = selected.to_srgba_unmultiplied();
                    *color = u32::from_be_bytes([a, r, g, b]);
                    style.kind = kind;
                    self.decoration_enabled = true;
                }
            }
        });
        let strength = if style.kind == 2 {
            &mut style.border_strength
        } else {
            &mut style.shadow_strength
        };
        if ui
            .add(egui::Slider::new(strength, 1..=50).text(tr!(strength)))
            .changed()
        {
            self.decoration_enabled = true;
        }
        ui.checkbox(
            &mut self.capture.keep_decoration,
            tr!(capture_enable_every_time),
        );
    }

    pub(super) fn remember_detection_mode(&mut self) {
        self.capture.detection_mode = u8::from(self.snap);
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        if self.snap && self.controls {
            self.capture.detection_mode = 2;
        }
    }

    pub(crate) fn update_frame_settings(
        &self,
        capture: &mut ritsukage_settings_core::CaptureSettings,
    ) -> bool {
        let display_changed = capture.information_unit != self.capture.information_unit
            || capture.cursor_policy != self.capture.cursor_policy
            || capture.relative_coordinates != self.relative
            || capture.detection_mode != self.capture.detection_mode
            || capture.information_items != self.capture.information_items
            || capture.selection_hints != self.capture.selection_hints
            || capture.snapping_mode != self.capture.snapping_mode;
        capture.information_unit = self.capture.information_unit;
        capture.cursor_policy = self.capture.cursor_policy;
        capture.relative_coordinates = self.relative;
        capture.detection_mode = self.capture.detection_mode;
        capture.information_items = self.capture.information_items;
        capture.selection_hints = self.capture.selection_hints;
        capture.snapping_mode = self.capture.snapping_mode;
        if !self.is_screenshot()
            || self.history_image.is_some()
            || (capture.frame_round_enabled == self.capture.frame_round_enabled
                && capture.frame_round_radius == self.capture.frame_round_radius
                && capture.keep_decoration == self.capture.keep_decoration
                && capture.frame_decoration == self.capture.frame_decoration)
        {
            return display_changed;
        }
        capture.frame_round_enabled = self.capture.frame_round_enabled;
        capture.frame_round_radius = self.capture.frame_round_radius;
        capture.keep_decoration = self.capture.keep_decoration;
        capture
            .frame_decoration
            .clone_from(&self.capture.frame_decoration);
        true
    }
}

impl Selection {
    pub(super) fn corner_radius(&self) -> f32 {
        if self.capture.frame_round_enabled && !self.outline.complete() {
            self.capture.frame_round_radius
        } else {
            0.
        }
    }

    fn frame_paint(&self) -> (u32, u32, bool) {
        let style = &self.capture.frame_decoration;
        if !self.decoration_enabled {
            (0, 0, false)
        } else if style.kind == 2 {
            (style.border_strength, style.border_color, false)
        } else {
            (style.shadow_strength, style.shadow_color, true)
        }
    }

    pub(super) fn draw_decoration(&self, painter: &Painter, map: RectTransform, rect: Rect) {
        if !self.outline.complete()
            && self.drag.is_none()
            && self.codes.epoch == Some(self.selected_at)
            && !self.codes.items.is_empty()
            && self.codes.enabled(self.capture.code_detection)
            && !self
                .marks
                .iter()
                .any(|m| matches!(m.tool, Tool::Mosaic | Tool::Blur | Tool::SmartErase))
        {
            self.codes
                .draw(painter, map, rect, self.capture.code_detection == 3);
        }
        let scale = map.scale().x;
        let radius = (self.corner_radius() * scale).min(rect.width().min(rect.height()) * 0.5);
        if radius > 0. {
            let dim = crate::dashboard::color(appearance(painter.ctx()).mask);
            for (corner, direction) in [
                (rect.left_top(), vec2(1., 1.)),
                (rect.right_top(), vec2(-1., 1.)),
                (rect.left_bottom(), vec2(1., -1.)),
                (rect.right_bottom(), vec2(-1., -1.)),
            ] {
                let center = corner + direction * radius;
                let mut mesh = egui::Mesh::default();
                mesh.colored_vertex(corner, dim);
                for i in 0..=12 {
                    let arc = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_2 / 12.);
                    mesh.colored_vertex(center - arc * direction * radius, dim);
                    if i > 0 {
                        mesh.add_triangle(0, i, i + 1);
                    }
                }
                painter.add(egui::Shape::mesh(mesh));
            }
        }
        let (strength, argb, shadow) = self.frame_paint();
        if strength == 0 {
            return;
        }
        let color = crate::dashboard::color(argb);
        let thickness = strength as f32 * scale;
        if shadow {
            let steps = thickness.ceil().clamp(1., 16.) as usize;
            let step = thickness / steps as f32;
            for i in 0..steps {
                let distance = (i as f32 + 0.5) / steps as f32;
                let alpha = 0.5 * (1. - distance).powi(3);
                painter.rect_stroke(
                    rect.expand(i as f32 * step),
                    radius + i as f32 * step,
                    Stroke::new(step, color.gamma_multiply(alpha)),
                    StrokeKind::Outside,
                );
            }
        } else {
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(thickness, color),
                StrokeKind::Outside,
            );
        }
    }

    pub(super) fn decorate(&self, image: RgbaImage) -> RgbaImage {
        self.decorate_image(std::borrow::Cow::Owned(image))
    }

    pub(super) fn decorate_image(&self, mut image: std::borrow::Cow<'_, RgbaImage>) -> RgbaImage {
        if !self.is_screenshot() {
            return image.into_owned();
        }
        let (w, h) = image.dimensions();
        let radius = self.corner_radius().min(w.min(h) as f32 * 0.5);
        let (pad, argb, shadow) = self.frame_paint();
        if pad == 0 {
            let mut image = image.into_owned();
            round_corners(&mut image, radius);
            return image;
        }
        let [a, r, g, b] = argb.to_be_bytes();
        let width = w + 2 * pad;
        let height = h + 2 * pad;
        let mut result = RgbaImage::from_pixel(width, height, image::Rgba([r, g, b, a]));
        if shadow {
            if radius > 0. {
                round_corners(image.to_mut(), radius);
            }
            let mask = shadow_mask(&image, pad as usize);
            for (pixel, alpha) in result.pixels_mut().zip(mask) {
                pixel[3] = ((a as u16 * alpha as u16 + 127) / 255) as u8;
            }
            image::imageops::overlay(&mut result, &*image, pad.into(), pad.into());
        } else {
            round_corners(&mut result, radius + pad as f32);
            image::imageops::replace(&mut result, &*image, pad.into(), pad.into());
            if radius > 0. {
                corners(w, h, radius, |x, y, alpha| {
                    let pixel = result.get_pixel_mut(x + pad, y + pad);
                    let foreground = alpha * pixel[3] as f32;
                    let ring = (1. - alpha) * a as f32;
                    let sum = foreground + ring;
                    if sum > 0. {
                        for (channel, color) in pixel.0[..3].iter_mut().zip([r, g, b]) {
                            *channel = ((*channel as f32 * foreground + color as f32 * ring) / sum)
                                .round() as u8;
                        }
                    }
                    pixel[3] = sum.round() as u8;
                });
            }
        }
        result
    }
}

fn corners(w: u32, h: u32, radius: f32, mut apply: impl FnMut(u32, u32, f32)) {
    let n = radius.ceil() as u32;
    for y in 0..n {
        let dy = (radius - y as f32 - 0.5).max(0.);
        for x in 0..n {
            let dx = (radius - x as f32 - 0.5).max(0.);
            let alpha = (radius + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0., 1.);
            if alpha >= 1. {
                break;
            }
            apply(x, y, alpha);
            apply(w - 1 - x, y, alpha);
            apply(x, h - 1 - y, alpha);
            apply(w - 1 - x, h - 1 - y, alpha);
        }
    }
}

fn round_corners(image: &mut RgbaImage, radius: f32) {
    corners(image.width(), image.height(), radius, |x, y, alpha| {
        let p = image.get_pixel_mut(x, y);
        p[3] = (p[3] as f32 * alpha).round() as u8;
        if p[3] == 0 {
            p.0 = [0; 4];
        }
    });
}

// Three separable box filters use the original shadow's support radii. Only
// alpha is buffered; each scan line is written back after filtering.
fn shadow_mask(image: &RgbaImage, pad: usize) -> Vec<u8> {
    let width = image.width() as usize + 2 * pad;
    let height = image.height() as usize + 2 * pad;
    let mut mask = vec![0u8; width * height];
    for (row, source) in mask.chunks_exact_mut(width).skip(pad).zip(image.rows()) {
        for (alpha, pixel) in row[pad..].iter_mut().zip(source) {
            *alpha = pixel[3];
        }
    }
    let mut line = vec![0u8; width.max(height)];
    for radius in [pad / 3, (pad + 1) / 3, (pad + 2) / 3] {
        if radius == 0 {
            continue;
        }
        let divisor = (2 * radius + 1) as u32;
        for (lines, len, offset, stride) in [(height, width, width, 1), (width, height, 1, width)] {
            for j in 0..lines {
                let start = j * offset;
                let mut sum = (0..=radius)
                    .map(|i| mask[start + i * stride] as u32)
                    .sum::<u32>();
                for (i, value) in line[..len].iter_mut().enumerate() {
                    *value = ((sum + divisor / 2) / divisor) as u8;
                    if i >= radius {
                        sum -= mask[start + (i - radius) * stride] as u32;
                    }
                    if i + radius + 1 < len {
                        sum += mask[start + (i + radius + 1) * stride] as u32;
                    }
                }
                for (i, &value) in line[..len].iter().enumerate() {
                    mask[start + i * stride] = value;
                }
            }
        }
    }
    mask
}

#[derive(Default)]
pub(super) struct CodeDetection {
    epoch: Option<Instant>,
    visible: Option<bool>,
    items: Vec<RecognitionItem>,
    pending: Option<CodeScan>,
}

struct CodeScan {
    epoch: Instant,
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<Vec<RecognitionItem>>,
}

impl Drop for CodeScan {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl CodeDetection {
    fn enabled(&self, mode: u8) -> bool {
        self.visible.unwrap_or(mode >= 2)
    }

    fn update(&mut self, ctx: &Context, image: &RgbaImage, area: Rect, epoch: Instant) -> bool {
        if let Some(scan) = &self.pending {
            if scan.epoch != epoch {
                scan.cancel.store(true, Ordering::Relaxed);
            }
            match scan.result.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return false,
                Ok(items) if scan.epoch == epoch => {
                    self.items = items;
                    self.epoch = Some(epoch);
                }
                _ => {}
            }
            self.pending = None;
        }
        if self.epoch == Some(epoch) {
            return !self.items.is_empty();
        }
        let wait = Duration::from_millis(350).saturating_sub(epoch.elapsed());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return false;
        }
        self.items.clear();
        let [x, y, w, h] = region(area).map(|n| n as u32);
        if w < 16 || h < 2 {
            self.epoch = Some(epoch);
            return false;
        }
        // The preview scans the frozen source, before annotations, just like
        // the selection overlay. Only a single luma plane leaves the UI thread.
        let gray = image::GrayImage::from_fn(w, h, |dx, dy| {
            let [r, g, b, a] = image.get_pixel(x + dx, y + dy).0.map(u32::from);
            let luma = (77 * r + 150 * g + 29 * b + 128) >> 8;
            image::Luma([((luma * a + 255 * (255 - a) + 127) / 255) as u8])
        });
        let (tx, result) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.pending = Some(CodeScan {
            epoch,
            cancel: cancel.clone(),
            result,
        });
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        std::thread::spawn(move || {
            let items =
                ritsukage_recognition_core::recognize_codes(gray, &cancel).unwrap_or_default();
            if tx.send(items).is_ok() {
                ctx.request_repaint_of(viewport);
            }
        });
        false
    }

    fn draw(&self, painter: &Painter, map: RectTransform, rect: Rect, contents: bool) {
        let painter = painter.with_clip_rect(rect);
        let pointer = painter.ctx().pointer_hover_pos();
        for code in &self.items {
            let [x, y, w, h] = code.bounds;
            let area = Rect::from_min_size(
                rect.min + vec2(x, y) * map.scale(),
                vec2(w, h) * map.scale(),
            )
            .expand(3.)
            .intersect(rect);
            painter.rect_stroke(
                area,
                3.,
                Stroke::new(2., Color32::from_rgb(0, 190, 117)),
                StrokeKind::Inside,
            );
            if !contents && !pointer.is_some_and(|p| area.contains(p)) {
                continue;
            }
            let preview = code.text.chars().take(120).collect::<String>();
            let text = painter.layout(
                preview,
                FontId::proportional(13.),
                Color32::WHITE,
                (rect.width() - 12.).clamp(16., 280.),
            );
            let size = text.size() + vec2(12., 8.);
            let y = if area.bottom() + size.y + 4. <= rect.bottom() {
                area.bottom() + 4.
            } else {
                area.top() - size.y - 4.
            };
            let anchor = pos2(area.left(), y).min(rect.max - size).max(rect.min);
            painter.rect_filled(
                Rect::from_min_size(anchor, size),
                4.,
                Color32::from_black_alpha(210),
            );
            painter.galley(anchor + vec2(6., 4.), text, Color32::WHITE);
        }
    }
}
