//! Full-range Rec.2020/PQ PNG. The working canvas is straight linear scRGB,
//! so APNG blending happens before either the highlight curve or 8-bit quantization.
use crate::{CodecError, ToneMapper};
use half::f16;
use image::{
    metadata::LoopCount, AnimationDecoder, Delay, Frame, Frames, ImageError, ImageFormat,
    ImageReader, ImageResult, RgbaImage,
};
use png::{BlendOp, DisposeOp, FrameControl, Reader};
use std::{
    fs::File,
    io::{BufRead, BufReader, Cursor, Seek},
    num::NonZeroU32,
    path::Path,
    sync::LazyLock,
};

/// Linear scRGB at 80 cd/m² per unit. RGB is interleaved little-endian FP16.
/// Fully opaque images omit the straight 8-bit alpha plane.
pub struct HdrPng {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    pub alpha: Option<Vec<u8>>,
}

pub fn open_hdr_png(path: &Path) -> Result<Option<HdrPng>, CodecError> {
    let file = File::open(path).map_err(|e| CodecError::Decoder(e.to_string()))?;
    read_static(BufReader::new(file)).map_err(|e| CodecError::Decoder(e.to_string()))
}

pub fn decode_hdr_png(bytes: &[u8]) -> Result<Option<HdrPng>, CodecError> {
    read_static(Cursor::new(bytes)).map_err(|e| CodecError::Decoder(e.to_string()))
}

fn read_static(input: impl BufRead + Seek) -> ImageResult<Option<HdrPng>> {
    let Some(mut decoder) = HdrPngDecoder::try_new(input)? else {
        return Ok(None);
    };
    if decoder.reader.info().animation_control.is_some() {
        return Ok(None);
    }
    let (width, height) = decoder.dimensions();
    let count = width as usize * height as usize;
    let mut rgb = Vec::with_capacity(count * 6);
    let mut alpha = None;
    read_pixels(&mut decoder.reader, |x, y, [r, g, b, a]| {
        rgb.extend_from_slice([r, g, b].map(u16::to_le_bytes).as_flattened());
        let a = alpha_byte(a);
        if a != 255 {
            alpha.get_or_insert_with(|| vec![255; count])[y * width as usize + x] = a;
        }
    })?;
    Ok(Some(HdrPng {
        width,
        height,
        rgb,
        alpha,
    }))
}

/// Still images and editor overlays use the first displayed frame, not a
/// separate APNG poster. Leave ordinary images on the standard decoder.
pub fn read_editing_image(mut input: impl BufRead + Seek) -> ImageResult<RgbaImage> {
    if let Some(mut decoder) = HdrPngDecoder::try_new(&mut input)? {
        return Ok(decoder.frame(0)?.into_buffer());
    }
    input.rewind()?;
    Ok(ImageReader::new(input)
        .with_guessed_format()?
        .decode()?
        .into_rgba8())
}

type Pixel = [u16; 4];

pub struct HdrPngDecoder<R: BufRead + Seek> {
    reader: Reader<R>,
    frames: u32,
    canvas: Vec<Pixel>,
}

fn png_error(e: png::DecodingError) -> ImageError {
    ImageError::Decoding(image::error::DecodingError::new(ImageFormat::Png.into(), e))
}

impl<R: BufRead + Seek> HdrPngDecoder<R> {
    /// Probe only the PNG header. A non-PQ source is left for the normal decoder.
    pub fn try_new(mut input: R) -> ImageResult<Option<Self>> {
        if !input.fill_buf()?.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Ok(None);
        }
        let mut decoder = png::Decoder::new(input);
        decoder.set_ignore_text_chunk(true);
        decoder.set_ignore_iccp_chunk(true);
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
        let reader = decoder.read_info().map_err(png_error)?;
        let info = reader.info();
        if !info.coding_independent_code_points.is_some_and(|c| {
            c.color_primaries == 9
                && c.transfer_function == 16
                && c.matrix_coefficients == 0
                && c.is_video_full_range_image
        }) {
            return Ok(None);
        }
        if u64::from(info.width) * u64::from(info.height) > 128 * 1024 * 1024 {
            return Err(png_error(png::DecodingError::LimitsExceeded));
        }
        let frames = info.animation_control.map_or(1, |a| a.num_frames);
        Ok(Some(Self {
            reader,
            frames,
            canvas: Vec::new(),
        }))
    }

    pub fn dimensions(&self) -> (u32, u32) {
        self.reader.info().size()
    }

    fn frame(&mut self, index: u32) -> ImageResult<Frame> {
        let (width, height) = self.dimensions();
        let info = self.reader.info();
        let control =
            if index != 0 || (info.animation_control.is_some() && info.frame_control.is_none()) {
                // No fcTL before IDAT means this is a separate poster.
                *self.reader.next_frame_info().map_err(png_error)?
            } else {
                info.frame_control.unwrap_or(FrameControl {
                    width,
                    height,
                    delay_num: 100,
                    delay_den: 1000,
                    ..Default::default()
                })
            };
        let w = width as usize;
        let mut output = RgbaImage::new(width, height);
        let pixels = output.as_chunks_mut::<4>().0;
        let mapper = ToneMapper::new(1., true);
        let preview = |[r, g, b, a]: Pixel| {
            let [r, g, b] = mapper.rgb([r, g, b]);
            [r, g, b, alpha_byte(a)]
        };
        // A partial frame inherits only the area outside its rectangle. For
        // PREVIOUS we can leave the old canvas intact instead of cloning it.
        if index != 0 && (control.width != width || control.height != height) {
            let top = control.y_offset as usize;
            let left = control.x_offset as usize;
            for (y, (src, dst)) in self
                .canvas
                .chunks_exact(w)
                .zip(pixels.chunks_exact_mut(w))
                .enumerate()
            {
                let (start, end) = if (top..top + control.height as usize).contains(&y) {
                    (left, left + control.width as usize)
                } else {
                    (w, w)
                };
                for x in (0..start).chain(end..w) {
                    dst[x] = preview(src[x]);
                }
            }
        }
        let offset = control.y_offset as usize * w + control.x_offset as usize;
        let canvas = &mut self.canvas;
        read_pixels(&mut self.reader, |x, y, mut front| {
            let pos = offset + y * w + x;
            if !canvas.is_empty() {
                if control.blend_op == BlendOp::Over {
                    front = over(front, canvas[pos]);
                }
                match control.dispose_op {
                    DisposeOp::None => canvas[pos] = front,
                    DisposeOp::Background => canvas[pos] = [0; 4],
                    DisposeOp::Previous => {}
                }
            }
            pixels[pos] = preview(front);
        })?;
        let denominator = if control.delay_den == 0 {
            100
        } else {
            control.delay_den
        };
        let delay = (f64::from(control.delay_num) * 1000. / f64::from(denominator))
            .round_ties_even()
            .max(1.) as u32;
        Ok(Frame::from_parts(
            output,
            0,
            0,
            Delay::from_numer_denom_ms(delay, 1),
        ))
    }
}

impl<'a, R: BufRead + Seek + 'a> AnimationDecoder<'a> for HdrPngDecoder<R> {
    fn into_frames(mut self) -> Frames<'a> {
        if self.frames > 1 {
            let (w, h) = self.dimensions();
            self.canvas.resize(w as usize * h as usize, [0; 4]);
        }
        Frames::new(Box::new((0..self.frames).map(move |i| self.frame(i))))
    }

    fn loop_count(&self) -> LoopCount {
        self.reader
            .info()
            .animation_control
            .and_then(|a| NonZeroU32::new(a.num_plays))
            .map_or(LoopCount::Infinite, LoopCount::Finite)
    }
}

fn alpha_byte(bits: u16) -> u8 {
    (f16::from_bits(bits).to_f32() * 255. + 0.5) as u8
}

fn over(front: Pixel, back: Pixel) -> Pixel {
    if front[3] == 0 {
        return if back[3] == 0 { [0; 4] } else { back };
    }
    if front[3] == f16::ONE.to_bits() || back[3] == 0 {
        return front;
    }
    let a = front.map(|s| f16::from_bits(s).to_f32());
    let b = back.map(|s| f16::from_bits(s).to_f32());
    let remaining = b[3] * (1. - a[3]);
    let alpha = a[3] + remaining;
    let mut pixel = [0; 4];
    for c in 0..3 {
        pixel[c] = f16::from_f32((a[c] * a[3] + b[c] * remaining) / alpha).to_bits();
    }
    pixel[3] = f16::from_f32(alpha).to_bits();
    pixel
}

// ST 2084 absolute luminance, with 10,000 cd/m² represented by 125 scRGB units.
static PQ: LazyLock<Vec<f64>> = LazyLock::new(|| {
    (0..=u16::MAX)
        .map(|code| {
            let p = (f64::from(code) / 65535.).powf(32. / 2523.);
            125. * ((p - 3424. / 4096.).max(0.) / (2413. / 128. - 2392. / 128. * p))
                .powf(16384. / 2610.)
        })
        .collect()
});

fn read_pixels<R: BufRead + Seek>(
    reader: &mut Reader<R>,
    mut sink: impl FnMut(usize, usize, Pixel),
) -> ImageResult<()> {
    let (color, depth) = reader.output_color_type();
    let channel_bytes = if depth == png::BitDepth::Sixteen {
        2
    } else {
        1
    };
    let channels = color.samples();
    let pq = &*PQ;
    let mut previous = None;
    let mut linear = [0; 3];
    let mut row = |y: usize, data: &[u8]| {
        for (x, sample) in data.chunks_exact(channel_bytes * channels).enumerate() {
            let read = |i: usize| {
                if channel_bytes == 1 {
                    u16::from(sample[i]) * 257
                } else {
                    u16::from_be_bytes([sample[i * 2], sample[i * 2 + 1]])
                }
            };
            let rgb = if channels == 2 {
                [read(0); 3]
            } else {
                [read(0), read(1), read(2)]
            };
            if previous != Some(rgb) {
                let [r, g, b] = rgb.map(|v| pq[v as usize]);
                linear = [
                    1.6604910021 * r - 0.5876411388 * g - 0.0728498633 * b,
                    -0.1245504745 * r + 1.1328998971 * g - 0.0083494226 * b,
                    -0.0181507634 * r - 0.1005788980 * g + 1.1187296614 * b,
                ]
                .map(|v| f16::from_f64(v).to_bits());
                previous = Some(rgb);
            }
            let a = read(channels - 1);
            let alpha = if a == u16::MAX {
                f16::ONE
            } else {
                f16::from_f32(f32::from(a) / 65535.)
            };
            sink(x, y, [linear[0], linear[1], linear[2], alpha.to_bits()]);
        }
    };
    if reader.info().interlaced {
        // Adam7 writes passes into the full canvas stride even for APNG subframes.
        let stride = reader
            .output_line_size(reader.info().width)
            .ok_or_else(|| png_error(png::DecodingError::LimitsExceeded))?;
        let mut buffer = vec![
            0;
            reader
                .output_buffer_size()
                .ok_or_else(|| png_error(png::DecodingError::LimitsExceeded))?
        ];
        let frame = reader.next_frame(&mut buffer).map_err(png_error)?;
        for (y, data) in buffer
            .chunks_exact(stride)
            .take(frame.height as usize)
            .enumerate()
        {
            row(y, &data[..frame.line_size]);
        }
    } else {
        let mut y = 0;
        while let Some(line) = reader.next_row().map_err(png_error)? {
            row(y, line.data());
            y += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(samples: &[u16]) -> Vec<u8> {
        samples.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    fn writer(output: &mut Vec<u8>, frames: u32) -> png::Writer<&mut Vec<u8>> {
        let mut encoder = png::Encoder::new(output, 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Sixteen);
        if frames != 0 {
            encoder.set_animated(frames, 3).unwrap();
            encoder.set_sep_def_img(true).unwrap();
        }
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_chunk(png::chunk::cICP, &[9, 16, 0, 1])
            .unwrap();
        writer
    }

    #[test]
    fn absolute_white_and_wide_gamut_survive_import_before_tone_mapping() {
        let mut bytes = Vec::new();
        let mut png = writer(&mut bytes, 0);
        // 100 nits in 16-bit PQ code is 33297. The second pixel is Rec.2020 green.
        png.write_image_data(&encoded(&[33297, 33297, 33297, 32768, 0, 33297, 0, 65535]))
            .unwrap();
        png.finish().unwrap();
        let hdr = decode_hdr_png(&bytes).unwrap().unwrap();
        let raw = hdr
            .rgb
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| f16::from_le_bytes(*b).to_f32())
            .collect::<Vec<_>>();
        assert_eq!(&raw[..3], &[1.25; 3]);
        assert!(raw[3] < 0. && raw[4] > 1.25 && raw[5] < 0.);
        assert_eq!(hdr.alpha.unwrap(), [128, 255]);
        let preview = read_editing_image(Cursor::new(bytes)).unwrap();
        assert_eq!(preview.get_pixel(0, 0).0, [245, 245, 245, 128]);
    }

    #[test]
    fn apng_skips_poster_and_composites_linear_light_before_disposal() {
        let mut bytes = Vec::new();
        let mut png = writer(&mut bytes, 4);
        png.write_image_data(&[255; 16]).unwrap();
        png.set_frame_delay(1, 16).unwrap();
        png.write_image_data(&encoded(&[0, 0, 0, 65535].repeat(2)))
            .unwrap();
        png.set_frame_dimension(1, 1).unwrap();
        png.set_blend_op(BlendOp::Over).unwrap();
        png.set_dispose_op(DisposeOp::Previous).unwrap();
        png.write_image_data(&encoded(&[31841, 31841, 31841, 32768]))
            .unwrap();
        png.set_frame_position(1, 0).unwrap();
        png.set_blend_op(BlendOp::Source).unwrap();
        png.set_dispose_op(DisposeOp::Background).unwrap();
        png.write_image_data(&encoded(&[31841, 31841, 31841, 65535]))
            .unwrap();
        png.set_frame_position(0, 0).unwrap();
        png.write_image_data(&encoded(&[33297, 33297, 33297, 65535]))
            .unwrap();
        png.finish().unwrap();
        assert!(decode_hdr_png(&bytes).unwrap().is_none());
        let decoder = HdrPngDecoder::try_new(Cursor::new(bytes)).unwrap().unwrap();
        assert!(matches!(decoder.loop_count(),LoopCount::Finite(n) if n.get()==3));
        let frames = decoder.into_frames().collect_frames().unwrap();
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0].delay().numer_denom_ms(), (62, 1));
        assert_eq!(frames[0].buffer().get_pixel(0, 0).0, [0, 0, 0, 255]);
        // Half of 80 nits over black gives 40 nits in the linear canvas.
        assert_eq!(frames[1].buffer().get_pixel(0, 0).0, [188, 188, 188, 255]);
        assert_eq!(frames[2].buffer().get_pixel(0, 0).0, [0, 0, 0, 255]);
        assert_eq!(frames[2].buffer().get_pixel(1, 0).0, [240, 240, 240, 255]);
        assert_eq!(frames[3].buffer().get_pixel(1, 0).0, [0; 4]);
    }
}
