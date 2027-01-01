//! Keep HDR APNG in full-resolution RGB16 PQ. Only HEVC requires P010.
use super::*;
use half::{
    f16,
    slice::{HalfBitsSliceExt, HalfFloatSliceExt},
};
use std::sync::OnceLock;

#[derive(Clone, Copy)]
pub(super) enum Frame<'a> {
    Rgb16(&'a [u8]),
    P010(&'a [u16]),
}

impl Frame<'_> {
    fn pixel(self, width: usize, area: usize, pos: usize) -> [f32; 3] {
        match self {
            Self::Rgb16(bytes) => {
                let data = &bytes[pos * 6..];
                [0, 2, 4].map(|i| f32::from(u16::from_be_bytes([data[i], data[i + 1]])) / 65535.)
            }
            Self::P010(samples) => rgb(samples, width, area, pos),
        }
    }

    pub(super) fn write_scrgb(self, info: Info, rgba: &mut [u16]) {
        // Preserve every RGB16 input code and allow negative scRGB components
        // after the gamut transform. Only PQ input values are range limited.
        static LINEAR: OnceLock<Vec<f32>> = OnceLock::new();
        let linear = LINEAR.get_or_init(|| {
            (0..=u16::MAX)
                .map(|i| decode(f64::from(i) / 65535.) * 125.)
                .collect()
        });
        let write = |out: &mut [f32], code: [usize; 3]| {
            let [r, g, b] = rec709(code.map(|i| linear[i]));
            out.copy_from_slice(&[r, g, b, 1.]);
        };
        let width = info.width as usize;
        let area = width * info.height as usize;
        // Convert in small SIMD-friendly batches without a second frame buffer.
        const BLOCK: usize = 128;
        let mut scratch = [0.; BLOCK * 4];
        for (y, row) in rgba.chunks_exact_mut(width * 4).enumerate() {
            for (n, dst) in row.chunks_mut(BLOCK * 4).enumerate() {
                let start = y * width + n * BLOCK;
                let values = &mut scratch[..dst.len()];
                match self {
                    Self::Rgb16(bytes) => {
                        let input = bytes[start * 6..].chunks_exact(6);
                        for (src, out) in input.zip(values.chunks_exact_mut(4)) {
                            write(
                                out,
                                [0, 2, 4]
                                    .map(|i| u16::from_be_bytes([src[i], src[i + 1]]) as usize),
                            );
                        }
                    }
                    Self::P010(samples) => {
                        let uv = area + y / 2 * width + n * BLOCK;
                        for (i, pair) in values.chunks_exact_mut(8).enumerate() {
                            let delta = chroma(samples, uv + i * 2);
                            for (j, out) in pair.chunks_exact_mut(4).enumerate() {
                                let luma = ((samples[start + i * 2 + j] >> 6) as f32 - 64.) / 876.;
                                write(
                                    out,
                                    delta.map(|v| {
                                        ((luma + v) * 65535. + 0.5).clamp(0., 65535.) as usize
                                    }),
                                );
                            }
                        }
                    }
                }
                dst.reinterpret_cast_mut::<f16>()
                    .convert_from_f32_slice(values);
            }
        }
    }
}

impl Clip {
    fn hdr_visible_size(&self, info: Info) -> (u32, u32) {
        (
            (info.width / self.divisor).max(1),
            (info.height / self.divisor).max(1),
        )
    }

    pub fn hdr_dimensions(&self, info: Info) -> (u32, u32) {
        let (w, h) = self.hdr_visible_size(info);
        if self.format == Format::Mp4 {
            (w.next_multiple_of(2), h.next_multiple_of(2))
        } else {
            (w, h)
        }
    }
}

fn pq(linear: f32) -> f32 {
    let p = linear.clamp(0., 1.).powf(2610. / 16384.);
    ((3424. + 2413. * 32. * p) / (4096. + 2392. * 32. * p)).powf(2523. / 32.)
}

fn decode(value: f64) -> f32 {
    let p = value.powf(32. / 2523.);
    ((p - 3424. / 4096.).max(0.) / (2413. / 128. - 2392. / 128. * p)).powf(16384. / 2610.) as f32
}

fn rgb(p010: &[u16], width: usize, area: usize, pos: usize) -> [f32; 3] {
    let index = area + (pos / width / 2) * width + (pos % width & !1);
    let y = ((p010[pos] >> 6) as f32 - 64.) / 876.;
    chroma(p010, index).map(|v| y + v)
}

fn chroma(p010: &[u16], index: usize) -> [f32; 3] {
    let cb = ((p010[index] >> 6) as f32 - 512.) / 896.;
    let cr = ((p010[index + 1] >> 6) as f32 - 512.) / 896.;
    [1.4746 * cr, -0.164553 * cb - 0.571353 * cr, 1.8814 * cb]
}

fn rec709([r, g, b]: [f32; 3]) -> [f32; 3] {
    [
        1.660491 * r - 0.587641 * g - 0.07285 * b,
        -0.12455 * r + 1.1329 * g - 0.00835 * b,
        -0.018151 * r - 0.100579 * g + 1.11873 * b,
    ]
}

pub(super) fn preview(raw: Frame<'_>, info: Info, rgba: &mut Vec<u8>) {
    static LINEAR: OnceLock<[f32; 4096]> = OnceLock::new();
    static SRGB: OnceLock<[u8; 4096]> = OnceLock::new();
    let linear =
        LINEAR.get_or_init(|| std::array::from_fn(|i| decode(i as f64 / 4095.) * 10000. / 203.));
    let srgb = SRGB.get_or_init(|| {
        std::array::from_fn(|i| {
            let x = i as f32 / 4095.;
            let v = if x <= 0.0031308 {
                12.92 * x
            } else {
                1.055 * x.powf(1. / 2.4) - 0.055
            };
            (v * 255. + 0.5) as u8
        })
    });
    let idx = |x: f32| (x * 4095. + 0.5).clamp(0., 4095.) as usize;
    let width = info.width as usize;
    let area = width * info.height as usize;
    rgba.resize(area * 4, 255);
    for (i, out) in rgba.chunks_exact_mut(4).enumerate() {
        let v = rec709(raw.pixel(width, area, i).map(|x| linear[idx(x)]));
        let peak = v[0].max(v[1]).max(v[2]);
        let scale = if peak > 0.75 {
            (1. - 0.0625 / (peak - 0.5)) / peak
        } else {
            1.
        };
        out[..3].copy_from_slice(&v.map(|x| srgb[idx(x * scale)]));
    }
}

fn overlay_rgb(pixel: &[u8]) -> [f32; 3] {
    let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(|x| {
        let v = f32::from(x) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    [
        0.627404 * r + 0.329283 * g + 0.043313 * b,
        0.069097 * r + 0.91954 * g + 0.011362 * b,
        0.016391 * r + 0.088013 * g + 0.895595 * b,
    ]
    .map(|v| pq(v * 203. / 10000.))
}

fn composite(base: [f32; 3], lo: &[u8], hi: &[u8]) -> [f32; 3] {
    let coverage = (1. - (f32::from(hi[1]) - f32::from(lo[1])) / 255.).min(1.);
    let fg = overlay_rgb(&[lo[0], lo[1], lo[2]].map(|c| (f32::from(c) / coverage + 0.5) as u8));
    std::array::from_fn(|i| {
        if hi[i] < lo[i] {
            1. - base[i]
        } else {
            fg[i] * coverage + (1. - coverage) * base[i]
        }
    })
}

#[derive(Default)]
struct Frames {
    black: Vec<u8>,
    white: Vec<u8>,
    edited: Vec<u16>,
    resized: Vec<u16>,
}

impl Frames {
    fn paint(&mut self, info: Info, paint: &mut Overlay<'_>, ms: u64) {
        let size = info.width as usize * info.height as usize * 4;
        self.black.resize(size, 0);
        self.white.resize(size, 255);
        for pixel in self.black.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[0, 0, 0, 255]);
        }
        self.white.fill(255);
        for layer in [&mut self.black, &mut self.white] {
            paint(layer, (info.width, info.height), ms);
        }
    }

    fn render_rgb16<'a>(
        &mut self,
        source: Frame<'a>,
        info: Info,
        out: (u32, u32),
        paint: Option<&mut Overlay<'_>>,
        ms: u64,
        buffer: &'a mut Vec<u8>,
    ) -> &'a [u8] {
        let same = (info.width, info.height) == out;
        if let Frame::Rgb16(data) = source {
            if same && paint.is_none() {
                return data;
            }
        }
        let needs_overlay = paint.is_some();
        if let Some(paint) = paint {
            self.paint(info, paint, ms);
        }
        let (width, height) = (info.width as usize, info.height as usize);
        let (w, h) = (out.0 as usize, out.1 as usize);
        let sample = |pos: usize| {
            let base = source.pixel(width, width * height, pos);
            if !needs_overlay {
                return base;
            }
            let lo = &self.black[pos * 4..][..3];
            let hi = &self.white[pos * 4..][..3];
            if lo == [0, 0, 0] && hi == [255, 255, 255] {
                base
            } else {
                composite(base, lo, hi)
            }
        };
        buffer.resize(w * h * 6, 0);
        for (i, pixel) in buffer.chunks_exact_mut(6).enumerate() {
            let value = if same {
                sample(i)
            } else {
                let (x, y) = (i % w, i / w);
                let mut sum = [0.; 3];
                let mut count = 0;
                for iy in y * height / h..(y + 1) * height / h {
                    for ix in x * width / w..(x + 1) * width / w {
                        let rgb = sample(iy * width + ix);
                        for c in 0..3 {
                            sum[c] += rgb[c];
                        }
                        count += 1;
                    }
                }
                sum.map(|v| v / count as f32)
            };
            for (channel, v) in pixel.chunks_exact_mut(2).zip(value) {
                channel.copy_from_slice(&((v * 65535.).round() as u16).to_be_bytes());
            }
        }
        buffer
    }

    fn render<'a>(
        &'a mut self,
        raw: &'a [u16],
        info: Info,
        out: (u32, u32),
        paint: Option<&mut Overlay<'_>>,
        ms: u64,
    ) -> &'a [u16] {
        let (width, height) = (info.width as usize, info.height as usize);
        let area = width * height;
        let mut src = raw;
        if let Some(paint) = paint {
            // Sampling the same effect over black and white preserves coverage,
            // including XOR cursors. Unaffected blocks stay bit-for-bit intact.
            self.paint(info, paint, ms);
            self.edited.clear();
            self.edited.extend_from_slice(raw);
            let (luma, chroma) = self.edited.split_at_mut(area);
            let mut changed = |p: usize| {
                let lo = &self.black[p * 4..][..3];
                let hi = &self.white[p * 4..][..3];
                if lo == [0, 0, 0] && hi == [255, 255, 255] {
                    return [0., 0.];
                }
                let base = Frame::P010(raw).pixel(width, area, p);
                let [r, g, b] = composite(base, lo, hi);
                let y = 0.2627 * r + 0.678 * g + 0.0593 * b;
                let old_y = ((raw[p] >> 6) as f32 - 64.) / 876.;
                luma[p] = ((64. + y.clamp(0., 1.) * 876.).round() as u16) << 6;
                [
                    (b - y - base[2] + old_y) / 1.8814,
                    (r - y - base[0] + old_y) / 1.4746,
                ]
            };
            for y in (0..height).step_by(2) {
                for x in (0..width).step_by(2) {
                    let base = y * width + x;
                    let deltas = [base, base + 1, base + width, base + width + 1].map(&mut changed);
                    let uv = area + y / 2 * width + x;
                    for c in 0..2 {
                        let delta = deltas.iter().map(|d| d[c]).sum::<f32>();
                        if delta != 0. {
                            chroma[uv + c - area] = (((raw[uv + c] >> 6) as f32 + 224. * delta)
                                .round()
                                .clamp(64., 960.)
                                as u16)
                                << 6;
                        }
                    }
                }
            }
            src = &self.edited;
        }
        if out == (info.width, info.height) {
            return src;
        }
        let (w, h) = (out.0 as usize, out.1 as usize);
        self.resized.resize(w * h * 3 / 2, 0);
        // Average luma and the interleaved chroma channels independently.
        for (offset, dest, step) in [(0, 0, 1), (area, w * h, 2)] {
            for y in 0..h / step {
                for x in 0..w / step {
                    let mut sum = [0u64; 2];
                    let mut count = 0;
                    for iy in y * height / h..(y + 1) * height / h {
                        for ix in x * width / w..(x + 1) * width / w {
                            for c in 0..step {
                                sum[c] += u64::from(src[offset + iy * width + ix * step + c] >> 6);
                            }
                            count += 1;
                        }
                    }
                    for c in 0..step {
                        self.resized[dest + y * w + x * step + c] =
                            (((sum[c] + count / 2) / count) as u16) << 6;
                    }
                }
            }
        }
        &self.resized
    }
}

fn from_png(bytes: &[u8], w: usize, h: usize, out: &mut Vec<u16>) {
    let stride = w.next_multiple_of(2);
    let area = stride * h.next_multiple_of(2);
    let frame = Frame::Rgb16(bytes);
    out.resize(area * 3 / 2, 0);
    for y in (0..h).step_by(2) {
        let bottom = (y + 1).min(h - 1) * w;
        for x in (0..w).step_by(2) {
            // Duplicate the outermost sample in the last chroma block.
            let right = (x + 1).min(w - 1);
            let src = [y * w + x, y * w + right, bottom + x, bottom + right];
            let start = y * stride + x;
            let dst = [start, start + 1, start + stride, start + stride + 1];
            let mut chroma = [0.; 2];
            for (input, pos) in src.into_iter().zip(dst) {
                let [r, g, b] = frame.pixel(w, w * h, input);
                let luma = 0.2627 * r + 0.678 * g + 0.0593 * b;
                out[pos] = ((64. + 876. * luma).round() as u16) << 6;
                chroma[0] += (b - luma) / 1.8814;
                chroma[1] += (r - luma) / 1.4746;
            }
            for c in 0..2 {
                out[area + y / 2 * stride + x + c] =
                    ((512. + chroma[c] * 224.).round() as u16) << 6;
            }
        }
    }
}

pub(super) fn export(
    mut input: Reader,
    path: &Path,
    output: &Path,
    clip: &Clip,
    mut overlay: Option<&mut Overlay<'_>>,
    mut progress: impl FnMut(f32) -> bool,
) -> Result<()> {
    let info = input.info;
    let video = clip.format == Format::Mp4;
    ensure!(!video || cfg!(windows), tr!(hdr_mp4_encoding_unavailable));
    ensure!(
        video || clip.format == Format::Apng,
        tr!(hdr_animation_requires_16bit_apng)
    );
    let visible = clip.hdr_visible_size(info);
    let out = clip.hdr_dimensions(info);
    let tracks = if clip.audio { info.tracks } else { 0 };
    let rate = u64::from(clip.speed);
    let (length, boundaries) = input.export_timing(clip, overlay.is_some());
    let mut pcm = (0..tracks)
        .map(|i| Pcm::open(path, i, clip.start_ms))
        .collect::<Result<Vec<_>>>()?;
    let mut movie = None;
    let mut temporary = None;
    let mut animation = None;
    if video {
        movie = Some(Mp4Writer::create_tracks_with_quality(
            output,
            VideoProfile {
                container: VideoContainer::Mp4,
                codec: VideoCodec::Hevc,
                audio: (tracks > 0).then_some(AudioCodec::Aac),
                width: out.0,
                height: out.1,
                fps: clip.fps,
            },
            tracks,
            clip.quality,
        )?);
    } else {
        let file = temporary.insert(tempfile::NamedTempFile::new_in(output.parent().unwrap())?);
        let mut encoder = png::Encoder::new(file, out.0, out.1);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Sixteen);
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Sub);
        encoder.set_animated(boundaries.len().try_into()?, 0)?;
        let mut writer = encoder.write_header()?;
        writer.write_chunk(png::chunk::cICP, &[9, 16, 0, 1])?;
        animation = Some(writer);
    }
    let mut rendered = Frames::default();
    let mut bytes = Vec::new();
    let mut converted = Vec::new();
    let mut samples = Vec::new();
    let mut start = 0;
    for end in boundaries {
        ensure!(progress(start as f32 / length as f32), tr!(export_canceled));
        let at = clip.start_ms * MS + start * rate / 10;
        input.advance(at)?;
        let raw = input.decoder.hdr_frame().unwrap();
        if let Some(writer) = &mut movie {
            let data = match raw {
                Frame::P010(samples) => {
                    rendered.render(samples, info, out, overlay.as_deref_mut(), at / MS)
                }
                Frame::Rgb16(_) => {
                    let pixels = rendered.render_rgb16(
                        raw,
                        info,
                        visible,
                        overlay.as_deref_mut(),
                        at / MS,
                        &mut bytes,
                    );
                    from_png(
                        pixels,
                        visible.0 as usize,
                        visible.1 as usize,
                        &mut converted,
                    );
                    &converted
                }
            };
            #[cfg(windows)]
            writer.write_p010(start, end, data)?;
            #[cfg(not(windows))]
            let _ = data;
            let sample = |ns: u64| (u128::from(ns) * 48000 / u128::from(SECOND)) as u64;
            let n = sample(start);
            samples.resize((sample(end) - n) as usize * 2, 0.);
            for (index, track) in pcm.iter_mut().enumerate() {
                track.fill(
                    (clip.start_ms * 480 + n * rate) as i64,
                    &mut samples,
                    f32::from(clip.volumes[index]) / 100.,
                    clip.speed,
                )?;
                if !samples.is_empty() {
                    writer.write_audio_track(index, &samples)?;
                }
            }
        } else if let Some(writer) = &mut animation {
            let pixels =
                rendered.render_rgb16(raw, info, out, overlay.as_deref_mut(), at / MS, &mut bytes);
            writer.set_frame_delay(((end / MS - start / MS) as u16).max(1), 1000)?;
            writer.write_image_data(pixels)?;
        }
        start = end;
    }
    ensure!(progress(1.), tr!(export_canceled));
    if let Some(writer) = movie {
        ensure!(
            pcm.iter().all(|t| t.heard),
            tr!(trim_audio_track_decode_failed)
        );
        writer.finish()?;
    }
    if let Some(writer) = animation.take() {
        writer.finish()?;
    }
    drop(animation);
    if let Some(file) = temporary {
        file.persist_noclobber(output)?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn pq_animation_round_trip_preserves_highlights_and_frame_times() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("source.hdr.png");
    let clip = Clip {
        start_ms: 0,
        end_ms: 100,
        format: Format::Apng,
        fps: 20,
        divisor: 1,
        quality: 100,
        audio: false,
        volumes: vec![],
        speed: 10,
    };
    let movie = Clip {
        format: Format::Mp4,
        ..clip.clone()
    };
    for (w, h) in [(4, 2), (3, 2), (4, 3), (3, 3), (1, 1)] {
        let mut encoder = png::Encoder::new(std::fs::File::create(&path)?, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Sixteen);
        encoder.set_animated(2, 0)?;
        let mut writer = encoder.write_header()?;
        writer.write_chunk(png::chunk::cICP, &[9, 16, 0, 1])?;
        let count = (w * h) as usize;
        let mut pixels = vec![0; count * 6];
        writer.set_frame_delay(50, 1000)?;
        writer.write_image_data(&pixels)?;
        let light = ((800. - 64.) / 876. * 65535.0f32).round() as u16;
        for channel in pixels.chunks_exact_mut(2) {
            channel.copy_from_slice(&light.to_be_bytes());
        }
        if count > 2 {
            pixels[6..12].copy_from_slice(&31841u16.to_be_bytes().repeat(3));
        }
        pixels[(count - 1) * 6..].copy_from_slice(&[255, 255, 35, 52, 69, 103]);
        writer.write_image_data(&pixels)?;
        writer.finish()?;
        let mut reader = Reader::open(&path)?;
        assert!(reader.is_hdr());
        assert_eq!(reader.info.duration_ms, 100);
        assert_eq!((reader.info.width, reader.info.height), (w, h));
        let preview = reader.frame_at(50)?;
        assert_eq!(preview.len(), count * 4);
        assert!(preview[(count - 1) * 4] > 230);
        let mut rgba = Vec::new();
        assert!(reader.read_hdr_at(50, &mut rgba)?);
        assert_eq!(rgba.len(), count * 4);
        if count > 2 {
            // Neutral 80 cd/m² in PQ maps to one linear scRGB unit.
            assert_eq!(&rgba[4..8], &[f16::ONE.to_bits(); 4]);
        }
        let last = &rgba[(count - 1) * 4..];
        assert!(f16::from_bits(last[0]).to_f32() > 200.);
        assert!(f16::from_bits(last[1]).to_f32() < 0.);
        assert_eq!(last[3], f16::ONE.to_bits());
        assert!(!reader.read_hdr_at(99, &mut rgba)?);
        let Some(Frame::Rgb16(raw)) = reader.decoder.hdr_frame() else {
            panic!("Expected RGB16 PQ pixels");
        };
        assert_eq!(raw, pixels);
        let mut p010 = Vec::new();
        from_png(raw, w as usize, h as usize, &mut p010);
        let (stride, rows) = movie.hdr_dimensions(reader.info);
        assert_eq!(
            (stride, rows),
            (w.next_multiple_of(2), h.next_multiple_of(2))
        );
        assert_eq!(p010.len(), (stride * rows * 3 / 2) as usize);
        if count > 1 {
            assert_eq!(p010[0], 800 << 6);
        }
        for y in h - 1..rows {
            for x in w - 1..stride {
                assert_eq!(
                    p010[(y * stride + x) as usize],
                    p010[((h - 1) * stride + w - 1) as usize]
                );
            }
        }
        assert_eq!(reader.frame_at(0)?[0], 0);
        assert!(reader.read_hdr_at(0, &mut rgba)?);
        assert_eq!(&rgba[..4], &[0, 0, 0, f16::ONE.to_bits()]);
        let output = dir.path().join(format!("export-{w}x{h}.hdr.png"));
        export_with_overlay(
            &path,
            &output,
            &clip,
            Some(&mut |rgba, _, _| rgba[..4].fill(255)),
            |_| true,
        )?;
        let mut rendered = Reader::open(&output)?;
        assert!(rendered.is_hdr());
        assert_eq!((rendered.info.width, rendered.info.height), (w, h));
        assert_eq!(
            rendered.animation_frame_ends().unwrap().as_ref(),
            &[50, 100]
        );
        let preview = rendered.frame_at(0)?;
        assert!(preview[0] > 220);
        assert!(preview[4..]
            .chunks_exact(4)
            .all(|pixel| pixel == [0, 0, 0, 255]));
        rendered.advance(50 * MS)?;
        let Some(Frame::Rgb16(raw)) = rendered.decoder.hdr_frame() else {
            panic!("Expected RGB16 PQ pixels");
        };
        assert_eq!(&raw[6..], &pixels[6..]);
    }
    Ok(())
}
