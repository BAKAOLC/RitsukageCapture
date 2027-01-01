use super::*;
use ritsukage_settings_core::AnnotationSettings;

pub(super) fn editor<T: Default + Clone + Send + Sync + 'static>(
    ui: &mut Ui,
    key: &'static str,
    button: &str,
    title: &str,
    target: &mut T,
    edit: impl FnOnce(&mut Ui, &mut T) -> bool,
) {
    let id = egui::Id::unique(key);
    if ui.button(button).clicked() {
        ui.ctx().data_mut(|d| d.insert_temp(id, target.clone()));
    }
    let Some(mut draft) = ui.ctx().data_mut(|d| d.remove_temp::<T>(id)) else {
        return;
    };
    let mut apply = false;
    let mut cancel = false;
    let response = egui::Modal::new(id).show(ui.ctx(), |ui| {
        ui.set_width((ui.ctx().content_rect().width() - 60.).clamp(260., 480.));
        ui.label(emphasis(title));
        ui.add_space(6.);
        let valid = egui::ScrollArea::vertical()
            .max_height(ui.ctx().content_rect().height() * 0.6)
            .show(ui, |ui| edit(ui, &mut draft))
            .inner;
        ui.add_space(8.);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            apply = ui.add_enabled(valid, Button::new(tr!(ok))).clicked();
            cancel = ui.button(tr!(cancel)).clicked();
        });
    });
    if apply {
        *target = draft;
    } else if !cancel && !response.should_close() {
        ui.ctx().data_mut(|d| d.insert_temp(id, draft));
    }
}

pub(super) fn order_row(ui: &mut Ui, settings: &mut AnnotationSettings, tools: bool, normal: bool) {
    let title = if tools {
        tr!(annotation_customize_buttons)
    } else {
        tr!(customize_action_buttons)
    };
    let changed = crate::selection::palette::customization_changed(settings, tools);
    field_row(ui, text_setting(title, changed, normal), |ui| {
        let open = ui.button(tr!(edit_buttons)).clicked();
        crate::selection::palette::customize_toolbar(ui.ctx(), settings, tools, open);
    });
}

fn palette(ui: &mut Ui, colors: &mut Vec<u32>) {
    editor(
        ui,
        "annotation-palette",
        tr!(edit_palette),
        tr!(edit_palette),
        colors,
        |ui, draft| {
            let mut remove = None;
            let mut swap = None;
            for (i, value) in draft.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    color_field(ui, value);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("×").clicked() {
                            remove = Some(i);
                        }
                        if ui.add_enabled(i > 0, Button::new("↑")).clicked() {
                            swap = Some(i);
                        }
                    });
                });
            }
            if let Some(index) = swap {
                draft.swap(index - 1, index);
            }
            if let Some(index) = remove {
                draft.remove(index);
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(draft.len() < 32, Button::new(tr!(add_color)))
                    .clicked()
                {
                    draft.push(0xffff0000);
                }
                if ui.button(tr!(restore_defaults)).clicked() {
                    *draft = AnnotationSettings::default().color_palette;
                }
            });
            !draft.is_empty()
        },
    );
}

impl CaptureApp {
    pub(super) fn reset_annotation_preferences(&mut self) {
        let annotation = &mut self.settings.annotation;
        let old = std::mem::take(annotation);
        annotation.color = old.color;
        annotation.last_tool = old.last_tool;
        annotation.pinned_last_tool = old.pinned_last_tool;
        annotation.tool_styles = old.tool_styles;
        annotation.action_order = old.action_order;
        annotation.action_visibility = old.action_visibility;
    }
    pub(super) fn annotation_preferences(&mut self, ui: &mut Ui) {
        let normal = self.settings.system.normal_weight;
        let a = &mut self.settings.annotation;
        let d = AnnotationSettings::default();
        macro_rules! check {
            ($ui:expr,$field:ident,$name:expr) => {{
                let title = text_setting($name, a.$field != d.$field, normal);
                $ui.checkbox(&mut a.$field, title);
            }};
        }
        macro_rules! select {
            ($ui:expr,$field:ident,$name:expr,$options:expr) => {{
                field_row(
                    $ui,
                    text_setting($name, a.$field != d.$field, normal),
                    |ui| choice(ui, stringify!($field), &mut a.$field, $options),
                );
            }};
        }
        card(ui, |ui| {
            ui.horizontal(|ui| {
                check!(ui, shared_color, tr!(share_color_across_tools));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    palette(ui, &mut a.color_palette)
                });
            });
            select!(
                ui,
                secondary_editing,
                tr!(edit_existing_annotations),
                &[
                    (0, tr!(disabled)),
                    (1, tr!(enabled)),
                    (2, tr!(completely_disabled)),
                    (4, tr!(text_annotations_only))
                ]
            );
            select!(
                ui,
                quick_settings_enabled,
                tr!(quick_annotation_settings),
                &[(true, tr!(enabled)), (false, tr!(disabled))]
            );
            select!(
                ui,
                pencil_cursor,
                tr!(pencil_cursor),
                &[
                    (0, tr!(crosshair_and_ring)),
                    (1, tr!(crosshair)),
                    (2, tr!(ring))
                ]
            );
            field_row(
                ui,
                text_setting(
                    tr!(maximum_pencil_width),
                    a.maximum_brush_thickness != d.maximum_brush_thickness,
                    normal,
                ),
                |ui| number(ui, &mut a.maximum_brush_thickness, 1.0..=1024.0, ""),
            );
            check!(ui, remember_pinned_tool, tr!(pin_remember_annotation_tool));
            check!(
                ui,
                remember_last_tool,
                tr!(screenshot_remember_annotation_tool)
            );
            check!(ui, limit_to_selection, tr!(annotation_limit_to_selection));
            check!(
                ui,
                disable_wheel_tool_adjustment,
                tr!(annotation_disable_wheel_adjustment)
            );
            field_row(
                ui,
                text_setting(
                    tr!(quick_annotation_margin),
                    a.quick_settings_padding != 0.,
                    normal,
                ),
                |ui| number(ui, &mut a.quick_settings_padding, 0.0..=64.0, ""),
            );
            order_row(ui, a, true, normal);
        });
        section(ui, tr!(geometric_shapes), |ui| {
            select!(
                ui,
                control_point_visibility,
                tr!(control_point_display),
                &[
                    (0, tr!(show_on_hover)),
                    (1, tr!(always_show)),
                    (2, tr!(hidden))
                ]
            );
        });
        section(ui, tr!(numbering), |ui| {
            check!(
                ui,
                renumber_on_delete,
                tr!(annotation_renumber_after_delete)
            );
            check!(ui, number_starts_at_zero, tr!(start_numbering_at_zero));
            check!(ui, global_number_counter, tr!(annotation_global_counter));
            field_row(
                ui,
                text_setting(
                    tr!(serial_foreground_color),
                    !a.number_foreground_uses_default,
                    normal,
                ),
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.radio_value(
                            &mut a.number_foreground_uses_default,
                            true,
                            tr!(default_color),
                        );
                        ui.radio_value(&mut a.number_foreground_uses_default, false, "");
                        let mut color = a.number_foreground_color.unwrap_or(0xffffffff);
                        ui.add_enabled_ui(!a.number_foreground_uses_default, |ui| {
                            color_field(ui, &mut color);
                        });
                        if !a.number_foreground_uses_default {
                            a.number_foreground_color = Some(color);
                        }
                    });
                },
            );
            let sizes = [(0, tr!(large)), (1, tr!(medium)), (2, tr!(small))];
            select!(ui, number_text_size, tr!(serial_text_size), &sizes);
            select!(ui, number_arrow_size, tr!(serial_arrow_size), &sizes);
        });
        section(ui, tr!(pencil), |ui| {
            select!(
                ui,
                pencil_shift_mode,
                tr!(pencil_shift_mode),
                &[
                    (0, tr!(free_angle_straight_line)),
                    (1, tr!(pencil_snap_45_degrees)),
                    (2, tr!(pencil_snap_30_degrees)),
                    (3, tr!(pencil_snap_15_degrees)),
                    (4, tr!(pencil_snap_10_degrees)),
                    (5, tr!(pencil_snap_5_degrees))
                ]
            );
            check!(ui, smooth_brush, tr!(smooth_strokes));
        });
        section(ui, tr!(polyline), |ui| {
            select!(
                ui,
                polyline_join,
                tr!(polyline_join_style),
                &[(2, tr!(round)), (0, tr!(bevel)), (1, tr!(miter))]
            );
            select!(
                ui,
                polyline_cap,
                tr!(polyline_end_cap),
                &[
                    (1, tr!(round_cap)),
                    (0, tr!(flat_cap)),
                    (2, tr!(square_cap))
                ]
            );
        });
        section(ui, tr!(arrow), |ui| {
            for (field, title) in [
                (
                    &mut a.arrow_double_click_comment_enabled,
                    tr!(arrow_disable_double_click_comments),
                ),
                (
                    &mut a.arrow_curve_control_points,
                    tr!(arrow_hide_curve_handles),
                ),
            ] {
                let mut checked = !*field;
                if ui
                    .checkbox(&mut checked, text_setting(title, !*field, normal))
                    .changed()
                {
                    *field = !checked;
                }
            }
        });
        section(ui, tr!(text), |ui| {
            select!(
                ui,
                text_wrap_mode,
                tr!(text_wrapping_mode),
                &[
                    (0, tr!(text_wrap_words_or_characters)),
                    (1, tr!(no_automatic_wrapping))
                ]
            );
        });
        section(ui, tr!(drawing_eraser), |ui| {
            check!(
                ui,
                eraser_secondary_editing_enabled,
                tr!(eraser_editable_strokes)
            );
        });
        section(ui, tr!(auto_mosaic), |ui| {
            check!(
                ui,
                auto_select_privacy_mosaic,
                tr!(privacy_auto_select_candidates)
            );
        });
        section(ui, tr!(watermark), |ui| {
            check!(ui, auto_add_watermark, tr!(screenshot_auto_apply_watermark));
            if a.auto_add_watermark {
                let style = a.tool_styles.entry("Watermark".into()).or_default();
                let mut text = style.properties["WatermarkText"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut text)
                            .desired_width(f32::INFINITY)
                            .hint_text(tr!(input_watermark)),
                    )
                    .changed()
                {
                    style.properties["WatermarkText"] = text.into();
                }
            }
        });
    }
}
