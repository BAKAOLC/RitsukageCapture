use super::*;
use egui::{Rect, UiBuilder};

impl TranslationTool {
    fn languages(&mut self, ui: &mut Ui, settings: &mut TranslationSettings) {
        let source_before = self.prefs.source.clone();
        let mut changed = false;
        let mut from_image = false;
        let image = self.picture.is_some();
        ui.horizontal(|ui| {
            let width = if image {
                105.
            } else {
                ((ui.available_width() - 395.) / 3.).clamp(83., 105.)
            };
            ui.label(tr!(source_language));
            changed |= language_picker(ui, "source", &mut self.prefs.source, true, false, width);
            if image {
                let source = if self.prefs.source.eq_ignore_ascii_case("auto") {
                    &self.detected
                } else {
                    &self.prefs.source
                };
                if control(
                    ui,
                    Icon::Swap,
                    !source.is_empty() && !source.eq_ignore_ascii_case("auto"),
                ) {
                    self.prefs.source = std::mem::replace(&mut self.prefs.target, source.clone());
                    changed = true;
                }
            } else {
                ui.add_space(10.);
            }
            ui.label(tr!(target_language));
            changed |= language_picker(ui, "target", &mut self.prefs.target, false, false, width);
            ui.add_space(if image { 2. } else { 10. });
            if image {
                ui.checkbox(&mut settings.window_topmost, tr!(keep_on_top));
            } else {
                ui.label(tr!(fallback_language));
                changed |=
                    language_picker(ui, "fallback", &mut self.prefs.fallback, false, true, width);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.menu_button("•••", |ui| {
                    if ui
                        .add_enabled(self.job.is_none(), Button::new(tr!(from_image)))
                        .clicked()
                    {
                        ui.close();
                        from_image = true;
                    }
                    if ui
                        .selectable_label(self.expanded, tr!(translation_service_settings))
                        .clicked()
                    {
                        ui.close();
                        self.expanded = !self.expanded;
                    }
                    if ui.button(tr!(clear_all)).clicked() {
                        ui.close();
                        self.accept_source(String::new().into());
                        self.auto_translate = false;
                    }
                    if ui
                        .add_enabled(!self.result.is_empty(), Button::new(tr!(use_as_source)))
                        .clicked()
                    {
                        ui.close();
                        let text = std::mem::take(&mut self.result);
                        self.accept_source(text.into());
                    }
                });
            });
        });
        if changed {
            self.invalidate();
            if let Some(picture) = self.picture.as_ref() {
                self.auto_translate = true;
                if source_before != self.prefs.source {
                    let pixels = Arc::clone(&picture.pixels);
                    let mut options = settings.clone();
                    options.source_language.clone_from(&self.prefs.source);
                    options.image_to_image = picture.image_mode();
                    self.start(None, move |_| {
                        scan_image(pixels, &options).map(Output::Recognized)
                    });
                    self.status = tr!(capture_recognizing).into();
                }
            }
        }
        let topmost = self.picture.is_some() && settings.window_topmost;
        if self.topmost != Some(topmost) {
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::WindowLevel(if topmost {
                    WindowLevel::AlwaysOnTop
                } else {
                    WindowLevel::Normal
                }));
            self.topmost = Some(topmost);
        }
        if from_image {
            self.import_image(settings);
        }
    }

    fn field(&mut self, ui: &mut Ui, source: bool, image: bool) {
        let (label, side, text, lang) = if source {
            (
                tr!(original_text),
                SpokenText::Source,
                &mut self.text,
                if self.prefs.source.eq_ignore_ascii_case("auto") && !self.detected.is_empty() {
                    &self.detected
                } else {
                    &self.prefs.source
                },
            )
        } else {
            (
                tr!(translated_text),
                SpokenText::Translation,
                &mut self.result,
                &self.prefs.target,
            )
        };
        ui.spacing_mut().item_spacing = vec2(6., 6.);
        ui.horizontal(|ui| {
            ui.set_min_height(if image { 30. } else { 24. });
            ui.label(label);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if image && control(ui, Icon::Copy, !text.is_empty()) {
                    ui.ctx().copy_text(text.clone());
                }
                self.speech.button(ui, side, text, lang);
                if image {
                    ui.weak(text.chars().count().to_string());
                }
            });
        });
        let field = ui.available_height().max(30.);
        let edited = ScrollArea::vertical()
            .id_salt(if source { "source" } else { "result" })
            .max_height(field)
            .min_scrolled_height(field)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut readonly;
                let edit = if source {
                    TextEdit::multiline(text).char_limit(MAX_INPUT_LENGTH)
                } else {
                    readonly = text.as_str();
                    TextEdit::multiline(&mut readonly)
                };
                ui.add(
                    edit.desired_width(f32::INFINITY)
                        .desired_rows(1)
                        .min_size(vec2(0., (field - 8.).max(18.))),
                )
                .changed()
            })
            .inner;
        if source && edited {
            self.invalidate();
            self.auto_translate = false;
        }
    }

    fn text_pane(&mut self, ui: &mut Ui, area: Rect, show_original: bool) {
        let image = self.picture.is_some();
        let (a, b) = if !image {
            area.split_left_right_at_fraction(0.5)
        } else if show_original {
            area.split_top_bottom_at_fraction(0.5)
        } else {
            (Rect::NOTHING, area)
        };
        let gap = if image { vec2(0., 3.) } else { vec2(6., 0.) };
        let pane = |ui: &mut Ui, rect: Rect, source: bool| {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .id_salt(("translation-text", source))
                    .max_rect(rect),
            );
            child.set_clip_rect(rect);
            child
        };
        if !image || show_original {
            self.field(
                &mut pane(ui, Rect::from_min_max(a.min, a.max - gap), true),
                true,
                image,
            );
        }
        let area = if !image || show_original {
            Rect::from_min_max(b.min + gap, b.max)
        } else {
            b
        };
        self.field(&mut pane(ui, area, false), false, image);
    }

    fn image_pane(&mut self, ui: &mut Ui, area: Rect) {
        let Some(source) = &self.picture else { return };
        let mut pane = ui.new_child(UiBuilder::new().id_salt("translation-image").max_rect(area));
        pane.set_clip_rect(area);
        pane.spacing_mut().item_spacing.y = 6.;
        let image = self
            .rendered
            .as_ref()
            .filter(|_| !self.original)
            .unwrap_or(&source.pixels);
        self.preview.tools(
            &mut pane,
            image,
            &mut self.original,
            self.rendered.is_some(),
        );
        let image = self
            .rendered
            .as_ref()
            .filter(|_| !self.original)
            .unwrap_or(&source.pixels);
        let height = pane.available_height();
        let rect = self.preview.show(&mut pane, image, height.max(42.));
        let text = if self.original || self.rendered.is_none() {
            &self.text
        } else {
            &self.result
        };
        self.preview.select_text(
            &mut pane,
            rect,
            image.dimensions(),
            text.split('\n').zip(source.regions.iter().copied()),
        );
    }

    fn image_and_text(&mut self, ui: &mut Ui, area: Rect, show_original: bool) {
        let width = (area.width() - 5.).max(1.);
        let min = 310f32.min(width * 0.5);
        let left = (width * self.split_ratio.unwrap_or(0.5)).clamp(min, width - min);
        let (texts, rest) = area.split_left_right_at_x(area.left() + left);
        let (splitter, picture) = rest.split_left_right_at_x(rest.left() + 5.);
        let drag = ui
            .interact(
                splitter,
                ui.scope_id().with("translation-splitter"),
                egui::Sense::drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if drag.dragged() {
            self.split_ratio = Some((left + drag.drag_delta().x).clamp(min, width - min) / width);
        }
        let color = if drag.hovered() || drag.dragged() {
            ui.visuals().hyperlink_color
        } else {
            ui.visuals().widgets.noninteractive.bg_stroke.color
        };
        ui.painter()
            .vline(splitter.center().x, splitter.y_range(), (1., color));
        self.text_pane(ui, texts, show_original);
        self.image_pane(ui, picture);
    }

    fn controls(&mut self, ui: &mut Ui, run: &mut bool) {
        let busy = self.job.is_some();
        let label = if self.failed {
            tr!(retry)
        } else if self.prefs.offline {
            tr!(apply_glossary)
        } else {
            tr!(translate)
        };
        let rtl = ui.layout().main_dir() == egui::Direction::RightToLeft;
        let actions = if rtl { [false, true] } else { [true, false] };
        for start in actions {
            if start {
                *run |= ui
                    .add_enabled(!busy && !self.text.trim().is_empty(), Button::new(label))
                    .on_hover_text(if cfg!(target_os = "macos") {
                        "⌘+Enter"
                    } else {
                        "Ctrl+Enter"
                    })
                    .clicked();
            } else if ui.add_enabled(busy, Button::new(tr!(stop))).clicked() {
                self.auto_translate = false;
                self.invalidate();
                self.status = tr!(translation_stopped).into();
            }
        }
    }

    fn image_options(
        &mut self,
        ui: &mut Ui,
        settings: &mut TranslationSettings,
        image_mode: bool,
        run: &mut bool,
    ) {
        ui.horizontal(|ui| {
            ui.checkbox(&mut settings.show_original_text, tr!(show_original_text));
            if image_mode {
                let options = [tr!(text_and_image), tr!(image_only), tr!(text_only)];
                ComboBox::from_id_salt("translation-view")
                    .width(130.)
                    .selected_text(options[settings.image_display_mode as usize])
                    .show_ui(ui, |ui| {
                        for (i, name) in options.into_iter().enumerate() {
                            ui.selectable_value(&mut settings.image_display_mode, i as u8, name);
                        }
                    });
            }
            self.controls(ui, run);
        });
        if let Some(applied) = &mut self.applied {
            applied.image_display_mode = settings.image_display_mode;
            applied.show_original_text = settings.show_original_text;
            applied.window_topmost = settings.window_topmost;
        }
    }

    fn footer(&mut self, ui: &mut Ui, run: &mut bool) {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.;
            if self.picture.is_none() {
                if ui.button(tr!(close)).clicked() {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                }
                if ui
                    .add_enabled(
                        self.job.is_none() && !self.result.is_empty(),
                        Button::new(tr!(copy)),
                    )
                    .clicked()
                {
                    ui.ctx().copy_text(self.result.clone());
                }
                self.controls(ui, run);
            }
            if self.offer_fallback
                && ui
                    .button(tr!(
                        translation_change_target,
                        language_name(&self.prefs.fallback)
                    ))
                    .clicked()
            {
                self.prefs.target.clone_from(&self.prefs.fallback);
                *run = true;
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                if self.job.is_some() {
                    ui.spinner();
                }
                let color = if self.failed {
                    ui.visuals().error_fg_color
                } else {
                    ui.visuals().weak_text_color()
                };
                ui.add(egui::Label::new(RichText::new(&self.status).color(color)).truncate())
                    .on_hover_text(&self.status);
            });
        });
    }

    pub(crate) fn ui(
        &mut self,
        ui: &mut Ui,
        settings: &mut TranslationSettings,
        network: &NetworkSettings,
    ) -> Result<(), String> {
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            *self = Self::default();
            return Ok(());
        }
        self.sync(settings);
        self.poll(ui);
        let image = self.picture.is_some();
        let margin = if image { 2. } else { 6. };
        let mut content = ui.new_child(UiBuilder::new().max_rect(ui.max_rect().shrink(margin)));
        let ui = &mut content;
        ui.spacing_mut().item_spacing = vec2(6., if image { 8. } else { 12. });
        ui.spacing_mut().interact_size.y = 30.;
        ui.spacing_mut().button_padding.x = 9.;
        self.languages(ui, settings);
        let image_mode = self.picture.as_ref().is_some_and(Picture::image_mode);
        let mut run = self.job.is_none()
            && !self.text.trim().is_empty()
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        if self.picture.is_some() {
            self.image_options(ui, settings, image_mode, &mut run);
        }
        if self.expanded {
            self.settings(ui);
        }
        let available = ui.available_rect_before_wrap();
        let (top, footer) = available.split_top_bottom_at_y(available.bottom() - 32.);
        let area = Rect::from_min_max(top.min, top.max - vec2(0., ui.spacing().item_spacing.y));
        if area.is_positive() {
            match (image_mode, settings.image_display_mode) {
                (true, 0) => self.image_and_text(ui, area, settings.show_original_text),
                (true, 1) => self.image_pane(ui, area),
                _ => self.text_pane(ui, area, settings.show_original_text),
            }
        }
        let mut footer = ui.new_child(UiBuilder::new().max_rect(footer));
        self.footer(&mut footer, &mut run);
        if self.job.is_none() && std::mem::take(&mut self.auto_translate) {
            run |= !self.text.trim().is_empty()
                && !self.prefs.offline
                && self.prefs.service.provider == provider(settings.provider)
                && self.prefs.service.endpoint.trim() == settings.endpoint.trim();
        }
        if run {
            self.run(settings, network);
            if self.job.is_some() {
                self.status = tr!(pin_translation_in_progress).into();
            }
        }
        if self.job.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(75));
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) enum Icon {
    Swap,
    Copy,
    ZoomIn,
    ZoomOut,
    Fit,
    Actual,
}

pub(super) fn control(ui: &mut Ui, icon: Icon, enabled: bool) -> bool {
    let label = match icon {
        Icon::Swap => tr!(swap_languages),
        Icon::Copy => tr!(copy),
        Icon::ZoomIn => tr!(zoom_in),
        Icon::ZoomOut => tr!(zoom_out),
        Icon::Fit => tr!(fit_to_window),
        Icon::Actual => tr!(actual_dimensions),
    };
    let response = ui.add_enabled(enabled, Button::new("").min_size(vec2(30., 30.)));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let stroke = egui::Stroke::new(1.4, color);
    let painter = ui.painter();
    let point = |x: f32, y: f32| response.rect.center() + vec2(x - 12., y - 12.) * (20. / 24.);
    let line = |x, y, a, b| painter.line_segment([point(x, y), point(a, b)], stroke);
    match icon {
        Icon::Copy => {
            painter.rect_stroke(
                Rect::from_min_max(point(4., 7.), point(17., 20.)),
                0.,
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.line(
                vec![
                    point(8., 7.),
                    point(8., 3.),
                    point(21., 3.),
                    point(21., 16.),
                    point(17., 16.),
                ],
                stroke,
            );
        }
        Icon::Fit => {
            for (x, dx) in [(3., 5.), (21., -5.)] {
                for (y, dy) in [(3., 5.), (21., -5.)] {
                    line(x, y, x + dx, y);
                    line(x, y, x, y + dy);
                }
            }
        }
        Icon::Actual => {
            for x in [6., 19.] {
                line(x - 3., 6., x, 3.);
                line(x, 3., x, 21.);
            }
            line(11., 8., 11., 9.);
            line(11., 15., 11., 16.);
        }
        Icon::ZoomIn | Icon::ZoomOut => {
            painter.circle_stroke(point(10., 10.), 6.67, stroke);
            line(16., 16., 23., 23.);
            line(5., 10., 15., 10.);
            if matches!(icon, Icon::ZoomIn) {
                line(10., 5., 10., 15.);
            }
        }
        Icon::Swap => {
            for (x, y, step) in [(20., 8., -4.), (4., 16., 4.)] {
                line(24. - x, y, x, y);
                line(x + step, y - 4., x, y);
                line(x + step, y + 4., x, y);
            }
        }
    }
    response.on_hover_text(label).clicked()
}
