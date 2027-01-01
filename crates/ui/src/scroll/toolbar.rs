use super::*;
use egui::{
    vec2, Align2, Color32, Context, FontId, Key, Modifiers, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sheet {
    Axis,
    Crop,
    ConfirmClear,
    SizeWarning,
}

#[derive(Default)]
pub(super) struct Controls {
    pub initialized: bool,
    pub waiting_for_pointer: bool,
    pub autostart: bool,
    pub pending: bool,
    pub hide_start: bool,
    pub suppress_match: bool,
    pub suppressed_size: bool,
    pub size_warned: bool,
    pub shortcut: bool,
    sheet: Option<Sheet>,
    crop_hover: Option<Instant>,
    icons: Option<egui::TextureHandle>,
    dont_ask: bool,
}

impl Controls {
    pub fn details(&self) -> bool {
        self.sheet.is_some()
    }
    pub fn confirming(&self) -> bool {
        matches!(self.sheet, Some(Sheet::ConfirmClear | Sheet::SizeWarning))
    }
}

#[derive(Clone, Copy)]
enum Command {
    ToggleAuto,
    ToggleStart,
    TogglePause,
    ToggleAxis,
    SwitchAxis,
    ToggleCrop,
    Crop(bool),
    Undo,
    Output(Output),
    Cancel,
}

#[derive(Clone, Copy)]
enum Icon {
    Atlas(usize),
    Move(Option<ScrollAxis>),
    Auto,
    Crop,
    Start,
    Resume,
    Clear,
    QuickSave,
}

fn glyph(ui: &Ui, bounds: Rect, icon: Icon, atlas: egui::TextureId, color: Color32) {
    let painter = ui.painter();
    let center = bounds.center();
    let p = |x, y| center + vec2(x, y);
    let stroke = Stroke::new(1.55, color);
    let line = |a, b| {
        painter.line_segment([a, b], stroke);
    };
    let arrow = |a, b| {
        line(a, b);
        let d = (b - a).normalized();
        for side in [-1., 1.] {
            line(b, b - d * 3.5 + vec2(-d.y, d.x) * 3.5 * side);
        }
    };
    match icon {
        Icon::Atlas(index) => {
            painter.image(atlas, bounds.shrink(6.), crate::selection::uv(index), color);
        }
        Icon::Move(axis) => {
            if axis != Some(ScrollAxis::Horizontal) {
                arrow(center, p(0., -8.));
                arrow(center, p(0., 8.));
            }
            if axis != Some(ScrollAxis::Vertical) {
                arrow(center, p(-8., 0.));
                arrow(center, p(8., 0.));
            }
        }
        Icon::Auto => {
            painter.rect_stroke(
                Rect::from_center_size(center, vec2(12., 17.)),
                6.,
                stroke,
                StrokeKind::Middle,
            );
            arrow(p(0., -5.), p(0., 3.));
        }
        Icon::Crop => {
            for sign in [-1., 1.] {
                painter.circle_stroke(p(sign * 4.5, 5.), 2.7, stroke);
                line(p(sign * 3., 2.6), p(-sign * 5., -8.));
            }
        }
        Icon::Start | Icon::Resume => {
            let left = p(-7., -7.);
            let right = p(7., -7.);
            line(left, right);
            for x in [-7., 7.] {
                for (a, b) in [(-7., -3.), (0., 2.), (5., 8.)] {
                    line(p(x, a), p(x, b));
                }
            }
            painter.add(egui::Shape::closed_line(
                vec![p(-2., -2.), p(3., 1.), p(-2., 4.)],
                stroke,
            ));
        }
        Icon::Clear => {
            line(p(-8., -5.), p(8., -5.));
            line(p(-3., -8.), p(3., -8.));
            painter.add(egui::Shape::line(
                vec![p(-6., -5.), p(-5., 8.), p(5., 8.), p(6., -5.)],
                stroke,
            ));
            for x in [-2., 2.] {
                line(p(x, -2.), p(x, 5.));
            }
        }
        Icon::QuickSave => {
            arrow(p(0., -8.), p(0., 4.));
            line(p(-7., 8.), p(7., 8.));
        }
    }
}

fn hint(
    response: Response,
    label: &str,
    shortcuts: Option<&ritsukage_settings_core::InputSettings>,
    key: &str,
) -> Response {
    response.on_hover_ui(|ui| {
        let binding = crate::input_runtime::BINDINGS.iter().find(|b| b.id == key);
        let gesture = binding.and_then(|b| shortcuts?.gestures(b.id, b.default).next());
        if let Some(gesture) = gesture {
            ui.horizontal(|ui| {
                ui.label(label);
                ui.weak(gesture);
            });
        } else {
            ui.label(label);
        }
    })
}

fn button(
    shortcuts: Option<&ritsukage_settings_core::InputSettings>,
    ui: &mut Ui,
    atlas: egui::TextureId,
    icon: Icon,
    label: &str,
    enabled: bool,
    selected: bool,
) -> Response {
    let sense = if !enabled {
        Sense::hover()
    } else if matches!(icon, Icon::Move(_)) {
        Sense::drag()
    } else {
        Sense::click()
    };
    let (r, response) = ui.allocate_exact_size(Vec2::splat(32.), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let dark = ui.visuals().dark_mode;
    let accent = ui.visuals().hyperlink_color;
    if selected || response.is_pointer_button_down_on() {
        ui.painter().rect_filled(
            r,
            4.,
            if dark {
                Color32::from_rgb(34, 63, 103)
            } else {
                Color32::from_rgb(224, 238, 255)
            },
        );
    } else if enabled && (response.hovered() || response.has_focus()) {
        ui.painter().rect_filled(
            r,
            4.,
            if dark {
                Color32::from_white_alpha(26)
            } else {
                Color32::from_rgb(238, 243, 248)
            },
        );
    }
    let mut ink = if dark {
        Color32::from_rgb(240, 241, 243)
    } else {
        Color32::from_rgb(28, 31, 35)
    };
    if !enabled {
        ink = ink.gamma_multiply(0.38);
    } else if selected || response.hovered() {
        ink = accent;
    }
    glyph(ui, r, icon, atlas, ink);
    let key = match icon {
        Icon::Start | Icon::Clear => "builtin.longshot.start-stop",
        Icon::Resume => "builtin.longshot.pause",
        Icon::Auto => "builtin.longshot.automatic",
        Icon::Atlas(19) => "builtin.longshot.undo",
        Icon::Atlas(26) => "builtin.selection.recognizetextandcopy.0",
        Icon::Atlas(28) => "builtin.longshot.edit",
        Icon::Atlas(29) => "builtin.selection.pin.0",
        Icon::Atlas(30) => "builtin.selection.save.0",
        Icon::QuickSave => "builtin.selection.quicksave.0",
        Icon::Atlas(32) => "builtin.selection.cancel.0",
        Icon::Atlas(33) => "builtin.selection.confirm.0",
        _ => return response.on_hover_text(label),
    };
    hint(response, label, shortcuts, key)
}

fn shortcut(ctx: &Context) -> Option<Command> {
    if ctx.egui_wants_keyboard_input() {
        return None;
    }
    ctx.input(|i| {
        use Command::*;
        let key =
            |modifiers: Modifiers, key| i.modifiers.matches_exact(modifiers) && i.key_pressed(key);
        let cmd = Modifiers::COMMAND;
        let alt = Modifiers::ALT;
        let shift = Modifiers::SHIFT;
        if key(alt, Key::Num1) {
            Some(ToggleAuto)
        } else if key(alt, Key::Num2) {
            Some(Crop(true))
        } else if key(alt, Key::Num3) {
            Some(Crop(false))
        } else if key(alt, Key::Num4) {
            Some(ToggleStart)
        } else if key(alt, Key::Num5) {
            Some(Output(super::Output::Edit))
        } else if key(alt, Key::Num6) {
            Some(SwitchAxis)
        } else if key(cmd, Key::T) {
            Some(Output(super::Output::Pin))
        } else if key(cmd, Key::Z) {
            Some(Undo)
        } else if key(cmd | shift, Key::S) {
            Some(Output(super::Output::Save))
        } else if key(cmd, Key::S) {
            Some(Output(super::Output::SaveAs))
        } else if key(shift, Key::C) {
            Some(Output(super::Output::Ocr))
        } else if key(cmd, Key::C)
            || key(Modifiers::NONE, Key::Enter)
            || i.events.iter().any(|e| matches!(e, egui::Event::Copy))
        {
            Some(Output(super::Output::Copy))
        } else if key(Modifiers::NONE, Key::Space) {
            Some(TogglePause)
        } else {
            None
        }
    })
}

impl ScrollTool {
    pub(super) fn notice(&self) -> Option<&str> {
        if self.controls.confirming() {
            return None;
        }
        if self.obstructed {
            Some(tr!(scroll_capture_toolbar_minimize_hint))
        } else if self.failed {
            Some(self.message.as_str())
        } else if self.capture.as_ref().is_some_and(file_only) {
            Some(tr!(scroll_capture_large_image_options))
        } else if self
            .unmatched_since
            .is_some_and(|start| start.elapsed() >= Duration::from_secs(3))
            && !self.controls.suppress_match
        {
            Some(tr!(scroll_capture_no_overlap))
        } else if self.controls.waiting_for_pointer || (!self.active() && !self.message.is_empty())
        {
            Some(self.message.as_str())
        } else {
            None
        }
    }

    fn clear(&mut self) {
        self.pause();
        self.capture = None;
        self.matched = false;
        self.failed = false;
        self.unmatched_since = None;
        self.preview = preview::Preview::default();
        self.controls.sheet = None;
        self.controls.size_warned = false;
        self.controls.pending = false;
        self.message.clear();
        self.options.leading_inset = 0;
        self.options.trailing_inset = 0;
    }

    fn crop(&mut self, leading: bool) {
        if self.matched
            && self
                .capture
                .as_mut()
                .is_some_and(|c| c.crop_to_viewport(leading))
        {
            self.invalidate_preview();
            self.message = tr!(trimmed).into();
        }
    }

    fn undo(&mut self) {
        if self.capture.as_mut().is_some_and(ScrollCapture::undo) {
            self.pause();
            self.matched = false;
            self.invalidate_preview();
            self.message = tr!(scroll_capture_edit_undone).into();
        }
    }

    pub(super) fn toggle_auto(&mut self, ctx: &Context) {
        self.controls.waiting_for_pointer = false;
        if self.automatic.take().is_some() || ritsukage_desktop::portal_session() {
            return;
        }
        if let Some(bounds) = self.bounds {
            if !self.active() {
                self.start(ctx, self.target, None);
            }
            let mut controller = AutomaticScrollController::new(Wheel::new(bounds));
            controller.configure(true, false);
            self.automatic = Some(controller);
        }
    }

    fn toggle_pause(&mut self, ctx: &Context) {
        if self.active() {
            self.pause();
            self.message = tr!(scroll_capture_paused).into();
        } else {
            self.start(ctx, self.target, None);
        }
    }

    fn draw_buttons(&mut self, ui: &mut Ui, settings: &Settings) -> Option<Command> {
        let shortcuts = self.controls.shortcut.then_some(&settings.input);
        let mut command = None;
        let active = self.active();
        let available = self.capture.is_some();
        let limited = self.capture.as_ref().is_some_and(file_only);
        let can_move = self.target.control.is_none()
            && self.target.window.is_none()
            && !ritsukage_desktop::portal_session()
            && self.bounds.is_some();
        let atlas = self
            .controls
            .icons
            .get_or_insert_with(|| crate::selection::atlas(ui.ctx()))
            .id();
        let size = if let Some(image) = &self.capture {
            format!("{} × {}", image.width(), image.height())
        } else if let Some([_, _, w, h]) = self.bounds {
            format!("{w} × {h}")
        } else {
            String::new()
        };
        let tip = if self.message.is_empty() {
            tr!(ready)
        } else {
            self.message.as_str()
        };
        let (r, info) = ui.allocate_exact_size(vec2(88., 32.), Sense::drag());
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            size,
            FontId::proportional(12.),
            ui.visuals().text_color(),
        );
        if info
            .on_hover_text(tip)
            .on_hover_cursor(egui::CursorIcon::Grab)
            .drag_started()
        {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let axis = self.options.axis;
        let vertical = axis == ScrollAxis::Vertical;
        let drag = button(
            shortcuts,
            ui,
            atlas,
            Icon::Move(available.then_some(axis)),
            tr!(move_selection),
            can_move,
            false,
        );
        if can_move {
            let cursor = if !available {
                egui::CursorIcon::Move
            } else if vertical {
                egui::CursorIcon::ResizeVertical
            } else {
                egui::CursorIcon::ResizeHorizontal
            };
            self.drag_region(&drag.on_hover_cursor(cursor));
        }
        let (r, _) = ui.allocate_exact_size(vec2(9., 20.), Sense::hover());
        ui.painter().vline(
            r.center().x,
            r.y_range(),
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        let (r, direction) = ui.allocate_exact_size(vec2(112., 32.), Sense::click());
        ui.painter().rect_stroke(
            r,
            4.,
            ui.visuals().widgets.noninteractive.bg_stroke,
            StrokeKind::Inside,
        );
        let label = if vertical {
            tr!(scroll_vertical)
        } else {
            tr!(scroll_horizontal)
        };
        let ink = ui.visuals().text_color();
        ui.painter().text(
            r.left_center() + vec2(9., 0.),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.),
            ink,
        );
        let p = r.right_center() - vec2(13., 1.);
        ui.painter().add(egui::Shape::line(
            vec![p - vec2(4., 2.), p + vec2(0., 2.), p + vec2(4., -2.)],
            Stroke::new(1.35, ink),
        ));
        if hint(direction, label, shortcuts, "builtin.longshot.toggleaxis").clicked() {
            command = Some(Command::ToggleAxis);
        }
        if button(
            shortcuts,
            ui,
            atlas,
            Icon::Auto,
            tr!(auto_scroll),
            !ritsukage_desktop::portal_session(),
            self.automatic.is_some(),
        )
        .clicked()
        {
            command = Some(Command::ToggleAuto);
        }
        let crop = button(
            shortcuts,
            ui,
            atlas,
            Icon::Crop,
            tr!(crop),
            true,
            self.controls.sheet == Some(Sheet::Crop),
        );
        if crop.clicked() {
            command = Some(Command::ToggleCrop);
        } else if crop.hovered() && self.controls.sheet.is_none() {
            self.controls.sheet = Some(Sheet::Crop);
            self.controls.crop_hover = Some(Instant::now());
            ui.ctx().request_repaint();
        }
        if !self.controls.hide_start || self.obstructed || !active {
            let resume = !active && available && (self.controls.hide_start || self.obstructed);
            let (icon, hint) = if resume {
                (Icon::Resume, tr!(resume_capture))
            } else if active || available {
                (Icon::Clear, tr!(clear_capture))
            } else {
                (Icon::Start, tr!(start_capture))
            };
            if button(shortcuts, ui, atlas, icon, hint, true, false).clicked() {
                command = Some(if resume {
                    Command::TogglePause
                } else {
                    Command::ToggleStart
                });
            }
        }
        for (icon, label, action) in [
            (Icon::Atlas(28), tr!(edit), Output::Edit),
            (Icon::Atlas(26), tr!(scroll_copy_text), Output::Ocr),
            (Icon::Atlas(29), tr!(pin), Output::Pin),
            (Icon::Atlas(30), tr!(save_as), Output::SaveAs),
            (Icon::QuickSave, tr!(quick_save), Output::Save),
        ] {
            let enabled = available && !(limited && action.needs_full_image());
            let response = button(shortcuts, ui, atlas, icon, label, enabled, false);
            if response.clicked() {
                command = Some(Command::Output(action));
            }
            if matches!(action, Output::Save) {
                response.on_hover_ui(|ui| {
                    ui.label(settings.output_directory.display().to_string());
                });
            }
        }
        if button(
            shortcuts,
            ui,
            atlas,
            Icon::Atlas(32),
            tr!(cancel),
            true,
            false,
        )
        .clicked()
        {
            command = Some(Command::Cancel);
        }
        if button(
            shortcuts,
            ui,
            atlas,
            Icon::Atlas(33),
            tr!(copy_and_close),
            available && !limited,
            false,
        )
        .clicked()
        {
            command = Some(Command::Output(Output::Copy));
        }
        if let Some(hovered) = self.controls.crop_hover {
            let over_panel = ui.input(|i| i.pointer.hover_pos().is_some_and(|p| p.y > 35.));
            if over_panel || crop.hovered() {
                self.controls.crop_hover = Some(Instant::now());
            } else if hovered.elapsed() >= Duration::from_millis(200) {
                self.controls.crop_hover = None;
                if self.controls.sheet == Some(Sheet::Crop) {
                    self.controls.sheet = None;
                }
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(205));
            }
        }
        command
    }

    fn details(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let shortcuts = self.controls.shortcut.then_some(&settings.input);
        let prefs = &mut settings.capture;
        ui.spacing_mut().item_spacing.x = 6.;
        ui.spacing_mut().button_padding = vec2(5., 3.);
        match self.controls.sheet {
            Some(Sheet::Axis) => {
                for (axis, label) in [
                    (ScrollAxis::Vertical, tr!(scroll_vertical)),
                    (ScrollAxis::Horizontal, tr!(scroll_horizontal)),
                ] {
                    if ui
                        .selectable_label(self.options.axis == axis, label)
                        .clicked()
                    {
                        self.controls.sheet = None;
                        if self.options.axis != axis {
                            self.clear();
                            self.options.axis = axis;
                            self.controls.pending = self.controls.autostart;
                        }
                        ui.ctx().request_repaint();
                    }
                }
            }
            Some(Sheet::Crop) => {
                let vertical = self.options.axis == ScrollAxis::Vertical;
                if self.capture.is_none() && !self.active() {
                    let max = self
                        .bounds
                        .map(|r| if vertical { r[3] } else { r[2] })
                        .unwrap_or(32768)
                        .saturating_sub(16)
                        .max(0) as usize;
                    let leading = if vertical {
                        tr!(top_prefix)
                    } else {
                        tr!(left_prefix)
                    };
                    let trailing = if vertical {
                        tr!(bottom_prefix)
                    } else {
                        tr!(right_prefix)
                    };
                    ui.add(
                        egui::DragValue::new(&mut self.options.leading_inset)
                            .prefix(leading)
                            .suffix(" px")
                            .range(0..=max.saturating_sub(self.options.trailing_inset)),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.options.trailing_inset)
                            .prefix(trailing)
                            .suffix(" px")
                            .range(0..=max.saturating_sub(self.options.leading_inset)),
                    );
                } else {
                    let icons = self.controls.icons.as_ref().unwrap().id();
                    for leading in [true, false] {
                        let (label, tip) = match (vertical, leading) {
                            (true, true) => (tr!(scroll_up), tr!(scroll_capture_trim_above)),
                            (true, false) => (tr!(scroll_down), tr!(scroll_capture_trim_below)),
                            (false, true) => (tr!(scroll_left), tr!(scroll_capture_trim_left)),
                            (false, false) => (tr!(scroll_right), tr!(scroll_capture_trim_right)),
                        };
                        let available = self.matched
                            && self.capture.as_ref().is_some_and(|c| c.can_crop(leading));
                        let key = if leading {
                            "builtin.longshot.crop-leading"
                        } else {
                            "builtin.longshot.crop-trailing"
                        };
                        if hint(
                            ui.add_enabled(available, egui::Button::new(label)),
                            tip,
                            shortcuts,
                            key,
                        )
                        .clicked()
                        {
                            self.crop(leading);
                        }
                    }
                    if button(
                        shortcuts,
                        ui,
                        icons,
                        Icon::Atlas(19),
                        tr!(undo),
                        self.capture.as_ref().is_some_and(ScrollCapture::can_undo),
                        false,
                    )
                    .clicked()
                    {
                        self.undo();
                    }
                }
                if ui
                    .checkbox(&mut self.options.auto_crop_on_reverse, tr!(trim_on_reverse))
                    .changed()
                {
                    prefs.scroll_auto_crop_on_reverse = self.options.auto_crop_on_reverse;
                    if let Some(capture) = self.capture.as_mut() {
                        capture.set_auto_crop(self.options.auto_crop_on_reverse);
                    }
                }
                if self.capture.is_some() || self.active() {
                    let label = if self.active() {
                        tr!(pause)
                    } else {
                        tr!(resume)
                    };
                    if hint(ui.button(label), label, shortcuts, "builtin.longshot.pause").clicked()
                    {
                        self.toggle_pause(ui.ctx());
                    }
                    if !self.active() && self.capture.is_some() {
                        ui.add(
                            egui::DragValue::new(&mut self.step)
                                .range(1..=32768)
                                .suffix(" px"),
                        );
                        for (label, delta) in [
                            (if vertical { "↑" } else { "←" }, -self.step),
                            (if vertical { "↓" } else { "→" }, self.step),
                        ] {
                            if ui.button(label).clicked() {
                                self.start(ui.ctx(), self.target, Some(Request::Offset(delta)));
                            }
                        }
                        if ui.button(tr!(match_score)).clicked() {
                            self.start(ui.ctx(), self.target, Some(Request::Auto));
                        }
                    }
                }
            }
            Some(Sheet::ConfirmClear) => {
                ui.label(tr!(scroll_capture_clear_prompt));
                ui.checkbox(&mut self.controls.dont_ask, tr!(pin_do_not_ask_again));
                if ui.button(tr!(clear_all)).clicked() {
                    prefs.scroll_skip_clear_confirmation = self.controls.dont_ask;
                    self.controls.dont_ask = false;
                    self.clear();
                }
                if ui.button(tr!(cancel)).clicked() {
                    self.dismiss_dialog();
                }
            }
            Some(Sheet::SizeWarning) => {
                ui.label(tr!(scroll_capture_size_warning));
                ui.checkbox(
                    &mut self.controls.dont_ask,
                    tr!(scroll_capture_hide_reminder),
                );
                if ui.button(tr!(continue_action)).clicked() {
                    prefs.scroll_skip_file_only_warning = self.controls.dont_ask;
                    self.controls.suppressed_size = self.controls.dont_ask;
                    self.dismiss_dialog();
                }
                if self.automatic.is_some() && ui.button(tr!(stop_auto_scroll)).clicked() {
                    prefs.scroll_skip_file_only_warning = self.controls.dont_ask;
                    self.controls.suppressed_size = self.controls.dont_ask;
                    self.automatic = None;
                    self.controls.waiting_for_pointer = false;
                    self.dismiss_dialog();
                }
            }
            None => {}
        }
    }

    pub(super) fn dismiss_dialog(&mut self) {
        self.controls.sheet = None;
        self.controls.dont_ask = false;
        self.controls.crop_hover = None;
    }

    pub(super) fn initialize(&mut self, ctx: &Context, settings: &Settings) {
        let prefs = &settings.capture;
        let controls = &mut self.controls;
        if !controls.initialized {
            self.cursor = ctx
                .data_mut(|d| {
                    d.remove_temp::<Vec<CursorPixel>>(egui::Id::unique("scroll-capture-cursor"))
                })
                .unwrap_or_default();
            #[cfg(not(target_os = "linux"))]
            {
                self.hdr = scroll_hdr::take(ctx);
            }
            controls.initialized = true;
            controls.autostart = matches!(prefs.scroll_initial_action, 1 | 2);
            controls.pending = controls.autostart;
            controls.hide_start = controls.autostart;
            controls.suppress_match = prefs.scroll_skip_match_failure_warning;
            controls.suppressed_size = prefs.scroll_skip_file_only_warning;
            controls.shortcut = prefs.scroll_respond_shortcuts;
            self.options.axis = if prefs.scroll_initial_action == 2 {
                ScrollAxis::Horizontal
            } else {
                ScrollAxis::Vertical
            };
            self.options.auto_crop_on_reverse = prefs.scroll_auto_crop_on_reverse;
            ctx.request_repaint();
        } else if controls.pending && !self.obstructed && !self.active() {
            self.controls.pending = false;
            self.start(ctx, self.target, None);
        }
    }

    pub(super) fn toolbar(&mut self, ui: &mut Ui, settings: &mut Settings) -> Option<Output> {
        let ctx = ui.ctx().clone();
        let before = (
            self.controls.sheet,
            self.notice().is_some(),
            self.obstructed,
            self.active(),
        );
        if !self.controls.suppressed_size
            && !self.controls.size_warned
            && self
                .capture
                .as_ref()
                .is_some_and(|c| c.width().max(c.height()) > 28_000)
        {
            self.controls.sheet = Some(Sheet::SizeWarning);
            self.controls.size_warned = true;
        }
        let dark = ui.visuals().dark_mode;
        let surface = if dark {
            Color32::from_rgb(32, 33, 36)
        } else {
            Color32::WHITE
        };
        let outline = if dark {
            Color32::from_white_alpha(53)
        } else {
            Color32::from_black_alpha(28)
        };
        let frame = ui.max_rect();
        ui.painter().rect_filled(frame, 6., surface);
        ui.painter()
            .rect_stroke(frame, 6., Stroke::new(1., outline), StrokeKind::Inside);
        let mut command = None;
        ui.spacing_mut().item_spacing = vec2(2., 0.);
        ui.add_space(5.);
        let row = |ui: &mut Ui, id: &'static str, draw: &mut dyn FnMut(&mut Ui)| {
            egui::ScrollArea::horizontal()
                .id_salt(id)
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .max_height(33.)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.add_space(5.);
                        draw(ui);
                        ui.add_space(5.);
                    });
                });
        };
        let blocked = self.controls.confirming() || self.recognition.is_some();
        row(ui, "scroll-actions", &mut |ui| {
            if blocked {
                ui.disable();
            }
            command = self.draw_buttons(ui, settings);
        });
        if self.controls.details() {
            ui.add_space(4.);
            row(ui, "scroll-options", &mut |ui| self.details(ui, settings));
        }
        if let Some(message) = self.notice() {
            ui.add_space(3.);
            ui.horizontal(|ui| {
                ui.add_space(7.);
                let color = if self.failed || self.obstructed {
                    ui.visuals().error_fg_color
                } else {
                    ui.visuals().weak_text_color()
                };
                ui.add(
                    egui::Label::new(egui::RichText::new(message).size(12.).color(color))
                        .truncate(),
                )
                .on_hover_text(message);
            });
        }
        if !blocked && self.controls.shortcut && command.is_none() {
            command = shortcut(&ctx);
        }
        if let Some(command) = command.filter(|_| !blocked) {
            self.controls.pending = false;
            match command {
                Command::ToggleAuto => self.toggle_auto(&ctx),
                Command::TogglePause => self.toggle_pause(&ctx),
                Command::ToggleStart => {
                    if self.active() || self.capture.is_some() {
                        if settings.capture.scroll_skip_clear_confirmation || self.capture.is_none()
                        {
                            self.clear();
                        } else {
                            self.controls.sheet = Some(Sheet::ConfirmClear);
                            self.controls.crop_hover = None;
                        }
                    } else {
                        self.start(&ctx, self.target, None);
                    }
                }
                Command::ToggleAxis => {
                    self.controls.sheet =
                        (self.controls.sheet != Some(Sheet::Axis)).then_some(Sheet::Axis);
                    self.controls.crop_hover = None;
                }
                Command::SwitchAxis => {
                    self.clear();
                    self.options.axis = match self.options.axis {
                        ScrollAxis::Vertical => ScrollAxis::Horizontal,
                        ScrollAxis::Horizontal => ScrollAxis::Vertical,
                    };
                    self.controls.pending = self.controls.autostart;
                    ctx.request_repaint();
                }
                Command::ToggleCrop => {
                    let opened_by_hover = self.controls.crop_hover.take().is_some();
                    self.controls.sheet = (opened_by_hover
                        || self.controls.sheet != Some(Sheet::Crop))
                    .then_some(Sheet::Crop);
                }
                Command::Undo => self.undo(),
                Command::Crop(leading) => self.crop(leading),
                Command::Output(action) => {
                    if self
                        .capture
                        .as_ref()
                        .is_some_and(|c| !action.needs_full_image() || !file_only(c))
                    {
                        return Some(action);
                    }
                }
                Command::Cancel => {
                    self.pause();
                    self.action = Some(ScrollAction::Cancel);
                }
            }
        }
        if before
            != (
                self.controls.sheet,
                self.notice().is_some(),
                self.obstructed,
                self.active(),
            )
        {
            ctx.request_repaint();
        }
        None
    }
}
