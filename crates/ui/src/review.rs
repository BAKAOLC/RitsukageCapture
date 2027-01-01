//! The preview only keeps the newest requested position. Both the reader and
//! exporter own their native resources on the worker that creates them.
mod capture;
mod effects;
mod export;
mod output;
use super::editor::icons::Icon;
pub(crate) use effects::Progress;
use effects::{Effects, Painter};
use egui::{
    pos2, vec2, Align, ComboBox, DragValue, Key, Layout, Modifiers, Sense, Stroke, TextureHandle,
    TextureOptions, Ui,
};
use ritsukage_recording::{hdr_path, ColorMode, ReviewEffects, ReviewInput};
use ritsukage_review::{AudioPreview, Clip, Format, Info, Reader};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    time::{Duration, Instant},
};

/// The last active reader releases the editable original. Only finished
/// exports belong in the history and the recording cleanup manifest.
pub(super) struct Workspace {
    directory: tempfile::TempDir,
    pub source: PathBuf,
    destination: PathBuf,
    color: ColorMode,
    preserve: AtomicBool,
}

impl Workspace {
    pub fn prepare(path: &mut PathBuf, color: ColorMode) -> std::io::Result<Arc<Self>> {
        let destination = std::path::absolute(&*path)?;
        let output = destination.parent().unwrap();
        std::fs::create_dir_all(output)?;
        let directory = tempfile::Builder::new()
            .prefix(".ritsukage-review-")
            .tempdir_in(output)?;
        let source = directory.path().join(destination.file_name().unwrap());
        path.clone_from(&source);
        Ok(Arc::new(Self {
            directory,
            source,
            destination,
            color,
            preserve: AtomicBool::new(false),
        }))
    }

    pub fn recover(&self) -> Vec<PathBuf> {
        // A hard link keeps the reader's path valid and cannot overwrite an
        // existing file. On filesystems without links retain the working copy.
        let mut files = vec![(self.source.clone(), self.destination.clone())];
        if self.color == ColorMode::Both {
            files.push((hdr_path(&self.source), hdr_path(&self.destination)));
        }
        files
            .into_iter()
            .map(|(source, destination)| {
                if std::fs::hard_link(&source, &destination).is_ok() {
                    destination
                } else {
                    self.preserve.store(true, Ordering::Relaxed);
                    source
                }
            })
            .collect()
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.directory.disable_cleanup(*self.preserve.get_mut());
    }
}

#[cfg(test)]
#[test]
fn editing_original_lives_through_the_last_reader_and_is_recoverable() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut path = root.path().join("screen.apng");
    let workspace = Workspace::prepare(&mut path, ColorMode::Sdr)?;
    std::fs::write(&path, b"frame")?;
    let reader = workspace.clone();
    drop(workspace);
    assert!(path.is_file());
    drop(reader);
    assert!(!path.exists());

    let mut path = root.path().join("screen.mp4");
    let workspace = Workspace::prepare(&mut path, ColorMode::Both)?;
    std::fs::write(&path, b"recording")?;
    std::fs::write(hdr_path(&path), b"hdr")?;
    let recovered = workspace.recover();
    drop(workspace);
    assert_eq!(std::fs::read(&recovered[0])?, b"recording");
    assert_eq!(std::fs::read(&recovered[1])?, b"hdr");
    Ok(())
}

struct Preview {
    seek: Sender<(u64, Option<Effects>)>,
    frames: Receiver<Result<PreviewFrame, String>>,
    pending: bool,
}
struct PreviewFrame {
    info: Info,
    color: ColorMode,
    ends: Option<Arc<[u64]>>,
    position: u64,
    effects: Option<Effects>,
    image: egui::ColorImage,
}
pub(super) enum Published {
    Saved(Vec<PathBuf>, Option<String>),
    Copied,
}
struct Export {
    done: Receiver<Result<output::Target, String>>,
    ready: Option<output::Target>,
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    mode: Save,
}
#[derive(PartialEq, Eq, Clone, Copy)]
enum Save {
    As,
    Quick,
    Copy,
}
#[derive(Default)]
enum Drag {
    Start,
    End,
    #[default]
    Position,
}
impl Drop for Export {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
#[derive(Default)]
pub(super) struct Review {
    capture: Option<capture::Capture>,
    workspace: Option<Arc<Workspace>>,
    rerecord: bool,
    path: PathBuf,
    color: ColorMode,
    info: Option<Info>,
    ends: Option<Arc<[u64]>>,
    clip: Option<Clip>,
    audio: Option<AudioPreview>,
    drag: Drag,
    clock: Option<(Instant, u64)>,
    position: u64,
    visible: u64,
    input: Option<Arc<ReviewInput>>,
    effects: Option<Effects>,
    visible_effects: Option<Effects>,
    preset: Option<(Format, u8)>,
    texture: Option<TextureHandle>,
    preview: Option<Preview>,
    export: Option<Export>,
    notice: String,
}

fn timestamp(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}
impl Review {
    pub(super) fn open(&mut self, path: &Path) -> Result<(), String> {
        self.open_capture(path, None, None, None)
    }

    pub(super) fn open_capture(
        &mut self,
        path: &Path,
        bounds: Option<[i32; 4]>,
        input: Option<ReviewInput>,
        session: Option<(&crate::recorder::Recorder, Arc<Workspace>)>,
    ) -> Result<(), String> {
        if self.export.is_some() {
            return Err(tr!(review_wait_or_cancel_export).into());
        }
        if !path.is_file() {
            return Err(tr!(review_open_failed).into());
        }
        let (tx, frames) = mpsc::sync_channel(1);
        let (recorder, workspace) = session.unzip();
        let (seek, rx) = mpsc::channel::<(u64, Option<Effects>)>();
        let input = input.map(Arc::new);
        let effects = input.as_ref().map(|input| Effects {
            style: input.defaults,
            progress: recorder
                .map(|r| r.screenshot.progress_effects)
                .unwrap_or_default(),
            range: None,
        });
        let preset = recorder.map(|r| {
            let format = match r.screenshot.review_format {
                1 => Format::Gif,
                2 => Format::Apng,
                3 => Format::WebP,
                _ => Format::Mp4,
            };
            let quality = match r.screenshot.review_quality {
                0 => 45,
                2 => 100,
                _ => 85,
            };
            (format, quality)
        });
        let track = input.clone();
        let keep = workspace.clone();
        let color = workspace.as_ref().map_or(ColorMode::Sdr, |w| w.color);
        let source = path.to_owned();
        std::thread::Builder::new()
            .name("review-preview".into())
            .spawn(move || {
                let _keep = keep;
                let mut reader = match Reader::open_color(&source, color == ColorMode::Hdr) {
                    Ok(r) => r,
                    Err(e) => {
                        let _ = tx.send(Err(format!("{e:#}")));
                        return;
                    }
                };
                let color = if reader.is_hdr() {
                    ColorMode::Hdr
                } else {
                    color
                };
                let mut info = reader.info;
                if let Some(track) = &track {
                    info.fps = track.fps.clamp(1, 100);
                }
                let ends = reader.animation_frame_ends();
                let mut composite = Vec::new();
                let mut painter = Painter::default();
                while let Ok((ms, mut effects)) = rx.recv() {
                    if let Some(style) = &mut effects {
                        if style.progress.enabled && style.range.is_none() {
                            style.range = Some((0, info.duration_ms, 10));
                        }
                    }
                    let image = reader.frame_at(ms).map(|rgba| {
                        let rgba = if let Some((input, style)) = track
                            .as_ref()
                            .zip(effects)
                            .filter(|(input, style)| style.active(input))
                        {
                            composite.clear();
                            composite.extend_from_slice(rgba);
                            painter.draw(
                                input,
                                style,
                                &mut composite,
                                (info.width, info.height),
                                ms.min(info.duration_ms - 1),
                            );
                            composite.as_slice()
                        } else {
                            rgba
                        };
                        let size = [info.width as usize, info.height as usize];
                        let scale = 1 + (info.width.max(info.height) - 1) / 1920;
                        if scale == 1 {
                            egui::ColorImage::from_rgba_unmultiplied(size, rgba)
                        } else {
                            let view = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
                                info.width,
                                info.height,
                                rgba,
                            )
                            .unwrap();
                            let frame = image::imageops::resize(
                                &view,
                                (info.width / scale).max(1),
                                (info.height / scale).max(1),
                                image::imageops::FilterType::Nearest,
                            );
                            egui::ColorImage::from_rgba_unmultiplied(
                                [frame.width() as usize, frame.height() as usize],
                                &frame,
                            )
                        }
                    });
                    if tx
                        .send(
                            image
                                .map(|image| PreviewFrame {
                                    info,
                                    color,
                                    position: ms,
                                    effects,
                                    ends: ends.clone(),
                                    image,
                                })
                                .map_err(|e| format!("{e:#}")),
                        )
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let _ = seek.send((0, effects));
        *self = Self {
            input,
            effects,
            preset,
            color,
            workspace,
            path: path.to_owned(),
            preview: Some(Preview {
                seek,
                frames,
                pending: true,
            }),
            notice: tr!(review_opening_recording).into(),
            ..Default::default()
        };
        self.set_capture(bounds);
        Ok(())
    }

    fn start_export(&mut self, ui: &Ui, clip: Clip, mode: Save) {
        self.pause();
        if clip.format != Format::Mp4 && clip.audio && self.info.is_some_and(|i| i.tracks > 0) {
            self.notice = tr!(animation_export_mute_or_choose_mp4).into();
            return;
        }
        let target = match output::Target::choose(self, ui, &clip, mode) {
            Ok(Some(target)) => target,
            Ok(None) => return,
            Err(error) => {
                self.notice = error;
                return;
            }
        };
        let color = self.color;
        let source = self.path.clone();
        let keep = self.workspace.clone();
        let input = self
            .input
            .clone()
            .zip(self.effects)
            .filter(|(input, style)| style.active(input));
        let (tx, done) = mpsc::channel();
        let progress = Arc::new(AtomicU32::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        self.export = Some(Export {
            done,
            ready: None,
            progress: progress.clone(),
            cancel: cancel.clone(),
            mode,
        });
        self.notice.clear();
        ui.ctx().request_repaint();
        std::thread::spawn(move || {
            let _keep = keep;
            let progress = |f| {
                progress.store((1000. * f) as u32, Ordering::Relaxed);
                !cancel.load(Ordering::Relaxed)
            };
            let result = target.encode(|index, count, path| {
                let hdr = color == ColorMode::Hdr || index == 1;
                let source = if index == 1 {
                    hdr_path(&source)
                } else {
                    source.clone()
                };
                let mut clip = clip.clone();
                if hdr && clip.format != Format::Mp4 {
                    clip.format = Format::Apng;
                }
                let mut painter = Painter::default();
                let progress = |p: f32| progress((index as f32 + p) / count as f32);
                if let Some((track, style)) = &input {
                    ritsukage_review::export_color(
                        &source,
                        path,
                        &clip,
                        hdr,
                        Some(&mut |rgba, size, ms| painter.draw(track, *style, rgba, size, ms)),
                        progress,
                    )
                } else {
                    ritsukage_review::export_color(&source, path, &clip, hdr, None, progress)
                }
                .map_err(|e| format!("{e:#}"))
            });
            let _ = tx.send(result);
        });
    }

    fn poll(&mut self, ui: &Ui) -> Option<Published> {
        if let Some(worker) = self.preview.as_mut() {
            match worker.frames.try_recv() {
                Ok(Ok(PreviewFrame {
                    info,
                    color,
                    position,
                    effects,
                    ends,
                    image,
                })) => {
                    worker.pending = false;
                    self.visible = position;
                    self.visible_effects = effects;
                    self.ends = ends;
                    self.info = Some(info);
                    self.color = color;
                    if self.clip.is_none() {
                        self.notice.clear();
                        let (mut format, quality) = self.preset.unwrap_or((Format::Mp4, 85));
                        if info.tracks > 0 {
                            format = Format::Mp4;
                        } else if color == ColorMode::Hdr && format != Format::Mp4 {
                            format = Format::Apng;
                        }
                        self.clip = Some(Clip {
                            start_ms: 0,
                            end_ms: info.duration_ms,
                            format,
                            fps: info.fps,
                            divisor: 1,
                            quality,
                            audio: info.tracks > 0,
                            volumes: vec![100; info.tracks],
                            speed: 10,
                        });
                    }
                    if let Some(tex) = &mut self.texture {
                        tex.set(image, TextureOptions::LINEAR);
                    } else {
                        self.texture = Some(ui.ctx().load_texture(
                            "review",
                            image,
                            TextureOptions::LINEAR,
                        ));
                    }
                }
                Ok(Err(err)) => {
                    return self.failed_preview(err);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    return self.failed_preview(tr!(review_decoding_stopped).into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(error) = self.audio.as_ref().and_then(AudioPreview::error) {
            self.notice = error;
        }
        None
    }
    fn failed_preview(&mut self, error: String) -> Option<Published> {
        self.preview = None;
        self.pause();
        self.notice = error;
        let workspace = self.workspace.as_ref()?;
        let path = workspace.recover();
        self.notice = tr!(
            dashboard_original_recording_saved,
            self.notice,
            path.iter()
                .map(|file| file.display().to_string())
                .collect::<Vec<_>>()
                .join(" · ")
        );
        Some(Published::Saved(path, None))
    }

    pub(super) fn editable_capture(&self) -> bool {
        self.workspace.is_some()
    }

    pub(super) fn export_dialog_open(&self) -> bool {
        self.editable_capture() && self.export.is_some()
    }
    pub(super) fn pause(&mut self) {
        self.clock = None;
        if let Some(audio) = &self.audio {
            audio.stop();
        }
    }

    fn play(&mut self, clip: &Clip) {
        if self.position >= clip.end_ms || self.position < clip.start_ms {
            self.position = clip.start_ms;
        }
        let start = Instant::now();
        self.clock = Some((start, self.position));
        if clip.audio {
            if self.audio.is_none() {
                match AudioPreview::with_source(&self.path, self.workspace.clone()) {
                    Ok(audio) => self.audio = Some(audio),
                    Err(error) => self.notice = error.to_string(),
                }
            }
            if let Some(audio) = &self.audio {
                audio.play(start, self.position, clip);
            }
        }
    }

    fn seek(&mut self, ms: u64) {
        self.pause();
        self.position = ms;
    }

    fn timeline(&mut self, ui: &mut Ui, clip: &mut Clip, duration: u64) {
        let (bar, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 28.), Sense::click_and_drag());
        let rail = bar.shrink2(vec2(8., 0.));
        let x = |t: u64| rail.left() + rail.width() * (t as f64 / duration as f64) as f32;
        if response.drag_started() || response.clicked() {
            let origin = ui
                .input(|i| i.pointer.press_origin())
                .or(response.interact_pointer_pos());
            if let Some(p) = origin {
                let a = (p.x - x(clip.start_ms)).abs();
                let b = (p.x - x(clip.end_ms)).abs();
                self.drag = if a.min(b) > 7. {
                    Drag::Position
                } else if a <= b {
                    Drag::Start
                } else {
                    Drag::End
                };
            }
        }
        if let Some(p) = response
            .interact_pointer_pos()
            .filter(|_| response.dragged() || response.clicked() || response.drag_stopped())
        {
            let fraction = ((p.x - rail.left()) / rail.width()).clamp(0., 1.);
            let t = (f64::from(fraction) * duration as f64).round() as u64;
            match self.drag {
                Drag::Start => {
                    clip.start_ms = t.min(clip.end_ms - 1);
                    self.seek(clip.start_ms);
                }
                Drag::End => {
                    clip.end_ms = t.max(clip.start_ms + 1);
                    self.seek(clip.end_ms);
                }
                Drag::Position => self.seek(t),
            }
        }
        let y = bar.center().y;
        let accent = ui.visuals().hyperlink_color;
        let ink = ui.visuals().text_color();
        let outline = ui.visuals().widgets.noninteractive.bg_stroke.color;
        let paint = ui.painter();
        paint.hline(rail.x_range(), y, Stroke::new(4., outline));
        paint.hline(
            x(clip.start_ms)..=x(clip.end_ms),
            y,
            Stroke::new(4., accent),
        );
        for time in [clip.start_ms, clip.end_ms] {
            paint.rect_filled(
                egui::Rect::from_center_size(pos2(x(time), y), vec2(4., 18.)),
                1.,
                ink,
            );
        }
        paint.circle(
            pos2(x(self.position), y),
            5.,
            accent,
            Stroke::new(1., ui.visuals().panel_fill),
        );
        response
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
            .on_hover_text(tr!(review_trim_and_seek_hint));
    }

    fn step_times(&self, info: Info) -> (u64, u64) {
        if let Some(ends) = self.static_ends() {
            let index = ends.partition_point(|&end| end <= self.position);
            let previous = if index < 2 { 0 } else { ends[index - 2] };
            (
                previous,
                ends.get(index).copied().unwrap_or(info.duration_ms),
            )
        } else {
            let frame = self.position * u64::from(info.fps) / 1000;
            let time = |index: u64| {
                (index * 1000)
                    .div_ceil(u64::from(info.fps))
                    .min(info.duration_ms)
            };
            (time(frame.saturating_sub(1)), time(frame + 1))
        }
    }

    fn update_clock(&mut self, clip: &Clip) {
        if let Some((start, offset)) = self.clock {
            self.position = (offset
                + (start.elapsed().as_millis() as u64 * u64::from(clip.speed)) / 10)
                .min(clip.end_ms);
            if self.position >= clip.end_ms {
                self.pause();
            }
        }
    }

    fn static_ends(&self) -> Option<&[u64]> {
        if self
            .input
            .as_ref()
            .zip(self.effects)
            .is_some_and(|(track, effects)| effects.active(track))
        {
            None
        } else {
            self.ends.as_deref()
        }
    }

    fn request_preview(&mut self, ui: &Ui, info: Info) {
        let changed = if let Some(ends) = self.static_ends() {
            let frame = |ms: u64| ends.partition_point(|&end| end <= ms.min(info.duration_ms - 1));
            frame(self.visible) != frame(self.position)
        } else if self.clock.is_some() && self.input.is_some() {
            let frame = |ms: u64| ((ms + 1) * u64::from(info.fps) - 1) / 1000;
            frame(self.visible) != frame(self.position)
        } else {
            self.visible != self.position
        };
        if let Some(worker) = self.preview.as_mut() {
            if !worker.pending && (changed || self.visible_effects != self.effects) {
                worker.pending = worker.seek.send((self.position, self.effects)).is_ok();
                ui.ctx().request_repaint_after(Duration::from_millis(12));
            }
        }
    }

    fn transport(&mut self, ui: &mut Ui, clip: &mut Clip, info: Info, toggle: bool) {
        let key = |ui: &Ui, key| {
            ui.is_enabled()
                && !ui.ctx().egui_wants_keyboard_input()
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, key))
        };
        let (previous, next) = self.step_times(info);
        ui.horizontal(|ui| {
            if Icon::First
                .show(ui, "", false, true)
                .on_hover_text(tr!(go_to_start_home))
                .clicked()
                || key(ui, Key::Home)
            {
                self.seek(clip.start_ms);
            }
            if Icon::Previous
                .show(ui, "", false, true)
                .on_hover_text(tr!(review_previous_frame_shortcut))
                .clicked()
                || key(ui, Key::ArrowLeft)
            {
                self.seek(previous);
            }
            let playing = self.clock.is_some();
            let play = if playing { Icon::Pause } else { Icon::Play };
            if play
                .show(ui, "", playing, true)
                .on_hover_text(tr!(review_play_pause_shortcut))
                .clicked()
                || toggle
                || key(ui, Key::Space)
            {
                if playing {
                    self.pause();
                } else {
                    self.play(clip);
                }
            }
            if Icon::Next
                .show(ui, "", false, true)
                .on_hover_text(tr!(review_next_frame_shortcut))
                .clicked()
                || key(ui, Key::ArrowRight)
            {
                self.seek(next);
            }
            if Icon::Last
                .show(ui, "", false, true)
                .on_hover_text(tr!(go_to_end_end))
                .clicked()
                || key(ui, Key::End)
            {
                self.seek(clip.end_ms);
            }
            ui.monospace(format!(
                "{} / {}",
                timestamp(self.position),
                timestamp(info.duration_ms)
            ));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if info.tracks > 0 {
                    ui.menu_button(if clip.audio { tr!(audio) } else { tr!(muted) }, |ui| {
                        ui.vertical(|ui| {
                            if ui.checkbox(&mut clip.audio, tr!(enable_audio)).changed()
                                && self.clock.is_some()
                            {
                                if clip.audio {
                                    self.play(clip);
                                } else if let Some(audio) = &self.audio {
                                    audio.stop();
                                }
                            }
                            let mut changed = false;
                            ui.add_enabled_ui(clip.audio, |ui| {
                                for (index, level) in clip.volumes.iter_mut().enumerate() {
                                    changed |= ui
                                        .add(
                                            egui::Slider::new(level, 0..=200)
                                                .suffix("%")
                                                .text(tr!(review_track_number, index + 1)),
                                        )
                                        .changed();
                                }
                            });
                            if changed {
                                if let Some(audio) = &self.audio {
                                    audio.levels(&clip.volumes);
                                }
                            }
                        });
                    })
                    .response
                    .on_hover_text(tr!(review_track_levels_hint));
                }
                let rate = |v: u8| format!("{}×", f32::from(v) / 10.);
                ComboBox::from_id_salt("review-rate")
                    .width(68.)
                    .selected_text(rate(clip.speed))
                    .show_ui(ui, |ui| {
                        for speed in [2, 5, 8, 10, 12, 15, 18, 20] {
                            if ui
                                .selectable_value(&mut clip.speed, speed, rate(speed))
                                .changed()
                                && self.clock.is_some()
                            {
                                self.play(clip);
                            }
                        }
                    })
                    .response
                    .on_hover_text(tr!(review_playback_speed_hint));
            });
        });
        ui.horizontal(|ui| {
            if ui.button(tr!(set_start)).on_hover_text("I").clicked() || key(ui, Key::I) {
                self.pause();
                clip.start_ms = self.position.min(clip.end_ms - 1);
            }
            if ui
                .add_sized(
                    [94., 28.],
                    DragValue::new(&mut clip.start_ms)
                        .range(0..=clip.end_ms - 1)
                        .suffix(" ms"),
                )
                .changed()
            {
                self.seek(clip.start_ms);
            }
            if ui.button(tr!(set_end)).on_hover_text("O").clicked() || key(ui, Key::O) {
                self.pause();
                clip.end_ms = self.position.max(clip.start_ms + 1);
            }
            if ui
                .add_sized(
                    [94., 28.],
                    DragValue::new(&mut clip.end_ms)
                        .range(clip.start_ms + 1..=info.duration_ms)
                        .suffix(" ms"),
                )
                .changed()
            {
                self.seek(clip.end_ms);
            }
            if ui.button(tr!(reset)).clicked() {
                self.pause();
                clip.start_ms = 0;
                clip.end_ms = info.duration_ms;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.monospace(timestamp(
                    (clip.end_ms - clip.start_ms) * 10 / u64::from(clip.speed),
                ))
                .on_hover_text(tr!(export_duration));
            });
        });
    }

    fn format_row(&self, ui: &mut Ui, clip: &mut Clip, info: Info) {
        ui.horizontal(|ui| {
            ComboBox::from_id_salt("review-format")
                .width(82.)
                .selected_text(clip.format.extension().to_uppercase())
                .show_ui(ui, |ui| {
                    for f in [Format::Mp4, Format::Gif, Format::WebP, Format::Apng] {
                        if self.color == ColorMode::Hdr && matches!(f, Format::Gif | Format::WebP) {
                            continue;
                        }
                        ui.selectable_value(&mut clip.format, f, f.extension().to_uppercase());
                    }
                });
            ui.add_sized(
                [78., 28.],
                DragValue::new(&mut clip.fps).range(1..=100).suffix(" fps"),
            );
            ui.add_sized(
                [90., 28.],
                DragValue::new(&mut clip.divisor)
                    .range(1..=100)
                    .prefix(tr!(review_scale_fraction_prefix)),
            );
            ui.add_enabled(
                clip.format != Format::Apng,
                DragValue::new(&mut clip.quality)
                    .range(1..=100)
                    .prefix(tr!(quality_prefix)),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let size = if self.color == ColorMode::Hdr {
                    clip.hdr_dimensions(info)
                } else {
                    clip.dimensions(info)
                };
                ui.weak(format!("{} × {}", size.0, size.1));
            });
        });
    }

    pub(super) fn ui(
        &mut self,
        ui: &mut Ui,
        recorder: &mut crate::recorder::Recorder,
        cursor: &mut bool,
        auto_exit: &mut bool,
    ) -> Option<(Published, bool)> {
        let before = self.effects;
        let prior = self.clip.as_ref().map(|clip| (clip.format, clip.quality));
        let output = self.show(ui);
        if let (Some(old), Some(new)) = (before, self.effects) {
            if old.style.cursor != new.style.cursor {
                *cursor = new.style.cursor;
            }
            if old.style.input != new.style.input {
                recorder.input_effects = new.style.input;
            }
            if old.progress != new.progress {
                recorder.screenshot.progress_effects = new.progress;
            }
        }
        if let (Some((old_format, old_quality)), Some(clip), Some(_)) =
            (prior, &self.clip, self.preset)
        {
            if old_format != clip.format {
                recorder.screenshot.review_format = match clip.format {
                    Format::Gif => 1,
                    Format::Apng => 2,
                    Format::WebP => 3,
                    Format::Mp4 => 0,
                };
            }
            if old_quality != clip.quality {
                recorder.screenshot.review_quality = match clip.quality {
                    0..=60 => 0,
                    100 => 2,
                    _ => 1,
                };
            }
        }
        output
            .map(|files| (files, false))
            .or_else(|| self.export_result(ui, auto_exit))
    }

    fn show(&mut self, ui: &mut Ui) -> Option<Published> {
        let output = if self.export.is_none() {
            self.poll(ui)
        } else {
            None
        };
        if let Some(mut capture) = self.capture.take() {
            self.capture_ui(ui, &mut capture);
            self.capture = Some(capture);
            return output;
        }
        let busy = self.export.is_some();
        let ready = !busy && self.clip.is_some();
        let mut save = None;
        ui.spacing_mut().button_padding = vec2(6., 4.);
        ui.spacing_mut().item_spacing = vec2(5., 5.);
        if !ui.ctx().egui_wants_keyboard_input() {
            if !busy && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ui.input_mut(|i| {
                if ready {
                    save = if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::S) {
                        Some(Save::Quick)
                    } else if i.consume_key(Modifiers::COMMAND, Key::S) {
                        Some(Save::As)
                    } else if i.events.iter().any(|e| matches!(e, egui::Event::Copy)) {
                        Some(Save::Copy)
                    } else {
                        None
                    };
                }
            });
        }
        ui.horizontal(|ui| {
            if self.editable_capture() {
                if Icon::Redo
                    .show(ui, "", false, !busy)
                    .on_hover_text(tr!(record_again))
                    .clicked()
                {
                    self.rerecord = true;
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            } else if Icon::Open
                .show(ui, tr!(open_recording), false, !busy)
                .clicked()
            {
                self.pause();
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter(tr!(video), &["mp4", "m4v", "mov", "webm"])
                    .add_filter("APNG", &["apng", "png"])
                    .pick_file()
                {
                    if let Err(e) = self.open(&path) {
                        self.notice = e;
                    }
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if Icon::Save
                    .show(ui, tr!(save_as), false, ready)
                    .on_hover_text(tr!(review_save_as_shortcut))
                    .clicked()
                {
                    save = Some(Save::As);
                }
                if ui
                    .add_enabled(ready, egui::Button::new(tr!(quick_save)))
                    .on_hover_text(if self.editable_capture() {
                        tr!(review_quick_save_shortcut)
                    } else {
                        tr!(review_save_beside_original_shortcut)
                    })
                    .clicked()
                {
                    save = Some(Save::Quick);
                }
                let copy_hint = if self.editable_capture() {
                    tr!(review_copy_shortcut)
                } else {
                    tr!(review_save_and_copy_shortcut)
                };
                if Icon::Copy
                    .show(ui, "", false, ready)
                    .on_hover_text(copy_hint)
                    .clicked()
                {
                    save = Some(Save::Copy);
                }
                ui.add(
                    egui::Label::new(self.path.file_name().unwrap_or_default().to_string_lossy())
                        .truncate(),
                )
                .on_hover_text(self.path.display().to_string());
            });
        });
        let reserved = if ready || busy {
            172.
        } else if self.notice.is_empty() {
            0.
        } else {
            32.
        };
        let area = vec2(
            ui.available_width(),
            (ui.available_height() - reserved).max(82.),
        );
        let (rect, click) = ui.allocate_exact_size(area, Sense::click());
        ui.painter()
            .rect_filled(rect, 4., ui.visuals().extreme_bg_color);
        if let Some(texture) = &self.texture {
            let size = texture.resolution_vec2();
            let scale = (rect.width() / size.x).min(rect.height() / size.y);
            egui::Image::new(texture).paint_at(
                ui,
                egui::Rect::from_center_size(rect.center(), size * scale),
            );
        }
        if !busy
            && (self.preview.as_ref().is_some_and(|worker| worker.pending) || self.clock.is_some())
        {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
        let (Some(info), Some(mut clip)) = (self.info, self.clip.take()) else {
            if self.notice.is_empty() {
                return output;
            }
            ui.horizontal(|ui| {
                if self.preview.is_some() {
                    ui.spinner();
                }
                ui.add(egui::Label::new(&self.notice).truncate())
                    .on_hover_text(&self.notice);
            });
            return output;
        };
        self.update_clock(&clip);
        ui.add_enabled_ui(!busy, |ui| {
            self.timeline(ui, &mut clip, info.duration_ms);
            self.transport(ui, &mut clip, info, click.clicked() && !busy);
            self.format_row(ui, &mut clip, info);
        });
        if let Some(effects) = &mut self.effects {
            effects.update(&clip);
        }
        if let Some(mode) = save {
            self.start_export(ui, clip.clone(), mode);
        }
        if self.export.is_none() {
            self.request_preview(ui, info);
        }
        if let Some(export) = self.export.as_ref().filter(|_| !self.editable_capture()) {
            ui.horizontal(|ui| {
                if ui.button(tr!(cancel_export)).clicked() {
                    export.cancel.store(true, Ordering::Relaxed);
                }
                ui.add(
                    egui::ProgressBar::new(export.progress.load(Ordering::Relaxed) as f32 / 1000.)
                        .show_percentage(),
                );
            });
        } else if self.notice.is_empty() {
            ui.label(tr!(
                review_recording_details,
                info.width,
                info.height,
                info.fps,
                info.tracks
            ));
        } else {
            ui.add(egui::Label::new(&self.notice).truncate())
                .on_hover_text(&self.notice);
        }
        self.clip = Some(clip);
        output
    }
}
