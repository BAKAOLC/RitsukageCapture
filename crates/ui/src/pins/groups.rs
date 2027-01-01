use super::{CaptureApp, PinGroup, Pins};
use egui::{
    vec2, Align, Button, Context, Key, Layout, RichText, Sense, Ui, ViewportBuilder,
    ViewportCommand, ViewportId,
};

pub(super) fn title(name: &str) -> &str {
    if name.is_empty() {
        tr!(default_group)
    } else {
        name
    }
}

pub(super) fn rows(groups: &[PinGroup]) -> Vec<(&str, &str, Option<u32>)> {
    let mut result = Vec::with_capacity(groups.len() + 1);
    if !groups.iter().any(|g| g.id.is_empty()) {
        result.push(("", title(""), None));
    }
    result.extend(
        groups
            .iter()
            .map(|g| (g.id.as_str(), title(&g.name), g.color)),
    );
    result
}

pub(super) fn label<'a>(groups: &'a [PinGroup], id: &'a str) -> &'a str {
    title(
        groups
            .iter()
            .find(|g| g.id == id)
            .map_or(id, |g| g.name.as_str()),
    )
}

#[derive(Default)]
pub(super) struct Windows {
    manager: Option<Editor>,
    create: Option<Editor>,
    confirm: Option<Confirmation>,
    focus: bool,
}

struct Editor {
    id: String,
    name: String,
    color: u32,
    colored: bool,
    duplicate: bool,
    focus_name: bool,
    switch: bool,
    source: Option<u64>,
}

impl Editor {
    fn load(group: &PinGroup) -> Self {
        Self {
            id: group.id.clone(),
            name: title(&group.name).into(),
            color: group.color.unwrap_or(0xff3388ff),
            colored: group.color.is_some(),
            duplicate: false,
            focus_name: false,
            switch: false,
            source: None,
        }
    }

    fn fields(&mut self, ui: &mut Ui, creating: bool) -> bool {
        ui.label(if creating {
            tr!(pin_new_group_name_label)
        } else {
            tr!(pin_group_name_label)
        });
        let response = ui.add(
            egui::TextEdit::singleline(&mut self.name)
                .desired_width(f32::INFINITY)
                .char_limit(32767)
                .hint_text(tr!(enter_group_name)),
        );
        if std::mem::take(&mut self.focus_name) {
            response.request_focus();
        }
        if response.changed() {
            self.duplicate = false;
        }
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.colored, tr!(set_group_color));
            ui.add_enabled_ui(self.colored, |ui| {
                let [a, r, g, b] = self.color.to_be_bytes();
                let mut rgba = [r, g, b, a];
                if ui.color_edit_button_srgba_unmultiplied(&mut rgba).changed() {
                    let [r, g, b, a] = rgba;
                    self.color = u32::from_be_bytes([a, r, g, b]);
                }
                ui.spacing_mut().item_spacing.x = 3.;
                for color in [
                    0xfffa030f, 0xfff87610, 0xfff4cf51, 0xff72cc57, 0xff3388ff, 0xffd289e2,
                ] {
                    let (rect, response) = ui.allocate_exact_size(vec2(14., 16.), Sense::click());
                    ui.painter()
                        .rect_filled(rect, 2., crate::dashboard::color(color));
                    if response.hovered() || self.color == color {
                        ui.painter().rect_stroke(
                            rect.expand(1.),
                            2.,
                            (1., ui.visuals().text_color()),
                            egui::StrokeKind::Outside,
                        );
                    }
                    if response.clicked() {
                        self.color = color;
                    }
                }
            });
        });
        if creating {
            ui.checkbox(&mut self.switch, tr!(switch_to_the_new_group));
        }
        if self.duplicate {
            ui.colored_label(ui.visuals().error_fg_color, tr!(group_name_already_exists));
        }
        response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
    }

    fn valid(&mut self, groups: &[PinGroup], creating: bool) -> bool {
        let name = self.name.trim();
        self.duplicate = groups
            .iter()
            .any(|g| (creating || g.id != self.id) && title(&g.name) == name);
        !name.is_empty() && !self.duplicate
    }
}

struct Confirmation {
    id: String,
    remove: bool,
    transfer: bool,
    destination: String,
}

impl Pins {
    pub(super) fn group_counts(&self, id: &str) -> (usize, usize) {
        let current = self
            .active
            .iter()
            .chain(&self.deferred)
            .filter(|pin| pin.group == id)
            .count();
        let closed = self.closed.iter().filter(|pin| pin.group == id).count();
        (current, current + closed)
    }

    pub(super) fn switch_group(&mut self, id: String) {
        self.reveal_peers();
        for pin in self.active.iter_mut().chain(&mut self.deferred) {
            if pin.group == self.active_group {
                pin.hidden_in_group = !pin.visible;
            }
            pin.selected = false;
            pin.visible = pin.group == id && !pin.hidden_in_group;
        }
        self.active_group = id;
        self.suspended = false;
    }

    pub(super) fn move_selection_to(&mut self, source: u64, group: &str) {
        let Some(pin) = self.active.iter().find(|pin| pin.id == source) else {
            return;
        };
        let many = pin.selected;
        for pin in &mut self.active {
            if pin.id == source || (many && pin.selected) {
                if pin.group == self.active_group {
                    pin.hidden_in_group = !pin.visible && !self.hidden_by_pin.contains(&pin.id);
                }
                pin.group = group.to_owned();
                pin.visible = group == self.active_group && !pin.hidden_in_group;
                self.hidden_by_pin.retain(|id| *id != pin.id);
            }
            pin.selected = false;
        }
    }

    fn apply_confirmation(&mut self, command: &Confirmation, groups: &mut Vec<PinGroup>) {
        let id = &command.id;
        if command.transfer {
            for pin in self
                .active
                .iter_mut()
                .chain(&mut self.closed)
                .chain(&mut self.deferred)
            {
                if pin.group == *id {
                    if pin.group == self.active_group {
                        pin.hidden_in_group = !pin.visible && !self.hidden_by_pin.contains(&pin.id);
                    }
                    pin.group.clone_from(&command.destination);
                    pin.visible = command.destination == self.active_group && !pin.hidden_in_group;
                    pin.selected = false;
                }
            }
        } else {
            let ids = self
                .active
                .iter()
                .filter(|pin| pin.group == *id)
                .map(|pin| pin.id)
                .collect::<Vec<_>>();
            for id in ids {
                self.close(id, true);
            }
            self.closed.retain(|pin| pin.group != *id);
            self.deferred.retain(|pin| pin.group != *id);
        }
        if command.remove {
            groups.retain(|group| group.id != *id);
            if self.active_group == *id {
                self.switch_group(String::new());
            }
        }
    }
}

fn viewport(
    ctx: &Context,
    key: &str,
    title: &str,
    size: egui::Vec2,
    resize: bool,
    focus: bool,
    mut draw: impl FnMut(&mut Ui),
) -> bool {
    let minimum = if resize { vec2(520., 320.) } else { size };
    let bounds = crate::tool_bounds(ctx, size, minimum);
    let builder = ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(bounds.size())
        .with_position(bounds.min)
        .with_min_inner_size(minimum)
        .with_resizable(resize)
        .with_taskbar(false);
    crate::show_viewport(ctx, ViewportId::from_hash_of(key), builder, |ui, _| {
        if focus {
            ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
        }
        let close = ui.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape));
        egui::Frame::new()
            .fill(ui.visuals().panel_fill)
            .inner_margin(12.)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                ui.spacing_mut().item_spacing.y = 8.;
                draw(ui);
            });
        close
    })
}

fn danger(ui: &mut Ui, label: impl Into<String>) -> bool {
    ui.button(RichText::new(label.into()).color(ui.visuals().error_fg_color))
        .clicked()
}

#[derive(Clone, Copy)]
struct DragGroup(usize);

fn list(ui: &mut Ui, pins: &Pins, groups: &mut Vec<PinGroup>, editor: &mut Editor) -> bool {
    let mut reorder = None;
    let height = ui.available_height() - 38.;
    egui::Frame::group(ui.style())
        .inner_margin(3.)
        .show(ui, |ui| {
            ui.set_height(height - 8.);
            ui.set_min_width(ui.available_width());
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.;
                    if egui::DragAndDrop::has_payload_of_type::<DragGroup>(ui.ctx()) {
                        let clip = ui.clip_rect();
                        if let Some(pos) = ui
                            .input(|i| i.pointer.hover_pos())
                            .filter(|p| clip.contains(*p))
                        {
                            let dy = if pos.y < clip.top() + 24. {
                                20.
                            } else if pos.y > clip.bottom() - 24. {
                                -20.
                            } else {
                                0.
                            };
                            if dy != 0. {
                                ui.scroll_with_delta(vec2(0., dy));
                                ui.ctx()
                                    .request_repaint_after(std::time::Duration::from_millis(50));
                            }
                        }
                    }
                    for (index, group) in groups.iter().enumerate() {
                        let (current, total) = pins.group_counts(&group.id);
                        let active = group.id == pins.active_group;
                        let (rect, response) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 30.),
                            Sense::click_and_drag(),
                        );
                        response.dnd_set_drag_payload(DragGroup(index));
                        let painter = ui.painter_at(rect);
                        if editor.id == group.id || response.hovered() {
                            let bg = if editor.id == group.id {
                                ui.visuals().selection.bg_fill
                            } else {
                                ui.visuals().widgets.hovered.weak_bg_fill
                            };
                            painter.rect_filled(rect, 3., bg);
                        }
                        if response.dnd_hover_payload::<DragGroup>().is_some() {
                            let after = ui.input(|i| {
                                i.pointer
                                    .hover_pos()
                                    .is_some_and(|p| p.y >= rect.center().y)
                            });
                            let y = if after {
                                rect.bottom() - 1.
                            } else {
                                rect.top() + 1.
                            };
                            painter.hline(rect.x_range(), y, (2., ui.visuals().hyperlink_color));
                            if let Some(source) = response.dnd_release_payload::<DragGroup>() {
                                let insertion = index + usize::from(after);
                                let target = insertion - usize::from(source.0 < insertion);
                                if source.0 != target {
                                    reorder = Some((source.0, target));
                                }
                            }
                        }
                        let center = rect.left_center() + vec2(13., 0.);
                        let color = group
                            .color
                            .map(crate::dashboard::color)
                            .unwrap_or(ui.visuals().text_color());
                        if active && group.color.is_none() {
                            painter.add(egui::Shape::line(
                                vec![
                                    center + vec2(-6., 0.),
                                    center + vec2(-2., 4.),
                                    center + vec2(6., -5.),
                                ],
                                (1.8, color),
                            ));
                        } else if group.color.is_some() {
                            if active {
                                painter.circle_stroke(center, 8., (1.5, color));
                            }
                            painter.circle_filled(center, if active { 3. } else { 5. }, color);
                        }
                        let counts = painter.text(
                            rect.right_center() - vec2(6., 0.),
                            egui::Align2::RIGHT_CENTER,
                            format!("{current}/{total}"),
                            egui::FontId::proportional(13.),
                            ui.visuals().text_color(),
                        );
                        let text = egui::Rect::from_min_max(
                            rect.min + vec2(28., 0.),
                            egui::pos2(counts.left() - 6., rect.bottom()),
                        );
                        let title = RichText::new(title(&group.name));
                        ui.put(
                            text,
                            egui::Label::new(if active { title.strong() } else { title })
                                .truncate()
                                .selectable(false),
                        );
                        if response.clicked() || response.drag_started() {
                            *editor = Editor::load(group);
                        }
                    }
                });
        });
    if let Some((from, to)) = reorder {
        let moved = groups.remove(from);
        groups.insert(to, moved);
        return true;
    }
    false
}

impl Windows {
    pub(super) fn open(&self) -> bool {
        self.manager.is_some() || self.create.is_some() || self.confirm.is_some()
    }

    pub(super) fn create(&mut self, source: Option<u64>) {
        if self.create.is_some() {
            self.focus = true;
            return;
        }
        let mut editor = Editor::load(&PinGroup::default());
        editor.name.clear();
        editor.focus_name = true;
        editor.source = source;
        self.create = Some(editor);
    }

    fn show(&mut self, ctx: &Context, pins: &mut Pins, groups: &mut Vec<PinGroup>) -> bool {
        let mut dirty = false;
        let focus = std::mem::take(&mut self.focus);
        if let Some(editor) = &mut self.manager {
            let modal = self.create.is_some() || self.confirm.is_some();
            let mut create = false;
            let close = viewport(
                ctx,
                "pin-group-manager",
                tr!(manage_pin_groups),
                vec2(600., 420.),
                true,
                focus && !modal,
                |ui| {
                    if modal {
                        ui.disable();
                    }
                    let size = ui.available_size();
                    let left = ((size.x - 12.) * 0.4).floor();
                    ui.spacing_mut().item_spacing.x = 12.;
                    ui.horizontal_top(|ui| {
                        ui.allocate_ui_with_layout(
                            vec2(left, size.y),
                            Layout::top_down(Align::Min),
                            |ui| {
                                dirty |= list(ui, pins, groups, editor);
                                create = ui
                                    .add_sized([left, 30.], Button::new(tr!(create_pin_group)))
                                    .clicked();
                            },
                        );
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.;
                            let enter = editor.fields(ui, false);
                            if (ui
                                .add_enabled(
                                    !editor.name.trim().is_empty(),
                                    Button::new(tr!(apply_changes)),
                                )
                                .clicked()
                                || enter)
                                && editor.valid(groups, false)
                            {
                                if let Some(group) = groups.iter_mut().find(|g| g.id == editor.id) {
                                    group.name = editor.name.trim().to_owned();
                                    group.color = editor.colored.then_some(editor.color);
                                    dirty = true;
                                }
                            }
                            if editor.id.is_empty() {
                                ui.colored_label(
                                    ui.visuals().error_fg_color,
                                    tr!(pin_default_group_protected),
                                );
                            }
                            let remove = !editor.id.is_empty() && danger(ui, tr!(remove_group));
                            if remove || danger(ui, tr!(clear_group_pins)) {
                                self.confirm = Some(Confirmation {
                                    id: editor.id.clone(),
                                    remove,
                                    transfer: false,
                                    destination: String::new(),
                                });
                            }
                        });
                    });
                },
            );
            if close && !modal {
                self.manager = None;
            }
            if create {
                self.create(None);
            }
        }
        if let Some(editor) = &mut self.create {
            let mut submit = false;
            let mut cancel = false;
            let close = viewport(
                ctx,
                "pin-group-create",
                tr!(create_pin_group),
                vec2(360., 218.),
                false,
                focus,
                |ui| {
                    submit = editor.fields(ui, true);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        cancel = ui.button(tr!(cancel)).clicked();
                        submit |= ui
                            .add_enabled(!editor.name.trim().is_empty(), Button::new(tr!(create)))
                            .clicked();
                    });
                },
            );
            if close || cancel {
                self.create = None;
            } else if submit && editor.valid(groups, true) {
                let group = PinGroup::new(
                    editor.name.trim().to_owned(),
                    editor.colored.then_some(editor.color),
                );
                if let Some(source) = editor.source {
                    pins.move_selection_to(source, &group.id);
                }
                if editor.switch {
                    pins.switch_group(group.id.clone());
                }
                if self.manager.is_some() {
                    self.manager = Some(Editor::load(&group));
                }
                groups.push(group);
                self.create = None;
                dirty = true;
            }
        }
        if let Some(command) = &mut self.confirm {
            let mut confirm = false;
            let mut cancel = false;
            let title = if command.remove {
                tr!(confirm_removal)
            } else {
                tr!(confirm_clear)
            };
            let close = viewport(
                ctx,
                "pin-group-confirm",
                title,
                vec2(420., if command.remove { 214. } else { 150. }),
                false,
                focus,
                |ui| {
                    let name = label(groups, &command.id);
                    ui.label(if command.remove {
                        tr!(pin_confirm_remove_group, name)
                    } else {
                        tr!(pin_confirm_clear_group, name)
                    });
                    if !command.transfer {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            tr!(pin_irreversible_deletion_warning),
                        );
                    }
                    if command.remove {
                        ui.checkbox(&mut command.transfer, tr!(pin_move_entire_group_to));
                        ui.add_enabled_ui(command.transfer, |ui| {
                            egui::ComboBox::from_id_salt("group-destination")
                                .width(ui.available_width())
                                .selected_text(label(groups, &command.destination))
                                .show_ui(ui, |ui| {
                                    for group in groups.iter().filter(|g| g.id != command.id) {
                                        ui.selectable_value(
                                            &mut command.destination,
                                            group.id.clone(),
                                            self::title(&group.name),
                                        );
                                    }
                                });
                        });
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        cancel = ui.button(tr!(cancel)).clicked();
                        confirm = danger(
                            ui,
                            if command.remove {
                                tr!(pin_remove_named_group, name)
                            } else {
                                tr!(pin_clear_named_group, name)
                            },
                        );
                    });
                },
            );
            if confirm {
                pins.apply_confirmation(command, groups);
                if command.remove {
                    self.manager = groups.first().map(Editor::load);
                }
                dirty = true;
            }
            if close || cancel || confirm {
                self.confirm = None;
            }
        }
        dirty
    }
}

impl CaptureApp {
    pub(super) fn manage_pin_groups(&mut self) {
        let windows = &mut self.pins.group_windows;
        if windows.manager.is_none() {
            let active = &self.settings.pins.active_group;
            let group = self
                .settings
                .pins
                .groups
                .iter()
                .find(|g| g.id == *active)
                .cloned()
                .unwrap_or_default();
            windows.manager = Some(Editor::load(&group));
        }
        windows.focus = true;
        self.ctx.request_repaint();
    }

    pub(super) fn create_pin_group(&mut self) {
        self.pins.group_windows.create(None);
        self.ctx.request_repaint();
    }

    pub(super) fn show_pin_groups(&mut self, ctx: &Context) {
        if !self.pins.group_windows.open() {
            return;
        }
        let mut windows = std::mem::take(&mut self.pins.group_windows);
        let groups = &mut self.settings.pins.groups;
        let implicit = !groups.iter().any(|g| g.id.is_empty());
        if implicit {
            groups.insert(0, PinGroup::default());
        }
        let changed = windows.show(ctx, &mut self.pins, groups);
        if implicit && !changed {
            groups.remove(0);
        }
        if changed {
            self.settings
                .pins
                .active_group
                .clone_from(&self.pins.active_group);
            self.persist();
            self.sync_pin_preferences();
            ctx.request_repaint();
        }
        self.pins.group_windows = windows;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pins::{Content, Pin, PinName};

    #[test]
    fn move_and_remove_group_preserve_selection_scope_and_hidden_pins() {
        let mut pins = Pins::default();
        for id in 1..=3 {
            let mut pin = Pin::new(
                id,
                PinName::Clipboard,
                Content::Text(format!("{id}")),
                pins.prefs.clone(),
                pins.output_directory.clone(),
            );
            pin.selected = id != 3;
            pin.visible = id != 2;
            pins.active.push(pin);
        }
        pins.move_selection_to(1, "notes");
        assert_eq!(pins.group_counts("notes"), (2, 2));
        assert!(pins.active.iter().all(|pin| !pin.selected));
        pins.switch_group("notes".into());
        assert_eq!(
            pins.active.iter().map(|p| p.visible).collect::<Vec<_>>(),
            [true, false, false]
        );
        pins.close(1, false);
        assert_eq!(pins.group_counts("notes"), (1, 2));
        let mut groups = vec![
            PinGroup::default(),
            PinGroup {
                id: "notes".into(),
                name: "Notes".into(),
                color: None,
            },
        ];
        pins.apply_confirmation(
            &Confirmation {
                id: "notes".into(),
                remove: true,
                transfer: true,
                destination: String::new(),
            },
            &mut groups,
        );
        assert_eq!(groups.len(), 1);
        assert!(pins.active_group.is_empty());
        assert!(!pins.active[0].visible);
        assert!(pins.active[1].visible);
        assert_eq!(pins.restorable_count(), 1);
    }
}
