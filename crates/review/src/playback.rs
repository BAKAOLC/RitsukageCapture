//! The preview monitor decodes the same sample range and gains as export.
//! All native handles live on one worker, even during rapid seeking.
use super::{native, Clip, Pcm};
use anyhow::Result;
use ritsukage_locale::tr;
use std::{
    path::Path,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    time::{Duration, Instant},
};

enum Command {
    Play(Instant, u64, Clip),
    Levels(Vec<u8>),
    Stop,
}

pub struct AudioPreview {
    control: Sender<Command>,
    errors: Receiver<String>,
}

impl AudioPreview {
    pub fn new(path: &Path) -> std::io::Result<Self> {
        Self::with_source(path, ())
    }

    /// Keep the source alive until the decoder on the playback thread closes.
    pub fn with_source(path: &Path, source: impl Send + 'static) -> std::io::Result<Self> {
        let (control, rx) = mpsc::channel();
        let (tx, errors) = mpsc::channel();
        let path = path.to_owned();
        std::thread::Builder::new()
            .name("review-audio".into())
            .spawn(move || {
                let _source = source;
                let mut command = rx.recv().ok();
                while let Some(request) = command {
                    if let Command::Play(start, offset, clip) = request {
                        match play(&path, &rx, start, offset, clip) {
                            Ok(Some(next)) => {
                                command = Some(next);
                                continue;
                            }
                            Ok(None) => {}
                            Err(error) => {
                                let _ = tx.send(tr!(audio_preview_failed, error));
                            }
                        }
                    }
                    command = rx.recv().ok();
                }
            })?;
        Ok(Self { control, errors })
    }

    pub fn play(&self, start: Instant, offset: u64, clip: &Clip) {
        let _ = self
            .control
            .send(Command::Play(start, offset, clip.clone()));
    }

    pub fn levels(&self, gains: &[u8]) {
        let _ = self.control.send(Command::Levels(gains.to_vec()));
    }

    pub fn stop(&self) {
        let _ = self.control.send(Command::Stop);
    }

    pub fn error(&self) -> Option<String> {
        self.errors.try_recv().ok()
    }
}

fn play(
    path: &Path,
    control: &Receiver<Command>,
    start: Instant,
    offset: u64,
    mut clip: Clip,
) -> Result<Option<Command>> {
    let mut pcm = (0..clip.volumes.len())
        .map(|i| Pcm::open(path, i, offset))
        .collect::<Result<Vec<_>>>()?;
    let mut device = native::Speaker::open()?;
    const BLOCK: u64 = 480; // 10 ms stereo
    let mut track = [0.; BLOCK as usize * 2];
    let mut mix = [0.; BLOCK as usize * 2];
    let elapsed = || (start.elapsed().as_micros() * 48 / 1000) as u64;
    let mut head = elapsed();
    let speed = u64::from(clip.speed);
    let end = clip.end_ms.saturating_sub(offset) * 480 / speed;
    loop {
        let now = elapsed();
        if now >= end {
            return Ok(None);
        }
        // Do not allow a stalled device to grow a queue or delay a seek.
        let wait = if head >= end || head > now + 3 * BLOCK || !device.ready()? {
            Duration::from_millis(5)
        } else {
            Duration::ZERO
        };
        match control.recv_timeout(wait) {
            Ok(Command::Levels(gains)) => {
                clip.volumes = gains;
                continue;
            }
            Ok(next) => return Ok(Some(next)),
            Err(RecvTimeoutError::Disconnected) => return Ok(None),
            Err(RecvTimeoutError::Timeout) if !wait.is_zero() => continue,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if now > head + 5 * BLOCK {
            head = now;
        }
        let frames = (end - head).min(BLOCK);
        let count = (frames * 2) as usize;
        mix.fill(0.);
        for (source, gain) in pcm.iter_mut().zip(&clip.volumes) {
            source.fill(
                (offset * 480 + head * speed) as i64,
                &mut track[..count],
                f32::from(*gain) / 100.,
                clip.speed,
            )?;
            for (sample, input) in mix.iter_mut().zip(&track[..count]) {
                *sample += input;
            }
        }
        for sample in &mut mix[..count] {
            *sample = sample.clamp(-1., 1.);
        }
        device.submit(&mix[..count])?;
        head += frames;
    }
}
