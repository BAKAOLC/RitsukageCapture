mod text;
use image::{Pixel, Rgba, RgbaImage};
use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
pub use text::{styled_text_image, text_image};
use tiny_skia::{LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Annotation {
    Stroke {
        points: Vec<Point>,
        color: [u8; 4],
        width: f32,
        erase: bool,
    },
    Ellipse {
        bounds: Rect,
        color: [u8; 4],
        width: f32,
    },
    Arrow {
        from: Point,
        to: Point,
        color: [u8; 4],
        width: f32,
    },
    Rectangle {
        bounds: Rect,
        color: [u8; 4],
        width: f32,
    },
    Text {
        origin: Point,
        text: String,
        color: [u8; 4],
        size: f32,
    },
    Blur {
        bounds: Rect,
        radius: f32,
    },
    Mosaic {
        bounds: Rect,
        cell: u32,
    },
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnnotationDocument {
    pub items: Vec<Annotation>,
}
impl AnnotationDocument {
    pub fn add(&mut self, item: Annotation) {
        self.items.push(item)
    }
    pub fn remove(&mut self, index: usize) -> Option<Annotation> {
        if index < self.items.len() {
            Some(self.items.remove(index))
        } else {
            None
        }
    }
    pub fn clear(&mut self) {
        self.items.clear()
    }

    pub fn render_rgba(
        &self,
        width: u32,
        height: u32,
        pixels: &mut [u8],
    ) -> Result<(), AnnotationError> {
        let expected = width as usize * height as usize * 4;
        if pixels.len() != expected {
            return Err(AnnotationError::InvalidPixels);
        }
        for item in &self.items {
            match item {
                Annotation::Blur { bounds, radius } => {
                    apply_blur(width, height, pixels, *bounds, (*radius).max(1.0) as u32)
                }
                Annotation::Mosaic { bounds, cell } => {
                    apply_mosaic(width, height, pixels, *bounds, (*cell).max(1))
                }
                Annotation::Text {
                    origin,
                    text,
                    color,
                    size,
                } => {
                    overlay(
                        width,
                        height,
                        pixels,
                        &text_image(text, *size, *color)?,
                        origin.x as i32,
                        origin.y as i32,
                    );
                }
                _ => draw_shape(width, height, pixels, item)?,
            }
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AnnotationError {
    #[error("{}", tr!(annotation_invalid_dimensions))]
    InvalidPixels,
    #[error("{}", tr!(annotation_no_system_font))]
    NoFont,
}

pub fn overlay(width: u32, height: u32, pixels: &mut [u8], src: &RgbaImage, left: i32, top: i32) {
    overlay_opacity(width, height, pixels, src, left, top, 255);
}
pub fn overlay_opacity(
    width: u32,
    height: u32,
    pixels: &mut [u8],
    src: &RgbaImage,
    left: i32,
    top: i32,
    opacity: u8,
) {
    let x0 = left.max(0) as u32;
    let y0 = top.max(0) as u32;
    let x1 = (left + src.width() as i32).max(0) as u32;
    let y1 = (top + src.height() as i32).max(0) as u32;
    for y in y0..height.min(y1) {
        for x in x0..width.min(x1) {
            let i = (y * width + x) as usize * 4;
            let mut pixel = *src.get_pixel((x as i32 - left) as u32, (y as i32 - top) as u32);
            pixel[3] = ((u16::from(pixel[3]) * u16::from(opacity) + 127) / 255) as u8;
            Rgba::from_slice_mut(&mut pixels[i..i + 4]).blend(&pixel);
        }
    }
}

fn draw_shape(
    width: u32,
    height: u32,
    pixels: &mut [u8],
    item: &Annotation,
) -> Result<(), AnnotationError> {
    let (path, color, thickness, erase) = match item {
        Annotation::Rectangle {
            bounds: r,
            color,
            width,
        }
        | Annotation::Ellipse {
            bounds: r,
            color,
            width,
        } => {
            let Some(rect) = tiny_skia::Rect::from_xywh(r.x, r.y, r.width, r.height) else {
                return Ok(());
            };
            let path = if matches!(item, Annotation::Ellipse { .. }) {
                PathBuilder::from_oval(rect)
            } else {
                Some(PathBuilder::from_rect(rect))
            };
            (path, color, *width, false)
        }
        Annotation::Arrow {
            from,
            to,
            color,
            width,
        } => {
            let mut path = PathBuilder::new();
            path.move_to(from.x, from.y);
            path.line_to(to.x, to.y);
            let dx = to.x - from.x;
            let dy = to.y - from.y;
            let angle = dy.atan2(dx);
            let head = (width * 4.0).max(8.0).min(dx.hypot(dy) * 0.6);
            for a in [angle - 0.5, angle + 0.5] {
                path.move_to(to.x, to.y);
                path.line_to(to.x - head * a.cos(), to.y - head * a.sin());
            }
            (path.finish(), color, *width, false)
        }
        Annotation::Stroke {
            points,
            color,
            width,
            erase,
        } => {
            let Some(p) = points.first() else {
                return Ok(());
            };
            let mut path = PathBuilder::new();
            path.move_to(p.x, p.y);
            for point in &points[1..] {
                path.line_to(point.x, point.y);
            }
            if points.len() == 1 {
                path.line_to(p.x + 0.01, p.y);
            }
            (path.finish(), color, *width, *erase)
        }
        _ => unreachable!(),
    };
    let Some(path) = path else { return Ok(()) };
    let pad = thickness.ceil() + 2.0;
    let bounds = path.bounds();
    let x = (bounds.left() - pad).max(0.0) as u32;
    let y = (bounds.top() - pad).max(0.0) as u32;
    let right = ((bounds.right() + pad).ceil() as u32).min(width);
    let bottom = ((bounds.bottom() + pad).ceil() as u32).min(height);
    if x >= right || y >= bottom {
        return Ok(());
    }
    let mut mask = Pixmap::new(right - x, bottom - y).ok_or(AnnotationError::InvalidPixels)?;
    let stroke = Stroke {
        width: thickness.max(1.0),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(255, 255, 255, if erase { 255 } else { color[3] });
    mask.stroke_path(
        &path,
        &paint,
        &stroke,
        Transform::from_translate(-(x as f32), -(y as f32)),
        None,
    );
    for (row, line) in mask.pixels().chunks((right - x) as usize).enumerate() {
        let offset = ((y as usize + row) * width as usize + x as usize) * 4;
        for (px, sample) in pixels[offset..].chunks_exact_mut(4).zip(line) {
            let alpha = sample.alpha();
            if alpha == 0 {
                continue;
            }
            if erase {
                px[3] = ((px[3] as u16 * (255 - alpha) as u16) / 255) as u8;
            } else {
                Rgba::from_slice_mut(px).blend(&Rgba([color[0], color[1], color[2], alpha]));
            }
        }
    }
    Ok(())
}
fn bounds(width: u32, height: u32, rect: Rect) -> Option<(u32, u32, u32, u32)> {
    let x = rect.x.max(0.0) as u32;
    let y = rect.y.max(0.0) as u32;
    let w = rect.width.max(0.0) as u32;
    let h = rect.height.max(0.0) as u32;
    (w > 0 && h > 0 && x < width && y < height).then_some((
        x,
        (x + w).min(width),
        y,
        (y + h).min(height),
    ))
}

fn apply_mosaic(width: u32, height: u32, pixels: &mut [u8], rect: Rect, cell: u32) {
    let Some((x0, x1, y0, y1)) = bounds(width, height, rect) else {
        return;
    };
    for by in (y0..y1).step_by(cell as usize) {
        for bx in (x0..x1).step_by(cell as usize) {
            let ex = (bx + cell).min(x1);
            let ey = (by + cell).min(y1);
            let mut sum = [0u32; 4];
            let mut count = 0;
            for y in by..ey {
                for x in bx..ex {
                    let o = (y * width + x) as usize * 4;
                    for c in 0..4 {
                        sum[c] += pixels[o + c] as u32;
                    }
                    count += 1;
                }
            }
            for y in by..ey {
                for x in bx..ex {
                    let o = (y * width + x) as usize * 4;
                    for c in 0..4 {
                        pixels[o + c] = (sum[c] / count) as u8;
                    }
                }
            }
        }
    }
}

/// A two-pass sliding box filter. Memory is limited to the selected rectangle.
pub fn apply_blur(width: u32, height: u32, pixels: &mut [u8], rect: Rect, radius: u32) {
    let Some((x0, x1, y0, y1)) = bounds(width, height, rect) else {
        return;
    };
    let w = (x1 - x0) as usize;
    let h = (y1 - y0) as usize;
    let offset = (y0 * width + x0) as usize * 4;
    let stride = width as usize * 4;
    let mut temp = vec![0u8; w * h * 4];
    let radius = (radius as usize).min(w.max(h));
    for row in 0..h {
        filter_line(
            &pixels[offset + row * stride..],
            4,
            &mut temp[row * w * 4..],
            4,
            w,
            radius,
        );
    }
    for col in 0..w {
        filter_line(
            &temp[col * 4..],
            w * 4,
            &mut pixels[offset + col * 4..],
            stride,
            h,
            radius,
        );
    }
}
fn filter_line(
    src: &[u8],
    input_stride: usize,
    dst: &mut [u8],
    output_stride: usize,
    len: usize,
    r: usize,
) {
    let mut sum = [0u32; 4];
    let mut end = 0;
    for i in 0..len {
        let first = i.saturating_sub(r);
        if i > r {
            for c in 0..4 {
                sum[c] -= src[(first - 1) * input_stride + c] as u32;
            }
        }
        while end < len && end <= i + r {
            for c in 0..4 {
                sum[c] += src[end * input_stride + c] as u32;
            }
            end += 1;
        }
        for c in 0..4 {
            dst[i * output_stride + c] = (sum[c] / (end - first) as u32) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stroke_and_eraser_change_only_covered_pixels() {
        let mut pixels = vec![0; 16 * 16 * 4];
        let mut doc = AnnotationDocument::default();
        doc.add(Annotation::Stroke {
            points: vec![Point { x: 2.0, y: 4.0 }, Point { x: 12.0, y: 4.0 }],
            width: 4.0,
            color: [231, 24, 61, 255],
            erase: false,
        });
        doc.render_rgba(16, 16, &mut pixels).unwrap();
        assert_eq!(&pixels[288..292], &[231, 24, 61, 255]);
        assert_eq!(pixels[3], 0);
        if let Annotation::Stroke { erase, .. } = &mut doc.items[0] {
            *erase = true;
        }
        doc.render_rgba(16, 16, &mut pixels).unwrap();
        assert_eq!(pixels[291], 0);
    }
}
