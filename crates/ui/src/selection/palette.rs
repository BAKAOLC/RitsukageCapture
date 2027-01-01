//! Compact groups mirror ScreenshotToolCatalog. Layout uses a single physical
//! hit box for each icon, independent of the text font or display scale.
use super::*;
use crate::input_runtime::selection_shortcuts;
use egui::{Area, Frame, Popup, Response, Sense, TextureId};
use ritsukage_settings_core::annotation::{
    AnnotationSettings, ButtonVisibility, ToolbarTool, ACTION_COUNT,
};

mod commands;
mod customize;
mod effects;
mod strokes;
pub(crate) use customize::{customization_changed, customize_toolbar};

fn shortcut_tip(label: &str, command: &str) -> String {
    let keys = selection_shortcuts(command);
    if keys.is_empty() {
        label.to_owned()
    } else {
        format!("{label}\t{keys}")
    }
}

fn tool_info(tool: ToolbarTool) -> (usize, &'static str, &'static str) {
    use ToolbarTool::*;
    match tool {
        Rectangle => (1, tr!(geometry_shapes), "tool.rectangle"),
        Spotlight => (12, tr!(spotlight), "tool.spotlight"),
        Brush => (6, tr!(pencil), "tool.brush"),
        Highlight => (7, tr!(highlighter), "tool.highlight"),
        Arrow => (3, tr!(arrow), "tool.arrow"),
        Polyline => (5, tr!(polyline), "tool.polyline"),
        Magnifier => (13, tr!(magnifier), "tool.magnifier"),
        Text => (8, tr!(text), "tool.text"),
        Watermark => (14, tr!(watermark), "tool.watermark"),
        Number => (9, tr!(serial_number), "tool.number"),
        Mosaic => (10, tr!(mosaic), "tool.mosaic"),
        AutoMosaic => (17, tr!(auto_redact), "tool.automosaic"),
        Eraser => (15, tr!(eraser), "tool.eraser"),
    }
}

fn ungrouped(settings: &AnnotationSettings) -> impl Iterator<Item = ToolbarTool> + '_ {
    ToolbarTool::COLUMNS
        .iter()
        .copied()
        .flatten()
        .copied()
        .filter(|tool| {
            settings
                .tool_columns
                .as_ref()
                .is_some_and(|columns| !columns.iter().any(|c| c.contains(tool)))
        })
}

pub(crate) fn configure_tools(ctx: &Context, size: u32) {
    ctx.data_mut(|data| {
        let prefs =
            data.get_temp_mut_or_default::<Preferences>(egui::Id::unique("selection-tools"));
        prefs.extent = match size {
            0 => 24.,
            2 => 36.,
            _ => 28.,
        };
    });
}
pub(crate) const COLUMNS: [&[Tool]; 7] = [
    &[Tool::Rectangle, Tool::Spotlight],
    &[Tool::Pen, Tool::Marker],
    &[Tool::Arrow, Tool::Polyline, Tool::Magnify],
    &[Tool::Text, Tool::Watermark],
    &[Tool::Number],
    &[Tool::Mosaic],
    &[Tool::Eraser],
];

// A geometry or pixel tool's sub-mode belongs on its property strip.
pub(crate) fn canonical(tool: Tool) -> Tool {
    match tool {
        Tool::Ellipse => Tool::Rectangle,
        Tool::Line => Tool::Polyline,
        Tool::Blur | Tool::SmartErase => Tool::Mosaic,
        Tool::DeleteStroke => Tool::Eraser,
        _ => tool,
    }
}

pub(crate) fn variants(tool: Tool) -> &'static [Tool] {
    match canonical(tool) {
        Tool::Rectangle => &[Tool::Rectangle, Tool::Ellipse],
        Tool::Polyline => &[Tool::Polyline, Tool::Line],
        Tool::Mosaic => &[Tool::Mosaic, Tool::Blur, Tool::SmartErase],
        Tool::Eraser => &[Tool::Eraser, Tool::DeleteStroke],
        _ => &[],
    }
}

pub(crate) fn order<const N: usize>(indices: &[u8]) -> [usize; N] {
    let mut result = [0; N];
    let mut len = 0;
    for i in indices.iter().map(|&i| i as usize).chain(0..N) {
        if i < N && !result[..len].contains(&i) {
            result[len] = i;
            len += 1;
            if len == N {
                break;
            }
        }
    }
    result
}

#[derive(Clone, Copy, PartialEq)]
struct Preferences {
    extent: f32,
    above: bool,
    geometry: Tool,
    line: Tool,
    mosaic: Tool,
    eraser: Tool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            extent: 28.,
            above: false,
            geometry: Tool::Rectangle,
            line: Tool::Polyline,
            mosaic: Tool::Mosaic,
            eraser: Tool::Eraser,
        }
    }
}

impl Preferences {
    fn remember_variant(&mut self, tool: Tool) {
        match canonical(tool) {
            Tool::Rectangle => self.geometry = tool,
            Tool::Polyline => self.line = tool,
            Tool::Mosaic => self.mosaic = tool,
            Tool::Eraser => self.eraser = tool,
            _ => {}
        }
    }

    fn actual_tool(&self, choice: ToolbarTool) -> Option<Tool> {
        Some(match choice {
            ToolbarTool::Rectangle => self.geometry,
            ToolbarTool::Polyline => self.line,
            ToolbarTool::Mosaic => self.mosaic,
            ToolbarTool::Eraser => self.eraser,
            ToolbarTool::Brush => Tool::Pen,
            ToolbarTool::Highlight => Tool::Marker,
            ToolbarTool::Arrow => Tool::Arrow,
            ToolbarTool::Text => Tool::Text,
            ToolbarTool::Watermark => Tool::Watermark,
            ToolbarTool::Spotlight => Tool::Spotlight,
            ToolbarTool::Magnifier => Tool::Magnify,
            ToolbarTool::Number => Tool::Number,
            ToolbarTool::AutoMosaic => return None,
        })
    }
}

fn column(settings: &AnnotationSettings, index: usize) -> &[ToolbarTool] {
    settings.tool_columns.as_ref().map_or_else(
        || ToolbarTool::COLUMNS[index],
        |columns| columns[index].as_slice(),
    )
}

#[derive(Clone, Copy)]
enum Group {
    Handle,
    Tool(usize),
    History,
    Action(usize),
    More,
    Confirm,
}

const DROP: f32 = 18.;

struct Layout {
    groups: Vec<(Group, f32, bool)>,
    size: Vec2,
}

impl Layout {
    fn arrange(shot: bool, extent: f32, settings: &AnnotationSettings) -> Self {
        if !shot {
            return Self {
                groups: vec![(Group::Confirm, 0., false)],
                size: vec2(66., 32.),
            };
        }
        let mut groups = Vec::with_capacity(18);
        groups.push((Group::Handle, 0., false));
        let mut x = 14.;
        let add_column = |i| {
            if x > 14. {
                x += 2.;
            }
            groups.push((Group::Tool(i), x, false));
            x += extent
                + if column(settings, i).len() > 1 {
                    DROP
                } else {
                    0.
                };
        };
        if let Some(columns) = &settings.tool_columns {
            (0..columns.len()).for_each(add_column);
        } else {
            order::<7>(&settings.tool_order)
                .into_iter()
                .for_each(add_column);
        }
        x += 5.;
        groups.push((Group::History, x, true));
        x += extent + 5.;
        let mut divider = true;
        for index in order::<ACTION_COUNT>(&settings.action_order) {
            if settings.action_visibility[index] == ButtonVisibility::Toolbar {
                groups.push((Group::Action(index), x, divider));
                x += extent;
                divider = false;
            }
        }
        groups.push((Group::More, x, divider));
        Self {
            groups,
            size: vec2(x + extent, extent),
        }
    }
}

struct Placement {
    layout: Layout,
    bounds: Rect,
    zone: Rect,
    properties: bool,
    above: bool,
    row_offset: Vec2,
}

struct Palette {
    icons: TextureId,
    surface: Color32,
    line: Color32,
    ink: Color32,
    accent: Color32,
    hover: Color32,
    active: Color32,
}

impl Palette {
    fn new(ctx: &Context, icons: TextureId) -> Self {
        let style = ctx.global_style();
        let visuals = &style.visuals;
        let accent = visuals.hyperlink_color;
        Self {
            icons,
            surface: visuals.window_fill,
            line: visuals.widgets.noninteractive.bg_stroke.color,
            ink: visuals.widgets.noninteractive.fg_stroke.color,
            accent,
            hover: visuals.widgets.hovered.weak_bg_fill,
            active: accent.gamma_multiply(0.15),
        }
    }

    fn frame(&self, ui: &Ui) -> Frame {
        Frame::popup(ui.style())
            .fill(self.surface)
            .stroke(Stroke::new(1., self.line))
            .inner_margin(3)
            .corner_radius(8)
    }

    fn hit(&self, ui: &Ui, rect: Rect, label: &str, selected: bool, enabled: bool) -> Response {
        let response = ui.interact(
            rect,
            ui.scope_id().with(label),
            if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
        if selected || response.is_pointer_button_down_on() {
            ui.painter().rect_filled(rect, 4., self.active);
        } else if enabled && (response.hovered() || response.has_focus()) {
            ui.painter().rect_filled(rect, 4., self.hover);
        }
        if let Some((title, keys)) = label.split_once('\t') {
            response.on_hover_ui(|ui| {
                let title = ui.painter().layout_no_wrap(
                    title.to_owned(),
                    FontId::proportional(13.),
                    self.ink,
                );
                let gestures: Vec<_> = keys
                    .split(" / ")
                    .map(|key| {
                        ui.painter().layout_no_wrap(
                            key.to_owned(),
                            FontId::proportional(11.),
                            self.ink,
                        )
                    })
                    .collect();
                let row_width = gestures.iter().map(|g| g.size().x + 14.).sum::<f32>() - 4.;
                let height = gestures.iter().map(|g| g.size().y).fold(0., f32::max) + 6.;
                let width = title.size().x.max(row_width);
                let (_, bounds) = ui.allocate_space(vec2(width, title.size().y + 6. + height));
                ui.painter().galley(
                    bounds.center_top() - vec2(title.size().x / 2., 0.),
                    title,
                    self.ink,
                );
                let mut origin = bounds.left_bottom() + vec2((width - row_width) / 2., -height);
                for gesture in gestures {
                    let cell = Rect::from_min_size(origin, vec2(gesture.size().x + 10., height));
                    ui.painter()
                        .rect_stroke(cell, 3., (1., self.line), StrokeKind::Inside);
                    ui.painter()
                        .galley(cell.center() - gesture.size() / 2., gesture, self.ink);
                    origin.x = cell.right() + 4.;
                }
            })
        } else {
            response.on_hover_text(label)
        }
    }

    fn button(
        &self,
        ui: &Ui,
        rect: Rect,
        index: usize,
        label: &str,
        selected: bool,
        enabled: bool,
    ) -> Response {
        let hit = self.hit(ui, rect, label, selected, enabled);
        let color = if !enabled {
            self.ink.gamma_multiply(0.38)
        } else if selected || hit.hovered() {
            self.accent
        } else {
            self.ink
        };
        ui.painter()
            .image(self.icons, rect.shrink(6.), uv(index), color);
        hit
    }

    fn chevron(&self, ui: &Ui, rect: Rect, label: &str) -> Response {
        let hit = self.hit(ui, rect, label, false, true);
        let center = rect.center();
        ui.painter().add(egui::Shape::line(
            vec![
                center - vec2(3.5, 1.5),
                center + vec2(0., 2.),
                center + vec2(3.5, -1.5),
            ],
            Stroke::new(1.5, self.ink),
        ));
        hit
    }
}

pub(crate) fn uv(index: usize) -> Rect {
    let size = vec2(1. / 18., 0.5);
    let origin = pos2((index % 18) as f32 * size.x, (index / 18) as f32 * size.y);
    Rect::from_min_size(origin, size)
}

fn adjustment_button(ui: &mut Ui, focused: bool) -> Response {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let response = ui.add(
            egui::Button::new(tr!(adjust))
                .min_size(vec2(72., 28.))
                .selected(focused)
                .frame(false),
        );
        let ink = if response.hovered() {
            ui.visuals().hyperlink_color
        } else {
            ui.visuals().weak_text_color()
        };
        let origin = response.rect.left_center() - vec2(8., 0.);
        for (offset, x) in [(-4., -2.), (0., 2.), (4., -1.)] {
            let p = origin + vec2(0., offset);
            ui.painter().hline(p.x - 6. ..=p.x + 6., p.y, (1., ink));
            ui.painter().circle_filled(p + vec2(x, 0.), 1.65, ink);
        }
        if response.clicked() {
            ui.close();
        }
        response
    })
    .inner
}

fn menu_keys(ui: &mut Ui, index: &mut Option<usize>, count: usize) -> bool {
    use egui::Key;
    let mut activate = false;
    let mut close = false;
    ui.input_mut(|input| {
        input.events.retain(|event| {
            let egui::Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            match key {
                Key::Escape => close = !repeat,
                Key::Enter => {
                    if !repeat {
                        if index.is_some() {
                            activate = true;
                        } else {
                            *index = Some(0);
                        }
                    }
                }
                Key::Tab if cfg!(target_os = "macos") => {}
                Key::ArrowUp | Key::ArrowDown | Key::Tab => {
                    let previous = *key == Key::ArrowUp || *key == Key::Tab && modifiers.shift;
                    *index = Some(if previous {
                        (index.unwrap_or(0) + count - 1) % count
                    } else {
                        (index.unwrap_or(count - 1) + 1) % count
                    });
                }
                Key::ArrowLeft | Key::ArrowRight | Key::Home | Key::End => {}
                _ => return true,
            }
            false
        });
    });
    if close {
        ui.close();
    }
    activate && !close
}

pub(super) fn hover_panel(hit: &Response, popup: Popup<'_>, content: impl FnOnce(&mut Ui)) {
    let ctx = &hit.ctx;
    let id = popup.get_id();
    let start =
        hit.hovered() && !Popup::is_any_open(ctx) && ctx.memory(|m| m.top_modal_layer().is_none());
    let panel = popup
        .open_memory(start.then_some(egui::SetOpenCommand::Bool(true)))
        .show(content);
    if let Some(panel) = panel {
        let now = ctx.input(|i| i.time);
        let timer = id.with("dismiss");
        if hit.contains_pointer() || panel.response.contains_pointer() {
            ctx.data_mut(|d| d.remove::<f64>(timer));
        } else {
            let end = ctx.data_mut(|d| *d.get_temp_mut_or_insert_with::<f64>(timer, || now + 0.2));
            if now >= end {
                Popup::close_id(ctx, id);
                ctx.data_mut(|d| d.remove::<f64>(timer));
            } else {
                ctx.request_repaint_after(Duration::from_secs_f64(end - now));
            }
        }
    }
}

impl Selection {
    fn tool_column(
        &mut self,
        ui: &Ui,
        palette: &Palette,
        prefs: &Preferences,
        index: usize,
        anchor: Pos2,
        action: &mut Option<Action>,
        adjust: &mut bool,
    ) {
        let extent = prefs.extent;
        let group = column(&self.annotation, index);
        let first = group[0];
        let active = group
            .iter()
            .copied()
            .find(|&t| prefs.actual_tool(t) == Some(self.tool));
        let current = active
            .or_else(|| {
                self.annotation
                    .column_values
                    .get(&first)
                    .copied()
                    .filter(|choice| group.contains(choice))
            })
            .unwrap_or(first);
        let (icon, name, hint) = tool_info(current);
        let rect = Rect::from_min_size(anchor, Vec2::splat(extent));
        let hit = palette.button(
            ui,
            rect,
            icon,
            &shortcut_tip(name, hint),
            active.is_some(),
            true,
        );
        let mut next = None;
        let mut select = false;
        if hit.clicked() {
            if active.is_some() {
                self.tool = Tool::Move;
            } else if let Some(tool) = prefs.actual_tool(current) {
                self.tool = tool;
            } else {
                *action = Some(Action::Privacy);
            }
        }
        if group.len() < 2 {
            return;
        }
        let drop = palette.chevron(
            ui,
            Rect::from_min_size(rect.right_top(), vec2(DROP, extent)),
            &tr!(capture_tool_group_name, name),
        );
        if !self.capture.disable_mouse_wheel
            && !Popup::is_any_open(ui.ctx())
            && (hit.hovered() || drop.hovered())
        {
            let delta = ui.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::MouseWheel { delta, .. } if delta.y != 0. => Some(delta.y),
                    _ => None,
                })
            });
            if let Some(delta) = delta {
                let i = group.iter().position(|&t| t == current).unwrap();
                next =
                    Some(group[(i + if delta > 0. { group.len() - 1 } else { 1 }) % group.len()]);
                select = active.is_some();
            }
        }
        let toggle = drop.clicked()
            || ((hit.contains_pointer() || drop.contains_pointer())
                && ui.input(|input| input.pointer.secondary_pressed()));
        Popup::menu(&drop)
            .open_memory(toggle.then_some(egui::SetOpenCommand::Toggle))
            .align(egui::RectAlign::TOP_START)
            .width(184.)
            .frame(palette.frame(ui))
            .gap(4.)
            .show(|ui| {
                ui.set_width(176.);
                ui.spacing_mut().item_spacing.y = 1.;
                let focus_id = drop.id.with("tool-choice");
                let mut focus = if toggle {
                    None
                } else {
                    ui.data(|d| d.get_temp::<usize>(focus_id))
                };
                let activate = menu_keys(ui, &mut focus, group.len() + 1);
                let moved = ui.input(|i| i.pointer.delta() != Vec2::ZERO);
                for (row, &choice) in group.iter().enumerate() {
                    let (index, title, shortcut) = tool_info(choice);
                    let glyph =
                        egui::Image::new((palette.icons, Vec2::splat(extent - 12.))).uv(uv(index));
                    let button = egui::Button::image_and_text(glyph, title)
                        .image_tint_follows_text_color(true)
                        .shortcut_text(selection_shortcuts(shortcut))
                        .selected(active == Some(choice) || focus == Some(row))
                        .min_size(vec2(176., extent));
                    let response = ui.add(button);
                    if moved && response.hovered() {
                        focus = Some(row);
                    }
                    if response.clicked_by(egui::PointerButton::Primary)
                        || activate && focus == Some(row)
                    {
                        next = Some(choice);
                        select = true;
                        ui.close();
                    }
                }
                let item = adjustment_button(ui, focus == Some(group.len()));
                if moved && item.hovered() {
                    focus = Some(group.len());
                }
                if item.clicked_by(egui::PointerButton::Primary)
                    || activate && focus == Some(group.len())
                {
                    *adjust = true;
                    ui.close();
                }
                ui.data_mut(|data| {
                    if let Some(row) = focus {
                        data.insert_temp(focus_id, row);
                    } else {
                        data.remove::<usize>(focus_id);
                    }
                });
            });
        if let Some(choice) = next {
            if first == choice {
                self.annotation.column_values.remove(&first);
            } else {
                self.annotation.column_values.insert(first, choice);
            }
            if select {
                if let Some(tool) = prefs.actual_tool(choice) {
                    self.tool = tool;
                } else {
                    *action = Some(Action::Privacy);
                }
            }
        }
    }

    fn more(
        &mut self,
        ui: &mut Ui,
        palette: &Palette,
        prefs: &Preferences,
        action: &mut Option<Action>,
        adjust: &mut bool,
    ) {
        let extent = prefs.extent + 3.;
        let width = 5. * extent + 16.;
        ui.set_width(width);
        ui.spacing_mut().item_spacing = Vec2::splat(4.);
        let actions = order::<ACTION_COUNT>(&self.annotation.action_order);
        let visibility = self.annotation.action_visibility;
        let mut slots = actions
            .into_iter()
            .filter(|&i| visibility[i] == ButtonVisibility::MoreMenu)
            .peekable();
        while slots.peek().is_some() {
            ui.horizontal(|ui| {
                for index in slots.by_ref().take(5) {
                    let (_, rect) = ui.allocate_space(Vec2::splat(extent));
                    commands::command(index).button(ui, palette, rect, self, action, true);
                }
            });
        }
        if ungrouped(&self.annotation).next().is_some() {
            ui.separator();
            let mut choice = None;
            let mut tools = ungrouped(&self.annotation).peekable();
            while tools.peek().is_some() {
                ui.horizontal(|ui| {
                    for tool in tools.by_ref().take(5) {
                        let (index, label, shortcut) = tool_info(tool);
                        let (_, rect) = ui.allocate_space(Vec2::splat(extent));
                        let selected = prefs.actual_tool(tool) == Some(self.tool);
                        if palette
                            .button(
                                ui,
                                rect,
                                index,
                                &shortcut_tip(label, shortcut),
                                selected,
                                true,
                            )
                            .clicked()
                        {
                            choice = Some(tool);
                            ui.close();
                        }
                    }
                });
            }
            if let Some(tool) = choice {
                if let Some(tool) = prefs.actual_tool(tool) {
                    self.tool = if tool == self.tool { Tool::Move } else { tool };
                } else {
                    *action = Some(Action::Privacy);
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        if self.hdr.is_some() {
            let mut color = self.output_color_mode();
            ui.horizontal(|ui| {
                for (value, label) in [(0, "SDR"), (1, "HDR"), (2, "SDR + HDR")] {
                    if ui.selectable_value(&mut color, value, label).changed() {
                        self.output_color = Some(color);
                    }
                }
            });
        }
        if !self.capture.show_secondary_buttons
            && self.history_image.is_none()
            && ui
                .add(
                    egui::Button::new(tr!(refresh_screen))
                        .shortcut_text(selection_shortcuts("refreshscreenshot")),
                )
                .clicked()
        {
            *action = Some(Action::Refresh);
            ui.close();
        }
        *adjust |= adjustment_button(ui, false).clicked();
    }

    fn annotation_menu(&mut self, ui: &mut Ui) {
        ui.set_min_width(180.);
        if ui
            .add_enabled(
                self.annotation.secondary_editing != 2
                    && (!self.marks.is_empty() || self.tool == Tool::Adjust),
                egui::Button::new(tr!(edit_marks))
                    .selected(self.tool == Tool::Adjust)
                    .shortcut_text(selection_shortcuts("togglesecondaryediting")),
            )
            .clicked()
        {
            self.tool = if self.tool == Tool::Adjust {
                Tool::Move
            } else {
                Tool::Adjust
            };
            ui.close();
        }
        if ui
            .add_enabled(
                !self.redo.is_empty(),
                egui::Button::new(tr!(redo)).shortcut_text(selection_shortcuts("redo")),
            )
            .clicked()
        {
            self.redo();
            ui.close();
        }

        if ui
            .add_enabled(
                !self.marks.is_empty(),
                egui::Button::new(if self.hide_marks {
                    tr!(show_annotations)
                } else {
                    tr!(hide_annotations)
                }),
            )
            .clicked()
        {
            self.hide_marks = !self.hide_marks;
            self.overlay.clear();
            self.tool = Tool::Move;
            ui.close();
        }
        if ui
            .add_enabled(
                self.marks.iter().any(|m| m.tool == Tool::Number),
                egui::Button::new(tr!(renumber)),
            )
            .clicked()
        {
            let labels = self
                .marks
                .iter()
                .enumerate()
                .filter(|(_, m)| m.tool == Tool::Number)
                .enumerate()
                .map(|(n, (i, _))| {
                    (
                        i,
                        (n + usize::from(!self.annotation.number_starts_at_zero)).to_string(),
                    )
                })
                .collect();
            let undo = self.change(Change::Renumber(labels));
            self.undo.push(undo);
            self.redo.clear();
            ui.close();
        }
        if ui
            .add_enabled(
                !self.marks.is_empty(),
                egui::Button::new(tr!(clear_marks))
                    .shortcut_text(selection_shortcuts("clearannotations")),
            )
            .clicked()
        {
            self.clear_marks();
            ui.close();
        }
        ui.separator();
        if ui
            .add(egui::Button::new(tr!(reselect)).shortcut_text(selection_shortcuts("clear")))
            .clicked()
        {
            self.reset();
            ui.close();
        }
    }

    fn placement(&self, map: RectTransform, zone: Rect, prefs: &Preferences) -> Placement {
        let current = map.transform_rect(self.selected.unwrap());
        let shot = self.is_screenshot();
        let manual = self.toolbar_origin.is_some();
        let zone = if self.screen && manual {
            *map.to()
        } else {
            zone
        };
        let layout = Layout::arrange(shot, prefs.extent, &self.annotation);
        let properties = shot && !matches!(self.property_tool(), Tool::Move | Tool::Adjust);
        let padding = if shot { 8. } else { 10. };
        let w = (layout.size.x + padding).min((zone.width() - 16.).max(padding + 1.));
        let h = layout.size.y + padding + if properties { 39. } else { 0. };
        let above = if self.toolbar_origin.is_none() {
            current.bottom() + 10. + h > zone.bottom() - 8.
        } else {
            prefs.above
        };
        let row_offset = if properties && above {
            vec2(0., 39.)
        } else {
            Vec2::ZERO
        };
        let y = if !above {
            current.bottom() + 10.
        } else if current.top() - h - 10. >= zone.top() + 8. {
            current.top() - h - 10.
        } else {
            current.bottom() - h - if shot { 0. } else { 10. }
        };
        let margin = if manual { 0. } else { 8. };
        let min = zone.min + Vec2::splat(margin);
        let max = (zone.max - vec2(w + margin, h + margin)).max(min);
        let anchor = self
            .toolbar_origin
            .map(|position| position - row_offset)
            .unwrap_or(pos2(current.right() - w, y))
            .max(min)
            .min(max);
        Placement {
            layout,
            bounds: Rect::from_min_size(anchor, vec2(w, h)),
            zone,
            properties,
            above,
            row_offset,
        }
    }

    pub(super) fn toolbar_bounds(&self, ctx: &Context, map: RectTransform, zone: Rect) -> Rect {
        if self.selected.is_none() || self.pick_window {
            return Rect::NOTHING;
        }
        let prefs = ctx
            .data(|d| d.get_temp::<Preferences>(egui::Id::unique("selection-tools")))
            .unwrap_or_default();
        self.placement(map, zone, &prefs).bounds
    }

    pub(super) fn toolbar(
        &mut self,
        ctx: &Context,
        map: RectTransform,
        zone: Rect,
        action: &mut Option<Action>,
    ) -> Rect {
        let shot = self.is_screenshot();
        let drag_id = egui::Id::unique("selection-toolbar-handle");
        let palette = Palette::new(
            ctx,
            self.toolbar_icons.get_or_insert_with(|| atlas(ctx)).id(),
        );
        let key = egui::Id::unique("selection-tools");
        let mut prefs = ctx
            .data(|d| d.get_temp::<Preferences>(key))
            .unwrap_or_default();
        let previous = prefs;
        let extent = prefs.extent;
        let Placement {
            layout,
            bounds,
            zone,
            properties,
            above,
            row_offset,
        } = self.placement(map, zone, &prefs);
        prefs.above = above;
        prefs.remember_variant(self.tool);
        let mut adjust_tools = false;
        let mut adjust_actions = false;
        let anchor = bounds.min;
        let area = Area::new(egui::Id::unique("selection-toolbar"))
            .fixed_pos(anchor)
            .default_width(bounds.width())
            .constrain_to(zone)
            .fade_in(false)
            .movable(false);
        let bar = area.show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(3., 3.);
            ui.spacing_mut().button_padding = vec2(5., 4.);
            let inner_width = (bounds.width() - 8.).max(1.);
            let properties_panel = |selection: &mut Selection, ui: &mut Ui| {
                palette.frame(ui).show(ui, |ui| {
                    ui.set_max_width(inner_width);
                    selection.properties(ui, &palette);
                });
            };
            if properties && above {
                properties_panel(self, ui);
            }
            let frame = if shot {
                palette.frame(ui)
            } else {
                palette.frame(ui).inner_margin(4).corner_radius(6)
            };
            frame.show(ui, |ui| {
                let mut commands = |ui: &mut Ui| {
                    let (_, row) = ui.allocate_space(layout.size);
                    for &(group, offset, divider) in &layout.groups {
                        let p = row.min + vec2(offset, 0.);
                        if divider {
                            ui.painter().line_segment(
                                [p + vec2(-2.5, 0.), p + vec2(-2.5, extent)],
                                Stroke::new(1., palette.line),
                            );
                        }
                        let button = Rect::from_min_size(p, Vec2::splat(extent));
                        match group {
                            Group::Handle => {
                                let rect = Rect::from_min_size(p, vec2(14., extent));
                                let drag = ui
                                    .interact(rect, drag_id, Sense::click_and_drag())
                                    .on_hover_text(tr!(capture_toolbar_move_reset_hint))
                                    .on_hover_cursor(egui::CursorIcon::Grab);
                                for x in [-2., 2.] {
                                    for y in [-5., 0., 5.] {
                                        ui.painter().circle_filled(
                                            rect.center() + vec2(x, y),
                                            1.2,
                                            palette.ink.gamma_multiply(0.56),
                                        );
                                    }
                                }
                                if drag.dragged() {
                                    self.toolbar_origin =
                                        Some(anchor + row_offset + drag.drag_delta());
                                }
                                if drag.double_clicked() {
                                    self.toolbar_origin = None;
                                }
                            }
                            Group::Tool(index) => {
                                self.tool_column(
                                    ui,
                                    &palette,
                                    &prefs,
                                    index,
                                    p,
                                    action,
                                    &mut adjust_tools,
                                );
                            }
                            Group::History => {
                                let undo = palette.button(
                                    ui,
                                    button,
                                    19,
                                    &shortcut_tip(tr!(undo), "undo"),
                                    false,
                                    !self.undo.is_empty(),
                                );
                                if undo.clicked() {
                                    self.undo();
                                }
                                let menu = undo.contains_pointer()
                                    && ctx.input(|i| i.pointer.secondary_clicked());
                                Popup::menu(&undo)
                                    .open_memory(menu.then_some(egui::SetOpenCommand::Toggle))
                                    .align(egui::RectAlign::TOP_START)
                                    .frame(palette.frame(ui))
                                    .show(|ui| self.annotation_menu(ui));
                            }
                            Group::Action(index) => {
                                commands::command(index)
                                    .button(ui, &palette, button, self, action, false);
                            }
                            Group::More => {
                                let more = palette.button(ui, button, 35, tr!(more), false, true);
                                let popup = Popup::menu(&more)
                                    .width(5. * (extent + 3.) + 24.)
                                    .align(if above {
                                        egui::RectAlign::TOP_END
                                    } else {
                                        egui::RectAlign::BOTTOM_END
                                    })
                                    .frame(palette.frame(ui))
                                    .gap(4.);
                                hover_panel(&more, popup, |ui| {
                                    egui::ScrollArea::vertical()
                                        .max_height((zone.height() - 144.).clamp(48., 420.))
                                        .show(ui, |ui| {
                                            self.more(
                                                ui,
                                                &palette,
                                                &prefs,
                                                action,
                                                &mut adjust_actions,
                                            )
                                        });
                                });
                            }
                            Group::Confirm => {
                                for (x, icon, label, key, command) in [
                                    (0., 34, tr!(confirm_button), "confirm", Action::Confirm),
                                    (34., 32, tr!(cancel), "cancel", Action::Cancel),
                                ] {
                                    let rect =
                                        Rect::from_min_size(p + vec2(x, 0.), Vec2::splat(32.));
                                    if palette
                                        .button(
                                            ui,
                                            rect,
                                            icon,
                                            &shortcut_tip(label, key),
                                            false,
                                            true,
                                        )
                                        .clicked()
                                    {
                                        *action = Some(command);
                                    }
                                }
                            }
                        }
                    }
                };
                if shot && layout.size.x > inner_width {
                    egui::ScrollArea::horizontal()
                        .id_salt("screenshot-toolbar-commands")
                        .max_width(inner_width)
                        .min_scrolled_width(1.)
                        .show(ui, commands);
                } else {
                    commands(ui);
                }
            });
            if properties && !above {
                properties_panel(self, ui);
            }
        });
        if prefs != previous {
            ctx.data_mut(|d| d.insert_temp(key, prefs));
        }
        if shot {
            customize_toolbar(ctx, &mut self.annotation, true, adjust_tools);
            customize_toolbar(ctx, &mut self.annotation, false, adjust_actions);
        }
        if shot
            && self.annotation.remember_last_tool
            && !matches!(self.tool, Tool::Move | Tool::Adjust)
        {
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique("selection-last-tool"), self.tool));
        }
        bar.response.rect
    }

    pub(super) fn property_tool(&self) -> Tool {
        self.focused_mark
            .map_or(self.tool, |index| self.marks[index].tool)
    }

    pub(super) fn current_style(&self, tool: Tool) -> ink::Style {
        self.focused_mark
            .map_or(self.styles[tool], |index| self.marks[index].style())
    }

    fn properties(&mut self, ui: &mut Ui, palette: &Palette) {
        let mut tool = self.property_tool();
        ui.spacing_mut().interact_size.y = 28.;
        ui.spacing_mut().slider_width = 84.;
        ui.horizontal(|ui| {
            for &variant in variants(tool) {
                let (icon, name, _) = variant.info();
                let (_, rect) = ui.allocate_space(Vec2::splat(28.));
                if palette
                    .button(ui, rect, icon, name, tool == variant, true)
                    .clicked()
                {
                    if canonical(tool) != Tool::Rectangle || self.focused_mark.is_none() {
                        self.focused_mark = None;
                        self.tool = variant;
                    }
                    tool = variant;
                }
            }
            if tool == Tool::DeleteStroke {
                if ui.button(tr!(clear_all_marks)).clicked() {
                    self.clear_marks();
                }
                return;
            }
            let mut style = self.current_style(tool);
            if effects::properties(
                ui,
                palette,
                tool,
                &mut style,
                self.annotation.maximum_brush_thickness,
            ) {
                self.store_style(ui.ctx(), tool, style);
                return;
            }
            strokes::properties(ui, palette, tool, &mut style);
            let (label, scale, base) = match tool {
                Tool::Number | Tool::Text | Tool::Watermark => (tr!(font_size), 3., 12.),
                Tool::Marker | Tool::Eraser => (tr!(stroke_width), 4., 5.),
                _ => (tr!(stroke_width), 1., 0.),
            };
            let min = base + 1.;
            let max = if tool == Tool::Pen {
                self.annotation.maximum_brush_thickness
            } else {
                base + 24. * scale
            };
            let mut size = (style.width * scale + base).max(min);
            if matches!(tool, Tool::Marker | Tool::Eraser) && style.effect.rectangle {
                ui.add_enabled(false, egui::DragValue::new(&mut size).fixed_decimals(0));
            } else if ui.available_width() < 226. {
                if ui
                    .add(
                        egui::DragValue::new(&mut size)
                            .range(min..=max)
                            .fixed_decimals(0),
                    )
                    .on_hover_text(label)
                    .changed()
                {
                    style.width = (size - base) / scale;
                }
            } else if ui
                .add(
                    egui::Slider::new(&mut size, min..=max)
                        .integer()
                        .text(label),
                )
                .changed()
            {
                style.width = (size - base) / scale;
            }
            if tool == Tool::Eraser {
                if ui.button(tr!(clear_all_marks)).clicked() {
                    self.clear_marks();
                }
            } else {
                ui.color_edit_button_srgba(&mut style.color)
                    .on_hover_text(tr!(color));
                let colors = &self.annotation.color_palette;
                let capacity = (ui.available_width() / 23.) as usize;
                let visible = if colors.len() > capacity {
                    capacity.saturating_sub(1)
                } else {
                    colors.len()
                };
                let swatch = |ui: &mut Ui, color: u32, selected: &mut Color32| {
                    let color = crate::dashboard::color(color);
                    let (rect, response) = ui.allocate_exact_size(Vec2::splat(20.), Sense::click());
                    ui.painter()
                        .circle(rect.center(), 7., color, Stroke::new(1., palette.line));
                    if color == *selected || response.hovered() {
                        ui.painter().circle_stroke(
                            rect.center(),
                            9.,
                            Stroke::new(1.5, palette.accent),
                        );
                    }
                    if response.clicked() {
                        *selected = color;
                    }
                    response.clicked()
                };
                for &color in &colors[..visible] {
                    swatch(ui, color, &mut style.color);
                }
                if visible < colors.len() {
                    let more = ui.small_button("…").on_hover_text(tr!(more_colors));
                    Popup::menu(&more).frame(palette.frame(ui)).show(|ui| {
                        for row in colors.chunks(8) {
                            ui.horizontal(|ui| {
                                for &color in row {
                                    if swatch(ui, color, &mut style.color) {
                                        ui.close();
                                    }
                                }
                            });
                        }
                    });
                }
            }
            self.store_style(ui.ctx(), tool, style);
        });
    }

    pub(super) fn store_style(&mut self, ctx: &Context, tool: Tool, style: ink::Style) {
        if let Some(index) = self.focused_mark {
            let mark = &self.marks[index];
            if mark.tool == tool && mark.style() == style {
                return;
            }
            let mut edited = mark.clone();
            edited.tool = tool;
            edited.color = style.color;
            edited.width = style.width;
            edited.fill = style.fill;
            edited.options.line = style.line;
            edited.options.effect = style.effect;
            if self.dragging_style {
                self.marks[index] = edited;
                self.overlay.clear();
            } else {
                self.modify(index, edited);
                self.dragging_style = ctx.input(|i| i.pointer.primary_down());
            }
        }
        if style != self.styles[tool] {
            if self.annotation.shared_color && self.styles[tool].color != style.color {
                self.styles.set_color(style.color);
            }
            self.styles[tool] = style;
            if canonical(tool) == Tool::Mosaic {
                for &other in variants(tool) {
                    self.styles[other].effect = style.effect;
                }
            }
            if let Some(mark) = self.line.as_mut().filter(|line| line.tool == tool) {
                mark.options.line = style.line;
                mark.color = style.color;
                mark.width = style.width;
            }
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique("selection-styles"), self.styles));
        }
    }
}
// Two rows of 18 glyphs at 2×. The PNG stores only
// coverage, so the same small texture supports both application themes.
pub(crate) fn atlas(ctx: &Context) -> TextureHandle {
    let mask = image::load_from_memory(include_bytes!("toolbar.png"))
        .expect(tr!(screenshot_icons))
        .into_luma8();
    let pixels = mask
        .into_raw()
        .into_iter()
        .map(Color32::from_white_alpha)
        .collect();
    ctx.load_texture(
        "selection-icons",
        ColorImage::new([864, 96], pixels),
        TextureOptions::LINEAR,
    )
}
