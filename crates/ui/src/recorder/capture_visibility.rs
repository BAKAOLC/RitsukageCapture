use super::{CaptureApp, Options, Recorder};
use egui::{vec2, Align, Context, Frame, Layout, Rect, ViewportBuilder, ViewportId};

#[derive(Default)]
pub(super) struct Visibility {
    pub(super) pending: Option<Box<Options>>,
    remember: bool,
    hide: bool,
    hidden: bool,
    #[cfg(windows)]
    excluded: bool,
    may_hide_window: bool,
}

#[derive(Clone, Copy)]
enum Decision {
    Hide,
    Show,
    Cancel,
}

struct Overlap {
    unknown: bool,
    intersects: bool,
    prompt: bool,
}

pub(crate) fn panel_clear(ctx: &Context, target: ritsukage_desktop::Target) -> bool {
    !overlap(ctx, target).intersects
}

fn overlap(ctx: &Context, target: ritsukage_desktop::Target) -> Overlap {
    if target.window.is_some() && target.desktop_region.is_none() && target.control.is_none() {
        return Overlap {
            unknown: false,
            intersects: false,
            prompt: false,
        };
    }
    if ritsukage_desktop::portal_session() {
        return Overlap {
            unknown: true,
            intersects: true,
            prompt: true,
        };
    }
    let toolbar = ctx.input(|i| i.viewport().outer_rect.or(i.viewport().inner_rect));
    if let (Some(bar), Some([x, y, w, h])) = (toolbar, target.bounds().ok()) {
        let ppp = if cfg!(target_os = "macos") {
            ctx.zoom_factor()
        } else {
            ctx.pixels_per_point()
        };
        let capture = Rect::from_min_size(egui::pos2(x as f32, y as f32), vec2(w as f32, h as f32));
        let bar = Rect::from_min_max(bar.min * ppp, bar.max * ppp);
        let common = capture.intersect(bar);
        return Overlap {
            unknown: false,
            intersects: common.is_positive(),
            prompt: common.width() > 0. && common.height() > bar.height() * 0.5,
        };
    }
    Overlap {
        unknown: true,
        intersects: true,
        prompt: true,
    }
}

impl CaptureApp {
    pub(super) fn toolbar_capture_preference(&mut self, ctx: &Context) {
        let target = self.recording_target();
        let visibility = &mut self.recorder.visibility;
        let Some(options) = &visibility.pending else {
            return;
        };
        let source = ritsukage_desktop::Target {
            cursor: target.cursor,
            ..options.target
        };
        if ctx.input(|i| i.viewport().close_requested()) || self.recording || source != target {
            *visibility = Visibility::default();
            return;
        }
        let overlap = overlap(ctx, options.target);
        let selected = match self.settings.system.toolbar_capture_mode {
            2 => Some(Decision::Hide),
            1 => Some(Decision::Show),
            _ if overlap.prompt => {
                choose_visibility(ctx, overlap.unknown, &mut visibility.remember)
            }
            _ => Some(Decision::Show),
        };
        let Some(decision) = selected else {
            return;
        };
        let Some(options) = visibility.pending.take() else {
            return;
        };
        if matches!(decision, Decision::Cancel) {
            *visibility = Visibility::default();
            return;
        }
        visibility.hide = matches!(decision, Decision::Hide);
        if visibility.remember {
            self.settings.system.toolbar_capture_mode = if visibility.hide { 2 } else { 1 };
        }
        // When affinity is unavailable, retain access to Stop through the tray.
        visibility.may_hide_window =
            overlap.intersects && (self.tray_error.is_none() || options.duration_ms.is_some());
        visibility.hidden = !cfg!(windows) && visibility.hide && visibility.may_hide_window;
        self.start_recording(*options);
        if self.action.is_none() {
            self.recorder.recording_notice = Some(self.output_message.clone());
        }
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}

impl Recorder {
    pub(crate) fn hide_capture_controls(&self) -> bool {
        self.screenshot_target.is_some() && self.visibility.hidden
    }

    pub(crate) fn allow_capture_toolbar(&mut self, _ctx: &Context) -> bool {
        #[cfg(windows)]
        if self.visibility.hide && !self.visibility.excluded {
            self.visibility.excluded = super::exclude_controls().unwrap_or(false);
            if !self.visibility.excluded && self.visibility.may_hide_window {
                self.visibility.hidden = true;
                _ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                _ctx.request_repaint_of(ViewportId::ROOT);
                return false;
            }
        }
        true
    }
}

fn choose_visibility(ctx: &Context, unknown: bool, remember: &mut bool) -> Option<Decision> {
    let size = vec2(480., if crate::english() { 204. } else { 178. });
    let placement = crate::tool_bounds(ctx, size, size);
    let builder = ViewportBuilder::default()
        .with_title(tr!(toolbar_visibility_during_capture))
        .with_position(placement.min)
        .with_inner_size(placement.size())
        .with_taskbar(false)
        .with_resizable(false)
        .with_always_on_top();
    crate::show_viewport(
        ctx,
        ViewportId::from_hash_of("recording-toolbar-capture"),
        builder,
        |ui, _| {
            if ui.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)) {
                return Some(Decision::Cancel);
            }
            Frame::central_panel(ui.style())
                .inner_margin(16)
                .show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    ui.spacing_mut().item_spacing = vec2(6., 12.);
                    ui.label(if unknown {
                        tr!(recording_hide_toolbar_prompt)
                    } else {
                        tr!(recording_toolbar_overlap_prompt)
                    });
                    ui.label(tr!(recording_toolbar_remote_warning));
                    ui.checkbox(remember, tr!(remember_my_choice));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(tr!(show_toolbar)).clicked() {
                            Some(Decision::Show)
                        } else if ui.button(tr!(hide_toolbar)).clicked() {
                            Some(Decision::Hide)
                        } else {
                            None
                        }
                    })
                    .inner
                })
                .inner
        },
    )
}
