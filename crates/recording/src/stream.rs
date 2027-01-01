//! Bounded real-time encoding for GIF, APNG, animated WebP and software WebM.
use crate::{
    clock::{Tick, MS},
    Cancelled, Options, Shared,
};
use anyhow::{bail, ensure, Result};
use ritsukage_frame_core::FrameGeometry;
use ritsukage_image_codecs::{AnimationFormat, AnimationWriter};
use ritsukage_locale::tr;
use std::{
    path::Path,
    sync::{
        mpsc::{self, Receiver, SyncSender, TryRecvError},
        Arc,
    },
    thread::{self, JoinHandle},
};
use tempfile::NamedTempFile;

enum Encoder {
    Animation(AnimationWriter<NamedTempFile>),
    #[cfg(not(target_os = "linux"))]
    WebM(crate::webm::Writer),
}

trait Encode<P>: Send + 'static {
    fn write(
        &mut self,
        pixels: &mut Arc<Vec<P>>,
        start_ms: u64,
        end_ms: u64,
        previous_end: u64,
    ) -> Result<()>;
    fn finish(self, previous_end: u64, end_ms: u64) -> Result<NamedTempFile>;
    #[cfg(not(target_os = "linux"))]
    fn audio(&mut self, _: usize, _: &[f32]) -> Result<()> {
        unreachable!("animation output has no audio")
    }
}

#[cfg(windows)]
impl Encode<u16> for ritsukage_image_codecs::HdrAnimationWriter<NamedTempFile> {
    fn write(&mut self, pixels: &mut Arc<Vec<u16>>, start_ms: u64, _: u64, _: u64) -> Result<()> {
        self.push(pixels, start_ms)?;
        Ok(())
    }
    fn finish(self, _: u64, end_ms: u64) -> Result<NamedTempFile> {
        Ok(self.finish(end_ms)?)
    }
}

impl Encode<u8> for Encoder {
    #[cfg(not(target_os = "linux"))]
    fn audio(&mut self, index: usize, samples: &[f32]) -> Result<()> {
        let Encoder::WebM(writer) = self else {
            unreachable!("animation output has no audio")
        };
        writer.write_audio(index, samples)
    }
    fn write(
        &mut self,
        pixels: &mut Arc<Vec<u8>>,
        start_ms: u64,
        end_ms: u64,
        previous_end: u64,
    ) -> Result<()> {
        match self {
            Self::Animation(writer) => {
                if start_ms > previous_end {
                    writer.extend_pending(start_ms - previous_end);
                }
                writer.write_shared(pixels, end_ms - start_ms)?;
            }
            #[cfg(not(target_os = "linux"))]
            Self::WebM(writer) => writer.write(pixels, start_ms)?,
        }
        Ok(())
    }

    fn finish(self, previous_end: u64, end_ms: u64) -> Result<NamedTempFile> {
        match self {
            Self::Animation(mut writer) => {
                if end_ms > previous_end {
                    writer.extend_pending(end_ms - previous_end);
                }
                Ok(writer.finish()?)
            }
            #[cfg(not(target_os = "linux"))]
            Self::WebM(writer) => writer.finish(end_ms),
        }
    }
}

enum Message<P> {
    Frame {
        pixels: Arc<Vec<P>>,
        start_ms: u64,
        end_ms: u64,
    },
    #[cfg(not(target_os = "linux"))]
    Audio(usize, Box<[f32]>),
    Finish(u64),
}

pub(super) struct Queue<P = u8> {
    tx: Option<SyncSender<Message<P>>>,
    free: Receiver<Arc<Vec<P>>>,
    spare: Option<Arc<Vec<P>>>,
    last_source: Option<Arc<Vec<P>>>,
    worker: Option<JoinHandle<Result<NamedTempFile>>>,
}

impl Queue {
    pub fn new(
        directory: &Path,
        format: Option<AnimationFormat>,
        geometry: FrameGeometry,
        options: &Options,
        shared: Arc<Shared>,
    ) -> Result<Self> {
        let file = NamedTempFile::new_in(directory)?;
        let encoder = match format {
            Some(format) => Encoder::Animation(AnimationWriter::new(
                file,
                format,
                geometry,
                0,
                options.quality,
            )?),
            #[cfg(not(target_os = "linux"))]
            None => Encoder::WebM(crate::webm::Writer::new(
                file,
                geometry,
                options.quality,
                options.tracks(),
            )?),
            #[cfg(target_os = "linux")]
            None => unreachable!("WebM uses the native Linux writer"),
        };
        Self::start(encoder, geometry.byte_len()?, options.tracks(), shared)
    }
}

#[cfg(windows)]
impl Queue<u16> {
    pub fn hdr(directory: &Path, geometry: FrameGeometry, shared: Arc<Shared>) -> Result<Self> {
        let encoder = ritsukage_image_codecs::HdrAnimationWriter::new(
            NamedTempFile::new_in(directory)?,
            geometry.width,
            geometry.height,
        )?;
        Self::start(encoder, geometry.byte_len()? / 4 * 6, 0, shared)
    }
}

impl<P: Send + Sync + 'static> Queue<P> {
    fn start(
        mut encoder: impl Encode<P>,
        bytes: usize,
        tracks: usize,
        shared: Arc<Shared>,
    ) -> Result<Self> {
        // Only one in-flight and one queued frame, regardless of duration.
        // For very large regions, avoid reserving a second full-size image.
        let slots = if bytes > 32 * 1024 * 1024 { 1 } else { 2 };
        // Video capacity is still controlled by the pixel pool. Allow a
        // bounded number of audio chunks while the worker compresses a frame.
        let (tx, rx) = mpsc::sync_channel(slots + 8 * tracks);
        let (recycle, free) = mpsc::sync_channel(slots);
        for _ in 0..slots {
            recycle.send(Arc::new(Vec::new()))?;
        }
        let worker = thread::Builder::new()
            .name("stream-encoder".into())
            .spawn(move || {
                let mut previous_end = 0;
                while let Ok(message) = rx.recv() {
                    shared.check_cancel()?;
                    match message {
                        Message::Frame {
                            mut pixels,
                            start_ms,
                            end_ms,
                        } => {
                            encoder.write(&mut pixels, start_ms, end_ms, previous_end)?;
                            previous_end = end_ms;
                            let _ = recycle.send(pixels);
                        }
                        #[cfg(not(target_os = "linux"))]
                        Message::Audio(index, samples) => {
                            encoder.audio(index, &samples)?;
                        }
                        Message::Finish(end_ms) => return encoder.finish(previous_end, end_ms),
                    }
                }
                bail!(Cancelled)
            })?;
        Ok(Self {
            tx: Some(tx),
            free,
            spare: None,
            last_source: None,
            worker: Some(worker),
        })
    }
}

impl<P> Queue<P> {
    /// Test capacity before scaling or drawing overlays. A dropped frame's
    /// time is carried forward by the next accepted timestamp.
    pub fn reserve(&mut self) -> Result<bool> {
        if self.spare.is_some() {
            return Ok(true);
        }
        match self.free.try_recv() {
            Ok(bytes) => {
                self.spare = Some(bytes);
                Ok(true)
            }
            Err(TryRecvError::Empty) => Ok(false),
            Err(TryRecvError::Disconnected) => self.encoder_error(),
        }
    }

    /// Direct submission swaps the only copy of the desktop into the queue.
    /// If the screen stays still, a newly added overlay needs that source back.
    pub fn restore_source(&mut self, dest: &mut Vec<P>)
    where
        P: Clone,
    {
        if let Some(source) = self.last_source.take() {
            dest.clone_from(source.as_ref());
        }
    }

    pub fn submit(&mut self, pixels: &mut Vec<P>, tick: &Tick, direct: bool) -> Result<()> {
        self.last_source = None;
        let mut slot = self.spare.take().unwrap();
        // The encoder returns ownership through the free queue after reading.
        std::mem::swap(pixels, Arc::get_mut(&mut slot).unwrap());
        if direct {
            self.last_source = Some(slot.clone());
        }
        let frame = Message::Frame {
            pixels: slot,
            start_ms: tick.start / MS,
            end_ms: tick.end / MS,
        };
        if self.tx.as_ref().unwrap().send(frame).is_err() {
            return self.encoder_error();
        }
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    pub fn submit_audio(&mut self, index: usize, samples: &[f32]) -> Result<()> {
        let message = Message::Audio(index, samples.into());
        if self.tx.as_ref().unwrap().send(message).is_err() {
            return self.encoder_error();
        }
        Ok(())
    }

    fn encoder_error<T>(&mut self) -> Result<T> {
        self.join()?;
        bail!(tr!(encoder_thread_stopped_early))
    }

    fn join(&mut self) -> Result<NamedTempFile> {
        drop(self.tx.take());
        self.worker
            .take()
            .unwrap()
            .join()
            .map_err(|_| anyhow::anyhow!(tr!(encoder_thread_unexpected_exit)))?
    }

    pub fn finish(mut self, end_ms: u64) -> Result<NamedTempFile> {
        self.last_source = None;
        ensure!(end_ms > 0, tr!(recording_no_frames_to_save));
        let _ = self.tx.as_ref().unwrap().send(Message::Finish(end_ms));
        self.join()
    }
}

impl<P> Drop for Queue<P> {
    fn drop(&mut self) {
        if self.worker.is_some() {
            let _ = self.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::png::PngDecoder, AnimationDecoder};
    use ritsukage_frame_core::PixelFormat;
    use std::{fs, io::Cursor};

    #[test]
    fn gaps_between_accepted_frames_and_final_tail_extend_the_correct_image() {
        let directory = tempfile::tempdir().unwrap();
        let geometry = FrameGeometry {
            width: 4,
            height: 3,
            format: PixelFormat::Rgba8,
        };
        let mut queue = Queue::new(
            directory.path(),
            Some(AnimationFormat::Apng),
            geometry,
            &Options::default(),
            Arc::new(Shared::default()),
        )
        .unwrap();
        for (start, color) in [(0, [255, 0, 0, 255]), (95, [0, 0, 255, 255])] {
            let tick = Tick {
                start: start * MS,
                end: (start + 20) * MS,
                missed: 0,
                pause: false,
                stop: false,
                boundary: None,
            };
            assert!(queue.reserve().unwrap());
            queue.submit(&mut color.repeat(12), &tick, true).unwrap();
        }
        let output = queue.finish(180).unwrap();
        let data = fs::read(output.path()).unwrap();
        let frames = PngDecoder::new(Cursor::new(data))
            .unwrap()
            .apng()
            .unwrap()
            .into_frames()
            .collect_frames()
            .unwrap();
        assert_eq!(frames.len(), 2);
        for (frame, expected) in frames.iter().zip([95, 85]) {
            let (num, den) = frame.delay().numer_denom_ms();
            assert_eq!(num, den * expected);
        }
    }
}
