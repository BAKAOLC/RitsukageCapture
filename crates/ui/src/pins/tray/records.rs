use crate::{selection, CaptureApp, Target};
use egui::{
    vec2, Align, Button, Context, Frame, Key, Layout, Pos2, ViewportBuilder, ViewportCommand,
    ViewportId,
};

pub(super) struct ClearRecords {
    position: Pos2,
    screenshots: bool,
    regions: bool,
    history: bool,
    current: bool,
    focus: bool,
}

const SIZE: egui::Vec2 = vec2(340., 196.);

impl CaptureApp {
    pub(super) fn open_clear_records(&mut self, ctx: &Context) {
        let dialog = &mut self.pins.tray.records;
        if let Some(existing) = dialog {
            existing.focus = true;
        } else {
            let mut bounds = crate::tool_bounds(ctx, SIZE, SIZE);
            if self.root_visible {
                if let Some(owner) = ctx.input(|i| i.viewport().outer_rect) {
                    bounds.set_center(owner.center());
                }
            }
            *dialog = Some(ClearRecords {
                position: bounds.min,
                screenshots: false,
                regions: false,
                history: false,
                current: false,
                focus: true,
            });
        }
    }

    pub(crate) fn clear_records_open(&self) -> bool {
        self.pins.tray.records.is_some()
    }

    pub(crate) fn show_clear_records(&mut self, ctx: &Context) {
        if self.busy() || self.quit {
            self.pins.tray.records = None;
            return;
        }
        let Some(dialog) = self.pins.tray.records.as_mut() else {
            return;
        };
        let builder = ViewportBuilder::default()
            .with_title(tr!(clear_records))
            .with_position(dialog.position)
            .with_inner_size(SIZE)
            .with_taskbar(false)
            .with_resizable(false)
            .with_maximize_button(false)
            .with_minimize_button(false);
        let id = ViewportId::from_hash_of("clear-records");
        let mut cancel = false;
        let mut apply = false;
        let pins_ready = self.pins.loading.is_none();
        crate::show_viewport(ctx, id, builder, |ui, _| {
            if std::mem::take(&mut dialog.focus) {
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::Minimized(false));
                ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
            }
            cancel = ui.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape));
            Frame::central_panel(ui.style())
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    ui.spacing_mut().item_spacing = vec2(6., 4.);
                    ui.checkbox(&mut dialog.screenshots, tr!(screenshot_history));
                    ui.checkbox(&mut dialog.regions, tr!(selection_history));
                    ui.checkbox(&mut dialog.history, tr!(pin_history));
                    ui.checkbox(&mut dialog.current, tr!(pins_on_screen));
                    ui.add_space(8.);
                    let pins = dialog.history || dialog.current;
                    let enabled =
                        (dialog.screenshots || dialog.regions || pins) && (!pins || pins_ready);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        cancel |= ui.button(tr!(cancel)).clicked();
                        let button = ui.add_enabled(enabled, Button::new(tr!(clear)));
                        apply = button.clicked()
                            || (enabled && ui.input(|i| i.key_pressed(Key::Enter)));
                    });
                });
        });
        if cancel || apply {
            let selection = self.pins.tray.records.take().unwrap();
            if !cancel {
                self.clear_records(selection);
            }
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    fn clear_records(&mut self, request: ClearRecords) {
        if request.screenshots || request.regions {
            selection::clear_records(&self.ctx, request.screenshots, request.regions);
        }
        if request.regions {
            self.settings.last_area = None;
            self.last_screenshot = None;
            self.target = Target::default();
            self.persist();
        }
        if request.history {
            self.pins.closed.clear();
        }
        if request.current {
            while let Some(pin) = self.pins.active.last() {
                self.pins.close(pin.id, true);
            }
            self.pins.deferred.clear();
            self.pins.hidden_by_pin.clear();
        }
        self.output_message = tr!(records_cleared).into();
        if request.history || request.current {
            self.save_pin_session();
        }
    }
}
