use super::device::unavailable;
use gst::prelude::*;
use ritsukage_audio_core::{AudioError, AudioSource, AudioSourceStream};
use ritsukage_locale::tr;

// Keep the source clock separate from the muxer. Pulling samples must never
// wait for audible loopback data: silent outputs can stop producing packets.
pub struct PulseStream {
    pipeline: gst::Pipeline,
    sink: gst_app::AppSink,
    bus: gst::Bus,
    origin: u64,
    last_ns: u64,
    pending: Option<gst::Sample>,
}

fn frames(ns: u64) -> u64 {
    ((u128::from(ns) * 48_000 + 500_000_000) / 1_000_000_000) as u64
}

impl PulseStream {
    pub fn open(source: AudioSource) -> Result<Self, AudioError> {
        Self::open_device(source, None)
    }

    pub fn open_device(source: AudioSource, device: Option<&str>) -> Result<Self, AudioError> {
        gst::init().map_err(unavailable)?;
        let pipeline = gst::parse::launch(
            "pulsesrc name=input buffer-time=40000 latency-time=10000 ! audioconvert ! audioresample ! \
             audio/x-raw,format=F32LE,layout=interleaved,rate=48000,channels=2 ! \
             appsink name=output sync=false async=false max-buffers=200 drop=true enable-last-sample=false"
        )
        .map_err(unavailable)?
        .downcast::<gst::Pipeline>()
        .map_err(|_| unavailable(tr!(gstreamer_audio_pipeline_failed)))?;
        let input = pipeline
            .by_name("input")
            .ok_or_else(|| unavailable(tr!(gstreamer_pulsesrc_missing)))?;
        if let Some(id) = device.filter(|s| !s.is_empty()) {
            if id.ends_with(".monitor") != (source == AudioSource::System) {
                return Err(unavailable(tr!(audio_device_source_mismatch)));
            }
            input.set_property("device", id);
        } else if source == AudioSource::System {
            input.set_property("device", "@DEFAULT_MONITOR@");
        }
        let sink = pipeline
            .by_name("output")
            .and_then(|s| s.downcast::<gst_app::AppSink>().ok())
            .ok_or_else(|| unavailable(tr!(gstreamer_appsink_missing)))?;
        let bus = pipeline
            .bus()
            .ok_or_else(|| unavailable(tr!(audio_device_monitor_failed)))?;
        let mut stream = Self {
            pipeline,
            sink,
            bus,
            origin: 0,
            last_ns: 0,
            pending: None,
        };
        stream.reset_clock()?;
        Ok(stream)
    }

    fn check(&self) -> Result<(), AudioError> {
        if let Some(message) = self
            .bus
            .pop_filtered(&[gst::MessageType::Error, gst::MessageType::Eos])
        {
            return Err(match message.view() {
                gst::MessageView::Error(e) => unavailable(e.error()),
                _ => unavailable(tr!(audio_device_stopped)),
            });
        }
        Ok(())
    }

    pub fn pause(&mut self) -> Result<(), AudioError> {
        self.pending = None;
        self.pipeline
            .set_state(gst::State::Null)
            .map_err(unavailable)?;
        Ok(())
    }

    pub fn reset_clock(&mut self) -> Result<(), AudioError> {
        if self.pipeline.current_state() != gst::State::Playing
            && (self.pipeline.set_state(gst::State::Playing).is_err()
                || self.pipeline.state(gst::ClockTime::from_seconds(3)).1 != gst::State::Playing)
        {
            self.check()?;
            return Err(unavailable(tr!(linux_audio_source_start_failed)));
        }
        self.check()?;
        self.pending = None;
        while self.sink.try_pull_sample(gst::ClockTime::ZERO).is_some() {}
        self.origin = frames(
            self.pipeline
                .current_running_time()
                .ok_or_else(|| unavailable(tr!(audio_device_clock_unavailable)))?
                .nseconds(),
        );
        self.last_ns = 0;
        Ok(())
    }
}

impl AudioSourceStream for PulseStream {
    fn read_samples(&mut self, timestamp_ns: u64, output: &mut [f32]) -> Result<usize, AudioError> {
        if timestamp_ns < self.last_ns {
            return Err(AudioError::TimestampRegression);
        }
        if !output.len().is_multiple_of(2) {
            return Err(AudioError::InvalidFormat);
        }
        self.check()?;
        self.last_ns = timestamp_ns;
        output.fill(0.0);
        let start = self.origin + frames(timestamp_ns);
        let end = start + output.len() as u64 / 2;
        while let Some(sample) = self
            .pending
            .take()
            .or_else(|| self.sink.try_pull_sample(gst::ClockTime::ZERO))
        {
            let buf = sample.buffer().ok_or(AudioError::InvalidFormat)?;
            let first = frames(buf.pts().ok_or(AudioError::InvalidFormat)?.nseconds());
            let last = first + buf.size() as u64 / 8;
            let from = first.max(start);
            let to = last.min(end);
            if from < to {
                let data = buf.map_readable().map_err(unavailable)?;
                let off = (from - first) as usize * 8;
                let dest = (from - start) as usize * 2;
                let count = (to - from) as usize * 2;
                for (d, b) in output[dest..dest + count]
                    .iter_mut()
                    .zip(data.as_slice()[off..].chunks_exact(4))
                {
                    *d = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                }
            }
            if last > end {
                self.pending = Some(sample);
                break;
            }
        }
        Ok(output.len())
    }
    fn close(&mut self) {
        self.pending = None;
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
impl Drop for PulseStream {
    fn drop(&mut self) {
        self.close();
    }
}
