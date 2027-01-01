mod annotation;
mod audio;
pub use audio::AudioInput;
mod clock;
mod control;
mod feedback;
pub use feedback::{ReviewEffects, ReviewInput};
mod ffmpeg;
#[cfg(any(windows, target_os = "macos"))]
mod hdr;
#[cfg(windows)]
mod hdr_video;
#[cfg(any(windows, target_os = "macos"))]
pub use hdr::{
    save_hdr_masked_png, save_hdr_png, screenshot_hdr, write_exr as write_hdr_exr,
    write_png as write_hdr_png, write_png_rows as write_hdr_png_rows,
};
mod overlays;
mod scale;
pub use scale::preview_size;
mod stream;
#[cfg(not(target_os = "linux"))]
mod webm;

use anyhow::{ensure, Result};
use audio::Audio;
use clock::{Clock, Tick, MS};
pub use control::{Cancelled, Job, StartGroup};
use control::{Control, Shared};
use overlays::Overlays;
use ritsukage_audio_core::AudioSource;
pub use ritsukage_camera as camera;
pub use ritsukage_desktop as desktop;
use ritsukage_frame_core::{FrameGeometry, PixelFormat};
use ritsukage_image_codecs::*;
pub use ritsukage_input_core::InputEffects;
use ritsukage_locale::tr;
use ritsukage_video_core::{AudioCodec, VideoCodec, VideoContainer, VideoProfile};
#[cfg(target_os = "linux")]
pub use ritsukage_video_linux as platform;
#[cfg(target_os = "macos")]
pub use ritsukage_video_macos as platform;
#[cfg(windows)]
pub use ritsukage_video_windows as platform;
use scale::Scale;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tempfile::{TempDir, TempPath};

pub fn save(path: &Path, data: &[u8]) -> Result<()> {
    save_with(path, |out| out.write_all(data).map_err(Into::into))
}

fn save_with(path: &Path, write: impl FnOnce(&mut std::fs::File) -> Result<()>) -> Result<()> {
    let absolute = std::path::absolute(path)?;
    let parent = absolute
        .parent()
        .ok_or_else(|| anyhow::anyhow!(tr!(output_path_missing_parent)))?;
    std::fs::create_dir_all(parent)?;
    let mut out = tempfile::NamedTempFile::new_in(parent)?;
    write(out.as_file_mut())?;
    out.persist_noclobber(path)?;
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn screenshot_hdr(_: desktop::Target, _: &Path) -> Result<()> {
    anyhow::bail!(tr!(linux_hdr_screenshot_unavailable))
}

pub fn screenshot(target: desktop::Target, path: &Path) -> Result<()> {
    let img = target.snapshot()?;
    let geometry = FrameGeometry {
        width: img.width(),
        height: img.height(),
        format: PixelFormat::Rgba8,
    };
    let format = match extension(path).as_str() {
        "jpg" | "jpeg" => StaticFormat::Jpeg,
        "avif" => StaticFormat::Avif,
        "bmp" => StaticFormat::Bmp,
        "png" => StaticFormat::Png,
        _ => anyhow::bail!(tr!(screenshot_supported_formats)),
    };
    save_with(path, |file| {
        let mut out = std::io::BufWriter::with_capacity(64 * 1024, file);
        write_static(&mut out, format, &img, geometry, 92)?;
        out.flush()?;
        Ok(())
    })
}

fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum ColorMode {
    #[default]
    #[serde(alias = "sdr", alias = "SDR")]
    Sdr,
    #[serde(alias = "hdr", alias = "HDR")]
    Hdr,
    #[serde(alias = "both")]
    Both,
}

pub fn hdr_path(path: &Path) -> PathBuf {
    let mut stem = path.file_stem().unwrap_or_default().to_os_string();
    stem.push(".hdr.");
    if matches!(extension(path).as_str(), "gif" | "webp" | "apng") {
        stem.push("png");
    } else {
        stem.push(path.extension().unwrap_or_default());
    }
    path.with_file_name(stem)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub color: ColorMode,
    pub tone_map: u8,
    pub target: desktop::Target,
    pub fps: u32,
    pub divisor: u32,
    /// Logical display pixels per captured pixel. Applied before integer reduction.
    pub output_scale: f64,
    pub cursor: bool,
    pub quality: u8,
    pub camera: camera::CameraOptions,
    pub use_ffmpeg: bool,
    pub duration_ms: Option<u64>,
    pub delay_ms: u64,
    pub system: Option<u8>,
    pub microphone: Option<u8>,
    pub system_device: Option<String>,
    pub microphone_device: Option<String>,
    #[serde(alias = "audioInputs")]
    pub audio_inputs: Vec<AudioInput>,
    #[serde(alias = "separateAudioTracks")]
    pub separate_audio_tracks: bool,
    pub record_input: bool,
    pub show_clicks: bool,
    pub show_keys: bool,
    #[serde(default = "default_click_radius")]
    pub click_radius: u16,
    pub input_effects: InputEffects,
    pub path: PathBuf,
}

fn default_click_radius() -> u16 {
    24
}
impl Default for Options {
    fn default() -> Self {
        Self {
            target: Default::default(),
            color: ColorMode::Sdr,
            tone_map: 0,
            fps: 30,
            divisor: 1,
            output_scale: 1.0,
            cursor: true,
            quality: 85,
            camera: camera::CameraOptions::default(),
            use_ffmpeg: false,
            duration_ms: None,
            delay_ms: 0,
            system: None,
            microphone: None,
            system_device: None,
            microphone_device: None,
            audio_inputs: Vec::new(),
            separate_audio_tracks: false,
            record_input: false,
            show_clicks: true,
            show_keys: false,
            click_radius: default_click_radius(),
            input_effects: InputEffects::default(),
            path: PathBuf::new(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Report {
    pub paired: bool,
    pub source_lost: bool,
    pub captured: u64,
    pub frames: u64,
    pub missed: u64,
    pub repeated: u64,
    pub duration_ms: u64,
    pub disk_bytes: u64,
    pub paused: bool,
    pub finalizing: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Pause,
    Resume,
    Stop,
    Cancel,
}

pub fn audio_devices(source: AudioSource) -> Result<Vec<(String, String)>> {
    Ok(platform::audio_devices(source)?)
}

/// A tightly packed, unscaled RGBA image.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub raw: Vec<u8>,
}

pub trait FrameSource {
    /// File-backed layers follow the recording clock, excluding setup and pauses.
    fn set_elapsed(&self, _elapsed: Duration) {}
    /// None keeps the most recently displayed frame on the playback timeline.
    fn next(&self, timeout: Duration) -> Result<Option<Frame>>;
    fn recycle(&self, _pixels: Vec<u8>) {}
    fn desktop_origin(&self) -> Result<(i32, i32)> {
        Ok((0, 0))
    }
}

/// A scene composed in linear scRGB with premultiplied RGBA half-floats.
/// 1.0 is 80 nits. The previous surface is retained when no frame changes.
#[cfg(windows)]
pub trait HdrFrameSource {
    fn dimensions(&self) -> (u32, u32);
    fn next(&self, elapsed: Duration, timeout: Duration, rgba: &mut Vec<u16>) -> Result<bool>;
}

impl FrameSource for desktop::LiveSource {
    fn next(&self, timeout: Duration) -> Result<Option<Frame>> {
        Ok(self.next(timeout)?.map(|frame| Frame {
            width: frame.width,
            height: frame.height,
            raw: frame.raw,
        }))
    }
    fn recycle(&self, pixels: Vec<u8>) {
        self.recycle(pixels);
    }
    fn desktop_origin(&self) -> Result<(i32, i32)> {
        Ok(self.desktop_origin()?)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Animation(AnimationFormat),
    Mp4,
    WebM,
}

impl Options {
    pub fn companion(&self) -> Option<PathBuf> {
        (self.color == ColorMode::Both).then(|| hdr_path(&self.path))
    }

    fn format(&self) -> Result<Format> {
        ensure!(
            (1..=100).contains(&self.fps),
            tr!(recording_frame_rate_out_of_range)
        );
        ensure!(
            (1..=100).contains(&self.divisor),
            tr!(recording_downscale_out_of_range)
        );
        ensure!(
            (1.0 / 16.0..=1.0).contains(&self.output_scale),
            tr!(recording_invalid_output_scale)
        );
        ensure!(self.quality <= 100, tr!(recording_quality_out_of_range));
        #[cfg(target_os = "linux")]
        ensure!(
            !self.record_input || !desktop::portal_session(),
            tr!(wayland_global_input_recording_unavailable)
        );
        self.camera.validate()?;
        let format = match extension(&self.path).as_str() {
            "gif" => Format::Animation(AnimationFormat::Gif),
            "webp" => Format::Animation(AnimationFormat::WebP),
            "apng" => Format::Animation(AnimationFormat::Apng),
            "png" if self.color == ColorMode::Hdr => Format::Animation(AnimationFormat::Apng),
            "mp4" => Format::Mp4,
            "webm" => Format::WebM,
            _ => anyhow::bail!(tr!(recording_supported_formats)),
        };
        if self.color != ColorMode::Sdr {
            ensure!(
                cfg!(windows) && format != Format::WebM,
                tr!(hdr_recording_requirements)
            );
            ensure!(
                self.color != ColorMode::Hdr
                    || matches!(
                        format,
                        Format::Mp4 | Format::Animation(AnimationFormat::Apng)
                    ),
                tr!(use_apng_for_hdr_animation)
            );
        }
        self.validate_audio()?;
        if self.tracks() != 0 {
            ensure!(
                !matches!(format, Format::Animation(_)),
                tr!(animation_audio_unsupported)
            );
            ensure!(
                format != Format::WebM || !self.use_ffmpeg,
                tr!(webm_audio_disable_external_ffmpeg)
            );
        }
        Ok(format)
    }

    fn inputs(&self) -> usize {
        usize::from(self.system.is_some())
            + usize::from(self.microphone.is_some())
            + self.audio_inputs.len()
    }

    pub fn validate_audio(&self) -> Result<()> {
        ensure!(self.inputs() <= 8, tr!(recording_audio_input_limit));
        if self.tracks() > 2 {
            ensure!(
                !cfg!(target_os = "linux") && extension(&self.path) == "webm" && !self.use_ffmpeg,
                tr!(encoder_track_limit_enable_mixing)
            );
        }
        for input in &self.audio_inputs {
            input.validate()?;
        }
        Ok(())
    }

    fn tracks(&self) -> usize {
        let inputs = self.inputs();
        if self.separate_audio_tracks {
            inputs
        } else {
            inputs.min(1)
        }
    }
}

enum Output {
    Native {
        writer: platform::Mp4Writer,
        staging: TempDir,
    },
    Stream(stream::Queue),
    External(ffmpeg::Writer),
}

impl Output {
    fn open(
        options: &Options,
        format: Format,
        geometry: FrameGeometry,
        directory: &Path,
        shared: Arc<Shared>,
    ) -> Result<Self> {
        match format {
            Format::Animation(format) => {
                return Ok(Self::Stream(stream::Queue::new(
                    directory,
                    Some(format),
                    geometry,
                    options,
                    shared,
                )?))
            }
            Format::WebM if options.use_ffmpeg => {
                return Ok(Self::External(ffmpeg::Writer::create(
                    directory, geometry, options,
                )?))
            }
            #[cfg(not(target_os = "linux"))]
            Format::WebM => {
                return Ok(Self::Stream(stream::Queue::new(
                    directory, None, geometry, options, shared,
                )?))
            }
            _ => {}
        }
        let webm = format == Format::WebM;
        let tracks = options.tracks();
        let profile = VideoProfile {
            width: geometry.width,
            height: geometry.height,
            fps: options.fps,
            container: if webm {
                VideoContainer::WebM
            } else {
                VideoContainer::Mp4
            },
            codec: if webm {
                VideoCodec::Vp9
            } else {
                VideoCodec::H264
            },
            audio: (tracks != 0).then_some(if webm {
                AudioCodec::Opus
            } else {
                AudioCodec::Aac
            }),
        };
        // A native finalizer can run for a while. Keep its result private until
        // cancellation has been checked again and publication can be atomic.
        let staging = tempfile::Builder::new()
            .prefix(".record-")
            .tempdir_in(directory)?;
        let path = staging
            .path()
            .join(if webm { "video.webm" } else { "video.mp4" });
        let writer = platform::Mp4Writer::create_tracks_with_quality(
            &path,
            profile,
            tracks,
            options.quality,
        )?;
        Ok(Self::Native { writer, staging })
    }

    fn reserve(&mut self) -> Result<bool> {
        match self {
            Self::Stream(queue) => queue.reserve(),
            _ => Ok(true),
        }
    }

    fn write(
        &mut self,
        pixels: &mut Vec<u8>,
        direct: bool,
        geometry: FrameGeometry,
        tick: &Tick,
        audio: &mut Audio,
        shared: &Shared,
    ) -> Result<()> {
        match self {
            Self::Native { writer, .. } => {
                writer.write_frame(tick.start, tick.end, geometry, pixels)?;
                audio.write_to(writer, tick.end, tick.boundary)?;
            }
            Self::External(writer) => writer.write(pixels, tick.end, shared)?,
            Self::Stream(queue) => return queue.submit(pixels, tick, direct),
        }
        Ok(())
    }

    fn finish(self, destination: &Path, end_ms: u64, shared: &Shared) -> Result<u64> {
        shared.check_cancel()?;
        let publish = |file: TempPath| -> Result<u64> {
            let size = std::fs::metadata(&file)?.len();
            shared.check_cancel()?;
            file.persist_noclobber(destination)
                .map_err(|error| error.error)?;
            Ok(size)
        };
        match self {
            Self::Native { writer, staging } => {
                writer.finish()?;
                let path = staging.path().join(if extension(destination) == "webm" {
                    "video.webm"
                } else {
                    "video.mp4"
                });
                publish(TempPath::try_from_path(path)?)
            }
            Self::Stream(queue) => publish(queue.finish(end_ms)?.into_temp_path()),
            Self::External(writer) => publish(writer.finish()?.into_temp_path()),
        }
    }
}

fn record(
    options: Options,
    mut control: Control,
    open: impl FnOnce() -> Result<control::Source>,
) -> Result<Report> {
    let format = options.format()?;
    let destination = std::path::absolute(&options.path)?;
    ensure!(!destination.try_exists()?, tr!(destination_file_exists));
    let directory = destination
        .parent()
        .ok_or_else(|| anyhow::anyhow!(tr!(output_path_missing_parent)))?;
    control.countdown(Duration::from_millis(options.delay_ms))?;
    std::fs::create_dir_all(directory)?;
    let (source, input) = match open()? {
        control::Source::Rgba(source, input) => {
            ensure!(
                options.color == ColorMode::Sdr,
                tr!(capture_source_sdr_only)
            );
            (source, input)
        }
        #[cfg(windows)]
        control::Source::Hdr(target, input) => {
            return hdr_video::record(
                &options,
                format,
                control,
                &destination,
                directory,
                target,
                input,
            )
        }
    };
    let opening = Instant::now();
    let mut current = loop {
        control.shared.check_cancel()?;
        if let Some(frame) = source.next(Duration::from_millis(80))? {
            break frame;
        }
        ensure!(
            opening.elapsed() < Duration::from_secs(3),
            tr!(capture_no_first_frame_check_permissions)
        );
    };
    let from = FrameGeometry {
        width: current.width,
        height: current.height,
        format: PixelFormat::Rgba8,
    };
    let scale = Scale::with_density(
        from,
        options.output_scale,
        options.divisor,
        !matches!(format, Format::Animation(_)),
    )?;
    let geometry = scale.output;
    let mut overlays = Overlays::new(&options, input, (from.width, from.height), &scale);
    let mut output = Output::open(
        &options,
        format,
        geometry,
        directory,
        control.shared.clone(),
    )?;
    let streaming = matches!(output, Output::Stream(_));
    let mut scratch = Vec::new();
    let mut stats = Report {
        captured: 1,
        ..Report::default()
    };
    let mut dirty = true;
    let mut clock = Clock::new(&options);
    let mut end = 0;

    control.record_segments(&mut stats, |control, stats| {
        overlays.prepare(&control.shared, end)?;
        // A direct submission gives the source to the encoder queue. Retain
        // a clean background while click effects can change on a still screen.
        let can_borrow = scale.direct() && !(streaming && overlays.paints_input());
        let mut audio = Audio::open(&options, end, &control.shared)?;
        // Retrieve the latest screen image after resuming. The first frame
        // of a file-backed source must never be skipped on startup.
        if end > 0 {
            source.set_elapsed(Duration::from_nanos(end));
            if let Some(frame) = source.next(Duration::ZERO)? {
                stats.captured += 1;
                check_geometry(from, frame.width, frame.height)?;
                source.recycle(std::mem::replace(&mut current, frame).raw);
                dirty = true;
            } else if overlays.redraw_on_resume() && !dirty {
                if let Output::Stream(queue) = &mut output {
                    queue.restore_source(&mut current.raw);
                }
                dirty = true;
            }
        }
        let origin = control.start_time()?;
        audio.reset()?;
        clock.resume(origin);
        overlays.set_tracks(control.shared.input_tracks());
        let stop = loop {
            let tick = control.tick(&mut clock)?;
            let changed = overlays.advance(&control.shared, &scale, tick.start, || {
                source.desktop_origin()
            })?;
            if changed && !dirty {
                if let Output::Stream(queue) = &mut output {
                    queue.restore_source(&mut current.raw);
                }
                dirty = true;
            }
            if streaming && !dirty {
                // The animation worker extends the last committed frame to the
                // next timestamp. Do not scale or submit the same pixels twice.
                stats.repeated += 1;
            } else if !output.reserve()? {
                stats.missed += 1;
            } else {
                let direct = can_borrow && overlays.is_empty();
                let pixels = if direct {
                    &mut current.raw
                } else {
                    if dirty {
                        scale.render(&current.raw, &mut scratch)?;
                        overlays.composite(
                            &mut scratch,
                            &scale,
                            &control.shared,
                            || source.desktop_origin(),
                            |pixels| scale.render(&current.raw, pixels),
                        )?;
                    }
                    &mut scratch
                };
                let write = |pixels: &mut Vec<u8>| {
                    output.write(pixels, direct, geometry, &tick, &mut audio, &control.shared)
                };
                overlays.with_cursor(
                    pixels,
                    (geometry.width, geometry.height),
                    !streaming,
                    write,
                )?;
                stats.frames += 1;
                if !dirty {
                    stats.repeated += 1;
                }
                dirty = false;
            }
            // The software WebM encoder skips duplicate or late video frames.
            // Audio must keep advancing through those ticks and every pause.
            #[cfg(not(target_os = "linux"))]
            if format == Format::WebM {
                if let Output::Stream(queue) = &mut output {
                    audio.write_with(tick.end, tick.boundary, |index, pcm| {
                        queue.submit_audio(index, pcm)
                    })?;
                }
            }
            stats.missed += tick.missed;
            end = tick.end;
            stats.duration_ms = end / MS;
            control.shared.update(*stats);
            if tick.stop || tick.pause {
                break tick.stop;
            }
            control.shared.check_cancel()?;
            source.set_elapsed(Duration::from_nanos(end));
            if let Some(frame) = source.next(Duration::from_millis(1))? {
                stats.captured += 1;
                check_geometry(from, frame.width, frame.height)?;
                source.recycle(std::mem::replace(&mut current, frame).raw);
                dirty = true;
            }
        };
        // Do not keep live microphones, cameras or input hooks collecting
        // data during a pause. Retain the screen session for portal access.
        if !stop {
            overlays.pause();
        }
        Ok(stop)
    })?;
    drop(current);
    drop(scratch);
    drop(source);
    overlays.finish(&control.shared);
    stats.finalizing = true;
    control.shared.update(stats);
    stats.disk_bytes = output.finish(&destination, stats.duration_ms, &control.shared)?;
    stats.finalizing = false;
    control.shared.update(stats);
    Ok(stats)
}

fn check_geometry(from: FrameGeometry, width: u32, height: u32) -> Result<()> {
    ensure!(
        width == from.width && height == from.height,
        tr!(
            capture_source_dimensions_changed,
            width,
            height,
            from.width,
            from.height
        )
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_save_rejects_existing_target() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("output.bin");
        save(&path, b"first").unwrap();
        let error = save(&path, b"second").unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<tempfile::PersistError>()
                .unwrap()
                .error
                .kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(path).unwrap(), b"first");
    }

    #[test]
    fn default_options_use_bounded_fps_and_no_audio() {
        let options = Options::default();
        assert!((1..=100).contains(&options.fps));
        assert!(options.system.is_none());
        assert!(options.microphone.is_none());
    }
}
