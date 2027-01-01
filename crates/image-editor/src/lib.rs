use image::RgbaImage;
use ritsukage_annotation_core::{Annotation, AnnotationDocument};
use ritsukage_image_codecs::{encode_static, read_editing_image, StaticFormat};
use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageEditOperation {
    Crop,
    Rotate90,
    Rotate180,
    Rotate270,
    FlipHorizontal,
    FlipVertical,
    Resize,
    Blur,
    Mosaic,
    Brightness,
    Contrast,
    Invert,
    Grayscale,
    Annotate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageDocument {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub annotations: AnnotationDocument,
    pub history: Vec<ImageEditOperation>,
    #[serde(skip)]
    undo_stack: Vec<(u32, u32, Vec<u8>, AnnotationDocument)>,
    #[serde(skip)]
    redo_stack: Vec<(u32, u32, Vec<u8>, AnnotationDocument, ImageEditOperation)>,
}

#[derive(Debug, Error)]
pub enum ImageEditError {
    #[error("{}", tr!(invalid_pixel_dimensions))]
    InvalidPixels,
    #[error("{}", tr!(invalid_crop_area))]
    InvalidCrop,
    #[error("{} ({})", tr!(could_not_read_the_image), .0)]
    Image(String),
    #[error("{} ({})", tr!(could_not_encode_the_image), .0)]
    Encode(String),
}

impl ImageDocument {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, ImageEditError> {
        if width == 0 || height == 0 || pixels.len() != width as usize * height as usize * 4 {
            return Err(ImageEditError::InvalidPixels);
        }
        Ok(Self {
            width,
            height,
            pixels,
            annotations: AnnotationDocument::default(),
            history: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        })
    }
    pub fn open_path(path: &Path) -> Result<Self, ImageEditError> {
        let file = std::fs::File::open(path).map_err(|e| ImageEditError::Image(e.to_string()))?;
        let image = read_editing_image(std::io::BufReader::new(file))
            .map_err(|e| ImageEditError::Image(e.to_string()))?;
        Self::from_rgba(image)
    }
    pub fn from_rgba(image: RgbaImage) -> Result<Self, ImageEditError> {
        Self::new(image.width(), image.height(), image.into_raw())
    }
    pub fn to_rgba(&self) -> RgbaImage {
        RgbaImage::from_raw(self.width, self.height, self.pixels.clone())
            .expect("ImageDocument maintains matching pixel dimensions")
    }
    pub fn into_rgba(mut self) -> Result<RgbaImage, ImageEditError> {
        self.annotations
            .render_rgba(self.width, self.height, &mut self.pixels)
            .map_err(|e| ImageEditError::Image(e.to_string()))?;
        RgbaImage::from_raw(self.width, self.height, self.pixels)
            .ok_or(ImageEditError::InvalidPixels)
    }
    pub fn encode_png(&self) -> Result<Vec<u8>, ImageEditError> {
        self.encode(StaticFormat::Png, 100)
    }
    pub fn encode(&self, format: StaticFormat, quality: u8) -> Result<Vec<u8>, ImageEditError> {
        let mut rendered;
        let pixels = if self.annotations.items.is_empty() {
            &self.pixels
        } else {
            rendered = self.pixels.clone();
            self.annotations
                .render_rgba(self.width, self.height, &mut rendered)
                .map_err(|e| ImageEditError::Encode(e.to_string()))?;
            &rendered
        };
        encode_static(
            format,
            pixels,
            ritsukage_frame_core::FrameGeometry {
                width: self.width,
                height: self.height,
                format: ritsukage_frame_core::PixelFormat::Rgba8,
            },
            quality,
        )
        .map_err(|e| ImageEditError::Encode(e.to_string()))
    }
    pub fn annotate(&mut self, annotation: Annotation) {
        self.save_undo(ImageEditOperation::Annotate);
        self.annotations.add(annotation);
    }
    pub fn remove_annotation(&mut self, index: usize) -> Option<Annotation> {
        if index >= self.annotations.items.len() {
            return None;
        }
        self.save_undo(ImageEditOperation::Annotate);
        self.annotations.remove(index)
    }
    pub fn clear_annotations(&mut self) {
        if !self.annotations.items.is_empty() {
            self.save_undo(ImageEditOperation::Annotate);
            self.annotations.clear();
        }
    }
    pub fn undo(&mut self) -> Option<ImageEditOperation> {
        let (w, h, p, a) = self.undo_stack.pop()?;
        let operation = self.history.pop()?;
        self.redo_stack.push((
            self.width,
            self.height,
            std::mem::replace(&mut self.pixels, p),
            std::mem::replace(&mut self.annotations, a),
            operation,
        ));
        self.width = w;
        self.height = h;
        Some(operation)
    }
    pub fn redo(&mut self) -> Option<ImageEditOperation> {
        let (w, h, p, a, operation) = self.redo_stack.pop()?;
        self.undo_stack.push((
            self.width,
            self.height,
            std::mem::replace(&mut self.pixels, p),
            std::mem::replace(&mut self.annotations, a),
        ));
        self.width = w;
        self.height = h;
        self.history.push(operation);
        Some(operation)
    }
    pub fn crop(&mut self, x: u32, y: u32, width: u32, height: u32) -> Result<(), ImageEditError> {
        if !valid_rect(self.width, self.height, x, y, width, height) {
            return Err(ImageEditError::InvalidCrop);
        }
        self.save_undo(ImageEditOperation::Crop);
        let mut p = vec![0; width as usize * height as usize * 4];
        for row in 0..height as usize {
            let s = ((y as usize + row) * self.width as usize + x as usize) * 4;
            let d = row * width as usize * 4;
            p[d..d + width as usize * 4].copy_from_slice(&self.pixels[s..s + width as usize * 4]);
        }
        self.width = width;
        self.height = height;
        self.pixels = p;
        Ok(())
    }
    pub fn rotate90(&mut self) {
        self.transform_rotate(1, ImageEditOperation::Rotate90)
    }
    pub fn rotate180(&mut self) {
        self.transform_rotate(2, ImageEditOperation::Rotate180)
    }
    pub fn rotate270(&mut self) {
        self.transform_rotate(3, ImageEditOperation::Rotate270)
    }
    fn transform_rotate(&mut self, turns: u8, operation: ImageEditOperation) {
        self.save_undo(operation);
        let (p, w, h) = rotate(&self.pixels, self.width, self.height, turns);
        self.pixels = p;
        self.width = w;
        self.height = h;
    }
    pub fn flip_horizontal(&mut self) {
        self.save_undo(ImageEditOperation::FlipHorizontal);
        for y in 0..self.height as usize {
            for x in 0..self.width as usize / 2 {
                let l = (y * self.width as usize + x) * 4;
                let r = (y * self.width as usize + self.width as usize - x - 1) * 4;
                for c in 0..4 {
                    self.pixels.swap(l + c, r + c)
                }
            }
        }
    }
    pub fn flip_vertical(&mut self) {
        self.save_undo(ImageEditOperation::FlipVertical);
        let row = self.width as usize * 4;
        for y in 0..self.height as usize / 2 {
            let o = self.height as usize - y - 1;
            for x in 0..row {
                self.pixels.swap(y * row + x, o * row + x)
            }
        }
    }
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), ImageEditError> {
        if width == 0 || height == 0 {
            return Err(ImageEditError::InvalidCrop);
        }
        self.save_undo(ImageEditOperation::Resize);
        let r = image::imageops::resize(
            &self.to_rgba(),
            width,
            height,
            image::imageops::FilterType::Lanczos3,
        );
        self.width = width;
        self.height = height;
        self.pixels = r.into_raw();
        Ok(())
    }
    pub fn grayscale(&mut self) {
        self.save_undo(ImageEditOperation::Grayscale);
        for p in self.pixels.chunks_exact_mut(4) {
            let l =
                (u16::from(p[0]) * 77 + u16::from(p[1]) * 150 + u16::from(p[2]) * 29 + 128) >> 8;
            p[0] = l as u8;
            p[1] = l as u8;
            p[2] = l as u8;
        }
    }
    pub fn invert(&mut self) {
        self.save_undo(ImageEditOperation::Invert);
        for p in self.pixels.chunks_exact_mut(4) {
            p[0] = 255 - p[0];
            p[1] = 255 - p[1];
            p[2] = 255 - p[2];
        }
    }
    pub fn adjust_brightness(&mut self, amount: i16) {
        self.save_undo(ImageEditOperation::Brightness);
        for p in self.pixels.chunks_exact_mut(4) {
            for c in &mut p[..3] {
                *c = (i16::from(*c) + amount).clamp(0, 255) as u8;
            }
        }
    }
    pub fn adjust_contrast(&mut self, factor: f32) {
        self.save_undo(ImageEditOperation::Contrast);
        let f = factor.clamp(0.0, 4.0);
        for p in self.pixels.chunks_exact_mut(4) {
            for c in &mut p[..3] {
                *c = (((f32::from(*c) - 128.0) * f) + 128.0)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
    }
    pub fn mosaic(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        cell: u32,
    ) -> Result<(), ImageEditError> {
        if !valid_rect(self.width, self.height, x, y, width, height) || cell == 0 {
            return Err(ImageEditError::InvalidCrop);
        }
        self.save_undo(ImageEditOperation::Mosaic);
        for by in (y..y + height).step_by(cell as usize) {
            for bx in (x..x + width).step_by(cell as usize) {
                let ex = (bx + cell).min(x + width);
                let ey = (by + cell).min(y + height);
                let mut color = [0u32; 4];
                let mut count = 0;
                for py in by..ey {
                    for px in bx..ex {
                        let o = (py * self.width + px) as usize * 4;
                        for c in 0..4 {
                            color[c] += u32::from(self.pixels[o + c])
                        }
                        count += 1
                    }
                }
                for py in by..ey {
                    for px in bx..ex {
                        let o = (py * self.width + px) as usize * 4;
                        for c in 0..4 {
                            self.pixels[o + c] = (color[c] / count) as u8
                        }
                    }
                }
            }
        }
        Ok(())
    }
    pub fn blur(
        &mut self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        radius: u32,
    ) -> Result<(), ImageEditError> {
        if !valid_rect(self.width, self.height, x, y, width, height) || radius == 0 {
            return Err(ImageEditError::InvalidCrop);
        }
        self.save_undo(ImageEditOperation::Blur);
        ritsukage_annotation_core::apply_blur(
            self.width,
            self.height,
            &mut self.pixels,
            ritsukage_annotation_core::Rect {
                x: x as f32,
                y: y as f32,
                width: width as f32,
                height: height as f32,
            },
            radius,
        );
        Ok(())
    }
    fn save_undo(&mut self, operation: ImageEditOperation) {
        self.undo_stack.push((
            self.width,
            self.height,
            self.pixels.clone(),
            self.annotations.clone(),
        ));
        if self.undo_stack.len() > 32 {
            self.undo_stack.remove(0);
        }
        self.history.push(operation);
        self.redo_stack.clear();
    }
}
fn valid_rect(iw: u32, ih: u32, x: u32, y: u32, w: u32, h: u32) -> bool {
    w > 0
        && h > 0
        && x.checked_add(w).is_some_and(|r| r <= iw)
        && y.checked_add(h).is_some_and(|b| b <= ih)
}
fn rotate(pixels: &[u8], width: u32, height: u32, turns: u8) -> (Vec<u8>, u32, u32) {
    let t = turns % 4;
    if t == 0 {
        return (pixels.to_vec(), width, height);
    }
    let (nw, nh) = if t % 2 == 0 {
        (width, height)
    } else {
        (height, width)
    };
    let mut out = vec![0; pixels.len()];
    for y in 0..height {
        for x in 0..width {
            let (nx, ny) = match t {
                1 => (height - 1 - y, x),
                2 => (width - 1 - x, height - 1 - y),
                _ => (y, width - 1 - x),
            };
            let s = ((y * width + x) * 4) as usize;
            let d = ((ny * nw + nx) * 4) as usize;
            out[d..d + 4].copy_from_slice(&pixels[s..s + 4]);
        }
    }
    (out, nw, nh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::DynamicImage;
    use std::io::Cursor;
    #[test]
    fn transform_history_round_trip() {
        let mut d = ImageDocument::new(
            2,
            2,
            vec![1, 0, 0, 255, 2, 0, 0, 255, 3, 0, 0, 255, 4, 0, 0, 255],
        )
        .unwrap();
        d.rotate180();
        d.flip_vertical();
        d.grayscale();
        assert_eq!(d.history.len(), 3);
        d.undo();
        d.undo();
        d.redo();
        assert_eq!(d.width, 2);
    }
    #[test]
    fn imports_and_exports_png() {
        let image = RgbaImage::from_pixel(2, 3, image::Rgba([1, 2, 3, 255]));
        let mut bytes = Vec::new();
        DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let path = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(path.path(), bytes).unwrap();
        let d = ImageDocument::open_path(path.path()).unwrap();
        assert_eq!((d.width, d.height), (2, 3));
        assert!(!d.encode_png().unwrap().is_empty());
    }
    #[test]
    fn png_composes_annotations_without_changing_the_original_pixels() {
        let mut doc = ImageDocument::from_rgba(RgbaImage::new(16, 16)).unwrap();
        let color = [212, 37, 83, 255];
        doc.annotate(Annotation::Stroke {
            points: vec![ritsukage_annotation_core::Point { x: 8., y: 8. }],
            width: 6.,
            color,
            erase: false,
        });
        let bytes = doc.encode_png().unwrap();
        let image = image::load_from_memory(&bytes).unwrap().into_rgba8();
        assert_eq!(image.get_pixel(8, 8).0, color);
        assert_eq!(doc.to_rgba().get_pixel(8, 8).0, [0; 4]);
        doc.undo();
        assert!(doc.annotations.items.is_empty());
        doc.redo();
        assert_eq!(doc.into_rgba().unwrap(), image);
    }
}
