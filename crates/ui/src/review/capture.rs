//! Review a selection in place. Keep the toolbar outside the preview, even
//! when the capture is considerably narrower than the controls.
use super::{Clip, Duration, Format, Icon, Info, Key, Modifiers, Review, Save};
use egui::{
    pos2, vec2, Button, Context, DragValue, Pos2, Rect, Sense, StrokeKind, Ui, ViewportBuilder,
    ViewportCommand, ViewportId,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Speed,
    Audio,
    Mouse,
    Keys,
    Progress,
    Trim,
    Format,
    Quality,
}

pub(super) struct Capture {
    preview: Rect,
    screen: Rect,
    position: Option<Pos2>,
    panel: Option<Panel>,
}

impl Capture {
    fn new([x, y, w, h]: [i32; 4]) -> Option<Self> {
        if ritsukage_desktop::portal_session() {
            return None;
        }
        let region = Rect::from_min_size(pos2(x as f32, y as f32), vec2(w as f32, h as f32));
        let (screen, scale) = ritsukage_desktop::selection_monitors()
            .ok()?
            .iter()
            .map(|m| {
                let screen = Rect::from_min_size(
                    pos2(m.x as f32, m.y as f32),
                    vec2(m.width as f32, m.height as f32),
                );
                (screen, m.scale_factor)
            })
            .min_by(|a, b| {
                a.0.distance_to_pos(region.center())
                    .total_cmp(&b.0.distance_to_pos(region.center()))
            })?;
        let scale = if cfg!(target_os = "macos") {
            1.
        } else {
            scale.max(0.5)
        };
        Some(Self {
            preview: Rect::from_min_size(
                region.min / scale,
                (region.size() / scale).max(vec2(64., 48.)),
            ),
            screen: screen / scale,
            position: None,
            panel: None,
        })
    }

    fn toggle(&mut self, panel: Panel) {
        self.panel = (self.panel != Some(panel)).then_some(panel);
    }

    pub(super) fn export_position(&self, size: egui::Vec2) -> Pos2 {
        let work = self.screen.shrink2(vec2(8., 36.));
        (self.preview.center() - size * 0.5)
            .max(work.min)
            .min((work.max - size).max(work.min))
    }

    fn bar(&self, tracks: usize, status: bool, buttons: usize) -> ViewportBuilder {
        let extra = match self.panel {
            Some(Panel::Audio) => (tracks + 1) as f32 * 30.,
            Some(Panel::Trim | Panel::Format | Panel::Mouse | Panel::Keys | Panel::Progress) => 65.,
            Some(_) => 35.,
            None => 0.,
        };
        let size = vec2(
            520. + 34. * buttons as f32,
            72. + extra + if status { 28. } else { 0. },
        );
        let work = self.screen.shrink(6.);
        let below = self.preview.bottom() + 6.;
        let y = if below + size.y <= work.bottom() {
            below
        } else if self.preview.top() - size.y - 6. >= work.top() {
            self.preview.top() - size.y - 6.
        } else {
            self.preview.bottom() - size.y - 8.
        };
        let position = self
            .position
            .unwrap_or_else(|| pos2(self.preview.center().x - size.x * 0.5, y))
            .max(work.min)
            .min((work.max - size).max(work.min));
        ViewportBuilder::default()
            .with_title(tr!(recording_review))
            .with_taskbar(false)
            .with_decorations(false)
            .with_resizable(false)
            .with_active(false)
            .with_always_on_top()
            .with_transparent(true)
            .with_position(position)
            .with_inner_size(size)
    }
}

fn time(ms: u64) -> String {
    format!("{:02}:{:02}", ms / 60_000, ms / 1000 % 60)
}

fn color(ui: &mut Ui, title: &str, value: &mut u32) {
    let [a, r, g, b] = value.to_be_bytes();
    let mut rgba = [r, g, b, a];
    ui.label(title);
    if ui.color_edit_button_srgba_unmultiplied(&mut rgba).changed() {
        let [r, g, b, a] = rgba;
        *value = u32::from_be_bytes([a, r, g, b]);
    }
}

fn mask(ui: &mut Ui, flags: &mut u8, value: u8, title: &str) {
    let mut checked = *flags & value != 0;
    if ui.checkbox(&mut checked, title).changed() {
        *flags ^= value;
    }
}

fn effect_button(ui: &mut Ui, capture: &mut Capture, panel: Panel, title: &str) {
    let hit = ui.add_sized(
        [28., 28.],
        Button::selectable(capture.panel == Some(panel), ""),
    );
    let c = hit.rect.center();
    let paint = ui.painter();
    let ink = ui.visuals().text_color();
    let stroke = egui::Stroke::new(1.5, ink);
    let line = |x: f32, y: f32, u: f32, v: f32| {
        paint.line_segment([c + vec2(x, y), c + vec2(u, v)], stroke)
    };
    match panel {
        Panel::Mouse => {
            paint.rect_stroke(
                Rect::from_center_size(c, vec2(13., 19.)),
                6.,
                stroke,
                StrokeKind::Inside,
            );
            line(0., -6., 0., -2.);
        }
        Panel::Keys => {
            paint.rect_stroke(
                Rect::from_center_size(c, vec2(19., 14.)),
                2.,
                stroke,
                StrokeKind::Inside,
            );
            for dx in [-6., -2., 2., 6.] {
                for dy in [-3., 0.] {
                    paint.circle_filled(c + vec2(dx, dy), 0.9, ink);
                }
            }
            line(-4., 3., 4., 3.);
        }
        Panel::Progress => {
            paint.circle_stroke(c, 8., stroke);
            line(0., -5., 0., 0.);
            line(0., 0., 4., 2.);
        }
        _ => unreachable!(),
    }
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
    if hit.on_hover_text(title).clicked() {
        capture.toggle(panel);
    }
}

impl Review {
    pub(in crate::review) fn capture_ui(&mut self, ui: &mut Ui, capture: &mut Capture) {
        let area = ui.max_rect();
        let ctx = ui.ctx().clone();
        let mut close = false;
        let mut save = None;
        if let Some(texture) = &self.texture {
            egui::Image::new(texture).paint_at(ui, area);
        }
        ui.painter().rect_stroke(
            area,
            0.,
            ui.visuals().widgets.noninteractive.bg_stroke,
            StrokeKind::Inside,
        );
        if self.export.is_some() {
            return;
        }
        let mut clip = self.clip.take();
        if let (Some(info), Some(clip)) = (self.info, &mut clip) {
            self.update_clock(clip);
            if ui
                .interact(area, ui.scope_id().with("play"), Sense::click())
                .clicked()
            {
                self.toggle_play(clip);
            }
            self.keys(ui, clip, info, &mut save);
        }
        if self.preview.as_ref().is_some_and(|p| p.pending) || self.clock.is_some() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        close |= ctx.input(|i| i.key_pressed(Key::Escape));
        let builder = capture.bar(
            self.info.map_or(0, |i| i.tracks),
            !self.notice.is_empty(),
            self.input.as_ref().map_or(0, |track| {
                1 + usize::from(track.keys) + usize::from(track.mouse || track.defaults.cursor)
            }),
        );
        crate::show_viewport(
            &ctx,
            ViewportId::from_hash_of("capture-review-tools"),
            builder,
            |ui, _| {
                close |= ui.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape));
                egui::Frame::popup(ui.style())
                    .corner_radius(6)
                    .inner_margin(5)
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        ui.spacing_mut().item_spacing = vec2(4., 2.);
                        ui.spacing_mut().interact_size = vec2(24., 28.);
                        ui.spacing_mut().button_padding = vec2(5., 4.);
                        if let (Some(info), Some(clip)) = (self.info, &mut clip) {
                            self.keys(ui, clip, info, &mut save);
                            ui.horizontal(|ui| {
                                self.buttons(ui, capture, clip, info, &mut close, &mut save);
                            });
                            if let Some(panel) = capture.panel {
                                if self.options(ui, panel, clip, info, &mut save) {
                                    capture.panel = None;
                                }
                            }
                            if !self.notice.is_empty() {
                                ui.add(egui::Label::new(&self.notice).truncate())
                                    .on_hover_text(&self.notice);
                            }
                            self.timeline(ui, clip, info.duration_ms);
                        } else {
                            ui.horizontal(|ui| {
                                close |= ui.button("×").clicked();
                                if self.preview.is_some() {
                                    ui.spinner();
                                }
                                ui.label(&self.notice);
                            });
                        }
                    });
            },
        );
        if close {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else if let (Some(clip), Some(info)) = (&clip, self.info) {
            if let Some(effects) = &mut self.effects {
                effects.update(clip);
            }
            if let Some(mode) = save {
                capture.panel = None;
                self.start_export(ui, clip.clone(), mode);
            }
            if self.export.is_none() {
                self.request_preview(ui, info);
            }
        }
        self.clip = clip;
    }

    pub(crate) fn set_capture(&mut self, bounds: Option<[i32; 4]>) {
        self.capture = bounds.and_then(Capture::new);
    }

    pub(crate) fn viewport(&self, _ctx: &Context, builder: ViewportBuilder) -> ViewportBuilder {
        let Some(capture) = &self.capture else {
            return builder;
        };
        builder
            .with_position(capture.preview.min)
            .with_min_inner_size([64., 48.])
            .with_inner_size(capture.preview.size())
            .with_resizable(false)
            .with_decorations(false)
            .with_taskbar(false)
            .with_transparent(true)
    }

    pub(crate) fn rerecord(&self) -> bool {
        self.rerecord
    }

    fn toggle_play(&mut self, clip: &Clip) {
        if self.clock.is_some() {
            self.pause();
        } else {
            self.play(clip);
        }
    }

    fn buttons(
        &mut self,
        ui: &mut Ui,
        capture: &mut Capture,
        clip: &mut Clip,
        info: Info,
        close: &mut bool,
        save: &mut Option<Save>,
    ) {
        let play = if self.clock.is_some() {
            Icon::Pause
        } else {
            Icon::Play
        };
        if play
            .show(ui, "", false, true)
            .on_hover_text(tr!(review_play_pause_shortcut))
            .clicked()
        {
            self.toggle_play(clip);
        }
        ui.monospace(format!(
            "{} / {}",
            time(self.position),
            time(info.duration_ms)
        ))
        .on_hover_text(format!(
            "{} / {}",
            super::timestamp(self.position),
            super::timestamp(info.duration_ms)
        ));
        ui.separator();
        if ui
            .button(format!("{}×", f32::from(clip.speed) / 10.))
            .on_hover_text(tr!(speed))
            .clicked()
        {
            capture.toggle(Panel::Speed);
        }
        if info.tracks > 0
            && ui
                .button(if clip.audio { tr!(audio) } else { tr!(muted) })
                .clicked()
        {
            capture.toggle(Panel::Audio);
        }
        if let Some(input) = &self.input {
            if input.defaults.cursor || input.mouse {
                effect_button(ui, capture, Panel::Mouse, tr!(mouse_effects));
            }
            if input.keys {
                effect_button(ui, capture, Panel::Keys, tr!(keyboard_effects));
            }
            effect_button(ui, capture, Panel::Progress, tr!(recording_progress));
        }
        if Icon::Crop
            .show(ui, "", capture.panel == Some(Panel::Trim), true)
            .on_hover_text(tr!(trim_clip))
            .clicked()
        {
            capture.toggle(Panel::Trim);
        }
        if ui
            .button(match self.color {
                super::ColorMode::Sdr => clip.format.extension().to_uppercase(),
                super::ColorMode::Hdr => format!("{} HDR", clip.format.extension().to_uppercase()),
                super::ColorMode::Both => {
                    format!("{} + HDR", clip.format.extension().to_uppercase())
                }
            })
            .on_hover_text(tr!(output_format))
            .clicked()
        {
            capture.toggle(Panel::Format);
        }
        ui.add_space((ui.available_width() - 193.).max(0.));
        if ui.button("×").on_hover_text(tr!(close_esc)).clicked() {
            *close = true;
        }
        if Icon::Save
            .show(ui, "", capture.panel == Some(Panel::Quality), true)
            .on_hover_text(tr!(review_save_as_shortcut))
            .clicked()
        {
            if clip.format == Format::Apng {
                *save = Some(Save::As);
            } else {
                capture.toggle(Panel::Quality);
            }
        }
        if Icon::Import
            .show(ui, "", false, true)
            .on_hover_text(tr!(review_quick_save_shortcut))
            .clicked()
        {
            *save = Some(Save::Quick);
        }
        if Icon::Copy
            .show(ui, "", false, true)
            .on_hover_text(tr!(review_copy_shortcut))
            .clicked()
        {
            *save = Some(Save::Copy);
        }
        let (rect, grip) = ui.allocate_exact_size(vec2(20., 28.), Sense::drag());
        for dx in [-2., 2.] {
            for dy in [-5., 0., 5.] {
                ui.painter().circle_filled(
                    rect.center() + vec2(dx, dy),
                    1.2,
                    ui.visuals().text_color(),
                );
            }
        }
        if grip.on_hover_cursor(egui::CursorIcon::Grab).dragged() {
            if let Some(origin) = ui.input(|i| i.viewport().outer_rect.map(|r| r.min)) {
                capture.position = Some(origin + ui.input(|i| i.pointer.delta()));
            }
        }
        if Icon::Redo
            .show(ui, "", false, true)
            .on_hover_text(tr!(record_again))
            .clicked()
        {
            *close = true;
            self.rerecord = true;
        }
    }

    fn options(
        &mut self,
        ui: &mut Ui,
        panel: Panel,
        clip: &mut Clip,
        info: Info,
        save: &mut Option<Save>,
    ) -> bool {
        let mut dismiss = false;
        match panel {
            Panel::Mouse => {
                let input = self.input.as_ref().unwrap();
                let style = &mut self.effects.as_mut().unwrap().style;
                let fx = &mut style.input;
                ui.horizontal(|ui| {
                    if input.defaults.cursor {
                        ui.checkbox(&mut style.cursor, tr!(show_cursor));
                        ui.add_enabled(
                            style.cursor,
                            DragValue::new(&mut fx.cursor_size)
                                .range(50..=200)
                                .prefix(tr!(cursor_size_prefix))
                                .suffix("%"),
                        );
                    }
                    if input.mouse {
                        color(ui, tr!(mouse_color), &mut fx.mouse_color);
                    }
                });
                if input.mouse {
                    ui.horizontal(|ui| {
                        mask(ui, &mut fx.mouse_buttons, 1, tr!(mouse_left));
                        mask(ui, &mut fx.mouse_buttons, 2, tr!(mouse_right));
                        mask(ui, &mut fx.mouse_buttons, 4, tr!(middle));
                        ui.checkbox(&mut fx.show_wheel, tr!(wheel));
                        ui.add(
                            DragValue::new(&mut fx.click_speed_percent)
                                .range(20..=180)
                                .speed(5.)
                                .prefix(tr!(speed_prefix))
                                .suffix("%"),
                        );
                    });
                }
            }
            Panel::Keys => {
                let fx = &mut self.effects.as_mut().unwrap().style.input;
                ui.horizontal(|ui| {
                    mask(ui, &mut fx.keyboard_categories, 8, tr!(modifiers));
                    mask(ui, &mut fx.keyboard_categories, 1, tr!(shortcuts));
                    mask(ui, &mut fx.keyboard_categories, 2, tr!(other_keys));
                });
                ui.horizontal(|ui| {
                    ui.add(
                        DragValue::new(&mut fx.keyboard_font_size)
                            .range(12..=48)
                            .prefix(tr!(font_size_prefix))
                            .suffix(" px"),
                    );
                    color(ui, tr!(key_text), &mut fx.keyboard_text_color);
                    color(ui, tr!(background), &mut fx.keyboard_background);
                });
            }
            Panel::Progress => {
                let progress = &mut self.effects.as_mut().unwrap().progress;
                ui.horizontal(|ui| {
                    ui.checkbox(&mut progress.enabled, tr!(show_progress));
                    ui.radio_value(&mut progress.bar, false, tr!(text_tool));
                    ui.radio_value(&mut progress.bar, true, tr!(bar));
                });
                ui.horizontal(|ui| {
                    ui.add(
                        DragValue::new(&mut progress.font_size)
                            .range(12..=48)
                            .prefix(tr!(font_size_prefix))
                            .suffix(" px"),
                    );
                    let (fg, bg) = if progress.bar {
                        (&mut progress.bar_foreground, &mut progress.bar_background)
                    } else {
                        (&mut progress.text_foreground, &mut progress.text_background)
                    };
                    color(ui, tr!(foreground), fg);
                    color(ui, tr!(background), bg);
                });
            }
            Panel::Speed => {
                ui.horizontal(|ui| {
                    for speed in [2, 5, 8, 10, 12, 15, 18, 20] {
                        if ui
                            .selectable_value(
                                &mut clip.speed,
                                speed,
                                format!("{}×", f32::from(speed) / 10.),
                            )
                            .clicked()
                        {
                            dismiss = true;
                            if self.clock.is_some() {
                                self.play(clip);
                            }
                        }
                    }
                });
            }
            Panel::Audio => {
                if ui.checkbox(&mut clip.audio, tr!(enable_audio)).changed() && self.clock.is_some()
                {
                    if clip.audio {
                        self.play(clip);
                    } else if let Some(audio) = &self.audio {
                        audio.stop();
                    }
                }
                let mut changed = false;
                for (index, gain) in clip.volumes.iter_mut().enumerate() {
                    let control = egui::Slider::new(gain, 0..=200)
                        .suffix("%")
                        .text(tr!(review_track_number, index + 1));
                    changed |= ui.add_enabled(clip.audio, control).changed();
                }
                if changed {
                    if let Some(audio) = &self.audio {
                        audio.levels(&clip.volumes);
                    }
                }
            }
            Panel::Trim => {
                ui.horizontal(|ui| {
                    let (previous, next) = self.step_times(info);
                    for (icon, tip, ms) in [
                        (Icon::First, tr!(go_to_start_home), clip.start_ms),
                        (
                            Icon::Previous,
                            tr!(review_previous_frame_shortcut),
                            previous,
                        ),
                        (Icon::Next, tr!(review_next_frame_shortcut), next),
                        (Icon::Last, tr!(go_to_end_end), clip.end_ms),
                    ] {
                        if icon.show(ui, "", false, true).on_hover_text(tip).clicked() {
                            self.seek(ms);
                        }
                    }
                    ui.monospace(super::timestamp(self.position));
                    if ui.button(tr!(reset)).clicked() {
                        self.pause();
                        clip.start_ms = 0;
                        clip.end_ms = info.duration_ms;
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button(tr!(set_start)).on_hover_text("I").clicked() {
                        clip.start_ms = self.position.min(clip.end_ms - 1);
                        self.pause();
                    }
                    if ui
                        .add(
                            DragValue::new(&mut clip.start_ms)
                                .range(0..=clip.end_ms - 1)
                                .suffix(" ms"),
                        )
                        .changed()
                    {
                        self.seek(clip.start_ms);
                    }
                    if ui.button(tr!(set_end)).on_hover_text("O").clicked() {
                        clip.end_ms = self.position.max(clip.start_ms + 1);
                        self.pause();
                    }
                    if ui
                        .add(
                            DragValue::new(&mut clip.end_ms)
                                .range(clip.start_ms + 1..=info.duration_ms)
                                .suffix(" ms"),
                        )
                        .changed()
                    {
                        self.seek(clip.end_ms);
                    }
                });
            }
            Panel::Format => {
                ui.horizontal(|ui| {
                    for format in [Format::Gif, Format::WebP, Format::Mp4, Format::Apng] {
                        if self.color == super::ColorMode::Hdr
                            && matches!(format, Format::Gif | Format::WebP)
                        {
                            continue;
                        }
                        if ui
                            .selectable_value(
                                &mut clip.format,
                                format,
                                format.extension().to_uppercase(),
                            )
                            .clicked()
                        {
                            dismiss = true;
                        }
                    }
                    let (width, height) = clip.dimensions(info);
                    ui.weak(format!("{width} × {height}"));
                });
                ui.horizontal(|ui| {
                    ui.add(DragValue::new(&mut clip.fps).range(1..=100).suffix(" fps"));
                    ui.add(
                        DragValue::new(&mut clip.divisor)
                            .range(1..=100)
                            .prefix(tr!(review_scale_fraction_prefix)),
                    );
                    ui.add_enabled(
                        clip.format != Format::Apng,
                        DragValue::new(&mut clip.quality)
                            .range(1..=100)
                            .prefix(tr!(quality_prefix)),
                    );
                });
            }
            Panel::Quality => {
                ui.horizontal(|ui| {
                    ui.label(tr!(export_quality));
                    for (value, label) in [
                        (45, tr!(economy)),
                        (85, tr!(standard)),
                        (100, tr!(original_quality)),
                    ] {
                        if ui
                            .add(Button::selectable(value == clip.quality, label))
                            .clicked()
                        {
                            clip.quality = value;
                            *save = Some(Save::As);
                            dismiss = true;
                        }
                    }
                });
            }
        }
        dismiss
    }

    fn keys(&mut self, ui: &Ui, clip: &mut Clip, info: Info, save: &mut Option<Save>) {
        if ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        ui.input_mut(|i| {
            let key = |key| i.key_pressed(key) && i.modifiers.is_none();
            if key(Key::Space) {
                self.toggle_play(clip);
            } else if key(Key::Home) {
                self.seek(clip.start_ms);
            } else if key(Key::End) {
                self.seek(clip.end_ms);
            } else if key(Key::ArrowLeft) {
                self.seek(self.step_times(info).0);
            } else if key(Key::ArrowRight) {
                self.seek(self.step_times(info).1);
            } else if key(Key::I) {
                clip.start_ms = self.position.min(clip.end_ms - 1);
                self.pause();
            } else if key(Key::O) {
                clip.end_ms = self.position.max(clip.start_ms + 1);
                self.pause();
            }
            if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::S) {
                *save = Some(Save::Quick);
            } else if i.consume_key(Modifiers::COMMAND, Key::S) {
                *save = Some(Save::As);
            } else if i.events.iter().any(|e| matches!(e, egui::Event::Copy)) {
                *save = Some(Save::Copy);
            }
        });
    }
}
