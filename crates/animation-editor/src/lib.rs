//! Non-UI animation document model. The operations in this crate mirror the
//! old editor's frame ordering, timing, transform and history semantics.
mod cache;
use cache::Cache;
pub use cache::{CachedPixels, PixelSource};
use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::metadata::LoopCount;
use image::{AnimationDecoder, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use ritsukage_annotation_core::{AnnotationDocument, AnnotationError};
use ritsukage_frame_core::{FrameGeometry, PixelFormat};
use ritsukage_image_codecs::{
    read_editing_image, AnimationFormat, AnimationWriter, CodecError, HdrPngDecoder,
};
use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AnimationError {
    #[error("{} ({})", tr!(could_not_read_the_image), .0)]
    Image(#[from] image::ImageError),
    #[error("{} ({})", tr!(file_io_failed), .0)]
    Io(#[from] std::io::Error),
    #[error("{} ({})", tr!(annotation_apply_failed), .0)]
    Annotation(#[from] AnnotationError),
    #[error("{}", tr!(animation_preview_memory_limit))]
    TooLarge,
    #[error("{}", tr!(animation_decode_limit))]
    CacheLimit,
    #[error("{}", tr!(animation_no_frames))]
    Empty,
    #[error("{}", tr!(animation_open_canceled))]
    Cancelled,
    #[error("{}", tr!(invalid_image_dimensions))]
    InvalidDimensions,
    #[error("{}", tr!(animation_invalid_pixel_count))]
    InvalidPixels,
    #[error("{}", tr!(invalid_frame_index))]
    InvalidFrame,
    #[error("{}", tr!(invalid_transform_settings))]
    InvalidTransform,
    #[error("{} ({})", tr!(encoding_failed), .0)]
    Codec(#[from] CodecError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PixelEffectKind {
    Mosaic,
    Blur,
    Fill,
    Grayscale,
    Invert,
    BrightnessContrast,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectSpace {
    #[default]
    Source,
    Output,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PixelEffect {
    pub kind: PixelEffectKind,
    #[serde(default)]
    pub space: EffectSpace,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub amount: f32,
    pub block_size: u32,
    pub radius: u32,
    /// RGBA packed as 0xAABBGGRR, matching the legacy contract.
    pub color: u32,
    pub brightness: f32,
    pub contrast: f32,
}

impl Default for PixelEffect {
    fn default() -> Self {
        Self {
            kind: PixelEffectKind::Mosaic,
            space: EffectSpace::Source,
            x: 0,
            y: 0,
            width: u32::MAX,
            height: u32::MAX,
            amount: 1.0,
            block_size: 8,
            radius: 4,
            color: 0xff000000,
            brightness: 0.0,
            contrast: 1.0,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TransformOptions {
    pub crop_x: Option<u32>,
    pub crop_y: Option<u32>,
    pub crop_width: Option<u32>,
    pub crop_height: Option<u32>,
    pub rotation: u16,
    pub flip_horizontal: bool,
    pub flip_vertical: bool,
    pub width: Option<u32>,
    pub height: Option<u32>,
    #[serde(default)]
    pub effects: Vec<PixelEffect>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document<P> {
    pub geometry: FrameGeometry,
    pub frames: Vec<AnimationFrameData<P>>,
    /// Zero means infinite. A finite value is the number of animation plays.
    pub loop_count: u16,
    #[serde(skip)]
    undo: Vec<Snapshot<P>>,
    #[serde(skip)]
    redo: Vec<Snapshot<P>>,
    #[serde(skip)]
    revision: u64,
    #[serde(skip)]
    next_revision: u64,
    #[serde(skip)]
    cache: Cache,
}

pub type AnimationDocument = Document<Vec<u8>>;
pub type CachedAnimationDocument = Document<CachedPixels>;

#[derive(Debug, Clone)]
struct Snapshot<P> {
    frames: Vec<AnimationFrameData<P>>,
    loop_count: u16,
    geometry: FrameGeometry,
    revision: u64,
}

impl<P> Snapshot<P> {
    fn swap(mut self, doc: &mut Document<P>) -> Self {
        std::mem::swap(&mut self.frames, &mut doc.frames);
        std::mem::swap(&mut self.loop_count, &mut doc.loop_count);
        std::mem::swap(&mut self.geometry, &mut doc.geometry);
        std::mem::swap(&mut self.revision, &mut doc.revision);
        self
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct AnimationFrameData<P = Vec<u8>> {
    pub pixels: Arc<P>,
    pub delay_ms: u64,
    pub hold: bool,
}
impl<P> Clone for AnimationFrameData<P> {
    fn clone(&self) -> Self {
        Self {
            pixels: Arc::clone(&self.pixels),
            delay_ms: self.delay_ms,
            hold: self.hold,
        }
    }
}

impl Document<Vec<u8>> {
    pub fn new(geometry: FrameGeometry, delay_ms: u64) -> Self {
        let pixels = vec![0; geometry.byte_len().unwrap_or(0)];
        Self {
            geometry,
            frames: vec![AnimationFrameData {
                pixels: Arc::new(pixels),
                delay_ms: delay_ms.max(1),
                hold: false,
            }],
            loop_count: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            next_revision: 0,
            cache: Cache::default(),
        }
    }
}

impl<P: PixelSource> Document<P> {
    /// Decode a GIF, APNG, animated WebP, or static image into full-canvas RGBA frames.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, AnimationError> {
        Self::open_with_progress(fs::File::open(path)?, |_| true)
    }

    /// The callback receives the decoded frame count. Return false to release
    /// all partially decoded frames, including any temporary cache segments.
    pub fn open_with_progress(
        file: fs::File,
        progress: impl FnMut(usize) -> bool,
    ) -> Result<Self, AnimationError> {
        Self::decode_reader(BufReader::new(file), Cache::default(), progress)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, AnimationError> {
        Self::decode_reader(Cursor::new(bytes), Cache::default(), |_| true)
    }
    fn decode_reader(
        mut input: impl BufRead + Seek,
        cache: Cache,
        progress: impl FnMut(usize) -> bool,
    ) -> Result<Self, AnimationError> {
        let format = ImageReader::new(&mut input)
            .with_guessed_format()?
            .format()
            .ok_or(AnimationError::InvalidPixels)?;
        match format {
            ImageFormat::Gif => {
                // GIF stores additional repetitions. No extension means play once.
                let repeat = gif::DecodeOptions::new()
                    .read_info(&mut input)
                    .map_err(|_| AnimationError::InvalidPixels)?
                    .repeat();
                input.rewind()?;
                let decoder = GifDecoder::new(input)?;
                let mut doc = Self::from_decoder(decoder.dimensions(), decoder, cache, progress)?;
                doc.loop_count = match repeat {
                    gif::Repeat::Infinite => 0,
                    gif::Repeat::Finite(n) => n.saturating_add(1),
                };
                return Ok(doc);
            }
            ImageFormat::Png => {
                if let Some(decoder) = HdrPngDecoder::try_new(&mut input)? {
                    return Self::from_decoder(decoder.dimensions(), decoder, cache, progress);
                }
                input.rewind()?;
                let decoder = PngDecoder::new(&mut input)?;
                if decoder.is_apng()? {
                    return Self::from_decoder(
                        decoder.dimensions(),
                        decoder.apng()?,
                        cache,
                        progress,
                    );
                }
            }
            ImageFormat::WebP => {
                let decoder = WebPDecoder::new(&mut input)?;
                if decoder.has_animation() {
                    return Self::from_decoder(decoder.dimensions(), decoder, cache, progress);
                }
            }
            _ => {}
        }
        input.rewind()?;
        Self::from_image(
            ImageReader::with_format(input, format)
                .decode()?
                .into_rgba8(),
            cache,
        )
    }

    pub fn from_rgba(image: RgbaImage) -> Result<Self, AnimationError> {
        Self::from_image(image, Cache::default())
    }
    fn from_image(image: RgbaImage, cache: Cache) -> Result<Self, AnimationError> {
        let mut document = Self::empty(image.dimensions(), cache)?;
        document.frames.push(AnimationFrameData {
            pixels: P::store(&mut document.cache, image.into_raw())?,
            delay_ms: 100,
            hold: false,
        });
        Ok(document)
    }

    fn empty((width, height): (u32, u32), cache: Cache) -> Result<Self, AnimationError> {
        let geometry = FrameGeometry {
            width,
            height,
            format: PixelFormat::Rgba8,
        };
        validate_geometry(geometry)?;
        Ok(Self {
            geometry,
            frames: Vec::new(),
            loop_count: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            next_revision: 0,
            cache,
        })
    }

    fn from_decoder<'a>(
        dimensions: (u32, u32),
        decoder: impl AnimationDecoder<'a>,
        cache: Cache,
        mut progress: impl FnMut(usize) -> bool,
    ) -> Result<Self, AnimationError> {
        let mut doc = Self::empty(dimensions, cache)?;
        doc.loop_count = match decoder.loop_count() {
            LoopCount::Infinite => 0,
            LoopCount::Finite(n) => n.get().min(u16::MAX as u32) as u16,
        };
        for (i, frame) in decoder.into_frames().enumerate() {
            let frame = frame?;
            if !progress(i + 1) {
                return Err(AnimationError::Cancelled);
            }
            let (num, den) = frame.delay().numer_denom_ms();
            let delay_ms = ((u64::from(num) + u64::from(den) / 2) / u64::from(den)).max(1);
            let pixels = frame.into_buffer();
            if pixels.dimensions() != dimensions {
                return Err(AnimationError::InvalidPixels);
            }
            validate_size::<P>(doc.geometry, i + 1)?;
            doc.frames.push(AnimationFrameData {
                delay_ms,
                pixels: P::store(&mut doc.cache, pixels.into_raw())?,
                hold: false,
            });
        }
        if doc.frames.is_empty() {
            return Err(AnimationError::Empty);
        }
        Ok(doc)
    }

    pub fn export(&self, format: AnimationFormat) -> Result<Vec<u8>, CodecError> {
        let mut writer = AnimationWriter::new(
            Cursor::new(Vec::new()),
            format,
            self.geometry,
            self.loop_count,
            100,
        )?;
        for frame in &self.frames {
            let pixels = frame
                .pixels
                .read()
                .map_err(|e| CodecError::Encoder(e.to_string()))?;
            writer.write_distinct(&pixels, frame.delay_ms)?;
        }
        Ok(writer.finish()?.into_inner())
    }

    pub fn draw(
        &mut self,
        indices: &[usize],
        annotations: &AnnotationDocument,
        layer: Option<(&RgbaImage, i32, i32)>,
    ) -> Result<(), AnimationError> {
        self.draw_layers(
            indices,
            annotations,
            layer.map(|(img, x, y)| (img, x, y, 255)).as_slice(),
        )
    }

    pub fn draw_layers(
        &mut self,
        indices: &[usize],
        annotations: &AnnotationDocument,
        layers: &[(&RgbaImage, i32, i32, u8)],
    ) -> Result<(), AnimationError> {
        let (w, h) = (self.geometry.width, self.geometry.height);
        self.validate_indices(indices)?;
        self.edit_frames(indices.iter().copied(), self.geometry, |src| {
            let mut data = src.into_owned();
            annotations.render_rgba(w, h, &mut data)?;
            for &(src, x, y, opacity) in layers {
                ritsukage_annotation_core::overlay_opacity(w, h, &mut data, src, x, y, opacity);
            }
            Ok(data)
        })
    }

    pub fn export_frame(&self, index: usize, path: impl AsRef<Path>) -> Result<(), AnimationError> {
        let frame = self.frames.get(index).ok_or(AnimationError::InvalidFrame)?;
        let image = RgbaImage::from_raw(
            self.geometry.width,
            self.geometry.height,
            frame.pixels.read()?.into_owned(),
        )
        .ok_or(AnimationError::InvalidPixels)?;
        image.save(path).map_err(AnimationError::Image)
    }

    pub fn import(&mut self, bytes: &[u8], insert_index: usize) -> Result<usize, AnimationError> {
        self.import_reader(Cursor::new(bytes), insert_index)
    }
    pub fn import_path(
        &mut self,
        path: &Path,
        insert_index: usize,
    ) -> Result<usize, AnimationError> {
        self.import_reader(BufReader::new(fs::File::open(path)?), insert_index)
    }
    fn import_reader(
        &mut self,
        reader: impl BufRead + Seek,
        insert_index: usize,
    ) -> Result<usize, AnimationError> {
        if insert_index > self.frames.len() {
            return Err(AnimationError::InvalidFrame);
        }
        let mut imported = Self::decode_reader(reader, self.cache.clone(), |_| true)?;
        let count = imported.frames.len();
        validate_size::<P>(self.geometry, self.frames.len() + count)?;
        for frame in &mut imported.frames {
            fit_frame(frame, imported.geometry, self.geometry, &mut imported.cache)?;
        }
        self.cache = imported.cache;
        self.commit();
        self.frames
            .splice(insert_index..insert_index, imported.frames);
        Ok(count)
    }

    /// Prepare an independent worker sharing the document's pixel cache. No
    /// frame or history changes become visible until the entire batch succeeds.
    pub fn prepare_import(
        &self,
        paths: Vec<PathBuf>,
        mut progress: impl FnMut(usize) -> bool,
    ) -> impl FnOnce() -> Result<Self, AnimationError> {
        let cache = self.cache.clone();
        let geometry = self.geometry;
        let existing = self.frames.len();
        move || {
            let mut batch = Self::empty((geometry.width, geometry.height), cache)?;
            for path in paths {
                let base = batch.frames.len();
                let mut part =
                    Self::decode_reader(BufReader::new(fs::File::open(path)?), batch.cache, |n| {
                        progress(base + n)
                    })?;
                let count = base + part.frames.len();
                validate_size::<P>(geometry, existing + count)?;
                if part.geometry != geometry {
                    for frame in &mut part.frames {
                        if !progress(count) {
                            return Err(AnimationError::Cancelled);
                        }
                        fit_frame(frame, part.geometry, geometry, &mut part.cache)?;
                    }
                } else if !progress(count) {
                    return Err(AnimationError::Cancelled);
                }
                batch.cache = part.cache;
                batch.frames.append(&mut part.frames);
            }
            Ok(batch)
        }
    }

    pub fn insert_import(&mut self, batch: Self, index: usize) -> Result<usize, AnimationError> {
        if batch.geometry != self.geometry {
            return Err(AnimationError::InvalidDimensions);
        }
        if index > self.frames.len() || batch.frames.is_empty() {
            return Err(AnimationError::InvalidFrame);
        }
        let count = batch.frames.len();
        validate_size::<P>(self.geometry, self.frames.len() + count)?;
        self.cache = batch.cache;
        self.commit();
        self.frames.splice(index..index, batch.frames);
        Ok(count)
    }

    pub fn pause_frame(&mut self, index: usize) -> Result<(), AnimationError> {
        if index >= self.frames.len() {
            return Err(AnimationError::InvalidFrame);
        }
        self.commit();
        self.frames[index].hold = true;
        Ok(())
    }

    pub fn extend_static_frames(&mut self) {
        self.commit();
        for frame in &mut self.frames {
            if frame.hold {
                frame.delay_ms = frame.delay_ms.saturating_mul(2);
            }
        }
    }

    pub fn set_iterations(&mut self, iterations: u16) {
        self.commit();
        self.loop_count = iterations;
    }

    pub fn set_delay(&mut self, indices: &[usize], delay_ms: u64) -> Result<(), AnimationError> {
        if delay_ms == 0 {
            return Err(AnimationError::InvalidTransform);
        }
        self.validate_indices(indices)?;
        self.commit();
        for &index in indices {
            self.frames[index].delay_ms = delay_ms;
        }
        Ok(())
    }

    pub fn adjust_delays(
        &mut self,
        indices: &[usize],
        percent: u32,
        offset_ms: i32,
    ) -> Result<(), AnimationError> {
        let selected = self.validated_sorted_indices(indices)?;
        let adjust = |ms: u64| {
            let scaled = (i128::from(ms) * i128::from(percent) + 50) / 100;
            (scaled + i128::from(offset_ms)).clamp(1, 86_400_000) as u64
        };
        if selected
            .iter()
            .any(|&i| adjust(self.frames[i].delay_ms) != self.frames[i].delay_ms)
        {
            self.commit();
            for index in selected {
                let frame = &mut self.frames[index];
                frame.delay_ms = adjust(frame.delay_ms);
            }
        }
        Ok(())
    }

    pub fn reverse_frames(&mut self, indices: &[usize]) -> Result<(), AnimationError> {
        let selected = self.validated_sorted_indices(indices)?;
        self.commit();
        for (&left, &right) in selected
            .iter()
            .zip(selected.iter().rev())
            .take(selected.len() / 2)
        {
            self.frames.swap(left, right);
        }
        Ok(())
    }

    pub fn duplicate(&mut self, indices: &[usize]) -> Result<(), AnimationError> {
        self.validate_indices(indices)?;
        let selected = indices.iter().copied().collect::<BTreeSet<_>>();
        validate_size::<P>(self.geometry, self.frames.len() + selected.len())?;
        self.commit();
        let mut frames = Vec::with_capacity(self.frames.len() + selected.len());
        for (index, frame) in self.frames.iter().cloned().enumerate() {
            frames.push(frame.clone());
            if selected.contains(&index) {
                frames.push(frame);
            }
        }
        self.frames = frames;
        Ok(())
    }

    pub fn delete(&mut self, indices: &[usize]) -> Result<(), AnimationError> {
        self.validate_indices(indices)?;
        let selected = indices.iter().copied().collect::<BTreeSet<_>>();
        if selected.len() >= self.frames.len() {
            return Err(AnimationError::InvalidTransform);
        }
        self.commit();
        self.frames = self
            .frames
            .iter()
            .cloned()
            .enumerate()
            .filter_map(|(index, frame)| (!selected.contains(&index)).then_some(frame))
            .collect();
        Ok(())
    }

    pub fn move_frame(&mut self, from: usize, to: usize) -> Result<(), AnimationError> {
        self.validate_indices(&[from, to])?;
        self.commit();
        let frame = self.frames.remove(from);
        self.frames.insert(to, frame);
        Ok(())
    }

    pub fn move_selected(
        &mut self,
        indices: &[usize],
        direction: i32,
    ) -> Result<Vec<usize>, AnimationError> {
        if direction != -1 && direction != 1 {
            return Err(AnimationError::InvalidTransform);
        }
        let selected = self.validated_sorted_indices(indices)?;
        if (direction < 0 && selected[0] == 0)
            || (direction > 0 && selected[selected.len() - 1] + 1 == self.frames.len())
        {
            return Ok(selected);
        }
        self.commit();
        if direction < 0 {
            for index in &selected {
                self.frames.swap(*index, *index - 1);
            }
        } else {
            for index in selected.iter().rev() {
                self.frames.swap(*index, *index + 1);
            }
        }
        Ok(selected
            .into_iter()
            .map(|index| (index as i32 + direction) as usize)
            .collect())
    }

    pub fn add_blank(&mut self, index: usize, delay_ms: u64) -> Result<(), AnimationError> {
        if index > self.frames.len() || delay_ms == 0 {
            return Err(AnimationError::InvalidFrame);
        }
        validate_size::<P>(self.geometry, self.frames.len() + 1)?;
        let n = self
            .geometry
            .byte_len()
            .map_err(|_| AnimationError::InvalidDimensions)?;
        let pixels = P::store(&mut self.cache, vec![0; n])?;
        self.commit();
        self.frames.insert(
            index,
            AnimationFrameData {
                pixels,
                delay_ms,
                hold: false,
            },
        );
        Ok(())
    }

    pub fn remove_strip(&mut self, rows: bool, start: u32, end: u32) -> Result<(), AnimationError> {
        let size = if rows {
            self.geometry.height
        } else {
            self.geometry.width
        };
        if start >= end || end > size || end - start == size {
            return Err(AnimationError::InvalidTransform);
        }
        let stride = if rows {
            self.geometry.width as usize * 4
        } else {
            4
        };
        let before = start as usize * stride;
        let after = end as usize * stride;
        let mut target = self.geometry;
        if rows {
            target.height -= end - start;
        } else {
            target.width -= end - start;
        }
        self.edit_frames(0..self.frames.len(), target, |data| {
            let mut output =
                Vec::with_capacity(data.len() / size as usize * (size - end + start) as usize);
            for line in data.chunks_exact(size as usize * stride) {
                output.extend_from_slice(&line[..before]);
                output.extend_from_slice(&line[after..]);
            }
            Ok(output)
        })
    }

    pub fn transform(&mut self, options: &TransformOptions) -> Result<(), AnimationError> {
        validate_transform(options, self.geometry)?;
        let crop = options.crop_width.is_some();
        let mut width = options.crop_width.unwrap_or(self.geometry.width);
        let mut height = options.crop_height.unwrap_or(self.geometry.height);
        if options.rotation == 90 || options.rotation == 270 {
            std::mem::swap(&mut width, &mut height);
        }
        let target_width = options.width.unwrap_or_else(|| {
            options.height.map_or(width, |h| {
                ((width as u64 * h as u64 / height as u64).max(1)) as u32
            })
        });
        let target_height = options.height.unwrap_or_else(|| {
            options.width.map_or(height, |w| {
                ((height as u64 * w as u64 / width as u64).max(1)) as u32
            })
        });
        let target = FrameGeometry {
            width: target_width,
            height: target_height,
            format: PixelFormat::Rgba8,
        };
        validate_geometry(target)?;
        validate_size::<P>(target, self.frames.len())?;
        let source = self.geometry;
        let (before, after): (Vec<_>, Vec<_>) = options
            .effects
            .iter()
            .copied()
            .partition(|effect| effect.space == EffectSpace::Source);
        self.edit_frames(0..self.frames.len(), target, |mut pixels| {
            let mut w = source.width;
            let mut h = source.height;
            if crop {
                let x = options.crop_x.unwrap();
                let y = options.crop_y.unwrap();
                let cw = options.crop_width.unwrap();
                let ch = options.crop_height.unwrap();
                pixels = Cow::Owned(crop_pixels(&pixels, w, h, x, y, cw, ch)?);
                w = cw;
                h = ch;
            }
            if !before.is_empty() {
                apply_effects(pixels.to_mut(), w, h, &before)?;
            }
            if options.flip_horizontal {
                flip_horizontal(pixels.to_mut(), w, h);
            }
            if options.flip_vertical {
                flip_vertical(pixels.to_mut(), w, h);
            }
            if options.rotation != 0 {
                let rotated = rotate_pixels(&pixels, w, h, options.rotation)?;
                pixels = Cow::Owned(rotated);
                if options.rotation == 90 || options.rotation == 270 {
                    std::mem::swap(&mut w, &mut h);
                }
            }
            if w != target.width || h != target.height {
                pixels = Cow::Owned(resize_nearest(&pixels, w, h, target.width, target.height));
            }
            if !after.is_empty() {
                apply_effects(pixels.to_mut(), target.width, target.height, &after)?;
            }
            Ok(pixels.into_owned())
        })
    }

    pub fn apply_effects(
        &mut self,
        indices: &[usize],
        effects: &[PixelEffect],
    ) -> Result<(), AnimationError> {
        self.validate_indices(indices)?;
        let g = self.geometry;
        self.edit_frames(indices.iter().copied(), g, |src| {
            let mut pixels = src.into_owned();
            apply_effects(&mut pixels, g.width, g.height, effects)?;
            Ok(pixels)
        })
    }

    pub fn overlay(
        &mut self,
        indices: &[usize],
        bytes: &[u8],
        x: u32,
        y: u32,
    ) -> Result<(), AnimationError> {
        self.validate_indices(indices)?;
        let overlay = read_editing_image(Cursor::new(bytes))?;
        if x >= self.geometry.width || y >= self.geometry.height {
            return Err(AnimationError::InvalidTransform);
        }
        let g = self.geometry;
        self.edit_frames(indices.iter().copied(), g, |src| {
            let mut frame = src.into_owned();
            for oy in 0..overlay.height().min(g.height - y) {
                for ox in 0..overlay.width().min(g.width - x) {
                    let source = overlay.get_pixel(ox, oy).0;
                    let destination = ((y + oy) * g.width + x + ox) as usize * 4;
                    blend_over(&mut frame[destination..destination + 4], source);
                }
            }
            Ok(frame)
        })
    }

    pub fn replace_frames(
        &mut self,
        indices: &[usize],
        bytes: &[u8],
    ) -> Result<(), AnimationError> {
        self.validate_indices(indices)?;
        let replacement = read_editing_image(Cursor::new(bytes))?;
        if replacement.dimensions() != (self.geometry.width, self.geometry.height) {
            return Err(AnimationError::InvalidDimensions);
        }
        let replacement = P::store(&mut self.cache, replacement.into_raw())?;
        self.commit();
        for &index in indices {
            self.frames[index].pixels = Arc::clone(&replacement);
        }
        Ok(())
    }

    /// Identifies the current edit state even while an earlier export is running.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        let current = previous.swap(self);
        self.redo.push(current);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        let current = next.swap(self);
        self.undo.push(current);
        true
    }

    // Stage only frame handles. An I/O failure leaves the document and history
    // unchanged. Identical source handles are transformed once per operation.
    fn edit_frames(
        &mut self,
        indices: impl Iterator<Item = usize>,
        target: FrameGeometry,
        mut edit: impl FnMut(Cow<'_, [u8]>) -> Result<Vec<u8>, AnimationError>,
    ) -> Result<(), AnimationError> {
        let mut frames = self.frames.clone();
        let mut changed = HashMap::new();
        for index in indices {
            let src = &self.frames[index].pixels;
            let key = Arc::as_ptr(src);
            let output = match changed.entry(key) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(P::store(&mut self.cache, edit(src.read()?)?)?)
                }
            };
            frames[index].pixels = Arc::clone(output);
        }
        self.commit_frames(frames);
        self.geometry = target;
        Ok(())
    }

    fn validate_indices(&self, indices: &[usize]) -> Result<(), AnimationError> {
        if indices.is_empty() || indices.iter().any(|index| *index >= self.frames.len()) {
            return Err(AnimationError::InvalidFrame);
        }
        Ok(())
    }

    fn validated_sorted_indices(&self, indices: &[usize]) -> Result<Vec<usize>, AnimationError> {
        self.validate_indices(indices)?;
        let mut values = indices.to_vec();
        values.sort_unstable();
        values.dedup();
        Ok(values)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    fn commit(&mut self) {
        self.commit_frames(self.frames.clone());
    }
    fn commit_frames(&mut self, frames: Vec<AnimationFrameData<P>>) {
        self.next_revision += 1;
        self.undo.push(Snapshot {
            frames: std::mem::replace(&mut self.frames, frames),
            loop_count: self.loop_count,
            geometry: self.geometry,
            revision: std::mem::replace(&mut self.revision, self.next_revision),
        });
        let mut budget = 256 * 1024 * 1024u64;
        let mut new_len = 0;
        // Only charge pixels kept alive exclusively by history. Timing,
        // reordering and duplication share the current document's buffers.
        let mut seen: HashSet<_> = self.frames.iter().map(|f| Arc::as_ptr(&f.pixels)).collect();
        for snapshot in self.undo.iter().rev().take(32) {
            let frames = &snapshot.frames;
            let size = frames
                .iter()
                .filter(|f| seen.insert(Arc::as_ptr(&f.pixels)))
                .map(|f| f.pixels.history_bytes() as u64)
                .sum::<u64>()
                + std::mem::size_of_val(frames.as_slice()) as u64;
            if new_len > 0 && size > budget {
                break;
            }
            budget = budget.saturating_sub(size);
            new_len += 1;
        }
        self.undo.drain(..self.undo.len() - new_len);
        self.redo.clear();
    }
}

fn validate_geometry(geometry: FrameGeometry) -> Result<(), AnimationError> {
    if geometry.width == 0
        || geometry.height == 0
        || (geometry.width as u64 * geometry.height as u64) > 64 * 1024 * 1024
    {
        return Err(AnimationError::InvalidDimensions);
    }
    geometry
        .byte_len()
        .map_err(|_| AnimationError::InvalidDimensions)?;
    Ok(())
}

fn validate_size<P: PixelSource>(
    geometry: FrameGeometry,
    frames: usize,
) -> Result<(), AnimationError> {
    P::validate_size(
        geometry
            .byte_len()
            .map_err(|_| AnimationError::InvalidDimensions)?,
        frames,
    )
}

fn validate_transform(
    options: &TransformOptions,
    geometry: FrameGeometry,
) -> Result<(), AnimationError> {
    if !matches!(options.rotation, 0 | 90 | 180 | 270) {
        return Err(AnimationError::InvalidTransform);
    }
    let has_crop = options.crop_x.is_some()
        || options.crop_y.is_some()
        || options.crop_width.is_some()
        || options.crop_height.is_some();
    if has_crop {
        let (x, y, w, h) = match (
            options.crop_x,
            options.crop_y,
            options.crop_width,
            options.crop_height,
        ) {
            (Some(x), Some(y), Some(w), Some(h)) if w > 0 && h > 0 => (x, y, w, h),
            _ => return Err(AnimationError::InvalidTransform),
        };
        if x.checked_add(w).is_none_or(|right| right > geometry.width)
            || y.checked_add(h)
                .is_none_or(|bottom| bottom > geometry.height)
        {
            return Err(AnimationError::InvalidTransform);
        }
    }
    if options.width == Some(0) || options.height == Some(0) {
        return Err(AnimationError::InvalidTransform);
    }
    Ok(())
}

fn fit_frame<P: PixelSource>(
    frame: &mut AnimationFrameData<P>,
    source: FrameGeometry,
    target: FrameGeometry,
    cache: &mut Cache,
) -> Result<(), AnimationError> {
    validate_geometry(source)?;
    if source == target {
        return Ok(());
    }
    let scaled_w = target.width.min(source.width);
    let scaled_h = ((source.height as u64 * scaled_w as u64 / source.width as u64).max(1)) as u32;
    let (scaled_w, scaled_h) = if scaled_h > target.height {
        (
            ((source.width as u64 * target.height as u64 / source.height as u64).max(1)) as u32,
            target.height,
        )
    } else {
        (scaled_w, scaled_h)
    };
    let scaled = resize_nearest(
        &frame.pixels.read()?,
        source.width,
        source.height,
        scaled_w,
        scaled_h,
    );
    let mut output = vec![
        0;
        target
            .byte_len()
            .map_err(|_| AnimationError::InvalidDimensions)?
    ];
    let left = (target.width - scaled_w) / 2;
    let top = (target.height - scaled_h) / 2;
    for y in 0..scaled_h {
        let source_offset = (y * scaled_w * 4) as usize;
        let destination_offset = ((top + y) * target.width * 4 + left * 4) as usize;
        output[destination_offset..destination_offset + scaled_w as usize * 4]
            .copy_from_slice(&scaled[source_offset..source_offset + scaled_w as usize * 4]);
    }
    frame.pixels = P::store(cache, output)?;
    Ok(())
}

fn crop_pixels(
    pixels: &[u8],
    width: u32,
    _height: u32,
    x: u32,
    y: u32,
    crop_width: u32,
    crop_height: u32,
) -> Result<Vec<u8>, AnimationError> {
    let mut output = vec![0; crop_width as usize * crop_height as usize * 4];
    for row in 0..crop_height {
        let source = ((y + row) * width + x) as usize * 4;
        let destination = row as usize * crop_width as usize * 4;
        output[destination..destination + crop_width as usize * 4]
            .copy_from_slice(&pixels[source..source + crop_width as usize * 4]);
    }
    Ok(output)
}

fn rotate_pixels(
    pixels: &[u8],
    width: u32,
    height: u32,
    rotation: u16,
) -> Result<Vec<u8>, AnimationError> {
    if rotation == 180 {
        let mut output = vec![0; pixels.len()];
        for y in 0..height {
            for x in 0..width {
                let source = ((y * width + x) * 4) as usize;
                let destination = (((height - y - 1) * width + width - x - 1) * 4) as usize;
                output[destination..destination + 4].copy_from_slice(&pixels[source..source + 4]);
            }
        }
        return Ok(output);
    }
    if rotation != 90 && rotation != 270 {
        return Err(AnimationError::InvalidTransform);
    }
    let mut output = vec![0; pixels.len()];
    for y in 0..height {
        for x in 0..width {
            let source = ((y * width + x) * 4) as usize;
            let (dx, dy) = if rotation == 90 {
                (height - y - 1, x)
            } else {
                (y, width - x - 1)
            };
            let destination = ((dy * height + dx) * 4) as usize;
            output[destination..destination + 4].copy_from_slice(&pixels[source..source + 4]);
        }
    }
    Ok(output)
}

fn flip_horizontal(pixels: &mut [u8], width: u32, height: u32) {
    for y in 0..height {
        for x in 0..width / 2 {
            let left = ((y * width + x) * 4) as usize;
            let right = ((y * width + width - x - 1) * 4) as usize;
            for channel in 0..4 {
                pixels.swap(left + channel, right + channel);
            }
        }
    }
}

fn flip_vertical(pixels: &mut [u8], width: u32, height: u32) {
    let row_len = width as usize * 4;
    for y in 0..height / 2 {
        let top = y as usize * row_len;
        let bottom = (height - y - 1) as usize * row_len;
        for index in 0..row_len {
            pixels.swap(top + index, bottom + index);
        }
    }
}

fn resize_nearest(
    pixels: &[u8],
    width: u32,
    height: u32,
    target_width: u32,
    target_height: u32,
) -> Vec<u8> {
    let mut output = vec![0; target_width as usize * target_height as usize * 4];
    for y in 0..target_height {
        let source_y = y as u64 * height as u64 / target_height as u64;
        for x in 0..target_width {
            let source_x = x as u64 * width as u64 / target_width as u64;
            let source = (source_y * width as u64 + source_x) as usize * 4;
            let destination = (y * target_width + x) as usize * 4;
            output[destination..destination + 4].copy_from_slice(&pixels[source..source + 4]);
        }
    }
    output
}

impl PixelEffect {
    /// Apply directly to a live layer, without creating editor history.
    pub fn apply_to(&self, image: &mut RgbaImage) -> Result<(), AnimationError> {
        let (width, height) = image.dimensions();
        apply_effects(image, width, height, std::slice::from_ref(self))
    }
}

fn apply_effects(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    effects: &[PixelEffect],
) -> Result<(), AnimationError> {
    if effects.len() > 64 {
        return Err(AnimationError::InvalidTransform);
    }
    for effect in effects {
        if !effect.amount.is_finite()
            || !(0.0..=1.0).contains(&effect.amount)
            || effect.block_size == 0
            || effect.radius == 0
        {
            return Err(AnimationError::InvalidTransform);
        }
        let x0 = effect.x.min(width);
        let y0 = effect.y.min(height);
        let x1 = effect.x.saturating_add(effect.width).min(width);
        let y1 = effect.y.saturating_add(effect.height).min(height);
        if x0 >= x1 || y0 >= y1 || effect.amount == 0.0 {
            continue;
        }
        match effect.kind {
            PixelEffectKind::Mosaic => effect_mosaic(pixels, width, x0, y0, x1, y1, *effect)?,
            PixelEffectKind::Blur => effect_blur(pixels, width, height, x0, y0, x1, y1, *effect)?,
            PixelEffectKind::Fill => {
                let mut color = effect.color.to_le_bytes();
                if color[3] == 0 {
                    color = [0; 4];
                }
                for y in y0..y1 {
                    let start = (y * width + x0) as usize * 4;
                    let end = (y * width + x1) as usize * 4;
                    for pixel in pixels[start..end].chunks_exact_mut(4) {
                        mix_rgba(pixel, color, effect.amount);
                    }
                }
            }
            PixelEffectKind::Grayscale
            | PixelEffectKind::Invert
            | PixelEffectKind::BrightnessContrast => {
                for y in y0..y1 {
                    for x in x0..x1 {
                        let offset = (y * width + x) as usize * 4;
                        let pixel = &mut pixels[offset..offset + 4];
                        let old: [u8; 4] = pixel
                            .try_into()
                            .map_err(|_| AnimationError::InvalidPixels)?;
                        let (mut r, mut g, mut b) = (old[0] as f32, old[1] as f32, old[2] as f32);
                        match effect.kind {
                            PixelEffectKind::Grayscale => {
                                let gray = (0.299 * r + 0.587 * g + 0.114 * b).round();
                                r = gray;
                                g = gray;
                                b = gray;
                            }
                            PixelEffectKind::Invert => {
                                r = 255.0 - r;
                                g = 255.0 - g;
                                b = 255.0 - b;
                            }
                            PixelEffectKind::BrightnessContrast => {
                                r = ((r - 127.5) * effect.contrast
                                    + 127.5
                                    + effect.brightness * 255.0)
                                    .clamp(0.0, 255.0);
                                g = ((g - 127.5) * effect.contrast
                                    + 127.5
                                    + effect.brightness * 255.0)
                                    .clamp(0.0, 255.0);
                                b = ((b - 127.5) * effect.contrast
                                    + 127.5
                                    + effect.brightness * 255.0)
                                    .clamp(0.0, 255.0);
                            }
                            _ => unreachable!(),
                        }
                        let color = [r.round() as u8, g.round() as u8, b.round() as u8, old[3]];
                        for c in 0..3 {
                            pixel[c] = (f32::from(old[c]) * (1.0 - effect.amount)
                                + f32::from(color[c]) * effect.amount)
                                .round() as u8;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn effect_mosaic(
    pixels: &mut [u8],
    width: u32,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    effect: PixelEffect,
) -> Result<(), AnimationError> {
    let cell = effect.block_size;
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
            let color = [
                (sum[0] / count) as u8,
                (sum[1] / count) as u8,
                (sum[2] / count) as u8,
                (sum[3] / count) as u8,
            ];
            for y in by..ey {
                for x in bx..ex {
                    let o = (y * width + x) as usize * 4;
                    mix_rgba(&mut pixels[o..o + 4], color, effect.amount);
                }
            }
        }
    }
    Ok(())
}

fn effect_blur(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    effect: PixelEffect,
) -> Result<(), AnimationError> {
    let mut blurred = if effect.amount < 1.0 {
        Some(pixels.to_vec())
    } else {
        None
    };
    let output = blurred.as_deref_mut().unwrap_or(pixels);
    ritsukage_annotation_core::apply_blur(
        width,
        height,
        output,
        ritsukage_annotation_core::Rect {
            x: x0 as f32,
            y: y0 as f32,
            width: (x1 - x0) as f32,
            height: (y1 - y0) as f32,
        },
        effect.radius,
    );
    if let Some(blurred) = blurred {
        for (dst, src) in pixels.iter_mut().zip(blurred) {
            *dst = (*dst as f32 * (1.0 - effect.amount) + src as f32 * effect.amount).round() as u8;
        }
    }
    Ok(())
}

fn mix_rgba(pixel: &mut [u8], color: [u8; 4], amount: f32) {
    if amount == 1.0 {
        pixel.copy_from_slice(&color);
        return;
    }
    let old = pixel[3] as f32 * (1.0 - amount);
    let new = color[3] as f32 * amount;
    let alpha = old + new;
    if alpha == 0.0 {
        pixel.fill(0);
        return;
    }
    for c in 0..3 {
        pixel[c] =
            ((pixel[c] as f32 * old + color[c] as f32 * new) / alpha).round_ties_even() as u8;
    }
    pixel[3] = alpha.round_ties_even() as u8;
}

fn blend_over(destination: &mut [u8], source: [u8; 4]) {
    let alpha = source[3] as f32 / 255.0;
    let destination_alpha = destination[3] as f32 / 255.0;
    let out_alpha = alpha + destination_alpha * (1.0 - alpha);
    if out_alpha <= f32::EPSILON {
        destination.fill(0);
        return;
    }
    for channel in 0..3 {
        destination[channel] = ((source[channel] as f32 * alpha
            + destination[channel] as f32 * destination_alpha * (1.0 - alpha))
            / out_alpha)
            .round()
            .clamp(0.0, 255.0) as u8;
    }
    destination[3] = (out_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry() -> FrameGeometry {
        FrameGeometry {
            width: 3,
            height: 2,
            format: PixelFormat::Rgba8,
        }
    }

    #[test]
    fn timing_and_order_edits_preserve_gaps_and_history() {
        let mut doc = AnimationDocument::new(geometry(), 40);
        doc.add_blank(1, 50).unwrap();
        doc.add_blank(2, 90).unwrap();
        let times =
            |doc: &AnimationDocument| doc.frames.iter().map(|f| f.delay_ms).collect::<Vec<_>>();
        doc.adjust_delays(&[0, 2], 150, -10).unwrap();
        assert_eq!(times(&doc), [50, 50, 125]);
        doc.reverse_frames(&[0, 2]).unwrap();
        assert_eq!(times(&doc), [125, 50, 50]);
        assert!(doc.undo() && doc.undo());
        assert_eq!(times(&doc), [40, 50, 90]);
    }

    #[test]
    fn gif_roundtrip_keeps_identical_frames_and_total_plays() {
        let mut doc = AnimationDocument::new(geometry(), 100);
        doc.duplicate(&[0]).unwrap();
        doc.set_delay(&[1], 250).unwrap();
        for plays in [0, 1, 4] {
            doc.set_iterations(plays);
            let encoded = doc.export(AnimationFormat::Gif).unwrap();
            let result = AnimationDocument::decode(&encoded).unwrap();
            assert_eq!(result.loop_count, plays);
            assert_eq!(
                result.frames.iter().map(|f| f.delay_ms).collect::<Vec<_>>(),
                [100, 250]
            );
        }
    }

    #[test]
    fn strip_deletion_joins_the_remaining_pixels_and_is_undoable() {
        let mut doc = AnimationDocument::new(geometry(), 100);
        let frame = Arc::make_mut(&mut doc.frames[0].pixels);
        for (idx, px) in frame.chunks_exact_mut(4).enumerate() {
            px[0] = idx as u8;
        }
        doc.remove_strip(false, 1, 2).unwrap();
        doc.remove_strip(true, 0, 1).unwrap();
        assert_eq!(doc.frames[0].pixels.as_slice(), [3, 0, 0, 0, 5, 0, 0, 0]);
        assert!(doc.undo());
        assert_eq!((doc.geometry.width, doc.geometry.height), (2, 2));
    }

    #[test]
    fn applying_layers_to_selected_frames_is_one_history_operation() {
        let mut doc = AnimationDocument::new(geometry(), 100);
        doc.add_blank(1, 100).unwrap();
        doc.add_blank(2, 100).unwrap();
        let layer = RgbaImage::from_pixel(1, 1, image::Rgba([210, 10, 30, 255]));
        doc.draw_layers(
            &[0, 2],
            &AnnotationDocument::default(),
            &[(&layer, 1, 0, 128)],
        )
        .unwrap();
        assert_eq!(doc.frames[0].pixels[7], 128);
        assert_eq!(doc.frames[1].pixels[7], 0);
        assert_eq!(doc.frames[2].pixels[7], 128);
        assert!(doc.undo());
        assert!(doc.frames.iter().all(|frame| frame.pixels[7] == 0));
    }

    #[test]
    fn source_fill_moves_with_the_image_and_output_fill_stays_in_place() {
        let image = RgbaImage::from_pixel(3, 1, image::Rgba([255; 4]));
        let mut doc = AnimationDocument::from_rgba(image).unwrap();
        let fill = PixelEffect {
            kind: PixelEffectKind::Fill,
            color: u32::from_le_bytes([255, 0, 0, 128]),
            width: 1,
            ..Default::default()
        };
        doc.transform(&TransformOptions {
            flip_horizontal: true,
            effects: vec![
                fill,
                PixelEffect {
                    space: EffectSpace::Output,
                    color: 0,
                    ..fill
                },
            ],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(
            doc.frames[0].pixels.as_slice(),
            [0, 0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 128]
        );
    }

    #[test]
    fn transform_crop_rotate_flip_resize() {
        let mut document = AnimationDocument::new(geometry(), 100);
        for (index, pixel) in Arc::make_mut(&mut document.frames[0].pixels)
            .chunks_exact_mut(4)
            .enumerate()
        {
            pixel[0] = index as u8;
            pixel[3] = 255;
        }
        document
            .transform(&TransformOptions {
                crop_x: Some(1),
                crop_y: Some(0),
                crop_width: Some(2),
                crop_height: Some(2),
                rotation: 90,
                flip_horizontal: false,
                flip_vertical: false,
                width: Some(4),
                height: Some(2),
                effects: Vec::new(),
            })
            .unwrap();
        assert_eq!((document.geometry.width, document.geometry.height), (4, 2));
        assert!(document.undo());
        assert_eq!((document.geometry.width, document.geometry.height), (3, 2));
    }

    #[test]
    fn import_fits_and_preserves_frame_count() {
        let mut source = AnimationDocument::new(
            FrameGeometry {
                width: 1,
                height: 1,
                format: PixelFormat::Rgba8,
            },
            20,
        );
        source.add_blank(1, 30).unwrap();
        let bytes = ritsukage_image_codecs::encode_static(
            ritsukage_image_codecs::StaticFormat::Png,
            &source.frames[0].pixels,
            source.geometry,
            100,
        )
        .unwrap();
        let mut target = AnimationDocument::new(geometry(), 100);
        assert_eq!(target.import(&bytes, 1).unwrap(), 1);
        assert_eq!(target.frames.len(), 2);

        let dir = tempfile::tempdir().unwrap();
        let still = dir.path().join("still.png");
        let animation = dir.path().join("animation.gif");
        fs::write(&still, bytes).unwrap();
        fs::write(&animation, source.export(AnimationFormat::Gif).unwrap()).unwrap();
        let paths = vec![still, animation];
        let cancelled = target.prepare_import(paths.clone(), |n| n < 2)();
        assert!(matches!(cancelled, Err(AnimationError::Cancelled)));
        let batch = target.prepare_import(paths, |_| true)().unwrap();
        assert_eq!(target.insert_import(batch, 1).unwrap(), 3);
        assert_eq!(
            target.frames.iter().map(|f| f.delay_ms).collect::<Vec<_>>(),
            [100, 100, 20, 30, 100]
        );
        assert!(target.undo());
        assert_eq!(target.frames.len(), 2);
    }

    #[test]
    fn effects_and_history_are_real_pixel_operations() {
        let mut document = AnimationDocument::new(
            FrameGeometry {
                width: 2,
                height: 1,
                format: PixelFormat::Rgba8,
            },
            100,
        );
        document.frames[0].pixels = Arc::new(vec![10, 20, 30, 255, 100, 120, 140, 255]);
        document
            .apply_effects(
                &[0],
                &[PixelEffect {
                    kind: PixelEffectKind::Invert,
                    width: 2,
                    height: 1,
                    ..Default::default()
                }],
            )
            .unwrap();
        assert_eq!(&document.frames[0].pixels[..3], &[245, 235, 225]);
        assert!(document.undo());
        assert_eq!(&document.frames[0].pixels[..3], &[10, 20, 30]);
    }
}
