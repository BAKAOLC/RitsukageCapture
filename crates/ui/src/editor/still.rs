//! Single-image workspace. File operations, layers and undo share the editor model.
pub(super) mod selection;
use super::{
    hotkey, recognition::Scan, ribbon::FileAction, shortcut, Editor, Icon, Key, Panel, PixelEffect,
    PixelEffectKind, Session, TransformOptions,
};
use egui::{
    pos2, vec2, Align, Button, Color32, Label, Layout, Modifiers, Rect, Response, RichText, Slider,
    StrokeKind, Ui, UiBuilder, ViewportCommand, WindowLevel,
};
use std::path::Path;

const TOOLBAR: f32 = 40.;
const OPTIONS: f32 = 40.;
const STATUS: f32 = 36.;
const RAIL: f32 = 60.;

fn is_strip(icon: Icon) -> bool {
    matches!(icon, Icon::Crop | Icon::Rows | Icon::Columns)
}

fn row(parent: &mut Ui, rect: Rect) -> Ui {
    let mut ui = parent.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    ui.set_clip_rect(rect.intersect(parent.clip_rect()));
    ui.spacing_mut().item_spacing.x = 4.;
    ui.spacing_mut().button_padding = vec2(6., 3.);
    ui.spacing_mut().interact_size = vec2(28., 28.);
    ui
}

fn flat_button(ui: &mut Ui, icon: Icon, selected: bool, label: &str) -> Response {
    let button = icon.show(ui, "", selected, true);
    button.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
    });
    button.on_hover_text(label)
}

fn menu(ui: &mut Ui, label: &str, items: impl FnOnce(&mut Ui)) {
    let button = Button::new(label)
        .frame_when_inactive(false)
        .min_size(vec2(48., 30.));
    egui::containers::menu::MenuButton::from_button(button).ui(ui, items);
}

fn tool_name(icon: Icon) -> &'static str {
    match icon {
        Icon::Pan => tr!(pan),
        Icon::Image => tr!(move_layer),
        Icon::Select => tr!(selection_tool),
        Icon::Crop => tr!(crop),
        Icon::Rows => tr!(delete_rows),
        Icon::Columns => tr!(delete_columns),
        Icon::Rectangle => tr!(rectangle),
        Icon::Ellipse => tr!(ellipse),
        Icon::Line => tr!(line),
        Icon::Arrow => tr!(arrow),
        Icon::Text => tr!(text_tool),
        Icon::Brush => tr!(brush),
        Icon::Highlight => tr!(highlighter),
        Icon::Eraser => tr!(eraser),
        Icon::Mosaic => tr!(mosaic),
        Icon::Blur => tr!(blur),
        _ => tr!(draw),
    }
}

const HOTKEYS: [(Key, Icon, &str); 7] = [
    (Key::Num1, Icon::Rectangle, "Shift+1"),
    (Key::Num3, Icon::Arrow, "Shift+3"),
    (Key::Num5, Icon::Brush, "Shift+5"),
    (Key::Num6, Icon::Highlight, "Shift+6"),
    (Key::Num7, Icon::Mosaic, "Shift+7"),
    (Key::Num8, Icon::Text, "Shift+8"),
    (Key::Num9, Icon::Eraser, "Shift+9"),
];

impl Editor {
    pub(super) fn still_loading(
        &mut self,
        ui: &mut Ui,
        path: &Path,
        directory: &Path,
        stage: usize,
    ) -> bool {
        let bounds = ui.available_rect_before_wrap();
        if self.session.is_some() {
            let mut frozen = ui.new_child(UiBuilder::new().max_rect(bounds));
            frozen.disable();
            let _ = self.still_bar(&mut frozen);
            let _ = self.still_layout(&mut frozen, directory);
        } else {
            ui.painter()
                .rect_filled(bounds, 0., ui.visuals().extreme_bg_color);
        }
        let panel = Rect::from_center_size(
            bounds.center(),
            vec2(386f32.min(bounds.width() - 32.), 102.),
        );
        ui.painter().rect(
            panel,
            8.,
            ui.visuals().panel_fill,
            ui.visuals().widgets.noninteractive.bg_stroke,
            StrokeKind::Inside,
        );
        let mut body = ui.new_child(UiBuilder::new().max_rect(panel.shrink(16.)));
        let canceled = body
            .horizontal(|ui| {
                ui.spinner();
                ui.strong(match stage {
                    0 => tr!(editor_opening_image),
                    1 => tr!(editor_decoding_image),
                    _ => tr!(editor_preparing_canvas),
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.button(tr!(cancel)).on_hover_text("Esc").clicked()
                })
                .inner
            })
            .inner;
        body.add_space(6.);
        body.add(
            Label::new(
                RichText::new(path.file_name().unwrap_or_default().to_string_lossy()).weak(),
            )
            .truncate(),
        )
        .on_hover_text(path.display().to_string());
        canceled
    }

    pub(super) fn still_bar(&mut self, ui: &mut Ui) -> Result<Option<FileAction>, String> {
        use FileAction::*;
        let mut command = [
            (New, Key::N),
            (Open, Key::O),
            (Paste, Key::V),
            (Copy, Key::C),
            (ExportNow, Key::S),
            (Print, Key::P),
        ]
        .into_iter()
        .find_map(|(action, key)| hotkey(ui, key, true).then_some(action));
        if shortcut(ui, Key::S, true, true) {
            command = Some(QuickSave);
        }
        let Some(s) = &mut self.session else {
            return Ok(self.empty_image(ui).or(command));
        };
        let all = ui.available_rect_before_wrap();
        let wide = all.width() >= 960.;
        if s.canvas.still.wide != Some(wide) {
            s.canvas.still.wide = Some(wide);
            s.sidebar = s.canvas.still.inspector_override.unwrap_or(wide);
        }
        let toolbar =
            Rect::from_min_size(all.min, vec2(all.width(), TOOLBAR)).shrink2(vec2(8., 0.));
        let mut paste_layer = shortcut(ui, Key::V, true, true);
        let mut copy_close = hotkey(ui, Key::C, true);
        if shortcut(ui, Key::C, true, true) {
            command = Some(Copy);
        }

        // Reserve the right-hand controls before placing optional toolbar shortcuts.
        let mut right = row(ui, toolbar);
        let left_edge = right
            .with_layout(Layout::right_to_left(Align::Center), |ui| {
                if flat_button(
                    ui,
                    Icon::Panel,
                    s.sidebar,
                    tr!(editor_toggle_properties_shortcut),
                )
                .clicked()
                {
                    s.toggle_inspector();
                }
                if flat_button(ui, Icon::Pin, self.pinned, tr!(keep_window_on_top)).clicked() {
                    self.pinned = !self.pinned;
                    ui.ctx()
                        .send_viewport_cmd(ViewportCommand::WindowLevel(if self.pinned {
                            WindowLevel::AlwaysOnTop
                        } else {
                            WindowLevel::Normal
                        }));
                }
                ui.separator();
                if Icon::Save
                    .show(
                        ui,
                        if toolbar.width() >= 570. {
                            tr!(export)
                        } else {
                            ""
                        },
                        s.sidebar && s.panel == Panel::Export,
                        true,
                    )
                    .on_hover_text(tr!(editor_export_dialog))
                    .clicked()
                {
                    command = Some(Export);
                }
                if toolbar.width() >= 640.
                    && ui
                        .add_enabled(!self.output.busy(), Button::new(tr!(quick_save)))
                        .on_hover_text(tr!(review_quick_save_shortcut))
                        .clicked()
                {
                    command = Some(QuickSave);
                }
                ui.cursor().right()
            })
            .inner;
        let mut bar = row(
            ui,
            Rect::from_min_max(toolbar.min, pos2(left_edge - 5., toolbar.bottom())),
        );
        menu(&mut bar, tr!(file), |ui| {
            ui.set_min_width(224.);
            for (action, label, shortcut) in [
                (New, tr!(editor_new_dialog), "Ctrl+N"),
                (Open, tr!(editor_open_dialog), "Ctrl+O"),
                (Paste, tr!(paste_image), "Ctrl+V"),
                (Capture, tr!(capture_frame), ""),
                (ExportNow, tr!(save_as), "Ctrl+S"),
                (QuickSave, tr!(quick_save), "Ctrl+Shift+S"),
                (Copy, tr!(copy_and_close), "Ctrl+C"),
                (Copy, tr!(copy_image), "Ctrl+Shift+C"),
                (Export, tr!(editor_export_dialog), ""),
                (Print, tr!(editor_print_dialog), "Ctrl+P"),
            ] {
                if matches!(action, ExportNow | Export) {
                    ui.separator();
                }
                let enabled = !matches!(action, QuickSave | ExportNow) || !self.output.busy();
                if ui
                    .add_enabled(enabled, Button::new(label).shortcut_text(shortcut))
                    .clicked()
                {
                    copy_close = action == Copy && shortcut == "Ctrl+C";
                    command = Some(action);
                    ui.close();
                }
            }
            if ui
                .add_enabled(!self.output.busy(), Button::new(tr!(export_pdf)))
                .clicked()
            {
                self.output.choose_pdf();
                command = Some(ExportNow);
                ui.close();
            }
            ui.separator();
            if ui
                .add(Button::new(tr!(close)).shortcut_text("Ctrl+W"))
                .clicked()
            {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                ui.close();
            }
        });
        s.image_menu(&mut bar)?;
        s.tools_menu(&mut bar, &mut paste_layer)?;
        if bar.available_width() >= 255. {
            bar.separator();
            for (action, icon, text) in [
                (New, Icon::New, tr!(editor_new_shortcut)),
                (Open, Icon::Open, tr!(editor_open_shortcut)),
                (Paste, Icon::Import, tr!(editor_paste_shortcut)),
            ] {
                let alternate;
                let hint = if action == Paste {
                    alternate = format!("{text}\n{}", tr!(editor_paste_layer_shortcut));
                    alternate.as_str()
                } else {
                    text
                };
                if flat_button(&mut bar, icon, false, hint).clicked() {
                    command = Some(action);
                }
            }
        }
        bar.separator();
        s.history(&mut bar);
        if bar.available_width() >= 45. {
            bar.separator();
            let hint = format!(
                "{}\n{}",
                tr!(editor_copy_close_shortcut),
                tr!(editor_copy_only_shortcut)
            );
            if flat_button(&mut bar, Icon::Copy, false, &hint).clicked() {
                command = Some(Copy);
                copy_close = true;
            }
        }
        if bar.available_width() >= 54.
            && bar
                .selectable_label(s.sidebar && s.panel == Panel::Recognition, tr!(ocr))
                .on_hover_text(tr!(editor_detection_hint))
                .clicked()
        {
            s.start_recognition(Scan::Text);
        }
        if bar.available_width() >= 40. {
            let text = if bar.available_width() >= 104. {
                tr!(insert)
            } else {
                ""
            };
            if Icon::Image
                .show(&mut bar, text, false, true)
                .on_hover_text(tr!(insert_image_layer))
                .clicked()
            {
                s.add_image()?;
            }
        }
        if paste_layer {
            s.insert_image(self.output.paste()?);
        }
        if hotkey(ui, Key::W, true) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
        if command == Some(Copy) && copy_close && !self.output.busy() {
            self.output.copy(s)?;
            self.output.saved_revision = Some(s.revision());
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            command = None;
        }
        Ok(command)
    }

    fn empty_image(&self, ui: &mut Ui) -> Option<FileAction> {
        use FileAction::*;
        let bounds = ui.available_rect_before_wrap();
        let panel = Rect::from_center_size(
            bounds.center(),
            vec2((bounds.width() - 36.).min(464.), 162.),
        );
        ui.painter()
            .rect_filled(bounds, 0., ui.visuals().extreme_bg_color);
        ui.painter().rect(
            panel,
            8.,
            ui.visuals().panel_fill,
            ui.visuals().widgets.noninteractive.bg_stroke,
            StrokeKind::Inside,
        );
        let mut body = ui.new_child(
            UiBuilder::new()
                .max_rect(panel.shrink(22.))
                .layout(Layout::top_down(Align::Center)),
        );
        body.heading(tr!(drop_an_image_here));
        body.add_space(11.);
        let mut selected = None;
        let width = ((body.available_width() - 24.) / 4.).floor();
        body.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.;
            for (icon, text, action, hint) in [
                (Icon::Open, tr!(open), Open, tr!(editor_open_shortcut)),
                (Icon::New, tr!(new), New, tr!(editor_new_shortcut)),
                (Icon::Import, tr!(paste), Paste, tr!(editor_paste_shortcut)),
                (
                    Icon::Image,
                    tr!(capture_frame_short),
                    Capture,
                    tr!(capture_frame),
                ),
            ] {
                let label = if width >= 86. { text } else { "" };
                let mut button = Button::image_and_text(icon.image(ui, 16.), label)
                    .image_tint_follows_text_color(true);
                if action == Open {
                    button = Button::image_and_text(
                        icon.image(ui, 16.).tint(Color32::WHITE),
                        RichText::new(label).color(Color32::WHITE),
                    )
                    .fill(ui.visuals().hyperlink_color);
                }
                if ui
                    .add_sized([width, 34.], button)
                    .on_hover_text(hint)
                    .clicked()
                {
                    selected = Some(action);
                }
            }
        });
        if !self.status.is_empty() {
            body.add_space(8.);
            body.add(Label::new(RichText::new(&self.status).weak()).truncate())
                .on_hover_text(&self.status);
        }
        selected
    }

    pub(super) fn still_layout(&mut self, ui: &mut Ui, directory: &Path) -> Result<(), String> {
        let Some(s) = &mut self.session else {
            return Ok(());
        };
        let revision = s.doc.revision();
        let all = ui.available_rect_before_wrap();
        let top = all.top() + TOOLBAR;
        let bottom = all.bottom() - STATUS;
        let middle = Rect::from_min_max(pos2(all.left(), top + OPTIONS), pos2(all.right(), bottom));
        let rail = Rect::from_min_size(middle.min, vec2(RAIL, middle.height()));
        let line = ui.visuals().widgets.noninteractive.bg_stroke;
        for y in [top, middle.top(), bottom] {
            ui.painter().hline(all.x_range(), y, line);
        }
        ui.painter().vline(rail.right(), middle.y_range(), line);
        s.still_keys(ui);
        s.tools_rail(ui, rail);
        let mut controls = row(
            ui,
            Rect::from_min_max(
                pos2(all.left() + 12., top),
                pos2(all.right() - 8., middle.top()),
            ),
        );
        s.options(&mut controls)?;
        let mut area = middle;
        area.min.x += RAIL + 1.;
        if s.sidebar {
            let right = area.right();
            area.max.x -= 254.;
            let properties =
                Rect::from_min_max(pos2(area.right() + 1., middle.top()), pos2(right, bottom));
            let mut pane = ui.new_child(UiBuilder::new().max_rect(properties));
            pane.set_clip_rect(properties.intersect(ui.clip_rect()));
            s.properties(&mut pane, &mut self.output, directory, &mut self.status)?;
            if !s.sidebar {
                s.canvas.still.inspector_override = Some(false);
            }
        }
        let mut canvas = ui.new_child(UiBuilder::new().max_rect(area));
        let apply = s.canvas.show_still(&mut canvas, &s.doc, area.size())?;
        if canvas.is_enabled()
            && !apply
            && is_strip(s.canvas.tool)
            && canvas.input(|i| i.pointer.secondary_clicked())
            && canvas.rect_contains_pointer(area)
        {
            s.cancel_strip();
        }
        if apply && !s.canvas.has_draft() {
            s.apply_crop()?;
            s.cancel_strip();
        }
        if revision != s.doc.revision() {
            s.canvas.clear_history();
        }
        let footer = Rect::from_min_max(pos2(all.left() + 12., bottom), all.max - vec2(8., 0.));
        let modified = self.output.saved_revision != Some(s.revision());
        s.still_status(ui, footer, modified, &mut self.status, &mut self.output);
        Ok(())
    }
}

impl Session {
    pub(super) fn cancel_strip(&mut self) -> bool {
        if !is_strip(self.canvas.tool) {
            return false;
        }
        self.canvas.clear_selection();
        self.pick_tool(Icon::Pan);
        self.sidebar = self
            .canvas
            .still
            .inspector_override
            .unwrap_or(self.canvas.still.wide.unwrap_or_default());
        true
    }

    fn toggle_inspector(&mut self) {
        self.sidebar = !self.sidebar;
        self.canvas.still.inspector_override = Some(self.sidebar);
    }

    pub(super) fn still_tool_name(&self) -> &'static str {
        tool_name(self.canvas.tool)
    }

    fn image_menu(&mut self, ui: &mut Ui) -> Result<(), String> {
        let mut transform = None;
        let mut effect = None;
        menu(ui, tr!(image), |ui| {
            ui.set_min_width(172.);
            for (icon, panel) in [
                (Icon::Pan, Panel::Resize),
                (Icon::Crop, Panel::Crop),
                (Icon::Rows, Panel::Crop),
                (Icon::Columns, Panel::Crop),
                (Icon::Select, Panel::Effects),
            ] {
                let text = match panel {
                    Panel::Resize => tr!(editor_resize_dialog),
                    Panel::Effects => tr!(editor_effects_dialog),
                    _ => tool_name(icon),
                };
                if ui.button(text).clicked() {
                    self.still_select(icon, panel);
                    ui.close();
                }
            }
            ui.separator();
            let blocked = self.canvas.has_draft();
            for (rotation, label) in [
                (90, tr!(editor_rotate_clockwise)),
                (180, tr!(editor_rotate_half_turn)),
                (270, tr!(editor_rotate_counterclockwise)),
                (0, tr!(flip_horizontal)),
                (-1, tr!(flip_vertical)),
            ] {
                if ui
                    .add_enabled(!blocked, Button::new(label))
                    .on_disabled_hover_text(tr!(editor_merge_or_clear_markup))
                    .clicked()
                {
                    transform = Some(TransformOptions {
                        rotation: rotation.max(0) as u16,
                        flip_horizontal: rotation == 0,
                        flip_vertical: rotation == -1,
                        ..Default::default()
                    });
                    ui.close();
                }
            }
            ui.separator();
            for (kind, label) in [
                (PixelEffectKind::Grayscale, tr!(grayscale)),
                (PixelEffectKind::Invert, tr!(invert)),
            ] {
                if ui
                    .add_enabled(!blocked, Button::new(label))
                    .on_disabled_hover_text(tr!(editor_merge_or_clear_markup))
                    .clicked()
                {
                    effect = Some(kind);
                    ui.close();
                }
            }
        });
        if let Some(transform) = transform {
            self.transformed(&transform)?;
        } else if let Some(kind) = effect {
            self.still_effect(kind)?;
        }
        Ok(())
    }

    fn still_effect(&mut self, kind: PixelEffectKind) -> Result<(), String> {
        self.doc
            .apply_effects(
                &[0],
                &[PixelEffect {
                    kind,
                    amount: 1.,
                    ..Default::default()
                }],
            )
            .map_err(super::message)?;
        self.canvas.clear_history();
        Ok(())
    }

    pub(super) fn transform_buttons(&mut self, ui: &mut Ui) -> Result<(), String> {
        ui.horizontal(|ui| -> Result<(), String> {
            ui.spacing_mut().item_spacing.x = 3.;
            ui.spacing_mut().interact_size = vec2(28., 28.);
            for (icon, label) in [
                (Icon::Rotate, tr!(editor_rotate_clockwise)),
                (Icon::FlipX, tr!(flip_horizontal)),
                (Icon::FlipY, tr!(flip_vertical)),
            ] {
                if flat_button(ui, icon, false, label).clicked() {
                    self.transformed(&TransformOptions {
                        rotation: if icon == Icon::Rotate { 90 } else { 0 },
                        flip_horizontal: icon == Icon::FlipX,
                        flip_vertical: icon == Icon::FlipY,
                        ..Default::default()
                    })?;
                }
            }
            for (kind, label, inverted) in [
                (PixelEffectKind::Grayscale, tr!(grayscale), false),
                (PixelEffectKind::Invert, tr!(invert), true),
            ] {
                let response = ui.add(
                    Button::new("")
                        .frame_when_inactive(false)
                        .min_size(vec2(28., 28.)),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
                });
                let center = response.rect.center();
                let ink = ui.style().interact(&response).fg_stroke.color;
                ui.painter().circle_stroke(center, 7., (1.3, ink));
                let half = ui.painter().with_clip_rect(Rect::from_min_max(
                    center - vec2(if inverted { 0. } else { 7. }, 7.),
                    center + vec2(if inverted { 7. } else { 0. }, 7.),
                ));
                half.circle_filled(center, 7., ink);
                if inverted {
                    ui.painter().circle_filled(center - vec2(3.5, 0.), 1.6, ink);
                    ui.painter().circle_filled(
                        center + vec2(3.5, 0.),
                        1.6,
                        ui.visuals().panel_fill,
                    );
                }
                if response.on_hover_text(label).clicked() {
                    self.still_effect(kind)?;
                }
            }
            Ok(())
        })
        .inner
    }

    fn start_recognition(&mut self, mode: Scan) {
        self.still_select(Icon::Select, Panel::Recognition);
        self.recognition.requested = Some(mode);
    }

    fn tools_menu(&mut self, ui: &mut Ui, paste_layer: &mut bool) -> Result<(), String> {
        let mut insert = false;
        let mut merge = false;
        menu(ui, tr!(tools), |ui| {
            ui.set_min_width(218.);
            for (mode, label, key) in [
                (Scan::Text, tr!(recognize_text), ""),
                (Scan::Copy, tr!(recognize_and_copy_text), "Shift+C"),
                (Scan::Codes, tr!(recognize_barcode), ""),
                (Scan::Table, tr!(recognize_table), "Shift+Q"),
                (Scan::Formula, tr!(recognize_formula), "Shift+F"),
                (Scan::Translate, tr!(translate), "Ctrl+Q"),
            ] {
                if ui.add(Button::new(label).shortcut_text(key)).clicked() {
                    self.start_recognition(mode);
                    ui.close();
                }
            }
            ui.separator();
            if ui.button(tr!(insert_image_layer)).clicked() {
                insert = true;
                ui.close();
            }
            if ui
                .add(Button::new(tr!(editor_paste_layer)).shortcut_text("Ctrl+Shift+V"))
                .clicked()
            {
                *paste_layer = true;
                ui.close();
            }
            ui.separator();
            if ui
                .add_enabled(self.canvas.has_draft(), Button::new(tr!(merge_markup)))
                .clicked()
            {
                merge = true;
                ui.close();
            }
            if ui
                .add_enabled(
                    self.canvas.has_draft(),
                    Button::new(tr!(clear_markup)).shortcut_text("Ctrl+Shift+Z"),
                )
                .clicked()
            {
                self.canvas.clear_markup();
                ui.close();
            }
        });
        if insert {
            self.add_image()?;
        } else if merge {
            self.canvas.apply(&mut self.doc, 0, &[0])?;
        }
        Ok(())
    }

    fn still_select(&mut self, tool: Icon, panel: Panel) {
        let selected = self.canvas.selection;
        self.canvas.select_tool(tool);
        self.canvas.selection = match tool {
            Icon::Pan | Icon::Select | Icon::Crop => selected,
            _ => None,
        };
        if tool == Icon::Text {
            self.canvas.active = None;
        }
        self.panel = panel;
        if matches!(
            panel,
            Panel::Effects | Panel::Recognition | Panel::Resize | Panel::Export
        ) || matches!(tool, Icon::Text | Icon::Image)
        {
            self.sidebar = true;
        } else if panel != Panel::Crop {
            self.sidebar = self
                .canvas
                .still
                .inspector_override
                .unwrap_or(self.canvas.still.wide.unwrap_or_default());
        }
    }

    fn pick_tool(&mut self, tool: Icon) {
        let panel = match tool {
            Icon::Rows | Icon::Columns | Icon::Crop => Panel::Crop,
            Icon::Select => Panel::Effects,
            Icon::Text | Icon::Image | Icon::Pan => Panel::Layer,
            _ => Panel::Draw,
        };
        self.still_select(tool, panel);
    }

    fn still_keys(&mut self, ui: &Ui) {
        if !ui.is_enabled()
            || ui.ctx().egui_wants_keyboard_input()
            || egui::Popup::is_any_open(ui.ctx())
        {
            return;
        }
        if hotkey(ui, Key::B, true) {
            self.toggle_inspector();
        }
        for (mode, key, ctrl) in [
            (Scan::Copy, Key::C, false),
            (Scan::Table, Key::Q, false),
            (Scan::Formula, Key::F, false),
            (Scan::Translate, Key::Q, true),
        ] {
            if shortcut(ui, key, ctrl, !ctrl) {
                self.start_recognition(mode);
                break;
            }
        }
        if hotkey(ui, Key::Delete, false) || hotkey(ui, Key::Backspace, false) {
            self.canvas.delete_layer();
        }
        if self.has_active_object() && !self.canvas.editing_gesture() {
            if hotkey(ui, Key::D, true) {
                self.duplicate_layer();
            }
            if let Some(delta) = selection::arrow_step(ui) {
                if let Some(index) = self.canvas.active {
                    self.canvas.remember_layers();
                    self.canvas.layers[index].origin += delta;
                } else {
                    self.canvas.nudge_ink(delta);
                }
            }
        }
        if hotkey(ui, Key::Space, false) {
            self.canvas.toggle_drawing();
            self.pick_tool(self.canvas.tool);
        }
        for (key, tool, _) in HOTKEYS {
            if shortcut(ui, key, false, true) {
                self.pick_tool(tool);
                break;
            }
        }
        // Consume zoom chords before egui applies them to the entire application.
        let zoom = |key| ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, key));
        if zoom(Key::Num0) {
            self.canvas.fit();
        } else if hotkey(ui, Key::Num1, true) {
            self.canvas.set_zoom(1.);
        } else if zoom(Key::Plus) || zoom(Key::Equals) {
            self.canvas.set_zoom(self.canvas.zoom * 1.25);
        } else if zoom(Key::Minus) {
            self.canvas.set_zoom(self.canvas.zoom / 1.25);
        } else if hotkey(ui, Key::A, true) {
            if !matches!(self.canvas.tool, Icon::Select | Icon::Crop) {
                self.pick_tool(Icon::Select);
            }
            let g = self.doc.geometry;
            self.canvas.selection = Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(g.width as f32, g.height as f32),
            ));
        }
    }

    fn has_active_object(&self) -> bool {
        self.canvas.active.is_some() || self.canvas.still.ink.is_some()
    }

    fn duplicate_layer(&mut self) {
        let Some(index) = self.canvas.active else {
            self.canvas.duplicate_ink();
            return;
        };
        self.canvas.remember_layers();
        let mut layer = self.canvas.layers[index].clone();
        let g = self.doc.geometry;
        layer.origin += vec2(10., 10.).min(
            (vec2(g.width as f32, g.height as f32) - layer.rect().max.to_vec2())
                .max(egui::Vec2::ZERO),
        );
        self.canvas.layers.insert(index + 1, layer);
        self.canvas.pick_layer(index + 1);
    }

    fn tools_rail(&mut self, ui: &mut Ui, rail: Rect) {
        const SHAPES: &[Icon] = &[Icon::Rectangle, Icon::Ellipse, Icon::Line];
        const BRUSHES: &[Icon] = &[Icon::Brush, Icon::Highlight];
        const MASKS: &[Icon] = &[Icon::Mosaic, Icon::Blur];
        let tool = self.canvas.tool;
        let state = &mut self.canvas.still;
        for (icons, active) in [
            (SHAPES, &mut state.shape),
            (BRUSHES, &mut state.brush),
            (MASKS, &mut state.mask),
        ] {
            if let Some(index) = icons.iter().position(|&icon| icon == tool) {
                *active = index;
            }
        }
        let tools = [
            (Icon::Pan, &[][..]),
            (Icon::Crop, &[]),
            (Icon::Rows, &[]),
            (Icon::Columns, &[]),
            (SHAPES[state.shape], SHAPES),
            (BRUSHES[state.brush], BRUSHES),
            (Icon::Arrow, &[]),
            (Icon::Text, &[]),
            (MASKS[state.mask], MASKS),
            (Icon::Eraser, &[]),
            (Icon::Select, &[]),
            (Icon::Image, &[]),
        ];
        let mut column = ui.new_child(
            UiBuilder::new()
                .max_rect(rail)
                .layout(Layout::top_down(Align::Center)),
        );
        column.set_clip_rect(rail.intersect(ui.clip_rect()));
        column.spacing_mut().button_padding = vec2(2., 2.);
        column.spacing_mut().item_spacing = vec2(0., 2.);
        column.spacing_mut().interact_size = vec2(28., 28.);
        column.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        egui::ScrollArea::vertical()
            .id_salt("image-tools")
            .animated(false)
            .auto_shrink([false, false])
            .show(&mut column, |ui| {
                ui.add_space(6.);
                for (index, (icon, alternatives)) in tools.into_iter().enumerate() {
                    if matches!(index, 4 | 10) {
                        ui.add(egui::Separator::default().spacing(10.).shrink(7.));
                    }
                    ui.allocate_ui_with_layout(
                        vec2(46., 28.),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            let name = tool_name(icon);
                            let key = HOTKEYS.iter().find(|(_, tool, _)| *tool == icon);
                            let label = key.map_or_else(
                                || name.to_owned(),
                                |(_, _, key)| format!("{name}  {key}"),
                            );
                            let selected = tool == icon;
                            let button = flat_button(ui, icon, selected, &label);
                            if button.clicked() {
                                if selected && is_strip(icon) {
                                    self.cancel_strip();
                                } else {
                                    self.pick_tool(icon);
                                }
                            }
                            if alternatives.is_empty() {
                                return;
                            }
                            let (rect, response) =
                                ui.allocate_exact_size(vec2(18., 28.), egui::Sense::click());
                            if response.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    3.,
                                    ui.visuals().widgets.hovered.weak_bg_fill,
                                );
                            }
                            let center = rect.center();
                            ui.painter().line(
                                vec![
                                    center + vec2(-4., -2.),
                                    center + vec2(0., 2.),
                                    center + vec2(4., -2.),
                                ],
                                (1.2, ui.visuals().weak_text_color()),
                            );
                            let response = response.on_hover_text(tr!(tools));
                            egui::Popup::menu(&response).show(|ui| {
                                for &alternative in alternatives {
                                    if alternative
                                        .show(ui, tool_name(alternative), tool == alternative, true)
                                        .clicked()
                                    {
                                        self.pick_tool(alternative);
                                        ui.close();
                                    }
                                }
                            });
                        },
                    );
                }
                ui.add_space(6.);
            });
    }

    fn options(&mut self, ui: &mut Ui) -> Result<(), String> {
        let tool = self.canvas.tool;
        ui.spacing_mut().slider_width = (ui.available_width() - 550.).clamp(60., 108.);
        ui.strong(self.still_tool_name());
        ui.separator();
        match tool {
            Icon::Pan => {
                ui.weak(tr!(editor_toggle_pan_hint));
            }
            Icon::Select => {
                if Icon::Effects.button(ui, tr!(effects)) {
                    self.still_select(Icon::Select, Panel::Effects);
                }
                if Icon::Crop
                    .show(ui, tr!(crop), false, self.canvas.selection.is_some())
                    .clicked()
                {
                    self.pick_tool(Icon::Crop);
                }
                if ui
                    .add_enabled(
                        self.canvas.selection.is_some(),
                        Button::new(tr!(clear_selection)),
                    )
                    .clicked()
                {
                    self.canvas.clear_selection();
                }
            }
            Icon::Crop | Icon::Rows | Icon::Columns => {
                if let Some(region) = self.canvas.selection {
                    ui.weak(format!(
                        "{} × {} px",
                        region.width() as u32,
                        region.height() as u32
                    ));
                } else {
                    ui.weak(tr!(editor_drag_selection_hint));
                }
                ui.separator();
                let enabled = self.canvas.selection.is_some();
                if ui
                    .add_enabled(enabled && !self.canvas.has_draft(), Button::new(tr!(apply)))
                    .on_hover_text("Enter")
                    .on_disabled_hover_text(if self.canvas.has_draft() {
                        tr!(editor_merge_or_clear_markup)
                    } else {
                        tr!(editor_drag_selection_hint)
                    })
                    .clicked()
                {
                    self.apply_crop()?;
                    self.cancel_strip();
                }
                if ui.button(tr!(cancel)).on_hover_text("Esc").clicked() {
                    self.cancel_strip();
                }
            }
            Icon::Image if self.canvas.still.ink.is_some() => {
                let index = self.canvas.still.ink.unwrap();
                self.canvas.ink_options(ui, index);
                if self.sidebar {
                    if flat_button(
                        ui,
                        Icon::Duplicate,
                        false,
                        tr!(editor_duplicate_object_shortcut),
                    )
                    .clicked()
                    {
                        self.duplicate_layer();
                    }
                    if flat_button(ui, Icon::Delete, false, tr!(delete_object_delete)).clicked() {
                        self.canvas.delete_layer();
                    }
                }
            }
            Icon::Image | Icon::Text => {
                if Icon::Image.button(ui, tr!(insert_image)) {
                    self.add_image()?;
                }
                if Icon::Text.button(ui, tr!(add_text)) {
                    self.pick_tool(Icon::Text);
                }
                if Icon::Duplicate
                    .show(ui, "", false, self.has_active_object())
                    .on_hover_text(tr!(editor_duplicate_layer_shortcut))
                    .clicked()
                {
                    self.duplicate_layer();
                }
                if Icon::Delete
                    .show(ui, "", false, self.has_active_object())
                    .on_hover_text(tr!(delete_layer_delete))
                    .clicked()
                {
                    self.canvas.delete_layer();
                }
            }
            Icon::Mosaic | Icon::Blur => {
                ui.label(if tool == Icon::Blur {
                    tr!(radius)
                } else {
                    tr!(block_size)
                });
                ui.add(Slider::new(&mut self.canvas.block, 1..=100).suffix(" px"));
            }
            _ => {
                if tool != Icon::Eraser {
                    ui.color_edit_button_srgba_unmultiplied(&mut self.canvas.color);
                    if ui.available_width() >= 480. {
                        Self::swatches(ui, &mut self.canvas.color);
                    }
                    ui.separator();
                }
                ui.label(tr!(width));
                let min = if tool == Icon::Highlight { 12. } else { 1. };
                let mut width = self.canvas.width.max(min);
                if ui
                    .add(
                        Slider::new(&mut width, min..=96.)
                            .suffix(" px")
                            .max_decimals(1),
                    )
                    .changed()
                {
                    self.canvas.width = width;
                }
            }
        }
        if self.canvas.has_draft() && !self.sidebar && ui.available_width() >= 158. {
            ui.with_layout(
                Layout::right_to_left(Align::Center),
                |ui| -> Result<(), String> {
                    if ui.button(tr!(merge_markup)).clicked() {
                        self.canvas.apply(&mut self.doc, 0, &[0])?;
                    }
                    if Icon::Delete
                        .show(ui, "", false, true)
                        .on_hover_text(tr!(editor_clear_markup_shortcut))
                        .clicked()
                    {
                        self.canvas.clear_markup();
                    }
                    Ok(())
                },
            )
            .inner?;
        }
        Ok(())
    }

    pub(super) fn swatches(ui: &mut Ui, value: &mut [u8; 4]) {
        for rgb in [
            [255, 255, 255],
            [0, 0, 0],
            [220, 20, 60],
            [255, 140, 0],
            [255, 215, 0],
            [60, 179, 113],
            [30, 144, 255],
            [147, 112, 219],
        ] {
            let [r, g, b] = rgb;
            let color = Color32::from_rgb(r, g, b);
            let (rect, hit) = ui.allocate_exact_size(vec2(19., 24.), egui::Sense::click());
            if hit.clicked() {
                value[..3].copy_from_slice(&rgb);
            }
            let active = value[..3] == rgb;
            let outline = if active || hit.hovered() {
                ui.visuals().hyperlink_color
            } else {
                ui.visuals().widgets.noninteractive.bg_stroke.color
            };
            let chip = Rect::from_center_size(rect.center(), vec2(17., 17.));
            ui.painter().rect_filled(chip, 3., color);
            ui.painter().rect_stroke(
                if active { chip.expand(2.) } else { chip },
                3.,
                (if active { 1.5 } else { 1. }, outline),
                StrokeKind::Inside,
            );
            hit.on_hover_text(format!("#{r:02X}{g:02X}{b:02X}"));
        }
    }

    fn still_status(
        &mut self,
        ui: &mut Ui,
        footer: Rect,
        modified: bool,
        status: &mut String,
        output: &mut super::Output,
    ) {
        let mut zoom_area = footer;
        zoom_area.min.x = footer.right() - 207.;
        let mut zoom = row(ui, zoom_area);
        self.zoom(&mut zoom);
        let mut info = row(
            ui,
            Rect::from_min_max(footer.min, zoom_area.left_bottom() - vec2(4., 0.)),
        );
        let g = self.doc.geometry;
        info.label(format!("{} × {} px", g.width, g.height));
        if output.busy() {
            info.separator();
            info.spinner();
            info.label(tr!(editor_export_in_progress));
            if info.button(tr!(cancel)).clicked() {
                output.cancel();
                *status = tr!(editor_export_canceled).into();
            }
            return;
        }
        let message = status.as_str();
        if let Some(r) = self.canvas.selection {
            info.separator();
            info.label(format!("{} × {}", r.width() as u32, r.height() as u32))
                .on_hover_text(format!("X {}  Y {}", r.left() as u32, r.top() as u32));
        } else if let Some(pos) = self.canvas.still.cursor {
            info.separator();
            info.weak(format!("X {}  Y {}", pos.x as u32, pos.y as u32));
        }
        info.separator();
        let file = self
            .path
            .as_ref()
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str())
            .unwrap_or(tr!(untitled));
        let text = if message.is_empty() { file } else { message };
        let title = if modified {
            format!("• {text}")
        } else {
            text.to_owned()
        };
        let hint = info.add(Label::new(title).truncate());
        if !message.is_empty() {
            hint.on_hover_text(message);
        } else if let Some(path) = &self.path {
            hint.on_hover_text(path.display().to_string());
        }
    }
}
