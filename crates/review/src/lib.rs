//! Platform decoders stay on a worker thread. Playback retains one frame,
//! export streams to the same encoders used by live recording.
mod apng;
mod hdr;
#[cfg(windows)]
#[path = "windows.rs"]
mod native;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod native;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod native;
mod playback;
use anyhow::{ensure, Context, Result};
pub use playback::AudioPreview;
use ritsukage_frame_core::{FrameGeometry, PixelFormat};
use ritsukage_image_codecs::{AnimationFormat, AnimationWriter};
use ritsukage_locale::tr;
use ritsukage_video_core::{AudioCodec, VideoCodec, VideoContainer, VideoProfile};
#[cfg(target_os = "linux")]
use ritsukage_video_linux::Mp4Writer;
#[cfg(target_os = "macos")]
use ritsukage_video_macos::Mp4Writer;
#[cfg(windows)]
use ritsukage_video_windows::Mp4Writer;
use std::{path::Path, sync::Arc};

#[derive(Clone, Copy, Debug)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub duration_ms: u64,
    pub tracks: usize,
}
const MS: u64 = 1_000_000;
const SECOND: u64 = 1_000_000_000;

/// Query a local video track without creating a decoder or reading a frame.
pub fn video_dimensions(path: &Path) -> Option<(u32, u32)> {
    native::video_dimensions(path).filter(|&(w, h)| w > 0 && h > 0)
}

/// Plays a short interleaved 48 kHz stereo effect on the caller's audio worker.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn play_effect(samples: &[f32]) -> Result<()> {
    let mut speaker = native::Speaker::open()?;
    speaker.submit(samples)?;
    std::thread::sleep(std::time::Duration::from_millis(
        samples.len() as u64 / 96 + 80,
    ));
    Ok(())
}

enum Decoder {
    Video(native::Video),
    Apng(apng::Animation),
}

impl Decoder {
    fn hdr_frame(&self) -> Option<hdr::Frame<'_>> {
        match self {
            #[cfg(windows)]
            Self::Video(video) => video.p010.as_deref().map(hdr::Frame::P010),
            #[cfg(not(windows))]
            Self::Video(_) => None,
            Self::Apng(animation) => animation.rgb16.as_deref().map(hdr::Frame::Rgb16),
        }
    }
}
pub struct Reader {
    decoder: Decoder,
    frame: Vec<u8>,
    hdr_filled: bool,
    at: u64,
    until: u64,
    pub info: Info,
}
impl Reader {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_color(path, false)
    }

    pub fn open_color(path: &Path, require_hdr: bool) -> Result<Self> {
        let (decoder, info) = if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("apng") || ext.eq_ignore_ascii_case("png"))
        {
            let (animation, info) = apng::Animation::open(path)?;
            (Decoder::Apng(animation), info)
        } else {
            #[cfg(windows)]
            let (video, info) = native::Video::open(path, require_hdr)?;
            #[cfg(not(windows))]
            let (video, info) = native::Video::open(path)?;
            (Decoder::Video(video), info)
        };
        ensure!(
            !require_hdr || decoder.hdr_frame().is_some(),
            tr!(media_source_hdr_decode_failed)
        );
        ensure!(
            info.width > 0 && info.height > 0 && info.duration_ms > 0,
            tr!(media_source_properties_unavailable)
        );
        Ok(Self {
            decoder,
            info,
            frame: vec![],
            hdr_filled: false,
            at: 0,
            until: 0,
        })
    }
    pub fn is_hdr(&self) -> bool {
        self.decoder.hdr_frame().is_some()
    }
    pub fn frame_at(&mut self, ms: u64) -> Result<&[u8]> {
        self.frame_at_ns(ms.min(self.info.duration_ms - 1) * MS)
    }

    /// Decode straight RGBA as FP16 bits in linear scRGB (1.0 = 80 cd/m²).
    /// Reuse the same buffer, or clear it to request a fresh copy.
    /// A held frame returns false and leaves the previous pixels in place.
    pub fn read_hdr_at(&mut self, ms: u64, rgba: &mut Vec<u16>) -> Result<bool> {
        ensure!(self.is_hdr(), tr!(media_source_hdr_decode_failed));
        self.advance(ms.min(self.info.duration_ms - 1) * MS)?;
        let samples = self.info.width as usize * self.info.height as usize * 4;
        if self.hdr_filled && rgba.len() == samples {
            return Ok(false);
        }
        rgba.resize(samples, 0);
        self.decoder
            .hdr_frame()
            .unwrap()
            .write_scrgb(self.info, rgba);
        self.hdr_filled = true;
        Ok(true)
    }

    /// APNG holds vary in length. Step and trim on their actual boundaries.
    pub fn animation_frame_ends(&self) -> Option<Arc<[u64]>> {
        match &self.decoder {
            Decoder::Video(_) => None,
            Decoder::Apng(animation) => Some(animation.ends.clone()),
        }
    }

    // Preserve the original APNG holds unless playback speed, frame rate
    // or a moving overlay requires resampling. Both colour paths use these
    // same boundaries and the APNG header needs the exact frame count.
    fn export_timing(
        &self,
        clip: &Clip,
        overlay: bool,
    ) -> (u64, impl ExactSizeIterator<Item = u64>) {
        let fps = u64::from(clip.fps);
        let start = clip.start_ms;
        let length = (clip.end_ms - start) * MS * 10 / u64::from(clip.speed);
        let held = self.animation_frame_ends().filter(|_| {
            !overlay && clip.format != Format::Mp4 && clip.fps == self.info.fps && clip.speed == 10
        });
        let (first, count) = if let Some(ends) = &held {
            let first = ends.partition_point(|&t| t <= start);
            let last = ends.partition_point(|&t| t < clip.end_ms);
            (first, last + 1 - first)
        } else {
            (0, (length * fps).div_ceil(SECOND) as usize)
        };
        let boundaries = (0..count).map(move |i| {
            let end = if let Some(ends) = &held {
                (ends[first + i] - start) * MS
            } else {
                (i as u64 + 1) * SECOND / fps
            };
            end.min(length)
        });
        (length, boundaries)
    }

    fn frame_at_ns(&mut self, pos: u64) -> Result<&[u8]> {
        self.advance(pos)?;
        if self.frame.is_empty() {
            if let Some(raw) = self.decoder.hdr_frame() {
                hdr::preview(raw, self.info, &mut self.frame);
            }
        }
        Ok(&self.frame)
    }

    fn advance(&mut self, pos: u64) -> Result<()> {
        let decoder = match &mut self.decoder {
            Decoder::Apng(animation) => {
                if animation.frame_at(pos / MS, &mut self.frame)? {
                    self.hdr_filled = false;
                }
                return Ok(());
            }
            Decoder::Video(video) => video,
        };
        if pos < self.at || pos > self.until + SECOND {
            decoder.seek(pos)?;
            self.until = 0;
        }
        while pos >= self.until {
            let Some((start, duration)) = decoder.next(&mut self.frame)? else {
                ensure!(
                    self.until > 0 || !self.frame.is_empty(),
                    tr!(media_no_frame_at_position)
                );
                self.until = self.info.duration_ms * MS;
                break;
            };
            self.hdr_filled = false;
            self.at = start;
            self.until = start
                + if duration == 0 {
                    SECOND / u64::from(self.info.fps)
                } else {
                    duration
                };
            if start > pos {
                break;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Mp4,
    Gif,
    WebP,
    Apng,
}
impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Gif => "gif",
            Self::WebP => "webp",
            Self::Apng => "apng",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Clip {
    pub start_ms: u64,
    pub end_ms: u64,
    pub format: Format,
    pub fps: u32,
    pub divisor: u32,
    pub quality: u8,
    pub audio: bool,
    pub volumes: Vec<u8>,
    /// 10 = native speed. Integer tenths keep sample and frame offsets aligned.
    pub speed: u8,
}

impl Clip {
    pub fn dimensions(&self, info: Info) -> (u32, u32) {
        let dim = |n: u32| {
            if self.format == Format::Mp4 {
                (n / self.divisor).max(2) & !1
            } else {
                (n / self.divisor).max(1)
            }
        };
        (dim(info.width), dim(info.height))
    }
}

/// Native decoder for a file's audio track, on the caller's worker thread.
pub struct Pcm {
    decoder: native::Audio,
    samples: Vec<f32>,
    first: i64,
    ended: bool,
    heard: bool,
}
impl Pcm {
    pub fn open(path: &Path, index: usize, start_ms: u64) -> Result<Self> {
        Ok(Self {
            decoder: native::Audio::open(path, index, start_ms * MS)?,
            samples: vec![],
            first: 0,
            ended: false,
            heard: false,
        })
    }
    /// Read interleaved 48 kHz stereo in ascending sample order. Gaps are
    /// silent and a short read indicates the end of the selected track.
    pub fn read_stereo(&mut self, first_frame: u64, dest: &mut [f32]) -> Result<usize> {
        self.fill(first_frame as i64 * 10, dest, 1., 10)?;
        if !self.ended {
            return Ok(dest.len());
        }
        let end = self.first + (self.samples.len() / 2) as i64;
        Ok(((end - first_frame as i64).max(0) as usize * 2).min(dest.len()))
    }

    fn fill(&mut self, mut offset: i64, dest: &mut [f32], gain: f32, speed: u8) -> Result<()> {
        dest.fill(0.);
        for frame in dest.chunks_exact_mut(2) {
            let index = offset / 10;
            while index >= self.first + (self.samples.len() / 2) as i64 {
                if self.ended {
                    return Ok(());
                }
                let Some(timestamp) = self.decoder.next(&mut self.samples)? else {
                    self.ended = true;
                    return Ok(());
                };
                self.first = (timestamp as f64 * 48_000. / SECOND as f64).round() as i64;
            }
            if index >= self.first {
                let from = (index - self.first) as usize * 2;
                let frac = (offset % 10) as f32 * 0.1;
                let next = (from + 2).min(self.samples.len() - 2);
                for channel in 0..2 {
                    let v = self.samples[from + channel];
                    frame[channel] =
                        ((v + frac * (self.samples[next + channel] - v)) * gain).clamp(-1., 1.);
                }
                self.heard = true;
            }
            offset += i64::from(speed);
        }
        Ok(())
    }
}

pub fn export(
    path: &Path,
    output: &Path,
    clip: &Clip,
    progress: impl FnMut(f32) -> bool,
) -> Result<()> {
    export_with_overlay(path, output, clip, None, progress)
}

/// Paint on a reusable copy before resizing, with the time on the original
/// recording's clock. APNG may hold one source image across many cursor moves.
pub type Overlay<'a> = dyn FnMut(&mut [u8], (u32, u32), u64) + 'a;

pub fn export_with_overlay(
    path: &Path,
    output: &Path,
    clip: &Clip,
    overlay: Option<&mut Overlay<'_>>,
    progress: impl FnMut(f32) -> bool,
) -> Result<()> {
    export_color(path, output, clip, false, overlay, progress)
}

pub fn export_color(
    path: &Path,
    output: &Path,
    clip: &Clip,
    require_hdr: bool,
    mut overlay: Option<&mut Overlay<'_>>,
    mut progress: impl FnMut(f32) -> bool,
) -> Result<()> {
    ensure!(!output.try_exists()?, tr!(file_exists_choose_another_name));
    let mut input = Reader::open_color(path, require_hdr)?;
    let info = input.info;
    ensure!(
        clip.start_ms < clip.end_ms
            && clip.end_ms <= info.duration_ms
            && (1..=100).contains(&clip.fps)
            && (2..=20).contains(&clip.speed)
            && clip.divisor > 0,
        tr!(trim_invalid_range_or_frame_rate)
    );
    let video = clip.format == Format::Mp4;
    ensure!(
        video || !clip.audio || info.tracks == 0,
        tr!(animation_export_mute_or_choose_mp4)
    );
    ensure!(
        !clip.audio || clip.volumes.len() == info.tracks,
        tr!(audio_track_count_changed_reopen_video)
    );
    let same_container = (video
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
        && clip.quality == 100)
        || (clip.format == Format::Apng && matches!(input.decoder, Decoder::Apng(_)));
    if same_container
        && overlay.is_none()
        && clip.divisor == 1
        && clip.speed == 10
        && clip.start_ms == 0
        && clip.end_ms == info.duration_ms
        && clip.fps == info.fps
        && (info.tracks == 0 || (clip.audio && clip.volumes.iter().all(|&v| v == 100)))
    {
        let mut source = std::fs::File::open(path)?;
        let total = source.metadata()?.len();
        let mut staged = tempfile::NamedTempFile::new_in(output.parent().unwrap())?;
        let mut written = 0;
        use std::io::{Read, Write};
        let mut block = vec![0; 256 * 1024];
        loop {
            ensure!(
                progress(written as f32 / total as f32),
                tr!(export_canceled)
            );
            let n = source.read(&mut block)?;
            if n == 0 {
                break;
            }
            staged.write_all(&block[..n])?;
            written += n;
        }
        staged.persist_noclobber(output)?;
        return Ok(());
    }
    if input.is_hdr() {
        return hdr::export(input, path, output, clip, overlay, progress);
    }
    let (width, height) = clip.dimensions(info);
    let geometry = FrameGeometry {
        width,
        height,
        format: PixelFormat::Rgba8,
    };
    let tracks = if video && clip.audio { info.tracks } else { 0 };
    let mut pcm = (0..tracks)
        .map(|t| Pcm::open(path, t, clip.start_ms))
        .collect::<Result<Vec<_>>>()?;
    let mut movie = None;
    let mut animation = None;
    if video {
        let profile = VideoProfile {
            container: VideoContainer::Mp4,
            codec: VideoCodec::H264,
            audio: (tracks > 0).then_some(AudioCodec::Aac),
            width: geometry.width,
            height: geometry.height,
            fps: clip.fps,
        };
        movie = Some(Mp4Writer::create_tracks_with_quality(
            output,
            profile,
            tracks,
            clip.quality,
        )?);
    } else {
        let format = match clip.format {
            Format::Gif => AnimationFormat::Gif,
            Format::WebP => AnimationFormat::WebP,
            Format::Apng => AnimationFormat::Apng,
            _ => unreachable!(),
        };
        let temp = tempfile::NamedTempFile::new_in(
            output.parent().context(tr!(invalid_output_location))?,
        )?;
        animation = Some(AnimationWriter::new(
            temp,
            format,
            geometry,
            0,
            clip.quality,
        )?);
    }
    let rate = u64::from(clip.speed);
    let (length, boundaries) = input.export_timing(clip, overlay.is_some());
    let mut buf = Vec::new();
    let mut composite = Vec::new();
    let mut start = 0;
    for end in boundaries {
        ensure!(progress(start as f32 / length as f32), tr!(export_canceled));
        let at = clip.start_ms * MS + start * rate / 10;
        let mut pixels = input.frame_at_ns(at)?;
        if let Some(paint) = &mut overlay {
            composite.clear();
            composite.extend_from_slice(pixels);
            paint(&mut composite, (info.width, info.height), at / MS);
            pixels = &composite;
        }
        let resized;
        if (info.width, info.height) != (geometry.width, geometry.height) {
            let view =
                image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(info.width, info.height, pixels)
                    .context(tr!(decoder_invalid_frame_dimensions))?;
            resized = image::imageops::resize(
                &view,
                geometry.width,
                geometry.height,
                image::imageops::FilterType::Triangle,
            );
            pixels = &resized;
        }
        if let Some(writer) = movie.as_mut() {
            writer.write_frame(start, end, geometry, pixels)?;
            let frame = |ns: u64| ns as u128 * 48_000 / SECOND as u128;
            let n = frame(start);
            buf.resize((frame(end) - n) as usize * 2, 0.);
            for (i, p) in pcm.iter_mut().enumerate() {
                p.fill(
                    (clip.start_ms * 480 + n as u64 * rate) as i64,
                    &mut buf,
                    f32::from(clip.volumes[i]) / 100.,
                    clip.speed,
                )?;
                if !buf.is_empty() {
                    writer.write_audio_track(i, &buf)?;
                }
            }
        }
        if let Some(writer) = animation.as_mut() {
            writer.write(pixels, end / MS - start / MS)?;
        }
        start = end;
    }
    ensure!(progress(1.), tr!(export_canceled));
    if let Some(writer) = movie {
        ensure!(pcm.iter().all(|p| p.heard), tr!(trim_audio_retry_or_mute));
        writer.finish()?;
    }
    if let Some(writer) = animation {
        writer.finish()?.persist_noclobber(output)?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn editable_overlay_updates_inside_an_apng_hold_without_staining_later_frames() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("screen.apng");
    let dest = dir.path().join("export.apng");
    let size = FrameGeometry {
        width: 4,
        height: 2,
        format: PixelFormat::Rgba8,
    };
    let mut frames = AnimationWriter::new(
        std::fs::File::create(&source)?,
        AnimationFormat::Apng,
        size,
        0,
        100,
    )?;
    let original = [0, 0, 0, 255].repeat(8);
    frames.write(&original, 200)?;
    frames.finish()?;
    let clip = Clip {
        start_ms: 30,
        end_ms: 180,
        format: Format::Apng,
        fps: 20,
        divisor: 1,
        quality: 100,
        audio: false,
        volumes: vec![],
        speed: 10,
    };
    export_with_overlay(
        &source,
        &dest,
        &clip,
        Some(&mut |pixels, _, ms| {
            if ms == 80 {
                pixels[0] = 255;
            }
        }),
        |_| true,
    )?;
    let mut output = Reader::open(&dest)?;
    assert_eq!(output.frame_at(0)?, original);
    assert_eq!(output.frame_at(50)?[0], 255);
    assert_eq!(output.frame_at(100)?, original);
    Ok(())
}
