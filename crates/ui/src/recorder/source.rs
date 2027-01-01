use super::CaptureApp;
use egui::{Popup, PopupCloseBehavior, Response, ScrollArea, TextEdit, Ui};
use ritsukage_desktop::{portal_session, MonitorInfo, Target, WindowInfo};

#[derive(Default)]
pub(super) struct Sources {
    monitors: Vec<MonitorInfo>,
    windows: Vec<WindowInfo>,
    error: Option<String>,
    search: String,
    region: Option<(Target, Option<[i32; 4]>)>,
}

impl Sources {
    fn refresh(&mut self) {
        self.error = None;
        self.region = None;
        self.monitors = ritsukage_desktop::monitor_details().unwrap_or_else(|error| {
            self.error = Some(error.to_string());
            Vec::new()
        });
        self.windows = ritsukage_desktop::window_details().unwrap_or_else(|error| {
            self.error = Some(error.to_string());
            Vec::new()
        });
        self.windows.retain(|window| {
            !window.minimized && !window.title.is_empty() && window.pid != std::process::id()
        });
    }

    pub(super) fn label(&mut self, target: Target, units: bool) -> String {
        // Monitor and window crops are source-local. Show the signed desktop
        // origin used in the original recording window, without querying the
        // OS again for every preview frame.
        let pixels = if units { " px" } else { "" };
        if let Some([x, y, width, height]) =
            target.desktop_region.filter(|_| target.region.is_none())
        {
            return format!("{x}, {y} · {width} × {height}{pixels}");
        }
        if (target.region.is_some()
            || target.window.is_some()
            || target.control.is_some()
            || target.monitor.is_some())
            && !portal_session()
        {
            if self.region.as_ref().map(|(source, _)| *source) != Some(target) {
                self.region = Some((target, target.bounds().ok()));
            }
            if let Some((_, Some([x, y, width, height]))) = self.region {
                return format!("{x}, {y} · {width} × {height}{pixels}");
            }
        }
        if let Some([x, y, width, height]) = target.region {
            format!("{x}, {y} · {width} × {height}{pixels}")
        } else if portal_session() && target.window.is_some() {
            tr!(recording_choose_window_on_start).into()
        } else if portal_session() && target.monitor.is_some() {
            tr!(recording_choose_display_on_start).into()
        } else if let Some(id) = target.window {
            self.windows
                .iter()
                .find(|window| window.id == id)
                .map_or_else(
                    || tr!(recording_window_id, id),
                    |window| format!("{} × {} · {}", window.width, window.height, window.title),
                )
        } else if let Some(id) = target.control {
            tr!(recording_control_id, id)
        } else if let Some(id) = target.monitor {
            self.monitors
                .iter()
                .find(|monitor| monitor.id == id)
                .map_or_else(
                    || tr!(recording_display_id, id),
                    |monitor| {
                        format!(
                            "{} · {} × {}",
                            monitor.friendly_name, monitor.width, monitor.height
                        )
                    },
                )
        } else {
            tr!(select_a_recording_area).to_owned()
        }
    }
}

impl CaptureApp {
    pub(crate) fn has_target(&self) -> bool {
        Self::target_selected(self.recording_target())
    }

    pub(crate) fn target_selected(target: Target) -> bool {
        target.desktop_region.is_some()
            || target.region.is_some()
            || target.window.is_some()
            || target.control.is_some()
            || target.monitor.is_some()
    }

    pub(crate) fn prefers_window_selection(&self) -> bool {
        self.target.window.is_some()
            || self.target.control.is_some()
            || !Self::target_selected(self.target) && self.settings.prefer_window_source
    }

    pub(crate) fn remember_recording_source(&mut self) {
        self.settings.prefer_window_source =
            self.target.window.is_some() || self.target.control.is_some();
    }

    pub(super) fn source_menu(&mut self, button: &Response, video: bool) {
        if button.secondary_clicked() && !portal_session() {
            self.recorder.sources.search.clear();
            self.recorder.sources.refresh();
        }
        let width = if video { 365.0 } else { 246.0 };
        Popup::context_menu(button)
            .id(button.id.with("direct-source"))
            .width(width)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(width);
                ui.spacing_mut().interact_size.y = 24.0;
                if portal_session() {
                    // Wayland resolves the actual source ID only after authorization.
                    // The portal uses the requested source kind and ignores these IDs.
                    for (caption, window) in
                        [(tr!(full_display), false), (tr!(record_window), true)]
                    {
                        if ui
                            .button(caption)
                            .on_hover_text(tr!(recording_choose_source_on_start))
                            .clicked()
                        {
                            self.target = Target {
                                monitor: (!window).then_some(0),
                                window: window.then_some(0),
                                ..Default::default()
                            };
                            self.remember_recording_source();
                            self.output_message = tr!(ready).into();
                            ui.close();
                        }
                    }
                    return;
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.;
                    ui.spacing_mut().button_padding.x = 4.;
                    if ui.button(tr!(screen_area)).clicked() {
                        ui.close();
                        self.select_recorder_source(video, false);
                    }
                    if ui.button(tr!(record_window)).clicked() {
                        ui.close();
                        self.select_recorder_source(video, true);
                    }
                    if ui.button(tr!(refresh)).clicked() {
                        self.recorder.sources.refresh();
                    }
                });
                let sources = &mut self.recorder.sources;
                if let Some(error) = &sources.error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.add(
                    TextEdit::singleline(&mut sources.search)
                        .hint_text(tr!(recording_search_windows))
                        .desired_width(width - 12.0),
                );
                let query = sources.search.trim().to_lowercase();
                let mut selection = None;
                ScrollArea::vertical()
                    .max_height(if video { 280.0 } else { 215.0 })
                    .show(ui, |ui| {
                        ui.set_width(width - 14.0);
                        if query.is_empty() {
                            ui.strong(tr!(full_display));
                            for monitor in &sources.monitors {
                                let prefix = if monitor.primary {
                                    tr!(recording_primary_display_prefix)
                                } else {
                                    ""
                                };
                                let title = format!(
                                    "{prefix}{} · {} × {}",
                                    monitor.friendly_name, monitor.width, monitor.height
                                );
                                let tip = format!(
                                    "{title}  ({}, {})  {:.0}%  {:.1} Hz",
                                    monitor.x,
                                    monitor.y,
                                    monitor.scale_factor * 100.0,
                                    monitor.refresh_hz
                                );
                                if source_row(
                                    ui,
                                    title,
                                    tip,
                                    self.target.monitor == Some(monitor.id),
                                ) {
                                    selection = Some(Target {
                                        monitor: Some(monitor.id),
                                        ..Default::default()
                                    });
                                }
                            }
                            ui.separator();
                        }
                        ui.strong(tr!(record_window));
                        let mut found = false;
                        for window in &sources.windows {
                            if !query.is_empty()
                                && !window.title.to_lowercase().contains(&query)
                                && !window.app_name.to_lowercase().contains(&query)
                            {
                                continue;
                            }
                            found = true;
                            let tip = format!(
                                "{} · {} × {}
{}",
                                window.app_name, window.width, window.height, window.title
                            );
                            if source_row(
                                ui,
                                window.title.clone(),
                                tip,
                                self.target.window == Some(window.id),
                            ) {
                                selection = Some(Target {
                                    window: Some(window.id),
                                    ..Default::default()
                                });
                            }
                        }
                        if !found {
                            ui.weak(tr!(no_windows_available));
                        }
                    });
                if let Some(target) = selection {
                    self.target = target;
                    self.remember_recording_source();
                    self.settings.last_area = target.bounds().ok();
                    self.output_message = tr!(ready).into();
                    ui.close();
                }
            });
    }
}

fn source_row(ui: &mut Ui, title: String, tip: String, selected: bool) -> bool {
    ui.add(egui::Button::selectable(selected, title).truncate())
        .on_hover_text(tip)
        .clicked()
}
