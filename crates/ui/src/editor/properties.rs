use super::{
    message, size_fields, DragValue, Icon, Output, Panel, Path, PixelEffect, PixelEffectKind,
    Session, TransformOptions, Ui,
};
use egui::{pos2, vec2, Button, ScrollArea, Slider, TextEdit};

impl Session {
    pub(super) fn properties(
        &mut self,
        ui: &mut Ui,
        output: &mut Output,
        directory: &Path,
        status: &mut String,
    ) -> Result<(), String> {
        let title = match self.panel {
            Panel::Recognition => tr!(editor_ocr_and_privacy),
            Panel::Timing => tr!(timing),
            Panel::AdjustDelay => tr!(adjust_duration),
            Panel::ScaleDelay => tr!(scale_duration),
            Panel::Draw | Panel::Layer if !self.animated && self.canvas.tool != Icon::Text => {
                tr!(properties)
            }
            Panel::Draw => tr!(draw),
            Panel::Layer if self.canvas.tool == Icon::Text => tr!(text_tool),
            Panel::Layer => tr!(layers),
            Panel::Resize => tr!(resize_canvas),
            Panel::Crop => match self.canvas.tool {
                Icon::Rows => tr!(delete_rows),
                Icon::Columns => tr!(delete_columns),
                _ => tr!(crop),
            },
            Panel::Effects => tr!(image_effects),
            Panel::Export => tr!(export),
        };
        egui::Frame::new()
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(if self.animated { 6 } else { 0 })
            .inner_margin(8)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.spacing_mut().item_spacing.x = 5.;
                ui.spacing_mut().button_padding.x = 6.;
                ui.spacing_mut().slider_width = (ui.available_width() - 140.).clamp(64., 112.);
                ui.horizontal(|ui| {
                    let header = ui.strong(title);
                    if self.panel == Panel::Effects {
                        header.on_hover_text(tr!(editor_effect_scope_hint));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                Button::new("×")
                                    .frame_when_inactive(false)
                                    .min_size(vec2(26., 26.)),
                            )
                            .on_hover_text(tr!(close_properties))
                            .clicked()
                        {
                            self.sidebar = false;
                        }
                    });
                });
                ui.separator();
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    if self.canvas.has_draft() {
                        self.draft_footer(ui, status)?;
                    }
                    let enabled = !self.canvas.has_draft()
                        || matches!(self.panel, Panel::Layer | Panel::Draw)
                        || (!self.animated
                            && matches!(self.panel, Panel::Export | Panel::Recognition));
                    ui.allocate_ui_with_layout(
                        ui.available_size(),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ScrollArea::vertical()
                                .id_salt(("editor-properties", self.panel as u8))
                                .animated(false)
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    if !enabled {
                                        ui.disable();
                                    }
                                    self.property_fields(ui, output, directory, status)
                                })
                                .inner
                        },
                    )
                    .inner
                })
                .inner
            })
            .inner
    }

    fn draft_footer(&mut self, ui: &mut Ui, status: &mut String) -> Result<(), String> {
        ui.horizontal(|ui| -> Result<(), String> {
            let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
            if ui
                .add_sized(
                    [width, 28.],
                    Button::new(if self.animated {
                        tr!(apply)
                    } else {
                        tr!(merge_markup)
                    }),
                )
                .clicked()
            {
                let indices: Vec<_> = self.timeline.selected.iter().copied().collect();
                self.canvas
                    .apply(&mut self.doc, self.timeline.current, &indices)?;
                status.clear();
            }
            if ui
                .add_sized(
                    [width, 28.],
                    Button::new(if self.animated {
                        tr!(discard)
                    } else {
                        tr!(clear_markup)
                    }),
                )
                .clicked()
            {
                if self.animated {
                    self.canvas.discard();
                } else {
                    self.canvas.clear_markup();
                }
                status.clear();
            }
            Ok(())
        })
        .inner?;
        if self.animated {
            if self.canvas.has_ink() {
                ui.label(tr!(apply_to_current_frame));
            } else {
                ui.checkbox(
                    &mut self.canvas.apply_selected,
                    tr!(apply_to_selected_frames),
                );
            }
        }
        ui.separator();
        Ok(())
    }

    fn property_fields(
        &mut self,
        ui: &mut Ui,
        output: &mut Output,
        directory: &Path,
        status: &mut String,
    ) -> Result<(), String> {
        match self.panel {
            Panel::Recognition => self.recognition(ui, status, directory)?,
            Panel::Timing | Panel::AdjustDelay | Panel::ScaleDelay => self.timing(ui)?,
            Panel::Draw | Panel::Layer if !self.animated => {
                if self.canvas.tool != Icon::Text && self.canvas.active.is_none() {
                    ui.strong(tr!(image_size));
                    ui.add_enabled_ui(!self.canvas.has_draft(), |ui| {
                        self.resize_fields(ui)?;
                        self.transform_buttons(ui)
                    })
                    .inner?;
                    ui.separator();
                    if matches!(self.canvas.tool, Icon::Pan | Icon::Image)
                        && self.canvas.still.ink.is_none()
                    {
                        let previous = self.canvas.color;
                        ui.horizontal(|ui| {
                            ui.strong(tr!(color));
                            ui.color_edit_button_srgba_unmultiplied(&mut self.canvas.color);
                        });
                        ui.horizontal(|ui| Self::swatches(ui, &mut self.canvas.color));
                        if self.canvas.color != previous && self.canvas.tool == Icon::Pan {
                            self.canvas.select_tool(Icon::Brush);
                        }
                        ui.separator();
                    }
                }
                ui.strong(tr!(objects));
                self.layers(ui)?;
            }
            Panel::Draw => {
                if matches!(self.canvas.tool, Icon::Mosaic | Icon::Blur) {
                    ui.add(Slider::new(&mut self.canvas.block, 1..=100).text(
                        if self.canvas.tool == Icon::Blur {
                            tr!(radius)
                        } else {
                            tr!(block_size)
                        },
                    ));
                } else {
                    ui.color_edit_button_srgba_unmultiplied(&mut self.canvas.color);
                    ui.add(Slider::new(&mut self.canvas.width, 1.0..=96.).text(tr!(width)));
                }
            }
            Panel::Layer => self.layers(ui)?,
            Panel::Resize => self.resize_fields(ui)?,
            Panel::Crop => self.crop(ui)?,
            Panel::Effects => self.effects(ui)?,
            Panel::Export => {
                if output.panel(ui, self.animated, status) && output.save(self, directory, ui) {
                    *status = tr!(editor_export_in_progress).into();
                }
            }
        }
        Ok(())
    }
    fn resize_fields(&mut self, ui: &mut Ui) -> Result<(), String> {
        let g = self.doc.geometry;
        size_fields(
            ui,
            &mut self.resize,
            self.lock_ratio.then_some(g.width as f32 / g.height as f32),
        );
        let apply = ui
            .horizontal(|ui| {
                ui.checkbox(&mut self.lock_ratio, tr!(keep_aspect_ratio));
                ui.add_enabled(self.resize != [g.width, g.height], Button::new(tr!(apply)))
                    .clicked()
            })
            .inner;
        if apply {
            self.transformed(&TransformOptions {
                width: Some(self.resize[0]),
                height: Some(self.resize[1]),
                ..Default::default()
            })?;
        }
        Ok(())
    }

    fn timing(&mut self, ui: &mut Ui) -> Result<(), String> {
        let selected = self.timeline.selected.len();
        self.timeline.refresh_times(&self.doc);
        let duration = self.timeline.duration() as f64;
        ui.horizontal(|ui| {
            ui.strong(tr!(animation_selected_frame_count, selected));
            ui.separator();
            let seconds = duration / 1000.;
            ui.label(tr!(animation_total_duration, seconds));
        });
        let button_width = ui.available_width() - ui.spacing().item_spacing.x - 94.;
        let (input, label) = match self.panel {
            Panel::AdjustDelay => (
                DragValue::new(&mut self.timeline.shift_ms)
                    .suffix(" ms")
                    .range(-86_400_000..=86_400_000),
                tr!(adjust_duration),
            ),
            Panel::ScaleDelay => (
                DragValue::new(&mut self.timeline.scale_percent)
                    .suffix("%")
                    .range(1..=10_000),
                tr!(scale_duration),
            ),
            _ => (
                DragValue::new(&mut self.delay)
                    .suffix(" ms")
                    .range(1..=86_400_000),
                tr!(set_duration),
            ),
        };
        let (focus, apply) = ui
            .horizontal(|ui| {
                let value = ui.add_sized([94., 28.], input);
                let apply = ui
                    .add_sized([button_width, 28.], Button::new(label))
                    .on_hover_text(tr!(apply_to_selected_frames))
                    .clicked();
                (value.changed() || value.gained_focus(), apply)
            })
            .inner;
        if focus || apply {
            self.timeline.stop();
        }
        if apply {
            let selected: Vec<_> = self.timeline.selected.iter().copied().collect();
            match self.panel {
                Panel::AdjustDelay => {
                    self.doc
                        .adjust_delays(&selected, 100, self.timeline.shift_ms)
                }
                Panel::ScaleDelay => {
                    self.doc
                        .adjust_delays(&selected, self.timeline.scale_percent, 0)
                }
                _ => self.doc.set_delay(&selected, self.delay),
            }
            .map_err(message)?;
            self.delay = self.doc.frames[self.timeline.current].delay_ms;
        }
        if self.panel != Panel::Timing {
            return Ok(());
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.add_sized([94., 28.], DragValue::new(&mut self.loops))
                .on_hover_text(tr!(animation_infinite_loop_hint));
            if ui
                .add_sized([button_width, 28.], Button::new(tr!(set_loops)))
                .clicked()
            {
                self.doc.set_iterations(self.loops);
            }
        });
        ui.separator();
        let width = ui.available_width();
        if ui
            .add_enabled(
                !self.doc.frames[self.timeline.current].hold,
                Button::new(tr!(mark_as_still_frame)).min_size(vec2(width, 28.)),
            )
            .clicked()
        {
            self.timeline.stop();
            self.doc
                .pause_frame(self.timeline.current)
                .map_err(message)?;
        }
        if ui
            .add_enabled(
                self.timeline.has_still,
                Button::new(tr!(animation_double_still_frame_duration)).min_size(vec2(width, 28.)),
            )
            .clicked()
        {
            self.timeline.stop();
            self.doc.extend_static_frames();
            self.delay = self.doc.frames[self.timeline.current].delay_ms;
        }
        Ok(())
    }
    fn layers(&mut self, ui: &mut Ui) -> Result<(), String> {
        if !self.canvas.layers.is_empty() || (!self.animated && self.canvas.has_ink()) {
            ScrollArea::vertical()
                .id_salt("editor-layers")
                .animated(false)
                .max_height(if self.animated || self.canvas.active.is_some() {
                    100.
                } else {
                    190.
                })
                .show(ui, |ui| {
                    for i in (0..self.canvas.layers.len()).rev() {
                        let layer = &self.canvas.layers[i];
                        let name = if let Some(text) = &layer.text {
                            let line = text.lines().next().unwrap_or("");
                            tr!(editor_text_layer_label, line)
                        } else {
                            tr!(
                                editor_image_layer_details,
                                i + 1,
                                layer.image.width(),
                                layer.image.height()
                            )
                        };
                        let button =
                            Button::selectable(self.canvas.active == Some(i), name).truncate();
                        if ui.add_sized([ui.available_width(), 27.], button).clicked() {
                            self.canvas.pick_layer(i);
                            self.panel = Panel::Layer;
                        }
                    }
                    if !self.animated {
                        self.canvas.ink_list(ui);
                    }
                });
            ui.separator();
            self.canvas.ink_actions(ui);
        } else if self.canvas.tool != Icon::Text {
            if Icon::Image.button(ui, tr!(editor_add_image_dialog)) {
                self.add_image()?;
            }
            if Icon::Text.button(ui, tr!(add_text)) {
                self.canvas.select_tool(Icon::Text);
                self.panel = Panel::Layer;
            }
            return Ok(());
        }
        let mut update = false;
        if let Some(i) = self.canvas.active {
            let layer = &self.canvas.layers[i];
            let mut opacity = layer.opacity;
            let mut origin = layer.origin;
            update = layer.text.is_some();
            let mut percent = f32::from(opacity) * 100. / 255.;
            if ui
                .add(
                    Slider::new(&mut percent, 0.0..=100.)
                        .suffix("%")
                        .max_decimals(1)
                        .text(tr!(opacity)),
                )
                .changed()
            {
                opacity = (percent * 255. / 100.).round() as u8;
            }
            ui.horizontal(|ui| {
                let size = vec2(
                    (ui.available_width() - ui.spacing().item_spacing.x) / 2.,
                    28.,
                );
                ui.add_sized(
                    size,
                    DragValue::new(&mut origin.x).prefix("X ").max_decimals(0),
                );
                ui.add_sized(
                    size,
                    DragValue::new(&mut origin.y).prefix("Y ").max_decimals(0),
                );
            });
            if opacity != layer.opacity || origin != layer.origin {
                if !self.canvas.adjusting_layer {
                    self.canvas.remember_layers();
                }
                self.canvas.adjusting_layer = true;
                self.canvas.layers[i].opacity = opacity;
                self.canvas.layers[i].origin = origin;
            }
            if !ui.input(|i| i.pointer.primary_down()) {
                self.canvas.adjusting_layer = false;
            }
            if !update {
                let layer = &mut self.canvas.layers[i];
                let ratio = layer.image.width() as f32 / layer.image.height() as f32;
                size_fields(ui, &mut layer.size, self.lock_ratio.then_some(ratio));
                ui.checkbox(&mut self.lock_ratio, tr!(keep_aspect_ratio));
                if ui.button(tr!(resize_image)).clicked() {
                    let [w, h] = layer.size;
                    if w as u64 * h as u64 > 64 * 1024 * 1024 {
                        return Err(tr!(editor_image_too_large).into());
                    }
                    let scaled = image::imageops::resize(
                        layer.image.as_ref(),
                        w,
                        h,
                        image::imageops::FilterType::Lanczos3,
                    );
                    self.canvas.replace_layer_image(i, scaled);
                }
            }
            ui.horizontal(|ui| {
                let size = vec2(
                    (ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3.,
                    28.,
                );
                if ui
                    .add_enabled(
                        i + 1 < self.canvas.layers.len(),
                        Button::new(tr!(front)).min_size(size),
                    )
                    .on_hover_text(tr!(bring_to_front))
                    .clicked()
                {
                    self.canvas.remember_layers();
                    let layer = self.canvas.layers.remove(i);
                    self.canvas.layers.push(layer);
                    self.canvas.active = Some(self.canvas.layers.len() - 1);
                }
                if ui
                    .add_enabled(i > 0, Button::new(tr!(back)).min_size(size))
                    .on_hover_text(tr!(send_to_back))
                    .clicked()
                {
                    self.canvas.remember_layers();
                    let layer = self.canvas.layers.remove(i);
                    self.canvas.layers.insert(0, layer);
                    self.canvas.active = Some(0);
                }
                if ui
                    .add_sized(size, Button::new(tr!(delete)))
                    .on_hover_text(tr!(delete_layer))
                    .clicked()
                {
                    self.canvas.delete_layer();
                }
            });
        }
        if self.canvas.tool != Icon::Text && !update {
            return Ok(());
        }
        if update {
            ui.separator();
        }
        ui.add(
            TextEdit::multiline(&mut self.canvas.text)
                .desired_width(ui.available_width())
                .desired_rows(3)
                .hint_text(tr!(enter_text)),
        )
        .on_hover_text(tr!(editor_place_text_hint));
        let style = &mut self.canvas.style;
        ui.add(
            TextEdit::singleline(&mut style.family)
                .desired_width(ui.available_width())
                .hint_text(tr!(editor_font_family_placeholder)),
        );
        ui.horizontal(|ui| {
            ui.color_edit_button_srgba_unmultiplied(&mut style.color);
            ui.checkbox(&mut style.bold, tr!(bold));
            ui.checkbox(&mut style.italic, tr!(italic));
        });
        ui.add(Slider::new(&mut style.size, 6.0..=256.).text(tr!(font_size)));
        ui.horizontal(|ui| -> Result<(), String> {
            let width = if update {
                (ui.available_width() - ui.spacing().item_spacing.x) / 2.
            } else {
                ui.available_width()
            };
            if update
                && ui
                    .add_sized([width, 28.], Button::new(tr!(update_text)))
                    .clicked()
            {
                self.canvas.add_text(egui::Pos2::ZERO, true)?;
            }
            if ui
                .add_sized([width, 28.], Button::new(tr!(insert_text)))
                .clicked()
            {
                self.canvas.add_text(pos2(0., 0.), false)?;
            }
            Ok(())
        })
        .inner
    }
    fn crop(&mut self, ui: &mut Ui) -> Result<(), String> {
        let tool = self.canvas.tool;
        let Some(selection) = &mut self.canvas.selection else {
            ui.label(tr!(editor_drag_selection_hint));
            return Ok(());
        };
        let g = self.doc.geometry;
        let mut x = selection.min.x as u32;
        let mut y = selection.min.y as u32;
        let mut w = selection.width() as u32;
        let mut h = selection.height() as u32;
        let field = vec2(
            (ui.available_width() - ui.spacing().item_spacing.x) / 2.,
            28.,
        );
        if tool != Icon::Rows {
            ui.horizontal(|ui| {
                ui.add_sized(
                    field,
                    DragValue::new(&mut x).range(0..=g.width - 1).prefix("X "),
                );
                ui.add_sized(
                    field,
                    DragValue::new(&mut w)
                        .range(1..=g.width - x)
                        .prefix(tr!(width_prefix)),
                );
            });
        }
        if tool != Icon::Columns {
            ui.horizontal(|ui| {
                ui.add_sized(
                    field,
                    DragValue::new(&mut y).range(0..=g.height - 1).prefix("Y "),
                );
                ui.add_sized(
                    field,
                    DragValue::new(&mut h)
                        .range(1..=g.height - y)
                        .prefix(tr!(height_prefix)),
                );
            });
        }
        *selection =
            egui::Rect::from_min_size(pos2(x as f32, y as f32), egui::vec2(w as f32, h as f32));
        if self.animated && ui.button(tr!(crop_all_frames)).clicked() {
            self.apply_crop()?;
        }
        Ok(())
    }

    pub(super) fn apply_crop(&mut self) -> Result<(), String> {
        let Some(selection) = self.canvas.selection else {
            return Ok(());
        };
        let (x, y) = (selection.left() as u32, selection.top() as u32);
        let (w, h) = (selection.width() as u32, selection.height() as u32);
        let tool = self.canvas.tool;
        if matches!(tool, Icon::Rows | Icon::Columns) {
            let (start, len) = if tool == Icon::Rows { (y, h) } else { (x, w) };
            self.doc
                .remove_strip(tool == Icon::Rows, start, start + len)
                .map_err(message)?;
            self.resize = [self.doc.geometry.width, self.doc.geometry.height];
            self.canvas.clear_selection();
            self.canvas.fit();
        } else {
            self.transformed(&TransformOptions {
                crop_x: Some(x),
                crop_y: Some(y),
                crop_width: Some(w),
                crop_height: Some(h),
                ..Default::default()
            })?;
        }
        Ok(())
    }
    fn effects(&mut self, ui: &mut Ui) -> Result<(), String> {
        if self.canvas.selection.is_some() {
            if ui.button(tr!(clear_selection)).clicked() {
                self.canvas.clear_selection();
            }
        }
        ui.add(Slider::new(&mut self.amount, 0.0..=1.).text(tr!(strength)));
        let mut chosen = None;
        let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
        ui.add(Slider::new(&mut self.canvas.block, 1..=100).text(tr!(radius)));
        for row in [
            [
                (PixelEffectKind::Mosaic, tr!(mosaic)),
                (PixelEffectKind::Blur, tr!(blur)),
            ],
            [
                (PixelEffectKind::Invert, tr!(invert)),
                (PixelEffectKind::Grayscale, tr!(grayscale)),
            ],
        ] {
            ui.horizontal(|ui| {
                for (kind, label) in row {
                    if ui.add_sized([width, 28.], Button::new(label)).clicked() {
                        chosen = Some(kind);
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            ui.color_edit_button_srgba_unmultiplied(&mut self.canvas.color);
            if ui
                .add_sized(
                    [ui.available_width(), 28.],
                    Button::new(tr!(fill_with_color)),
                )
                .clicked()
            {
                chosen = Some(PixelEffectKind::Fill);
            }
        });
        ui.separator();
        ui.add(Slider::new(&mut self.brightness, -1.0..=1.).text(tr!(brightness)));
        ui.add(Slider::new(&mut self.contrast, 0.0..=4.).text(tr!(contrast)));
        if ui
            .add_sized(
                [ui.available_width(), 28.],
                Button::new(tr!(editor_apply_brightness_contrast)),
            )
            .clicked()
        {
            chosen = Some(PixelEffectKind::BrightnessContrast);
        }
        if let Some(kind) = chosen {
            self.timeline.stop();
            let mut effect = PixelEffect {
                kind,
                amount: self.amount,
                brightness: self.brightness,
                contrast: self.contrast,
                color: u32::from_le_bytes(self.canvas.color),
                block_size: self.canvas.block,
                radius: self.canvas.block,
                ..Default::default()
            };
            if let Some(r) = self.canvas.selection {
                effect.x = r.left() as u32;
                effect.y = r.top() as u32;
                effect.width = r.width() as u32;
                effect.height = r.height() as u32;
            }
            let indices: Vec<_> = self.timeline.selected.iter().copied().collect();
            self.doc
                .apply_effects(&indices, &[effect])
                .map_err(message)?;
        }
        Ok(())
    }
}
