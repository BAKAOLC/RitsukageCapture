use super::{
    message,
    timeline::{Action, STRIP_HEIGHT},
    Editor, Icon, LoadTarget, Loading, Output, Panel, Session,
};
use egui::{pos2, vec2, Align, Button, DragValue, Label, Layout, Rect, RichText, Ui, UiBuilder};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc,
    },
};

const FOOTER_HEIGHT: f32 = 34.;

pub(super) fn timestamp(ms: u64) -> String {
    let seconds = ms / 1000;
    let minutes = seconds / 60;
    let hours = minutes / 60;
    if hours > 0 {
        format!(
            "{hours}:{:02}:{:02}.{:03}",
            minutes % 60,
            seconds % 60,
            ms % 1000
        )
    } else {
        format!("{:02}:{:02}.{:03}", minutes, seconds % 60, ms % 1000)
    }
}

fn pane(ui: &mut Ui, id: &'static str, rect: Rect) -> Ui {
    let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    child
}

fn operation_status(ui: &mut Ui, message: &str, progress: Option<f32>) -> bool {
    let mut cancel = false;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        cancel = ui.button(tr!(cancel)).on_hover_text("Esc").clicked();
        let width = (ui.available_width() * 0.34).min(240.);
        if let Some(value) = progress {
            ui.add(
                egui::ProgressBar::new(value)
                    .desired_width(width)
                    .desired_height(6.),
            );
        } else {
            // GIF decoders stream frames without a count. Show activity without
            // scanning the file a second time or inventing a percentage.
            let (track, _) = ui.allocate_exact_size(vec2(width, 6.), egui::Sense::hover());
            ui.painter()
                .rect_filled(track, 3., ui.visuals().extreme_bg_color);
            let phase = ui.input(|i| (i.time % 2.0 - 1.0).abs() as f32);
            let marker = Rect::from_min_size(
                track.min + vec2(phase * width * 0.72, 0.),
                vec2(width * 0.28, track.height()),
            );
            ui.painter()
                .rect_filled(marker, 3., ui.visuals().hyperlink_color);
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.add(Label::new(message).truncate())
                .on_hover_text(message);
        });
    });
    cancel
}

impl Editor {
    pub(super) fn animation_loading(
        &mut self,
        ui: &mut Ui,
        directory: &Path,
        message: &str,
    ) -> bool {
        let area = ui.available_rect_before_wrap();
        let mut body = ui.new_child(UiBuilder::new().max_rect(area).disabled());
        let _ = self.command_bar(&mut body, true);
        if self.session.is_some() {
            let _ = self.animation_layout(&mut body, directory, true);
        }
        let footer = Rect::from_min_max(pos2(area.left(), area.bottom() - FOOTER_HEIGHT), area.max);
        let mut bar = pane(ui, "animation-loading", footer.shrink2(vec2(8., 0.)));
        operation_status(&mut bar, message, None)
    }

    pub(super) fn animation_layout(
        &mut self,
        ui: &mut Ui,
        directory: &Path,
        loading: bool,
    ) -> Result<(), String> {
        let s = self.session.as_mut().unwrap();
        let before = s.timeline.current;
        let revision = s.doc.revision();
        if loading || s.canvas.has_draft() {
            s.timeline.stop();
        } else {
            s.timeline.advance(ui, &s.doc);
        }
        let displayed = s.timeline.current;
        if before != displayed {
            s.delay = s.doc.frames[displayed].delay_ms;
        }

        // Reserve the transport and filmstrip before laying out tool properties. Their
        // width and position must stay stable across playback, errors and long status text.
        let area = ui.available_rect_before_wrap();
        let bottom = area.bottom() - FOOTER_HEIGHT;
        let strip_height = (area.height() - FOOTER_HEIGHT - 110.).clamp(40., STRIP_HEIGHT);
        let strip = Rect::from_min_size(
            pos2(area.left() + 6., bottom - strip_height - 5.),
            vec2(area.width() - 12., strip_height),
        );
        let mut canvas = Rect::from_min_max(area.min, pos2(area.right(), strip.top() - 5.));
        let mut error = None;
        let side = s.sidebar.then(|| {
            let right = canvas.right();
            let width = 268.;
            canvas.max.x -= width + 6.;
            Rect::from_min_max(
                pos2(right - width, canvas.top()),
                pos2(right, canvas.bottom()),
            )
        });
        let mut surface = pane(ui, "animation-surface", canvas);
        let backdrop = egui::Color32::from_rgb(30, 32, 37);
        surface.visuals_mut().extreme_bg_color = backdrop;
        surface.painter().rect_filled(canvas, 0., backdrop);
        if let Err(e) = s
            .canvas
            .show(&mut surface, &s.doc, displayed, canvas.size())
        {
            error = Some(e);
        }
        if s.canvas.editing() {
            s.timeline.stop();
        }
        if let Some(bounds) = side {
            let mut props = pane(ui, "animation-properties", bounds);
            if let Err(e) = s.properties(&mut props, &mut self.output, directory, &mut self.status)
            {
                error = Some(e);
            }
        }
        let mut frames = pane(ui, "animation-filmstrip", strip);
        if s.canvas.has_draft() {
            frames.disable();
        }
        match s.timeline.strip(&mut frames, &s.doc) {
            Ok(Some(Action::Edit(Icon::Save))) => {
                s.timeline.stop();
                self.output.save(s, directory, ui);
            }
            Ok(Some(action)) => {
                if let Err(e) = s.run_frame_action(action) {
                    error = Some(e);
                }
                ui.ctx().request_repaint();
            }
            Ok(None) => {}
            Err(e) => error = Some(e),
        }
        if let Some(e) = error {
            self.status = e;
        }
        let footer = Rect::from_min_max(pos2(area.left(), bottom), area.max);
        ui.painter().hline(
            footer.x_range(),
            footer.top(),
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        if loading {
            return Ok(());
        }
        let mut bar = pane(ui, "animation-status", footer.shrink2(vec2(6., 0.)));
        s.status_bar(&mut bar, &mut self.output, &mut self.status);

        if (before != s.timeline.current || revision != s.doc.revision()) && !s.canvas.editing() {
            s.canvas.clear_history();
        }
        if displayed != s.timeline.current {
            s.delay = s.doc.frames[s.timeline.current].delay_ms;
            ui.ctx().request_repaint();
        }
        if let Some(paths) = s.timeline.import_paths.take() {
            let count = Arc::new(AtomicUsize::new(0));
            let progress = Arc::downgrade(&count);
            let import = s.doc.prepare_import(paths, move |n| {
                let Some(count) = progress.upgrade() else {
                    return false;
                };
                count.store(n, Ordering::Relaxed);
                true
            });
            let (tx, result) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(import().map_err(message));
            });
            self.loading = Some(Loading {
                target: LoadTarget::Insert,
                count,
                result,
            });
            ui.ctx().request_repaint();
        }
        Ok(())
    }
}

impl Session {
    pub(super) fn run_frame_action(&mut self, action: Action) -> Result<(), String> {
        let current = self.timeline.current;
        let count = self.doc.frames.len();
        self.timeline.stop();
        match action {
            Action::Edit(Icon::Undo) => self.apply_history(true, false),
            Action::Edit(Icon::Redo) => self.apply_history(false, true),
            Action::Edit(icon) => return self.frame_action(icon),
            Action::Timing => {
                self.panel = Panel::Timing;
                self.sidebar = true;
            }
            Action::Move { from, to } => {
                self.doc.move_frame(from, to).map_err(message)?;
                self.timeline.select(to);
            }
            Action::DeleteBefore | Action::DeleteAfter => {
                let before = matches!(action, Action::DeleteBefore);
                let indices: Vec<_> = if before {
                    0..current
                } else {
                    current + 1..count
                }
                .collect();
                if !indices.is_empty() {
                    self.doc.delete(&indices).map_err(message)?;
                    self.timeline.select(if before { 0 } else { current });
                }
            }
            Action::Reverse => {
                let selected: Vec<_> = if self.timeline.selected.len() == 1 {
                    (0..count).collect()
                } else {
                    self.timeline.selected.iter().copied().collect()
                };
                self.doc.reverse_frames(&selected).map_err(message)?;
                let i = selected.binary_search(&current).unwrap();
                let index = selected[selected.len() - 1 - i];
                if self.timeline.selected.len() == 1 {
                    self.timeline.select(index);
                } else {
                    self.timeline.set_primary(index);
                }
            }
        }
        self.delay = self.doc.frames[self.timeline.current].delay_ms;
        Ok(())
    }

    fn status_bar(&mut self, ui: &mut Ui, output: &mut Output, status: &mut String) {
        if let Some((completed, total)) = output.progress() {
            let message = tr!(animation_export_progress, completed, total);
            if operation_status(ui, &message, Some(completed as f32 / total as f32)) {
                output.cancel();
                *status = tr!(editor_export_canceled).into();
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(80));
            }
            return;
        }
        let draft = self.canvas.has_draft();
        self.timeline.refresh_times(&self.doc);
        let count = self.doc.frames.len();
        let compact = ui.available_width() < 820.;
        let show_zoom = ui.available_width() >= 650.;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            ui.spacing_mut().button_padding.x = 4.;
            ui.spacing_mut().interact_size.y = 28.;
            ui.add_enabled_ui(!draft, |ui| {
                for (icon, label, enabled) in self.timeline.navigation(count).into_iter().rev() {
                    let hint = match icon {
                        Icon::First => "Home",
                        Icon::Last => "End",
                        Icon::Previous => "←",
                        Icon::Next => "→",
                        _ => "Space",
                    };
                    let width = if compact { 30. } else { 38. };
                    let button = Button::image(icon.image(ui, 17.))
                        .image_tint_follows_text_color(true)
                        .frame_when_inactive(false)
                        .selected(icon == Icon::Pause)
                        .min_size(vec2(width, 28.));
                    if ui
                        .add_enabled(enabled, button)
                        .on_hover_text(format!("{label}  {hint}"))
                        .clicked()
                    {
                        self.timeline.navigate(icon, &self.doc);
                        ui.ctx().request_repaint();
                    }
                }
                ui.separator();
                let delay = self.doc.frames[self.timeline.current].delay_ms;
                let summary = if compact && count > 9_999 {
                    format!("/ {count}")
                } else {
                    format!("/ {count} · {delay} ms")
                };
                ui.add_sized(
                    [if compact { 92. } else { 114. }, 24.],
                    Label::new(summary).truncate(),
                )
                .on_hover_text(tr!(frame_count));
                let mut index = self.timeline.current + 1;
                let width = if count >= 10_000 { 64. } else { 48. };
                let input = ui
                    .add_sized([width, 24.], DragValue::new(&mut index).range(1..=count))
                    .on_hover_text(tr!(animation_go_to_frame_shortcut));
                if std::mem::take(&mut self.timeline.jump) {
                    input.request_focus();
                }
                if input.has_focus() || input.gained_focus() {
                    self.timeline.stop();
                }
                if input.changed() {
                    self.timeline.select(index - 1);
                }
                if self.timeline.selected.len() > 1 && ui.available_width() >= 455. {
                    ui.add_space(5.);
                    ui.label(
                        RichText::new(tr!(timeline_selection_count, self.timeline.selected.len()))
                            .small(),
                    )
                    .on_hover_text(tr!(timeline_selection_hint));
                }
            });
            ui.separator();
            if show_zoom {
                for (icon, label, keys) in [
                    (Icon::Fit, tr!(fit_to_window), "Ctrl+0"),
                    (Icon::Actual, tr!(actual_size), "Ctrl+1"),
                    (Icon::In, tr!(zoom_in), "Ctrl++"),
                ] {
                    if icon
                        .show(ui, "", false, true)
                        .on_hover_text(format!("{label}  {keys}"))
                        .clicked()
                    {
                        match icon {
                            Icon::Fit => self.canvas.fit(),
                            Icon::Actual => self.canvas.set_zoom(1.),
                            _ => self.canvas.set_zoom(self.canvas.zoom * 1.25),
                        }
                    }
                }
                let mut percent = self.canvas.zoom * 100.;
                if ui
                    .add_sized(
                        [66., 24.],
                        DragValue::new(&mut percent)
                            .range(0.1..=3200.)
                            .suffix("%")
                            .max_decimals(1)
                            .clamp_existing_to_range(false),
                    )
                    .on_hover_text(tr!(canvas_zoom_pan_hint))
                    .changed()
                {
                    self.canvas.set_zoom(percent / 100.);
                }
                if Icon::Out
                    .show(ui, "", false, true)
                    .on_hover_text(format!("{}  Ctrl+-", tr!(zoom_out)))
                    .clicked()
                {
                    self.canvas.set_zoom(self.canvas.zoom / 1.25);
                }
                ui.separator();
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.;
                if !compact || (status.is_empty() && !draft) {
                    if ui.available_width() >= 180. {
                        ui.label(format!(
                            "{} × {}",
                            self.doc.geometry.width, self.doc.geometry.height
                        ));
                    }
                    if ui.available_width() >= 74. {
                        ui.add(
                            Label::new(RichText::new(timestamp(self.timeline.duration())).weak())
                                .truncate(),
                        )
                        .on_hover_text(tr!(total_duration));
                    }
                }
                let text = if draft {
                    tr!(unapplied_draft)
                } else {
                    status.as_str()
                };
                if !text.is_empty() {
                    ui.add(Label::new(RichText::new(text).small()).truncate())
                        .on_hover_text(text);
                } else if ui.available_width() > 100. {
                    if let Some(path) = self.path.as_ref() {
                        if let Some(name) = path.file_name() {
                            ui.add(
                                Label::new(RichText::new(name.to_string_lossy()).weak()).truncate(),
                            )
                            .on_hover_text(path.display().to_string());
                        }
                    }
                }
            });
        });
    }
}
