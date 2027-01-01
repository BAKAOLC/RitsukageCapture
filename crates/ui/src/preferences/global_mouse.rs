use super::actions::{ignore_button, Programs};
use super::*;
use crate::actions::{field, saved_kind, text, Kind};
use crate::global_gesture::{
    format_gesture, parse, split, supported, ALT, BUTTONS, CTRL, META, SHIFT,
};
use ritsukage_settings_core::global_mouse::MouseBinding;
use std::collections::BTreeMap;

type Draft = BTreeMap<String, (u8, String, bool)>;
type Target = (String, String, bool);

#[derive(Default)]
pub(super) struct MousePage {
    draft: Draft,
    ignored: Option<Programs>,
}

fn fixed_bindings() -> [(Kind, &'static str); 9] {
    [
        (Kind::ScreenshotAndPin, tr!(snip_and_pin)),
        (Kind::ScreenshotAndCopy, tr!(capture_and_copy)),
        (Kind::ScreenshotAndCopyText, tr!(capture_and_copy_text)),
        (Kind::ScreenshotQuickSave, tr!(capture_and_quick_save)),
        (Kind::ScreenshotAndTranslate, tr!(capture_and_translate)),
        (Kind::Screenshot, tr!(capture_and_edit)),
        (Kind::ScreenshotAndSave, tr!(capture_and_save_as)),
        (Kind::ScreenshotAndScroll, tr!(scrolling_capture)),
        (Kind::ScreenshotAndRecord, tr!(screen_recording)),
    ]
}

pub(super) fn mouse_only(item: &Value) -> bool {
    let Some(kind) = saved_kind(item) else {
        return false;
    };
    !crate::actions::enabled(item, "ShowInTray")
        && text(item, "Shortcut").trim().is_empty()
        && text(item, "Id").strip_prefix("builtin.mouse.") == Some(kind.name())
        && fixed_bindings().iter().any(|(fixed, _)| *fixed == kind)
}

impl CaptureApp {
    pub(super) fn reset_global_mouse_preferences(&mut self) {
        self.settings.global_mouse = Default::default();
        self.settings
            .global_actions
            .retain(|item| !mouse_only(item));
        self.preferences.global_mouse = MousePage::default();
    }

    fn mouse_targets(&self) -> (Vec<Target>, Vec<Target>) {
        let mut targets = Vec::new();
        let mut available = self.global_mouse_actions();
        for (kind, label) in fixed_bindings() {
            let fixed = format!("builtin.mouse.{}", kind.name());
            let standard = format!("builtin.{}", kind.name().to_ascii_lowercase());
            let fixed_bound = self
                .settings
                .global_mouse
                .bindings
                .iter()
                .any(|b| b.action_id == fixed);
            let id = if !fixed_bound
                && self.settings.global_actions.iter().any(|action| {
                    text(action, "Id") == standard
                        && saved_kind(action) == Some(kind)
                        && text(action, "Parameter").is_empty()
                        && field(action, "Arguments")
                            .and_then(Value::as_object)
                            .is_none_or(|args| args.is_empty())
                }) {
                standard
            } else {
                fixed
            };
            let enabled = available
                .iter()
                .position(|a| a.0 == id)
                .is_none_or(|n| available.remove(n).2);
            targets.push((id, label.to_owned(), enabled));
        }
        (targets, available)
    }

    pub(super) fn global_mouse_preferences(&mut self, ui: &mut egui::Ui) {
        let (mut targets, available) = self.mouse_targets();
        let normal = self.settings.system.normal_weight;
        let settings = &mut self.settings.global_mouse;
        let supported = supported();
        if !supported {
            ui.label(tr!(global_mouse_gestures_unavailable));
        } else if self.mouse_observer.failed() {
            ui.colored_label(
                ui.visuals().error_fg_color,
                tr!(mouse_listener_start_failed),
            );
        } else {
            ui.weak(tr!(mouse_gesture_binding_hint));
        }
        let MousePage {
            mut draft,
            mut ignored,
        } = std::mem::take(&mut self.preferences.global_mouse);
        let mut extra = Vec::new();
        for action in available {
            if draft.contains_key(&action.0)
                || settings.bindings.iter().any(|b| b.action_id == action.0)
            {
                targets.push(action);
            } else {
                extra.push(action);
            }
        }
        let choices = [
            ("", tr!(none)),
            ("LeftDrag", tr!(left_drag)),
            ("RightDrag", tr!(right_drag)),
            ("MiddleDrag", tr!(middle_drag)),
            ("X1Drag", tr!(back_button_drag)),
            ("X2Drag", tr!(forward_button_drag)),
        ];
        #[cfg(target_os = "linux")]
        let choices = &choices[..if crate::global_gesture::side_buttons() {
            6
        } else {
            4
        }];
        #[cfg(not(target_os = "linux"))]
        let choices = &choices[..];
        let modifiers = [
            (CTRL, "Ctrl"),
            (SHIFT, "Shift"),
            (ALT, "Alt"),
            (
                META,
                if cfg!(windows) {
                    "Win"
                } else if cfg!(target_os = "macos") {
                    "Cmd"
                } else {
                    "Meta"
                },
            ),
        ];
        ui.add_enabled_ui(supported, |ui| {
            card(ui, |ui| {
                for (index, (id, label, enabled)) in targets.into_iter().enumerate() {
                    if index != 0 {
                        ui.separator();
                    }
                    let binding = settings.bindings.iter().find(|b| b.action_id == id);
                    let (mut flags, button, mut on) = match draft.get(&id) {
                        Some((flags, kind, on)) => (*flags, kind.as_str(), *on),
                        None => {
                            let (flags, kind) =
                                binding.and_then(|b| split(&b.gesture)).unwrap_or_default();
                            (flags, kind, binding.is_none_or(|b| b.enabled))
                        }
                    };
                    let mut kind = BUTTONS
                        .iter()
                        .copied()
                        .find(|n| n.eq_ignore_ascii_case(button))
                        .unwrap_or("");
                    let mut changed = false;
                    let mut invalid = false;
                    ui.push_id(&id, |ui| {
                        let width = ((ui.available_width() - 90.) / 3.5).max(50.);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.;
                            let title = text_setting(&label, binding.is_some(), normal);
                            ui.add_sized([width * 1.35, 32.], egui::Label::new(title).wrap());
                            let title = modifiers
                                .iter()
                                .filter_map(|(bit, name)| (flags & bit != 0).then_some(*name))
                                .collect::<Vec<_>>()
                                .join("+");
                            dropdown("modifiers")
                                .width(width)
                                .truncate()
                                .selected_text(if title.is_empty() { tr!(none) } else { &title })
                                .show_ui(ui, |ui| {
                                    for (mask, label) in modifiers {
                                        let mut active = flags & mask != 0;
                                        if ui.checkbox(&mut active, label).changed() {
                                            flags ^= mask;
                                            changed = true;
                                        }
                                    }
                                });
                            ui.label("+");
                            let title = choices.iter().find(|c| c.0 == kind).map_or(kind, |c| c.1);
                            dropdown("button")
                                .width(width * 1.15)
                                .truncate()
                                .selected_text(title)
                                .show_ui(ui, |ui| {
                                    for &(value, label) in choices {
                                        changed |=
                                            ui.selectable_value(&mut kind, value, label).changed();
                                    }
                                });
                            if !kind.is_empty() {
                                changed |= ui
                                    .checkbox(&mut on, "")
                                    .on_hover_text(tr!(enable))
                                    .changed();
                                let gesture = parse(&format_gesture(flags, kind));
                                let conflict = on
                                    && gesture.is_some()
                                    && settings.bindings.iter().any(|b| {
                                        b.enabled
                                            && b.action_id != id
                                            && parse(&b.gesture) == gesture
                                    });
                                let problem = if !choices.iter().any(|c| c.0 == kind) {
                                    Some(tr!(mouse_button_unavailable))
                                } else if flags == 0 {
                                    Some(tr!(choose_a_modifier))
                                } else if conflict {
                                    Some(tr!(conflicting_gesture))
                                } else {
                                    None
                                };
                                invalid = problem.is_some();
                                if let Some(reason) = problem {
                                    ui.colored_label(ui.visuals().error_fg_color, "!")
                                        .on_hover_text(reason);
                                } else if !enabled || !on {
                                    ui.weak("–").on_hover_text(tr!(action_deactivated));
                                } else {
                                    ui.colored_label(egui::Color32::from_rgb(44, 163, 92), "✓")
                                        .on_hover_text(tr!(binding_available));
                                }
                            }
                        });
                    });
                    if changed || (draft.contains_key(&id) && !invalid && !kind.is_empty()) {
                        if invalid || (kind.is_empty() && button.is_empty() && flags != 0) {
                            draft.insert(id, (flags, kind.to_owned(), on));
                        } else {
                            draft.remove(&id);
                            settings.bindings.retain(|b| b.action_id != id);
                            if kind.is_empty() {
                                self.settings
                                    .global_actions
                                    .retain(|item| text(item, "Id") != id || !mouse_only(item));
                            } else {
                                settings.bindings.push(MouseBinding {
                                    action_id: id,
                                    gesture: format_gesture(flags, kind),
                                    enabled: on,
                                });
                            }
                        }
                    }
                }
                ui.horizontal(|ui| {
                    if ignore_button(ui, settings.ignored_programs.len(), normal) {
                        ignored = Some(Programs::new(&settings.ignored_programs));
                    }
                    if !extra.is_empty() {
                        dropdown("mouse-action")
                            .width(146.)
                            .selected_text(tr!(actions_add))
                            .show_ui(ui, |ui| {
                                for (id, label, _) in extra {
                                    if ui.selectable_label(false, label).clicked() {
                                        draft.insert(id, (0, String::new(), true));
                                        ui.close();
                                    }
                                }
                            });
                    }
                });
                ui.horizontal(|ui| {
                    let title = text_setting(
                        tr!(global_mouse_capture_show_mask),
                        settings.show_mask != defaults().global_mouse.show_mask,
                        normal,
                    );
                    ui.checkbox(&mut settings.show_mask, title);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                !settings.bindings.is_empty() || !draft.is_empty(),
                                egui::Button::new(tr!(clear_all_bindings)),
                            )
                            .clicked()
                        {
                            settings.bindings.clear();
                            self.settings
                                .global_actions
                                .retain(|item| !mouse_only(item));
                            draft.clear();
                        }
                    });
                });
            });
        });
        if ignored
            .as_mut()
            .is_some_and(|dialog| dialog.show(ui.ctx(), &mut settings.ignored_programs))
        {
            ignored = None;
        }
        self.preferences.global_mouse = MousePage { draft, ignored };
    }
}
