use anyhow::{ensure, Result};
use half::f16;
use ritsukage_image_codecs::open_hdr_png;
use ritsukage_locale::tr;
use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek},
    path::Path,
};

/// Straight RGBA16F in linear scRGB, with 1.0 representing 80 cd/m².
type Still = (u32, u32, Vec<u16>);

pub(super) fn open(path: &Path) -> Result<Option<Still>> {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exr"))
    {
        let mut input = BufReader::new(File::open(path)?);
        if !input.fill_buf()?.starts_with(&20_000_630_u32.to_le_bytes()) {
            return Ok(None);
        }
        input.consume(4);
        return exr(input).map(Some);
    }
    // The shared PQ decoder rejects acTL, even for single-frame APNG files.
    let Some(image) = open_hdr_png(path)? else {
        return Ok(None);
    };
    let mut pixels = Vec::with_capacity(image.width as usize * image.height as usize * 4);
    for (i, &[r0, r1, g0, g1, b0, b1]) in image.rgb.as_chunks::<6>().0.iter().enumerate() {
        let alpha = image
            .alpha
            .as_ref()
            .map_or(f16::ONE, |plane| f16::from_f32(f32::from(plane[i]) / 255.));
        pixels.extend([
            u16::from_le_bytes([r0, r1]),
            u16::from_le_bytes([g0, g1]),
            u16::from_le_bytes([b0, b1]),
            alpha.to_bits(),
        ]);
    }
    Ok(Some((image.width, image.height, pixels)))
}

fn bytes<const N: usize>(input: &mut impl Read) -> std::io::Result<[u8; N]> {
    let mut value = [0; N];
    input.read_exact(&mut value)?;
    Ok(value)
}

fn name(input: &mut impl BufRead) -> Result<Vec<u8>> {
    let mut value = Vec::new();
    input.take(32).read_until(0, &mut value)?;
    ensure!(value.pop() == Some(0), tr!(invalid_exr_header));
    Ok(value)
}

/// Both screenshot writers use single-part, uncompressed, ascending scanlines.
/// Read one row at a time, undoing EXR's associated alpha before compositing.
fn exr(mut input: BufReader<File>) -> Result<Still> {
    let unsupported = tr!(script_exr_format_required);
    ensure!(u32::from_le_bytes(bytes(&mut input)?) == 2, unsupported);
    let mut channels = 0;
    let mut uncompressed = false;
    let mut bounds = None;
    let mut white = 80.;
    loop {
        let key = name(&mut input)?;
        if key.is_empty() {
            break;
        }
        let kind = name(&mut input)?;
        let size = u32::from_le_bytes(bytes(&mut input)?);
        match (key.as_slice(), kind.as_slice(), size) {
            (b"channels", b"chlist", 55 | 73) => {
                channels = (size as usize - 1) / 18;
                for &expected in &b"ABGR"[4 - channels..] {
                    let channel = bytes::<18>(&mut input)?;
                    ensure!(
                        channel[..2] == [expected, 0]
                            && channel[2..6] == 1_u32.to_le_bytes()
                            && channel[10..14] == 1_u32.to_le_bytes()
                            && channel[14..18] == 1_u32.to_le_bytes(),
                        unsupported
                    );
                }
                ensure!(bytes::<1>(&mut input)? == [0], unsupported);
            }
            (b"compression", b"compression", 1) => {
                uncompressed = bytes::<1>(&mut input)? == [0];
            }
            (b"dataWindow", b"box2i", 16) => {
                let mut coords = [0; 4];
                for c in &mut coords {
                    *c = i32::from_le_bytes(bytes(&mut input)?);
                }
                bounds = Some(coords);
            }
            (b"whiteLuminance", b"float", 4) => white = f32::from_le_bytes(bytes(&mut input)?),
            (b"chromaticities", b"chromaticities", 32) => {
                for expected in [0.64, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290] {
                    let actual = f32::from_le_bytes(bytes(&mut input)?);
                    ensure!((actual - expected).abs() < 0.0001, unsupported);
                }
            }
            _ => input.seek_relative(i64::from(size))?,
        }
    }
    ensure!(
        uncompressed && channels != 0 && white.is_finite() && white > 0.,
        unsupported
    );
    let [x0, y0, x1, y1] = bounds.ok_or_else(|| anyhow::anyhow!(unsupported))?;
    let w = i64::from(x1) - i64::from(x0) + 1;
    let h = i64::from(y1) - i64::from(y0) + 1;
    ensure!(h > 0 && w > 0 && w <= 128 * 1024 * 1024 / h, unsupported);
    let row_bytes = w * channels as i64 * 2;
    let invalid = tr!(invalid_exr_scanlines);
    ensure!(
        input.stream_position()? + (h * (row_bytes + 16)) as u64
            <= input.get_ref().metadata()?.len(),
        invalid
    );
    input.seek_relative(h * 8)?;
    let mut row = vec![0; row_bytes as usize];
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    let scale = white / 80.;
    for y in y0..=y1 {
        ensure!(
            i32::from_le_bytes(bytes(&mut input)?) == y
                && i64::from(u32::from_le_bytes(bytes(&mut input)?)) == row_bytes,
            invalid
        );
        input.read_exact(&mut row)?;
        let samples = row.as_chunks::<2>().0;
        for x in 0..w as usize {
            let sample =
                |i: usize| f16::from_le_bytes(samples[(channels - 1 - i) * w as usize + x]);
            let alpha = if channels == 4 { sample(3) } else { f16::ONE };
            if alpha == f16::ONE && scale == 1. {
                pixels.extend([sample(0), sample(1), sample(2), alpha].map(f16::to_bits));
                continue;
            }
            if alpha <= f16::ZERO {
                pixels.extend([0; 4]);
                continue;
            }
            let factor = scale / alpha.to_f32();
            let straight = |i| f16::from_f32(sample(i).to_f32() * factor).to_bits();
            pixels.extend([straight(0), straight(1), straight(2), alpha.to_bits()]);
        }
    }
    Ok((w as u32, h as u32, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn screenshots_reopen_in_absolute_linear_light_with_straight_alpha() -> Result<()> {
        use ritsukage_recording::{desktop::HdrImage, write_hdr_exr, write_hdr_png};

        let raw = [-0.25, 1., 4., 2., 2., 2.]
            .map(|v| f16::from_f32(v).to_le_bytes())
            .as_flattened()
            .repeat(2);
        let image = HdrImage::new(2, 2, raw, 203.);
        let mask = [128, 255, 0, 64];
        let dir = tempfile::tempdir()?;
        for exr in [false, true] {
            let path = dir.path().join(if exr { "layer.exr" } else { "layer.png" });
            let file = File::create(&path)?;
            if exr {
                write_hdr_exr(&image, Some(&mask), file)?;
            } else {
                write_hdr_png(&image, Some(&mask), file)?;
            }
            let (w, h, rgba) = open(&path)?.unwrap();
            assert_eq!((w, h), (2, 2));
            let value = |i: usize| f16::from_bits(rgba[i]).to_f32();
            for (i, v) in [-0.25, 1., 4., 2., 2., 2.].into_iter().enumerate() {
                assert!((value(i + i / 3) - v * 203. / 80.).abs() < 0.01);
            }
            for (i, opacity) in mask.into_iter().enumerate() {
                assert!((value(4 * i + 3) - f32::from(opacity) / 255.).abs() < 0.001);
            }
            if exr {
                assert_eq!(rgba[8..12], [0; 4]);
            }
            assert!((value(12) - 2. * 203. / 80.).abs() < 0.01);
        }
        Ok(())
    }

    #[test]
    fn hdr_animation_and_sdr_still_are_left_for_their_decoders() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("layer.png");
        let mut animation =
            ritsukage_image_codecs::HdrAnimationWriter::new(File::create(&path)?, 1, 1)?;
        animation.push(&[32768; 3], 0)?;
        animation.finish(100)?;
        assert!(open(&path)?.is_none());
        image::RgbaImage::new(1, 1).save(&path)?;
        assert!(open(&path)?.is_none());
        Ok(())
    }
}
