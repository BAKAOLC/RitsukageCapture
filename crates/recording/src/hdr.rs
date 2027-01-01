use super::{desktop, extension, save_with};
use anyhow::{ensure, Result};
use ritsukage_locale::tr;
use std::{io::Write, path::Path};

/// Windows also supports a native window including its transparency.
pub fn screenshot_hdr(target: desktop::Target, path: &Path) -> Result<()> {
    require_png(path)?;
    let (image, alpha) = target.snapshot_hdr_with_alpha()?;
    save_with(path, |out| write_png(&image, alpha.as_deref(), out))
}

/// Save a frozen scRGB frame without taking a second screenshot.
pub fn save_hdr_png(image: &desktop::HdrImage, path: &Path) -> Result<()> {
    save_hdr_masked_png(image, None, path)
}

/// Save the frozen scRGB pixels with the editor's straight alpha mask.
pub fn save_hdr_masked_png(
    image: &desktop::HdrImage,
    alpha: Option<&[u8]>,
    path: &Path,
) -> Result<()> {
    require_png(path)?;
    save_with(path, |out| write_png(image, alpha, out))
}

fn require_png(path: &Path) -> Result<()> {
    ensure!(extension(path) == "png", tr!(hdr_screenshot_requires_png));
    Ok(())
}

/// Single-part OpenEXR with half-float scRGB scanlines and associated alpha.
pub fn write_exr(
    image: &desktop::HdrImage,
    alpha: Option<&[u8]>,
    mut out: impl Write,
) -> Result<()> {
    use half::f16;
    let (w, h) = (image.width(), image.height());
    if let Some(mask) = alpha {
        ensure!(
            mask.len() == w as usize * h as usize,
            tr!(hdr_mask_size_mismatch)
        );
    }
    // Channel descriptors, attribute lengths and scanline offsets are little-endian.
    let mut header = Vec::new();
    header.extend(20_000_630_u32.to_le_bytes());
    header.extend(2_u32.to_le_bytes());
    let mut attribute = |name: &str, kind: &str, payload: &[u8]| {
        header.extend_from_slice(name.as_bytes());
        header.push(0);
        header.extend_from_slice(kind.as_bytes());
        header.push(0);
        header.extend((payload.len() as u32).to_le_bytes());
        header.extend_from_slice(payload);
    };
    let mut channels = Vec::new();
    for name in *b"ABGR" {
        channels.extend([name, 0]);
        for field in [1_u32, 0, 1, 1] {
            channels.extend(field.to_le_bytes());
        }
    }
    channels.push(0);
    attribute("channels", "chlist", &channels);
    attribute("compression", "compression", &[0]);
    let bounds = [0, 0, w - 1, h - 1].map(u32::to_le_bytes);
    attribute("dataWindow", "box2i", bounds.as_flattened());
    attribute("displayWindow", "box2i", bounds.as_flattened());
    attribute("lineOrder", "lineOrder", &[0]);
    attribute("pixelAspectRatio", "float", &1_f32.to_le_bytes());
    attribute("screenWindowCenter", "v2f", &[0; 8]);
    attribute("screenWindowWidth", "float", &1_f32.to_le_bytes());
    let primaries = [0.64, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290].map(f32::to_le_bytes);
    attribute("chromaticities", "chromaticities", primaries.as_flattened());
    attribute(
        "whiteLuminance",
        "float",
        &image.reference_white_nits().to_le_bytes(),
    );
    header.push(0);
    out.write_all(&header)?;
    let first = header.len() as u64 + u64::from(h) * 8;
    let bytes = w * 8;
    for y in 0..h {
        let address = first + u64::from(y) * (u64::from(bytes) + 8);
        out.write_all(&address.to_le_bytes())?;
    }
    let width = w as usize;
    let mut row = vec![[0u8; 2]; width * 4];
    for (y, src) in image.as_bytes().chunks_exact(width * 6).enumerate() {
        for (x, pixel) in src.as_chunks::<6>().0.iter().enumerate() {
            let opacity = alpha.map_or(255, |a| a[y * width + x]);
            let a = f16::from_f32(f32::from(opacity) / 255.);
            row[x] = a.to_le_bytes();
            for (i, channel) in pixel.as_chunks::<2>().0.iter().enumerate() {
                row[(3 - i) * width + x] = if opacity == 255 {
                    *channel
                } else {
                    (f16::from_le_bytes(*channel) * a).to_le_bytes()
                };
            }
        }
        out.write_all(&(y as u32).to_le_bytes())?;
        out.write_all(&bytes.to_le_bytes())?;
        out.write_all(row.as_flattened())?;
    }
    Ok(())
}

// ST 2084 inverse EOTF. Input is relative to 10,000 cd/m².
fn pq(linear: f64) -> u16 {
    let v = linear.clamp(0., 1.).powf(2610. / 16384.);
    let code = ((3424. / 4096. + 2413. / 128. * v) / (1. + 2392. / 128. * v)).powf(2523. / 32.);
    (code * 65535.).round_ties_even() as u16
}

fn encode_pixel(rgb: [f32; 3], scale: f64) -> [u8; 8] {
    // Convert linear Rec.709 to Rec.2020 before clipping. Negative scRGB
    // components can describe in-gamut Rec.2020 colors.
    let [r, g, b] = rgb.map(|v| if v.is_finite() { f64::from(v) } else { 0. });
    let [r0, r1] =
        pq((0.6274038959 * r + 0.3292830384 * g + 0.0433130657 * b) * scale).to_be_bytes();
    let [g0, g1] =
        pq((0.0690972894 * r + 0.9195403951 * g + 0.0113623156 * b) * scale).to_be_bytes();
    let [b0, b1] =
        pq((0.0163914389 * r + 0.0880133079 * g + 0.8955952532 * b) * scale).to_be_bytes();
    [r0, r1, g0, g1, b0, b1, 255, 255]
}

pub fn write_png(image: &desktop::HdrImage, alpha: Option<&[u8]>, out: impl Write) -> Result<()> {
    let width = image.width() as usize;
    if let Some(alpha) = alpha {
        ensure!(
            alpha.len() == width * image.height() as usize,
            tr!(hdr_mask_size_mismatch)
        );
    }
    write_png_rows(
        (image.width(), image.height()),
        image.reference_white_nits(),
        out,
        |send| {
            image
                .as_bytes()
                .chunks_exact(width * 6)
                .enumerate()
                .try_for_each(|(y, row)| {
                    send(row, alpha.map(|mask| &mask[y * width..(y + 1) * width]))
                })
        },
    )
}

/// Encode linear RGB16F scanlines without building a full-size HDR image.
/// Horizontal scrolling captures can supply temporary, transposed rows.
pub fn write_png_rows(
    (width, height): (u32, u32),
    reference_white_nits: f32,
    out: impl Write,
    visit: impl FnOnce(
        &mut dyn FnMut(&[u8], Option<&[u8]>) -> std::io::Result<()>,
    ) -> std::io::Result<()>,
) -> Result<()> {
    let mut encoder = png::Encoder::new(out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Sixteen);
    encoder.set_compression(png::Compression::Balanced);
    encoder.set_filter(png::Filter::Sub);
    let mut writer = encoder.write_header()?;
    // BT.2020 primaries, PQ transfer, identity RGB matrix, full range.
    writer.write_chunk(png::chunk::cICP, &[9, 16, 0, 1])?;
    let mut stream = writer.stream_writer_with_size(64 * 1024)?;
    // Windows scRGB uses 80 nits per unit. ScreenCaptureKit supplies 203.
    let scale = f64::from(reference_white_nits) / 10000.;
    let mut row = vec![[0u8; 8]; width as usize];
    let mut above = Vec::<[u8; 6]>::with_capacity(width as usize);
    let mut y = 0;
    let mut previous_mask = false;
    visit(&mut |raw, alpha| {
        if raw.len() != width as usize * 6
            || alpha.is_some_and(|a| a.len() != width as usize)
            || y >= height as usize
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                tr!(invalid_hdr_scanline_size),
            ));
        }
        let samples = raw.as_chunks::<6>().0;
        for (x, pixel) in samples.iter().enumerate() {
            // Reuse exact conversions in flat desktop areas. Until this
            // position is updated, row[x] still holds the preceding row.
            if above.get(x) == Some(pixel) {
                continue;
            }
            row[x] = if x != 0 && samples[x - 1] == *pixel {
                row[x - 1]
            } else {
                let [a, b, c, d, e, f] = *pixel;
                let rgb = [[a, b], [c, d], [e, f]].map(|v| half::f16::from_le_bytes(v).to_f32());
                encode_pixel(rgb, scale)
            };
        }
        if let Some(alpha) = alpha {
            for (pixel, &a) in row.iter_mut().zip(alpha) {
                pixel[6] = a;
                pixel[7] = a;
            }
        } else if previous_mask {
            for pixel in &mut row {
                pixel[6..].fill(255);
            }
        }
        previous_mask = alpha.is_some();
        stream.write_all(row.as_flattened())?;
        above.clear();
        above.extend_from_slice(samples);
        y += 1;
        Ok(())
    })?;
    stream.finish()?;
    writer.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn exr_rows_keep_half_float_highlights_and_associate_alpha() {
        let samples = [0x4400_u16, 0x3c00, 0xc000]
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        let image = desktop::HdrImage::new(1, 2, samples.repeat(2), 80.);
        let mut out = Vec::new();
        write_exr(&image, Some(&[255, 0]), &mut out).unwrap();
        assert_eq!(&out[..4], &20_000_630_u32.to_le_bytes());
        let first = out.len() - 32;
        assert_eq!(&out[first - 16..first - 8], &(first as u64).to_le_bytes());
        assert_eq!(&out[first - 8..first], &((first + 16) as u64).to_le_bytes());
        let expected = [0x3c00_u16, 0xc000, 0x3c00, 0x4400].map(u16::to_le_bytes);
        assert_eq!(&out[first + 8..first + 16], expected.as_flattened());
        for channel in out[first + 24..].as_chunks::<2>().0 {
            assert_eq!(half::f16::from_le_bytes(*channel).to_f32(), 0.);
        }
    }

    #[test]
    fn pq_uses_absolute_luminance_and_preserves_wide_gamut() {
        // ST 2084 reference levels, normalized to a 16-bit full-range code.
        for (nits, code) in [
            (0., 0.),
            (100., 0.50807842),
            (1000., 0.75182710),
            (10000., 1.),
        ] {
            assert!((f64::from(pq(nits / 10000.)) / 65535. - code).abs() < 0.5 / 65535.);
        }
        let wide = encode_pixel([-0.3, 1., 0.], 0.008);
        let clipped = encode_pixel([0., 1., 0.], 0.008);
        assert!(wide[0..2] < clipped[0..2]);
        assert_ne!(encode_pixel([1.; 3], 0.008), encode_pixel([1.; 3], 0.0203));
    }

    #[test]
    fn png_is_full_range_bt2020_pq_rgba16() {
        // Half floats: black, white, and a highlight at 4x reference white.
        let raw = [0u16, 0x3c00, 0x3c00, 0, 0x4400, 0x4400]
            .into_iter()
            .flat_map(|v| v.to_le_bytes().repeat(3))
            .collect();
        let image = desktop::HdrImage::new(3, 2, raw, 80.);
        let mut png = Vec::new();
        let alpha = [255, 0, 128, 32, 255, 255];
        write_png(&image, Some(&alpha), &mut png).unwrap();
        let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
        let cicp = reader.info().coding_independent_code_points.unwrap();
        assert_eq!(cicp.color_primaries, 9);
        assert_eq!(cicp.transfer_function, 16);
        assert_eq!(cicp.matrix_coefficients, 0);
        assert!(cicp.is_video_full_range_image);
        let mut data = [0; 48];
        let info = reader.next_frame(&mut data).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(info.bit_depth, png::BitDepth::Sixteen);
        for ((pixel, value), a) in data
            .chunks_exact(8)
            .zip([0., 1., 1., 0., 4., 4.])
            .zip(alpha)
        {
            let mut expected = encode_pixel([value; 3], 0.008);
            expected[6..].fill(a);
            assert_eq!(pixel, expected);
        }
    }
}
