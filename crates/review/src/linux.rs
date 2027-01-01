use super::Info;
use anyhow::{bail, ensure, Context, Result};
use gst::{prelude::*, ClockTime};
use gst_app::AppSink;
use gst_video::VideoFrameExt;
use ritsukage_locale::tr;
use std::path::Path;

const TIMEOUT: ClockTime = ClockTime::from_seconds(8);

pub(super) fn video_dimensions(_: &Path) -> Option<(u32, u32)> {
    // This backend only exposes dimensions after prerolling the decoder.
    None
}

struct Stream {
    player: gst::Element,
    sink: AppSink,
}
impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.player.set_state(gst::State::Null);
    }
}
impl Stream {
    fn new(path: &Path, audio: Option<usize>) -> Result<Self> {
        gst::init()?;
        let uri = gst::glib::filename_to_uri(std::path::absolute(path)?, None)?;
        let caps = if audio.is_some() {
            gst::Caps::builder("audio/x-raw")
                .field("format", "F32LE")
                .field("layout", "interleaved")
                .field("channels", 2i32)
                .field("rate", 48000i32)
                .build()
        } else {
            gst::Caps::builder("video/x-raw")
                .field("format", "RGBA")
                .build()
        };
        let sink = AppSink::builder()
            .caps(&caps)
            .sync(false)
            .max_buffers(2)
            .wait_on_eos(false)
            .build();
        let player = gst::ElementFactory::make("playbin")
            .property("uri", uri.as_str())
            .build()?;
        // Each stream is read on demand. Disable the unused branch so decoding
        // paused video never blocks waiting for audio packets or a sound device.
        if audio.is_some() {
            player.set_property_from_str("flags", "audio|soft-volume");
            player.set_property("audio-sink", &sink);
        } else {
            player.set_property_from_str("flags", "video|soft-colorbalance");
            player.set_property("video-sink", &sink);
        }
        let stream = Self { player, sink };
        stream.player.set_state(gst::State::Paused)?;
        let (status, state, _) = stream.player.state(TIMEOUT);
        status?;
        ensure!(state == gst::State::Paused, tr!(video_decoder_not_ready));
        if let Some(index) = audio {
            stream.player.set_property("current-audio", index as i32);
        }
        Ok(stream)
    }
    fn seek(&self, ns: u64) -> Result<()> {
        self.player.seek_simple(
            gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
            ClockTime::from_nseconds(ns),
        )?;
        Ok(())
    }
    fn read(&self) -> Result<Option<gst::Sample>> {
        if let Some(sample) = self.sink.try_pull_sample(TIMEOUT) {
            return Ok(Some(sample));
        }
        if let Some(msg) = self
            .player
            .bus()
            .and_then(|bus| bus.pop_filtered(&[gst::MessageType::Error]))
        {
            if let gst::MessageView::Error(e) = msg.view() {
                bail!("{}", e.error());
            }
        }
        ensure!(self.sink.is_eos(), tr!(gstreamer_read_timeout));
        Ok(None)
    }
}

pub(crate) struct Video(Stream, Info);
impl Video {
    pub fn open(path: &Path) -> Result<(Self, Info)> {
        let stream = Stream::new(path, None)?;
        let sample = stream
            .sink
            .try_pull_preroll(TIMEOUT)
            .context(tr!(video_decoder_no_image))?;
        let format = sample
            .caps()
            .and_then(|c| c.structure(0))
            .context(tr!(video_properties_missing))?;
        let width = u32::try_from(format.get::<i32>("width")?)?;
        let height = u32::try_from(format.get::<i32>("height")?)?;
        let fps = format
            .get::<gst::Fraction>("framerate")
            .ok()
            .filter(|r| r.numer() > 0)
            .map_or(30, |r| (r.numer() as f64 / r.denom() as f64).round() as u32)
            .clamp(1, 100);
        let tracks = stream.player.property::<i32>("n-audio").max(0) as usize;
        let duration_ms = stream
            .player
            .query_duration::<ClockTime>()
            .context(tr!(video_duration_unavailable))?
            .mseconds();
        let info = Info {
            width,
            height,
            fps,
            tracks,
            duration_ms,
        };
        stream.player.set_state(gst::State::Playing)?;
        Ok((Self(stream, info), info))
    }
    pub fn seek(&mut self, ns: u64) -> Result<()> {
        self.0.seek(ns)
    }
    pub fn next(&mut self, pixels: &mut Vec<u8>) -> Result<Option<(u64, u64)>> {
        let Some(sample) = self.0.read()? else {
            return Ok(None);
        };
        let buf = sample.buffer().context(tr!(the_video_frame_is_empty))?;
        let format =
            gst_video::VideoInfo::from_caps(sample.caps().context(tr!(video_properties_missing))?)?;
        let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buf, &format)?;
        let stride = frame.plane_stride()[0];
        let row_bytes = self.1.width as usize * 4;
        ensure!(
            frame.width() == self.1.width
                && frame.height() == self.1.height
                && stride >= row_bytes as i32,
            tr!(decoder_frame_dimensions_changed)
        );
        let data = frame.plane_data(0)?;
        pixels.clear();
        if stride as usize == row_bytes {
            pixels.extend_from_slice(data);
        } else {
            pixels.reserve(row_bytes * self.1.height as usize);
            for row in data.chunks_exact(stride as usize) {
                pixels.extend_from_slice(&row[..row_bytes]);
            }
        }
        Ok(Some((
            buf.pts()
                .context(tr!(video_frame_timestamp_missing))?
                .nseconds(),
            buf.duration().map_or(0, |d| d.nseconds()),
        )))
    }
}

pub(crate) struct Audio(Stream);
impl Audio {
    pub fn open(path: &Path, index: usize, ns: u64) -> Result<Self> {
        let source = Stream::new(path, Some(index))?;
        if ns > 0 || index > 0 {
            source.seek(ns)?;
        }
        source.player.set_state(gst::State::Playing)?;
        Ok(Self(source))
    }
    pub fn next(&mut self, samples: &mut Vec<f32>) -> Result<Option<i64>> {
        let Some(sample) = self.0.read()? else {
            return Ok(None);
        };
        let buf = sample.buffer().context(tr!(the_audio_frame_is_empty))?;
        let data = buf.map_readable()?;
        samples.clear();
        samples.extend(
            data.as_slice()
                .chunks_exact(4)
                .map(|v| f32::from_le_bytes([v[0], v[1], v[2], v[3]])),
        );
        Ok(Some(
            buf.pts()
                .context(tr!(audio_track_timestamp_missing))?
                .nseconds() as i64,
        ))
    }
}

pub(crate) struct Speaker {
    pipeline: gst::Pipeline,
    source: gst_app::AppSrc,
}

impl Speaker {
    pub fn open() -> Result<Self> {
        gst::init()?;
        let pipeline = gst::parse::launch(
            "appsrc name=pcm format=time is-live=true max-buffers=4 \
             caps=\"audio/x-raw,format=F32LE,rate=48000,channels=2,layout=interleaved\" \
             ! audioconvert ! audioresample ! autoaudiosink sync=false",
        )?
        .downcast::<gst::Pipeline>()
        .ok()
        .context(tr!(audio_pipeline_creation_failed))?;
        let source = pipeline
            .by_name("pcm")
            .and_then(|src| src.downcast::<gst_app::AppSrc>().ok())
            .context(tr!(audio_input_source_creation_failed))?;
        let speaker = Self { pipeline, source };
        speaker.pipeline.set_state(gst::State::Playing)?;
        Ok(speaker)
    }

    pub fn ready(&self) -> Result<bool> {
        if let Some(msg) = self
            .pipeline
            .bus()
            .and_then(|bus| bus.pop_filtered(&[gst::MessageType::Error]))
        {
            if let gst::MessageView::Error(e) = msg.view() {
                bail!("{}", e.error());
            }
        }
        Ok(self.source.current_level_buffers() < 4)
    }

    pub fn submit(&mut self, samples: &[f32]) -> Result<()> {
        let mut buffer = gst::Buffer::with_size(std::mem::size_of_val(samples))?;
        {
            let mut data = buffer.make_mut().map_writable()?;
            for (s, bytes) in samples.iter().zip(data.as_mut_slice().chunks_exact_mut(4)) {
                bytes.copy_from_slice(&s.to_le_bytes());
            }
        }
        self.source.push_buffer(buffer)?;
        Ok(())
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
