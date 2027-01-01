mod input;
mod pipe;
use crate::{platform, Options, Shared};
use anyhow::Result;
pub use input::AudioInput;
use ritsukage_audio_core::{AudioMixer, AudioSource, AudioSourceStream, AudioTrack};
use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
type Stream = platform::WasapiStream;
#[cfg(target_os = "macos")]
type Stream = platform::CoreAudioStream;
#[cfg(target_os = "linux")]
type Stream = platform::PulseStream;

pub(super) const RATE: u64 = 48_000;
pub(super) const CHANNELS: usize = 2;
const SECOND: u128 = 1_000_000_000;
const LATENCY: Duration = Duration::from_millis(40);

fn sample_position(end_ns: u64) -> u64 {
    (u128::from(end_ns) * u128::from(RATE) / SECOND) as u64
}

struct Source {
    stream: Stream,
    samples: Vec<f32>,
}

pub(super) struct Audio {
    mixer: AudioMixer,
    sources: Vec<Source>,
    inputs: Vec<input::Reader>,
    mixed: Vec<f32>,
    separate: bool,
    base: u64,
    written: u64,
}

impl Audio {
    pub fn open(options: &Options, start_ns: u64, shared: &Arc<Shared>) -> Result<Self> {
        let written = sample_position(start_ns);
        let inputs = options
            .audio_inputs
            .iter()
            .map(|input| input::Reader::open(input, written, shared))
            .collect::<Result<Vec<_>>>()?;
        let mut tracks = Vec::new();
        let mut sources = Vec::new();
        for (source, gain, device) in [
            (
                AudioSource::System,
                options.system,
                options.system_device.as_deref(),
            ),
            (
                AudioSource::Microphone,
                options.microphone,
                options.microphone_device.as_deref(),
            ),
        ] {
            if let Some(gain_percent) = gain {
                sources.push(Source {
                    stream: Stream::open_device(source, device)?,
                    samples: Vec::new(),
                });
                tracks.push(AudioTrack {
                    source,
                    gain_percent,
                    sample_rate: RATE as u32,
                    channels: CHANNELS as u16,
                    muted: gain_percent == 0,
                });
            }
        }
        Ok(Self {
            mixer: AudioMixer::new(options.fps, tracks)?,
            sources,
            inputs,
            mixed: Vec::new(),
            separate: options.separate_audio_tracks,
            base: written,
            written,
        })
    }

    pub fn reset(&mut self) -> Result<()> {
        self.base = self.written;
        for source in &mut self.sources {
            source.stream.reset_clock()?;
        }
        Ok(())
    }

    pub fn write_to(
        &mut self,
        writer: &mut platform::Mp4Writer,
        end_ns: u64,
        boundary: Option<Instant>,
    ) -> Result<()> {
        self.write_with(end_ns, boundary, |index, samples| {
            Ok(writer.write_audio_track(index, samples)?)
        })
    }

    pub fn write_with(
        &mut self,
        end_ns: u64,
        boundary: Option<Instant>,
        mut callback: impl FnMut(usize, &[f32]) -> Result<()>,
    ) -> Result<()> {
        if self.sources.is_empty() && self.inputs.is_empty() {
            return Ok(());
        }
        // Keep a short margin for device packet latency. At a pause or stop
        // allow the tail packet to arrive, but trim it to the exact video end.
        let target = if self.sources.is_empty() {
            sample_position(end_ns)
        } else if let Some(at) = boundary {
            let wait = LATENCY.saturating_sub(at.elapsed());
            if !wait.is_zero() {
                thread::sleep(wait);
            }
            sample_position(end_ns)
        } else {
            sample_position(end_ns.saturating_sub(LATENCY.as_nanos() as u64))
        };

        while self.written < target {
            let frames = (target - self.written).min(RATE / 10);
            let count = frames as usize * CHANNELS;
            let timestamp =
                (u128::from(self.written - self.base) * SECOND / u128::from(RATE)) as u64;
            for source in &mut self.sources {
                source.samples.resize(count, 0.);
                let n = source.stream.read_samples(timestamp, &mut source.samples)?;
                source.samples[n..].fill(0.);
            }

            for input in &mut self.inputs {
                input.read(self.written, count)?;
            }
            if self.separate || self.sources.len() + self.inputs.len() == 1 {
                for (index, (source, track)) in
                    self.sources.iter_mut().zip(self.mixer.tracks()).enumerate()
                {
                    let samples = &mut source.samples;
                    if track.muted {
                        samples.fill(0.);
                    } else if track.gain_percent != 100 {
                        let gain = f32::from(track.gain_percent) / 100.;
                        for sample in samples.iter_mut() {
                            *sample = (*sample * gain).clamp(-1., 1.);
                        }
                    }
                    callback(index, samples)?;
                }
                for (index, input) in self.inputs.iter().enumerate() {
                    callback(self.sources.len() + index, input.padded())?;
                }
            } else if self.inputs.is_empty() {
                self.mixed.resize(count, 0.);
                self.mixer.mix_into(
                    &[&self.sources[0].samples, &self.sources[1].samples],
                    &mut self.mixed,
                );
                callback(0, &self.mixed)?;
            } else {
                let mut inputs: [&[f32]; 8] = [&[]; 8];
                for (dst, samples) in inputs.iter_mut().zip(
                    self.sources
                        .iter()
                        .map(|s| s.samples.as_slice())
                        .chain(self.inputs.iter().map(input::Reader::samples)),
                ) {
                    *dst = samples;
                }
                self.mixed.resize(count, 0.);
                self.mixer.mix_normalized(
                    &inputs[..self.sources.len() + self.inputs.len()],
                    &mut self.mixed,
                );
                callback(0, &self.mixed)?;
            }
            self.written += frames;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_audio_inputs_mix_split_and_follow_video_clock() {
        let directory = tempfile::tempdir().unwrap();
        let wave = |name: &str, millis: usize, left: i16, right: i16| {
            let path = directory.path().join(name);
            let size = (millis * 48 * 4) as u32;
            let mut bytes = b"RIFF".to_vec();
            bytes.extend((size + 36).to_le_bytes());
            bytes.extend(b"WAVEfmt ");
            bytes.extend(16u32.to_le_bytes());
            bytes.extend(1u16.to_le_bytes());
            bytes.extend(2u16.to_le_bytes());
            bytes.extend(48_000u32.to_le_bytes());
            bytes.extend(192_000u32.to_le_bytes());
            bytes.extend(4u16.to_le_bytes());
            bytes.extend(16u16.to_le_bytes());
            bytes.extend(b"data");
            bytes.extend(size.to_le_bytes());
            bytes.extend(
                [left.to_le_bytes(), right.to_le_bytes()]
                    .concat()
                    .repeat(millis * 48),
            );
            std::fs::write(&path, bytes).unwrap();
            AudioInput {
                input: path.to_string_lossy().into_owned(),
                ..Default::default()
            }
        };
        let first = wave("短.wav", 37, 16384, 0);
        let second = wave("长.wav", 245, 0, -8192);
        let run = |separate| {
            let options = Options {
                audio_inputs: vec![first.clone(), second.clone()],
                separate_audio_tracks: separate,
                ..Default::default()
            };
            let mut source = Audio::open(&options, 0, &Arc::default()).unwrap();
            let mut tracks = vec![Vec::new(); options.tracks()];
            for end in [13, 43, 137] {
                source
                    .write_with(end * 1_000_000, None, |index, samples| {
                        tracks[index].extend_from_slice(samples);
                        Ok(())
                    })
                    .unwrap();
            }
            tracks
        };
        let separate = run(true);
        assert_eq!(separate.len(), 2);
        assert_eq!(separate[0].len(), 137 * 48 * 2);
        assert_eq!(separate[1].len(), 137 * 48 * 2);
        assert_eq!(&separate[0][..4], &[0.5, 0., 0.5, 0.]);
        assert!(separate[0][37 * 48 * 2..].iter().all(|s| *s == 0.));
        assert_eq!(separate[1].last(), Some(&-0.25));
        let mixed = run(false);
        assert_eq!(mixed.len(), 1);
        assert_eq!(mixed[0].len(), 137 * 48 * 2);
        let end = 37 * 48 * 2;
        assert_eq!(&mixed[0][end - 2..end + 2], &[0.25, -0.125, 0., -0.25]);
    }

    #[test]
    fn audio_uses_absolute_positions_across_irregular_intervals() {
        let mut start = 0;
        let mut frames = 0;
        for i in 1..=59 {
            let end = i * 1_000_000_000 / 59;
            frames += sample_position(end) - sample_position(start);
            start = end;
        }
        assert_eq!(frames, RATE);
        assert_eq!(sample_position(1_001_000_000), 48_048);
    }
}
