//! The UI publishes complete, unpremultiplied RGBA layers. Only the latest
//! edit matters, including when the recorder is paused or the encoder is busy.
use crate::scale::{boundaries, Scale};
use image::RgbaImage;
use ritsukage_frame_core::PixelFormat;
use std::{
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

#[derive(Default)]
pub(super) struct Updates {
    changed: AtomicBool,
    latest: Mutex<Option<RgbaImage>>,
}

impl Updates {
    pub fn replace(&self, image: Option<RgbaImage>) {
        let mut latest = self.latest.lock().unwrap();
        *latest = image;
        self.changed.store(true, Ordering::Release);
    }
}

/// Contiguous, nontransparent spans in the final encoder's byte order.
/// Buffers are reused across edits. Static layers only visit painted pixels.
#[derive(Default)]
pub(super) struct Layer {
    spans: Vec<Range<usize>>,
    colors: Vec<[u8; 4]>,
    columns: Vec<usize>,
    rows: Vec<usize>,
}

impl Layer {
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    pub fn refresh(&mut self, updates: &Updates, scale: &Scale) -> bool {
        if !updates.changed.load(Ordering::Acquire) {
            return false;
        }
        let image = {
            let mut latest = updates.latest.lock().unwrap();
            updates.changed.store(false, Ordering::Relaxed);
            latest.take()
        };
        let was_visible = !self.is_empty();
        self.spans.clear();
        self.colors.clear();
        if let Some(image) = image {
            self.prepare(&image, scale);
        }
        was_visible || !self.is_empty()
    }

    fn prepare(&mut self, image: &RgbaImage, scale: &Scale) {
        let (width, height) = image.dimensions();
        if width == 0 || height == 0 {
            return;
        }
        let bgra = scale.output.format == PixelFormat::Bgra8;
        let visible = scale.visible;
        let output = scale.output;
        let stride = width as usize * 4;
        if (width, height) == (visible.width, visible.height) {
            for y in 0..output.height {
                let start = y.min(height - 1) as usize * stride;
                let line = &image.as_raw()[start..start + stride];
                let base = y as usize * output.width as usize * 4;
                for (index, pixel) in line.chunks_exact(4).enumerate() {
                    if pixel[3] != 0 {
                        self.push(base + index * 4, pixel.try_into().unwrap(), bgra);
                    }
                }
                if output.width > width && line[stride - 1] != 0 {
                    self.push(base + stride, line[stride - 4..].try_into().unwrap(), bgra);
                }
            }
            return;
        }

        if self.columns.last() != Some(&(width as usize)) {
            self.columns = boundaries(width, visible.width);
        }
        if self.rows.last() != Some(&(height as usize)) {
            self.rows = boundaries(height, visible.height);
        }
        let mut offset = 0;
        for y in 0..output.height {
            // Video padding duplicates the final visible row/column.
            let y = y.min(visible.height - 1) as usize;
            let top = self.rows[y];
            let bottom = self.rows[y + 1].max(top + 1);
            let rows = &image.as_raw()[top * stride..bottom * stride];
            if rows.chunks_exact(4).all(|pixel| pixel[3] == 0) {
                offset += output.width as usize * 4;
                continue;
            }
            for x in 0..output.width {
                let x = x.min(visible.width - 1) as usize;
                let left = self.columns[x];
                let right = self.columns[x + 1].max(left + 1);
                let color = sample(rows, stride, left, right);
                if color[3] != 0 {
                    self.push(offset, color, bgra);
                }
                offset += 4;
            }
        }
    }

    fn push(&mut self, offset: usize, mut color: [u8; 4], bgra: bool) {
        if bgra {
            color.swap(0, 2);
        }
        self.colors.push(color);
        match self.spans.last_mut() {
            Some(span) if span.end == offset => span.end += 4,
            _ => self.spans.push(offset..offset + 4),
        }
    }

    pub fn composite(&self, frame: &mut [u8]) {
        let mut colors = self.colors.iter();
        for span in &self.spans {
            for (dest, color) in frame[span.clone()].chunks_exact_mut(4).zip(&mut colors) {
                blend(dest, *color);
            }
        }
    }
}

/// Average premultiplied samples so invisible RGB does not tint thin strokes.
fn sample(rows: &[u8], stride: usize, left: usize, right: usize) -> [u8; 4] {
    let mut rgb = [0u64; 3];
    let mut alpha = 0u64;
    for row in rows.chunks_exact(stride) {
        for pixel in row[left * 4..right * 4].chunks_exact(4) {
            let a = u64::from(pixel[3]);
            if a != 0 {
                alpha += a;
                for c in 0..3 {
                    rgb[c] += u64::from(pixel[c]) * a;
                }
            }
        }
    }
    if alpha == 0 {
        return [0; 4];
    }
    let count = (rows.len() / stride * (right - left)) as u64;
    let [r, g, b] = rgb.map(|sum| ((sum + alpha / 2) / alpha) as u8);
    [r, g, b, ((alpha + count / 2) / count) as u8]
}

fn blend(dest: &mut [u8], color: [u8; 4]) {
    if color[3] == 255 || dest[3] == 0 {
        dest.copy_from_slice(&color);
        return;
    }
    let alpha = u32::from(color[3]);
    let front = alpha * 255;
    let back = u32::from(dest[3]) * (255 - alpha);
    let total = front + back;
    for c in 0..3 {
        let value = u32::from(color[c]) * front + u32::from(dest[c]) * back;
        dest[c] = ((value + total / 2) / total) as u8;
    }
    dest[3] = ((total + 127) / 255) as u8;
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use ritsukage_frame_core::FrameGeometry;

    #[test]
    fn weighted_ink_and_bgra_follow_partial_blocks_and_video_padding() {
        let source = FrameGeometry {
            width: 7,
            height: 3,
            format: PixelFormat::Bgra8,
        };
        let scale = Scale::new(source, 2, true).unwrap();
        let updates = Updates::default();
        let mut layer = Layer::default();
        let mut mark = RgbaImage::from_pixel(7, 3, Rgba([0, 255, 0, 0]));
        for x in 4..7 {
            mark.put_pixel(x, 2, Rgba([255, 0, 0, 255]));
        }
        updates.replace(Some(mark));
        assert!(layer.refresh(&updates, &scale));
        assert!(!layer.refresh(&updates, &scale));
        let mut frame = [0, 0, 0, 255].repeat(8);
        layer.composite(&mut frame);
        assert_eq!(
            frame,
            [0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 85, 255, 0, 0, 85, 255].repeat(2)
        );
    }
}
