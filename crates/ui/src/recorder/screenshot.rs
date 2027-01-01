use super::{CaptureApp, Options, Ui};
use egui::{
    pos2, vec2, Align2, Color32, Context, FontId, Pos2, Rect, Response, Sense, StrokeKind, Vec2,
    ViewportBuilder, ViewportCommand, ViewportId,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

pub(super) mod camera;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub(crate) struct Preferences {
    fps: u32,
    delay_seconds: u32,
    pub(crate) quick: bool,
    quick_quality: u8,
    pub(crate) review_format: u8,
    pub(crate) review_quality: u8,
    pub(crate) progress_effects: crate::review::Progress,
    skip_quick_reminder: bool,
    quick_last_path: PathBuf,
    system_audio: bool,
    microphone: bool,
    record_keyboard_actions: bool,
    record_mouse_actions: bool,
    #[serde(with = "camera_settings")]
    camera: ritsukage_camera::CameraOptions,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            fps: 24,
            delay_seconds: 0,
            quick: false,
            quick_quality: 2,
            review_format: 0,
            review_quality: 1,
            progress_effects: Default::default(),
            skip_quick_reminder: false,
            quick_last_path: PathBuf::new(),
            system_audio: true,
            microphone: true,
            record_keyboard_actions: true,
            record_mouse_actions: true,
            camera: Default::default(),
        }
    }
}

// Preserve the original ScreenshotRecording.Camera paths for settings commands.
mod camera_settings {
    use ritsukage_camera::{CameraOptions, CameraShape, CameraSlot};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::{json, Value};

    pub(super) fn serialize<S: Serializer>(
        camera: &CameraOptions,
        out: S,
    ) -> Result<S::Ok, S::Error> {
        let save = |slot: &CameraSlot| {
            let [r, g, b] = slot.border_color;
            json!({
                "DeviceId": slot.device_id,
                "Shape": u8::from(slot.shape == CameraShape::Circle),
                "Size": slot.size,
                "BorderColor": u32::from_be_bytes([255, r, g, b]),
                "BorderWidth": slot.border_width,
                "Rotation": slot.rotation,
                "Mirrored": slot.mirrored,
                "Position": slot.position,
                "Pan": slot.pan
            })
        };
        json!({
            "Enabled": camera.enabled,
            "Primary": save(&camera.slots[0]),
            "Secondary": save(&camera.slots[1])
        })
        .serialize(out)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        input: D,
    ) -> Result<CameraOptions, D::Error> {
        let camera = Value::deserialize(input)?;
        let slot = |key: &str| {
            let v = &camera[key];
            let [_, r, g, b] =
                (v["BorderColor"].as_u64().unwrap_or(0xffff_ffff) as u32).to_be_bytes();
            CameraSlot {
                device_id: v["DeviceId"]
                    .as_str()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned),
                shape: if v["Shape"] == 1 || v["Shape"] == "Circle" {
                    CameraShape::Circle
                } else {
                    CameraShape::Rectangle
                },
                size: v["Size"].as_i64().unwrap_or(300).clamp(1, 480) as u32,
                mirrored: v["Mirrored"].as_bool().unwrap_or(false),
                rotation: v["Rotation"]
                    .as_u64()
                    .filter(|n| matches!(n, 90 | 180 | 270))
                    .unwrap_or(0) as u16,
                border_width: v["BorderWidth"].as_i64().unwrap_or(2).clamp(0, 10) as u32,
                border_color: [r, g, b],
                position: serde_json::from_value(v["Position"].clone()).ok(),
                pan: serde_json::from_value(v["Pan"].clone()).unwrap_or_default(),
            }
        };
        Ok(CameraOptions {
            enabled: camera["Enabled"].as_bool().unwrap_or(false),
            slots: [slot("Primary"), slot("Secondary")],
            ..Default::default()
        })
    }
}

fn scale(ctx: &Context) -> f32 {
    if cfg!(target_os = "macos") {
        ctx.zoom_factor()
    } else {
        ctx.pixels_per_point()
    }
}

fn as_rect([x, y, w, h]: [i32; 4]) -> Rect {
    Rect::from_min_size(pos2(x as f32, y as f32), vec2(w as f32, h as f32))
}

fn endpoints(devices: &super::video::Devices) -> [bool; 2] {
    devices.default_audio
}

fn countdown(ctx: &Context, area: Rect, remaining: u32) -> bool {
    let size = vec2(if crate::english() { 170. } else { 148. }, 42.);
    let s = scale(ctx);
    let work = working_area(area.center_bottom()) / s;
    let pt = area.center_bottom() / s;
    let x = (pt.x - size.x / 2.).clamp(work.left(), (work.right() - size.x).max(work.left()));
    let y = pt.y - size.y - 8.;
    let pos = pos2(x, if y < work.top() { pt.y + 8. } else { y });
    let builder = ViewportBuilder::default()
        .with_title(tr!(countdown))
        .with_taskbar(false)
        .with_active(false)
        .with_always_on_top()
        .with_decorations(false)
        .with_resizable(false)
        .with_position(pos)
        .with_inner_size(size);
    crate::show_viewport(
        ctx,
        ViewportId::from_hash_of("recording-countdown"),
        builder,
        |ui, _| {
            let cancel =
                ui.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape));
            egui::Frame::central_panel(ui.style())
                .inner_margin(5)
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.label(tr!(recording_start_countdown, remaining));
                        cancel || button(ui, Glyph::Close, 30., tr!(cancel), true, false).clicked()
                    })
                    .inner
                })
                .inner
        },
    )
}

fn working_area(p: Pos2) -> Rect {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::POINT,
            Graphics::Gdi::{
                GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
            },
        };
        let point = POINT {
            x: p.x as i32,
            y: p.y as i32,
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            if GetMonitorInfoW(MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST), &mut info) != 0 {
                let r = info.rcWork;
                return Rect::from_min_max(
                    pos2(r.left as f32, r.top as f32),
                    pos2(r.right as f32, r.bottom as f32),
                );
            }
        }
    }
    ritsukage_desktop::selection_monitors()
        .unwrap_or_default()
        .iter()
        .map(|m| as_rect([m.x, m.y, m.width as i32, m.height as i32]))
        .min_by(|a, b| a.distance_to_pos(p).total_cmp(&b.distance_to_pos(p)))
        .unwrap_or(Rect::EVERYTHING)
}

fn place(work: Rect, region: Rect, size: Vec2) -> Pos2 {
    let margin = work.shrink(8.);
    let below = region.bottom() + 10.;
    let above = region.top() - size.y - 10.;
    let x = region.right() - size.x;
    let y = region.bottom() - size.y;
    let pos = if below + size.y <= margin.bottom() {
        pos2(x, below)
    } else if above >= margin.top() {
        pos2(x, above)
    } else if region.right() + 10. + size.x <= margin.right() {
        pos2(region.right() + 10., y)
    } else if region.left() - 10. - size.x >= margin.left() {
        pos2(region.left() - 10. - size.x, y)
    } else {
        pos2(x, y - 10.)
    };
    pos.max(margin.min).min((margin.max - size).max(margin.min))
}

pub(super) fn place_controls(ctx: &Context, bounds: [i32; 4]) {
    let region = as_rect(bounds);
    let ppp = scale(ctx);
    let work = working_area(region.center()) / ppp;
    let pos = place(work, region / ppp, ctx.content_rect().size());
    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Delay,
    Fps,
    Mode,
    Audio,
    Input,
    Camera,
    Styles,
    Quick,
}

#[derive(Clone, Default)]
struct State {
    panel: Option<(Panel, Rect)>,
    color_picker: bool,
    candidate: Option<(Panel, Instant)>,
    left: Option<Instant>,
    moving: Option<(Pos2, Rect)>,
    placement: Option<(Rect, f32, Pos2, Rect)>,
    displays: std::sync::Arc<[Rect]>,
    resize: Option<crate::scroll::Resize>,
    refreshing_audio: bool,
    notice: Option<(String, Instant)>,
}

impl State {
    fn frame(&mut self, ctx: &Context, r: Rect, editable: bool, color: Color32) -> Option<Rect> {
        if self.displays.is_empty() {
            self.displays = ritsukage_desktop::selection_monitors()
                .ok()?
                .iter()
                .map(|m| as_rect([m.x, m.y, m.width as i32, m.height as i32]))
                .collect();
        }
        let s = scale(ctx);
        let outer = r.expand((6. * s).ceil());
        let edges = [
            Rect::from_min_max(outer.min, pos2(outer.right(), r.top())),
            Rect::from_min_max(r.right_top(), pos2(outer.right(), r.bottom())),
            Rect::from_min_max(pos2(outer.left(), r.bottom()), outer.max),
            Rect::from_min_max(pos2(outer.left(), r.top()), r.left_bottom()),
        ];
        let mut next = None;
        for (i, edge) in edges.into_iter().enumerate() {
            if !self
                .displays
                .iter()
                .any(|d| d.intersect(edge).is_positive())
            {
                continue;
            }
            let builder = ViewportBuilder::default()
                .with_title(tr!(recording_border))
                .with_taskbar(false)
                .with_active(false)
                .with_always_on_top()
                .with_decorations(false)
                .with_has_shadow(false)
                .with_resizable(false)
                .with_mouse_passthrough(!editable)
                .with_transparent(true)
                .with_clamp_size_to_monitor_size(false)
                .with_position(edge.min / s)
                .with_inner_size(edge.size() / s);
            crate::show_viewport(
                ctx,
                ViewportId::from_hash_of(("recording-edge", i)),
                builder,
                |ui, _| {
                    let local = scale(ui.ctx());
                    let actual = ui.input(|i| i.viewport().outer_rect).map(|p| p * local);
                    if actual.is_some_and(|p| {
                        p.min.distance(edge.min) > 1. || (p.size() - edge.size()).length() > 1.
                    }) {
                        ui.ctx()
                            .send_viewport_cmd(ViewportCommand::OuterPosition(edge.min / local));
                        ui.ctx()
                            .send_viewport_cmd(ViewportCommand::InnerSize(edge.size() / local));
                        if actual.is_some_and(|p| p.intersect(r).is_positive()) {
                            return;
                        }
                    }
                    let a = ui.max_rect();
                    let border = match i {
                        0 => Rect::from_min_max(a.left_bottom() - Vec2::Y, a.max),
                        1 => Rect::from_min_max(a.min, a.left_bottom() + Vec2::X),
                        2 => Rect::from_min_max(a.min, a.right_top() + Vec2::Y),
                        _ => Rect::from_min_max(a.right_top() - Vec2::X, a.max),
                    };
                    ui.painter().rect_filled(border, 0., color);
                    if !editable {
                        return;
                    }
                    ui.painter()
                        .rect_filled(a, 0., Color32::from_black_alpha(1));
                    let response = ui.interact(a, ui.scope_id().with("edge"), Sense::drag());
                    if let Ok((x, y)) = ritsukage_desktop::cursor_position() {
                        let cursor = pos2(x as f32, y as f32);
                        let grip = crate::scroll::Resize::begin(r, cursor);
                        if response.is_pointer_button_down_on() || response.dragged() {
                            let candidate = self.resize.get_or_insert(grip).update(cursor);
                            if candidate.width() >= 1.
                                && candidate.height() >= 1.
                                && crate::scroll::covered(candidate, &self.displays)
                            {
                                next = Some(candidate);
                            }
                        }
                        if response.drag_stopped() {
                            self.resize = None;
                        }
                        response.on_hover_cursor(match (grip.x, grip.y) {
                            (0, _) => egui::CursorIcon::ResizeVertical,
                            (_, 0) => egui::CursorIcon::ResizeHorizontal,
                            (a, b) if a == b => egui::CursorIcon::ResizeNwSe,
                            _ => egui::CursorIcon::ResizeNeSw,
                        });
                    }
                },
            );
        }
        next
    }

    fn hover(&mut self, ui: &Ui, hit: &Response, panel: Panel, primary: bool) {
        if !hit.enabled() || !hit.hovered() || matches!(self.panel, Some((Panel::Quick, _))) {
            return;
        }
        let now = Instant::now();
        let (kind, since) = self.candidate.get_or_insert((panel, now));
        if *kind != panel {
            *kind = panel;
            *since = now;
        }
        if hit.secondary_clicked()
            || !primary && hit.clicked()
            || since.elapsed() >= Duration::from_millis(330)
        {
            self.panel = Some((panel, hit.rect));
            self.left = None;
        } else {
            ui.ctx().request_repaint_after(Duration::from_millis(340));
        }
    }
}

#[derive(Clone, Copy)]
enum Glyph<'a> {
    Label(&'a str),
    Start,
    Stop,
    Pause,
    Play,
    Audio,
    Keys,
    Camera,
    Move,
    Close,
    Restart,
}

fn button(
    ui: &mut Ui,
    glyph: Glyph<'_>,
    width: f32,
    tip: &str,
    enabled: bool,
    active: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, 30.),
        if enabled {
            if matches!(glyph, Glyph::Move) {
                Sense::drag()
            } else {
                Sense::click()
            }
        } else {
            Sense::hover()
        },
    );
    let v = ui.visuals();
    let ink = if enabled {
        v.text_color()
    } else {
        v.weak_text_color()
    };
    let paint = ui.painter();
    if enabled && (response.hovered() || active) {
        paint.rect_filled(
            rect,
            4.,
            if active {
                v.hyperlink_color.gamma_multiply(0.14)
            } else {
                v.widgets.hovered.weak_bg_fill
            },
        );
    }
    let c = rect.center();
    let line = |a: Vec2, b: Vec2| paint.line_segment([c + a, c + b], (1.6, ink));
    let outline = |center: Pos2, size: Vec2| {
        paint.rect_stroke(
            Rect::from_center_size(center, size),
            2.,
            (1.5, ink),
            StrokeKind::Inside,
        )
    };
    match glyph {
        Glyph::Label(text) => {
            paint.text(
                c,
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(13.),
                ink,
            );
        }
        Glyph::Start => {
            paint.circle_filled(c, 7., if enabled { v.error_fg_color } else { ink });
        }
        Glyph::Stop => {
            paint.rect_filled(
                Rect::from_center_size(c, Vec2::splat(12.)),
                1.,
                if enabled { v.error_fg_color } else { ink },
            );
        }
        Glyph::Pause => {
            for dx in [-3.5, 3.5] {
                paint.rect_filled(
                    Rect::from_center_size(c + vec2(dx, 0.), vec2(3.5, 14.)),
                    1.,
                    ink,
                );
            }
        }
        Glyph::Play => {
            paint.add(egui::Shape::convex_polygon(
                vec![c + vec2(-5., -7.), c + vec2(7., 0.), c + vec2(-5., 7.)],
                ink,
                egui::Stroke::NONE,
            ));
        }
        Glyph::Audio => {
            paint.add(egui::Shape::closed_line(
                vec![
                    c + vec2(-8., -3.),
                    c + vec2(-5., -3.),
                    c + vec2(0., -7.),
                    c + vec2(0., 7.),
                    c + vec2(-5., 3.),
                    c + vec2(-8., 3.),
                ],
                (1.5, ink),
            ));
            for r in [4., 8.] {
                paint.add(egui::Shape::line(
                    (-5..=5)
                        .map(|i| c + Vec2::angled(i as f32 * 0.15) * r)
                        .collect(),
                    (1.5, ink),
                ));
            }
        }
        Glyph::Keys => {
            outline(c, vec2(19., 14.));
            for dx in [-6., -2., 2., 6.] {
                for dy in [-3., 0.] {
                    paint.circle_filled(c + vec2(dx, dy), 0.9, ink);
                }
            }
            line(vec2(-4., 3.), vec2(4., 3.));
        }
        Glyph::Camera => {
            outline(c - vec2(2., 0.), vec2(13., 13.));
            paint.add(egui::Shape::closed_line(
                vec![
                    c + vec2(4., -2.),
                    c + vec2(9., -5.),
                    c + vec2(9., 5.),
                    c + vec2(4., 2.),
                ],
                (1.5, ink),
            ));
        }
        Glyph::Move => {
            for dir in [Vec2::X, Vec2::Y, -Vec2::X, -Vec2::Y] {
                line(Vec2::ZERO, dir * 8.);
                for sign in [-1., 1.] {
                    line(dir * 8., dir * 5. + dir.rot90() * sign * 3.);
                }
            }
        }
        Glyph::Close => {
            for dy in [-6., 6.] {
                line(vec2(-6., dy), vec2(6., -dy));
            }
        }
        Glyph::Restart => {
            paint.add(egui::Shape::line(
                (0..=24)
                    .map(|i| c + Vec2::angled(3.64 + i as f32 * 0.21) * 7.)
                    .collect(),
                (1.6, ink),
            ));
            line(vec2(-7., -8.), vec2(-7., -3.));
            line(vec2(-7., -3.), vec2(-2., -3.));
        }
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
    response.on_hover_text(tip)
}

impl CaptureApp {
    pub(super) fn screenshot_video(&self) -> bool {
        let p = &self.recorder.screenshot;
        let [system, microphone] = endpoints(&self.recorder.devices);
        p.quick || (system && p.system_audio) || (microphone && p.microphone)
    }

    pub(super) fn screenshot_options(&mut self, options: &mut Options) -> bool {
        let p = &mut self.recorder.screenshot;
        if p.quick {
            let mut dialog = rfd::FileDialog::new()
                .set_title(tr!(save_recording))
                .add_filter("MP4", &["mp4"]);
            if let Some(folder) = p.quick_last_path.parent() {
                dialog = dialog.set_directory(folder);
            }
            if let Some(stem) = options.path.file_stem() {
                dialog = dialog.set_file_name(format!("{}.mp4", stem.to_string_lossy()));
            }
            let Some(path) = dialog.save_file() else {
                return false;
            };
            p.quick_last_path = path.clone();
            options.path = path.with_extension("mp4");
        }
        options.fps = p.fps;
        options.divisor = 1;
        options.duration_ms = None;
        options.delay_ms = u64::from(p.delay_seconds) * 1000;
        options.quality = if p.quick {
            match p.quick_quality {
                0 => 45,
                1 => 80,
                _ => 100,
            }
        } else {
            100
        };
        options.use_ffmpeg = false;
        options.camera = self.recorder.devices.preview.options(&p.camera);
        let [system, microphone] = endpoints(&self.recorder.devices);
        options.system = (system && p.system_audio).then_some(self.recorder.system_gain);
        options.microphone = (microphone && p.microphone).then_some(self.recorder.microphone_gain);
        options.system_device = None;
        options.microphone_device = None;
        options.separate_audio_tracks =
            !p.quick && options.system.is_some() && options.microphone.is_some();
        options.record_input = !ritsukage_desktop::portal_session()
            && !p.quick
            && (p.record_keyboard_actions || p.record_mouse_actions);
        options.show_clicks = p.record_mouse_actions;
        options.show_keys = p.record_keyboard_actions;
        true
    }

    pub(crate) fn screenshot_recorder(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let key = egui::Id::unique("screenshot-recording-state").with(ctx.viewport_id());
        let mut state = ctx
            .data_mut(|d| d.get_temp::<State>(key))
            .unwrap_or_default();
        if ctx.cumulative_frame_nr() == 0 {
            state = State::default();
        }
        if let Some(error) = self.recorder.recording_notice.take() {
            state.notice = Some((error, Instant::now()));
        }
        if let Some(error) = self
            .tasks
            .interactive()
            .and_then(|job| job.take_camera_error())
        {
            self.recorder.screenshot.camera.enabled = false;
            state.notice = Some((error, Instant::now()));
        }
        let ppp = scale(&ctx);
        let bar = ui.max_rect();
        let target = self.recording_target();
        let region = self
            .recorder
            .live
            .as_ref()
            .filter(|_| self.recording)
            .map(|s| s.bounds)
            .or_else(|| target.bounds().ok())
            .map(as_rect);
        if let Some(r) = region {
            if state
                .placement
                .is_none_or(|(a, b, _, _)| a != r || b != ppp)
            {
                let work = working_area(r.center()) / ppp;
                let pos = place(work, r / ppp, bar.size());
                state.placement = Some((r, ppp, pos, work));
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos));
            }
        }
        let progress = self
            .tasks
            .interactive()
            .map(|j| j.progress())
            .unwrap_or_default();
        let active = self.recording;
        let finishing = self.saving_capture();
        let ready = !active && ui.is_enabled();
        if ready {
            self.recorder.devices.audio(ui, !state.refreshing_audio);
            state.refreshing_audio = true;
        }
        let camera_available = self
            .recorder
            .devices
            .screenshot_cameras(ui, &mut self.recorder.screenshot.camera);
        let needs_hevc = ready && self.recorder.screenshot_color != 0 && self.screenshot_video();
        let hdr = if needs_hevc {
            #[cfg(windows)]
            {
                self.recorder.devices.hdr(ui, false)
            }
            #[cfg(not(windows))]
            {
                Some(false)
            }
        } else {
            Some(true)
        };
        let [system, microphone] = endpoints(&self.recorder.devices);
        let p = &self.recorder.screenshot;
        let remaining = self.recorder.clock.as_ref().map_or(p.delay_seconds, |c| {
            c.start
                .saturating_duration_since(c.paused.unwrap_or_else(Instant::now))
                .as_secs_f32()
                .ceil() as u32
        });
        let timer = if remaining > 0 {
            format!("-{}:{:02}", remaining / 60, remaining % 60)
        } else if finishing {
            tr!(save_in_progress).into()
        } else {
            let s = progress.duration_ms / 1000;
            format!("{:02}:{:02}", s / 60, s % 60)
        };
        let fps = format!("{}FPS", p.fps);
        let quick = p.quick;
        let audio = system && p.system_audio || microphone && p.microphone;
        let input_supported = !ritsukage_desktop::portal_session();
        let input = input_supported && (p.record_keyboard_actions || p.record_mouse_actions);
        let detected = self.recorder.devices.audio.is_some()
            && hdr.is_some()
            && (!p.camera.enabled || self.recorder.devices.camera_discovered());
        let mut start = ready && detected && std::mem::take(&mut self.recorder.start_screenshot);
        let mut close = false;
        let mut redo = false;
        let v = ui.visuals();
        ui.painter().rect(
            bar,
            8.,
            v.window_fill,
            v.widgets.noninteractive.bg_stroke,
            StrokeKind::Inside,
        );
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(bar.shrink(7.))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        row.spacing_mut().item_spacing.x = 2.;
        let ui = &mut row;
        let delay = button(
            ui,
            Glyph::Label(&timer),
            64.,
            tr!(recording_delay),
            ready,
            false,
        );
        let rate = button(ui, Glyph::Label(&fps), 50., tr!(frame_rate), ready, false);
        let record = button(
            ui,
            if active { Glyph::Stop } else { Glyph::Start },
            30.,
            match hdr {
                None => tr!(checking_hdr_encoder),
                Some(false) => tr!(recording_hdr_encoder_required),
                Some(true) => tr!(recording_start_stop),
            },
            !finishing && region.is_some() && (active || ready),
            false,
        );
        if ready {
            state.hover(ui, &delay, Panel::Delay, false);
            state.hover(ui, &rate, Panel::Fps, false);
            state.hover(ui, &record, Panel::Mode, true);
        }
        if record.clicked() {
            if active {
                if remaining > 0 {
                    self.cancel_recording();
                } else {
                    self.stop_recording();
                }
            } else {
                start = true;
            }
        }
        let running = active && remaining == 0 && !finishing;
        if button(
            ui,
            if self.paused {
                Glyph::Play
            } else {
                Glyph::Pause
            },
            30.,
            tr!(recording_pause_resume),
            running || (active && self.paused && !finishing),
            false,
        )
        .clicked()
        {
            self.toggle_pause();
        }
        if !active {
            let hit = button(ui, Glyph::Audio, 30., tr!(audio), ready, audio);
            state.hover(ui, &hit, Panel::Audio, false);
        }
        if !quick {
            let configurable = input_supported
                && (ready
                    || running
                        && self
                            .tasks
                            .interactive()
                            .is_some_and(|job| job.input_tracks() != [false, false]));
            let hit = button(
                ui,
                Glyph::Keys,
                30.,
                if input_supported {
                    tr!(keyboard_and_mouse_actions)
                } else {
                    tr!(recording_input_unavailable)
                },
                configurable,
                input,
            );
            if configurable {
                state.hover(ui, &hit, Panel::Input, false);
            }
        }
        let overlays = ready || active && !finishing;
        if camera_available {
            let hit = button(
                ui,
                Glyph::Camera,
                30.,
                tr!(camera),
                overlays,
                self.recorder.screenshot.camera.enabled,
            );
            if overlays {
                state.hover(ui, &hit, Panel::Camera, false);
            }
        }
        ui.separator();
        self.screenshot_drawing(ui, &mut state, region, overlays);
        let space = ui.available_width() - 105.;
        if space > 0. {
            ui.add_space(space);
        }
        ui.separator();
        let movable = ready
            && region.is_some()
            && target.window.is_none()
            && target.control.is_none()
            && !ritsukage_desktop::portal_session();
        if let Some(area) = region.filter(|_| !ritsukage_desktop::portal_session()) {
            let color = if self.paused || active && remaining > 0 {
                Color32::from_rgb(251, 195, 31)
            } else if active {
                Color32::from_rgb(229, 62, 49)
            } else {
                ui.visuals().hyperlink_color
            };
            if let Some(r) = state.frame(&ctx, area, movable, color) {
                self.set_recording_rect(r);
            }
            if active && remaining > 0 && countdown(&ctx, area, remaining) {
                self.cancel_recording();
            }
        }
        let hint = region
            .map(|r| {
                format!(
                    "{}\n{}, {}   {} × {} px",
                    tr!(move_region),
                    r.left(),
                    r.top(),
                    r.width(),
                    r.height()
                )
            })
            .unwrap_or_else(|| self.output_message.clone());
        let mv = button(ui, Glyph::Move, 30., &hint, movable, false);
        if movable {
            let pos = ctx.input(|i| {
                Some((i.viewport().outer_rect?.min + i.pointer.latest_pos()?.to_vec2()) * ppp)
            });
            if let (Some(pos), Some(r)) = (pos, region) {
                if mv.drag_started() {
                    state.moving = Some((pos - mv.drag_delta() * ppp, r));
                }
                if mv.dragged() {
                    if let Some((origin, base)) = state.moving {
                        let next = base.translate((pos - origin).round());
                        if crate::scroll::covered(next, &state.displays) {
                            self.set_recording_rect(next);
                        }
                    }
                } else {
                    state.moving = None;
                }
            }
        }
        close |= button(ui, Glyph::Close, 30., tr!(close), true, false).clicked();
        redo |= button(ui, Glyph::Restart, 30., tr!(record_again), running, false).clicked();
        if matches!(state.panel, Some((Panel::Quick, _))) {
            start = false;
            close = false;
            redo = false;
        }
        if ui.is_enabled() && !start && !close && !redo {
            start = self.recording_popover(ui, &mut state);
        }
        if finishing {
            self.recorder.devices.preview = Default::default();
        } else if !close && !redo {
            self.update_camera_preview(&ctx, region, camera_available, &mut state);
        }
        if ui.is_enabled()
            && !ctx.egui_wants_keyboard_input()
            && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            close = state.panel.take().is_none();
        }
        if start && ready {
            if !detected
                || (self.recorder.screenshot_color != 0 && self.screenshot_video() != needs_hevc)
            {
                // Keep a single request while audio and HDR discovery finish.
                self.recorder.start_screenshot = true;
                state.panel = None;
            } else if hdr == Some(false) {
                state.panel = None;
                state.notice = Some((tr!(recording_hdr_encoder_required).into(), Instant::now()));
            } else if self.recorder.screenshot.quick
                && !self.recorder.screenshot.skip_quick_reminder
                && !matches!(state.panel, Some((Panel::Quick, _)))
            {
                state.panel = Some((Panel::Quick, record.rect));
            } else {
                state.panel = None;
                let validation = if camera_available {
                    self.recorder.screenshot.camera.validate()
                } else {
                    Ok(())
                };
                if let Err(e) = validation {
                    state.notice = Some((e.to_string(), Instant::now()));
                } else {
                    self.start_panel_capture(true);
                }
            }
        }
        if let Some((message, since)) = &state.notice {
            let ttl = Duration::from_secs(4);
            if since.elapsed() < ttl {
                let rect = bar.shrink2(vec2(102., 4.));
                let painter = ui.painter().with_clip_rect(rect);
                painter.rect_filled(rect, 4., ui.visuals().window_fill);
                painter.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    message,
                    FontId::proportional(13.),
                    ui.visuals().error_fg_color,
                );
                ctx.request_repaint_after(ttl.saturating_sub(since.elapsed()));
                if ui
                    .interact(rect, ui.scope_id().with("recording-notice"), Sense::click())
                    .on_hover_text(message)
                    .clicked()
                {
                    state.notice = None;
                }
            } else {
                state.notice = None;
            }
        }
        if close || redo {
            self.recorder.start_screenshot = false;
            state = State::default();
            if close {
                self.close_screenshot_recorder();
                self.persist();
            } else if active {
                self.cancel_recording();
            }
        }
        ctx.data_mut(|d| d.insert_temp(key, state));
        if active && !self.paused {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn set_recording_rect(&mut self, r: Rect) {
        let area = [
            r.left() as i32,
            r.top() as i32,
            r.width() as i32,
            r.height() as i32,
        ];
        self.recorder.screenshot_target = Some(ritsukage_desktop::Target {
            desktop_region: Some(area),
            cursor: self.recording_target().cursor,
            ..Default::default()
        });
    }
}

impl CaptureApp {
    fn screenshot_drawing(
        &mut self,
        ui: &mut Ui,
        state: &mut State,
        region: Option<Rect>,
        enabled: bool,
    ) {
        let Some(r) = region else {
            return;
        };
        if ritsukage_desktop::portal_session() {
            return;
        }
        let bounds = [
            r.left() as i32,
            r.top() as i32,
            r.width() as i32,
            r.height() as i32,
        ];
        let target = self.recording_target();
        let live = self
            .recorder
            .live
            .get_or_insert_with(|| super::DrawSession {
                target,
                bounds,
                refreshed: Instant::now(),
                visible: false,
                overlay: super::live::Live::new(
                    target.window.is_some() || target.control.is_some(),
                ),
            });
        let was_visible = live.visible;
        let hit = ui
            .add_enabled_ui(enabled, |ui| {
                live.overlay.compact_strip(
                    ui,
                    &mut live.visible,
                    &self.settings.annotation,
                    !self.settings.capture.disable_mouse_wheel,
                )
            })
            .inner;
        if let Some(hit) = hit {
            state.hover(ui, &hit, Panel::Styles, false);
        }
        if let Some(message) = live.overlay.take_notice() {
            state.notice = Some((message, Instant::now()));
        }
        if self.recording {
            if let Some(job) = self.tasks.interactive() {
                if was_visible && !live.visible {
                    live.overlay.finish(|image| job.set_annotation(image));
                } else if !live.visible {
                    live.overlay
                        .publish_changes(|image| job.set_annotation(image));
                }
            }
        } else {
            live.bounds = bounds;
            live.target = target;
            if live.visible && enabled {
                live.visible = live.overlay.show(ui.ctx(), bounds, |_| {});
            } else if was_visible {
                live.overlay.finish(|_| {});
            }
        }
        if was_visible != live.visible {
            ui.ctx().request_repaint_of(ViewportId::ROOT);
        }
    }

    fn recording_popover(&mut self, ui: &Ui, state: &mut State) -> bool {
        let Some((panel, anchor)) = state.panel else {
            return false;
        };
        let ctx = ui.ctx();
        let size = match panel {
            Panel::Delay => vec2(122., 228.),
            Panel::Fps => vec2(106., 170.),
            Panel::Mode => vec2(178., 100.),
            Panel::Audio | Panel::Input => vec2(196., 86.),
            Panel::Styles if state.color_picker => vec2(296., 480.),
            Panel::Styles => vec2(242., 154.),
            Panel::Camera => vec2(530., 420.),
            Panel::Quick => vec2(374., 176.),
        };
        let (_, _, pos, work) =
            state
                .placement
                .unwrap_or((Rect::NOTHING, 1., Pos2::ZERO, Rect::EVERYTHING));
        let x = pos.x + anchor.center().x - size.x / 2.;
        let y = if pos.y + 44. + size.y + 4. <= work.bottom() {
            pos.y + 48.
        } else {
            pos.y - size.y - 4.
        };
        let origin = pos2(x, y)
            .max(work.min)
            .min((work.max - size).max(work.min));
        let builder = ViewportBuilder::default()
            .with_title(tr!(recording_options))
            .with_always_on_top()
            .with_decorations(false)
            .with_resizable(false)
            .with_taskbar(false)
            .with_active(matches!(panel, Panel::Quick | Panel::Styles))
            .with_inner_size(size)
            .with_position(origin);
        let mut dismiss = false;
        let mut start = false;
        let mut hovering = false;
        crate::show_viewport(
            ctx,
            ViewportId::from_hash_of(("screenshot-recording-panel", panel as u8)),
            builder,
            |ui, _| {
                hovering = ui.input(|i| i.pointer.hover_pos().is_some() || i.pointer.any_down())
                    || ui.ctx().egui_wants_keyboard_input();
                dismiss = ui
                    .input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape));
                egui::Frame::central_panel(ui.style())
                    .inner_margin(9)
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        ui.spacing_mut().item_spacing.y = 4.;
                        ui.style_mut().override_font_id = Some(FontId::proportional(13.));
                        let [system, microphone] = endpoints(&self.recorder.devices);
                        let prefs = &mut self.recorder.screenshot;
                        match panel {
                            Panel::Delay | Panel::Fps => {
                                let (values, value) = if panel == Panel::Delay {
                                    ui.label(tr!(recording_delay));
                                    (&[0, 1, 2, 3, 5, 10][..], &mut prefs.delay_seconds)
                                } else {
                                    (&[5, 16, 24, 30, 60][..], &mut prefs.fps)
                                };
                                for &v in values {
                                    let text = if panel == Panel::Fps {
                                        format!("{v}FPS")
                                    } else if v == 0 {
                                        tr!(no_delay).into()
                                    } else {
                                        format!("-{v}s")
                                    };
                                    if ui
                                        .add_sized(
                                            [ui.available_width(), 26.],
                                            egui::Button::selectable(v == *value, text),
                                        )
                                        .clicked()
                                    {
                                        *value = v;
                                        dismiss = true;
                                    }
                                }
                            }
                            Panel::Mode => {
                                ui.label(tr!(recording_mode));
                                for (quick, label) in
                                    [(false, tr!(normal_recording)), (true, tr!(quick_recording))]
                                {
                                    if ui.radio_value(&mut prefs.quick, quick, label).changed() {
                                        start = true;
                                        dismiss = true;
                                    }
                                }
                            }
                            Panel::Audio => {
                                for (enabled, value, label) in [
                                    (system, &mut prefs.system_audio, tr!(system_audio)),
                                    (microphone, &mut prefs.microphone, tr!(microphone)),
                                ] {
                                    let mut checked = enabled && *value;
                                    if ui
                                        .add_enabled(
                                            enabled,
                                            egui::Checkbox::new(&mut checked, label),
                                        )
                                        .on_disabled_hover_text(tr!(device_unavailable))
                                        .changed()
                                    {
                                        *value = checked;
                                    }
                                }
                            }
                            Panel::Input => {
                                let job = self.tasks.interactive();
                                let [keyboard, mouse] =
                                    job.map_or([true, true], |j| j.input_tracks());
                                let mut changed = false;
                                for (enabled, value, caption) in [
                                    (
                                        keyboard,
                                        &mut prefs.record_keyboard_actions,
                                        tr!(record_keyboard),
                                    ),
                                    (mouse, &mut prefs.record_mouse_actions, tr!(record_mouse)),
                                ] {
                                    changed |= ui
                                        .add_enabled(enabled, egui::Checkbox::new(value, caption))
                                        .changed();
                                }
                                if changed {
                                    if let Some(job) = job {
                                        job.set_input_tracks(
                                            prefs.record_keyboard_actions,
                                            prefs.record_mouse_actions,
                                        );
                                    }
                                }
                            }
                            Panel::Camera => {
                                egui::ScrollArea::vertical().show(ui, |ui| {
                                    super::video::camera_panel(
                                        ui,
                                        &mut prefs.camera,
                                        &mut self.recorder.devices,
                                    );
                                });
                            }
                            Panel::Styles => {
                                if let Some(live) = &mut self.recorder.live {
                                    live.overlay.compact_properties(
                                        ui,
                                        &mut self.settings.annotation,
                                        &mut state.color_picker,
                                    );
                                }
                            }
                            Panel::Quick => {
                                ui.heading(tr!(quick_recording));
                                ui.label(tr!(recording_direct_mp4_hint));
                                ui.horizontal(|ui| {
                                    for (n, label) in
                                        [tr!(economy), tr!(standard), tr!(original_quality)]
                                            .into_iter()
                                            .enumerate()
                                    {
                                        ui.radio_value(&mut prefs.quick_quality, n as u8, label);
                                    }
                                });
                                ui.checkbox(
                                    &mut prefs.skip_quick_reminder,
                                    tr!(recording_reminder_opt_out),
                                );
                                ui.horizontal(|ui| {
                                    start = ui.button(tr!(continue_action)).clicked();
                                    dismiss |= ui.button(tr!(cancel)).clicked();
                                });
                            }
                        }
                    });
            },
        );
        if panel != Panel::Quick
            && !hovering
            && !ctx.input(|i| i.pointer.hover_pos().is_some_and(|p| anchor.contains(p)))
        {
            dismiss |=
                state.left.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(350);
            ctx.request_repaint_after(Duration::from_millis(360));
        } else {
            state.left = None;
        }
        if dismiss {
            state.panel = None;
            state.color_picker = false;
            state.candidate = None;
            self.persist();
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        start
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn imported_camera_preferences_remain_specific_to_screenshot_recordings() {
        let mut recorder = super::super::Recorder::default();
        recorder.restore_preferences(&serde_json::json!({
            "screenshot": {
                "Camera": {
                    "Enabled": true,
                    "Primary": {
                        "DeviceId": "camera-1", "Shape": 1, "Size": 200,
                        "BorderColor": 0xff123456_u32, "Rotation": 90, "Mirrored": true
                    }
                }
            }
        }));
        assert!(!recorder.camera.enabled);
        let camera = &mut recorder.screenshot.camera;
        assert!(camera.enabled);
        assert_eq!(camera.slots[0].border_color, [18, 52, 86]);
        assert_eq!(camera.slots[0].shape, ritsukage_camera::CameraShape::Circle);
        camera.slots[0].position = Some([46, 52]);
        let mut restored = super::super::Recorder::default();
        restored.restore_preferences(&recorder.save_preferences());
        assert_eq!(restored.screenshot.camera, recorder.screenshot.camera);
    }

    #[test]
    fn recording_tools_fit_at_fractional_scale() {
        let ctx = Context::default();
        let mut live = super::super::live::Live::default();
        let mut input = egui::RawInput {
            screen_rect: Some(as_rect([0, 0, 720, 44])),
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(1.25);
        let mut frame = ctx.run_ui(input, |ui| {
            let area = ui.max_rect().shrink(7.);
            let mut row = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(area)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            row.spacing_mut().item_spacing.x = 2.;
            for width in [64., 50., 30., 30., 30., 30., 30.] {
                row.allocate_exact_size(vec2(width, 30.), Sense::click());
            }
            row.separator();
            row.add_enabled_ui(true, |ui| {
                live.compact_strip(ui, &mut false, &Default::default(), true)
            });
            let space = row.available_width() - 105.;
            if space > 0. {
                row.add_space(space);
            }
            row.separator();
            for glyph in [Glyph::Move, Glyph::Close, Glyph::Restart] {
                let hit = button(&mut row, glyph, 30., "title", true, false);
                assert!(
                    area.expand(1.).contains_rect(hit.rect),
                    "clipped control {:?} in {:?}",
                    hit.rect,
                    area
                );
            }
        });
        frame.textures_delta.clear();
    }

    #[test]
    fn capture_toolbar_avoids_selection_and_clamps_to_negative_display() {
        let work = as_rect([-1920, 0, 1920, 1040]);
        let size = vec2(720., 44.);
        assert_eq!(
            place(work, as_rect([-1200, 50, 1000, 500]), size),
            pos2(-920., 560.)
        );
        assert_eq!(
            place(work, as_rect([-1900, 600, 200, 400]), size),
            pos2(-1912., 546.)
        );
        assert_eq!(
            place(work, as_rect([-1920, 0, 1920, 1080]), size),
            pos2(-728., 988.)
        );
        assert_eq!(
            place(work, as_rect([-1920, 0, 500, 1080]), size),
            pos2(-1410., 988.)
        );
    }
}
