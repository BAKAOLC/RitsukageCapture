use super::{validate_format, PlatformVideoError as Error};
use gst::prelude::*;
use gst_app::AppSrc;
use ritsukage_frame_core::{FrameGeometry, PixelFormat};
use ritsukage_locale::tr;
use ritsukage_video_core::{VideoCapabilities, VideoContainer, VideoProfile};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const HARDWARE: &[&str] = &["vah264enc", "nvh264enc", "vaapih264enc"];
const SOFTWARE: &[&str] = &["x264enc", "openh264enc"];
const AAC: &[&str] = &["avenc_aac", "voaacenc", "faac"];

fn choose(names: &[&'static str]) -> Option<&'static str> {
    names
        .iter()
        .copied()
        .find(|name| gst::ElementFactory::find(name).is_some())
}

fn pipeline_error(error: impl ToString) -> Error {
    Error::Pipeline(error.to_string())
}

// Registry entries can outlive a GPU or a driver's access to its render node.
// READY opens the device and lets us fall back before any output is written.
fn hardware_encoder() -> Option<&'static str> {
    HARDWARE.iter().copied().find(|name| {
        let Ok(element) = gst::ElementFactory::make(name).build() else {
            return false;
        };
        let ready = element.set_state(gst::State::Ready).is_ok();
        let _ = element.set_state(gst::State::Null);
        ready
    })
}

pub fn video_capabilities() -> VideoCapabilities {
    let available = gst::init().is_ok();
    let hardware_encoder = available && hardware_encoder().is_some();
    VideoCapabilities {
        h264: available
            && (hardware_encoder || choose(SOFTWARE).is_some())
            && choose(&["h264parse"]).is_some()
            && choose(&["mp4mux"]).is_some(),
        aac: available && choose(AAC).is_some() && choose(&["aacparse"]).is_some(),
        hardware_encoder,
        hdr: false,
    }
}

pub fn validate_system_profile(profile: &VideoProfile) -> Result<(), Error> {
    validate_format(profile, usize::from(profile.audio.is_some()))?;
    gst::init().map_err(pipeline_error)?;
    if profile.container == VideoContainer::WebM {
        if choose(&["vp9enc"]).is_none()
            || choose(&["webmmux"]).is_none()
            || (profile.audio.is_some() && choose(&["opusenc"]).is_none())
        {
            return Err(Error::Unavailable(
                tr!(gstreamer_webm_plugins_missing).into(),
            ));
        }
    } else {
        let caps = video_capabilities();
        if !caps.h264 || (profile.audio.is_some() && !caps.aac) {
            return Err(Error::Unavailable(
                tr!(gstreamer_mp4_plugins_missing).into(),
            ));
        }
    }
    Ok(())
}

fn video_chain(profile: VideoProfile, quality: u8) -> Result<String, Error> {
    let bits = profile.h264_bitrate(quality);
    let kbps = bits / 1000;
    if profile.container == VideoContainer::WebM {
        return Ok(format!("video/x-raw,format=I420 ! vp9enc deadline=1 cpu-used=6 lag-in-frames=0 threads=4 target-bitrate={bits}"));
    }
    let encoder = hardware_encoder()
        .or_else(|| choose(SOFTWARE))
        .ok_or_else(|| Error::Unavailable(tr!(h264_encoder_missing).into()))?;
    let options = match encoder {
        "x264enc" => format!("video/x-raw,format=I420 ! x264enc tune=zerolatency speed-preset=veryfast bitrate={kbps}"),
        "openh264enc" => format!("video/x-raw,format=I420 ! openh264enc rate-control=bitrate bitrate={bits}"),
        _ => format!("video/x-raw,format=NV12 ! {encoder} bitrate={kbps}"),
    };
    Ok(format!("{options} ! h264parse"))
}

fn launch_description(
    profile: VideoProfile,
    track_count: usize,
    quality: u8,
) -> Result<String, Error> {
    let webm = profile.container == VideoContainer::WebM;
    let mux = if webm { "webmmux" } else { "mp4mux" };
    let video = video_chain(profile, quality)?;
    let mut launch = format!(
        "appsrc name=video_src is-live=true format=time max-bytes=0 max-buffers=2 \
         caps=\"video/x-raw,format=RGBA,width={},height={},framerate={}/1\" ! videoconvert ! {video} ! \
         queue ! mux. {mux} name=mux ! filesink name=sink sync=false async=false",
        profile.width, profile.height, profile.fps);
    if track_count > 0 {
        let chain = if webm {
            "opusenc bitrate=160000".to_owned()
        } else {
            let enc = choose(AAC)
                .ok_or_else(|| Error::Unavailable(tr!(the_aac_encoder_is_missing).into()))?;
            format!("{enc} ! aacparse")
        };
        for index in 0..track_count {
            launch.push_str(&format!(
                " appsrc name=audio_src{index} is-live=true format=time max-bytes=0 max-buffers=128 \
                 caps=\"audio/x-raw,format=F32LE,layout=interleaved,rate=48000,channels=2\" ! \
                 audioconvert ! {chain} ! queue ! mux."));
        }
    }
    Ok(launch)
}

fn appsrc(pipeline: &gst::Pipeline, name: &str) -> Result<AppSrc, Error> {
    pipeline
        .by_name(name)
        .and_then(|element| element.downcast::<AppSrc>().ok())
        .ok_or_else(|| Error::Pipeline(tr!(gstreamer_appsrc_missing, name)))
}

struct Track {
    source: AppSrc,
    frames: u64,
}

pub struct Mp4Writer {
    pipeline: gst::Pipeline,
    bus: gst::Bus,
    video_src: AppSrc,
    pool: gst::BufferPool,
    audio: Vec<Track>,
    path: PathBuf,
    temporary: Option<tempfile::TempPath>,
    video_end_ns: u64,
    profile: VideoProfile,
}

fn bus_error(message: &gst::MessageRef) -> Error {
    match message.view() {
        gst::MessageView::Error(e) => pipeline_error(e.error()),
        _ => Error::Pipeline(tr!(gstreamer_pipeline_ended_unexpectedly).into()),
    }
}

// Do not block inside GstAppSrc when an encoder has stopped consuming data.
fn wait_for_capacity(bus: &gst::Bus, src: &AppSrc) -> Result<(), Error> {
    let start = Instant::now();
    loop {
        if let Some(message) = bus.pop_filtered(&[gst::MessageType::Error, gst::MessageType::Eos]) {
            return Err(bus_error(&message));
        }
        if src.current_level_buffers() < src.max_buffers() {
            return Ok(());
        }
        if start.elapsed() >= Duration::from_secs(5) {
            return Err(Error::Pipeline(tr!(gstreamer_encoder_timeout).into()));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn set_times(data: &mut gst::BufferRef, start: u64, end: u64) {
    data.set_pts(gst::ClockTime::from_nseconds(start));
    data.set_duration(gst::ClockTime::from_nseconds(end - start));
}

impl Mp4Writer {
    pub fn create(path: &Path, profile: VideoProfile) -> Result<Self, Error> {
        Self::create_tracks(path, profile, usize::from(profile.audio.is_some()))
    }
    pub fn create_tracks(
        path: &Path,
        profile: VideoProfile,
        track_count: usize,
    ) -> Result<Self, Error> {
        Self::create_tracks_with_quality(path, profile, track_count, 75)
    }
    pub fn create_tracks_with_quality(
        path: &Path,
        profile: VideoProfile,
        track_count: usize,
        quality: u8,
    ) -> Result<Self, Error> {
        validate_format(&profile, track_count)?;
        gst::init().map_err(pipeline_error)?;
        let destination = std::path::absolute(path)?;
        if destination.try_exists()? {
            return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists).into());
        }
        let temporary = tempfile::Builder::new()
            .prefix(".record-")
            .tempfile_in(destination.parent().ok_or(Error::InvalidSample)?)?
            .into_temp_path();
        let launch = launch_description(profile, track_count, quality)?;
        let pipeline = gst::parse::launch(&launch)
            .map_err(pipeline_error)?
            .downcast::<gst::Pipeline>()
            .map_err(|_| Error::Pipeline(tr!(gstreamer_pipeline_creation_failed).into()))?;
        let sink = pipeline
            .by_name("sink")
            .ok_or_else(|| Error::Pipeline(tr!(gstreamer_filesink_missing).into()))?;
        sink.set_property(
            "location",
            temporary
                .to_str()
                .ok_or_else(|| Error::Unavailable(tr!(output_path_requires_utf8).into()))?,
        );
        let bus = pipeline
            .bus()
            .ok_or_else(|| Error::Pipeline(tr!(gstreamer_message_bus_missing).into()))?;
        let video_src = appsrc(&pipeline, "video_src")?;
        let pool = gst::BufferPool::new();
        let mut config = pool.config();
        config.set_params(
            video_src.caps().as_ref(),
            profile.width * profile.height * 4,
            0,
            0,
        );
        pool.set_config(config).map_err(pipeline_error)?;
        pool.set_active(true).map_err(pipeline_error)?;
        let mut audio = Vec::with_capacity(track_count);
        for i in 0..track_count {
            audio.push(Track {
                source: appsrc(&pipeline, &format!("audio_src{i}"))?,
                frames: 0,
            });
        }
        let writer = Self {
            pipeline,
            bus,
            video_src,
            pool,
            audio,
            path: destination,
            temporary: Some(temporary),
            video_end_ns: 0,
            profile,
        };
        writer
            .pipeline
            .set_state(gst::State::Playing)
            .map_err(pipeline_error)?;
        Ok(writer)
    }
    pub fn write_frame(
        &mut self,
        start_ns: u64,
        end_ns: u64,
        geometry: FrameGeometry,
        pixels: &[u8],
    ) -> Result<(), Error> {
        if geometry.width != self.profile.width
            || geometry.height != self.profile.height
            || geometry.byte_len().ok() != Some(pixels.len())
            || end_ns <= start_ns
            || start_ns < self.video_end_ns
        {
            return Err(Error::InvalidSample);
        }
        wait_for_capacity(&self.bus, &self.video_src)?;
        let mut buffer = self.pool.acquire_buffer(None).map_err(pipeline_error)?;
        {
            let data = buffer.get_mut().ok_or(Error::InvalidSample)?;
            set_times(data, start_ns, end_ns);
            let mut map = data.map_writable().map_err(pipeline_error)?;
            if geometry.format == PixelFormat::Rgba8 {
                map.as_mut_slice().copy_from_slice(pixels);
            } else {
                for (s, d) in pixels
                    .chunks_exact(4)
                    .zip(map.as_mut_slice().chunks_exact_mut(4))
                {
                    d.copy_from_slice(&[s[2], s[1], s[0], s[3]]);
                }
            }
        }
        self.video_src.push_buffer(buffer).map_err(pipeline_error)?;
        self.video_end_ns = end_ns;
        Ok(())
    }
    pub fn write_audio(&mut self, pcm: &[f32]) -> Result<(), Error> {
        self.write_audio_track(0, pcm)
    }
    pub fn write_audio_track(&mut self, track: usize, pcm: &[f32]) -> Result<(), Error> {
        if pcm.is_empty() || !pcm.len().is_multiple_of(2) {
            return Err(Error::InvalidSample);
        }
        let track = self.audio.get_mut(track).ok_or(Error::InvalidSample)?;
        wait_for_capacity(&self.bus, &track.source)?;
        let end = track.frames + pcm.len() as u64 / 2;
        let ns = |frames: u64| (u128::from(frames) * 1_000_000_000 / 48_000) as u64;
        let mut buffer =
            gst::Buffer::with_size(std::mem::size_of_val(pcm)).map_err(pipeline_error)?;
        {
            let data = buffer.get_mut().ok_or(Error::InvalidSample)?;
            set_times(data, ns(track.frames), ns(end));
            let mut map = data.map_writable().map_err(pipeline_error)?;
            for (dst, sample) in map.as_mut_slice().chunks_exact_mut(4).zip(pcm) {
                dst.copy_from_slice(&sample.to_le_bytes());
            }
        }
        track.source.push_buffer(buffer).map_err(pipeline_error)?;
        track.frames = end;
        Ok(())
    }
    pub fn finish(mut self) -> Result<(), Error> {
        if self.video_end_ns == 0 || self.audio.iter().any(|track| track.frames == 0) {
            return Err(Error::InvalidSample);
        }
        self.video_src.end_of_stream().map_err(pipeline_error)?;
        for track in &self.audio {
            track.source.end_of_stream().map_err(pipeline_error)?;
        }
        match self.bus.timed_pop_filtered(
            gst::ClockTime::from_seconds(30),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        ) {
            Some(message) if message.type_() == gst::MessageType::Eos => {}
            Some(message) => return Err(bus_error(&message)),
            None => return Err(Error::Pipeline(tr!(gstreamer_finalize_timeout).into())),
        }
        self.pipeline
            .set_state(gst::State::Null)
            .map_err(pipeline_error)?;
        self.temporary
            .take()
            .ok_or(Error::InvalidSample)?
            .persist_noclobber(&self.path)
            .map_err(|e| e.error)?;
        Ok(())
    }
    pub fn cancel(self) {
        drop(self);
    }
}
impl Drop for Mp4Writer {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
        let _ = self.pool.set_active(false);
    }
}
