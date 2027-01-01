use super::{pipe, Shared, CHANNELS, RATE};
use anyhow::{ensure, Context, Result};
use ritsukage_locale::tr;
use ritsukage_review::Pcm;
use serde::{Deserialize, Serialize};
use std::{path::Path, sync::Arc};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AudioInput {
    pub input: String,
    #[serde(default)]
    pub format: Option<String>,
    /// The host supplies this preference. A script cannot opt itself into
    /// launching a process by setting a field in its input object.
    #[serde(skip)]
    pub allow_ffmpeg: bool,
}

impl AudioInput {
    pub(super) fn file(&self) -> bool {
        if self.input.split_once(':').is_some_and(|(scheme, _)| {
            scheme.len() > 1
                && scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        }) {
            return false;
        }
        self.format.as_deref().is_none_or(|s| {
            matches!(
                s.trim().to_ascii_lowercase().as_str(),
                "" | "wav"
                    | "mp3"
                    | "flac"
                    | "aac"
                    | "mp4"
                    | "m4a"
                    | "aiff"
                    | "ogg"
                    | "opus"
                    | "webm"
                    | "mov"
                    | "wma"
            )
        })
    }

    pub fn resolve(&mut self, base: &Path, allow_ffmpeg: bool) -> Result<()> {
        self.allow_ffmpeg = allow_ffmpeg;
        self.format = self
            .format
            .take()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        ensure!(!self.input.trim().is_empty(), tr!(audio_input_empty));
        if self.file() && !Path::new(&self.input).is_absolute() {
            self.input = std::path::absolute(base.join(&self.input))?
                .to_string_lossy()
                .into_owned();
        }
        Ok(())
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(!self.input.trim().is_empty(), tr!(audio_input_empty));
        if self.file() {
            ensure!(
                Path::new(&self.input).is_file(),
                tr!(audio_input_file_not_found)
            );
        } else {
            ensure!(
                self.allow_ffmpeg,
                tr!(audio_input_enable_ffmpeg_compatibility)
            );
        }
        Ok(())
    }
}

enum Decoder {
    Native(Pcm),
    Compatibility(pipe::Stream),
}

impl Decoder {
    fn fill(&mut self, frame: u64, dest: &mut [f32]) -> Result<usize> {
        match self {
            Self::Native(source) => source.read_stereo(frame, dest),
            Self::Compatibility(source) => source.fill(dest),
        }
    }
}

pub(super) struct Reader {
    decoder: Decoder,
    first: Option<[f32; CHANNELS]>,
    data: Vec<f32>,
    valid: usize,
}

impl Reader {
    pub(super) fn open(input: &AudioInput, frame: u64, shared: &Arc<Shared>) -> Result<Self> {
        shared.check_cancel()?;
        let prime = |mut decoder: Decoder| -> Result<Self> {
            // Wait for the first samples before releasing the group's common
            // start time, so decoder initialization does not consume media time.
            let mut first = [0.; CHANNELS];
            let count = decoder.fill(frame, &mut first)?;
            ensure!(
                frame != 0 || count > 0,
                tr!(audio_input_no_decodable_samples)
            );
            Ok(Self {
                decoder,
                first: (count != 0).then_some(first),
                data: Vec::new(),
                valid: 0,
            })
        };
        if input.file() {
            let native = Pcm::open(Path::new(&input.input), 0, frame * 1000 / RATE)
                .and_then(|pcm| prime(Decoder::Native(pcm)));
            if native.is_ok() || !input.allow_ffmpeg {
                return native.context(tr!(audio_input_system_decode_failed));
            }
        }
        shared.check_cancel()?;
        prime(Decoder::Compatibility(pipe::Stream::open(
            input, frame, shared,
        )?))
    }

    pub(super) fn read(&mut self, frame: u64, count: usize) -> Result<()> {
        self.data.resize(count, 0.);
        let first = if let Some(samples) = self.first.take() {
            self.data[..CHANNELS].copy_from_slice(&samples);
            CHANNELS
        } else {
            0
        };
        self.valid = first
            + self
                .decoder
                .fill(frame + (first / CHANNELS) as u64, &mut self.data[first..])?;
        self.data[self.valid..].fill(0.);
        Ok(())
    }

    pub(super) fn samples(&self) -> &[f32] {
        &self.data[..self.valid]
    }
    pub(super) fn padded(&self) -> &[f32] {
        &self.data
    }
}
