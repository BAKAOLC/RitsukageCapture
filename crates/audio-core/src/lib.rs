use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use thiserror::Error;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioSource {
    System,
    Microphone,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioTrack {
    pub source: AudioSource,
    pub sample_rate: u32,
    pub channels: u16,
    pub muted: bool,
    pub gain_percent: u8,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioCapabilities {
    pub system: bool,
    pub microphone: bool,
    pub multiple_tracks: bool,
}
#[derive(Debug, Error)]
pub enum AudioError {
    #[error("{}{}", tr!(audio_device_unavailable_prefix), .0)]
    DeviceUnavailable(String),
    #[error("{}", tr!(invalid_audio_format))]
    InvalidFormat,
    #[error("{}", tr!(audio_timestamp_behind_clock))]
    TimestampRegression,
}
pub trait AudioSourceStream: Send {
    fn read_samples(&mut self, timestamp_ns: u64, output: &mut [f32]) -> Result<usize, AudioError>;
    fn close(&mut self);
}
pub struct AudioMixer {
    tracks: Vec<AudioTrack>,
    last_timestamp: u64,
}
impl AudioMixer {
    pub fn new(fps: u32, tracks: Vec<AudioTrack>) -> Result<Self, AudioError> {
        if !(1..=100).contains(&fps) {
            return Err(AudioError::InvalidFormat);
        }
        Ok(Self {
            tracks,
            last_timestamp: 0,
        })
    }
    pub fn tracks(&self) -> &[AudioTrack] {
        &self.tracks
    }
    pub fn push_timestamp(&mut self, timestamp_ns: u64) -> Result<(), AudioError> {
        if timestamp_ns < self.last_timestamp {
            return Err(AudioError::TimestampRegression);
        }
        self.last_timestamp = timestamp_ns;
        Ok(())
    }
    pub fn mix_into(&self, inputs: &[&[f32]], output: &mut [f32]) {
        output.fill(0.0);
        for (track, input) in self.tracks.iter().zip(inputs.iter()) {
            if track.muted {
                continue;
            }
            let gain = track.gain_percent as f32 / 100.0;
            for (dst, src) in output.iter_mut().zip(input.iter()) {
                *dst += *src * gain;
            }
        }
        // Limiting each input would clip before opposite-polarity samples
        // have a chance to cancel.
        for sample in output {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }

    /// Device tracks come first. File tracks use unity gain and may end
    /// partway through the block. Only remaining sources share the gain.
    pub fn mix_normalized(&self, inputs: &[&[f32]], output: &mut [f32]) {
        output.fill(0.);
        let mut start = 0;
        while start < output.len() {
            let mut end = output.len();
            let mut active = 0;
            for (i, samples) in inputs.iter().enumerate() {
                if samples.len() > start && !self.tracks.get(i).is_some_and(|t| t.muted) {
                    end = end.min(samples.len());
                    active += 1;
                }
            }
            if active == 0 {
                break;
            }
            for (i, samples) in inputs.iter().enumerate() {
                if samples.len() < end {
                    continue;
                }
                let gain = match self.tracks.get(i) {
                    Some(track) if track.muted => continue,
                    Some(track) => f32::from(track.gain_percent) / 100.,
                    None => 1.,
                } / active as f32;
                for (dst, src) in output[start..end].iter_mut().zip(&samples[start..end]) {
                    *dst += src * gain;
                }
            }
            for sample in &mut output[start..end] {
                *sample = sample.clamp(-1., 1.);
            }
            start = end;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipping_happens_after_gain_and_mixing() {
        let track = AudioTrack {
            source: AudioSource::System,
            sample_rate: 48000,
            channels: 2,
            muted: false,
            gain_percent: 200,
        };
        let mic = AudioTrack {
            source: AudioSource::Microphone,
            gain_percent: 100,
            ..track
        };
        let mixer = AudioMixer::new(30, vec![track, mic]).unwrap();
        let mut output = [0.0; 4];
        mixer.mix_into(
            &[&[0.75, -0.75, 0.9, -0.9], &[-1.0, 1.0, 0.0, 0.0]],
            &mut output,
        );
        assert_eq!(output, [0.5, -0.5, 1.0, -1.0]);
    }

    #[test]
    fn timestamps_cannot_move_backwards() {
        let mut mixer = AudioMixer::new(30, Vec::new()).unwrap();
        mixer.push_timestamp(50).unwrap();
        mixer.push_timestamp(50).unwrap();
        assert!(matches!(
            mixer.push_timestamp(49),
            Err(AudioError::TimestampRegression)
        ));
    }
}
