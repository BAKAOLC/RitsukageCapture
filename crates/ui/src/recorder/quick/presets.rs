use super::{actions, emphasis_font, CaptureApp, Tool};
use egui::{vec2, Align, Button, Color32, Frame, Label, Layout, Rect, RichText, ScrollArea, Ui};
use ritsukage_settings_core::{Settings, ShortcutBinding};
use ritsukage_tray_core::ShortcutGesture;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

type PresetFile = (PathBuf, Result<Vec<String>, String>);

fn read_file(path: &Path) -> Result<Vec<String>, String> {
    if path.metadata().map_err(|e| e.to_string())?.len() > 1024 * 1024 {
        return Err(tr!(recorder_script_limit_exceeded).into());
    }
    let source = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    ritsukage_scripting_core::check_source(&source, path).map_err(|e| e.to_string())
}

pub(super) fn read_files(paths: &[PathBuf]) -> Vec<PresetFile> {
    paths
        .iter()
        .map(|path| (path.clone(), read_file(path)))
        .collect()
}

fn names(files: &[PresetFile]) -> Result<HashSet<&str>, String> {
    let mut result = HashSet::new();
    for (path, declared) in files {
        for name in declared
            .as_ref()
            .map_err(|e| format!("{} · {e}", path.display()))?
        {
            if !result.insert(name.as_str()) {
                return Err(tr!(recorder_duplicate_declaration, name));
            }
        }
    }
    Ok(result)
}

struct Binding {
    preset: String,
    shortcut: String,
}

pub(in crate::recorder) struct PresetManager {
    files: Vec<PresetFile>,
    selected: Option<usize>,
    bindings: Vec<Binding>,
    focus: Option<usize>,
    error: String,
    editing: bool,
    placement: Rect,
}

enum Action {
    Edit,
    Save,
    Cancel,
}

impl crate::recorder::Recorder {
    pub(crate) fn managing_presets(&self) -> bool {
        self.preset_manager
            .as_ref()
            .is_some_and(|manager| !manager.editing)
    }
}

impl CaptureApp {
    pub(super) fn show_preset_manager(&mut self, ctx: &egui::Context) {
        let Some(manager) = self.recorder.preset_manager.as_mut() else {
            return;
        };
        if ctx.input(|i| i.viewport().close_requested()) {
            self.recorder.preset_manager = None;
            ctx.request_repaint_of(egui::ViewportId::ROOT);
            return;
        }
        if manager.editing {
            manager.editing = false;
            manager.refresh();
        }
        let builder = egui::ViewportBuilder::default()
            .with_title(tr!(presets))
            .with_inner_size(manager.placement.size())
            .with_min_inner_size(vec2(560., 420.).min(manager.placement.size()))
            .with_position(manager.placement.min)
            .with_taskbar(false);
        let action = crate::show_viewport(
            ctx,
            egui::ViewportId::from_hash_of("quick-presets"),
            builder,
            |ui, _| {
                if ui.input(|i| i.viewport().close_requested()) {
                    return Some(Action::Cancel);
                }
                Frame::central_panel(ui.style())
                    .inner_margin(16)
                    .show(ui, |ui| manager.panel(ui))
                    .inner
            },
        );
        match action {
            Some(Action::Edit) => {
                if let Some(index) = manager.selected {
                    match self.script.open(&manager.files[index].0) {
                        Ok(()) => {
                            manager.editing = true;
                            self.open_tool(Tool::ScriptEditor);
                        }
                        Err(e) => manager.error = e,
                    }
                }
                return;
            }
            Some(Action::Save) => {
                manager.refresh();
                if let Err(e) = manager.validate(&self.settings) {
                    manager.error = e;
                    return;
                }
                self.settings.preset_files = manager.files.iter().map(|(p, _)| p.clone()).collect();
                self.settings
                    .shortcuts
                    .retain(|s| !s.action.starts_with("preset:"));
                self.settings
                    .shortcuts
                    .extend(manager.bindings.iter().map(|b| ShortcutBinding {
                        action: format!("preset:{}", b.preset),
                        gesture: b.shortcut.clone(),
                    }));
                self.persist();
            }
            Some(Action::Cancel) => {}
            None => return,
        }
        self.recorder.preset_manager = None;
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
}

impl PresetManager {
    pub(super) fn new(settings: &Settings, files: Vec<PresetFile>, ctx: &egui::Context) -> Self {
        Self {
            selected: (!files.is_empty()).then_some(0),
            files,
            bindings: settings
                .shortcuts
                .iter()
                .filter_map(|binding| {
                    Some(Binding {
                        preset: binding.action.strip_prefix("preset:")?.to_owned(),
                        shortcut: binding.gesture.clone(),
                    })
                })
                .collect(),
            focus: None,
            error: String::new(),
            editing: false,
            placement: crate::tool_bounds(ctx, vec2(760., 600.), vec2(560., 420.)),
        }
    }

    fn refresh(&mut self) {
        for (path, result) in &mut self.files {
            *result = read_file(path);
        }
        self.select_default_preset();
        self.error = names(&self.files).err().unwrap_or_default();
    }

    fn select_default_preset(&mut self) {
        if let Some(first) = self
            .files
            .iter()
            .find_map(|(_, result)| result.as_ref().ok()?.first())
        {
            for binding in &mut self.bindings {
                if binding.preset.is_empty() {
                    binding.preset.clone_from(first);
                }
            }
        }
    }

    fn validate(&self, settings: &Settings) -> Result<(), String> {
        let available = names(&self.files)?;
        let mut used = HashSet::new();
        for item in &settings.global_actions {
            if actions::enabled(item, "Enabled") {
                if let Ok(gesture) = ShortcutGesture::parse(actions::text(item, "Shortcut")) {
                    used.insert(gesture);
                }
            }
        }
        for binding in &settings.shortcuts {
            if CaptureApp::builtin_shortcuts().any(|(key, _)| key == binding.action) {
                if let Ok(gesture) = ShortcutGesture::parse(&binding.gesture) {
                    used.insert(gesture);
                }
            }
        }
        for binding in &self.bindings {
            let shortcut = binding.shortcut.trim();
            if !available.contains(binding.preset.as_str()) || shortcut.is_empty() {
                return Err(tr!(recorder_preset_shortcut_required).into());
            }
            let gesture = ShortcutGesture::parse(shortcut).map_err(|e| e.to_string())?;
            if !used.insert(gesture) {
                return Err(tr!(recorder_duplicate_shortcut, shortcut));
            }
        }
        Ok(())
    }

    fn import(&mut self) -> Result<(), String> {
        let Some(paths) = rfd::FileDialog::new()
            .set_title(tr!(import_template))
            .add_filter(tr!(preset_template), &["rgpreset", "txt", "rgs", "json"])
            .pick_files()
        else {
            return Ok(());
        };
        self.refresh();
        let before = self.files.len();
        for path in paths {
            if !self.files.iter().any(|(p, _)| {
                p == &path || cfg!(windows) && p.as_os_str().eq_ignore_ascii_case(path.as_os_str())
            }) {
                let result = read_file(&path);
                self.files.push((path, result));
            }
        }
        if let Err(e) = names(&self.files) {
            self.files.truncate(before);
            return Err(e);
        }
        if self.selected.is_none() && !self.files.is_empty() {
            self.selected = Some(0);
        }
        self.select_default_preset();
        Ok(())
    }

    fn create(&mut self) -> Result<Option<Action>, String> {
        let Some(mut path) = rfd::FileDialog::new()
            .set_title(tr!(new))
            .add_filter(tr!(preset_template), &["rgpreset"])
            .set_file_name(tr!(preset_filename))
            .save_file()
        else {
            return Ok(None);
        };
        if path.extension().is_none() {
            path.set_extension("rgpreset");
        }
        let available = names(&self.files)?;
        let base = path.file_stem().unwrap_or_default().to_string_lossy();
        let mut name = base.to_string();
        let mut suffix = 2;
        while available.contains(name.as_str()) {
            name = format!("{base} {suffix}");
            suffix += 1;
        }
        let escaped = serde_json::to_string(&name).map_err(|e| e.to_string())?;
        let source = format!("preset {escaped} {{\n    area screen(0, 0, 1, 1);\n    script {{\n        return;\n    }}\n}}\n");
        std::fs::File::create_new(&path)
            .and_then(|mut file| file.write_all(source.as_bytes()))
            .map_err(|e| e.to_string())?;
        self.selected = Some(self.files.len());
        self.files.push((path, Ok(vec![name])));
        Ok(Some(Action::Edit))
    }

    fn add_binding(&mut self) {
        let preset = self
            .selected
            .and_then(|index| self.files[index].1.as_ref().ok()?.first())
            .or_else(|| {
                self.files
                    .iter()
                    .find_map(|(_, result)| result.as_ref().ok()?.first())
            })
            .cloned()
            .unwrap_or_default();
        self.focus = Some(self.bindings.len());
        self.bindings.push(Binding {
            preset,
            shortcut: String::new(),
        });
    }

    fn file_card(&self, ui: &mut Ui, index: usize, heading: &egui::FontId) -> egui::Response {
        let (path, names) = &self.files[index];
        let fill = if self.selected == Some(index) {
            ui.visuals().selection.bg_fill.gamma_multiply(0.35)
        } else {
            Color32::TRANSPARENT
        };
        let card = Frame::new()
            .fill(fill)
            .corner_radius(4)
            .inner_margin(6)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.;
                let title = path.file_name().unwrap_or_default().to_string_lossy();
                ui.add(Label::new(RichText::new(title).font(heading.clone())).truncate());
                ui.add(
                    Label::new(RichText::new(path.display().to_string()).weak().size(12.))
                        .truncate(),
                );
                match names {
                    Ok(names) => {
                        for name in names {
                            let shortcuts = self
                                .bindings
                                .iter()
                                .filter(|b| b.preset == *name && !b.shortcut.is_empty())
                                .map(|b| b.shortcut.as_str())
                                .collect::<Vec<_>>()
                                .join(", ");
                            ui.horizontal(|ui| {
                                ui.add(Label::new(name).wrap());
                                if !shortcuts.is_empty() {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.add(
                                            Label::new(RichText::new(shortcuts).weak().size(12.))
                                                .truncate(),
                                        );
                                    });
                                }
                            });
                        }
                    }
                    Err(error) => {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                }
            });
        ui.interact(
            card.response.rect,
            ui.make_persistent_id(("preset-file", index)),
            egui::Sense::click(),
        )
        .on_hover_text(path.display().to_string())
    }

    fn panel(&mut self, ui: &mut Ui) -> Option<Action> {
        ui.set_min_size(ui.available_size());
        ui.spacing_mut().button_padding = vec2(9., 4.);
        ui.spacing_mut().item_spacing = vec2(6., 6.);
        ui.spacing_mut().interact_size.y = 28.;
        let mut next = None;
        ui.horizontal(|ui| {
            if ui.button(tr!(import_template)).clicked() {
                if let Err(error) = self.import() {
                    self.error = error;
                }
            }
            if ui.button(tr!(new)).clicked() {
                match self.create() {
                    Ok(action) => next = action,
                    Err(error) => self.error = error,
                }
            }
            if ui
                .add_enabled(self.selected.is_some(), Button::new(tr!(edit)))
                .clicked()
            {
                next = Some(Action::Edit);
            }
            if ui
                .add_enabled(self.selected.is_some(), Button::new(tr!(remove)))
                .clicked()
            {
                if let Some(index) = self.selected {
                    drop(self.files.remove(index));
                    self.selected = (!self.files.is_empty()).then_some(0);
                    self.refresh();
                }
            }
        });
        ui.add_space(6.);
        let file_height = ((ui.available_height() - 94.) * 0.4).max(100.);
        let heading = emphasis_font(ui, 13.);
        Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(6)
            .inner_margin(4)
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("preset-files")
                    .auto_shrink([false, false])
                    .max_height(file_height - 10.)
                    .show(ui, |ui| {
                        for index in 0..self.files.len() {
                            let response = self.file_card(ui, index, &heading);
                            if response.clicked() {
                                self.selected = Some(index);
                            }
                            if response.double_clicked() {
                                next = Some(Action::Edit);
                            }
                        }
                    });
            });
        ui.add_space(6.);
        ui.label(RichText::new(tr!(preset_shortcuts)).font(heading));
        let height = ui.available_height() - if self.error.is_empty() { 42. } else { 70. };
        ScrollArea::vertical()
            .id_salt("preset-bindings")
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| self.shortcut_rows(ui));
        if !self.error.is_empty() {
            ui.add(
                Label::new(RichText::new(&self.error).color(ui.visuals().error_fg_color))
                    .truncate(),
            )
            .on_hover_text(&self.error);
        }
        ui.with_layout(Layout::right_to_left(Align::Max), |ui| {
            let save = Button::new(RichText::new(tr!(save_settings)).color(Color32::WHITE))
                .fill(ui.visuals().hyperlink_color);
            if ui.add(save).clicked() {
                next = Some(Action::Save);
            }
            if ui.button(tr!(cancel)).clicked() {
                next = Some(Action::Cancel);
            }
        });
        next
    }

    fn shortcut_rows(&mut self, ui: &mut Ui) {
        let heading = emphasis_font(ui, 13.);
        let remove_width = if crate::english() { 144. } else { 108. };
        let clear_width = 64.;
        let first = (ui.available_width() - remove_width - 12.) / 3.;
        let shortcut_width = first * 2. - clear_width - 6.;
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                vec2(first, 22.),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(first);
                    ui.label(RichText::new(tr!(preset)).font(heading.clone()));
                },
            );
            ui.label(RichText::new(tr!(shortcut)).font(heading));
        });
        let mut remove = None;
        let mut refresh = false;
        for (index, binding) in self.bindings.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let dropdown = crate::preferences::dropdown(("preset", index))
                    .width(first)
                    .selected_text(&binding.preset)
                    .truncate()
                    .show_ui(ui, |ui| {
                        for (_, result) in &self.files {
                            if let Ok(names) = result {
                                for name in names {
                                    if ui.selectable_label(binding.preset == *name, name).clicked()
                                    {
                                        binding.preset.clone_from(name);
                                        self.error.clear();
                                    }
                                }
                            }
                        }
                    });
                refresh |= dropdown.response.clicked();
                let recording = self.focus == Some(index);
                let text = if recording {
                    tr!(press_keys)
                } else {
                    &binding.shortcut
                };
                let field = ui.add_sized(
                    [shortcut_width, 28.],
                    Button::selectable(recording, text).truncate(),
                );
                if field.clicked() {
                    self.focus = Some(index);
                    field.request_focus();
                    self.error.clear();
                } else if recording && field.clicked_elsewhere() {
                    self.focus = None;
                } else if recording {
                    if !field.has_focus() {
                        field.request_focus();
                        field.scroll_to_me(None);
                    }
                    if let Some(key) = crate::preferences::key_event(ui) {
                        if matches!(key.as_str(), "Backspace" | "Delete") {
                            binding.shortcut.clear();
                        } else if !key.is_empty() {
                            binding.shortcut = key;
                        }
                        self.focus = None;
                        field.surrender_focus();
                    }
                }
                if ui
                    .add_sized([clear_width, 28.], Button::new(tr!(clear)))
                    .clicked()
                {
                    binding.shortcut.clear();
                    self.focus = Some(index);
                    self.error.clear();
                    field.request_focus();
                }
                if ui
                    .add_sized([remove_width, 28.], Button::new(tr!(remove_shortcut)))
                    .clicked()
                {
                    remove = Some(index);
                }
            });
        }
        if refresh {
            self.refresh();
            ui.ctx().request_repaint();
        }
        if let Some(index) = remove {
            self.bindings.remove(index);
            self.focus = None;
            self.error.clear();
        }
        if ui.button(tr!(add_shortcut)).clicked() {
            self.add_binding();
            ui.ctx().request_repaint();
        }
        ui.label(
            RichText::new(tr!(recorder_assign_shortcut_hint))
                .weak()
                .size(12.),
        );
    }
}
