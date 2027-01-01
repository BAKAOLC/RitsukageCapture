//! Index APNG timing without expanding every frame into an editor document.
//! Recorder files update a single RGBA canvas; general APNGs use the editor's
//! compositor for blending, disposal, interlacing and colour conversion.
use crate::Info;
use anyhow::{ensure, Context, Result};
use image::{codecs::png::PngDecoder, AnimationDecoder};
use png::{BitDepth, BlendOp, ColorType, DisposeOp};
use ritsukage_locale::tr;
use std::{
    fs::File,
    io::{BufReader, Seek},
    path::Path,
    sync::Arc,
};

type Stream = png::Reader<BufReader<File>>;

enum Decoder {
    Recorder(Box<Stream>),
    Composited(image::Frames<'static>),
}

pub(super) struct Animation {
    file: File,
    decoder: Decoder,
    pub ends: Arc<[u64]>,
    resets: Vec<usize>,
    next: usize,
    pub rgb16: Option<Vec<u8>>,
}

impl Decoder {
    fn open(file: &mut File, recorder: bool) -> Result<Self> {
        file.rewind()?;
        let stream = BufReader::new(file.try_clone()?);
        Ok(if recorder {
            Self::Recorder(Box::new(png::Decoder::new(stream).read_info()?))
        } else {
            Self::Composited(PngDecoder::new(stream)?.apng()?.into_frames())
        })
    }
}

impl Animation {
    pub fn open(path: &Path) -> Result<(Self, Info)> {
        let mut file = File::open(path)?;
        let mut index = png::Decoder::new(BufReader::new(&mut file)).read_info()?;
        let header = index.info();
        let (width, height) = header.size();
        ensure!(
            u64::from(width) * u64::from(height) <= 64 * 1024 * 1024,
            tr!(animation_dimensions_too_large)
        );
        let count = header
            .animation_control
            .context(tr!(not_an_apng_animation))?
            .num_frames;
        let first = header.frame_control;
        let hdr = header
            .coding_independent_code_points
            .is_some_and(|c| c.transfer_function == 16);
        if hdr {
            ensure!(
                header
                    .coding_independent_code_points
                    .is_some_and(|c| c.color_primaries == 9)
                    && first.is_some()
                    && header.color_type == ColorType::Rgb
                    && header.bit_depth == BitDepth::Sixteen
                    && !header.interlaced,
                tr!(hdr_animation_unsupported_pixel_format)
            );
        }
        let mut recorder = first.is_some()
            && header.color_type == ColorType::Rgba
            && header.bit_depth == BitDepth::Eight
            && !header.interlaced;
        let mut ends = Vec::new();
        let mut resets = Vec::new();
        let mut duration_ms = 0;
        let mut shortest = u64::MAX;
        for n in 0..count {
            let control = match (n, first) {
                (0, Some(first)) => first,
                _ => *index.next_frame_info()?,
            };
            recorder &=
                control.blend_op == BlendOp::Source && control.dispose_op == DisposeOp::None;
            if hdr {
                ensure!(
                    control.width == width
                        && control.height == height
                        && control.dispose_op == DisposeOp::None,
                    tr!(hdr_animation_partial_frames_unsupported)
                );
                resets.push(n as usize);
            }
            if recorder && (control.width, control.height) == (width, height) {
                resets.push(n as usize);
            }
            let den = if control.delay_den == 0 {
                100
            } else {
                u64::from(control.delay_den)
            };
            let ms = ((u64::from(control.delay_num) * 1000 + den / 2) / den).max(1);
            // The final delay ends at the stop command, not a sampling tick.
            if n + 1 < count {
                shortest = shortest.min(ms);
            }
            duration_ms += ms;
            ends.push(duration_ms);
        }
        drop(index);
        // A capture coalesces unchanged frames. Estimate the nominal rate from
        // the fastest intervals, averaging adjacent millisecond rounding.
        let fps = if count <= 1 {
            24
        } else {
            let mut previous = 0;
            let (mut elapsed, mut samples) = (0, 0);
            for &end in &ends[..ends.len() - 1] {
                let delay = end - previous;
                if delay <= shortest + 1 {
                    elapsed += delay;
                    samples += 1;
                }
                previous = end;
            }
            ((1000 * samples + elapsed / 2) / elapsed).clamp(1, 100) as u32
        };
        let info = Info {
            width,
            height,
            fps,
            duration_ms,
            tracks: 0,
        };
        let decoder = Decoder::open(&mut file, recorder || hdr)?;
        Ok((
            Self {
                file,
                decoder,
                ends: ends.into(),
                resets,
                next: 0,
                rgb16: hdr.then(Vec::new),
            },
            info,
        ))
    }

    pub fn frame_at(&mut self, ms: u64, canvas: &mut Vec<u8>) -> Result<bool> {
        let wanted = self
            .ends
            .partition_point(|&end| end <= ms)
            .min(self.ends.len() - 1);
        if self.next == wanted + 1 {
            return Ok(false);
        }
        if self.next > wanted {
            self.decoder =
                Decoder::open(&mut self.file, matches!(self.decoder, Decoder::Recorder(_)))?;
            self.next = 0;
        }
        match &mut self.decoder {
            Decoder::Recorder(reader) => {
                let bytes = if self.rgb16.is_some() { 6 } else { 4 };
                let stride = reader.info().width as usize * bytes;
                let height = reader.info().height as usize;
                let target = if let Some(rgb16) = &mut self.rgb16 {
                    canvas.clear();
                    rgb16
                } else {
                    canvas
                };
                target.resize(stride * height, 0);
                // A complete replacement makes all older patches irrelevant.
                let reset = self.resets.partition_point(|&index| index <= wanted);
                let first = self.resets[..reset].last().copied().unwrap_or(0);
                while self.next <= wanted {
                    let control = if self.next == 0 {
                        reader.info().frame_control.unwrap()
                    } else {
                        *reader.next_frame_info()?
                    };
                    if self.next >= first {
                        if control.width as usize * bytes == stride
                            && control.height as usize == height
                        {
                            reader.next_frame(target)?;
                        } else {
                            let mut offset = control.y_offset as usize * stride
                                + control.x_offset as usize * bytes;
                            while let Some(row) = reader.next_row()? {
                                target[offset..offset + row.data().len()]
                                    .copy_from_slice(row.data());
                                offset += stride;
                            }
                        }
                    }
                    self.next += 1;
                }
            }
            Decoder::Composited(frames) => {
                let frame = frames
                    .nth(wanted - self.next)
                    .context(tr!(missing_animation_frame))??;
                *canvas = frame.into_buffer().into_raw();
                self.next = wanted + 1;
            }
        }
        Ok(true)
    }
}
