use crate::{encoder_error, CodecError, DiffRect};
use image::EncodableLayout;
use ritsukage_frame_core::FrameGeometry;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};

// png::Writer consumes its output on finish. Retain a second handle so the
// final acTL and its CRC can be patched without buffering the animation.
struct Output<W>(Arc<Mutex<W>>);
impl<W: Write> Write for Output<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.lock().unwrap().flush()
    }
}

pub(super) struct Writer<W: Write> {
    encoder: png::Writer<Output<W>>,
    output: Arc<Mutex<W>>,
    control: png::AnimationControl,
}

impl<W: Write + Seek> Writer<W> {
    pub fn new(output: W, geometry: FrameGeometry, loops: u16) -> Result<Self, CodecError> {
        Self::with_format(output, geometry.width, geometry.height, loops, false)
    }

    fn with_format(
        output: W,
        width: u32,
        height: u32,
        loops: u16,
        hdr: bool,
    ) -> Result<Self, CodecError> {
        let output = Arc::new(Mutex::new(output));
        let mut encoder = png::Encoder::new(Output(output.clone()), width, height);
        encoder.set_compression(png::Compression::Fast);
        if hdr {
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Sixteen);
            encoder.set_filter(png::Filter::Sub);
        } else {
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
        }
        encoder
            .set_animated(u32::MAX, loops.into())
            .map_err(encoder_error)?;
        let mut encoder = encoder.write_header().map_err(encoder_error)?;
        if hdr {
            encoder
                .write_chunk(png::chunk::cICP, &[9, 16, 0, 1])
                .map_err(encoder_error)?;
        }
        Ok(Self {
            encoder,
            output,
            control: png::AnimationControl {
                num_frames: 0,
                num_plays: loops.into(),
            },
        })
    }

    pub fn write(&mut self, rect: DiffRect, pixels: &[u8], ms: u64) -> Result<(), CodecError> {
        self.encoder.reset_frame_position().map_err(encoder_error)?;
        self.encoder
            .set_frame_dimension(rect.width, rect.height)
            .map_err(encoder_error)?;
        self.encoder
            .set_frame_position(rect.left, rect.top)
            .map_err(encoder_error)?;
        self.write_pixels(pixels, ms)
    }

    fn write_pixels(&mut self, pixels: &[u8], mut ms: u64) -> Result<(), CodecError> {
        while ms > 0 {
            let part = ms.min(u16::MAX.into());
            self.encoder
                .set_frame_delay(part as u16, 1000)
                .map_err(encoder_error)?;
            self.encoder
                .write_image_data(pixels)
                .map_err(encoder_error)?;
            self.control.num_frames += 1;
            ms -= part;
        }
        Ok(())
    }

    pub fn finish(self) -> Result<W, CodecError> {
        self.encoder.finish().map_err(encoder_error)?;
        let mut output = Arc::into_inner(self.output).unwrap().into_inner().unwrap();
        // acTL follows the signature and IHDR. Any cICP is written after acTL.
        output
            .seek(SeekFrom::Start(8 + 25))
            .map_err(encoder_error)?;
        self.control.encode(&mut output).map_err(encoder_error)?;
        output.seek(SeekFrom::End(0)).map_err(encoder_error)?;
        Ok(output)
    }
}

/// A full-frame, infinitely repeating BT.2020/PQ APNG recorder.
pub struct HdrAnimationWriter<W: Write + Seek> {
    writer: Writer<BufWriter<W>>,
    frame_bytes: usize,
    pending: Vec<u16>,
    start_ms: u64,
}

impl<W: Write + Seek> HdrAnimationWriter<W> {
    /// The output must start at the beginning of an empty seekable stream.
    pub fn new(output: W, width: u32, height: u32) -> Result<Self, CodecError> {
        let frame_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(6))
            .filter(|n| *n != 0)
            .ok_or(CodecError::InvalidDimensions)?;
        let output = BufWriter::with_capacity(64 * 1024, output);
        Ok(Self {
            writer: Writer::with_format(output, width, height, 0, true)?,
            frame_bytes,
            pending: Vec::new(),
            start_ms: 0,
        })
    }

    /// Supply tightly packed, native-endian RGB16 samples in increasing timestamp order.
    pub fn push(&mut self, rgb: &[u16], start_ms: u64) -> Result<(), CodecError> {
        let actual = std::mem::size_of_val(rgb);
        if actual != self.frame_bytes {
            return Err(CodecError::InvalidFrameLength {
                expected: self.frame_bytes,
                actual,
            });
        }
        if self.pending == rgb {
            return Ok(());
        }
        if !self.pending.is_empty() && start_ms > self.start_ms {
            self.flush_frame(start_ms - self.start_ms)?;
        }
        self.pending.clear();
        self.pending.extend_from_slice(rgb);
        self.start_ms = start_ms;
        Ok(())
    }

    fn flush_frame(&mut self, ms: u64) -> Result<(), CodecError> {
        // Native order allows a bulk equality comparison. Convert in place only
        // when the pending pixels are about to be replaced or discarded.
        for sample in &mut self.pending {
            *sample = sample.to_be();
        }
        self.writer.write_pixels(self.pending.as_bytes(), ms)
    }

    pub fn finish(mut self, end_ms: u64) -> Result<W, CodecError> {
        if self.pending.is_empty() {
            return Err(CodecError::EmptyAnimation);
        }
        self.flush_frame(end_ms.saturating_sub(self.start_ms).max(1))?;
        self.writer.finish()?.into_inner().map_err(encoder_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn hdr_apng_preserves_odd_rgb16_frames_and_splits_long_holds() {
        let first = [0x0123, 0x4567, 0x89ab, 0, 0xffff, 20, 31841, 31841, 31841];
        let mut next = first;
        next[8] += 1;
        let mut writer = HdrAnimationWriter::new(Cursor::new(Vec::new()), 3, 1).unwrap();
        writer.push(&first, 10).unwrap();
        writer.push(&first, 22).unwrap();
        writer.push(&next, 65_583).unwrap();
        writer.push(&next, 65_600).unwrap();
        let mut output = writer.finish(65_603).unwrap();
        output.rewind().unwrap();
        let mut reader = png::Decoder::new(output).read_info().unwrap();
        let info = reader.info();
        assert_eq!(info.animation_control.unwrap().num_frames, 3);
        let color = info.coding_independent_code_points.unwrap();
        assert_eq!(
            (
                color.color_primaries,
                color.transfer_function,
                color.matrix_coefficients
            ),
            (9, 16, 0)
        );
        assert!(color.is_video_full_range_image);
        assert_eq!(
            reader.output_color_type(),
            (png::ColorType::Rgb, png::BitDepth::Sixteen)
        );
        for (pixels, delay) in [(first, u16::MAX), (first, 38), (next, 20)] {
            let mut bytes = [0; 18];
            let frame = reader.next_frame(&mut bytes).unwrap();
            assert_eq!((frame.width, frame.height), (3, 1));
            let control = reader.info().frame_control.unwrap();
            assert_eq!((control.delay_num, control.delay_den), (delay, 1000));
            assert_eq!(
                (control.blend_op, control.dispose_op),
                (png::BlendOp::Source, png::DisposeOp::None)
            );
            assert_eq!(
                bytes.as_slice(),
                pixels.map(u16::to_be_bytes).as_flattened()
            );
        }
    }
}
