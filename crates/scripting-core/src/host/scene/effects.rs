use super::*;
use ritsukage_animation_editor::PixelEffectKind;
use std::ops::Range;

type Pixel = [f32; 4];
const WHITE: f32 = 203. / 80.;

pub(super) fn apply(
    pixels: &mut [[f32; 4]],
    width: usize,
    height: usize,
    effect: PixelEffect,
) -> Result<()> {
    let left = effect.x as usize;
    let top = effect.y as usize;
    let right = width.min(effect.x.saturating_add(effect.width) as usize);
    let bottom = height.min(effect.y.saturating_add(effect.height) as usize);
    if effect.amount == 0. || left >= right || top >= bottom {
        return Ok(());
    }
    let rows = &mut pixels[top * width..bottom * width];
    let area = left..right;
    match effect.kind {
        PixelEffectKind::Blur => return blur(rows, width, area, effect),
        PixelEffectKind::Mosaic => mosaic(rows, width, area, effect),
        PixelEffectKind::Fill => {
            let color = premultiply(linear_sdr(effect.color.to_le_bytes()));
            paint(rows, width, area, color, effect.amount);
        }
        PixelEffectKind::Grayscale => {
            for row in rows.chunks_exact_mut(width) {
                for pixel in &mut row[area.clone()] {
                    let [r, g, b, a] = *pixel;
                    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    let mapped = |v| v * (1. - effect.amount) + luma * effect.amount;
                    *pixel = if a > 0. {
                        [mapped(r), mapped(g), mapped(b), a]
                    } else {
                        [0.; 4]
                    };
                }
            }
        }
        PixelEffectKind::Invert | PixelEffectKind::BrightnessContrast => {
            // The source is straight linear scRGB. Keep signed, above-white
            // values until the final display or output transfer function.
            let (gain, bias) = if effect.kind == PixelEffectKind::Invert {
                (-1., WHITE)
            } else {
                (
                    effect.contrast,
                    WHITE * (0.5 * (1. - effect.contrast) + effect.brightness),
                )
            };
            let gain = 1. + effect.amount * (gain - 1.);
            let bias = effect.amount * bias;
            for row in rows.chunks_exact_mut(width) {
                for pixel in &mut row[area.clone()] {
                    let [r, g, b, a] = *pixel;
                    *pixel = if a > 0. {
                        [r * gain + bias, g * gain + bias, b * gain + bias, a]
                    } else {
                        [0.; 4]
                    };
                }
            }
        }
    }
    Ok(())
}

fn premultiply([r, g, b, a]: Pixel) -> Pixel {
    [r * a, g * a, b * a, a]
}

// Blend in premultiplied space. The weight includes the reciprocal area of
// the sample window, while the destination stores straight alpha.
fn mix(pixel: &mut Pixel, sum: Pixel, keep: f32, weight: f32) {
    let old = pixel[3] * keep;
    let alpha = old + sum[3] * weight;
    if alpha <= 0. {
        *pixel = [0.; 4];
        return;
    }
    let inverse = alpha.recip();
    for c in 0..3 {
        pixel[c] = (pixel[c] * old + sum[c] * weight) * inverse;
    }
    pixel[3] = alpha.min(1.);
}

fn add(total: &mut Pixel, color: Pixel) {
    for c in 0..4 {
        total[c] += color[c];
    }
}

fn subtract(total: &mut Pixel, color: Pixel) {
    for c in 0..4 {
        total[c] -= color[c];
    }
}

fn paint(rows: &mut [Pixel], stride: usize, area: Range<usize>, color: Pixel, amount: f32) {
    if amount == 1. {
        let mut straight = [0.; 4];
        mix(&mut straight, color, 0., 1.);
        for row in rows.chunks_exact_mut(stride) {
            row[area.clone()].fill(straight);
        }
    } else {
        for row in rows.chunks_exact_mut(stride) {
            for pixel in &mut row[area.clone()] {
                mix(pixel, color, 1. - amount, amount);
            }
        }
    }
}

fn mosaic(pixels: &mut [Pixel], stride: usize, area: Range<usize>, effect: PixelEffect) {
    let size = effect.block_size as usize;
    let height = pixels.len() / stride;
    for top in (0..height).step_by(size) {
        let bottom = (top + size).min(height);
        let rows = &mut pixels[top * stride..bottom * stride];
        for left in area.clone().step_by(size) {
            let right = (left + size).min(area.end);
            let mut sum = [0.; 4];
            for row in rows.chunks_exact(stride) {
                for &pixel in &row[left..right] {
                    add(&mut sum, premultiply(pixel));
                }
            }
            let count = ((bottom - top) * (right - left)) as f32;
            paint(
                rows,
                stride,
                left..right,
                sum.map(|v| v / count),
                effect.amount,
            );
        }
    }
}

fn blur(
    pixels: &mut [Pixel],
    stride: usize,
    area: Range<usize>,
    effect: PixelEffect,
) -> Result<()> {
    let width = area.len();
    let height = pixels.len() / stride;
    let radius = effect.radius as usize;
    let span = radius + 1;
    let row = |y: usize| y * stride + area.start..y * stride + area.end;
    // An overwritten row is needed only until it leaves the vertical window.
    // Rows near the bottom never leave it, so they need no saved copy.
    let saved = |y: usize| (y % span) * width..(y % span + 1) * width;
    let len = width * (1 + span.min(height.saturating_sub(span)));
    let mut scratch = Vec::new();
    scratch
        .try_reserve_exact(len)
        .map_err(|_| fail(tr!(script_hdr_blur_out_of_memory)))?;
    scratch.resize(len, [0.; 4]);
    let (columns, history) = scratch.split_at_mut(width);
    for y in 0..height.min(span) {
        for (column, &pixel) in columns.iter_mut().zip(&pixels[row(y)]) {
            add(column, premultiply(pixel));
        }
    }
    for y in 0..height {
        let count_y = (y + span).min(height) - y.saturating_sub(radius);
        let mut sum = [0.; 4];
        for &column in &columns[..width.min(span)] {
            add(&mut sum, column);
        }
        let target = &mut pixels[row(y)];
        if y + span < height {
            history[saved(y)].copy_from_slice(target);
        }
        for (x, pixel) in target.iter_mut().enumerate() {
            let count_x = (x + span).min(width) - x.saturating_sub(radius);
            let weight = effect.amount / (count_y * count_x) as f32;
            mix(pixel, sum, 1. - effect.amount, weight);
            if x >= radius {
                subtract(&mut sum, columns[x - radius]);
            }
            if x + span < width {
                add(&mut sum, columns[x + span]);
            }
        }
        if y + 1 == height {
            break;
        }
        if y >= radius {
            for (column, &pixel) in columns.iter_mut().zip(&history[saved(y - radius)]) {
                subtract(column, premultiply(pixel));
            }
        }
        if y + span < height {
            for (column, &pixel) in columns.iter_mut().zip(&pixels[row(y + span)]) {
                add(column, premultiply(pixel));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_keeps_original_rows_and_excludes_pixels_outside_the_region() {
        let border = [30., 40., 50., 1.];
        let mut pixels = [border; 24];
        for row in pixels.chunks_exact_mut(4) {
            row[1..3].fill([100., 0., 0., 0.]);
        }
        pixels[1] = [9., -2., 3., 1.];
        pixels[22] = [-0.25, 12., 1., 0.5];
        apply(
            &mut pixels,
            4,
            6,
            PixelEffect {
                kind: PixelEffectKind::Blur,
                radius: 1,
                x: 1,
                width: 2,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(pixels[0], border);
        assert_eq!(pixels[2], [9., -2., 3., 0.25]);
        assert_eq!(pixels[6][3], 1. / 6.);
        assert_eq!(pixels[9], [0.; 4]);
        assert_eq!(pixels[14], [0.; 4]);
        assert_eq!(pixels[21], [-0.25, 12., 1., 0.125]);
    }

    #[test]
    fn translucent_mosaic_and_fill_blend_in_linear_light() {
        let mut pixels = [[40., 0., 0., 0.], [4., 0.5, -0.25, 0.5]];
        apply(
            &mut pixels,
            2,
            1,
            PixelEffect {
                kind: PixelEffectKind::Mosaic,
                amount: 0.5,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(pixels[0], [4., 0.5, -0.25, 0.125]);
        apply(
            &mut pixels,
            2,
            1,
            PixelEffect {
                kind: PixelEffectKind::Fill,
                color: u32::from_le_bytes([255, 0, 0, 255]),
                width: 1,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(pixels[0], [WHITE, 0., 0., 1.]);
        assert_eq!(pixels[1][3], 0.375);
        apply(
            &mut pixels,
            2,
            1,
            PixelEffect {
                kind: PixelEffectKind::Invert,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(pixels[0], [0., WHITE, WHITE, 1.]);
        assert!(pixels[1][0] < 0. && pixels[1][2] > WHITE);
    }
}
