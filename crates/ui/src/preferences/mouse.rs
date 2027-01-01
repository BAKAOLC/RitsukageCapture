use super::*;
use ritsukage_settings_core::mouse::{
    GestureKind, MouseAction, MouseSettings, ACTIONS, ALT, CTRL, META, SHIFT,
};
fn action_label(action: MouseAction) -> &'static str {
    use MouseAction::*;
    match action {
        Zoom => tr!(zoom),
        FineZoom => tr!(fine_zoom),
        Opacity => tr!(adjust_opacity),
        Close => tr!(close),
        CopyClose => tr!(copy_content_and_close),
        Destroy => tr!(destroy),
        Reset => tr!(reset),
        SelectThumbnail => tr!(select_thumbnail_region),
        Thumbnail => tr!(thumbnail),
        MoveThumbnail => tr!(move_thumbnail_region),
        Copy => tr!(copy),
        CopyText => tr!(copy_recognized_text),
        Menu => tr!(show_menu),
        Annotate => tr!(annotation_toolbar),
        Move => tr!(adjust_position_and_size),
        MoveIgnoringText => tr!(move_ignoring_text),
        DragContent => tr!(drag_out_content),
        MultiSelect => tr!(select_multiple),
    }
}
fn gesture_name(kind: GestureKind) -> &'static str {
    use GestureKind::*;
    match kind {
        None => tr!(none),
        Wheel => tr!(mouse_wheel),
        LeftClick => tr!(left_click),
        RightClick => tr!(right_click),
        MiddleClick => tr!(middle_click),
        LeftDoubleClick => tr!(left_double_click),
        RightDoubleClick => tr!(right_double_click),
        MiddleDoubleClick => tr!(middle_double_click),
        X1Click => tr!(back_button_click),
        X2Click => tr!(forward_button_click),
        X1DoubleClick => tr!(back_button_double_click),
        X2DoubleClick => tr!(mouse_forward_double_click),
        LeftDrag => tr!(left_drag),
        RightDrag => tr!(right_drag),
        MiddleDrag => tr!(middle_drag),
        X1Drag => tr!(back_button_drag),
        X2Drag => tr!(forward_button_drag),
    }
}
impl CaptureApp {
    pub(super) fn reset_mouse_preferences(&mut self) {
        self.settings.mouse = MouseSettings::default();
        self.preferences.mouse = None;
    }
    pub(super) fn mouse_preferences(&mut self, ui: &mut Ui) {
        let mut draft = self.preferences.mouse.take().unwrap_or(self.settings.mouse);
        let defaults = MouseSettings::default();
        let normal = self.settings.system.normal_weight;
        section(ui, tr!(pinned_images), |ui| {
            for (action, id) in ACTIONS {
                ui.push_id(id, |ui| {
                    let width = ((ui.available_width() - 82.) / 3.5).max(36.);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.;
                        let label = text_setting(
                            action_label(action),
                            draft.bindings[action as usize] != defaults.bindings[action as usize],
                            normal,
                        );
                        ui.add_sized([width * 1.35, 32.], egui::Label::new(label).wrap());
                        let binding = &mut draft.bindings[action as usize];
                        let modifiers = [
                            (SHIFT, "Shift"),
                            (CTRL, "Ctrl"),
                            (ALT, "Alt"),
                            (
                                META,
                                if cfg!(target_os = "macos") {
                                    "Cmd"
                                } else {
                                    "Win"
                                },
                            ),
                        ];
                        let title = modifiers
                            .iter()
                            .filter_map(|(bit, name)| {
                                (binding.modifiers & bit != 0).then_some(*name)
                            })
                            .collect::<Vec<_>>()
                            .join(" + ");
                        dropdown("modifiers")
                            .width(width)
                            .truncate()
                            .selected_text(if title.is_empty() {
                                tr!(do_not_remember)
                            } else {
                                &title
                            })
                            .show_ui(ui, |ui| {
                                for (bit, label) in modifiers {
                                    let mut active = binding.modifiers & bit != 0;
                                    if ui.checkbox(&mut active, label).changed() {
                                        binding.modifiers ^= bit;
                                    }
                                }
                            });
                        ui.add_sized([18., 24.], egui::Label::new("+"));
                        dropdown("gesture")
                            .width(width * 1.15)
                            .truncate()
                            .selected_text(gesture_name(binding.kind))
                            .show_ui(ui, |ui| {
                                for &kind in action.kinds() {
                                    ui.selectable_value(
                                        &mut binding.kind,
                                        kind,
                                        gesture_name(kind),
                                    );
                                }
                            });
                        let active = binding.kind != GestureKind::None;
                        let error =
                            if binding.kind == GestureKind::LeftClick && binding.modifiers == 0 {
                                Some(tr!(pin_left_click_reserved).to_owned())
                            } else {
                                draft
                                    .conflict(action)
                                    .map(|other| tr!(mouse_gesture_conflict, action_label(other)))
                            };
                        let (icon, color, hint) = if let Some(message) = error {
                            ("!", ui.visuals().error_fg_color, message)
                        } else if active {
                            (
                                "✓",
                                egui::Color32::from_rgb(44, 163, 92),
                                tr!(binding_available).to_owned(),
                            )
                        } else {
                            ("–", ui.visuals().weak_text_color(), tr!(not_set).to_owned())
                        };
                        ui.add_sized(
                            [24., 24.],
                            egui::Label::new(
                                egui::RichText::new(icon).size(18.).color(color).strong(),
                            ),
                        )
                        .on_hover_text(hint);
                    });
                });
                if action != MouseAction::MultiSelect {
                    ui.separator();
                }
            }
        });
        if draft.valid() {
            self.settings.mouse = draft;
        } else {
            self.preferences.mouse = Some(draft);
            ui.colored_label(
                ui.visuals().error_fg_color,
                tr!(mouse_gestures_resolve_marked),
            );
        }
    }
}
