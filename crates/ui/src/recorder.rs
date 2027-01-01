use super::{unique_output_path, CaptureApp, Tool};
use egui::{
    vec2, Align, Button, Color32, FontId, Layout, RichText, Sense, TextureHandle, Ui, UiBuilder,
};
use ritsukage_recording::{Options, Report};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) mod capture_visibility;
mod live;
mod preview;
mod quick;
mod screenshot;
mod source;
mod video;

const ANIMATIONS: [(&str, &str); 3] = [("gif", "GIF"), ("webp", "WebP"), ("apng", "APNG")];
const ACCENT: Color32 = Color32::from_rgb(0, 100, 250);
const RED: Color32 = Color32::from_rgb(190, 48, 53);

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct Recorder {
    #[serde(skip)]
    sources: source::Sources,
    #[serde(skip)]
    devices: video::Devices,
    #[serde(skip)]
    video_panel: Option<video::Draft>,
    #[serde(skip)]
    preview: preview::Preview,
    #[serde(skip)]
    output_selection: quick::OutputSelection,
    #[serde(skip)]
    pub(super) background: Option<TextureHandle>,
    pub(super) show_background: bool,
    pub(super) custom_background: Option<PathBuf>,
    #[serde(skip)]
    pub(super) loading: Option<std::sync::mpsc::Receiver<Result<egui::ColorImage, String>>>,
    #[serde(skip)]
    presets: Vec<(PathBuf, Result<Vec<String>, String>)>,
    #[serde(skip)]
    preset_manager: Option<quick::PresetManager>,
    #[serde(skip)]
    stats: Option<Report>,
    #[serde(skip)]
    capture_path: Option<PathBuf>,
    #[serde(skip)]
    clock: Option<Clock>,
    #[serde(skip)]
    live: Option<DrawSession>,
    #[serde(skip)]
    pub(super) screenshot_target: Option<super::Target>,
    #[serde(skip)]
    pub(super) closing_screenshot: bool,
    #[serde(skip)]
    pub(super) screenshot_color: u8,
    #[serde(skip)]
    pub(super) recording_notice: Option<String>,
    #[serde(skip)]
    start_screenshot: bool,
    pub(crate) screenshot: screenshot::Preferences,
    #[serde(skip)]
    visibility: capture_visibility::Visibility,
    pub(super) quick_divisor: u32,
    pub(super) video_divisor: u32,
    pub(super) video_fps: u32,
    pub(super) video_directory: Option<PathBuf>,
    pub(super) video_quality: Option<u8>,
    pub(super) quality: u8,
    pub(super) countdown: u32,
    pub(super) limit: u32,
    pub(super) separate: bool,
    pub(super) input_effects: ritsukage_recording::InputEffects,
    pub(super) camera: ritsukage_camera::CameraOptions,
    pub(super) system_gain: u8,
    pub(super) microphone_gain: u8,
    system: Option<String>,
    microphone: Option<String>,
    #[serde(skip)]
    clipboard: Option<arboard::Clipboard>,
}

impl Default for Recorder {
    fn default() -> Self {
        Self {
            sources: Default::default(),
            devices: Default::default(),
            video_panel: None,
            preview: Default::default(),
            output_selection: Default::default(),
            background: None,
            show_background: true,
            custom_background: None,
            loading: None,
            presets: Vec::new(),
            preset_manager: None,
            stats: None,
            capture_path: None,
            clock: None,
            live: None,
            screenshot_target: None,
            closing_screenshot: false,
            screenshot_color: 0,
            recording_notice: None,
            start_screenshot: false,
            screenshot: Default::default(),
            visibility: Default::default(),
            quick_divisor: 2,
            video_divisor: 1,
            video_fps: 30,
            video_directory: None,
            video_quality: None,
            quality: 80,
            countdown: 0,
            limit: 0,
            separate: false,
            input_effects: Default::default(),
            system_gain: 100,
            microphone_gain: 100,
            system: None,
            microphone: None,
            clipboard: None,
            camera: Default::default(),
        }
    }
}

struct DrawSession {
    visible: bool,
    target: super::Target,
    bounds: [i32; 4],
    refreshed: Instant,
    overlay: live::Live,
}
struct Clock {
    start: Instant,
    paused: Option<Instant>,
    controls_placed: bool,
    finishing: bool,
    duration: Option<Duration>,
    #[cfg(windows)]
    excluded: Option<bool>,
}

impl Recorder {
    pub(super) fn reset_video_panel(&mut self) {
        self.video_panel = None;
        self.devices = Default::default();
        self.preview = Default::default();
    }

    pub(super) fn controls_height(&self) -> f32 {
        if self.live.as_ref().is_some_and(|s| s.visible) {
            121.
        } else {
            48.
        }
    }
    pub(super) fn save_preferences(&self) -> serde_json::Value {
        serde_json::to_value(self).expect(tr!(recording_settings_json_required))
    }

    pub(super) fn restore_preferences(&mut self, value: &serde_json::Value) {
        if let Ok(mut saved) = serde_json::from_value::<Self>(value.clone()) {
            // The original device picker stored an empty ID for the system default.
            saved.system = saved.system.filter(|id| !id.trim().is_empty());
            saved.microphone = saved.microphone.filter(|id| !id.trim().is_empty());
            saved.video_directory = saved.video_directory.filter(|p| !p.as_os_str().is_empty());
            saved.screenshot_target = self.screenshot_target;
            saved.screenshot_color = self.screenshot_color;
            saved.live = self.live.take();
            saved.visibility = std::mem::take(&mut self.visibility);
            *self = saved;
        }
    }

    pub(super) fn started(&mut self, options: &Options) {
        self.stats = None;
        self.capture_path = Some(options.path.clone());
        self.live = if self.screenshot_target.is_some() && self.live.is_some() {
            self.live.as_mut().unwrap().overlay.prepare_capture();
            self.live.take()
        } else if ritsukage_desktop::portal_session() {
            None
        } else {
            options.target.bounds().ok().map(|bounds| DrawSession {
                visible: false,
                target: options.target,
                bounds,
                refreshed: Instant::now(),
                overlay: live::Live::new(
                    options.target.window.is_some() || options.target.control.is_some(),
                ),
            })
        };
        self.preview = Default::default();
        self.clock = Some(Clock {
            start: Instant::now() + Duration::from_millis(options.delay_ms),
            paused: None,
            controls_placed: false,
            finishing: false,
            duration: options.duration_ms.map(Duration::from_millis),
            #[cfg(windows)]
            excluded: None,
        });
    }

    pub(super) fn release_overlay(&mut self) {
        self.devices.reset_camera_preview();
        self.visibility = Default::default();
        self.preview = Default::default();
        self.live = None;
        self.clock = None;
        self.recording_notice = None;
        self.start_screenshot = false;
    }
    pub(super) fn completed(&mut self, report: &Report) {
        self.clock = None;
        self.stats = Some(*report);
    }

    pub(super) fn finishing(&mut self) {
        if let Some(clock) = &mut self.clock {
            clock.finishing = true;
        }
    }

    pub(super) fn set_paused(&mut self, paused: bool) {
        if let Some(clock) = &mut self.clock {
            if paused {
                clock.paused.get_or_insert_with(Instant::now);
            } else if let Some(pause) = clock.paused.take() {
                clock.start += pause.elapsed();
            }
        }
    }
}

pub(super) fn video_camera(ui: &mut Ui, recorder: &mut Recorder) {
    video::camera_panel(ui, &mut recorder.camera, &mut recorder.devices);
}

#[cfg(windows)]
fn exclude_controls() -> Option<bool> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetWindowThreadProcessId, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
    };
    let title: Vec<u16> = crate::recording_title().encode_utf16().chain([0]).collect();
    // The immediate viewport owns the HWND. Only change affinity for our process.
    unsafe {
        let window = FindWindowW(std::ptr::null(), title.as_ptr());
        if window.is_null() {
            return None;
        }
        let mut owner = 0;
        GetWindowThreadProcessId(window, &mut owner);
        Some(
            owner == std::process::id()
                && SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE) != 0,
        )
    }
}

fn animation(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|ext| {
            ANIMATIONS
                .iter()
                .any(|(key, _)| key.eq_ignore_ascii_case(ext))
        })
}

fn hdr_animation(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        && path
            .file_stem()
            .and_then(|name| Path::new(name).extension())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("hdr"))
}

fn number_input(ui: &mut Ui, value: &mut u32, size: egui::Vec2) {
    let (bounds, response) = ui.allocate_exact_size(size, Sense::hover());
    let id = response.id.with("number");
    let mut editor = ui.new_child(UiBuilder::new().max_rect(bounds));
    editor.spacing_mut().interact_size = vec2(0.0, 0.0);
    editor
        .painter()
        .rect_filled(bounds, 4., editor.visuals().window_fill);
    let (body, buttons) = bounds
        .shrink(1.)
        .split_left_right_at_x(bounds.right() - 19.);
    let (top, bottom) = buttons.split_top_bottom_at_fraction(0.5);
    let focused = editor.is_enabled() && editor.memory(|m| m.has_focus(id));
    let mut step = if focused {
        editor.input_mut(|i| {
            i.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) as i32
                - i.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) as i32
        })
    } else {
        0
    };
    let mut focus_within = false;
    for (up, rect) in [(true, top), (false, bottom)] {
        let enabled = editor.is_enabled() && if up { *value < 100 } else { *value > 1 };
        let sense = if enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let hit = editor.interact(rect, id.with(up), sense);
        focus_within |= hit.has_focus();
        hit.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                enabled,
                if up {
                    tr!(increase_speed)
                } else {
                    tr!(decrease_speed)
                },
            )
        });
        if enabled && hit.hovered() {
            editor
                .painter()
                .rect_filled(rect, 2., editor.style().interact(&hit).weak_bg_fill);
        }
        let ink = editor.visuals().text_color();
        crate::preferences::chevron(
            &editor,
            rect,
            up,
            8.,
            if enabled {
                ink
            } else {
                ink.gamma_multiply(0.35)
            },
        );
        if crate::preferences::step_pressed(&editor, &hit) && enabled {
            step += if up { 1 } else { -1 };
        }
    }
    let mut text = editor
        .data_mut(|d| d.remove_temp::<String>(id))
        .filter(|_| focused)
        .unwrap_or_else(|| value.to_string());
    if step != 0 {
        *value = value.saturating_add_signed(step).clamp(1, 100);
        text = value.to_string();
    }
    let field = editor.place(
        body,
        egui::TextEdit::singleline(&mut text)
            .id(id)
            .interactive(editor.is_enabled())
            .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(1, 0)))
            .font(FontId::proportional(12.))
            .align(egui::Align2::CENTER_CENTER),
    );
    if field.changed() {
        if let Ok(next) = text.trim().parse::<i64>() {
            *value = next.clamp(1, 100) as u32;
        }
    }
    if field.has_focus() {
        editor.data_mut(|d| d.insert_temp(id, text));
    }
    let outline = if field.has_focus() || focus_within {
        ACCENT
    } else if editor.visuals().dark_mode {
        Color32::from_white_alpha(64)
    } else {
        Color32::from_rgb(203, 213, 225)
    };
    editor
        .painter()
        .rect_stroke(bounds, 4., (1., outline), egui::StrokeKind::Inside);
}

fn format_name(format: &str) -> &str {
    match format {
        "mp4" => "MP4 (H.264)",
        "webm" => "WebM",
        _ => ANIMATIONS
            .iter()
            .find(|(key, _)| *key == format)
            .map_or(format, |(_, name)| name),
    }
}

impl CaptureApp {
    fn select_recorder_source(&mut self, video: bool, window: bool) {
        if self.busy() {
            return;
        }
        if ritsukage_desktop::portal_session() && window {
            self.target = super::Target {
                window: Some(0),
                ..Default::default()
            };
            self.remember_recording_source();
            self.output_message = tr!(ready).into();
            return;
        }
        self.select_recording_area(video);
        if self.action.is_some() {
            self.action_options.pick_window = window;
        }
    }

    pub(super) fn saving_capture(&self) -> bool {
        self.recorder
            .clock
            .as_ref()
            .is_some_and(|clock| clock.finishing)
            || self
                .tasks
                .interactive()
                .is_some_and(|job| job.progress().finalizing)
    }

    pub(super) fn recording_target(&self) -> super::Target {
        self.recorder.screenshot_target.unwrap_or(self.target)
    }

    pub(super) fn close_screenshot_recorder(&mut self) {
        if self.recording {
            self.recorder.closing_screenshot = true;
            self.cancel_recording();
        } else {
            self.back();
        }
    }

    pub(super) fn close_quick_recorder(&mut self) {
        self.recorder.preset_manager = None;
    }

    pub(super) fn recorder_options(&self, path: PathBuf) -> Options {
        recording_options(
            &self.recorder,
            &self.settings,
            self.recording_target(),
            path,
        )
    }
    pub(super) fn recorder_panel(&mut self, ui: &mut Ui, video: bool) {
        if self.recorder.screenshot_target.is_some() {
            if self.recorder.visibility.pending.is_none() {
                self.screenshot_recorder(ui);
            } else {
                ui.add_enabled_ui(false, |ui| self.screenshot_recorder(ui));
            }
            self.toolbar_capture_preference(ui.ctx());
            return;
        }
        let font_size = if video { 14.0 } else { 12.0 };
        ui.style_mut().override_font_id = Some(FontId::proportional(font_size));
        if video {
            self.video_recorder(ui);
        } else {
            self.quick_recorder(ui);
        }
    }

    pub(super) fn drawing_overlay(&mut self, ctx: &egui::Context) {
        let Some(live) = self.recorder.live.as_mut().filter(|s| s.visible) else {
            return;
        };
        let Some(job) = self.tasks.interactive() else {
            return;
        };
        if (live.target.window.is_some() || live.target.control.is_some())
            && live.refreshed.elapsed() >= Duration::from_millis(250)
        {
            live.refreshed = Instant::now();
            if let Ok(next) = live.target.bounds() {
                live.bounds = next;
            }
        }
        live.visible = live
            .overlay
            .show(ctx, live.bounds, |image| job.set_annotation(image));
    }

    pub(super) fn recorder_controls(&mut self, ui: &mut Ui) {
        let Some(clock) = &mut self.recorder.clock else {
            return;
        };
        if !clock.controls_placed {
            if let Some(live) = &self.recorder.live {
                screenshot::place_controls(ui.ctx(), live.bounds);
            }
            clock.controls_placed = true;
        }
        #[cfg(windows)]
        if clock.excluded.is_none() {
            clock.excluded = exclude_controls();
        }
        let progress = self
            .tasks
            .interactive()
            .map(|job| job.progress())
            .unwrap_or_default();
        let elapsed = Duration::from_millis(progress.duration_ms);
        let delay = clock
            .start
            .saturating_duration_since(clock.paused.unwrap_or_else(Instant::now));
        let finishing = clock.finishing || progress.finalizing;
        let can_control = delay.is_zero() && !finishing;
        let seconds = elapsed.as_secs();
        let timer = if self.cancelled {
            tr!(recording_canceling).to_owned()
        } else if finishing {
            tr!(recording_saving).to_owned()
        } else if !delay.is_zero() {
            tr!(
                recording_toolbar_countdown,
                delay.as_secs_f32().ceil() as u64
            )
        } else if progress.duration_ms == 0 && !self.paused {
            tr!(recording_starting).to_owned()
        } else {
            format!(
                "{:02}:{:02}:{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            )
        };
        let mut area = ui.available_rect_before_wrap();
        area.max.y = area.min.y + 34.;
        let mut row = ui.new_child(
            UiBuilder::new()
                .max_rect(area)
                .layout(Layout::left_to_right(Align::Center)),
        );
        row.style_mut().override_font_id = Some(FontId::proportional(13.0));
        row.spacing_mut().item_spacing.x = 6.0;
        row.spacing_mut().button_padding.x = 4.0;
        row.spacing_mut().interact_size.y = 29.0;
        const DRAW: f32 = 52.;
        const PAUSE: f32 = 62.;
        const STOP: f32 = 92.;
        const CANCEL: f32 = 56.;
        let gap = row.spacing().item_spacing.x;
        let buttons_width = PAUSE
            + STOP
            + CANCEL
            + gap * 3.
            + if self.recorder.live.is_some() {
                DRAW + gap
            } else {
                0.
            };
        let (status, response) = row.allocate_exact_size(
            vec2((area.width() - buttons_width).max(96.0), 30.0),
            Sense::drag(),
        );
        if response.drag_started() {
            row.ctx()
                .send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        let tip = tr!(
            recording_toolbar_frame_status,
            progress.frames,
            progress.missed
        );
        #[cfg(windows)]
        let tip = if clock.excluded == Some(false) {
            tr!(recording_toolbar_exclusion_hint, tip)
        } else {
            tip
        };
        response.on_hover_text(tip);
        let color = if self.paused || !delay.is_zero() {
            Color32::from_rgb(219, 135, 25)
        } else {
            RED
        };
        row.painter()
            .circle_filled(status.left_center() + vec2(9.0, 0.0), 5.0, color);
        row.painter().text(
            status.left_center() + vec2(21.0, 0.0),
            egui::Align2::LEFT_CENTER,
            timer,
            FontId::proportional(14.0),
            row.visuals().text_color(),
        );
        if let Some(total) = clock.duration {
            let mut bar = status;
            bar.min.y = bar.max.y - 2.0;
            bar.max.x =
                bar.min.x + bar.width() * (elapsed.as_secs_f32() / total.as_secs_f32()).min(1.0);
            row.painter().rect_filled(bar, 1.0, color);
        }
        if let Some(live) = &mut self.recorder.live {
            if row
                .add_enabled(
                    can_control,
                    Button::selectable(live.visible, tr!(draw_overlay)).min_size(vec2(DRAW, 29.)),
                )
                .on_hover_text(tr!(draw_while_recording))
                .clicked()
            {
                live.visible = !live.visible;
                if !live.visible {
                    if let Some(job) = self.tasks.interactive() {
                        live.overlay.finish(|image| job.set_annotation(image));
                    }
                }
            }
        }
        if row
            .add_enabled(
                can_control || (self.paused && !finishing),
                Button::new(if self.paused { tr!(resume) } else { tr!(pause) })
                    .min_size(vec2(PAUSE, 29.0)),
            )
            .clicked()
        {
            self.toggle_pause();
        }
        if row
            .add_enabled(
                can_control,
                Button::new(RichText::new(tr!(recording_stop_and_save)).color(Color32::WHITE))
                    .fill(RED)
                    .min_size(vec2(STOP, 29.0)),
            )
            .clicked()
        {
            self.stop_recording();
        }
        if row
            .add_enabled(
                !self.cancelled,
                Button::new(tr!(cancel)).min_size(vec2(CANCEL, 29.0)),
            )
            .on_hover_text(tr!(discard_this_recording))
            .clicked()
        {
            self.cancel_recording();
        }
        if let Some(live) = self.recorder.live.as_mut().filter(|s| s.visible) {
            if !live.overlay.toolbar(ui) {
                live.visible = false;
                if let Some(job) = self.tasks.interactive() {
                    live.overlay.finish(|image| job.set_annotation(image));
                }
            }
        }
        if !self.paused {
            row.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }

    pub(crate) fn begin_capture(&mut self, video: bool) {
        if self.recorder.screenshot_target.is_some() {
            if self.recorder.visibility.pending.is_some()
                || !matches!(
                    self.selected,
                    Some(Tool::VideoRecording | Tool::QuickRecording)
                )
            {
                return;
            }
            // A tray command can arrive before the default endpoints have been
            // enumerated. Route it through the same dialog as the record button.
            self.recorder.start_screenshot = true;
            self.ctx.request_repaint_of(egui::ViewportId::ROOT);
            return;
        }
        self.start_panel_capture(video);
    }

    fn start_panel_capture(&mut self, video: bool) {
        let screenshot = self.recorder.screenshot_target.is_some();
        let format = if screenshot {
            if self.screenshot_video() {
                "mp4"
            } else {
                "apng"
            }
        } else if video {
            if let Some(draft) = self.recorder.video_panel.take() {
                if !draft.ready {
                    self.output_message = tr!(recording_check_output_and_encoders).into();
                    self.recorder.video_panel = Some(draft);
                    return;
                }
                draft.apply(self);
                &self.recorder.video_panel.insert(draft).format
            } else {
                // A tray action can arrive before the video form's first frame.
                self.output_message = tr!(recording_checking_encoders).into();
                return;
            }
        } else {
            &self.quick_format
        };
        let directory = if video && matches!(format, "mp4" | "webm") {
            self.recorder
                .video_directory
                .as_ref()
                .filter(|dir| !screenshot || !dir.to_string_lossy().trim().is_empty())
                .unwrap_or(&self.settings.output_directory)
        } else {
            &self.settings.output_directory
        };
        if directory.to_string_lossy().trim().is_empty() && !screenshot {
            self.output_message = tr!(choose_an_output_folder).into();
            return;
        }
        let path = unique_output_path(directory, "capture", format);
        let mut options = self.recorder_options(path);
        if video && !screenshot {
            options.camera = self.recorder.camera.clone();
            if let Some(form) = &mut self.recorder.video_panel {
                form.output = Some(options.path.clone());
            }
        }
        if screenshot {
            if self.recorder.visibility.pending.is_none() && !self.busy() {
                self.recorder.visibility = Default::default();
                if !self.screenshot_options(&mut options) {
                    return;
                }
                self.recorder.visibility.pending = Some(Box::new(options));
                self.ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
        } else {
            self.start_recording(options);
        }
    }
}

fn recording_display_scale(target: super::Target) -> f32 {
    // ScreenCaptureKit's composite desktop is already in display points.
    // A portal source has no known display before the system chooser opens.
    if (cfg!(target_os = "macos") && target.desktop_region.is_some())
        || ritsukage_desktop::portal_session()
    {
        return 1.;
    }
    let Ok([x, y, w, h]) = target.bounds() else {
        return 1.;
    };
    let Ok(displays) = ritsukage_desktop::selection_monitors() else {
        return 1.;
    };
    let (x, y, w, h) = (i64::from(x), i64::from(y), i64::from(w), i64::from(h));
    let (mut largest, mut factor) = (0, 1.);
    for display in displays {
        let left = i64::from(display.x);
        let top = i64::from(display.y);
        let width = (x + w).min(left + i64::from(display.width)) - left.max(x);
        let height = (y + h).min(top + i64::from(display.height)) - top.max(y);
        let area = width.max(0) * height.max(0);
        if area > largest {
            largest = area;
            factor = display.scale_factor;
        }
    }
    factor
}

fn video_color(mode: u8, target: super::Target) -> u8 {
    #[cfg(windows)]
    if mode == 2 && matches!(target.supports_hdr(), Ok(false)) {
        return 0;
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        if mode == 2 {
            return 0;
        }
    }
    mode
}

pub(super) fn recording_options(
    rec: &Recorder,
    config: &super::Settings,
    mut target: super::Target,
    mut path: PathBuf,
) -> Options {
    let settings = &config.recording;
    let animated = animation(&path)
        || path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("png"));
    let dpi = &config.storage.dpi;
    let feature = if rec.screenshot_target.is_some() {
        dpi.screenshot_recording
    } else if !animated {
        dpi.video_recording
    } else {
        dpi.quick_recording
    };
    let output_scale = if feature.unwrap_or(dpi.logical_pixels) {
        dpi.scale_for(feature, recording_display_scale(target))
    } else {
        1.
    };
    let webm = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("webm"));
    let audio = !animated && (!webm || !config.use_ffmpeg);
    let system = (audio && settings.include_system_audio).then_some(rec.system_gain);
    let microphone = (audio && settings.include_microphone).then_some(rec.microphone_gain);
    let color = if rec.screenshot_target.is_some() {
        rec.screenshot_color
    } else {
        video_color(config.capture.color_mode, target)
    };
    if animated && color == 1 && !hdr_animation(&path) {
        path.set_extension("hdr.png");
    }

    target.cursor = settings.include_cursor;
    Options {
        color: match color {
            1 => ritsukage_recording::ColorMode::Hdr,
            2 => ritsukage_recording::ColorMode::Both,
            _ => ritsukage_recording::ColorMode::Sdr,
        },
        tone_map: config.capture.tone_map,
        target,
        path,
        output_scale,
        fps: if animated {
            settings.fps
        } else {
            rec.video_fps
        },
        divisor: if animated {
            rec.quick_divisor
        } else {
            rec.video_divisor
        },
        cursor: settings.include_cursor,
        quality: if animated {
            rec.quality
        } else {
            rec.video_quality.unwrap_or(80)
        },
        use_ffmpeg: webm && config.use_ffmpeg,
        camera: Default::default(),
        duration_ms: (rec.limit != 0).then_some(u64::from(rec.limit) * 1000),
        delay_ms: u64::from(rec.countdown) * 1000,
        system,
        microphone,
        audio_inputs: Vec::new(),
        system_device: system.and(rec.system.as_ref()).cloned(),
        microphone_device: microphone.and(rec.microphone.as_ref()).cloned(),
        separate_audio_tracks: rec.separate && system.is_some() && microphone.is_some(),
        record_input: !ritsukage_desktop::portal_session()
            && settings.record_input
            && (settings.show_clicks || settings.show_keys),
        show_clicks: settings.show_clicks,
        show_keys: settings.show_keys,
        click_radius: settings.click_radius,
        input_effects: rec.input_effects,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_routes_animation_and_video_settings_to_their_encoders() {
        let mut rec = Recorder::default();
        rec.restore_preferences(&serde_json::json!({
            "system": "", "microphone": "mic-2", "system_gain": 73, "microphone_gain": 95,
            "separate": true, "video_fps": 60, "video_divisor": 1, "video_quality": 100,
            "quick_divisor": 3, "quality": 45, "countdown": 2, "limit": 8
        }));
        let mut config = super::super::Settings::default();
        config.recording.fps = 16;
        config.recording.include_cursor = true;
        config.recording.include_system_audio = true;
        config.recording.include_microphone = true;
        let options =
            |name: &str| recording_options(&rec, &config, Default::default(), name.into());
        let video = options("test.mp4");
        assert_eq!((video.fps, video.divisor, video.quality), (60, 1, 100));
        assert_eq!((video.system, video.microphone), (Some(73), Some(95)));
        assert!(video.separate_audio_tracks && video.system_device.is_none());
        assert_eq!(video.microphone_device.as_deref(), Some("mic-2"));
        let gif = options("test.gif");
        assert_eq!((gif.fps, gif.divisor, gif.quality), (16, 3, 45));
        assert!(!gif.separate_audio_tracks && gif.system.is_none() && gif.microphone.is_none());
        assert!(gif.cursor && gif.target.cursor && gif.microphone_device.is_none());
        assert_eq!((gif.delay_ms, gif.duration_ms), (2000, Some(8000)));
        config.capture.color_mode = 1;
        config.capture.tone_map = 1;
        let hdr = recording_options(&rec, &config, Default::default(), "test.gif".into());
        assert_eq!(hdr.path, Path::new("test.hdr.png"));
        assert_eq!(hdr.color, ritsukage_recording::ColorMode::Hdr);
        assert_eq!((hdr.tone_map, hdr.fps, hdr.divisor), (1, 16, 3));
        assert!(hdr.system.is_none() && hdr.microphone.is_none());
    }
}
