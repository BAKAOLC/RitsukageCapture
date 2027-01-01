//! Streaming encoders. Only one full source image is kept between writes. A frame
//! is committed once its duration and the next GIF disposal mode are known.
mod apng;
mod gif;
mod palette;
mod webp;

use crate::{copy_rect, diff_rect, encoder_error, AnimationFormat, CodecError, DiffRect};
pub use apng::HdrAnimationWriter;
use ritsukage_frame_core::{FrameGeometry, PixelFormat};
use std::io::{BufWriter, Seek, Write};
use std::sync::Arc;

pub struct AnimationWriter<W: Write + Seek> {
    geometry: FrameGeometry,
    encoder: Encoder<BufWriter<W>>,
    pending: Arc<Vec<u8>>,
    changed: DiffRect,
    duration: u64,
    scratch: Vec<u8>,
}

enum Encoder<W: Write + Seek> {
    Gif(gif::Writer<W>),
    Apng(apng::Writer<W>),
    WebP(webp::Writer<W>),
}

impl<W: Write + Seek> AnimationWriter<W> {
    /// The output must start at the beginning of an empty seekable stream. Zero
    /// loops means infinite playback. WebP quality 100 selects lossless encoding.
    pub fn new(
        output: W,
        format: AnimationFormat,
        geometry: FrameGeometry,
        loops: u16,
        quality: u8,
    ) -> Result<Self, CodecError> {
        if geometry
            .byte_len()
            .map_err(|_| CodecError::InvalidDimensions)?
            == 0
        {
            return Err(CodecError::InvalidDimensions);
        }
        let quality = quality.min(100);
        let output = BufWriter::with_capacity(64 * 1024, output);
        let encoder = match format {
            AnimationFormat::Gif => {
                Encoder::Gif(gif::Writer::new(output, geometry, loops, quality)?)
            }
            AnimationFormat::Apng => Encoder::Apng(apng::Writer::new(output, geometry, loops)?),
            AnimationFormat::WebP => {
                Encoder::WebP(webp::Writer::new(output, geometry, loops, quality)?)
            }
        };
        Ok(Self {
            geometry,
            encoder,
            pending: Arc::default(),
            changed: DiffRect::default(),
            duration: 0,
            scratch: vec![],
        })
    }

    /// Identical consecutive captures extend the pending frame without taking up
    /// additional space on disk or in memory.
    pub fn write(&mut self, pixels: &[u8], delay_ms: u64) -> Result<(), CodecError> {
        self.push_slice(pixels, delay_ms, true)
    }

    /// Exchange the incoming frame for a reusable buffer. Identical frames
    /// only advance the clock, leaving the incoming allocation with the caller.
    pub fn write_shared(
        &mut self,
        pixels: &mut Arc<Vec<u8>>,
        delay_ms: u64,
    ) -> Result<(), CodecError> {
        if self.advance(pixels, delay_ms, true)? {
            std::mem::swap(&mut self.pending, pixels);
        }
        Ok(())
    }

    /// Account for elapsed capture time without re-reading the same pixels.
    pub fn extend_pending(&mut self, delay_ms: u64) {
        self.duration = self.duration.saturating_add(delay_ms);
    }

    /// For editing, keep the frame boundaries even when two images are identical.
    pub fn write_distinct(&mut self, pixels: &[u8], delay_ms: u64) -> Result<(), CodecError> {
        self.push_slice(pixels, delay_ms, false)
    }

    fn push_slice(
        &mut self,
        pixels: &[u8],
        delay_ms: u64,
        coalesce: bool,
    ) -> Result<(), CodecError> {
        if self.advance(pixels, delay_ms, coalesce)? {
            let pending = Arc::make_mut(&mut self.pending);
            pending.clear();
            pending.extend_from_slice(pixels);
        }
        Ok(())
    }

    fn advance(
        &mut self,
        pixels: &[u8],
        delay_ms: u64,
        coalesce: bool,
    ) -> Result<bool, CodecError> {
        let prev = (!self.pending.is_empty()).then_some(self.pending.as_slice());
        let mut changed = diff_rect(prev, pixels, self.geometry)?;
        if changed.width == 0 {
            if coalesce {
                self.duration = self.duration.saturating_add(delay_ms);
                return Ok(false);
            }
            changed.width = 1;
            changed.height = 1;
        }
        if !self.pending.is_empty() {
            // An unchanged transparent border (e.g. rounded window corners)
            // already has the right alpha on the canvas. Only the changed
            // region can require clearing an opaque pixel to transparent.
            let clear =
                matches!(self.encoder, Encoder::Gif(_)) && self.has_transparency(pixels, changed);
            self.flush_frame(clear)?;
            if clear {
                changed = self.full_rect();
            }
        }
        self.changed = changed;
        self.duration = delay_ms.max(1);
        Ok(true)
    }

    fn has_transparency(&self, pixels: &[u8], rect: DiffRect) -> bool {
        let stride = self.geometry.width as usize * 4;
        let first = rect.top as usize * stride;
        let rows = &pixels[first..first + rect.height as usize * stride];
        let left = rect.left as usize * 4;
        let right = left + rect.width as usize * 4;
        rows.chunks_exact(stride)
            .any(|row| row[left..right].chunks_exact(4).any(|p| p[3] == 0))
    }

    fn full_rect(&self) -> DiffRect {
        DiffRect {
            width: self.geometry.width,
            height: self.geometry.height,
            ..Default::default()
        }
    }

    fn flush_frame(&mut self, clear: bool) -> Result<(), CodecError> {
        let mut rect = if clear {
            self.full_rect()
        } else {
            self.changed
        };
        if matches!(self.encoder, Encoder::WebP(_)) {
            // ANMF offsets are encoded in units of two pixels.
            rect.width += rect.left & 1;
            rect.height += rect.top & 1;
            rect.left &= !1;
            rect.top &= !1;
        }
        let data =
            if self.geometry.format == PixelFormat::Rgba8 && rect.width == self.geometry.width {
                // Complete rows are already packed, including a full-width strip
                // with an unchanged toolbar above or taskbar below it.
                let stride = rect.width as usize * 4;
                let start = rect.top as usize * stride;
                &self.pending[start..start + rect.height as usize * stride]
            } else {
                let packed = if rect == self.full_rect() {
                    Arc::make_mut(&mut self.pending)
                } else {
                    copy_rect(&self.pending, self.geometry, rect, &mut self.scratch);
                    &mut self.scratch
                };
                if self.geometry.format == PixelFormat::Bgra8 {
                    for p in packed.chunks_exact_mut(4) {
                        p.swap(0, 2);
                    }
                }
                packed.as_slice()
            };
        match &mut self.encoder {
            Encoder::Gif(w) => w.write(rect, data, self.duration, clear),
            Encoder::Apng(w) => w.write(rect, data, self.duration),
            Encoder::WebP(w) => w.write(rect, data, self.duration),
        }
    }

    /// Flush the final frame and patch APNG frame counts or the WebP RIFF length.
    pub fn finish(mut self) -> Result<W, CodecError> {
        if self.pending.is_empty() {
            return Err(CodecError::EmptyAnimation);
        }
        self.flush_frame(false)?;
        let output = match self.encoder {
            Encoder::Gif(w) => w.finish()?,
            Encoder::Apng(w) => w.finish()?,
            Encoder::WebP(w) => w.finish()?,
        };
        output.into_inner().map_err(encoder_error)
    }
}
