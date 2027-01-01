use super::*;
use crate::global_gesture::keypad_supported;
use crate::input_runtime::{
    display_gesture, gesture, parse, Binding, Scope, BINDINGS, COLOR_KEY, SCOPES,
};
use ritsukage_settings_core::InputSettings;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct InputPage {
    scope: Option<Scope>,
    active: Option<&'static Binding>,
    pending_shift: bool,
    draft: Option<InputSettings>,
    issues: HashMap<&'static str, Option<&'static Binding>>,
    overrides: HashMap<&'static str, Vec<&'static Binding>>,
}

impl InputPage {
    pub(super) fn recording(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn cancel(&mut self) {
        self.active = None;
        self.pending_shift = false;
    }

    fn capture(&mut self, ui: &Ui) -> Option<(&'static Binding, String)> {
        let binding = self.active?;
        if ui.input(|i| i.pointer.any_pressed() || !i.focused) {
            self.cancel();
            return None;
        }
        let key = ui.input_mut(|i| {
            let mut key = None;
            let pos = i.events.iter().position(|event| {
                if let egui::Event::ModifiersChanged(mods) = event {
                    if self.pending_shift && mods.is_none() {
                        key = Some("Shift".to_owned());
                        return true;
                    }
                    self.pending_shift = binding.id == COLOR_KEY
                        && mods.shift
                        && !mods.command
                        && !mods.ctrl
                        && !mods.alt
                        && !mods.mac_cmd;
                }
                key = gesture(event);
                key.is_some()
            })?;
            i.events.remove(pos);
            key
        })?;
        self.cancel();
        Some((binding, key))
    }

    // Invalid edits stay in the settings window. Runtime commands retain the last valid map.
    fn validate(&mut self, settings: &InputSettings) {
        self.issues.clear();
        self.overrides.clear();
        let mixed = settings.mixing_keypad_main_keyboard || !keypad_supported();
        let mut used = HashMap::<_, Vec<&Binding>>::new();
        for item in BINDINGS {
            for key in settings.gestures(item.id, item.default) {
                if item.id == COLOR_KEY && key.eq_ignore_ascii_case("Shift") {
                    continue;
                }
                let Some(chord) = parse(key, mixed) else {
                    self.issues.insert(item.id, None);
                    continue;
                };
                let existing = used.entry(chord).or_default();
                for &other in existing.iter() {
                    if item.conflicts_on(other, chord, mixed) {
                        self.issues.insert(item.id, Some(other));
                        self.issues.insert(other.id, Some(item));
                    } else if item.conflicts(other) {
                        self.overrides.entry(item.id).or_default().push(other);
                        self.overrides.entry(other.id).or_default().push(item);
                    }
                }
                existing.push(item);
            }
        }
    }

    fn issue(&self, item: &Binding) -> Option<String> {
        Some(match self.issues.get(item.id)? {
            Some(other) => tr!(shortcut_conflict, item.label(), other.label()),
            None => tr!(shortcut_invalid, item.label()),
        })
    }

    fn status(&self, item: &Binding) -> String {
        let Some(others) = self.overrides.get(item.id) else {
            return tr!(binding_available).to_owned();
        };
        others
            .iter()
            .map(|other| {
                if item.scope == Scope::Pin {
                    tr!(
                        shortcut_default_action_in_context,
                        other.scope.label(),
                        other.label()
                    )
                } else {
                    tr!(
                        shortcut_default_priority_in_context,
                        item.scope.label(),
                        other.label()
                    )
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl CaptureApp {
    pub(super) fn reset_input_preferences(&mut self) {
        self.preferences.input = InputPage {
            scope: self.preferences.input.scope,
            ..Default::default()
        };
        self.settings.input.shortcuts.clear();
        self.settings.input.mixing_keypad_main_keyboard = false;
    }

    pub(super) fn input_preferences(&mut self, ui: &mut Ui) {
        let normal = self.settings.system.normal_weight;
        let page = &mut self.preferences.input;
        let mut scope = page.scope.unwrap_or(Scope::Shared);
        let mut edit = page.capture(ui);
        if page.scope.is_none() {
            page.validate(&self.settings.input);
        }
        if !page.issues.is_empty() {
            egui::ScrollArea::vertical()
                .id_salt("shortcut-errors")
                .max_height(72.)
                .show(ui, |ui| {
                    for item in BINDINGS {
                        if page
                            .issues
                            .get(item.id)
                            .is_some_and(|other| other.is_some_and(|b| b.id < item.id))
                        {
                            continue;
                        }
                        if let Some(message) = page.issue(item) {
                            ui.colored_label(ui.visuals().error_fg_color, message);
                        }
                    }
                });
        }
        egui::ScrollArea::horizontal()
            .id_salt("key-contexts")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.;
                    ui.spacing_mut().button_padding = vec2(10., 5.);
                    for &context in SCOPES {
                        let selected = context == scope;
                        let tab = ui.selectable_label(selected, context.label());
                        if tab.clicked() {
                            scope = context;
                            page.cancel();
                        }
                        if selected {
                            ui.painter().hline(
                                tab.rect.x_range(),
                                tab.rect.bottom(),
                                Stroke::new(2., ui.visuals().hyperlink_color),
                            );
                        }
                    }
                });
            });
        page.scope = Some(scope);
        let mut active = page.active;
        let settings = page.draft.as_ref().unwrap_or(&self.settings.input);
        let mut mixing = settings.mixing_keypad_main_keyboard;
        let height = (ui.available_height() - 40.).max(125.);
        egui::ScrollArea::vertical()
            .id_salt(("shortcut-list", scope as u8))
            .max_height(height)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card(ui, |ui| {
                    for (index, item) in BINDINGS.iter().filter(|b| b.scope == scope).enumerate() {
                        if index > 0 {
                            let line = ui.cursor().top();
                            ui.painter().hline(
                                ui.max_rect().x_range(),
                                line,
                                ui.visuals().widgets.noninteractive.bg_stroke,
                            );
                        }
                        let key = settings
                            .gestures(item.id, item.default)
                            .next()
                            .unwrap_or_default();
                        let display = display_gesture(key);
                        let default = display_gesture(item.default);
                        let title = text_setting(item.label(), display != default, normal);
                        let issue = page.issue(item);
                        ui.push_id(item.id, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.;
                                let width = ui.available_width();
                                let editor = 210_f32.min((width - 186.).max(80.));
                                let label_size = vec2((width - editor - 76.).max(60.), 34.);
                                ui.allocate_ui_with_layout(
                                    label_size,
                                    Layout::left_to_right(Align::Center),
                                    |ui| {
                                        ui.set_min_size(label_size);
                                        ui.add(egui::Label::new(title).wrap());
                                    },
                                );
                                let recording = active.is_some_and(|b| b.id == item.id);
                                let text = if recording {
                                    tr!(press_a_shortcut)
                                } else if key.is_empty() {
                                    tr!(no_shortcuts_assigned)
                                } else {
                                    &display
                                };
                                let response = ui.add_sized(
                                    [editor, 28.],
                                    Button::selectable(recording, text).truncate(),
                                );
                                if response.clicked() {
                                    response.request_focus();
                                    active = Some(item);
                                }
                                if response.secondary_clicked() {
                                    edit = Some((item, item.default.to_owned()));
                                }
                                response.on_hover_text(if default.is_empty() {
                                    tr!(click_and_press_a_shortcut).to_owned()
                                } else {
                                    tr!(shortcut_capture_and_reset_hint, default)
                                });
                                let clear = tr!(clear);
                                if ui
                                    .add_sized([28., 28.], Button::new("×"))
                                    .on_hover_text(clear)
                                    .clicked()
                                {
                                    edit = Some((item, String::new()));
                                }
                                let (icon, color, hint) = if let Some(message) = issue {
                                    ("!", ui.visuals().error_fg_color, message)
                                } else if key.is_empty() {
                                    (
                                        "–",
                                        ui.visuals().weak_text_color(),
                                        tr!(unassigned).to_owned(),
                                    )
                                } else {
                                    ("✓", Color32::from_rgb(44, 163, 92), page.status(item))
                                };
                                ui.add_sized(
                                    [24., 24.],
                                    egui::Label::new(RichText::new(icon).size(16.).color(color)),
                                )
                                .on_hover_text(hint);
                            });
                        });
                    }
                });
            });
        let mut reset = false;
        ui.horizontal(|ui| {
            let label = text_setting(
                tr!(shortcuts_treat_keypad_as_main_keyboard),
                mixing != defaults().input.mixing_keypad_main_keyboard,
                normal,
            );
            ui.add_enabled(keypad_supported(), egui::Checkbox::new(&mut mixing, label));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                reset = ui.button(tr!(restore_built_in_shortcuts)).clicked();
            });
        });
        if reset {
            self.reset_input_preferences();
            return;
        }
        page.active = active;
        if edit.is_some() || mixing != settings.mixing_keypad_main_keyboard {
            let mut next = page
                .draft
                .take()
                .unwrap_or_else(|| self.settings.input.clone());
            if let Some((binding, key)) = edit {
                let id = binding.id;
                if key == binding.default {
                    next.shortcuts.remove(id);
                } else {
                    next.shortcuts.insert(
                        id.into(),
                        if key.is_empty() {
                            Vec::new()
                        } else {
                            vec![key]
                        },
                    );
                }
            }
            next.mixing_keypad_main_keyboard = mixing;
            page.validate(&next);
            if page.issues.is_empty() {
                self.settings.input.shortcuts = next.shortcuts;
                self.settings.input.mixing_keypad_main_keyboard = mixing;
            } else {
                page.draft = Some(next);
            }
            ui.ctx().request_repaint();
        }
    }
}
