use super::*;
use ritsukage_settings_core::RecognitionSettings;

pub(crate) struct ScrollRecognition(Recognition);

pub(super) fn copy_button(ui: &mut Ui, enabled: bool) -> egui::Response {
    let color = ui.visuals().selection;
    let label = tr!(copy);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, color.stroke.color);
    let width = (text.size().x + 32.).max(68.);
    let hit = ui.add_enabled(
        enabled,
        egui::Button::new("")
            .fill(color.bg_fill)
            .min_size(vec2(width, 32.)),
    );
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let ink = if enabled {
        color.stroke.color
    } else {
        ui.visuals().weak_text_color()
    };
    let center = hit.rect.center() - vec2((text.size().x + 5.) / 2., 0.);
    let line = Stroke::new(1.35, ink);
    let icon = Rect::from_center_size(center + vec2(2., -2.), vec2(10., 12.));
    ui.painter()
        .rect_stroke(icon, 2., line, egui::StrokeKind::Inside);
    ui.painter().line(
        vec![
            center + vec2(-5., -5.),
            center + vec2(-6., -4.),
            center + vec2(-6., 6.),
            center + vec2(-5., 7.),
            center + vec2(2., 7.),
            center + vec2(3., 6.),
        ],
        line,
    );
    ui.painter().galley_with_override_text_color(
        center + vec2(13., -text.size().y / 2.),
        text,
        ink,
    );
    hit
}

fn text_menu(ui: &mut Ui, layout: bool, add: impl FnOnce(&mut Ui)) {
    let label = if layout {
        tr!(layout_settings)
    } else {
        tr!(settings)
    };
    let hit = ui
        .add_sized([32., 32.], egui::Button::new(""))
        .on_hover_text(label);
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let c = hit.rect.center();
    let line = Stroke::new(1.5, ui.visuals().text_color());
    let painter = ui.painter();
    if layout {
        for (x, y) in [(-3., -6.), (3., 0.), (-3., 6.)] {
            painter.hline(c.x - 8. ..=c.x + 8., c.y + y, line);
            painter.circle_filled(c + vec2(x, y), 2.5, line.color);
        }
    } else {
        painter.circle_stroke(c, 6.5, line);
        painter.circle_stroke(c, 2.25, line);
        for n in 0..8 {
            let v = Vec2::angled(n as f32 * std::f32::consts::FRAC_PI_4);
            painter.line_segment([c + v * 6.5, c + v * 9.], Stroke::new(2.75, line.color));
        }
    }
    egui::Popup::menu(&hit).show(add);
}

impl ScrollRecognition {
    pub(crate) fn new(
        _ctx: &Context,
        rows: Vec<(String, Rect)>,
        image: Arc<RgbaImage>,
        settings: &RecognitionSettings,
    ) -> Self {
        let mut recognition = Recognition::new(Action::Ocr, Some(image));
        (recognition.raw_lines, recognition.regions) = rows.into_iter().unzip();
        recognition.text = recognition.formatted(settings);
        Self(recognition)
    }

    pub(crate) fn ui(&mut self, ui: &mut Ui, settings: &mut RecognitionSettings) -> Option<String> {
        let rec = &mut self.0;
        let mut copy = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            let selected = rec.format.selected_or_all(&rec.text);
            if copy_button(ui, !selected.is_empty()).clicked() {
                copy = Some(selected.to_owned());
            }
            rec.speech.button(
                ui,
                SpokenText::Recognition,
                selected,
                &settings.language_tag,
            );
            rec.menu(ui, settings);
            ui.checkbox(&mut settings.show_original_image, tr!(original_image_short));
        });
        rec.body(ui, settings, (ui.available_height() - 42.).max(108.));
        let mut direct = !settings.show_dialog_on_recognition;
        if ui
            .checkbox(&mut direct, tr!(copy_directly_next_time))
            .changed()
        {
            settings.show_dialog_on_recognition = !direct;
        }
        copy
    }
}

impl Recognition {
    pub(super) fn formatted(&self, settings: &RecognitionSettings) -> String {
        let mut rows: Vec<_> = self.raw_lines.iter().zip(&self.regions).collect();
        if rows.len() > 1
            && rows
                .iter()
                .all(|(_, bounds)| bounds.height() > bounds.width())
        {
            rows.sort_by(|(_, a), (_, b)| a.left().total_cmp(&b.left()));
            if settings.vertical_right_to_left {
                rows.reverse();
            }
        }
        let text = rows
            .into_iter()
            .map(|(s, _)| s.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        settings.format_dialog(&text)
    }

    pub(super) fn menu(&mut self, ui: &mut Ui, settings: &mut RecognitionSettings) {
        if matches!(self.operation, Action::Formula) {
            ui.menu_button(tr!(copy_format), |ui| {
                for (index, name) in [
                    "LaTeX",
                    tr!(text),
                    tr!(picture),
                    "MathML",
                    "AsciiMath",
                    "Typst",
                ]
                .into_iter()
                .enumerate()
                {
                    ui.radio_value(&mut settings.copy_format, index as u8, name);
                }
                if settings.copy_format == 0 {
                    ui.separator();
                    for (index, name) in [
                        tr!(formula_only),
                        "$…$",
                        "$$…$$",
                        "\\[…\\]",
                        "\\(…\\)",
                        "equation",
                        "equation*",
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        ui.radio_value(&mut settings.latex_format, index as u8, name);
                    }
                }
            });
        }
        if !matches!(self.operation, Action::Ocr) {
            return;
        }
        let mut format = false;
        text_menu(ui, true, |ui| {
            let mut layout = settings.dialog_layout.unwrap_or(settings.layout);
            for (index, name) in [tr!(auto), tr!(single_line), tr!(multiple_lines)]
                .into_iter()
                .enumerate()
            {
                if ui.radio_value(&mut layout, index as u8, name).changed() {
                    settings.dialog_layout = Some(layout);
                    format = true;
                }
            }
            ui.separator();
            format |= ui
                .checkbox(&mut settings.remove_spaces, tr!(remove_spaces))
                .changed();
            ui.checkbox(&mut settings.copy_text_on_close, tr!(copy_text_on_close));
            ui.checkbox(
                &mut settings.highlight_selected_text,
                tr!(highlight_selected_text),
            );
            ui.menu_button(tr!(punctuation_processing), |ui| {
                let mut punctuation = settings.dialog_punctuation.unwrap_or(settings.punctuation);
                for (index, name) in [
                    tr!(no_action),
                    tr!(convert_to_half_width),
                    tr!(convert_to_full_width),
                ]
                .into_iter()
                .enumerate()
                {
                    if ui
                        .radio_value(&mut punctuation, index as u8, name)
                        .changed()
                    {
                        settings.dialog_punctuation = Some(punctuation);
                        format = true;
                    }
                }
            });
            ui.menu_button(tr!(vertical_text), |ui| {
                format |= ui
                    .radio_value(
                        &mut settings.vertical_right_to_left,
                        true,
                        tr!(right_to_left),
                    )
                    .changed();
                format |= ui
                    .radio_value(
                        &mut settings.vertical_right_to_left,
                        false,
                        tr!(left_to_right),
                    )
                    .changed();
            });
        });
        text_menu(ui, false, |ui| {
            ui.menu_button(tr!(close_automatically), |ui| {
                ui.checkbox(&mut settings.close_after_copy_all, tr!(copy_all_text));
                ui.checkbox(
                    &mut settings.close_after_copy_selected,
                    tr!(copy_selected_text),
                );
            });
        });
        if format {
            self.text = self.formatted(settings);
            self.format = extract::Format::new(self.operation);
        }
    }

    pub(super) fn above(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|image| image.height() as f32 / (image.width() as f32) < 0.8)
    }

    fn original(&mut self, ui: &mut Ui, height: f32, settings: &RecognitionSettings) {
        let Some(image) = &self.source else { return };
        let rect = self.preview.show(ui, image, height);
        if matches!(self.operation, Action::Ocr) {
            self.preview.select_text(
                ui,
                rect,
                image.dimensions(),
                self.raw_lines
                    .iter()
                    .map(String::as_str)
                    .zip(self.regions.iter().copied()),
            );
        }
        if settings.highlight_selected_text && matches!(self.operation, Action::Ocr) {
            let Some(selected) = self.format.selection() else {
                return;
            };
            let from = Rect::from_min_size(
                Pos2::ZERO,
                vec2(image.width() as f32, image.height() as f32),
            );
            let map = RectTransform::from_to(from, rect);
            let color = ui.visuals().selection.bg_fill.linear_multiply(0.45);
            let mut suffix = self.text.as_str();
            let mut index = 0;
            let mut highlight = |line: &str, bounds: Rect| {
                if index >= selected.end {
                    return;
                }
                let formatted = settings.format_dialog(line);
                if formatted.is_empty() {
                    return;
                }
                let Some(offset) = suffix.find(&formatted) else {
                    return;
                };
                let start = index + suffix[..offset].chars().count();
                index = start + formatted.chars().count();
                suffix = &suffix[offset + formatted.len()..];
                if selected.start < index && start < selected.end {
                    ui.painter()
                        .rect_filled(map.transform_rect(bounds), 1., color);
                }
            };
            if self.words.is_empty() {
                for (line, bounds) in self.raw_lines.iter().zip(&self.regions) {
                    highlight(line, *bounds);
                }
            } else {
                for (word, bounds) in &self.words {
                    highlight(word, *bounds);
                }
            }
        }
    }

    pub(super) fn code_body(&mut self, ui: &mut Ui) -> Option<Action> {
        let working = self.receiver.is_some() && !self.cancelled;
        let mut action = None;
        if working {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr!(capture_recognizing));
            });
        } else if !self.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.error);
        } else if !self.raw_lines.is_empty() {
            let title = |index: usize| {
                let value = self.raw_lines[index].lines().next().unwrap_or_default();
                format!(
                    "{}: {}",
                    index + 1,
                    value.chars().take(80).collect::<String>()
                )
            };
            egui::ComboBox::from_id_salt("code-list")
                .width(ui.available_width())
                .selected_text(title(self.code_index))
                .truncate()
                .show_ui(ui, |ui| {
                    for (index, value) in self.raw_lines.iter().enumerate() {
                        if ui
                            .selectable_value(&mut self.code_index, index, title(index))
                            .changed()
                        {
                            self.text.clone_from(value);
                            self.format = extract::Format::new(self.operation);
                        }
                    }
                });
        }
        let height = (ui.available_height() - 42.).max(75.);
        ui.add_enabled_ui(!working, |ui| {
            self.format.edit(ui, self.operation, &mut self.text, height);
        });
        let enabled = !self.text.trim().is_empty();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(tr!(close)).clicked() {
                action = Some(Action::Cancel);
            }
            if ui
                .add_enabled(!self.text.is_empty(), egui::Button::new(tr!(copy)))
                .clicked()
            {
                ui.ctx().copy_text(self.text.clone());
                self.copied = true;
                action = Some(Action::Copy);
            }
            if ui
                .add_enabled(enabled, egui::Button::new(tr!(translate)))
                .clicked()
            {
                action = Some(Action::Translate);
            }
            if ui
                .add_enabled(working, egui::Button::new(tr!(cancel)))
                .clicked()
            {
                self.cancel();
            }
            if ui
                .add_enabled(
                    self.receiver.is_none(),
                    egui::Button::new(tr!(retry_recognition)),
                )
                .clicked()
            {
                self.retry(ui.ctx(), String::new());
            }
            if ui
                .add_enabled(enabled, egui::Button::new(tr!(export)))
                .clicked()
            {
                action = Some(Action::SaveRecognition);
            }
        });
        action
    }

    pub(super) fn body(&mut self, ui: &mut Ui, settings: &RecognitionSettings, height: f32) {
        let height = height.max(80.);
        if !settings.show_original_image || self.source.is_none() {
            self.format.edit(ui, self.operation, &mut self.text, height);
        } else {
            let above = self.above() || matches!(self.operation, Action::Table);
            let (area, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::hover());
            let extent = if above { area.height() } else { area.width() } - 5.;
            let minimum = (if above { 95f32 } else { 162f32 }).min(extent * 0.5);
            let offset =
                (extent * self.split_ratio.unwrap_or(0.5)).clamp(minimum, extent - minimum);
            let (source, splitter, editor) = if above {
                let (source, rest) = area.split_top_bottom_at_y(area.top() + offset);
                let (bar, editor) = rest.split_top_bottom_at_y(rest.top() + 5.);
                (source, bar, editor)
            } else {
                let (editor, rest) = area.split_left_right_at_x(area.left() + offset);
                let (bar, source) = rest.split_left_right_at_x(rest.left() + 5.);
                (source, bar, editor)
            };
            let drag = ui
                .interact(
                    splitter,
                    ui.scope_id().with("recognition-splitter"),
                    egui::Sense::drag(),
                )
                .on_hover_cursor(if above {
                    egui::CursorIcon::ResizeVertical
                } else {
                    egui::CursorIcon::ResizeHorizontal
                });
            if drag.dragged() {
                let delta = if above {
                    drag.drag_delta().y
                } else {
                    drag.drag_delta().x
                };
                self.split_ratio = Some((offset + delta).clamp(minimum, extent - minimum) / extent);
            }
            let color = if drag.hovered() || drag.dragged() {
                ui.visuals().hyperlink_color
            } else {
                ui.visuals().widgets.noninteractive.bg_stroke.color
            };
            if above {
                ui.painter()
                    .hline(splitter.x_range(), splitter.center().y, (1., color));
            } else {
                ui.painter()
                    .vline(splitter.center().x, splitter.y_range(), (1., color));
            }
            let mut text = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("recognition-source-text")
                    .max_rect(editor),
            );
            text.set_clip_rect(editor);
            self.format
                .edit(&mut text, self.operation, &mut self.text, editor.height());
            let mut original = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt("recognition-source-picture")
                    .max_rect(source),
            );
            original.set_clip_rect(source);
            self.original(&mut original, source.height(), settings);
        }
    }

    pub(super) fn footer(&mut self, ui: &mut Ui, preferences: &mut RecognitionSettings) {
        let before = preferences.language_tag.clone();
        let mut retry = false;
        ui.horizontal(|ui| {
            if matches!(self.operation, Action::Ocr) {
                let mut direct = !preferences.show_dialog_on_recognition;
                if ui
                    .checkbox(&mut direct, tr!(copy_directly_next_time))
                    .changed()
                {
                    preferences.show_dialog_on_recognition = !direct;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !matches!(self.operation, Action::Ocr) {
                    retry = ui.button(tr!(retry_recognition)).clicked();
                }
                ui.allocate_ui_with_layout(
                    vec2(166., 30.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        self.languages.show(ui, preferences);
                    },
                );
            });
        });
        if retry || preferences.language_tag != before {
            self.retry(ui.ctx(), preferences.language_tag.clone());
        }
    }
}
