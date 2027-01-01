use super::{number_input, CaptureApp, ANIMATIONS};
use egui::{vec2, Align, Button, ComboBox, DragValue, Label, Layout, ScrollArea, Slider, Ui};
use ritsukage_audio_core::AudioSource;
use ritsukage_camera::{CameraOptions, CameraShape, CameraSlot};
use std::sync::mpsc::{self, Receiver, TryRecvError};

type Choices = Result<Vec<(String, String)>, String>;
type AudioDevices = ([Choices; 2], [bool; 2]);

// The original form keeps one set of edits across container switches. Only
// starting a recording updates the selected encoder's saved preferences.
pub(super) struct Draft {
    pub(super) ready: bool,
    checking: bool,
    pub(super) format: String,
    fps: u32,
    divisor: u32,
    quality: u8,
    pub(super) directory: String,
    pub(super) output: Option<std::path::PathBuf>,
    include_system_audio: bool,
    include_microphone: bool,
    system: Option<String>,
    microphone: Option<String>,
}

impl Draft {
    fn new(app: &CaptureApp) -> Self {
        let rec = &app.recorder;
        let mut form = Self {
            ready: false,
            checking: false,
            format: app.video_format.clone(),
            fps: rec.video_fps,
            divisor: rec.video_divisor,
            quality: rec.video_quality.unwrap_or(80),
            directory: String::new(),
            output: None,
            include_system_audio: app.settings.recording.include_system_audio,
            include_microphone: app.settings.recording.include_microphone,
            system: rec.system.clone(),
            microphone: rec.microphone.clone(),
        };
        let mut directory = rec.video_directory.as_ref();
        if form.animated() {
            form.fps = app.settings.recording.fps;
            form.divisor = rec.quick_divisor;
            form.quality = rec.quality;
            directory = None;
        }
        form.directory = directory
            .filter(|path| !path.to_string_lossy().trim().is_empty())
            .unwrap_or(&app.settings.output_directory)
            .to_string_lossy()
            .into_owned();
        form
    }

    fn animated(&self) -> bool {
        ANIMATIONS.iter().any(|(ext, _)| *ext == self.format)
    }

    fn saved_output(&self, recorder: &super::Recorder) -> Option<&std::path::PathBuf> {
        self.output.as_ref().filter(|path| {
            recorder.stats.is_some() && recorder.capture_path.as_ref() == Some(*path)
        })
    }

    pub(super) fn apply(&self, app: &mut CaptureApp) {
        let recorder = &mut app.recorder;
        if self.animated() {
            app.quick_format.clone_from(&self.format);
            app.settings.recording.fps = self.fps;
            recorder.quick_divisor = self.divisor;
            recorder.quality = self.quality;
            app.settings.output_directory = self.directory.as_str().into();
        } else {
            app.video_format.clone_from(&self.format);
            recorder.video_fps = self.fps;
            recorder.video_divisor = self.divisor;
            recorder.video_quality = Some(self.quality);
            recorder.video_directory = Some(self.directory.as_str().into());
            app.settings.recording.include_system_audio = self.include_system_audio;
            app.settings.recording.include_microphone = self.include_microphone;
            recorder.system.clone_from(&self.system);
            recorder.microphone.clone_from(&self.microphone);
        }
    }
}

#[derive(Default)]
pub(super) struct Devices {
    pub(super) audio: Option<[Choices; 2]>,
    pub(super) default_audio: [bool; 2],
    cameras: Option<Choices>,
    pub(super) preview: super::screenshot::camera::CameraPreview,
    audio_task: Option<Receiver<AudioDevices>>,
    camera_task: Option<Receiver<Choices>>,
    encoder_task: Option<Receiver<Encoders>>,
    encoders: Option<Encoders>,
    external: bool,
    color_source: Option<(ritsukage_desktop::Target, u8)>,
    #[cfg(windows)]
    hdr_task: Option<Receiver<bool>>,
    #[cfg(windows)]
    hdr: Option<bool>,
    options_open: bool,
}

#[derive(Clone, Copy, Default)]
struct Encoders {
    mp4: bool,
    aac: bool,
    webm: bool,
    opus: bool,
}

impl Encoders {
    fn probe(external: bool) -> Self {
        use ritsukage_recording::platform;
        #[cfg(any(windows, target_os = "linux"))]
        let supported = |container, codec, audio| {
            platform::validate_system_profile(&ritsukage_video_core::VideoProfile {
                container,
                codec,
                audio,
                width: 1280,
                height: 720,
                fps: 30,
            })
            .is_ok()
        };
        #[cfg(windows)]
        let (mp4, aac) = {
            use ritsukage_video_core::{AudioCodec::Aac, VideoCodec::H264, VideoContainer::Mp4};
            let aac = supported(Mp4, H264, Some(Aac));
            (aac || supported(Mp4, H264, None), aac)
        };
        #[cfg(not(windows))]
        let (mp4, aac) = {
            let caps = platform::video_capabilities();
            (caps.h264, caps.aac)
        };
        let (webm, opus) = if external {
            (ritsukage_ffmpeg_core::executable_path().is_some(), false)
        } else {
            #[cfg(target_os = "linux")]
            {
                use ritsukage_video_core::{
                    AudioCodec::Opus, VideoCodec::Vp9, VideoContainer::WebM,
                };
                let opus = supported(WebM, Vp9, Some(Opus));
                (opus || supported(WebM, Vp9, None), opus)
            }
            #[cfg(not(target_os = "linux"))]
            {
                (true, true)
            }
        };
        Self {
            mp4,
            aac,
            webm,
            opus,
        }
    }
}

fn discover<T: Send + 'static>(ui: &Ui, load: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = mpsc::channel();
    let ctx = ui.ctx().clone();
    std::thread::spawn(move || {
        let _ = tx.send(load());
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    });
    rx
}

impl Devices {
    fn check_encoders(
        &mut self,
        ui: &Ui,
        refresh: bool,
        external: bool,
        form: &mut Draft,
        color: u8,
    ) {
        if self.external != external || (refresh && self.encoder_task.is_none()) {
            self.encoders = None;
            self.encoder_task = None;
            self.external = external;
        }
        if self.encoders.is_some() {
            return;
        }
        let task = self
            .encoder_task
            .get_or_insert_with(|| discover(ui, move || Encoders::probe(external)));
        let caps = match task.try_recv() {
            Ok(caps) => caps,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Encoders::default(),
        };
        self.encoder_task = None;
        self.encoders = Some(caps);
        if color == 0 {
            let audio = form.include_system_audio || form.include_microphone;
            if form.format == "mp4" && !caps.mp4 && caps.webm && (!audio || caps.opus) {
                form.format = "webm".into();
                ui.ctx().request_repaint();
            } else if form.format == "webm" && !caps.webm && caps.mp4 && (!audio || caps.aac) {
                form.format = "mp4".into();
                ui.ctx().request_repaint();
            }
        }
    }

    #[cfg(windows)]
    pub(super) fn hdr(&mut self, ui: &Ui, refresh: bool) -> Option<bool> {
        if self.hdr_task.is_none() && (refresh || self.hdr.is_none()) {
            self.hdr = None;
            self.hdr_task = Some(discover(ui, ritsukage_recording::platform::hdr_available));
        }
        if let Some(task) = &self.hdr_task {
            self.hdr = Some(match task.try_recv() {
                Ok(available) => available,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => false,
            });
            self.hdr_task = None;
        }
        self.hdr
    }
    // Enumerating audio endpoints and cameras can wait on the system service.
    // Don't open any capture device while changing options.
    pub(super) fn audio(&mut self, ui: &Ui, refresh: bool) {
        if self.audio_task.is_none() && (refresh || self.audio.is_none()) {
            self.audio = None;
            self.default_audio = [false; 2];
            self.audio_task = Some(discover(ui, || {
                let lists = [AudioSource::System, AudioSource::Microphone].map(|source| {
                    ritsukage_recording::audio_devices(source).map_err(|e| e.to_string())
                });
                // WASAPI can enumerate active endpoints without a default route.
                #[cfg(windows)]
                let defaults = {
                    let caps = ritsukage_recording::platform::audio_capabilities();
                    [caps.system, caps.microphone]
                };
                #[cfg(not(windows))]
                let defaults = lists
                    .each_ref()
                    .map(|list| list.as_ref().is_ok_and(|d| !d.is_empty()));
                (lists, defaults)
            }));
        }
        if let Some(task) = &self.audio_task {
            self.audio = Some(match task.try_recv() {
                Ok((lists, defaults)) => {
                    self.default_audio = defaults;
                    lists
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => [
                    Err(tr!(recording_audio_device_list_failed).into()),
                    Err(tr!(recording_audio_device_list_failed).into()),
                ],
            });
            self.audio_task = None;
        }
    }

    pub(super) fn reset_camera_preview(&mut self) {
        self.preview = Default::default();
        self.cameras = None;
    }

    pub(super) fn screenshot_cameras(&mut self, ui: &Ui, options: &mut CameraOptions) -> bool {
        let loading = self.cameras.is_none();
        self.cameras(ui, false);
        let Some(Ok(devices)) = &self.cameras else {
            return false;
        };
        if loading && devices.len() == 1 && options.slots.iter().all(|s| s.device_id.is_none()) {
            options.slots[0].device_id = Some(devices[0].0.clone());
        }
        !devices.is_empty()
    }

    pub(super) fn camera_discovered(&self) -> bool {
        self.cameras.is_some()
    }

    fn cameras(&mut self, ui: &Ui, refresh: bool) {
        if self.camera_task.is_none() && (refresh || self.cameras.is_none()) {
            self.cameras = None;
            self.camera_task = Some(discover(ui, || {
                ritsukage_camera::list_devices()
                    .map(|devices| devices.into_iter().map(|d| (d.id, d.name)).collect())
                    .map_err(|e| e.to_string())
            }));
        }
        if let Some(task) = &self.camera_task {
            self.cameras = Some(match task.try_recv() {
                Ok(v) => v,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Err(tr!(could_not_list_cameras).into()),
            });
            self.camera_task = None;
        }
    }
}

// Original toolbar glyphs at twice the source SVG resolution.
#[derive(Clone, Copy)]
enum Glyph {
    Start,
    Refresh,
    Region,
    Window,
    Folder,
    Stop,
    Cancel,
}

impl Glyph {
    fn button(self, ui: &Ui, text: impl Into<egui::WidgetText>) -> Button<'static> {
        let key = egui::Id::unique("video-icons");
        let texture = ui
            .ctx()
            .data_mut(|d| d.get_temp::<egui::TextureHandle>(key))
            .unwrap_or_else(|| {
                let img = image::load_from_memory(include_bytes!("icons.png"))
                    .unwrap()
                    .into_rgba8();
                let handle = ui.ctx().load_texture(
                    "video-icons",
                    egui::ColorImage::from_rgba_unmultiplied(
                        [img.width() as usize, img.height() as usize],
                        &img,
                    ),
                    egui::TextureOptions::LINEAR,
                );
                ui.ctx().data_mut(|d| d.insert_temp(key, handle.clone()));
                handle
            });
        let width = texture.resolution_vec2().y / texture.resolution_vec2().x;
        let area = egui::Rect::from_min_size(
            egui::pos2(self as usize as f32 * width, 0.),
            vec2(width, 1.),
        );
        let img = egui::Image::new((texture.id(), vec2(16., 16.))).uv(area);
        Button::image_and_text(img, text).image_tint_follows_text_color(true)
    }
}

const ROW: f32 = 28.;
const LABEL_WIDTH: f32 = 160.;
const ACTION_WIDTH: f32 = 100.;
const GAP: f32 = 10.;

fn grid_line(
    ui: &mut Ui,
    caption: &str,
    checked: Option<&mut bool>,
    cell: impl FnOnce(&mut Ui, bool),
) {
    ui.push_id(caption, |ui| {
        ui.horizontal_top(|ui| {
            let size = vec2(LABEL_WIDTH - ui.spacing().item_spacing.x, ROW);
            let mut label = None;
            let enabled = if let Some(checked) = checked {
                ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                    ui.set_min_size(size);
                    ui.checkbox(checked, caption);
                    *checked
                })
                .inner
            } else {
                label = Some(ui.allocate_space(size).1);
                true
            };
            let value = ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                cell(ui, enabled);
            });
            if let Some(mut label) = label {
                label.max.y = label.max.y.max(value.response.rect.bottom());
                let mut left = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(label)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                left.label(caption);
            }
        });
    });
}

fn form_row(ui: &mut Ui, caption: &str, content: impl FnOnce(&mut Ui)) {
    grid_line(ui, caption, None, |ui, _| content(ui));
}

fn output_label(format: &str, external: bool, color: u8) -> &str {
    match format {
        "mp4" if color == 2 => "MP4 (H.264 + HEVC Main10)",
        "mp4" if color == 1 => "MP4 (HEVC Main10)",
        "webm" if external => "WebM (VP9 · FFmpeg)",
        "webm" if cfg!(target_os = "linux") => "WebM (VP9)",
        "webm" => "WebM (VP8)",
        _ => super::format_name(format),
    }
}

fn device_name<'a>(id: &Option<String>, choices: Option<&'a Choices>, default: &'a str) -> &'a str {
    let Some(id) = id else {
        return default;
    };
    let items = match choices {
        Some(Ok(items)) => items,
        Some(Err(_)) => return tr!(device_unavailable),
        None => return tr!(recording_loading_devices),
    };
    items
        .iter()
        .find(|(key, _)| key == id)
        .map_or(tr!(recording_previous_device_unavailable), |(_, name)| {
            name.as_str()
        })
}

fn choose_device(
    ui: &mut Ui,
    id: &mut Option<String>,
    choices: Option<&Choices>,
    default: &str,
    default_available: bool,
) {
    let selected = device_name(id, choices, default);
    let width = ui.available_width();
    ComboBox::from_id_salt("device")
        .width(width)
        .truncate()
        .selected_text(selected)
        .show_ui(ui, |ui| {
            ui.set_max_width(width);
            ui.add_enabled_ui(default_available, |ui| {
                ui.selectable_value(id, None, default);
            });
            if let Some(Ok(items)) = choices {
                let missing = id
                    .as_ref()
                    .is_some_and(|id| !items.iter().any(|(key, _)| key == id));
                for (key, name) in items {
                    let checked = id.as_ref() == Some(key);
                    if ui
                        .add(egui::Button::selectable(checked, name).truncate())
                        .on_hover_text(name)
                        .clicked()
                    {
                        *id = Some(key.clone());
                    }
                }
                if missing {
                    ui.add_enabled(false, egui::Button::selectable(true, selected).truncate())
                        .on_disabled_hover_text(selected);
                }
            }
        })
        .response
        .on_hover_text(selected);
}

fn device_warning(ui: &mut Ui, choices: Option<&Choices>, id: &Option<String>, kind: &str) -> bool {
    let error = match choices {
        Some(Err(error)) => error.clone(),
        Some(Ok(items)) if items.is_empty() => tr!(recording_device_refresh_hint, kind),
        Some(Ok(items))
            if id
                .as_ref()
                .is_some_and(|id| !items.iter().any(|(key, _)| key == id)) =>
        {
            tr!(recording_device_reselect_hint, kind)
        }
        None => {
            ui.spinner();
            return false;
        }
        _ => return true,
    };
    ui.colored_label(ui.visuals().error_fg_color, error);
    false
}

fn audio_row(
    ui: &mut Ui,
    label: &str,
    enabled: &mut bool,
    id: &mut Option<String>,
    choices: Option<&Choices>,
    default_available: bool,
) -> bool {
    let mut ready = true;
    grid_line(ui, label, Some(enabled), |ui, on| {
        ui.add_enabled_ui(on && choices.is_some(), |ui| {
            choose_device(ui, id, choices, tr!(default_device), default_available);
        });
        if !on {
            return;
        }
        if id.is_none()
            && matches!(choices, Some(Ok(items)) if !items.is_empty())
            && !default_available
        {
            ready = false;
            ui.colored_label(ui.visuals().error_fg_color, tr!(default_device_unavailable));
        } else {
            ready = device_warning(ui, choices, id, label);
        }
    });
    ready
}

fn camera_slot(
    ui: &mut Ui,
    index: usize,
    slot: &mut CameraSlot,
    choices: Option<&Choices>,
) -> bool {
    let mut ready = true;
    ui.push_id(index, |ui| {
        ui.horizontal(|ui| {
            ui.label(tr!(recording_camera_number, index + 1));
            choose_device(ui, &mut slot.device_id, choices, tr!(off), true);
        });
        if slot.device_id.is_none() {
            return;
        }
        ready = device_warning(ui, choices, &slot.device_id, tr!(camera));
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut slot.shape, CameraShape::Rectangle, tr!(rectangle));
            ui.selectable_value(&mut slot.shape, CameraShape::Circle, tr!(circle));
            ui.checkbox(&mut slot.mirrored, tr!(mirror));
            ui.label(tr!(rotation));
            ComboBox::from_id_salt("rotation")
                .width(72.)
                .selected_text(format!("{}°", slot.rotation))
                .show_ui(ui, |ui| {
                    for angle in [0, 90, 180, 270] {
                        ui.selectable_value(&mut slot.rotation, angle, format!("{angle}°"));
                    }
                });
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!(size));
            ui.add(DragValue::new(&mut slot.size).range(1..=480).suffix(" px"));
            ui.label(tr!(border));
            ui.add(
                DragValue::new(&mut slot.border_width)
                    .range(0..=10)
                    .suffix(" px"),
            );
            ui.color_edit_button_srgb(&mut slot.border_color);
        });
        ui.horizontal_wrapped(|ui| {
            let mut fixed = slot.position.is_some();
            if ui.checkbox(&mut fixed, tr!(set_position)).changed() {
                slot.position = fixed.then_some([0, 0]);
            }
            if let Some([x, y]) = &mut slot.position {
                ui.add(DragValue::new(x).prefix("X ").suffix(" px"));
                ui.add(DragValue::new(y).prefix("Y ").suffix(" px"));
            } else {
                ui.weak(if index == 0 {
                    tr!(auto_bottom_right)
                } else {
                    tr!(auto_bottom_left)
                });
            }
        });
        if slot.shape == CameraShape::Circle {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!(offset));
                let [x, y] = &mut slot.pan;
                ui.add(DragValue::new(x).prefix("X ").suffix(" px"));
                ui.add(DragValue::new(y).prefix("Y ").suffix(" px"));
            });
        }
    });
    ready
}

pub(super) fn camera_panel(ui: &mut Ui, camera: &mut CameraOptions, devices: &mut Devices) {
    form_row(ui, tr!(picture_in_picture), |ui| {
        let refresh = ui
            .horizontal(|ui| {
                ui.checkbox(&mut camera.enabled, tr!(camera_overlay))
                    .on_hover_text(tr!(recording_camera_limit_hint));
                camera.enabled && ui.button(tr!(refresh)).clicked()
            })
            .inner;
        if !camera.enabled {
            return;
        }
        devices.cameras(ui, refresh);
        let choices = devices.cameras.as_ref();
        let mut ready = true;
        if camera.slots.iter().all(|s| s.device_id.is_none()) {
            ready = device_warning(ui, choices, &None, tr!(camera));
        }
        for (idx, slot) in camera.slots.iter_mut().enumerate() {
            ready &= camera_slot(ui, idx, slot, choices);
        }
        if ready {
            if let Err(error) = camera.validate() {
                ui.colored_label(ui.visuals().error_fg_color, error.to_string());
            }
        }
    });
}

impl CaptureApp {
    pub(super) fn quality_row(ui: &mut Ui, quality: &mut u8, animated: bool) {
        let low = if animated {
            tr!(fast)
        } else {
            tr!(smaller_file)
        };
        let options = [(100, tr!(high_quality)), (80, tr!(balanced)), (45, low)];
        let label = options
            .iter()
            .find(|(n, _)| *n == *quality)
            .map_or_else(|| format!("{}%", quality), |(_, label)| label.to_string());
        let choices = |ui: &mut Ui| {
            for (n, caption) in options {
                if ui.selectable_value(quality, n, caption).clicked() {
                    ui.close();
                }
            }
            ui.separator();
            ui.spacing_mut().slider_width = 76.;
            ui.add(Slider::new(quality, 0..=100));
        };
        if egui::menu::is_in_menu(ui) {
            ui.menu_button(tr!(recording_quality_label, label), choices);
        } else {
            ComboBox::from_id_salt("quality")
                .width(136.)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .selected_text(label)
                .show_ui(ui, choices);
        }
    }

    pub(super) fn timer_options(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!(delay));
            ui.add(
                DragValue::new(&mut self.recorder.countdown)
                    .range(0..=3600)
                    .suffix(tr!(seconds_suffix)),
            );
            ui.label(tr!(limit));
            ui.add(
                DragValue::new(&mut self.recorder.limit)
                    .range(0..=86400)
                    .suffix(tr!(seconds_suffix)),
            )
            .on_hover_text(tr!(set_to_0_to_stop_manually));
        });
    }

    pub(super) fn input_options(&mut self, ui: &mut Ui) {
        if ritsukage_desktop::portal_session() {
            return;
        }
        let rec = &mut self.settings.recording;
        ui.checkbox(&mut rec.record_input, tr!(show_input));
        if rec.record_input {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut rec.show_clicks, tr!(clicks));
                if rec.show_clicks {
                    ui.add(
                        DragValue::new(&mut rec.click_radius)
                            .range(4..=96)
                            .suffix(" px"),
                    );
                }
                ui.checkbox(&mut rec.show_keys, tr!(keys))
                    .on_hover_text(tr!(recording_keystroke_privacy_warning));
            });
        }
    }

    fn video_options(&mut self, ui: &mut Ui, audio: bool, form: &Draft) {
        if !self.recorder.devices.options_open {
            return;
        }
        let ctx = ui.ctx();
        let dialog = egui::Modal::new(egui::Id::unique("video-options")).show(ctx, |ui| {
            ui.set_width(510_f32.min(ctx.content_rect().width() - 40.));
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            ui.spacing_mut().interact_size.y = ROW;
            ui.horizontal(|ui| {
                ui.strong(tr!(recording_options));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("×").on_hover_text(tr!(close)).clicked() {
                        ui.close();
                    }
                });
            });
            ScrollArea::vertical()
                .max_height((ctx.content_rect().height() - 100.).max(100.))
                .show(ui, |ui| {
                    form_row(ui, tr!(timer), |ui| self.timer_options(ui));
                    if audio {
                        let rec = &mut self.recorder;
                        for (label, enabled, gain) in [
                            (
                                tr!(system_volume),
                                form.include_system_audio,
                                &mut rec.system_gain,
                            ),
                            (
                                tr!(microphone_volume),
                                form.include_microphone,
                                &mut rec.microphone_gain,
                            ),
                        ] {
                            form_row(ui, label, |ui| {
                                ui.spacing_mut().slider_width =
                                    (ui.available_width() - 70.).max(80.);
                                ui.add_enabled(enabled, Slider::new(gain, 0..=200).suffix("%"));
                            });
                        }
                        form_row(ui, tr!(audio_tracks), |ui| {
                            ui.add_enabled(
                                form.include_system_audio && form.include_microphone,
                                egui::Checkbox::new(
                                    &mut rec.separate,
                                    tr!(recording_separate_audio_tracks),
                                ),
                            )
                            .on_disabled_hover_text(tr!(recording_audio_sources_required));
                        });
                    }
                    super::video_camera(ui, &mut self.recorder);
                    if !ritsukage_desktop::portal_session() {
                        form_row(ui, tr!(input), |ui| self.input_options(ui));
                        if self.settings.recording.record_input {
                            crate::preferences::recording_effects(
                                ui,
                                &mut self.recorder.input_effects,
                            );
                        }
                    }
                });
        });
        if dialog.should_close() {
            self.recorder.devices.options_open = false;
        }
    }

    fn video_parameters(&mut self, ui: &mut Ui, form: &mut Draft) -> bool {
        form.checking = false;
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        ui.spacing_mut().interact_size.y = ROW;
        ui.spacing_mut().button_padding = vec2(10., 5.);
        form_row(ui, tr!(capture_region), |ui| {
            ui.spacing_mut().item_spacing.y = 5.;
            let label = if !self.has_target() {
                tr!(no_region_selected).into()
            } else {
                self.recorder.sources.label(self.target, true)
            };
            ui.add(Label::new(&label).truncate()).on_hover_text(&label);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                if ui
                    .add(
                        Glyph::Region
                            .button(ui, tr!(screen_region))
                            .min_size(vec2(0., 30.)),
                    )
                    .clicked()
                {
                    self.select_recorder_source(true, false);
                }
                let window = ui.add(
                    Glyph::Window
                        .button(ui, tr!(window_content))
                        .min_size(vec2(0., 30.)),
                );
                if window.clicked() {
                    self.select_recorder_source(true, true);
                }
                self.source_menu(&window, true);
            });
        });
        let mut refresh = false;
        let mut ready = true;
        let color = match self.settings.capture.color_mode {
            2 if self.has_target() => {
                let cached = &mut self.recorder.devices.color_source;
                if !matches!(cached, Some((source, _)) if *source == self.target) {
                    *cached = Some((self.target, super::video_color(2, self.target)));
                }
                cached.unwrap().1
            }
            mode => mode,
        };
        form_row(ui, tr!(video_format), |ui| {
            ui.spacing_mut().item_spacing.y = 4.;
            ui.horizontal(|ui| {
                let external = self.settings.use_ffmpeg;
                ComboBox::from_id_salt("video-format")
                    .width(ui.available_width() - ACTION_WIDTH - GAP)
                    .truncate()
                    .selected_text(output_label(&form.format, external, color))
                    .show_ui(ui, |ui| {
                        for format in ["gif", "webp", "apng", "mp4", "webm"] {
                            ui.selectable_value(
                                &mut form.format,
                                format.into(),
                                output_label(format, external, color),
                            );
                        }
                    });
                refresh = ui
                    .add_sized([ACTION_WIDTH, 30.], Glyph::Refresh.button(ui, tr!(refresh)))
                    .on_hover_text(tr!(refresh_devices))
                    .clicked();
                if refresh {
                    self.recorder.devices.color_source = None;
                }
            });
            if !form.animated() && color != 1 {
                let devices = &mut self.recorder.devices;
                devices.check_encoders(ui, refresh, self.settings.use_ffmpeg, form, color);
                let error = match devices.encoders {
                    None => {
                        ready = false;
                        form.checking = true;
                        None
                    }
                    Some(caps) if form.format == "webm" && !caps.webm => {
                        Some(if self.settings.use_ffmpeg {
                            tr!(recording_ffmpeg_missing)
                        } else {
                            tr!(webm_encoder_unavailable)
                        })
                    }
                    Some(caps) if form.format == "mp4" && !caps.mp4 => {
                        Some(tr!(recording_h264_encoder_unavailable))
                    }
                    _ => None,
                };
                if let Some(error) = error {
                    ready = false;
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            }
            if color == 0 {
                ui.weak("SDR");
            } else if form.animated() && cfg!(windows) {
                ui.weak(if color == 2 {
                    "SDR + HDR (APNG)"
                } else {
                    "HDR (APNG)"
                });
            } else if !cfg!(windows) || form.format != "mp4" {
                ready = false;
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    if cfg!(windows) {
                        tr!(recording_webm_hdr_unsupported)
                    } else {
                        tr!(recording_system_hdr_unsupported)
                    },
                );
            } else {
                #[cfg(windows)]
                match self.recorder.devices.hdr(ui, refresh) {
                    Some(true) => {
                        ui.weak(if color == 2 { "SDR + HDR" } else { "HDR" });
                    }
                    Some(false) => {
                        ready = false;
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            tr!(recording_hevc_main10_unavailable),
                        );
                    }
                    None => {
                        ready = false;
                        ui.weak(tr!(recording_checking_hevc_main10));
                    }
                }
            }
        });
        let animated = form.animated();
        form_row(ui, tr!(frame_rate), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.y = 5.;
                number_input(ui, &mut form.fps, vec2(80., ROW));
                ui.label(tr!(video_scale_divisor));
                number_input(ui, &mut form.divisor, vec2(80., ROW));
                ui.checkbox(
                    &mut self.settings.recording.include_cursor,
                    tr!(show_cursor),
                );
            });
        });
        let audio = form.format == "mp4" || (!self.settings.use_ffmpeg && form.format == "webm");
        form_row(ui, tr!(quality), |ui| {
            ui.horizontal(|ui| {
                if form.format == "apng" || (animated && color == 1) {
                    ui.label(tr!(lossless));
                } else {
                    Self::quality_row(ui, &mut form.quality, animated);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_sized(
                            [ACTION_WIDTH, 30.],
                            Button::new(tr!(recording_more_options)),
                        )
                        .clicked()
                    {
                        self.recorder.devices.options_open = true;
                    }
                });
            });
        });
        self.video_options(ui, audio, form);
        if audio {
            let rec = &mut self.recorder;
            rec.devices.audio(ui, refresh);
            let lists = &rec.devices.audio;
            form.checking |= lists.is_none();
            ready &= lists.is_some();
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 6.;
                ready &= audio_row(
                    ui,
                    tr!(system_audio),
                    &mut form.include_system_audio,
                    &mut form.system,
                    lists.as_ref().map(|d| &d[0]),
                    rec.devices.default_audio[0],
                );
                ready &= audio_row(
                    ui,
                    tr!(microphone),
                    &mut form.include_microphone,
                    &mut form.microphone,
                    lists.as_ref().map(|d| &d[1]),
                    rec.devices.default_audio[1],
                );
                if color != 1 && (form.include_system_audio || form.include_microphone) {
                    if let Some(caps) = rec.devices.encoders {
                        let missing = match form.format.as_str() {
                            "mp4" if caps.mp4 && !caps.aac => Some("AAC"),
                            "webm" if caps.webm && !caps.opus => Some("Opus"),
                            _ => None,
                        };
                        if let Some(codec) = missing {
                            ready = false;
                            ui.colored_label(
                                ui.visuals().error_fg_color,
                                tr!(recording_codec_unavailable, codec),
                            );
                        }
                    }
                }
            });
        } else if form.format == "webm" {
            form_row(ui, tr!(audio), |ui| {
                ui.weak(tr!(video_only))
                    .on_hover_text(tr!(recording_ffmpeg_audio_requirement));
            });
        }
        if self.recorder.camera.enabled {
            let recorder = &mut self.recorder;
            recorder.devices.cameras(ui, refresh);
            let choices = recorder.devices.cameras.as_ref();
            for slot in &recorder.camera.slots {
                if slot.device_id.is_some() {
                    ready &= device_warning(ui, choices, &slot.device_id, tr!(camera));
                }
            }
            if let Err(error) = recorder.camera.validate() {
                ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                ready = false;
            }
        }
        form_row(ui, tr!(output_folder), |ui| {
            ui.horizontal(|ui| {
                let response = ui.add_sized(
                    [ui.available_width() - ACTION_WIDTH - GAP, ROW],
                    egui::TextEdit::singleline(&mut form.directory)
                        .align(egui::Align2::LEFT_CENTER),
                );
                response.on_hover_text(&form.directory);
                if ui
                    .add_sized(
                        [ACTION_WIDTH, 30.],
                        Glyph::Folder.button(ui, tr!(recording_browse)),
                    )
                    .clicked()
                {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_directory(&form.directory)
                        .pick_folder()
                    {
                        form.directory = path.to_string_lossy().into_owned();
                    }
                }
                ready &= !form.directory.trim().is_empty();
            });
        });
        ready && !self.recorder.devices.options_open
    }

    pub(super) fn video_recorder(&mut self, ui: &mut Ui) {
        let bounds = ui.ctx().content_rect();
        let mut surface = ui.painter().clone();
        surface.set_clip_rect(bounds);
        let workspace = if ui.visuals().dark_mode {
            egui::Color32::from_rgb(23, 24, 26)
        } else {
            egui::Color32::from_gray(245)
        };
        surface.rect_filled(bounds, 0., workspace);
        egui::Frame::NONE.inner_margin(6).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(6., 0.);
            let width = ui.available_width();
            let saving = self.recording && self.saving_capture();
            let progress = self.tasks.interactive().map(|job| job.progress());
            let form = self.recorder.video_panel.as_ref();
            let checking = form.is_some_and(|form| form.checking);
            let remaining = self.recorder.clock.as_ref().map_or(0, |clock| {
                clock
                    .start
                    .saturating_duration_since(clock.paused.unwrap_or_else(std::time::Instant::now))
                    .as_secs_f32()
                    .ceil() as u32
            });
            let status = if !saving && remaining > 0 {
                tr!(recording_start_countdown, remaining)
            } else if let Some(report) = progress.filter(|_| !saving && !self.paused) {
                let seconds = report.duration_ms as f64 / 1000.;
                let fps = report.captured as f64 / seconds.max(0.001);
                tr!(recording_frame_statistics, seconds, fps, report.captured)
            } else if !self.busy() && checking {
                tr!(recording_checking_video_encoders).into()
            } else if let Some(saved) = form.and_then(|form| form.saved_output(&self.recorder)) {
                tr!(recording_saved_path, saved.display())
            } else {
                self.output_message.clone()
            };
            let label = ui.painter().layout(
                status.clone(),
                egui::FontId::proportional(14.),
                ui.visuals().text_color(),
                width,
            );
            let label_height = label.size().y.clamp(18., 58.);
            let progress_height = if self.recording { 4. } else { 0. };
            let height = ui.available_height() - 36. - 20. - label_height - progress_height;
            let mut form = self
                .recorder
                .video_panel
                .take()
                .unwrap_or_else(|| Draft::new(self));
            let ready = ui
                .add_enabled_ui(!self.busy(), |ui| {
                    ScrollArea::vertical()
                        .max_height(height.max(100.))
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.video_parameters(ui, &mut form))
                        .inner
                })
                .inner;
            form.ready = ready;
            if form.checking != checking {
                ui.ctx().request_repaint();
            }
            self.recorder.video_panel = Some(form);
            if self.recording {
                let (bar, _) = ui.allocate_exact_size(vec2(width, 4.), egui::Sense::hover());
                ui.painter()
                    .rect_filled(bar, 2., ui.visuals().extreme_bg_color);
                let fraction = ui.input(|i| (i.time * 3.).sin() as f32 * 0.5 + 0.5);
                let fill = egui::Rect::from_min_size(
                    bar.min + vec2(width * 0.75 * fraction, 0.),
                    vec2(width * 0.25, 4.),
                );
                ui.painter()
                    .rect_filled(fill, 2., ui.visuals().hyperlink_color);
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(50));
            }
            ui.add_space(10.);
            let (area, response) =
                ui.allocate_exact_size(vec2(width, label_height), egui::Sense::hover());
            ui.painter()
                .with_clip_rect(area)
                .galley(area.min, label, ui.visuals().text_color());
            response.on_hover_text(status);
            ui.add_space(10.);
            ui.allocate_ui_with_layout(
                vec2(width, 36.),
                Layout::right_to_left(Align::Center),
                |ui| {
                    ui.spacing_mut().button_padding = vec2(10., 5.);
                    ui.spacing_mut().interact_size.y = 30.;
                    ui.add_space(3.);
                    if self.recording {
                        if ui
                            .add_enabled(!saving, Glyph::Stop.button(ui, tr!(stop_and_save)))
                            .clicked()
                        {
                            self.stop_recording();
                        }
                        if ui
                            .add_enabled(
                                !self.cancelled,
                                Glyph::Cancel.button(ui, tr!(cancel_recording)),
                            )
                            .clicked()
                        {
                            self.cancel_recording();
                        }
                        return;
                    }
                    let has_target = self.has_target();
                    let busy = self.busy();
                    let help = if busy {
                        tr!(dashboard_finish_current_capture)
                    } else if !has_target {
                        tr!(select_a_recording_area)
                    } else {
                        tr!(recording_check_folder_and_devices)
                    };
                    let start = Glyph::Start.button(ui, tr!(start_recording));
                    if ui
                        .add_enabled(ready && has_target && !busy, start)
                        .on_disabled_hover_text(help)
                        .clicked()
                    {
                        self.begin_capture(true);
                    }
                    if let Some(path) = self
                        .recorder
                        .video_panel
                        .as_ref()
                        .and_then(|form| form.saved_output(&self.recorder))
                        .cloned()
                    {
                        let open = ui
                            .add(Glyph::Folder.button(ui, tr!(open_file)))
                            .on_hover_text(path.display().to_string());
                        if open.clicked() {
                            self.open_path(&path);
                        }
                        if path
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
                        {
                            open.context_menu(|ui| {
                                if ui.button(tr!(trim)).clicked() {
                                    self.review_path(&path);
                                    ui.close();
                                }
                            });
                        }
                    }
                },
            );
        });
    }
}
