use super::{CameraShape, CameraSlot, Frame};

/// Read BGRA as opaque RGB. Media Foundation RGB32 reserves its fourth byte.
fn sample(frame: &Frame, x: f32, y: f32) -> [u8; 3] {
    let x = x.clamp(0., (frame.width - 1) as f32);
    let y = y.clamp(0., (frame.height - 1) as f32);
    let x0 = x as u32;
    let y0 = y as u32;
    let x1 = (x0 + 1).min(frame.width - 1);
    let y1 = (y0 + 1).min(frame.height - 1);
    let wx = ((x - x0 as f32) * 256.) as u32;
    let wy = ((y - y0 as f32) * 256.) as u32;
    let pixel =
        |u: u32, v: u32| &frame.bgra[(v as usize * frame.width as usize + u as usize) * 4..][..3];
    let a = pixel(x0, y0);
    let b = pixel(x1, y0);
    let c = pixel(x0, y1);
    let d = pixel(x1, y1);
    [2, 1, 0].map(|i| {
        let top = a[i] as u32 * (256 - wx) + b[i] as u32 * wx;
        let bottom = c[i] as u32 * (256 - wx) + d[i] as u32 * wx;
        ((top * (256 - wy) + bottom * wy + 32768) >> 16) as u8
    })
}

fn over(dst: &mut [u8], rgb: [u8; 3], coverage: f32) {
    if coverage >= 1. {
        dst.copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    } else if coverage > 0. {
        let background = (1. - coverage) * dst[3] as f32 / 255.;
        let alpha = coverage + background;
        for (channel, color) in dst.iter_mut().zip(rgb) {
            *channel =
                ((coverage * color as f32 + background * *channel as f32) / alpha).round() as u8;
        }
        dst[3] = (alpha * 255.).round() as u8;
    }
}

pub(super) fn draw(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    frame: &Frame,
    slot: &CameraSlot,
    index: usize,
    dual: bool,
) {
    let layout = layout(width, height, frame, slot, index, dual);
    render(rgba, width, frame, slot, layout);
}

pub(super) struct Layout {
    pub bounds: [u32; 4],
    border: u32,
    scale: f32,
    source: [f32; 2],
}

pub(super) fn layout(
    width: u32,
    height: u32,
    frame: &Frame,
    slot: &CameraSlot,
    index: usize,
    dual: bool,
) -> Layout {
    let split = dual && slot.position.is_none();
    let available = if split { (width / 2).max(1) } else { width };
    let margin = if split { 8.min(available / 4) } else { 8 };
    let limit_w = if split { available - margin } else { width };
    let border = slot.border_width.min((limit_w.min(height) - 1) / 2);
    let circle = slot.shape == CameraShape::Circle;
    let (sw, sh) = match slot.rotation {
        90 | 270 => (frame.height as f32, frame.width as f32),
        _ => (frame.width as f32, frame.height as f32),
    };
    let (crop_w, crop_h, base) = if circle {
        (sw.min(sh), sw.min(sh), sw.min(sh))
    } else {
        (sw, sh, frame.height as f32)
    };
    let max_w = limit_w - border * 2;
    let max_h = height - border * 2;
    let scale = (slot.size as f32 / base)
        .min(max_w as f32 / crop_w)
        .min(max_h as f32 / crop_h);
    let inner_w = ((crop_w * scale).round() as u32).clamp(1, max_w);
    let inner_h = ((crop_h * scale).round() as u32).clamp(1, max_h);
    let w = inner_w + border * 2;
    let h = inner_h + border * 2;
    let [x, y] = slot.position.unwrap_or([
        if index == 0 {
            (width - w).saturating_sub(margin)
        } else {
            margin
        },
        (height - h).saturating_sub(8),
    ]);
    let left = x.min(width - w);
    let top = y.min(height - h);
    Layout {
        bounds: [left, top, w, h],
        border,
        scale,
        source: [sw, sh],
    }
}

pub(super) fn render(
    rgba: &mut [u8],
    width: u32,
    frame: &Frame,
    slot: &CameraSlot,
    layout: Layout,
) {
    let Layout {
        bounds: [left, top, w, h],
        border,
        scale,
        source: [sw, sh],
    } = layout;
    let circle = slot.shape == CameraShape::Circle;
    let inner_w = w - border * 2;
    let inner_h = h - border * 2;
    let pan = |axis: usize, source: f32, size: u32| {
        let slack = ((source * scale - size as f32) / 2.).max(0.);
        (slot.pan[axis] as f32).clamp(-slack, slack)
    };
    let pan_x = pan(0, sw, inner_w);
    let pan_y = pan(1, sh, inner_h);
    let sx = if slot.mirrored {
        -scale.recip()
    } else {
        scale.recip()
    };
    for row in 0..h {
        let start = ((top + row) as usize * width as usize + left as usize) * 4;
        let line = &mut rgba[start..][..w as usize * 4];
        let dy = row as f32 - (h - 1) as f32 * 0.5;
        let v = (dy + pan_y) / scale;
        for (col, dst) in line.chunks_exact_mut(4).enumerate() {
            let dx = col as f32 - (w - 1) as f32 * 0.5;
            let coverage = if circle {
                (w as f32 + 1.) * 0.5 - (dx * dx + dy * dy).sqrt()
            } else {
                (col as u32)
                    .min(w - 1 - col as u32)
                    .min(row)
                    .min(h - 1 - row) as f32
                    + 1.
            };
            if coverage <= 0. {
                continue;
            }
            let inner = coverage - border as f32;
            if inner <= 0. {
                over(dst, slot.border_color, coverage);
                continue;
            }
            let u = (dx + pan_x) * sx;
            let (x, y) = match slot.rotation {
                90 => (v, -u),
                180 => (-u, -v),
                270 => (-v, u),
                _ => (u, v),
            };
            let rgb = sample(
                frame,
                x + (frame.width - 1) as f32 * 0.5,
                y + (frame.height - 1) as f32 * 0.5,
            );
            if inner < 1. && border > 0 {
                over(dst, slot.border_color, 1.);
            }
            over(dst, rgb, inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(width: u32, height: u32) -> Frame {
        Frame {
            width,
            height,
            bgra: (1..=width * height)
                .flat_map(|i| [0, 0, i as u8, 0])
                .collect(),
        }
    }

    #[test]
    fn clockwise_rotation_is_followed_by_horizontal_mirroring() {
        let frame = grid(3, 2);
        let mut slot = CameraSlot {
            border_width: 0,
            size: 2,
            rotation: 90,
            ..Default::default()
        };
        let mut pixels = [0; 24];
        draw(&mut pixels, 2, 3, &frame, &slot, 0, false);
        let red = |data: &[u8]| data.iter().step_by(4).copied().collect::<Vec<_>>();
        assert_eq!(red(&pixels), [4, 1, 5, 2, 6, 3]);
        slot.mirrored = true;
        draw(&mut pixels, 2, 3, &frame, &slot, 0, false);
        assert_eq!(red(&pixels), [1, 4, 2, 5, 3, 6]);
        assert!(pixels[3..].iter().step_by(4).all(|alpha| *alpha == 255));
    }

    #[test]
    fn circle_crops_at_center_and_respects_pan_border_and_position() {
        let frame = grid(9, 5);
        let slot = CameraSlot {
            shape: CameraShape::Circle,
            position: Some([1, 1]),
            size: 5,
            border_width: 1,
            pan: [2, 0],
            ..Default::default()
        };
        let mut pixels = [0; 9 * 9 * 4];
        draw(&mut pixels, 9, 9, &frame, &slot, 0, false);
        let at = |x: usize, y: usize| &pixels[(9 * y + x) * 4..][..4];
        assert_eq!(at(1, 1), &[0; 4]);
        assert_eq!(at(4, 1), &[255; 4]);
        assert_eq!(at(4, 4), &[25, 0, 0, 255]);
    }

    #[test]
    fn two_auto_slots_do_not_overlap_in_a_small_capture() {
        let slot = CameraSlot {
            border_width: 0,
            ..Default::default()
        };
        let mut pixels = [0; 8 * 3 * 4];
        let mut frame = grid(1, 1);
        draw(&mut pixels, 8, 3, &frame, &slot, 0, true);
        frame.bgra[2] = 2;
        draw(&mut pixels, 8, 3, &frame, &slot, 1, true);
        let red: Vec<_> = pixels[..32].iter().step_by(4).copied().collect();
        assert_eq!(red, [0, 2, 2, 2, 1, 1, 1, 0]);
    }
}
