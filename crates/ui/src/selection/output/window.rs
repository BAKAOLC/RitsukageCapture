use super::*;
use ritsukage_settings_core::{CaptureSettings, RecognitionSettings, TranslationSettings};

pub(crate) struct RecognitionWindow {
    scan: Recognition,
    directory: PathBuf,
    initial: Option<Rect>,
    pending_save: Option<PendingSave>,
}

struct PendingSave {
    settings: Arc<StorageSettings>,
    name: NameContext,
    scale: f32,
}

impl RecognitionWindow {
    pub(crate) fn from_pin(
        ctx: &Context,
        image: RgbaImage,
        mode: Mode,
        language: String,
        directory: PathBuf,
    ) -> Self {
        let action = match mode {
            Mode::Codes => Action::Codes,
            Mode::Table => Action::Table,
            Mode::Formula => Action::Formula,
            _ => Action::Ocr,
        };
        let mut scan = Recognition::new(action, Some(Arc::new(image)));
        scan.retry(ctx, language);
        Self::new(scan, directory, None)
    }

    pub(super) fn new(scan: Recognition, directory: PathBuf, shot: Option<Shot<'_>>) -> Self {
        Self {
            scan,
            directory,
            initial: None,
            pending_save: shot
                .filter(|shot| shot.wants(triggers::RECOGNIZE))
                .map(|shot| PendingSave {
                    settings: shot.settings,
                    name: shot.name,
                    scale: shot.scale,
                }),
        }
    }

    fn poll(&mut self, ctx: &Context, settings: &RecognitionSettings) {
        let rec = &mut self.scan;
        let Some(message) = rec.poll(ctx) else { return };
        match message {
            Ok(items) => {
                rec.populate(items, settings, false, false, false);
                rec.copied = false;
                if let (Some(save), Some(image)) = (self.pending_save.take(), &rec.source) {
                    Shot {
                        settings: save.settings,
                        name: save.name,
                        ..Shot::new(ctx, &self.directory, image.dimensions(), save.scale)
                    }
                    .automatic(image, triggers::RECOGNIZE);
                }
            }
            Err(message) => rec.error = message,
        }
    }

    pub(crate) fn show(
        &mut self,
        ctx: &Context,
        translation: &mut TranslationSettings,
        capture: &CaptureSettings,
    ) -> Option<Outcome> {
        let prefs = &mut translation.recognition;
        self.poll(ctx, prefs);
        let title = match self.scan.operation {
            Action::Codes => tr!(qr_codes_and_barcodes),
            Action::Formula => tr!(formula_recognition),
            Action::Table => tr!(table_recognition),
            _ => tr!(recognize_text),
        };
        let text = matches!(self.scan.operation, Action::Ocr);
        let codes = matches!(self.scan.operation, Action::Codes);
        let minimum = vec2(420., 300.);
        let initial = *self.initial.get_or_insert_with(|| {
            let size = if codes {
                vec2(680., 500.)
            } else if text && prefs.width > 0 && prefs.height > 0 {
                vec2(prefs.width as f32, prefs.height as f32)
            } else if self.scan.above() {
                vec2(900., 700.)
            } else {
                vec2(824., 612.)
            };
            crate::tool_bounds(ctx, size, minimum)
        });
        let mut builder = ViewportBuilder::default()
            .with_title(title)
            .with_position(initial.min)
            .with_inner_size(initial.size())
            .with_min_inner_size(minimum.min(initial.size()))
            .with_resizable(true)
            .with_decorations(!text);
        if text {
            builder = builder.with_window_level(if prefs.topmost {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            });
        }
        let mut result = None;
        crate::show_viewport(
            ctx,
            ViewportId::from_hash_of("recognition"),
            builder,
            |ui, _| {
                if result.is_some() {
                    return;
                }
                let ctx = ui.ctx().clone();
                let mut close = ctx.input(|i| i.viewport().close_requested())
                    || (!egui::Popup::is_any_open(&ctx)
                        && ctx.input_mut(|i| {
                            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                                || i.consume_key(egui::Modifiers::COMMAND, egui::Key::W)
                        }));
                let mut save = false;
                let rec = &mut self.scan;
                let margin = if codes {
                    egui::Margin::same(16)
                } else {
                    egui::Margin {
                        top: if text { 42 } else { 10 },
                        left: 10,
                        right: 10,
                        bottom: 10,
                    }
                };
                egui::Frame::central_panel(ui.style())
                    .inner_margin(margin)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(4., 8.);
                        ui.spacing_mut().button_padding.x = 6.;
                        ui.spacing_mut().interact_size.y = 30.;
                        if codes {
                            ui.spacing_mut().item_spacing = vec2(8., 12.);
                            match rec.code_body(ui) {
                                Some(Action::Cancel) => close = true,
                                Some(Action::Translate) => {
                                    result = Some(Outcome::Translate(rec.translation_source(false)))
                                }
                                Some(Action::SaveRecognition) => save = true,
                                _ => {}
                            }
                            return;
                        }
                        if rec.receiver.is_some() || (rec.text.is_empty() && !rec.error.is_empty())
                        {
                            ui.horizontal(|ui| {
                                if rec.receiver.is_some() && !rec.cancelled {
                                    ui.spinner();
                                    ui.label(tr!(capture_reading_selection));
                                    if ui.button(tr!(cancel)).clicked() {
                                        rec.cancel();
                                    }
                                } else {
                                    if ui
                                        .add_enabled(
                                            rec.receiver.is_none(),
                                            egui::Button::new(tr!(retry_recognition)),
                                        )
                                        .clicked()
                                    {
                                        rec.retry(&ctx, prefs.language_tag.clone());
                                    }
                                    ui.colored_label(ui.visuals().error_fg_color, &rec.error);
                                }
                            });
                            if let Some(image) = &rec.source {
                                rec.preview.show(ui, image, ui.available_height().max(40.));
                            }
                            return;
                        }
                        ui.horizontal(|ui| {
                            let selected = rec.format.selected_or_all(&rec.text);
                            let partial = rec.format.selection().is_some();
                            let pressed = dialog::copy_button(ui, !selected.is_empty()).clicked();
                            let shortcut = text
                                && !rec.preview.has_selection(&ctx)
                                && !selected.is_empty()
                                && ctx.input_mut(|i| {
                                    let before = i.events.len();
                                    i.events.retain(|e| !matches!(e, egui::Event::Copy));
                                    i.events.len() != before
                                });
                            if pressed || shortcut {
                                rec.copy(&ctx, selected, prefs);
                                rec.copied = true;
                                if pressed
                                    || if partial {
                                        prefs.close_after_copy_selected
                                    } else {
                                        prefs.close_after_copy_all
                                    }
                                {
                                    result = Some(Outcome::Copied);
                                } else {
                                    capture_sound(capture, 16);
                                }
                            }
                            rec.speech.button(
                                ui,
                                SpokenText::Recognition,
                                selected,
                                &prefs.language_tag,
                            );
                            rec.menu(ui, prefs);
                            ui.checkbox(&mut prefs.show_original_image, tr!(original_image_short));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.menu_button("•••", |ui| {
                                        if text && ui.button(tr!(retry_recognition)).clicked() {
                                            rec.retry(&ctx, prefs.language_tag.clone());
                                            ui.close();
                                            return;
                                        }
                                        let enabled = !rec.text.trim().is_empty();
                                        if ui
                                            .add_enabled(enabled, egui::Button::new(tr!(export)))
                                            .clicked()
                                        {
                                            save = true;
                                            ui.close();
                                        }
                                        if ui
                                            .add_enabled(enabled, egui::Button::new(tr!(translate)))
                                            .clicked()
                                        {
                                            result = Some(Outcome::Translate(
                                                rec.translation_source(translation.image_to_image),
                                            ));
                                            ui.close();
                                        }
                                    });
                                },
                            );
                        });
                        if rec.receiver.is_some() || result.is_some() {
                            return;
                        }
                        if !rec.error.is_empty() {
                            ui.colored_label(ui.visuals().error_fg_color, &rec.error);
                        }
                        rec.body(ui, prefs, (ui.available_height() - 40.).max(100.));
                        rec.footer(ui, prefs);
                    });
                if text {
                    close |= title_bar(ui, title, prefs);
                }
                if save {
                    rec.speech.stop();
                    match rec.format.save(&rec.text, &self.directory) {
                        Ok(outcome) => result = outcome,
                        Err(error) => rec.error = error,
                    }
                }
                if close && result.is_none() {
                    if text && prefs.copy_text_on_close && !rec.copied && !rec.text.is_empty() {
                        rec.copy(&ctx, rec.format.selected_or_all(&rec.text), prefs);
                        rec.copied = true;
                    }
                    result = Some(if rec.copied {
                        Outcome::Copied
                    } else {
                        Outcome::Cancel
                    });
                }
                if text
                    && result.is_some()
                    && ctx.input(|i| {
                        i.viewport().maximized != Some(true) && i.viewport().minimized != Some(true)
                    })
                {
                    let size = ctx.content_rect().size().round();
                    if size != initial.size().round() && size.x > 0. && size.y > 0. {
                        prefs.width = size.x as u32;
                        prefs.height = size.y as u32;
                    }
                }
            },
        );
        result
    }
}

fn title_bar(ui: &mut Ui, title: &str, prefs: &mut RecognitionSettings) -> bool {
    let area = ui.ctx().content_rect();
    let max = ui.input(|i| i.viewport().maximized == Some(true));
    let (bar, _) = area.split_top_bottom_at_y(area.top() + 32.);
    let (drag, tools) = bar.split_left_right_at_x(bar.right() - 144.);
    let color = if ui.visuals().dark_mode {
        Color32::from_rgb(43, 45, 49)
    } else {
        Color32::from_rgb(248, 249, 250)
    };
    ui.painter().rect_filled(bar, 0., color);
    ui.painter().text(
        drag.left_center() + vec2(10., 0.),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(14.),
        ui.visuals().text_color(),
    );
    let moving = ui.interact(
        drag,
        ui.scope_id().with("title"),
        egui::Sense::click_and_drag(),
    );
    if moving.double_clicked() {
        ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!max));
    } else if moving.drag_started() {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    let labels = [
        tr!(keep_on_top),
        tr!(minimize),
        if max { tr!(restore) } else { tr!(maximize) },
        tr!(close),
    ];
    for (index, label) in labels.into_iter().enumerate() {
        let button = Rect::from_min_size(tools.min + vec2(index as f32 * 36., 0.), vec2(36., 32.));
        let hit = ui
            .interact(
                button,
                ui.scope_id().with(("title", index)),
                egui::Sense::click(),
            )
            .on_hover_text(label);
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        if hit.hovered() {
            ui.painter()
                .rect_filled(button, 0., ui.visuals().widgets.hovered.weak_bg_fill);
        }
        let ink = if index == 0 && prefs.topmost {
            ui.visuals().hyperlink_color
        } else {
            ui.visuals().text_color()
        };
        let line = Stroke::new(1.25, ink);
        let p = |x, y| button.center() + vec2(x, y);
        match index {
            0 => {
                ui.painter().line(
                    vec![
                        p(0., -6.),
                        p(6., 0.),
                        p(3., 1.),
                        p(1., 3.),
                        p(-2., 2.),
                        p(-6., 6.),
                        p(-2., 1.),
                        p(-3., -1.),
                        p(-1., -3.),
                        p(0., -6.),
                    ],
                    line,
                );
            }
            1 => {
                ui.painter().line_segment([p(-5., 0.), p(5., 0.)], line);
            }
            2 => {
                if max {
                    ui.painter().line(
                        vec![p(-3., -3.), p(-3., -6.), p(6., -6.), p(6., 3.), p(3., 3.)],
                        line,
                    );
                }
                let a = if max { 3. } else { 5. };
                ui.painter().rect_stroke(
                    Rect::from_min_max(p(-5., -a), p(a, 5.)),
                    0.,
                    line,
                    egui::StrokeKind::Middle,
                );
            }
            _ => {
                ui.painter().line_segment([p(-5., -5.), p(5., 5.)], line);
                ui.painter().line_segment([p(5., -5.), p(-5., 5.)], line);
            }
        }
        if hit.clicked() {
            match index {
                0 => prefs.topmost = !prefs.topmost,
                1 => ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
                2 => ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!max)),
                _ => return true,
            }
        }
    }
    if !max {
        ui.painter().rect_stroke(
            area,
            0.,
            ui.visuals().widgets.noninteractive.bg_stroke,
            egui::StrokeKind::Inside,
        );
        if let Some(p) = ui.input(|i| i.pointer.hover_pos()) {
            use egui::{CursorIcon as Cursor, ResizeDirection as Dir};
            let edge = |n, start, end| {
                if n < start + 4. {
                    -1
                } else if n > end - 4. {
                    1
                } else {
                    0
                }
            };
            let (dir, cursor) = match (
                edge(p.x, area.left(), area.right()),
                edge(p.y, area.top(), area.bottom()),
            ) {
                (-1, -1) => (Dir::NorthWest, Cursor::ResizeNwSe),
                (1, -1) => (Dir::NorthEast, Cursor::ResizeNeSw),
                (-1, 1) => (Dir::SouthWest, Cursor::ResizeNeSw),
                (1, 1) => (Dir::SouthEast, Cursor::ResizeNwSe),
                (0, -1) => (Dir::North, Cursor::ResizeVertical),
                (0, 1) => (Dir::South, Cursor::ResizeVertical),
                (-1, 0) => (Dir::West, Cursor::ResizeHorizontal),
                (1, 0) => (Dir::East, Cursor::ResizeHorizontal),
                _ => return false,
            };
            ui.ctx().set_cursor_icon(cursor);
            if ui.input(|i| i.pointer.primary_pressed()) {
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::BeginResize(dir));
            }
        }
    }
    false
}
