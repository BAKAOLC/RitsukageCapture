use super::{animation, format_name, hdr_animation, number_input, CaptureApp, Tool, ANIMATIONS};
use crate::actions::{self, Kind};
use egui::{
    vec2, Align, Align2, Button, Color32, ColorImage, ComboBox, FontId, Image, Label, Layout,
    Popup, Rect, RichText, Sense, TextureOptions, Ui, UiBuilder,
};
use ritsukage_desktop::Target;
use ritsukage_settings_core::network::NetworkSettings;
use std::path::{Path, PathBuf};

mod presets;
pub(super) use presets::PresetManager;

const ORIGINAL_BACKGROUND: &[u8] = include_bytes!("../../../../assets/Background.png");
const CHEVRON: Color32 = Color32::from_rgb(125, 129, 136);
const DISABLED_FILL: Color32 = Color32::from_gray(245);

fn quick_dropdown(id: &'static str) -> ComboBox<'static> {
    ComboBox::from_id_salt(id).icon(|ui, rect, _, _| {
        crate::preferences::chevron(ui, rect, false, 10., CHEVRON);
    })
}

fn quick_button(ui: &mut Ui, label: &str, width: f32, enabled: bool) -> egui::Response {
    ui.scope(|ui| {
        let mut button = Button::new(label).truncate();
        if !enabled {
            ui.visuals_mut().disabled_alpha = 1.;
            ui.visuals_mut().override_text_color =
                Some(Color32::from_rgba_unmultiplied(28, 31, 35, 158));
            ui.disable();
            button = button.fill(DISABLED_FILL);
        }
        ui.add_sized([width, 35.], button)
    })
    .inner
}

// The original main window uses its own light palette over the artwork,
// independent of the workspace theme. Do not change other viewports.
fn original_palette(ui: &mut Ui) {
    let ink = Color32::from_rgb(48, 54, 64);
    let outline = egui::Stroke::new(1., Color32::from_rgba_unmultiplied(28, 31, 35, 20));
    let mut palette = egui::Visuals::light();
    palette.window_fill = Color32::WHITE;
    palette.panel_fill = Color32::WHITE;
    palette.hyperlink_color = super::ACCENT;
    palette.widgets.noninteractive.fg_stroke.color = ink;
    for (widget, fill) in [
        (&mut palette.widgets.inactive, Color32::WHITE),
        (
            &mut palette.widgets.hovered,
            Color32::from_rgb(238, 243, 248),
        ),
        (
            &mut palette.widgets.active,
            Color32::from_rgb(223, 232, 241),
        ),
        (&mut palette.widgets.open, Color32::WHITE),
    ] {
        widget.fg_stroke.color = ink;
        widget.bg_stroke = outline;
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.corner_radius = 4.into();
        widget.expansion = 0.;
    }
    *ui.visuals_mut() = palette;
}

#[derive(Default)]
pub(super) struct OutputSelection {
    files: Vec<PathBuf>,
    script_active: bool,
    new_script: bool,
    latest: Option<PathBuf>,
    choice: Option<PathBuf>,
    inspected: Option<PathBuf>,
    bytes: Option<u64>,
    dimensions: Option<(u32, u32)>,
}

impl OutputSelection {
    fn current(&self) -> Option<&PathBuf> {
        self.choice.as_ref().or(self.files.first())
    }
}

fn animation_output(path: &Path) -> bool {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("webp"))
    {
        crate::is_animated_webp(path)
    } else {
        animation(path)
    }
}

impl super::Recorder {
    pub(crate) fn has_remote_background(&self) -> bool {
        self.custom_background
            .as_deref()
            .is_some_and(remote_background)
    }

    pub(crate) fn remote_background_button(&mut self, ui: &mut Ui, network: &NetworkSettings) {
        let Some(path) = self
            .custom_background
            .as_deref()
            .filter(|path| remote_background(path))
        else {
            return;
        };
        if ui
            .add_enabled(self.loading.is_none(), Button::new(tr!(load)))
            .on_hover_text(path.display().to_string())
            .clicked()
        {
            self.show_background = true;
            self.loading = Some(load_background(
                ui.ctx().clone(),
                path.to_owned(),
                Some(network.clone()),
            ));
        }
    }

    pub(crate) fn collect_script_outputs(&mut self, running: bool, files: &[PathBuf]) {
        let state = &mut self.output_selection;
        if !state.script_active && (running || !files.is_empty()) {
            state.new_script = true;
        }
        state.script_active = running;
        for path in files
            .iter()
            .filter(|p| animation_output(p) || hdr_animation(p))
        {
            if state.new_script {
                state.files.clear();
                state.choice = None;
                state.inspected = None;
                self.preview = Default::default();
                state.new_script = false;
            }
            if !state.files.contains(path) {
                state.files.push(path.clone());
            }
        }
    }
}

impl CaptureApp {
    fn quick_hint(&self, ui: &mut Ui, kind: Kind, description: &str) {
        ui.label(description);
        if self.settings.shortcuts_disabled {
            return;
        }
        if let Some(gesture) = self
            .settings
            .global_actions
            .iter()
            .filter(|item| {
                actions::enabled(item, "Enabled") && actions::saved_kind(item) == Some(kind)
            })
            .map(|item| actions::text(item, "Shortcut").trim())
            .find(|shortcut| !shortcut.is_empty())
        {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(5, 2))
                .corner_radius(3.)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .show(ui, |ui| ui.label(gesture));
        }
    }

    // The preview picker is scoped to the last recording's output group.
    fn sync_quick_outputs(&mut self) {
        let recorded = self.recorder.stats.is_some()
            && self.recorder.capture_path.as_ref() == self.last_output.as_ref();
        let state = &mut self.recorder.output_selection;
        if state.latest != self.last_output {
            state.latest.clone_from(&self.last_output);
            if let Some(path) = self.last_output.as_ref().filter(|path| {
                !state.files.contains(path)
                    && (animation_output(path) || recorded && hdr_animation(path))
            }) {
                state.files.clear();
                state.files.push(path.clone());
                if let Some(companion) = self.last_companion.as_ref().filter(|p| hdr_animation(p)) {
                    state.files.push(companion.clone());
                }
                state.choice = None;
            } else if self.last_output.is_none() {
                state.files.clear();
                state.choice = None;
            }
        }
    }

    pub(crate) fn selected_animation(&mut self) -> Option<&Path> {
        self.sync_quick_outputs();
        self.recorder
            .output_selection
            .current()
            .map(PathBuf::as_path)
    }

    pub(crate) fn selected_output_directory(&mut self) -> Option<&Path> {
        self.sync_quick_outputs();
        let output = &self.recorder.output_selection;
        self.last_output
            .as_ref()
            .filter(|p| !output.files.contains(p))
            .or_else(|| output.current())
            .and_then(|path| path.parent())
            .filter(|dir| *dir != self.settings.output_directory)
    }

    fn quick_output_selector(&mut self, ui: &mut Ui, area: Rect) -> bool {
        self.sync_quick_outputs();
        let state = &mut self.recorder.output_selection;
        if state.files.len() < 2 {
            return false;
        }
        let current = state.current();
        let caption = current.and_then(|path| path.file_name()).map_or_else(
            || tr!(recent_animations).into(),
            |file| file.to_string_lossy(),
        );
        let mut row = ui.new_child(UiBuilder::new().max_rect(area));
        row.spacing_mut().interact_size.y = 24.;
        quick_dropdown("quick-preview-file")
            .width(area.width())
            .truncate()
            .selected_text(caption)
            .show_ui(&mut row, |ui| {
                ui.set_max_width(area.width());
                for path in &state.files {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let selected = state.current() == Some(path);
                    if ui
                        .add(Button::selectable(selected, name).truncate())
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        state.choice = (Some(path) != state.files.first()).then(|| path.clone());
                    }
                }
            })
            .response
            .on_hover_text(tr!(preview_output));
        true
    }

    pub(super) fn quick_recorder(&mut self, ui: &mut Ui) {
        if self.recorder.preset_manager.is_some() {
            self.show_preset_manager(ui.ctx());
            ui.disable();
        }
        let bounds = ui.ctx().content_rect();
        ui.set_clip_rect(bounds);
        original_palette(ui);
        ui.painter().rect_filled(bounds, 0., Color32::WHITE);
        ui.spacing_mut().button_padding = vec2(3.0, 1.0);
        ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
        ui.spacing_mut().interact_size = vec2(0.0, 22.0);
        if self.recorder.show_background {
            self.quick_background(ui, bounds);
        }
        let origin = bounds.min + vec2(10.0, 10.0);
        let cell =
            |x, y, width, height| Rect::from_min_size(origin + vec2(x, y), vec2(width, height));
        let width = bounds.width() - 15.0;
        let mut left = ui.new_child(UiBuilder::new().max_rect(cell(0.0, 0.0, 100.0, 274.0)));
        let ready = self.has_target() && !self.busy();
        let saving = self.recording && self.saving_capture();
        let mut start_requested = false;
        if self.script.is_running() {
            if left
                .add_sized(
                    [100.0, 35.0],
                    Button::new(RichText::new(tr!(stop_preset)).color(Color32::WHITE))
                        .fill(super::RED),
                )
                .clicked()
            {
                self.script.stop();
            }
        } else if self.recording {
            if saving {
                quick_button(&mut left, tr!(recorder_processing), 100., false)
                    .on_disabled_hover_ui(|ui| {
                        self.quick_hint(ui, Kind::ToggleRecording, tr!(recorder_processing))
                    });
            } else {
                if left
                    .add_sized(
                        [100., 35.],
                        Button::new(RichText::new(tr!(stop_recording_short)).color(Color32::WHITE))
                            .fill(Color32::RED),
                    )
                    .on_hover_ui(|ui| {
                        self.quick_hint(ui, Kind::ToggleRecording, tr!(stop_recording_and_save))
                    })
                    .clicked()
                {
                    self.stop_recording();
                }
            }
        } else if quick_button(&mut left, tr!(record), 100., ready)
            .on_hover_ui(|ui| self.quick_hint(ui, Kind::ToggleRecording, tr!(record)))
            .on_disabled_hover_ui(|ui| {
                self.quick_hint(
                    ui,
                    Kind::ToggleRecording,
                    if self.has_target() {
                        tr!(recorder_processing)
                    } else {
                        tr!(select_a_recording_area)
                    },
                )
            })
            .clicked()
        {
            start_requested = true;
        }
        let region = self.recorder.sources.label(self.target, false);
        let region_description = if self.has_target() && !ritsukage_desktop::portal_session() {
            tr!(recorder_region_pixels, region)
        } else {
            region.clone()
        };
        left.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let label = if !self.has_target() {
                tr!(select_area)
            } else if self.target.window.is_some() || self.target.control.is_some() {
                tr!(record_window)
            } else {
                tr!(screen_area)
            };
            let select = quick_button(ui, label, 80., !self.busy())
                .on_hover_ui(|ui| self.quick_hint(ui, Kind::SelectRegion, &region_description));
            if select.clicked() {
                self.select_recorder_source(false, self.prefers_window_selection());
            }
            select.context_menu(|ui| self.quick_source_choices(ui));
            let menu_label = tr!(recorder_source_and_presets);
            let menu = ui
                .add_sized([20.0, 35.0], Button::new(""))
                .on_hover_text(menu_label);
            menu.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, menu.enabled(), menu_label)
            });
            crate::preferences::chevron(ui, menu.rect, false, 10., CHEVRON);
            Popup::menu(&menu).show(|ui| self.quick_source_choices(ui));
            if !self.busy() {
                self.source_menu(&menu, false);
            }
        });
        let presets = left.add_sized([60.0, 35.0], Button::new(tr!(presets)));
        let toggle = presets.clicked() || presets.secondary_clicked();
        if toggle && !Popup::is_id_open(ui.ctx(), Popup::default_response_id(&presets)) {
            self.recorder.presets = presets::read_files(&self.settings.preset_files);
        }
        Popup::menu(&presets)
            .open_memory(toggle.then_some(egui::SetOpenCommand::Toggle))
            .width(216.0)
            .show(|ui| {
                egui::ScrollArea::vertical()
                    .max_height(228.0)
                    .show(ui, |ui| self.preset_menu(ui))
            });
        if self.busy() && !saving {
            left.disable();
        }
        left.add_space(3.0);
        for (caption, value, hint) in [
            (
                tr!(scale_divisor),
                &mut self.recorder.quick_divisor,
                tr!(recorder_downscale_hint),
            ),
            (
                tr!(frame_rate),
                &mut self.settings.recording.fps,
                tr!(frames_captured_per_second),
            ),
        ] {
            left.label(caption);
            left.scope(|ui| number_input(ui, value, vec2(50., 22.)))
                .response
                .on_hover_text(hint);
        }
        left.label(tr!(output_format_short));
        left.spacing_mut().interact_size.y = 24.;
        let hdr = self.settings.capture.color_mode == 1;
        if hdr && left.is_enabled() {
            left.disable();
        }
        if !left.is_enabled() {
            left.visuals_mut().widgets.inactive.weak_bg_fill = DISABLED_FILL;
        }
        quick_dropdown("quick-format")
            .width(80.0)
            .selected_text(if hdr {
                "APNG"
            } else {
                format_name(&self.quick_format)
            })
            .show_ui(&mut left, |ui| {
                for (key, name) in ANIMATIONS {
                    ui.selectable_value(&mut self.quick_format, key.to_owned(), name);
                }
            })
            .response
            .on_disabled_hover_text(if hdr {
                tr!(recorder_hdr_animation_format)
            } else {
                tr!(recording_in_progress)
            });
        if start_requested {
            self.begin_capture(false);
        }
        let selector_area = Rect::from_min_size(
            egui::pos2(bounds.left() + 5., left.min_rect().bottom() + 5.),
            vec2(bounds.width() - 10., 24.),
        );
        let selector = !self.recording && self.quick_output_selector(ui, selector_area);
        self.refresh_preview_details();
        self.quick_stats(ui, cell(110.0, 0.0, width - 110.0, 75.0));
        let cancel = cell(width - 90., 80., 90., 28.);
        if saving {
            let mut actions = ui.new_child(UiBuilder::new().max_rect(cancel));
            if actions
                .add_enabled(
                    !self.cancelled,
                    Button::new(tr!(cancel_processing)).min_size(vec2(90., 28.)),
                )
                .on_hover_text(tr!(recorder_discard_output_hint))
                .clicked()
            {
                self.cancel_recording();
            }
        } else if self.script.is_running() {
            if ui.place(cancel, Button::new(tr!(cancel_preset))).clicked() {
                self.script.cancel();
            }
        }
        let mut status = egui::text::LayoutJob::simple(
            self.output_message.clone(),
            FontId::proportional(11.),
            ui.visuals().text_color(),
            bounds.width() - 10.,
        );
        status.wrap.max_rows = 3;
        status.wrap.break_anywhere = true;
        let status = ui.painter().layout_job(status);
        let status_height = status.size().y.clamp(14., 48.);
        let bottom = bounds.bottom() - 5. - status_height - 19.;
        let preview = Rect::from_min_max(
            egui::pos2(
                bounds.right() - 185.0,
                (bottom - 130.0).max(if selector {
                    selector_area.bottom() + 5.
                } else {
                    selector_area.top()
                }),
            ),
            egui::pos2(bounds.right() - 5.0, bottom),
        );
        if !self.recording && preview.is_positive() {
            self.quick_preview(ui, preview);
        }
        let footer = Rect::from_min_max(
            egui::pos2(bounds.left() + 5., bottom),
            bounds.max - vec2(5., 5.),
        );
        let region_area = Rect::from_min_size(footer.left_top(), vec2(footer.width(), 19.));
        let mut line = ui.new_child(
            UiBuilder::new()
                .max_rect(region_area)
                .layout(Layout::left_to_right(Align::Center)),
        );
        line.spacing_mut().interact_size.y = 14.;
        line.add(Label::new(RichText::new(&region).size(11.0)).truncate())
            .on_hover_text(&region_description);
        let status_area = Rect::from_min_size(
            region_area.left_bottom(),
            vec2(footer.width(), status_height),
        );
        ui.painter().with_clip_rect(status_area).galley(
            status_area.min,
            status,
            ui.visuals().text_color(),
        );
        ui.interact(
            status_area,
            ui.make_persistent_id("quick-status"),
            Sense::hover(),
        )
        .on_hover_ui(|ui| {
            let mut streams = self.tasks.streams();
            self.script.append_streams(&mut streams);
            if streams.is_empty() {
                ui.label(&self.output_message);
            }
            for stream in &streams {
                let state = match stream["State"].as_str() {
                    Some("recording") => tr!(recording_in_progress),
                    Some("paused") => tr!(paused),
                    Some("encoding" | "processing") => tr!(encoding),
                    Some("complete") => tr!(recording_finished),
                    Some("cancelled") => tr!(cancelled),
                    _ => tr!(recording_failed),
                };
                let name = stream["Name"].as_str().unwrap_or_default();
                ui.label(format!(
                    "{name} · {state} · {} / {}",
                    stream["Encoded"], stream["Captured"]
                ));
                if let Some(error) = stream["Error"].as_str() {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            }
        });
    }

    fn quick_source_choices(&mut self, ui: &mut Ui) {
        if self.busy() {
            ui.disable();
        }
        ui.spacing_mut().interact_size.y = 26.;
        for (window, label) in [
            (false, tr!(select_screen_region)),
            (true, tr!(select_window_content)),
        ] {
            let active = self.has_target() && self.prefers_window_selection() == window;
            if ui.radio(active, label).clicked() {
                ui.close();
                self.select_recorder_source(false, window);
            }
        }
    }

    pub(crate) fn quick_options(&mut self, ui: &mut Ui) {
        ui.set_width(270.);
        ui.checkbox(
            &mut self.settings.recording.include_cursor,
            tr!(show_cursor),
        );
        self.background_options(ui);
        ui.separator();
        if self.quick_format == "apng" || self.settings.capture.color_mode == 1 {
            ui.label(tr!(lossless_quality));
        } else {
            Self::quality_row(ui, &mut self.recorder.quality, true);
        }
        self.timer_options(ui);
        self.input_options(ui);
        ui.separator();
        if ui
            .button(tr!(recorder_choose_output_folder))
            .on_hover_text(self.settings.output_directory.display().to_string())
            .clicked()
        {
            self.choose_directory();
        }
    }

    fn background_options(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.recorder.show_background, tr!(show_background));
            if ui.button(tr!(recorder_choose)).clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter(
                        tr!(recorder_background_image),
                        &["png", "jpg", "jpeg", "webp", "bmp", "gif"],
                    )
                    .pick_file()
                {
                    self.recorder.show_background = true;
                    self.recorder.custom_background = Some(path);
                    self.recorder.background = None;
                    self.recorder.loading = None;
                }
            }
            if self.recorder.custom_background.is_some() && ui.button(tr!(reset_options)).clicked()
            {
                self.recorder.custom_background = None;
                self.recorder.background = None;
                self.recorder.loading = None;
            }
        });
        self.recorder
            .remote_background_button(ui, &self.settings.network);
    }

    fn quick_background(&mut self, ui: &Ui, bounds: Rect) {
        if self.recorder.background.is_none()
            && self.recorder.loading.is_none()
            && !self.recorder.has_remote_background()
        {
            if let Some(path) = &self.recorder.custom_background {
                self.recorder.loading = Some(load_background(ui.ctx().clone(), path.clone(), None));
            }
        }
        if let Some(rx) = &self.recorder.loading {
            match rx.try_recv() {
                Ok(result) => {
                    match result {
                        Ok(image) => {
                            self.recorder.background = Some(ui.ctx().load_texture(
                                "custom-background",
                                image,
                                TextureOptions::LINEAR,
                            ));
                        }
                        Err(e) => {
                            self.output_message = tr!(recorder_background_load_failed, e);
                        }
                    }
                    self.recorder.loading = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.recorder.loading = None,
            }
        }
        if self.recorder.background.is_none() {
            if let Ok(image) =
                image::load_from_memory_with_format(ORIGINAL_BACKGROUND, image::ImageFormat::Png)
            {
                let image = image.into_rgba8();
                let size = [image.width() as usize, image.height() as usize];
                self.recorder.background = Some(ui.ctx().load_texture(
                    "quick-background",
                    ColorImage::from_rgba_unmultiplied(size, &image),
                    TextureOptions::LINEAR,
                ));
            }
        }
        if let Some(texture) = &self.recorder.background {
            let size = texture.resolution_vec2();
            let ratio = (bounds.width() / size.x).max(bounds.height() / size.y);
            let area = Rect::from_center_size(bounds.center(), size * ratio);
            Image::new(texture).paint_at(ui, area);
        }
    }

    fn refresh_preview_details(&mut self) {
        let output = &mut self.recorder.output_selection;
        let path = output.choice.as_ref().or(output.files.first());
        if output.inspected.as_ref() != path {
            output.inspected = path.cloned();
            output.bytes = path
                .and_then(|p| p.metadata().ok())
                .map(|metadata| metadata.len());
            output.dimensions = None;
        }
    }

    fn quick_stats(&self, ui: &Ui, rect: Rect) {
        let output = &self.recorder.output_selection;
        let stats = self
            .tasks
            .interactive()
            .map(|job| job.progress())
            .or_else(|| {
                self.recorder
                    .stats
                    .filter(|_| self.recorder.capture_path.as_ref() == output.files.first())
            });
        let progress = stats.map_or_else(
            || "—".to_owned(),
            |stats| format!("{} / {}", stats.frames, stats.captured),
        );
        let fps = stats.map(|stats| match stats.duration_ms {
            0 => 0.,
            ms => stats.captured as f64 * 1000. / ms as f64,
        });
        let rate = fps.map_or_else(|| "—".to_owned(), |value| format!("{value:.1} fps"));
        let bytes = if self.recording {
            stats.map(|r| r.disk_bytes).filter(|&n| n != 0)
        } else {
            output.bytes
        };
        let size = match bytes {
            Some(n) if n >= 1_048_576 => format!("{:.2} MB", n as f64 / 1_048_576.),
            Some(n) => format!("{:.1} KB", n as f64 / 1024.),
            None => "—".to_owned(),
        };
        for (index, (caption, text)) in [
            (tr!(encoding_options), progress),
            (tr!(capture_rate), rate),
            (tr!(file_size), size),
        ]
        .into_iter()
        .enumerate()
        {
            let delta = vec2(0., 8. + index as f32 * 25.);
            let caption_rect = ui.painter().text(
                rect.left_top() + delta,
                Align2::LEFT_CENTER,
                caption,
                FontId::proportional(12.),
                ui.visuals().text_color(),
            );
            let mut font = FontId::proportional(12.);
            let color = match bytes {
                Some(n) if index == 2 && n > 6 * 1_048_576 => {
                    font = emphasis_font(ui, 12.);
                    Color32::from_rgb(139, 0, 0)
                }
                Some(n) if index == 2 && n > 3 * 1_048_576 => Color32::RED,
                _ if index == 2 => Color32::BLACK,
                _ => ui.visuals().text_color(),
            };
            let text_area = Rect::from_min_max(
                caption_rect.right_top() + vec2(4., -2.),
                egui::pos2(rect.right(), caption_rect.bottom() + 2.),
            );
            ui.painter().with_clip_rect(text_area).text(
                rect.right_top() + delta,
                Align2::RIGHT_CENTER,
                &text,
                font,
                color,
            );
            if let Some((stats, fps)) = stats.zip(fps).filter(|_| index == 0) {
                ui.interact(
                    text_area,
                    ui.make_persistent_id("encoding-status"),
                    Sense::hover(),
                )
                .on_hover_ui(|ui| {
                    ui.label(tr!(
                        recorder_encoding_progress,
                        fps,
                        stats.frames,
                        stats.captured,
                        stats.duration_ms as f64 / 1000.
                    ));
                    if stats.missed != 0 {
                        ui.label(tr!(recorder_skipped_frames, stats.missed));
                    }
                });
            }
        }
    }

    fn preset_menu(&mut self, ui: &mut Ui) {
        let busy = self.busy();
        let mut has_entries = false;
        for preset in &self.settings.presets {
            if !ANIMATIONS.iter().any(|(key, _)| *key == preset.format) {
                continue;
            }
            has_entries = true;
            if ui
                .add_enabled(!busy, Button::new(&preset.name).truncate())
                .on_hover_text(format!(
                    "{} × {} · {} fps · {}",
                    preset.width,
                    preset.height,
                    preset.fps,
                    format_name(&preset.format)
                ))
                .clicked()
            {
                let [x, y, _, _] = self.target.desktop_region.unwrap_or_default();
                self.target = Target {
                    desktop_region: Some([x, y, preset.width as i32, preset.height as i32]),
                    ..Default::default()
                };
                self.settings.prefer_window_source = false;
                self.settings.last_area = self.target.desktop_region;
                self.settings.recording.fps = preset.fps;
                self.quick_format.clone_from(&preset.format);
                self.output_message = tr!(recorder_selected_preset, preset.name);
                ui.close();
            }
        }
        if has_entries && !self.recorder.presets.is_empty() {
            ui.separator();
        }
        for (path, choices) in &self.recorder.presets {
            match choices {
                Ok(list) => {
                    has_entries |= !list.is_empty();
                    for name in list {
                        if ui
                            .add_enabled(
                                !busy,
                                egui::RadioButton::new(
                                    self.script.preset_name() == Some(name.as_str()),
                                    name.as_str(),
                                ),
                            )
                            .on_hover_text(path.display().to_string())
                            .clicked()
                        {
                            self.output_message =
                                match self.script.run_preset(path, Some(name), &[], ui.ctx()) {
                                    Ok(()) => tr!(pin_running_action, name),
                                    Err(e) => e,
                                };
                            ui.close();
                        }
                    }
                }
                Err(e) => {
                    has_entries = true;
                    ui.colored_label(ui.visuals().error_fg_color, tr!(could_not_load_preset))
                        .on_hover_text(format!("{}\n{e}", path.display()));
                }
            }
        }
        if !has_entries {
            ui.add_enabled(false, Button::new(tr!(no_presets_configured)));
        }
        ui.separator();
        if ui
            .add_enabled(
                self.script.preset_name().is_some(),
                Button::new(tr!(stop_preset)),
            )
            .clicked()
        {
            self.script.stop_preset();
            ui.close();
        }
        ui.separator();
        if ui.add_enabled(!busy, Button::new(tr!(presets))).clicked() {
            self.recorder.preset_manager = Some(PresetManager::new(
                &self.settings,
                std::mem::take(&mut self.recorder.presets),
                ui.ctx(),
            ));
            self.apply_shortcuts();
            ui.close();
            ui.ctx().request_repaint();
        }
        if ui.button(tr!(preset_editor)).clicked() {
            self.open_tool(Tool::ScriptEditor);
            ui.close();
        }
    }

    pub(crate) fn edit_last_animation(&mut self) {
        if let Some(path) = self.recorder.output_selection.current() {
            if let Err(error) = self.editor_tools.open_file(path, true) {
                self.output_message = error;
                return;
            }
        }
        self.open_tool(Tool::AnimationEditor);
    }

    fn quick_preview(&mut self, ui: &mut Ui, rect: Rect) {
        let output = &mut self.recorder.output_selection;
        let Some(path) = output.inspected.as_deref() else {
            return;
        };
        let playing = ui.input(|i| i.viewport().minimized != Some(true));
        let bounds = match self.recorder.preview.frame(ui.ctx(), path, playing) {
            Ok(Some(texture)) => {
                let scale = (rect.width() / texture.resolution_vec2().x)
                    .min(rect.height() / texture.resolution_vec2().y);
                let bounds =
                    Rect::from_center_size(rect.center(), texture.resolution_vec2() * scale);
                Image::new(texture).paint_at(ui, bounds);
                bounds
            }
            Ok(None) => return,
            Err(error) => {
                self.output_message = error;
                return;
            }
        };
        let response = ui
            .interact(
                bounds,
                ui.make_persistent_id("quick-preview"),
                Sense::click_and_drag(),
            )
            .on_hover_ui(|ui| {
                let (w, h) = *output.dimensions.get_or_insert_with(|| {
                    image::ImageReader::open(path)
                        .ok()
                        .and_then(|r| r.with_guessed_format().ok())
                        .and_then(|r| r.into_dimensions().ok())
                        .unwrap_or_default()
                });
                if w != 0 {
                    ui.label(format!("{w} × {h}"));
                }
                ui.label(path.display().to_string());
                #[cfg(windows)]
                ui.label(tr!(recorder_draggable_preview_hint));
                #[cfg(not(windows))]
                ui.label(tr!(recorder_preview_hint));
            });
        #[cfg(windows)]
        if response.drag_started_by(egui::PointerButton::Primary) {
            if let Err(error) = ritsukage_desktop::drag_file(path) {
                self.output_message = tr!(recorder_file_drag_failed, error);
            }
        }
        if response.secondary_clicked() {
            let copied = arboard::Clipboard::new().and_then(|mut clipboard| {
                clipboard.set().file_list(&[path])?;
                self.recorder.clipboard = Some(clipboard);
                Ok(())
            });
            self.output_message = match copied {
                Ok(()) => tr!(animation_file_copied).into(),
                Err(error) => tr!(recorder_file_copy_failed, error),
            };
        }
        if response.clicked() {
            self.edit_last_animation();
        }
    }
}

fn emphasis_font(ui: &Ui, size: f32) -> FontId {
    let family = crate::preferences::emphasis_family();
    if ui
        .ctx()
        .fonts(|fonts| fonts.definitions().families.contains_key(&family))
    {
        FontId::new(size, family)
    } else {
        FontId::proportional(size)
    }
}

fn remote_background(path: &Path) -> bool {
    #[cfg(windows)]
    if matches!(path.components().next(), Some(std::path::Component::Prefix(prefix))
        if matches!(prefix.kind(), std::path::Prefix::UNC(..) | std::path::Prefix::VerbatimUNC(..)))
    {
        return true;
    }
    path.to_str()
        .and_then(|s| s.split_once(':'))
        .is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
        })
}

fn background_image(
    path: &Path,
    network: Option<&NetworkSettings>,
) -> Result<image::DynamicImage, String> {
    use std::io::{BufReader, Seek};
    let uri = path.to_str().filter(|s| {
        s.split_once(':').is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("file")
                || scheme.eq_ignore_ascii_case("http")
                || scheme.eq_ignore_ascii_case("https")
        })
    });
    let Some(uri) = uri else {
        return image::ImageReader::open(path)
            .and_then(|reader| reader.with_guessed_format())
            .map_err(|e| e.to_string())?
            .decode()
            .map_err(|e| e.to_string());
    };
    let proxy = network
        .map(ritsukage_translation_core::ProxyClient::configured)
        .transpose()?
        .flatten();
    let mut input = ritsukage_translation_core::open_media_uri(uri, proxy.as_ref())?;
    let mut data = tempfile::spooled_tempfile(2 * 1024 * 1024);
    std::io::copy(&mut input, &mut data).map_err(|e| e.to_string())?;
    data.rewind().map_err(|e| e.to_string())?;
    image::ImageReader::new(BufReader::new(data))
        .with_guessed_format()
        .map_err(|e| e.to_string())?
        .decode()
        .map_err(|e| e.to_string())
}

fn load_background(
    ctx: egui::Context,
    path: PathBuf,
    network: Option<NetworkSettings>,
) -> std::sync::mpsc::Receiver<Result<ColorImage, String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = background_image(&path, network.as_ref()).map(|image| {
            let image = image.thumbnail(860, 1260).into_rgba8();
            ColorImage::from_rgba_unmultiplied(
                [image.width() as usize, image.height() as usize],
                &image,
            )
        });
        let _ = tx.send(result);
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    });
    rx
}
