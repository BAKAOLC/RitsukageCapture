use super::*;
use ritsukage_settings_core::{capture::ColorFormat, CaptureSettings};

fn checklist(ui: &mut Ui, title: RichText, key: &str, fields: &mut [(&mut bool, &str)]) {
    let summary = fields
        .iter()
        .filter(|(checked, _)| **checked)
        .map(|(_, name)| *name)
        .collect::<Vec<_>>()
        .join(" · ");
    field_row(ui, title, |ui| {
        dropdown(key)
            .width(ui.available_width())
            .truncate()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .selected_text(if summary.is_empty() {
                tr!(none)
            } else {
                &summary
            })
            .show_ui(ui, |ui| {
                for (field, label) in fields {
                    ui.checkbox(*field, *label);
                }
            })
            .response
            .on_hover_text(summary);
    });
}

fn flags<const N: usize>(
    ui: &mut Ui,
    title: RichText,
    key: &str,
    mask: &mut u8,
    options: [(u8, &str); N],
) {
    let mut selected = options.map(|(bit, _)| *mask & bit != 0);
    let mut fields = selected
        .iter_mut()
        .zip(options.map(|(_, name)| name))
        .collect::<Vec<_>>();
    checklist(ui, title, key, &mut fields);
    *mask = selected.into_iter().zip(options).fold(
        0,
        |m, (enabled, (bit, _))| if enabled { m | bit } else { m },
    );
}

mod colors;
use colors::format_editor;

impl CaptureApp {
    pub(super) fn reset_capture_preferences(&mut self) {
        self.settings.capture = CaptureSettings::default();
        self.settings.capture_delay = 0;
        self.settings.annotation.action_order.clear();
        self.settings.annotation.action_visibility =
            ritsukage_settings_core::annotation::DEFAULT_VISIBILITY;
        self.reset_capture_storage();
    }
    pub(super) fn capture_preferences(&mut self, ui: &mut Ui) {
        let d = CaptureSettings::default();
        let normal = self.settings.system.normal_weight;
        macro_rules! switch {
            ($ui:expr,$c:ident,$field:ident,$label:expr) => {{
                let title = text_setting($label, $c.$field != d.$field, normal);
                field_row($ui, title, |ui| ui.checkbox(&mut $c.$field, ""));
            }};
        }
        macro_rules! select {
            ($ui:expr,$c:ident,$field:ident,$label:expr,$options:expr) => {{
                let title = text_setting($label, $c.$field != d.$field, normal);
                field_row($ui, title, |ui| {
                    choice(ui, stringify!($field), &mut $c.$field, $options)
                });
            }};
        }
        macro_rules! count {
            ($ui:expr,$c:ident,$field:ident,$label:expr,$range:expr) => {{
                let title = text_setting($label, $c.$field != d.$field, normal);
                field_row($ui, title, |ui| number(ui, &mut $c.$field, $range, ""));
            }};
        }
        card(ui, |ui| {
            let c = &mut self.settings.capture;
            select!(
                ui,
                c,
                detection_mode,
                tr!(ui_detection),
                &[
                    (0, tr!(no_detection)),
                    (1, tr!(windows_only)),
                    (2, tr!(detect_controls))
                ]
            );
            count!(
                ui,
                c,
                element_margin,
                tr!(element_detection_margin_px),
                0..=999
            );
            select!(
                ui,
                c,
                snapping_mode,
                tr!(snap_to),
                &[
                    (0, tr!(none_off)),
                    (1, tr!(horizontal_edges)),
                    (2, tr!(vertical_edges)),
                    (3, tr!(selection_horizontal_and_vertical_edges))
                ]
            );
            count!(
                ui,
                c,
                snap_radius,
                tr!(selection_edge_snap_distance_px),
                0..=50
            );
            count!(ui, c, edge_threshold, tr!(edge_contrast_threshold), 1..=765);
            select!(
                ui,
                c,
                selection_hints,
                tr!(selection_hints),
                &[(0, tr!(full)), (1, tr!(compact)), (2, tr!(hidden))]
            );
            switch!(
                ui,
                c,
                expand_on_outside_click,
                tr!(selection_expand_on_outside_click)
            );
            select!(
                ui,
                c,
                cursor_policy,
                tr!(screenshot_show_cursor_toggle_hint),
                &[(1, tr!(shown_by_default)), (0, tr!(hidden_by_default))]
            );
            select!(
                ui,
                c,
                auxiliary_policy,
                tr!(show_guides),
                &[
                    (0, tr!(do_not_show)),
                    (1, tr!(show_while_holding_alt)),
                    (2, tr!(always_show))
                ]
            );
            let changed = !c.guide_cursor
                || !c.guide_selection_center
                || !c.guide_selection_border
                || !c.guide_magnifier
                || c.guide_thirds
                || !c.guide_measurements;
            checklist(
                ui,
                text_setting(tr!(guides), changed, normal),
                "guides",
                &mut [
                    (&mut c.guide_cursor, tr!(cursor_guides)),
                    (&mut c.guide_selection_center, tr!(selection_center)),
                    (&mut c.guide_selection_border, tr!(selection_border)),
                    (&mut c.guide_magnifier, tr!(magnifier)),
                    (&mut c.guide_thirds, tr!(rule_of_thirds_grid)),
                    (&mut c.guide_measurements, tr!(selection_size_and_distances)),
                ],
            );
            switch!(ui, c, show_information, tr!(show_information));
            switch!(ui, c, show_magnifier, tr!(show_magnifier));
            let changed = !c.magnifier_grid
                || !c.magnifier_crosshair
                || !c.magnifier_center_pixel
                || !c.magnifier_selection_border
                || c.magnifier_selection_handles
                || !c.magnifier_annotations
                || !c.magnifier_annotation_controls
                || !c.magnifier_coordinates;
            checklist(
                ui,
                text_setting(tr!(magnifier_contents), changed, normal),
                "magnifier",
                &mut [
                    (&mut c.magnifier_grid, tr!(grid_lines)),
                    (&mut c.magnifier_crosshair, tr!(crosshair_cursor)),
                    (&mut c.magnifier_center_pixel, tr!(center_pixel)),
                    (&mut c.magnifier_selection_border, tr!(selection_border)),
                    (&mut c.magnifier_selection_handles, tr!(selection_handles)),
                    (&mut c.magnifier_annotations, tr!(annotations)),
                    (
                        &mut c.magnifier_annotation_controls,
                        tr!(annotation_control_lines),
                    ),
                    (&mut c.magnifier_coordinates, tr!(pointer_coordinates)),
                ],
            );
            count!(ui, c, magnification, tr!(magnification), 1..=100);
            switch!(ui, c, magnifier_shortcuts, tr!(magnifier_show_shortcuts));
            field_row(
                ui,
                text_setting(
                    tr!(magnifier_grid_color),
                    c.magnifier_grid_color != d.magnifier_grid_color,
                    normal,
                ),
                |ui| color_field(ui, &mut c.magnifier_grid_color),
            );
            field_row(
                ui,
                text_setting(
                    tr!(magnifier_color_format),
                    c.color_formats != d.color_formats,
                    normal,
                ),
                |ui| format_editor(ui, c),
            );
            switch!(ui, c, smooth_magnifier, tr!(smooth_magnifier_scaling));
            switch!(ui, c, show_shortcut_hints, tr!(show_shortcut_hints));
            select!(
                ui,
                c,
                code_detection,
                tr!(code_detection),
                &[
                    (0, tr!(fully_disabled)),
                    (1, tr!(enable_manually)),
                    (2, tr!(enable_automatically)),
                    (3, tr!(show_content_directly))
                ]
            );
            count!(
                ui,
                c,
                screenshot_history_capacity,
                tr!(screenshot_history_limit),
                0..=99999
            );
            count!(
                ui,
                c,
                region_history_capacity,
                tr!(region_history_limit),
                0..=99999
            );
            switch!(ui, c, pin_and_copy, tr!(pin_and_copy_to_clipboard));
            self.capture_clipboard_preferences(ui);
            let c = &mut self.settings.capture;
            flags(
                ui,
                text_setting(tr!(screenshot_sound_timing), c.sound_timing != 0, normal),
                "capture-sounds",
                &mut c.sound_timing,
                [
                    (1, tr!(start_screenshot_time)),
                    (2, tr!(pin_screenshot)),
                    (16, tr!(copy_screenshot)),
                    (4, tr!(saved_successfully)),
                    (8, tr!(quick_save)),
                ],
            );
            let actions = [
                (0, tr!(no_action)),
                (1, tr!(copy)),
                (2, tr!(detect_text_and_copy)),
                (3, tr!(quick_save)),
                (4, tr!(save)),
                (5, tr!(pin_image)),
            ];
            select!(
                ui,
                c,
                double_click_action,
                tr!(left_double_click_action),
                &actions
            );
            select!(
                ui,
                c,
                middle_click_action,
                tr!(middle_click_action),
                &actions
            );
            flags(
                ui,
                text_setting(
                    tr!(wheel_function),
                    c.wheel_functions != d.wheel_functions,
                    normal,
                ),
                "capture-wheel",
                &mut c.wheel_functions,
                [
                    (1, tr!(selection_switch_parent_child)),
                    (2, tr!(resize_selection)),
                ],
            );
            annotation::order_row(ui, &mut self.settings.annotation, false, normal);
            switch!(
                ui,
                c,
                show_secondary_buttons,
                tr!(screenshot_show_secondary_buttons)
            );
            count!(
                ui,
                c,
                screenshot_history_maximum_mib,
                tr!(screenshot_history_memory_limit_mib),
                0..=512
            );
            switch!(ui, c, persist_history, tr!(screenshot_persist_history));
            switch!(ui, c, cycle_region_history, tr!(region_history_cycle));
            switch!(
                ui,
                c,
                quit_on_foreign_activation,
                tr!(selection_exit_on_focus_loss)
            );
            switch!(
                ui,
                c,
                disable_mouse_wheel,
                tr!(selection_disable_mouse_wheel)
            );
            field_row(
                ui,
                text_setting(
                    tr!(selection_block_windows_keys),
                    c.blocked_windows_keys != 0,
                    normal,
                ),
                |ui| {
                    ui.add_enabled_ui(cfg!(windows), |ui| {
                        for (bit, name) in [(1, tr!(left)), (2, tr!(right))] {
                            let mut blocked = c.blocked_windows_keys & bit != 0;
                            if ui.checkbox(&mut blocked, name).changed() {
                                c.blocked_windows_keys ^= bit;
                            }
                        }
                    });
                },
            );
            field_row(
                ui,
                text_setting(
                    tr!(screenshot_delay),
                    self.settings.capture_delay != 0,
                    normal,
                ),
                |ui| {
                    number(
                        ui,
                        &mut self.settings.capture_delay,
                        0..=60,
                        tr!(seconds_suffix),
                    );
                },
            );
        });
        let c = &mut self.settings.capture;
        section(ui, tr!(polygon_screenshot), |ui| {
            field_row(
                ui,
                text_setting(
                    tr!(polygon_corner_radius),
                    c.polygon_corner_radius != 5,
                    normal,
                ),
                |ui| {
                    ui.spacing_mut().slider_width = (ui.available_width() - 38.).max(40.);
                    ui.add(
                        egui::Slider::new(&mut c.polygon_corner_radius, 0..=10).show_value(false),
                    );
                    ui.label(c.polygon_corner_radius.to_string());
                },
            );
        });
        section(ui, tr!(scrolling_capture), |ui| {
            select!(
                ui,
                c,
                scroll_initial_action,
                tr!(scrolling_capture_on_start),
                &[
                    (0, tr!(scrolling_capture_disable_auto_start)),
                    (3, tr!(scrolling_capture_show_start_stop)),
                    (1, tr!(vertical_scrolling_capture)),
                    (2, tr!(scrolling_capture_horizontal))
                ]
            );
            let crop = text_setting(
                tr!(scrolling_capture_crop_on_direction_change),
                c.scroll_auto_crop_on_reverse != d.scroll_auto_crop_on_reverse,
                normal,
            );
            ui.checkbox(&mut c.scroll_auto_crop_on_reverse, crop);
            let keys = text_setting(
                tr!(respond_to_shortcuts),
                c.scroll_respond_shortcuts != d.scroll_respond_shortcuts,
                normal,
            );
            ui.checkbox(&mut c.scroll_respond_shortcuts, keys);
        });
    }
}
