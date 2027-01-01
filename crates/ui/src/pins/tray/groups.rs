use crate::CaptureApp;
use egui::{
    pos2, vec2, Align, Align2, Context, FontId, Key, Rect, Sense, Stroke, ViewportBuilder,
    ViewportId,
};
use std::time::{Duration, Instant};

#[cfg(windows)]
fn modifiers_held(_: &Context) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
        .into_iter()
        .any(|key| unsafe { GetAsyncKeyState(i32::from(key)) } < 0)
}

#[cfg(not(windows))]
fn modifiers_held(ctx: &Context) -> bool {
    ctx.input(|i| i.modifiers.any())
}

pub(super) struct Picker {
    groups: Vec<(String, String, Option<u32>)>,
    bounds: Rect,
    initial: usize,
    selected: usize,
    held: bool,
    focused: bool,
    reveal: bool,
    changed: Instant,
}

impl Picker {
    fn advance(&mut self, backward: bool) {
        let len = self.groups.len();
        self.selected = (self.selected + if backward { len - 1 } else { 1 }) % len;
        self.reveal = true;
        self.changed = Instant::now();
    }
}

impl CaptureApp {
    pub(super) fn advance_group_picker(&mut self, ctx: &Context) {
        let tray = &mut self.pins.tray;
        if let Some(picker) = &mut tray.picker {
            picker.advance(false);
            return;
        }
        let groups: Vec<_> = super::super::groups::rows(&self.settings.pins.groups)
            .into_iter()
            .map(|(id, title, color)| (id.to_owned(), title.to_owned(), color))
            .collect();
        let initial = groups
            .iter()
            .position(|(id, _, _)| *id == self.pins.active_group)
            .unwrap_or_default();
        let held = modifiers_held(ctx);
        let height = groups.len() as f32 * 32. + if held { 14. } else { 21. };
        let bounds = ritsukage_desktop::cursor_position()
            .ok()
            .and_then(|(x, y)| {
                let display = ritsukage_desktop::selection_monitors()
                    .ok()?
                    .into_iter()
                    .find(|m| {
                        x >= m.x
                            && x < m.x + m.width as i32
                            && y >= m.y
                            && y < m.y + m.height as i32
                    })?;
                let area = Rect::from_min_size(
                    pos2(display.x as f32, display.y as f32),
                    vec2(display.width as f32, display.height as f32),
                );
                let scale = if cfg!(target_os = "macos") {
                    ctx.zoom_factor()
                } else {
                    display.scale_factor * ctx.zoom_factor()
                };
                let size = vec2(220., height.min(area.height() / scale / 2.));
                Some(Rect::from_center_size(area.center() / scale, size))
            })
            .unwrap_or_else(|| {
                crate::tool_bounds(ctx, vec2(220., height.min(400.)), vec2(140., 46.))
            });
        tray.picker = Some(Picker {
            selected: (initial + 1) % groups.len(),
            groups,
            bounds,
            initial,
            held,
            focused: false,
            reveal: true,
            changed: Instant::now(),
        });
    }

    pub(crate) fn show_group_picker(&mut self, ctx: &Context) {
        if self.busy() || self.quit {
            self.pins.tray.picker = None;
            return;
        }
        let Some(picker) = &mut self.pins.tray.picker else {
            return;
        };
        let id = ViewportId::from_hash_of("pin-group-picker");
        let builder = ViewportBuilder::default()
            .with_title(tr!(switch_pin_group))
            .with_position(picker.bounds.min)
            .with_inner_size(picker.bounds.size())
            .with_decorations(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_transparent(true)
            .with_resizable(false);
        let mut accept = false;
        let mut cancel = false;
        crate::show_viewport(ctx, id, builder, |ui, _| {
            ui.input(|i| {
                cancel = i.viewport().close_requested() || i.key_pressed(Key::Escape);
                accept = i.key_pressed(Key::Enter) || picker.focused && !i.focused;
                picker.focused |= i.focused;
                if i.key_pressed(Key::ArrowUp) || i.key_pressed(Key::ArrowDown) {
                    picker.advance(i.key_pressed(Key::ArrowUp));
                }
            });
            if picker.held {
                accept |= !modifiers_held(ui.ctx());
            }
            egui::Frame::new()
                .inner_margin(6)
                .fill(ui.visuals().panel_fill)
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(6)
                .show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    ui.spacing_mut().item_spacing.y = 0.;
                    let height = ui.available_height() - if picker.held { 0. } else { 7. };
                    egui::ScrollArea::vertical()
                        .max_height(height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (i, (_, title, color)) in picker.groups.iter().enumerate() {
                                let title = title.as_str();
                                let (rect, response) = ui.allocate_exact_size(
                                    vec2(ui.available_width(), 32.),
                                    Sense::click(),
                                );
                                let selected = i == picker.selected;
                                response.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::Role::Button,
                                        true,
                                        selected,
                                        title,
                                    )
                                });
                                if response.clicked() {
                                    picker.selected = i;
                                    accept = true;
                                }
                                if selected && picker.reveal {
                                    response.scroll_to_me(Some(Align::Center));
                                }
                                let painter = ui.painter_at(rect);
                                if selected || response.hovered() {
                                    let bg = if selected {
                                        ui.visuals().selection.bg_fill
                                    } else {
                                        ui.visuals().widgets.hovered.weak_bg_fill
                                    };
                                    painter.rect_filled(rect, 4., bg);
                                }
                                let center = rect.left_center() + vec2(16., 0.);
                                let current = i == picker.initial;
                                if let Some(argb) = color {
                                    let color = crate::dashboard::color(*argb);
                                    if current {
                                        painter.circle_stroke(
                                            center,
                                            7.25,
                                            Stroke::new(1.5, color),
                                        );
                                    }
                                    painter.circle_filled(
                                        center,
                                        if current { 3. } else { 5. },
                                        color,
                                    );
                                } else if current {
                                    let stroke = Stroke::new(1.7, ui.visuals().hyperlink_color);
                                    painter.line_segment(
                                        [center + vec2(-6., 0.), center + vec2(-2., 4.)],
                                        stroke,
                                    );
                                    painter.line_segment(
                                        [center + vec2(-2., 4.), center + vec2(6., -4.)],
                                        stroke,
                                    );
                                }
                                let text = painter.text(
                                    center + vec2(18., 0.),
                                    Align2::LEFT_CENTER,
                                    title,
                                    FontId::proportional(13.),
                                    ui.visuals().text_color(),
                                );
                                if text.right() > rect.right() {
                                    response.on_hover_text(title);
                                }
                            }
                        });
                    picker.reveal = false;
                    if !picker.held {
                        let remaining = 1. - picker.changed.elapsed().as_secs_f32();
                        accept |= remaining <= 0.;
                        ui.add_space(4.);
                        let (mut bar, _) =
                            ui.allocate_exact_size(vec2(ui.available_width(), 3.), Sense::hover());
                        bar.set_width(bar.width() * remaining.max(0.));
                        ui.painter()
                            .rect_filled(bar, 1., ui.visuals().hyperlink_color);
                    }
                });
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        });
        if cancel || accept {
            let mut picker = self.pins.tray.picker.take().unwrap();
            if !cancel {
                let (id, _, _) = picker.groups.swap_remove(picker.selected);
                self.activate_pin_group(id);
            }
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    pub(super) fn activate_pin_group(&mut self, id: String) {
        if id == self.pins.active_group
            || (!id.is_empty() && !self.settings.pins.groups.iter().any(|g| g.id == id))
        {
            return;
        }
        self.pins.switch_group(id);
        self.settings
            .pins
            .active_group
            .clone_from(&self.pins.active_group);
        self.persist();
    }
}
