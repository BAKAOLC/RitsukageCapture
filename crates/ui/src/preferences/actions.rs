use super::*;
use crate::actions::{display_name, enabled, field, saved_kind, text, validate_action, Kind};
use ritsukage_settings_core::ShortcutBinding;
use ritsukage_tray_core::ShortcutGesture;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct ActionPage {
    editing: Option<Editor>,
    ignored: Option<Programs>,
    clearing: Option<bool>,
    recording_key: Option<String>,
    error: String,
}

fn write(item: &mut Value, key: &str, value: Value) {
    if let Some((_, previous)) = item
        .as_object_mut()
        .and_then(|map| map.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)))
    {
        *previous = value;
    } else {
        item[key] = value;
    }
}

fn migrated(item: &Value) -> Option<&'static str> {
    saved_kind(item).and_then(|k| CaptureApp::migrated_shortcut(k as u32))
}

fn remove_mirror(settings: &mut Settings, index: usize) {
    let item = &settings.global_actions[index];
    if let Some(key) = migrated(item) {
        settings
            .shortcuts
            .retain(|s| s.action != key || s.gesture != text(item, "Shortcut"));
    }
}

fn clear(settings: &mut Settings, reset: bool) {
    let mut actions = if reset {
        Settings::default().global_actions
    } else {
        Vec::new()
    };
    for item in &settings.global_actions {
        if global_mouse::mouse_only(item)
            && settings
                .global_mouse
                .bindings
                .iter()
                .any(|b| b.action_id == text(item, "Id"))
        {
            actions.push(item.clone());
        }
    }
    settings.global_mouse.bindings.retain(|b| {
        b.action_id.starts_with("builtin.mouse.")
            || actions.iter().any(|v| text(v, "Id") == b.action_id)
    });
    settings
        .shortcuts
        .retain(|b| !CaptureApp::builtin_shortcuts().any(|(k, _)| k == b.action));
    settings.global_actions = actions;
}

fn shortcut_conflict(settings: &Settings, id: &str, gesture: &str) -> Result<(), String> {
    if gesture.trim().is_empty() {
        return Ok(());
    }
    let key = ShortcutGesture::parse(gesture).map_err(|e| e.to_string())?;
    let conflict = |name: &str| tr!(shortcut_already_used_by, name);
    for item in &settings.global_actions {
        if text(item, "Id") != id
            && enabled(item, "Enabled")
            && ShortcutGesture::parse(text(item, "Shortcut")).ok() == Some(key)
        {
            return Err(conflict(display_name(
                item,
                saved_kind(item).unwrap_or(Kind::Screenshot),
            )));
        }
    }
    for b in &settings.shortcuts {
        if b.action == id || ShortcutGesture::parse(&b.gesture).ok() != Some(key) {
            continue;
        }
        if let Some(preset) = b.action.strip_prefix("preset:") {
            return Err(conflict(preset));
        }
        if let Some((_, label)) = CaptureApp::builtin_shortcuts().find(|(k, _)| *k == b.action) {
            if !settings
                .global_actions
                .iter()
                .any(|v| migrated(v) == Some(b.action.as_str()))
            {
                return Err(conflict(label));
            }
        }
    }
    Ok(())
}

pub(crate) fn key_event(ui: &Ui) -> Option<String> {
    ui.input_mut(|i| {
        let index = i.events.iter().position(|event| {
            matches!(
                event,
                egui::Event::Key {
                    pressed: true,
                    repeat: false,
                    ..
                } | egui::Event::Paste(_)
            )
        })?;
        match i.events.remove(index) {
            egui::Event::Paste(value) => Some(value.trim().to_owned()),
            egui::Event::Key {
                key, modifiers: m, ..
            } => {
                if key == egui::Key::Escape {
                    return Some(String::new());
                }
                let mut gesture = String::new();
                if m.ctrl {
                    gesture.push_str("Ctrl+");
                }
                if m.alt {
                    gesture.push_str("Alt+");
                }
                if m.shift {
                    gesture.push_str("Shift+");
                }
                if m.mac_cmd {
                    gesture.push_str("Cmd+");
                }
                gesture.push_str(match key {
                    egui::Key::Plus | egui::Key::Equals => "OemPlus",
                    egui::Key::Minus => "OemMinus",
                    egui::Key::Comma => "OemComma",
                    egui::Key::Period => "OemPeriod",
                    egui::Key::Semicolon => "OemSemicolon",
                    egui::Key::OpenBracket => "OemOpenBrackets",
                    egui::Key::CloseBracket => "OemCloseBrackets",
                    egui::Key::Backtick => "OemTilde",
                    egui::Key::Backslash => "OemPipe",
                    egui::Key::Quote => "OemQuotes",
                    egui::Key::Slash => "OemQuestion",
                    _ => key.name(),
                });
                Some(gesture)
            }
            _ => None,
        }
    })
}

fn icon_button(ui: &mut Ui, edit: bool, label: &str) -> bool {
    let response = ui.add_sized([26., 26.], Button::new("").frame_when_inactive(false));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let center = response.rect.center();
    let stroke = Stroke::new(
        1.5,
        if edit {
            ui.visuals().text_color()
        } else {
            ui.visuals().error_fg_color
        },
    );
    let pt = |x, y| center + vec2(x, y);
    if edit {
        ui.painter().line(
            vec![
                pt(-6., 6.),
                pt(-5., 2.),
                pt(3., -6.),
                pt(6., -3.),
                pt(-2., 5.),
                pt(-6., 6.),
            ],
            stroke,
        );
        ui.painter()
            .line_segment([pt(1., -4.), pt(4., -1.)], stroke);
    } else {
        ui.painter()
            .line_segment([pt(-4., -4.), pt(4., 4.)], stroke);
        ui.painter()
            .line_segment([pt(4., -4.), pt(-4., 4.)], stroke);
    }
    response.on_hover_text(label).clicked()
}

impl ActionPage {
    pub(super) fn cancel_shortcut(&mut self) {
        self.recording_key = None;
    }

    pub(super) fn editing_shortcut(&self) -> bool {
        self.recording_key.is_some()
    }

    fn shortcut(
        &mut self,
        app: &CaptureApp,
        ui: &mut Ui,
        id: &str,
        gesture: &str,
        active: bool,
        width: f32,
    ) -> Option<String> {
        let recording = self.recording_key.as_deref() == Some(id);
        let label = if recording { tr!(press_keys) } else { gesture };
        let response = ui.add_sized(
            [width, 30.],
            Button::selectable(recording, label).truncate(),
        );
        let rect = response.rect;
        if response.clicked() {
            response.request_focus();
            self.recording_key = Some(id.to_owned());
            self.error.clear();
        } else if recording && response.clicked_elsewhere() {
            self.recording_key = None;
        }
        if !recording && (!gesture.is_empty() || !active) {
            let (color, reason) = if !active {
                (ui.visuals().weak_text_color(), tr!(action_disabled))
            } else if app.shortcut_active(gesture) {
                (Color32::from_rgb(45, 162, 93), tr!(shortcut_registered))
            } else if app.shortcut_error().is_some() {
                (ui.visuals().error_fg_color, tr!(registration_failed))
            } else {
                (ui.visuals().weak_text_color(), tr!(shortcut_inactive))
            };
            ui.painter()
                .circle_filled(rect.left_center() + vec2(9., 0.), 3., color);
            response.on_hover_text(reason);
        }
        if !gesture.is_empty() && !recording {
            let clear = Rect::from_center_size(rect.right_center() - vec2(11., 0.), vec2(20., 22.));
            let clear = ui
                .put(clear, Button::new("×").frame(false))
                .on_hover_text(tr!(clear));
            if clear.clicked() {
                self.recording_key = None;
                self.error.clear();
                return Some(String::new());
            }
        }
        if recording {
            if let Some(next) = key_event(ui) {
                self.recording_key = None;
                if next.is_empty() {
                    return None;
                }
                if let Err(e) = shortcut_conflict(&app.settings, id, &next) {
                    self.error = e;
                } else {
                    return Some(next);
                }
            }
        }
        None
    }
}

impl CaptureApp {
    pub(super) fn reset_actions_preferences(&mut self) {
        clear(&mut self.settings, true);
        self.settings.input.ignored_programs.clear();
        self.settings.disable_in_fullscreen = false;
        self.settings.shortcuts_disabled = false;
        self.preferences.actions = ActionPage::default();
    }

    pub(super) fn actions_preferences(&mut self, ui: &mut Ui) {
        let mut page = std::mem::take(&mut self.preferences.actions);
        let mut remove = None;
        let defaults = &defaults().global_actions;
        if !page.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &page.error);
        }
        let normal = self.settings.system.normal_weight;
        let height = (ui.available_height() - 84.).max(120.);
        egui::ScrollArea::vertical()
            .id_salt("global-actions-list")
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card(ui, |ui| {
                    let mut first = true;
                    for index in 0..self.settings.global_actions.len() {
                        let item = &self.settings.global_actions[index];
                        if global_mouse::mouse_only(item) {
                            continue;
                        }
                        if !first {
                            ui.separator();
                        }
                        first = false;
                        let kind = saved_kind(item).unwrap_or(Kind::Screenshot);
                        let id = text(item, "Id");
                        let name = display_name(item, kind);
                        let active = enabled(item, "Enabled");
                        let mut show = enabled(item, "ShowInTray");
                        let gesture = text(item, "Shortcut");
                        let changed = !defaults.contains(item);
                        let mut hotkey = None;
                        ui.push_id(("action", index), |ui| {
                            ui.horizontal(|ui| {
                                ui.set_min_height(36.);
                                ui.spacing_mut().item_spacing.x = 6.;
                                let remaining = (ui.available_width()
                                    - if english() { 187. } else { 170. })
                                .max(195.);
                                let key_width = (remaining * 0.46).clamp(106., 220.);
                                let label = text_setting(name, changed, normal);
                                ui.add_sized(
                                    [remaining - key_width, 32.],
                                    egui::Label::new(if active { label } else { label.weak() })
                                        .wrap(),
                                );
                                hotkey = page.shortcut(self, ui, id, gesture, active, key_width);
                                toggle(ui, &mut show, tr!(show_in_tray));
                                if icon_button(ui, true, tr!(edit_action)) {
                                    page.editing = Some(Editor::new(Some((index, item))));
                                }
                                if icon_button(ui, false, tr!(remove_item)) {
                                    remove = Some(index);
                                }
                            });
                        });
                        if show != enabled(item, "ShowInTray") {
                            write(
                                &mut self.settings.global_actions[index],
                                "ShowInTray",
                                json!(show),
                            );
                        }
                        if let Some(gesture) = hotkey {
                            remove_mirror(&mut self.settings, index);
                            write(
                                &mut self.settings.global_actions[index],
                                "Shortcut",
                                json!(gesture),
                            );
                        }
                    }
                });
                if let Some(index) = remove {
                    remove_mirror(&mut self.settings, index);
                    let removed = self.settings.global_actions.remove(index);
                    self.settings
                        .global_mouse
                        .bindings
                        .retain(|b| b.action_id != text(&removed, "Id"));
                    page.error.clear();
                }
                ui.collapsing(tr!(more_shortcuts), |ui| {
                    for (key, label) in Self::builtin_shortcuts() {
                        if self
                            .settings
                            .global_actions
                            .iter()
                            .any(|item| migrated(item) == Some(key))
                        {
                            continue;
                        }
                        let old = self
                            .settings
                            .shortcuts
                            .iter()
                            .find(|s| s.action == key)
                            .map(|s| s.gesture.as_str())
                            .unwrap_or_default();
                        let label = text_setting(label, !old.is_empty(), normal);
                        let next = field_row(ui, label, |ui| {
                            page.shortcut(self, ui, key, old, true, ui.available_width().min(220.))
                        });
                        if let Some(gesture) = next {
                            self.settings.shortcuts.retain(|s| s.action != key);
                            if !gesture.is_empty() {
                                self.settings.shortcuts.push(ShortcutBinding {
                                    action: key.to_owned(),
                                    gesture,
                                });
                            }
                        }
                    }
                });
            });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = 32.;
            if ui.button(tr!(add_action)).clicked() {
                page.editing = Some(Editor::new(None));
            }
            if ui.button(tr!(clear_all_actions)).clicked() {
                page.clearing = Some(false);
            }
            if ui.button(tr!(clear_all_shortcuts)).clicked() {
                page.clearing = Some(true);
            }
            let ignored = &self.settings.input.ignored_programs;
            if ignore_button(ui, ignored.len(), normal) {
                page.ignored = Some(Programs::new(ignored));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!ritsukage_desktop::portal_session(), |ui| {
                let label = text_setting(
                    tr!(shortcuts_disable_in_fullscreen),
                    self.settings.disable_in_fullscreen,
                    normal,
                );
                ui.checkbox(&mut self.settings.disable_in_fullscreen, label);
            });
            let label = text_setting(
                tr!(disable_shortcuts),
                self.settings.shortcuts_disabled,
                normal,
            );
            ui.checkbox(&mut self.settings.shortcuts_disabled, label);
        });
        let ctx = ui.ctx();
        if let Some(keys) = page.clearing {
            let confirm =
                egui::Modal::new(egui::Id::unique("confirm-clear-actions")).show(ctx, |ui| {
                    ui.set_width(360.);
                    ui.label(if keys {
                        tr!(shortcuts_confirm_clear_all)
                    } else {
                        tr!(actions_confirm_remove_all)
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(tr!(cancel)).clicked() {
                            ui.close();
                        }
                        ui.button(tr!(confirm)).clicked()
                    })
                    .inner
                });
            if confirm.inner {
                if keys {
                    for item in &mut self.settings.global_actions {
                        write(item, "Shortcut", json!(""));
                    }
                    self.settings
                        .shortcuts
                        .retain(|s| !Self::builtin_shortcuts().any(|(k, _)| k == s.action));
                } else {
                    clear(&mut self.settings, false);
                }
                page.error.clear();
            }
            if confirm.inner || confirm.should_close() {
                page.clearing = None;
            }
        }
        if let Some(editor) = &mut page.editing {
            if editor.show(ctx, self) {
                page.editing = None;
                page.error.clear();
            }
        }
        if let Some(edit) = &mut page.ignored {
            if edit.show(ctx, &mut self.settings.input.ignored_programs) {
                page.ignored = None;
            }
        }
        self.preferences.actions = page;
    }
}

pub(super) fn ignore_button(ui: &mut Ui, count: usize, normal: bool) -> bool {
    ui.add_enabled(
        !ritsukage_desktop::portal_session(),
        Button::new(text_setting(
            &tr!(shortcuts_ignored_apps_count, count),
            count > 0,
            normal,
        )),
    )
    .on_disabled_hover_text(tr!(foreground_app_filters_unavailable))
    .clicked()
}

#[derive(Clone)]
pub(super) struct Programs {
    rules: Vec<String>,
    input: String,
    error: String,
}
impl Programs {
    pub(super) fn new(rules: &[String]) -> Self {
        Self {
            rules: rules.to_vec(),
            input: String::new(),
            error: String::new(),
        }
    }
    fn add(&mut self) -> bool {
        let rules: Vec<_> = self
            .input
            .split([',', ';', '，', '\r', '\n'])
            .filter(|part| !part.is_empty())
            .map(|part| part.trim().trim_matches('"').replace('\\', "/"))
            .collect();
        if rules.is_empty()
            || rules.iter().any(|clean| {
                clean.is_empty()
                    || clean.chars().any(char::is_control)
                    || clean.encode_utf16().count() > 32767
                    || clean.split('[').skip(1).any(|part| !part.contains(']'))
            })
        {
            self.error = tr!(foreground_app_name_or_path_required).into();
            return false;
        }
        for clean in rules {
            if !self.rules.iter().any(|r| {
                r == &clean
                    || (!cfg!(target_os = "linux") && r.to_lowercase() == clean.to_lowercase())
            }) {
                self.rules.push(clean);
            }
        }
        self.error.clear();
        self.input.clear();
        true
    }
    pub(super) fn show(&mut self, ctx: &Context, target: &mut Vec<String>) -> bool {
        let modal = egui::Modal::new(egui::Id::unique("action-exclusions")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 42.).min(560.));
            ui.heading(tr!(ignored_apps));
            ui.horizontal(|ui| {
                ui.add_sized(
                    [(ui.available_width() - 145.).max(100.), 29.],
                    egui::TextEdit::singleline(&mut self.input)
                        .hint_text(tr!(foreground_app_pattern_placeholder)),
                );
                if ui.button(tr!(browse)).clicked() {
                    let dialog = rfd::FileDialog::new();
                    #[cfg(windows)]
                    let dialog = dialog.add_filter(tr!(applications), &["exe"]);
                    if let Some(paths) = dialog.pick_files() {
                        for path in paths {
                            #[cfg(target_os = "macos")]
                            let path = if path
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
                            {
                                path.join("*")
                            } else {
                                path
                            };
                            self.input = path.display().to_string();
                            self.add();
                        }
                    }
                }
                if ui.button(tr!(add)).clicked() {
                    self.add();
                }
            });
            egui::ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 190.).clamp(80., 300.))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let mut remove = None;
                    for (i, rule) in self.rules.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                [ui.available_width() - 34., 28.],
                                egui::Label::new(rule).truncate(),
                            )
                            .on_hover_text(rule);
                            if icon_button(ui, false, tr!(remove_item)) {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        self.rules.remove(i);
                    }
                });
            if !self.error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &self.error);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr!(cancel)).clicked() {
                    ui.close();
                }
                ui.button(tr!(apply)).clicked()
            })
            .inner
        });
        if modal.inner && (self.input.trim().is_empty() || self.add()) {
            *target = std::mem::take(&mut self.rules);
            return true;
        }
        modal.should_close()
    }
}

struct Test {
    control: ritsukage_scripting_core::Control,
    reply: Receiver<Value>,
    output: Receiver<String>,
}
impl Drop for Test {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

struct Editor {
    index: Option<usize>,
    original: Value,
    name: String,
    kind: Kind,
    enabled: bool,
    show: bool,
    ignored: Vec<String>,
    programs: Option<Programs>,
    path: String,
    preset: String,
    names: Option<Vec<String>>,
    args: Vec<(String, String)>,
    source: &'static str,
    output: &'static str,
    directory: String,
    delay: String,
    fixed_size: bool,
    fixed_position: bool,
    bounds: [i32; 4],
    ratio: Option<f64>,
    script: String,
    error: String,
    log: String,
    test: Option<Test>,
}

fn outputs() -> [(&'static str, &'static str); 10] {
    [
        ("Copy", tr!(copy)),
        ("Pin", tr!(pin)),
        ("Save", tr!(save_as)),
        ("QuickSave", tr!(quick_save)),
        ("CopyText", tr!(copy_text)),
        ("CopyCodeText", tr!(copy_code_content)),
        ("Translate", tr!(translate)),
        ("RecognizeText", tr!(recognize_text)),
        ("RecognizeTable", tr!(recognize_table)),
        ("RecognizeFormula", tr!(recognize_formula)),
    ]
}

fn path_field(ui: &mut Ui, path: &mut String, folder: bool) {
    ui.horizontal(|ui| {
        let hint = if folder {
            tr!(current_output_folder)
        } else {
            ""
        };
        ui.add_sized(
            [(ui.available_width() - 82.).max(80.), 28.],
            egui::TextEdit::singleline(path).hint_text(hint),
        );
        if ui.button(tr!(browse)).clicked() {
            let dialog = rfd::FileDialog::new();
            if let Some(selected) = if folder {
                dialog.pick_folder()
            } else {
                dialog.pick_file()
            } {
                *path = selected.display().to_string();
            }
        }
    });
}

impl Editor {
    fn new(item: Option<(usize, &Value)>) -> Self {
        let original = item.map(|(_,v)| v.clone()).unwrap_or_else(||{
            let now=SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
            json!({"Id":format!("{:032x}",now.as_nanos()), "Kind":Kind::RunScript as u32, "Shortcut":""})
        });
        let kind = saved_kind(&original).unwrap_or(Kind::Screenshot);
        let parameter = text(&original, "Parameter");
        let args: BTreeMap<_, _> = field(&original, "Arguments")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(key, v)| {
                (
                    key.clone(),
                    v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string()),
                )
            })
            .collect();
        let arg = |key: &str| args.get(key).map(String::as_str).unwrap_or_default();
        let capture = kind.screenshot().is_some();
        let number = |key: &str, d: i32| {
            if capture {
                arg(key).parse::<i32>().unwrap_or(d)
            } else {
                d
            }
        };
        Self {
            index: item.map(|(i, _)| i),
            kind,
            name: text(&original, "Name").to_owned(),
            enabled: enabled(&original, "Enabled"),
            show: enabled(&original, "ShowInTray"),
            ignored: field(&original, "IgnoredPrograms")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            programs: None,
            path: if kind.file_parameter() {
                parameter.to_owned()
            } else {
                String::new()
            },
            preset: text(&original, "PresetName").to_owned(),
            names: None,
            source: match parameter {
                "screen" => "screen",
                "window" => "window",
                _ => "",
            },
            output: outputs()
                .into_iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(arg("output")))
                .map_or("Copy", |v| v.0),
            directory: if capture {
                arg("directory").to_owned()
            } else {
                String::new()
            },
            delay: if capture && args.contains_key("delay") {
                arg("delay").to_owned()
            } else {
                "0".to_owned()
            },
            fixed_size: capture && args.contains_key("width"),
            fixed_position: capture && args.contains_key("x"),
            bounds: [
                number("x", 0),
                number("y", 0),
                number("width", 500),
                number("height", 500),
            ],
            ratio: if capture {
                arg("ratio").parse().ok()
            } else {
                None
            },
            args: if kind == Kind::RunPreset {
                args.into_iter().collect()
            } else {
                Vec::new()
            },
            script: text(&original, "Script").to_owned(),
            original,
            error: String::new(),
            log: String::new(),
            test: None,
        }
    }

    fn quick_save(&self) -> bool {
        self.kind == Kind::ScreenshotQuickSave || self.kind.direct() && self.output == "QuickSave"
    }

    fn values(&self) -> Result<Value, String> {
        let mut args = BTreeMap::<String, String>::new();
        if self.kind == Kind::RunPreset {
            for (name, value) in &self.args {
                let key = name.trim();
                if key.is_empty() && value.is_empty() {
                    continue;
                }
                if key.is_empty()
                    || key.contains('=')
                    || args.insert(key.to_owned(), value.clone()).is_some()
                {
                    return Err(tr!(action_parameter_name_requirements).into());
                }
            }
        }
        let parameter = if self.kind.screenshot().is_some() {
            let delay = self
                .delay
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|n| (0.0..=86400.).contains(n))
                .ok_or(tr!(cli_delay_out_of_range))?;
            if delay > 0. {
                args.insert("delay".into(), delay.to_string());
            }
            if self.kind.direct() {
                args.insert("output".into(), self.output.into());
            } else {
                let [x, y, w, h] = self.bounds;
                if self.fixed_size {
                    args.insert("width".into(), w.to_string());
                    args.insert("height".into(), h.to_string());
                }
                if self.fixed_position {
                    args.insert("x".into(), x.to_string());
                    args.insert("y".into(), y.to_string());
                }
                if let Some(ratio) = self.ratio {
                    args.insert("ratio".into(), ratio.to_string());
                }
            }
            if self.quick_save() && !self.directory.trim().is_empty() {
                args.insert(
                    "directory".into(),
                    std::path::absolute(self.directory.trim())
                        .map_err(|e| e.to_string())?
                        .display()
                        .to_string(),
                );
            }
            self.source
        } else if self.kind.file_parameter() {
            self.path.trim()
        } else {
            ""
        };
        let preset = if self.kind == Kind::RunPreset {
            self.preset.trim()
        } else {
            ""
        };
        Ok(json!({"Parameter":parameter,"PresetName":preset,"Arguments":args}))
    }

    fn build(&self) -> Result<Value, String> {
        let mut draft = self.original.clone();
        for (key, value) in self.values()?.as_object().unwrap() {
            write(&mut draft, key, value.clone());
        }
        write(&mut draft, "Name", json!(self.name.trim()));
        write(&mut draft, "Kind", json!(self.kind as u32));
        write(&mut draft, "Enabled", json!(self.enabled));
        write(&mut draft, "ShowInTray", json!(self.show));
        write(&mut draft, "IgnoredPrograms", json!(self.ignored));
        write(
            &mut draft,
            "Script",
            if self.kind == Kind::RunScript {
                json!(self.script)
            } else {
                json!("")
            },
        );
        validate_action(&draft)?;
        Ok(draft)
    }

    fn preview(&self) -> Result<String, String> {
        if self.kind == Kind::RunScript {
            return Ok(self.script.clone());
        }
        let p = self.values()?;
        Ok(format!(
            "return actions.run(ActionKind.{}, {{parameter:{},preset:{},arguments:{}}});",
            self.kind.name(),
            p["Parameter"],
            p["PresetName"],
            p["Arguments"]
        ))
    }

    fn geometry(&mut self, ui: &mut Ui) {
        let [x, y, w, h] = &mut self.bounds;
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                vec2(140., 28.),
                Layout::left_to_right(Align::Center),
                |ui| {
                    toggle(ui, &mut self.fixed_size, tr!(fixed_size));
                },
            );
            ui.add_enabled_ui(self.fixed_size, |ui| {
                ui.label(tr!(width_short));
                let width = ui
                    .add_sized([74., 26.], egui::DragValue::new(w).range(1..=99999))
                    .changed();
                ui.label(tr!(height_short));
                let height = ui
                    .add_sized([74., 26.], egui::DragValue::new(h).range(1..=99999))
                    .changed();
                if let Some(ratio) = self.ratio {
                    if width {
                        *h = (*w as f64 / ratio).round().clamp(1., 99999.) as i32;
                    }
                    if height {
                        *w = (*h as f64 * ratio).round().clamp(1., 99999.) as i32;
                    }
                }
                if ui.button("⇄").on_hover_text(tr!(swap_dimensions)).clicked() {
                    std::mem::swap(w, h);
                    self.ratio = self.ratio.map(|r| 1. / r);
                }
            });
        });
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                vec2(140., 28.),
                Layout::left_to_right(Align::Center),
                |ui| {
                    toggle(ui, &mut self.fixed_position, tr!(fixed_position));
                },
            );
            ui.add_enabled_ui(self.fixed_position, |ui| {
                ui.label("X");
                ui.add_sized([74., 26.], egui::DragValue::new(x).range(-99999..=99999));
                ui.label("Y");
                ui.add_sized([74., 26.], egui::DragValue::new(y).range(-99999..=99999));
            });
        });
        let mut locked = self.ratio.is_some();
        if toggle(ui, &mut locked, tr!(lock_aspect_ratio)) {
            self.ratio = locked.then_some(*w as f64 / *h as f64);
        }
    }

    fn preset_fields(&mut self, ui: &mut Ui) {
        ui.label(tr!(preset_name));
        ui.horizontal(|ui| {
            ui.add_sized(
                [ui.available_width() - 172., 29.],
                egui::TextEdit::singleline(&mut self.preset)
                    .hint_text(tr!(action_preset_name_optional)),
            );
            dropdown("preset-names")
                .selected_text(tr!(choose_a_preset))
                .width(160.)
                .truncate()
                .show_ui(ui, |ui| {
                    if self.names.is_none() {
                        let path = Path::new(self.path.trim());
                        self.names = Some(
                            match std::fs::read_to_string(path)
                                .map_err(|e| e.to_string())
                                .and_then(|s| {
                                    ritsukage_scripting_core::check_source(&s, path)
                                        .map_err(|e| e.to_string())
                                }) {
                                Ok(names) => {
                                    self.error.clear();
                                    names
                                }
                                Err(e) => {
                                    self.error = e;
                                    Vec::new()
                                }
                            },
                        );
                    }
                    for name in self.names.as_ref().unwrap() {
                        ui.selectable_value(&mut self.preset, name.clone(), name);
                    }
                });
        });
        ui.label(tr!(arguments));
        let mut remove = None;
        for (i, (key, value)) in self.args.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 46.) / 2.;
                ui.add_sized(
                    [width, 27.],
                    egui::TextEdit::singleline(key).hint_text(tr!(name)),
                );
                ui.add_sized(
                    [width, 27.],
                    egui::TextEdit::singleline(value).hint_text(tr!(value)),
                );
                if icon_button(ui, false, tr!(remove_item)) {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            self.args.remove(i);
        }
        if ui.button(tr!(add_argument)).clicked() {
            self.args.push(Default::default());
        }
    }

    fn fields(&mut self, ui: &mut Ui) {
        row(ui, tr!(name), |ui| {
            ui.add_sized(
                [ui.available_width(), 28.],
                egui::TextEdit::singleline(&mut self.name).hint_text(self.kind.label()),
            );
        });
        let kinds: Vec<_> = Kind::ALL.iter().map(|&k| (k, k.label())).collect();
        row(ui, tr!(action), |ui| {
            if choice(ui, "action-kind", &mut self.kind, &kinds) {
                self.error.clear();
                self.log.clear();
            }
        });
        ui.horizontal(|ui| {
            toggle(ui, &mut self.enabled, tr!(enabled));
            toggle(ui, &mut self.show, tr!(show_in_tray));
        });
        if ignore_button(ui, self.ignored.len(), true) {
            self.programs = Some(Programs::new(&self.ignored));
        }
        if self.kind.screenshot().is_some() {
            row(ui, tr!(capture_source), |ui| {
                choice(
                    ui,
                    "action-source",
                    &mut self.source,
                    &[
                        ("", tr!(current_source)),
                        ("screen", tr!(screen)),
                        ("window", tr!(window)),
                    ],
                );
            });
            row(ui, tr!(action_delay_seconds), |ui| {
                ui.text_edit_singleline(&mut self.delay);
            });
            if self.kind.direct() {
                row(ui, tr!(screenshot_output), |ui| {
                    choice(ui, "output", &mut self.output, &outputs());
                });
            } else {
                self.geometry(ui);
            }
            if self.quick_save() {
                ui.label(tr!(output_folder));
                path_field(ui, &mut self.directory, true);
            }
        } else if self.kind.file_parameter() {
            ui.label(tr!(file));
            let old = self.path.clone();
            path_field(ui, &mut self.path, false);
            if old != self.path {
                self.names = None;
            }
            if self.kind == Kind::RunPreset {
                self.preset_fields(ui);
            }
        }
        egui::ScrollArea::vertical()
            .id_salt("action-script")
            .max_height(220.)
            .show(ui, |ui| {
                let editable = self.kind == Kind::RunScript;
                let preview;
                let mut text: &str;
                let buffer: &mut dyn egui::TextBuffer = if editable {
                    &mut self.script
                } else {
                    preview = self.preview().unwrap_or_default();
                    text = &preview;
                    &mut text
                };
                let r = ui.add(
                    egui::TextEdit::multiline(buffer)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(ui.available_width())
                        .desired_rows(10)
                        .code_editor(),
                );
                if r.changed() && editable {
                    self.log.clear();
                    self.error.clear();
                }
            });
    }

    fn try_script(&mut self, app: &mut CaptureApp, ctx: &Context) -> Result<(), String> {
        self.build()?;
        let source = self.preview()?;
        let args = ["script".into(), "eval".into(), source];
        let (live, output) = mpsc::channel();
        app.script_request(ctx, &args, None, Some(live))?;
        let operation = app.operations.last_mut().unwrap();
        let (tx, reply) = mpsc::channel();
        operation.reply = Some(tx);
        self.test = Some(Test {
            control: operation.control.clone(),
            reply,
            output,
        });
        self.log.clear();
        Ok(())
    }

    fn poll(&mut self, ctx: &Context) {
        let Some(test) = self.test.as_ref() else {
            return;
        };
        for line in test.output.try_iter() {
            self.log.push_str(&line);
            self.log.push('\n');
        }
        let result = match test.reply.try_recv() {
            Ok(response) => response,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(80));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                json!({"Success":false,"Message":tr!(test_stopped)})
            }
        };
        self.test = None;
        let output = result["Debug"]["Output"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        let message = result["Message"].as_str().unwrap_or_default();
        self.log = output;
        if result["ExitCode"] == 130 || result["Success"] == true {
            if !self.log.is_empty() {
                self.log.push('\n');
            }
            self.log.push_str(if result["ExitCode"] == 130 {
                tr!(test_stopped)
            } else {
                message
            });
        } else {
            self.error = message.to_owned();
        }
    }

    fn apply(&self, settings: &mut Settings) -> Result<(), String> {
        let draft = self.build()?;
        if self.enabled {
            shortcut_conflict(settings, text(&draft, "Id"), text(&draft, "Shortcut"))?;
        }
        if let Some(i) = self.index {
            if settings
                .global_actions
                .get(i)
                .is_none_or(|a| text(a, "Id") != text(&draft, "Id"))
            {
                return Err(tr!(action_changed_reopen).into());
            }
            remove_mirror(settings, i);
            settings.global_actions[i] = draft;
        } else {
            settings.global_actions.push(draft);
        }
        Ok(())
    }

    fn show(&mut self, ctx: &Context, app: &mut CaptureApp) -> bool {
        self.poll(ctx);
        let result = egui::Modal::new(egui::Id::unique("global-action-editor")).show(ctx, |ui| {
            ui.set_width((ctx.content_rect().width() - 52.).min(668.));
            ui.spacing_mut().item_spacing = vec2(8., 6.);
            ui.heading(tr!(edit_action));
            let height = (ctx.content_rect().height() - 155.).clamp(128., 550.);
            egui::ScrollArea::vertical()
                .id_salt("action-fields")
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add_enabled_ui(self.test.is_none(), |ui| self.fields(ui));
                    if !self.log.is_empty() || self.test.is_some() {
                        egui::ScrollArea::vertical()
                            .max_height(100.)
                            .id_salt("action-output")
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                ui.monospace(&self.log);
                            });
                    }
                });
            if !self.error.is_empty() {
                ui.add(
                    egui::Label::new(RichText::new(&self.error).color(ui.visuals().error_fg_color))
                        .truncate(),
                )
                .on_hover_text(&self.error);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().interact_size.y = 30.;
                if ui.button(tr!(cancel)).clicked() {
                    return true;
                }
                if ui
                    .add_enabled(self.test.is_none(), Button::new(tr!(apply)))
                    .clicked()
                {
                    match self.apply(&mut app.settings) {
                        Ok(()) => return true,
                        Err(e) => self.error = e,
                    }
                }
                if ui
                    .add_enabled(self.test.is_some(), Button::new(tr!(stop)))
                    .clicked()
                {
                    if let Some(test) = &self.test {
                        test.control.cancel();
                    }
                }
                if ui
                    .add_enabled(self.test.is_none(), Button::new(tr!(test)))
                    .clicked()
                {
                    self.error.clear();
                    if let Err(e) = self.try_script(app, ctx) {
                        self.error = e;
                    }
                }
                false
            })
            .inner
        });
        if let Some(rules) = &mut self.programs {
            if rules.show(ctx, &mut self.ignored) {
                self.programs = None;
            }
            return false;
        }
        result.inner || result.should_close()
    }
}
