use super::{
    file_dialog, hotkey, load_rgba, message, shortcut, Editor, Icon, Key, Panel, RgbaImage,
    Session, Tab, TransformOptions, Ui,
};
use egui::{pos2, vec2, Align, Button, Layout, Popup, ScrollArea, ViewportCommand, WindowLevel};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FileAction {
    New,
    Open,
    Capture,
    Paste,
    Copy,
    Export,
    ExportNow,
    QuickSave,
    Print,
}

fn compact_image_tools(ui: &Ui) -> bool {
    ui.ctx().content_rect().width() < 860.
}

impl Editor {
    pub(super) fn command_bar(&mut self, ui: &mut Ui, blocked: bool) -> Option<FileAction> {
        use FileAction::*;
        let mut command = [
            (New, Key::N),
            (Open, Key::O),
            (Paste, Key::V),
            (Copy, Key::C),
            (ExportNow, Key::S),
        ]
        .into_iter()
        .find_map(|(op, key)| hotkey(ui, key, true).then_some(op));
        let Some(s) = &mut self.session else {
            ui.horizontal(|ui| {
                for (action, icon, label) in [
                    (New, Icon::New, tr!(editor_new_dialog)),
                    (Open, Icon::Open, tr!(editor_open_dialog)),
                    (Capture, Icon::Image, tr!(capture_frame)),
                    (Paste, Icon::Import, tr!(paste_image)),
                ] {
                    if icon.button(ui, label) {
                        command = Some(action);
                    }
                }
            });
            return command;
        };
        let before = s.timeline.current;
        let revision = s.doc.revision();
        if hotkey(ui, Key::F1, true) {
            s.ribbon_collapsed = !s.ribbon_collapsed;
        }
        let (header, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 36.), egui::Sense::hover());
        let content = header.shrink2(vec2(6., 0.));
        let mut actions = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("animation-quick")
                .max_rect(content)
                .layout(Layout::right_to_left(Align::Center)),
        );
        actions.spacing_mut().item_spacing.x = 2.;
        actions.spacing_mut().button_padding.x = 4.;
        actions.spacing_mut().interact_size = vec2(26., 28.);
        let toggle = actions
            .add(
                Button::new("")
                    .frame_when_inactive(false)
                    .min_size(vec2(26., 28.)),
            )
            .on_hover_text(tr!(animation_toggle_ribbon_shortcut));
        crate::preferences::chevron(
            &actions,
            toggle.rect,
            !s.ribbon_collapsed,
            10.,
            ui.visuals().text_color(),
        );
        if toggle.clicked() {
            s.ribbon_collapsed = !s.ribbon_collapsed;
        }
        if Icon::Pin
            .show(&mut actions, "", self.pinned, true)
            .on_hover_text(tr!(keep_window_on_top))
            .clicked()
        {
            self.pinned = !self.pinned;
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::WindowLevel(if self.pinned {
                    WindowLevel::AlwaysOnTop
                } else {
                    WindowLevel::Normal
                }));
        }
        if Icon::Panel
            .show(&mut actions, "", s.sidebar, true)
            .on_hover_text(tr!(tool_properties))
            .clicked()
        {
            s.sidebar = !s.sidebar;
        }
        if content.width() >= 732. {
            actions.separator();
            let redo = Icon::Redo
                .show(&mut actions, "", false, s.can_redo())
                .on_hover_text(tr!(editor_redo_shortcut))
                .clicked();
            let undo = Icon::Undo
                .show(&mut actions, "", false, s.can_undo())
                .on_hover_text(tr!(editor_undo_shortcut))
                .clicked();
            s.apply_history(undo, redo);
            if Icon::Save
                .show(&mut actions, "", false, !blocked)
                .on_hover_text(tr!(editor_export_shortcut))
                .clicked()
            {
                command = Some(ExportNow);
            }
            if Icon::Open
                .show(&mut actions, "", false, true)
                .on_hover_text(tr!(editor_open_shortcut))
                .clicked()
            {
                command = Some(Open);
            }
        }
        // The tabs can scroll independently of the fixed quick actions.
        let tabs_rect = actions.available_rect_before_wrap();
        let mut tabs = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("animation-tabs")
                .max_rect(tabs_rect),
        );
        tabs.set_clip_rect(tabs_rect.intersect(ui.clip_rect()));
        ScrollArea::horizontal()
            .animated(false)
            .min_scrolled_width(0.)
            .auto_shrink([false, false])
            .show(&mut tabs, |ui| {
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 0.;
                    ui.spacing_mut().button_padding.x =
                        if content.width() < 830. { 7. } else { 11. };
                    for (tab, label) in [
                        (Tab::File, tr!(file)),
                        (Tab::Home, tr!(home)),
                        (Tab::Playback, tr!(playback)),
                        (Tab::Edit, tr!(edit)),
                        (Tab::Image, tr!(image)),
                        (Tab::Draw, tr!(draw)),
                        (Tab::Statistics, tr!(statistics)),
                    ] {
                        let active = tab == s.tab;
                        let mut text = egui::RichText::new(label).size(13.);
                        if active {
                            text = text.color(ui.visuals().hyperlink_color).strong();
                        }
                        let button = ui.add(
                            Button::new(text)
                                .frame_when_inactive(false)
                                .min_size(vec2(54., 32.)),
                        );
                        if active {
                            ui.painter().hline(
                                button.rect.x_range(),
                                header.bottom() - 2.,
                                (2., ui.visuals().hyperlink_color),
                            );
                        }
                        if button.double_clicked() {
                            s.ribbon_collapsed = true;
                        } else if button.clicked() {
                            s.tab = tab;
                            s.ribbon_collapsed = false;
                        }
                    }
                });
            });
        s.apply_history(
            hotkey(ui, Key::Z, true),
            hotkey(ui, Key::Y, true) || shortcut(ui, Key::Z, true, true),
        );
        let border = ui.visuals().widgets.noninteractive.bg_stroke;
        ui.painter()
            .hline(header.x_range(), header.bottom(), border);
        if let Err(error) = s.ribbon(ui, &mut command) {
            self.status = error;
        }
        if (s.timeline.current != before || s.doc.revision() != revision) && !s.canvas.editing() {
            s.canvas.clear_history();
            s.delay = s.doc.frames[s.timeline.current].delay_ms;
        }
        command
    }
}

fn group<R>(ui: &mut Ui, title: &str, tools: impl FnOnce(&mut Ui) -> R) -> R {
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.;
        tools(ui)
    });
    let rect = row.response.rect;
    ui.painter().text(
        rect.center_top() + vec2(0., 71.),
        egui::Align2::CENTER_CENTER,
        title,
        egui::FontId::proportional(11.5),
        ui.visuals().weak_text_color(),
    );
    row.inner
}

impl Session {
    fn refresh_document(&mut self) {
        let g = self.doc.geometry;
        self.resize = [g.width, g.height];
        self.canvas.discard();
        self.canvas.clear_selection();
        self.timeline
            .select(self.timeline.current.min(self.doc.frames.len() - 1));
        self.delay = self.doc.frames[self.timeline.current].delay_ms;
        self.loops = self.doc.loop_count;
    }
    pub(super) fn transformed(&mut self, opts: &TransformOptions) -> Result<(), String> {
        self.doc.transform(opts).map_err(message)?;
        self.refresh_document();
        self.canvas.fit();
        Ok(())
    }
    fn can_undo(&self) -> bool {
        self.canvas.can_undo() || (!self.canvas.has_draft() && self.doc.can_undo())
    }
    fn can_redo(&self) -> bool {
        self.canvas.can_redo() || (!self.canvas.has_draft() && self.doc.can_redo())
    }

    pub(super) fn history(&mut self, ui: &mut Ui) {
        let undoable = self.can_undo();
        let redoable = self.can_redo();
        let undo = Icon::Undo
            .show(ui, "", false, undoable)
            .on_hover_text(tr!(editor_undo_shortcut))
            .clicked()
            || hotkey(ui, Key::Z, true);
        let redo = Icon::Redo
            .show(ui, "", false, redoable)
            .on_hover_text(tr!(editor_redo_shortcut))
            .clicked()
            || hotkey(ui, Key::Y, true)
            || (self.animated && shortcut(ui, Key::Z, true, true));
        if !self.animated && shortcut(ui, Key::Z, true, true) {
            self.canvas.clear_markup();
        }
        self.apply_history(undo, redo);
    }
    pub(super) fn apply_history(&mut self, undo: bool, redo: bool) {
        if undo || redo {
            self.timeline.stop();
        }
        if (undo || redo) && self.canvas.editing_gesture() {
            self.canvas.cancel_gesture();
        } else if undo && self.can_undo() {
            if self.canvas.can_undo() {
                self.canvas.undo();
            } else if self.doc.undo() {
                self.refresh_document();
            }
        } else if redo && self.can_redo() {
            if self.canvas.can_redo() {
                self.canvas.redo();
            } else if self.doc.redo() {
                self.refresh_document();
            }
        }
    }
    pub(super) fn zoom(&mut self, ui: &mut Ui) {
        if Icon::Out
            .show(ui, "", false, true)
            .on_hover_text(tr!(zoom_out))
            .clicked()
        {
            self.canvas.set_zoom(self.canvas.zoom / 1.25);
        }
        ui.label(format!("{:.0}%", self.canvas.zoom * 100.))
            .on_hover_text(tr!(editor_canvas_navigation_hint));
        if Icon::In
            .show(ui, "", false, true)
            .on_hover_text(tr!(zoom_in))
            .clicked()
        {
            self.canvas.set_zoom(self.canvas.zoom * 1.25);
        }
        if Icon::Actual
            .show(ui, "", false, true)
            .on_hover_text(tr!(actual_size))
            .clicked()
        {
            self.canvas.set_zoom(1.);
        }
        if Icon::Fit
            .show(ui, "", false, true)
            .on_hover_text(tr!(fit_to_window))
            .clicked()
        {
            self.canvas.fit();
        }
    }
    pub(super) fn insert_image(&mut self, image: RgbaImage) {
        let g = self.doc.geometry;
        let x = (g.width.saturating_sub(image.width())) / 2;
        let y = (g.height.saturating_sub(image.height())) / 2;
        self.canvas.insert(image, pos2(x as f32, y as f32), None);
        self.panel = Panel::Layer;
        self.sidebar = true;
        self.timeline.stop();
    }
    pub(super) fn add_image(&mut self) -> Result<(), String> {
        if let Some(path) = file_dialog().pick_file() {
            let source = path.clone();
            let (tx, result) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .spawn(move || {
                    let _ = tx.send(load_rgba(&source));
                })
                .map_err(message)?;
            self.timeline.stop();
            self.layer_import = Some(super::LayerImport { path, result });
        }
        Ok(())
    }
    fn choose_tool(&mut self, tool: Icon, panel: Panel) {
        self.timeline.stop();
        self.canvas.select_tool(tool);
        if tool == Icon::Text
            && self
                .canvas
                .active
                .is_some_and(|idx| self.canvas.layers[idx].text.is_none())
        {
            self.canvas.active = None;
        }
        self.panel = panel;
        self.sidebar = true;
    }
    fn tools(&mut self, ui: &mut Ui, options: &[(Icon, &str)], panel: Panel) {
        for &(tool, label) in options {
            let selected = self.canvas.tool == tool && self.panel == panel;
            let icon = if tool == Icon::Image { Icon::Pan } else { tool };
            let enabled = tool != Icon::Image || !self.canvas.layers.is_empty();
            let compact = panel == Panel::Layer && compact_image_tools(ui);
            if icon
                .ribbon_button(ui, label, selected, enabled, compact)
                .clicked()
            {
                self.choose_tool(tool, panel);
            }
        }
    }

    fn ribbon(&mut self, ui: &mut Ui, command: &mut Option<FileAction>) -> Result<(), String> {
        let blocked = self.canvas.has_draft();
        if ui.is_enabled() && !ui.ctx().egui_wants_keyboard_input() {
            let zoom = |key| ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key));
            if zoom(Key::Num0) {
                self.canvas.fit();
            } else if zoom(Key::Num1) {
                self.canvas.set_zoom(1.);
            } else if zoom(Key::Plus) || zoom(Key::Equals) {
                self.canvas.set_zoom(self.canvas.zoom * 1.25);
            } else if zoom(Key::Minus) {
                self.canvas.set_zoom(self.canvas.zoom / 1.25);
            }
            if !blocked {
                for (key, icon) in [
                    (Key::ArrowLeft, Icon::Earlier),
                    (Key::ArrowRight, Icon::Later),
                ] {
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, key)) {
                        self.frame_action(icon)?;
                    }
                }
            }
        }
        if hotkey(ui, Key::Delete, false) && self.canvas.active.is_some() {
            self.canvas.delete_layer();
        }
        if !blocked {
            if hotkey(ui, Key::Space, false) {
                self.timeline.toggle(&self.doc);
            }
            if hotkey(ui, Key::A, true) {
                self.timeline.select_all(self.doc.frames.len());
            }
            if hotkey(ui, Key::G, true) {
                self.timeline.jump = true;
            }
            if hotkey(ui, Key::I, true) {
                self.frame_action(Icon::Import)?;
            }
            let last = self.doc.frames.len() - 1;
            for (key, index) in [
                (Key::ArrowLeft, self.timeline.current.saturating_sub(1)),
                (Key::ArrowRight, (self.timeline.current + 1).min(last)),
                (Key::Home, 0),
                (Key::End, last),
            ] {
                let extend = shortcut(ui, key, false, true);
                if extend || hotkey(ui, key, false) {
                    self.timeline.click(index, extend, false);
                }
            }
            if hotkey(ui, Key::D, true) {
                self.frame_action(Icon::Duplicate)?;
            }
            if hotkey(ui, Key::Delete, false) {
                self.frame_action(Icon::Delete)?;
            }
        }
        if self.ribbon_collapsed {
            return Ok(());
        }
        let (region, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 88.), egui::Sense::hover());
        let mut tools = ui.new_child(egui::UiBuilder::new().max_rect(region.shrink2(vec2(6., 0.))));
        tools.set_clip_rect(region.intersect(ui.clip_rect()));
        ui.painter().hline(
            region.x_range(),
            region.bottom(),
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        ScrollArea::horizontal()
            .id_salt(("editor-ribbon", self.tab as u8))
            .animated(false)
            .auto_shrink([false, false])
            .show(&mut tools, |ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 78.),
                    Layout::left_to_right(Align::Min),
                    |ui| match self.tab {
                        Tab::File => self.file_tools(ui, command),
                        Tab::Home => self.home_tools(ui),
                        Tab::Playback => {
                            ui.add_enabled_ui(!blocked, |ui| self.playback_tools(ui));
                            ui.separator();
                            self.view_tools(ui);
                            Ok(())
                        }
                        Tab::Edit => ui.add_enabled_ui(!blocked, |ui| self.edit_tools(ui)).inner,
                        Tab::Draw => {
                            self.drawing_tools(ui);
                            Ok(())
                        }
                        Tab::Image => {
                            ui.add_enabled_ui(!blocked, |ui| self.image_tools(ui))
                                .inner?;
                            ui.separator();
                            self.insert_tools(ui)
                        }
                        Tab::Statistics => {
                            self.statistics(ui);
                            Ok(())
                        }
                    },
                )
                .inner
            })
            .inner
    }

    fn file_tools(&mut self, ui: &mut Ui, command: &mut Option<FileAction>) -> Result<(), String> {
        group(ui, tr!(file), |ui| {
            for (action, icon, label, shortcut) in [
                (FileAction::New, Icon::New, tr!(new), "Ctrl+N"),
                (FileAction::Open, Icon::Open, tr!(open), "Ctrl+O"),
                (
                    FileAction::Capture,
                    Icon::Image,
                    tr!(capture_frame_short),
                    "",
                ),
            ] {
                let button = icon.tile(ui, label, false, true);
                if button.clicked() {
                    *command = Some(action);
                }
                if !shortcut.is_empty() {
                    button.on_hover_text(shortcut);
                }
            }
        });
        ui.separator();
        group(ui, tr!(insert), |ui| self.add_frame_tools(ui))?;
        ui.separator();
        group(ui, tr!(export), |ui| {
            if Icon::Save
                .tile(
                    ui,
                    tr!(export),
                    self.sidebar && self.panel == Panel::Export,
                    !self.canvas.has_draft(),
                )
                .clicked()
            {
                *command = Some(FileAction::Export);
            }
        });
        ui.separator();
        group(ui, tr!(clipboard), |ui| {
            if Icon::Copy
                .tile(ui, tr!(copy_frame), false, !self.canvas.has_draft())
                .on_hover_text("Ctrl+C")
                .clicked()
            {
                *command = Some(FileAction::Copy);
            }
            if Icon::Image
                .tile(ui, tr!(paste), false, true)
                .on_hover_text("Ctrl+V")
                .clicked()
            {
                *command = Some(FileAction::Paste);
            }
        });
        Ok(())
    }

    fn add_frame_tools(&mut self, ui: &mut Ui) -> Result<(), String> {
        for (icon, label) in [
            (Icon::Import, tr!(import_frames_short)),
            (Icon::Blank, tr!(blank)),
        ] {
            let button = icon.tile(ui, label, false, !self.canvas.has_draft());
            if button.clicked() {
                self.frame_action(icon)?;
            }
            if icon == Icon::Import {
                button.on_hover_text("Ctrl+I");
            }
        }
        Ok(())
    }

    fn home_tools(&mut self, ui: &mut Ui) -> Result<(), String> {
        group(ui, tr!(history), |ui| {
            for (icon, label, keys, enabled) in [
                (Icon::Undo, tr!(undo), "Ctrl+Z", self.can_undo()),
                (Icon::Redo, tr!(redo), "Ctrl+Y", self.can_redo()),
            ] {
                if icon
                    .tile(ui, label, false, enabled)
                    .on_hover_text(keys)
                    .clicked()
                {
                    self.apply_history(icon == Icon::Undo, icon == Icon::Redo);
                }
            }
        });
        ui.separator();
        let enabled = !self.canvas.has_draft();
        group(ui, tr!(frames), |ui| -> Result<(), String> {
            self.add_frame_tools(ui)?;
            if Icon::Duplicate
                .tile(ui, tr!(duplicate), false, enabled)
                .on_hover_text("Ctrl+D")
                .clicked()
            {
                self.frame_action(Icon::Duplicate)?;
            }
            if Icon::Delete
                .tile(
                    ui,
                    tr!(delete),
                    false,
                    enabled && self.timeline.selected.len() < self.doc.frames.len(),
                )
                .on_hover_text("Delete")
                .clicked()
            {
                self.frame_action(Icon::Delete)?;
            }
            Ok(())
        })?;
        ui.separator();
        group(ui, tr!(zoom), |ui| {
            if Icon::Actual
                .tile(ui, tr!(actual_size), false, true)
                .on_hover_text("Ctrl+1")
                .clicked()
            {
                self.canvas.set_zoom(1.);
            }
            if Icon::Fit
                .tile(ui, tr!(animation_fit_short), false, true)
                .on_hover_text("Ctrl+0")
                .clicked()
            {
                self.canvas.fit();
            }
        });
        ui.separator();
        group(ui, tr!(selection), |ui| {
            if Icon::Select
                .tile(ui, tr!(select_all), false, enabled)
                .on_hover_text("Ctrl+A")
                .clicked()
            {
                self.timeline.select_all(self.doc.frames.len());
            }
            if Icon::Next
                .tile(ui, tr!(go_to), false, enabled)
                .on_hover_text("Ctrl+G")
                .clicked()
            {
                self.timeline.jump = true;
            }
        });
        Ok(())
    }

    fn playback_tools(&mut self, ui: &mut Ui) {
        group(ui, tr!(playback), |ui| {
            for (icon, label, enabled) in self.timeline.navigation(self.doc.frames.len()) {
                if icon.tile(ui, label, icon == Icon::Pause, enabled).clicked() {
                    self.timeline.navigate(icon, &self.doc);
                }
            }
        });
        ui.separator();
        group(ui, tr!(preview_options), |ui| {
            let timeline = &mut self.timeline;
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 3.;
                ui.label(tr!(preview_speed));
                egui::ComboBox::from_id_salt("preview-speed")
                    .width(82.)
                    .selected_text(format!("{}×", timeline.speed))
                    .show_ui(ui, |ui| {
                        for n in [0.25, 0.5, 0.75, 1., 1.25, 1.5, 2., 4.] {
                            if ui
                                .selectable_value(&mut timeline.speed, n, format!("{n}×"))
                                .changed()
                            {
                                timeline.reschedule(&self.doc);
                            }
                        }
                    });
            });
            ui.add_space(10.);
            ui.vertical(|ui| {
                ui.checkbox(&mut timeline.repeat, tr!(loop_playback));
                ui.checkbox(&mut timeline.skip_late, tr!(skip_late_frames));
            });
        });
    }

    fn edit_tools(&mut self, ui: &mut Ui) -> Result<(), String> {
        use super::timeline::Action;
        let count = self.doc.frames.len();
        let current = self.timeline.current;
        group(ui, tr!(delete), |ui| -> Result<(), String> {
            for (icon, label, enabled, op) in [
                (
                    Icon::Delete,
                    tr!(selected),
                    self.timeline.selected.len() < count,
                    Action::Edit(Icon::Delete),
                ),
                (Icon::First, tr!(before), current > 0, Action::DeleteBefore),
                (
                    Icon::Last,
                    tr!(after),
                    current + 1 < count,
                    Action::DeleteAfter,
                ),
            ] {
                if icon.tile(ui, label, false, enabled).clicked() {
                    self.run_frame_action(op)?;
                }
            }
            Ok(())
        })?;
        ui.separator();
        group(ui, tr!(order), |ui| -> Result<(), String> {
            for (icon, label, boundary, keys) in [
                (Icon::Earlier, tr!(frame_left), 0, "Alt+←"),
                (Icon::Later, tr!(frame_right), count - 1, "Alt+→"),
            ] {
                if icon
                    .tile(
                        ui,
                        label,
                        false,
                        !self.timeline.selected.contains(&boundary),
                    )
                    .on_hover_text(keys)
                    .clicked()
                {
                    self.frame_action(icon)?;
                }
            }
            if Icon::FlipX
                .tile(ui, tr!(reverse), false, count > 1)
                .on_hover_text(tr!(animation_reverse_scope_hint))
                .clicked()
            {
                self.run_frame_action(Action::Reverse)?;
            }
            Ok(())
        })?;
        ui.separator();
        group(ui, tr!(duration), |ui| {
            for (icon, panel, label, hint) in [
                (Icon::Panel, Panel::Timing, tr!(timing), tr!(timing)),
                (
                    Icon::Out,
                    Panel::AdjustDelay,
                    tr!(adjust),
                    tr!(adjust_duration),
                ),
                (Icon::In, Panel::ScaleDelay, tr!(scale), tr!(scale_duration)),
            ] {
                if icon
                    .tile(ui, label, self.sidebar && self.panel == panel, true)
                    .on_hover_text(hint)
                    .clicked()
                {
                    self.timeline.stop();
                    self.panel = panel;
                    self.sidebar = true;
                }
            }
        });
        Ok(())
    }

    fn statistics(&mut self, ui: &mut Ui) {
        use super::animation::timestamp;
        self.timeline.refresh_times(&self.doc);
        let total = self.timeline.duration();
        let selected = self.timeline.selected.iter().fold(0_u64, |sum, &i| {
            sum.saturating_add(self.doc.frames[i].delay_ms)
        });
        let average = total as f64 / self.doc.frames.len() as f64;
        let g = self.doc.geometry;
        let mut column = |title: &str, first: &str, a: String, second: &str, b: String| {
            group(ui, title, |ui| {
                ui.vertical(|ui| {
                    ui.add_space(6.);
                    ui.horizontal(|ui| {
                        ui.weak(first);
                        ui.label(a);
                    });
                    ui.horizontal(|ui| {
                        ui.weak(second);
                        ui.label(b);
                    });
                });
            });
            ui.separator();
        };
        column(
            tr!(general),
            tr!(size_prefix),
            format!("{} × {}", g.width, g.height),
            tr!(frame_count_prefix),
            self.doc.frames.len().to_string(),
        );
        column(
            tr!(duration),
            tr!(total),
            timestamp(total),
            tr!(mean_delay),
            format!("{average:.1} ms"),
        );
        column(
            tr!(current_position),
            tr!(frame),
            (self.timeline.current + 1).to_string(),
            tr!(time),
            timestamp(self.timeline.elapsed()),
        );
        column(
            tr!(selected_frames),
            tr!(selected_frames_prefix),
            self.timeline.selected.len().to_string(),
            tr!(duration_prefix),
            timestamp(selected),
        );
    }
    fn insert_tools(&mut self, ui: &mut Ui) -> Result<(), String> {
        let compact = compact_image_tools(ui);
        group(ui, tr!(insert), |ui| -> Result<(), String> {
            if Icon::Image
                .ribbon_button(ui, tr!(editor_add_image_dialog), false, true, compact)
                .clicked()
            {
                self.add_image()?;
            }
            self.tools(ui, &[(Icon::Text, tr!(add_text))], Panel::Layer);
            Ok(())
        })?;
        ui.separator();
        group(ui, tr!(layers), |ui| {
            self.tools(ui, &[(Icon::Image, tr!(move_layer))], Panel::Layer);
        });
        Ok(())
    }
    fn drawing_tools(&mut self, ui: &mut Ui) {
        group(ui, tr!(draw), |ui| {
            self.tools(
                ui,
                &[
                    (Icon::Brush, tr!(brush)),
                    (Icon::Highlight, tr!(highlight)),
                    (Icon::Eraser, tr!(drawing_eraser)),
                ],
                Panel::Draw,
            );
        });
        ui.separator();
        group(ui, tr!(shapes), |ui| {
            self.tools(
                ui,
                &[
                    (Icon::Line, tr!(line)),
                    (Icon::Arrow, tr!(arrow)),
                    (Icon::Rectangle, tr!(rectangle)),
                    (Icon::Ellipse, tr!(ellipse)),
                ],
                Panel::Draw,
            );
        });
        ui.separator();
        group(ui, tr!(obscure), |ui| {
            self.tools(
                ui,
                &[(Icon::Mosaic, tr!(mosaic)), (Icon::Blur, tr!(blur))],
                Panel::Draw,
            );
        });
        ui.separator();
        group(ui, tr!(tools), |ui| {
            self.tools(ui, &[(Icon::Select, tr!(select))], Panel::Effects);
        });
    }
    fn image_tools(&mut self, ui: &mut Ui) -> Result<(), String> {
        group(ui, tr!(canvas), |ui| {
            if Icon::Resize
                .tile(
                    ui,
                    tr!(resize),
                    self.sidebar && self.panel == Panel::Resize,
                    true,
                )
                .clicked()
            {
                self.choose_tool(Icon::Pan, Panel::Resize);
            }
            self.tools(ui, &[(Icon::Crop, tr!(crop))], Panel::Crop);
        });
        ui.separator();
        let mut transform = None;
        group(ui, tr!(transform), |ui| {
            let compact = compact_image_tools(ui);
            let button =
                Icon::Rotate.ribbon_button(ui, tr!(editor_rotate_dialog), false, true, compact);
            Popup::menu(&button).show(|ui| {
                for (angle, label) in [
                    (90, tr!(editor_rotate_clockwise)),
                    (180, tr!(editor_rotate_half_turn)),
                    (270, tr!(editor_rotate_counterclockwise)),
                ] {
                    if ui.button(label).clicked() {
                        transform = Some(TransformOptions {
                            rotation: angle,
                            ..Default::default()
                        });
                        ui.close();
                    }
                }
            });
            for (icon, label) in [
                (Icon::FlipX, tr!(flip_horizontal)),
                (Icon::FlipY, tr!(flip_vertical)),
            ] {
                if icon
                    .ribbon_button(ui, label, false, true, compact)
                    .clicked()
                {
                    transform = Some(TransformOptions {
                        flip_horizontal: icon == Icon::FlipX,
                        flip_vertical: icon == Icon::FlipY,
                        ..Default::default()
                    });
                }
            }
        });
        if let Some(opts) = transform {
            self.transformed(&opts)?;
        }
        ui.separator();
        group(ui, tr!(image), |ui| {
            for (icon, label, panel) in [
                (Icon::Effects, tr!(effects), Panel::Effects),
                (Icon::Text, tr!(editor_ocr_and_privacy), Panel::Recognition),
            ] {
                if icon
                    .tile(ui, label, self.sidebar && self.panel == panel, true)
                    .clicked()
                {
                    self.canvas.tool = Icon::Select;
                    self.timeline.stop();
                    self.panel = panel;
                    self.sidebar = true;
                }
            }
        });
        Ok(())
    }
    fn view_tools(&mut self, ui: &mut Ui) {
        let compact = ui.ctx().content_rect().width() < 940.;
        group(ui, tr!(zoom), |ui| {
            if Icon::Fit
                .ribbon_button(ui, tr!(fit_to_window), false, true, compact)
                .clicked()
            {
                self.canvas.fit();
            }
            if Icon::Actual
                .ribbon_button(ui, tr!(actual_size), false, true, compact)
                .clicked()
            {
                self.canvas.set_zoom(1.);
            }
            if Icon::Out
                .ribbon_button(ui, tr!(zoom_out), false, true, compact)
                .clicked()
            {
                self.canvas.set_zoom(self.canvas.zoom / 1.25);
            }
            if Icon::In
                .ribbon_button(ui, tr!(zoom_in), false, true, compact)
                .clicked()
            {
                self.canvas.set_zoom(self.canvas.zoom * 1.25);
            }
        });
        ui.separator();
        group(ui, tr!(view), |ui| {
            if Icon::Pan
                .ribbon_button(ui, tr!(pan), self.canvas.tool == Icon::Pan, true, compact)
                .clicked()
            {
                self.canvas.select_tool(Icon::Pan);
            }
            if Icon::Panel
                .ribbon_button(ui, tr!(properties), self.sidebar, true, compact)
                .clicked()
            {
                self.sidebar = !self.sidebar;
            }
        });
    }
    pub(super) fn frame_action(&mut self, action: Icon) -> Result<(), String> {
        self.timeline.stop();
        let selected: Vec<_> = self.timeline.selected.iter().copied().collect();
        let current = self.timeline.current;
        match action {
            Icon::Blank => {
                self.doc
                    .add_blank(current + 1, self.delay)
                    .map_err(message)?;
                self.timeline.select(current + 1);
            }
            Icon::Import => {
                self.timeline.import_paths = file_dialog().pick_files();
                return Ok(());
            }
            Icon::Duplicate => {
                self.doc.duplicate(&selected).map_err(message)?;
                self.timeline
                    .set_selection(selected.iter().enumerate().map(|(i, idx)| idx + i + 1));
            }
            Icon::Delete => {
                if selected.len() == self.doc.frames.len() {
                    return Err(tr!(animation_last_frame_required).to_owned());
                }
                self.doc.delete(&selected).map_err(message)?;
                self.timeline
                    .select(selected[0].min(self.doc.frames.len() - 1));
            }
            Icon::Earlier | Icon::Later => {
                let moved = self
                    .doc
                    .move_selected(&selected, if action == Icon::Earlier { -1 } else { 1 })
                    .map_err(message)?;
                let primary = selected.iter().position(|&idx| idx == current).unwrap_or(0);
                let current = moved[primary];
                self.timeline.set_selection(moved);
                self.timeline.set_primary(current);
            }
            _ => unreachable!(),
        }
        self.delay = self.doc.frames[self.timeline.current].delay_ms;
        self.canvas.discard();
        Ok(())
    }
}
