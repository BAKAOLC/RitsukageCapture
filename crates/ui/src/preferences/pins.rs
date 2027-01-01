use super::*;
use ritsukage_settings_core::pins::*;

fn bit(ui: &mut Ui, mask: &mut u8, value: u8, label: &str) {
    let mut enabled = *mask & value != 0;
    if ui.checkbox(&mut enabled, label).changed() {
        *mask ^= value;
    }
}
fn percent(ui: &mut Ui, label: RichText, value: &mut f32, min: f32, max: f32) {
    field_row(ui, label, |ui| {
        let mut percent = *value * 100.;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let fine = min < 1.;
            if ui
                .add_sized(
                    [104., 28.],
                    egui::DragValue::new(&mut percent)
                        .range(min..=max)
                        .speed(if fine { 0.1 } else { 1. })
                        .fixed_decimals(usize::from(fine)),
                )
                .changed()
            {
                *value = percent / 100.;
            }
        });
    });
}
fn option(ui: &mut Ui, label: RichText, value: &mut u8, labels: &[&str]) {
    let id = label.text().to_owned();
    field_row(ui, label, |ui| {
        let options: Vec<_> = labels
            .iter()
            .enumerate()
            .map(|(idx, s)| (idx as u8, *s))
            .collect();
        choice(ui, &id, value, &options);
    });
}
impl CaptureApp {
    pub(super) fn reset_pins_preferences(&mut self) {
        let old = std::mem::take(&mut self.settings.pins);
        self.settings.pins.groups = old.groups;
        self.settings.pins.active_group = old.active_group;
    }
    pub(super) fn pins_preferences(&mut self, ui: &mut Ui) {
        let p = &mut self.settings.pins;
        let d = PinsSettings::default();
        let normal = self.settings.system.normal_weight;
        macro_rules! check {
            ($ui:expr,$field:ident,$label:expr) => {{
                let label = text_setting($label, p.$field != d.$field, normal);
                $ui.checkbox(&mut p.$field, label);
            }};
        }
        let kinds = [
            (IMAGES, tr!(images)),
            (TEXT, tr!(text)),
            (FILES, tr!(files)),
            (COLOR, tr!(colors)),
            (FORMULA, tr!(latex_formulas)),
        ];
        card(ui, |ui| {
            check!(ui, restore_on_start, tr!(pin_restore_on_startup));
            field_row(
                ui,
                text_setting(
                    tr!(supported_pin_types),
                    p.supported_content_kinds != d.supported_content_kinds,
                    normal,
                ),
                |ui| {
                    let names = kinds
                        .iter()
                        .filter_map(|(bit, name)| {
                            (p.supported_content_kinds & bit != 0).then_some(*name)
                        })
                        .collect::<Vec<_>>()
                        .join("; ");
                    dropdown("pin-kinds")
                        .width(ui.available_width())
                        .truncate()
                        .selected_text(if names.is_empty() { tr!(none) } else { &names })
                        .show_ui(ui, |ui| {
                            for (mask, name) in kinds {
                                bit(ui, &mut p.supported_content_kinds, mask, name);
                            }
                        })
                        .response
                        .on_hover_text(names);
                },
            );
        });
        section(ui, tr!(display), |ui| {
            option(
                ui,
                text_setting(
                    tr!(pin_display_position),
                    p.display_position != d.display_position,
                    normal,
                ),
                &mut p.display_position,
                &[
                    tr!(screenshot_location),
                    tr!(mouse_location),
                    tr!(primary_screen_center),
                    tr!(mouse_screen_center),
                ],
            );
            check!(ui, show_window_shadow, tr!(show_window_shadow));
            check!(ui, topmost, tr!(new_pins_stay_on_top));
            check!(ui, auto_fit, tr!(fit_large_images_to_screen));
            check!(
                ui,
                show_taskbar_when_not_topmost,
                tr!(pin_show_taskbar_icon_when_not_topmost)
            );
            percent(
                ui,
                text_setting(
                    tr!(pin_default_opacity_percent),
                    p.opacity != d.opacity,
                    normal,
                ),
                &mut p.opacity,
                10.,
                100.,
            );
            option(
                ui,
                text_setting(
                    tr!(title_position),
                    p.title_position != d.title_position,
                    normal,
                ),
                &mut p.title_position,
                &[tr!(bottom_center), tr!(top_center)],
            );
            field_row(
                ui,
                text_setting(
                    tr!(pin_max_window_edge_px),
                    p.maximum_window_size != d.maximum_window_size,
                    normal,
                ),
                |ui| {
                    number(ui, &mut p.maximum_window_size, 100..=100000, "");
                },
            );
        });
        section(ui, tr!(interaction), |ui| {
            option(
                ui,
                text_setting(
                    tr!(pin_source_after_replacement),
                    p.replacement_action != d.replacement_action,
                    normal,
                ),
                &mut p.replacement_action,
                &[
                    tr!(no_operation),
                    tr!(close_source_pin),
                    tr!(destroy_source_pin),
                ],
            );
            check!(ui, selectable_text, tr!(pin_text_selectable_by_default));
            check!(ui, resize_from_border, tr!(resize_from_image_edges));
            check!(ui, show_lock_indicator, tr!(show_lock_indicator));
            field_row(
                ui,
                text_setting(
                    tr!(pin_disable_while_locked),
                    p.lock_restrictions != d.lock_restrictions,
                    normal,
                ),
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for (mask, label) in [
                            (LOCK_MOVE, tr!(move_item)),
                            (LOCK_POINTER_CLOSE, tr!(mouse_close)),
                            (LOCK_KEY_CLOSE, tr!(keyboard_close)),
                            (LOCK_DROP, tr!(incoming_drag_and_drop)),
                        ] {
                            bit(ui, &mut p.lock_restrictions, mask, label);
                        }
                    });
                },
            );
            check!(ui, show_menu_shortcuts, tr!(show_menu_shortcuts));
            check!(ui, hide_others_on_shake, tr!(pin_shake_to_toggle_others));
            check!(
                ui,
                keep_others_hidden_on_new_pin,
                tr!(pin_keep_others_hidden_on_create)
            );
            check!(ui, activate_on_new_pin, tr!(activate_new_pins));
            check!(ui, flash_on_new_pin, tr!(flash_new_pins));
            check!(ui, flash_after_group_switch, tr!(pin_flash_on_group_switch));
            check!(
                ui,
                translucent_on_attention,
                tr!(pin_translucent_while_flashing)
            );
            option(
                ui,
                text_setting(
                    tr!(copy_and_save_content),
                    p.output_content != d.output_content,
                    normal,
                ),
                &mut p.output_content,
                &[tr!(current_image), tr!(original_image)],
            );
            check!(
                ui,
                thumbnail_wheel_zoom,
                tr!(pin_thumbnail_allow_wheel_zoom)
            );
            check!(
                ui,
                thumbnail_selectable_text,
                tr!(pin_thumbnail_allow_text_selection)
            );
            field_row(
                ui,
                text_setting(
                    tr!(pin_quick_thumbnail_size_px),
                    p.quick_thumbnail_width != d.quick_thumbnail_width
                        || p.quick_thumbnail_height != d.quick_thumbnail_height,
                    normal,
                ),
                |ui| {
                    let width = ((ui.available_width() - 28.) * 0.5).min(104.);
                    for (index, slot) in
                        [&mut p.quick_thumbnail_width, &mut p.quick_thumbnail_height]
                            .into_iter()
                            .enumerate()
                    {
                        if index == 1 {
                            ui.label("×");
                        }
                        let mut value = slot.unwrap_or(160);
                        if ui
                            .add_sized(
                                [width, 28.],
                                egui::DragValue::new(&mut value).range(1..=i32::MAX as u32),
                            )
                            .changed()
                        {
                            *slot = Some(value);
                        }
                    }
                },
            );
        });
        section(ui, tr!(zoom_and_opacity), |ui| {
            percent(
                ui,
                text_setting(
                    tr!(pin_zoom_step_percent),
                    p.zoom_step != d.zoom_step,
                    normal,
                ),
                &mut p.zoom_step,
                1.,
                100.,
            );
            percent(
                ui,
                text_setting(
                    tr!(pin_fine_zoom_step_percent),
                    p.fine_zoom_step != d.fine_zoom_step,
                    normal,
                ),
                &mut p.fine_zoom_step,
                0.1,
                10.,
            );
            percent(
                ui,
                text_setting(
                    tr!(pin_opacity_step_percent),
                    p.opacity_step != d.opacity_step,
                    normal,
                ),
                &mut p.opacity_step,
                1.,
                50.,
            );
            percent(
                ui,
                text_setting(
                    tr!(pin_click_through_opacity_limit_percent),
                    p.mouse_through_opacity != d.mouse_through_opacity,
                    normal,
                ),
                &mut p.mouse_through_opacity,
                15.,
                100.,
            );
            check!(
                ui,
                show_mouse_through_toolbar,
                tr!(pin_click_through_show_toolbar)
            );
            let anchors = [tr!(top_left), tr!(pointer), tr!(center)];
            option(
                ui,
                text_setting(
                    tr!(wheel_zoom_anchor),
                    p.wheel_zoom_anchor != d.wheel_zoom_anchor,
                    normal,
                ),
                &mut p.wheel_zoom_anchor,
                &anchors,
            );
            option(
                ui,
                text_setting(
                    tr!(reset_zoom_anchor),
                    p.reset_zoom_anchor != d.reset_zoom_anchor,
                    normal,
                ),
                &mut p.reset_zoom_anchor,
                &anchors,
            );
        });
        section(ui, tr!(history), |ui| {
            field_row(
                ui,
                text_setting(
                    tr!(retained_closed_images),
                    p.history_limit != d.history_limit,
                    normal,
                ),
                |ui| {
                    number(ui, &mut p.history_limit, 0..=i32::MAX as usize, "");
                },
            );
            option(
                ui,
                text_setting(
                    tr!(duplicate_image),
                    p.duplicate_behavior != d.duplicate_behavior,
                    normal,
                ),
                &mut p.duplicate_behavior,
                &[
                    tr!(show_existing_image),
                    tr!(ignore),
                    tr!(restore_last_closed_image),
                    tr!(create_another_image),
                ],
            );
            option(
                ui,
                text_setting(
                    tr!(restore_order),
                    p.restore_order != d.restore_order,
                    normal,
                ),
                &mut p.restore_order,
                &[tr!(most_recently_closed), tr!(most_recently_created)],
            );
        });
        section(ui, tr!(image), |ui| {
            check!(ui, smooth_scaling, tr!(smooth_zoom));
            option(
                ui,
                text_setting(
                    tr!(pin_transparent_layer_handling),
                    p.transparent_layer != d.transparent_layer,
                    normal,
                ),
                &mut p.transparent_layer,
                &[tr!(ignore_mouse), tr!(accept_mouse), tr!(checkerboard)],
            );
            check!(ui, show_text_popup_menu, tr!(show_text_menu));
            field_row(
                ui,
                text_setting(
                    tr!(text_highlight_colors),
                    p.text_highlight_colors != d.text_highlight_colors,
                    normal,
                ),
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let mut remove = None;
                        let can_remove = p.text_highlight_colors.len() > 1;
                        for (index, color) in p.text_highlight_colors.iter_mut().enumerate() {
                            ui.push_id(index, |ui| {
                                let [a, r, g, b] = color.to_be_bytes();
                                let mut rgba = [r, g, b, a];
                                let response = ui.color_edit_button_srgba_unmultiplied(&mut rgba);
                                if response.changed() {
                                    let [r, g, b, a] = rgba;
                                    *color = u32::from_be_bytes([a, r, g, b]);
                                }
                                response.context_menu(|ui| {
                                    if ui
                                        .add_enabled(
                                            can_remove,
                                            egui::Button::new(tr!(remove_item)),
                                        )
                                        .clicked()
                                    {
                                        remove = Some(index);
                                        ui.close();
                                    }
                                });
                            });
                        }
                        if let Some(i) = remove {
                            p.text_highlight_colors.remove(i);
                        }
                        if ui.small_button("+").on_hover_text(tr!(add_color)).clicked() {
                            p.text_highlight_colors.push(0xffffea00);
                        }
                    });
                },
            );
        });
        section(ui, tr!(text), |ui| {
            check!(ui, confirm_long_text_paste, tr!(pin_confirm_long_text));
        });
    }
}
