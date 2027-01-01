use super::{Export, Published, Review, Save};
use egui::{vec2, Align, Button, Key, Layout, Ui, ViewportBuilder, ViewportCommand, ViewportId};
use std::{
    sync::{atomic::Ordering, mpsc::TryRecvError},
    time::Duration,
};

impl Review {
    pub(super) fn export_result(
        &mut self,
        ui: &Ui,
        auto_exit: &mut bool,
    ) -> Option<(Published, bool)> {
        let editable = self.editable_capture();
        let export = self.export.as_mut()?;
        let mut exit = None;
        if export.ready.is_none() {
            match export.done.try_recv() {
                Ok(Ok(target)) => {
                    export.ready = Some(target);
                    if *auto_exit || !editable {
                        exit = Some(*auto_exit);
                    }
                }
                Ok(Err(error)) => {
                    if !export.cancel.load(Ordering::Relaxed) {
                        self.notice = error;
                    }
                    self.export = None;
                    ui.ctx().request_repaint();
                    return None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.export = None;
                    self.notice = tr!(review_export_interrupted).into();
                    ui.ctx().request_repaint();
                    return None;
                }
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(50));
                    if !editable {
                        return None;
                    }
                }
            }
        }
        let exit = exit.or_else(|| export.dialog(ui, auto_exit, self.capture.as_ref()))?;
        let mode = export.mode;
        let target = export.ready.take()?;
        self.export = None;
        ui.ctx().request_repaint();
        let result = match target.publish(ui, mode, self.editable_capture()) {
            Ok(result) => result,
            Err(err) => {
                self.notice = err;
                return None;
            }
        };
        self.notice = match &result {
            Published::Copied => tr!(recording_copied).into(),
            Published::Saved(path, Some(e)) => tr!(review_saved_copy_failed, e, path[0].display()),
            Published::Saved(path, None) if mode == Save::Copy => {
                tr!(review_saved_and_copied, path[0].display())
            }
            Published::Saved(path, None) => {
                tr!(
                    review_saved_file,
                    path.iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(" · ")
                )
            }
        };
        Some((result, exit))
    }
}

impl Export {
    fn dialog(
        &self,
        parent: &Ui,
        auto_exit: &mut bool,
        capture: Option<&super::capture::Capture>,
    ) -> Option<bool> {
        let done = self.ready.is_some();
        let title = if done {
            tr!(export_complete)
        } else {
            tr!(review_export_in_progress)
        };
        let size = vec2(520., if done { 120. } else { 84. });
        let mut builder = ViewportBuilder::default()
            .with_title(title)
            .with_inner_size(size)
            .with_resizable(false)
            .with_maximize_button(false);
        if let Some(capture) = capture {
            builder = builder.with_position(capture.export_position(size));
        } else if let Some(rect) = parent.input(|i| i.viewport().inner_rect) {
            builder = builder.with_position(rect.center() - size * 0.5);
        }
        let id = ViewportId::from_hash_of("recording-review-export");
        let escape = parent.input(|i| i.key_pressed(Key::Escape));
        let mut exit = None;
        crate::show_viewport(parent.ctx(), id, builder, |ui, _| {
            let close = ui.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape));
            if close || escape {
                if done {
                    exit = Some(false);
                } else {
                    self.cancel.store(true, Ordering::Relaxed);
                    ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
                }
            }
            egui::Frame::new()
                .fill(ui.visuals().panel_fill)
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    ui.spacing_mut().item_spacing = vec2(6., 8.);
                    ui.spacing_mut().interact_size.y = 28.;
                    let progress = if done {
                        1.
                    } else {
                        self.progress.load(Ordering::Relaxed) as f32 / 1000.
                    };
                    ui.add(
                        egui::ProgressBar::new(progress)
                            .desired_height(20.)
                            .show_percentage(),
                    );
                    if done {
                        if ui
                            .checkbox(auto_exit, tr!(review_exit_after_encoding))
                            .changed()
                        {
                            ui.ctx().request_repaint_of(ViewportId::ROOT);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button(tr!(finish)).clicked() {
                                exit = Some(*auto_exit);
                            }
                            if ui.button(tr!(exit_record)).clicked() {
                                exit = Some(true);
                            }
                        });
                    } else {
                        ui.horizontal(|ui| {
                            if ui.button(tr!(minimize)).clicked() {
                                ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add_enabled(
                                        !self.cancel.load(Ordering::Relaxed),
                                        Button::new(tr!(cancel)),
                                    )
                                    .clicked()
                                {
                                    self.cancel.store(true, Ordering::Relaxed);
                                }
                            });
                        });
                    }
                });
        });
        exit
    }
}
