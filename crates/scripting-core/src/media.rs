use super::*;
#[path = "host/capture.rs"]
mod capture;
pub(super) use capture::CaptureSource;
use image::{imageops, ImageBuffer, Rgba, RgbaImage};
use ritsukage_animation_editor::{
    AnimationDocument, EffectSpace, PixelEffect, PixelEffectKind, TransformOptions,
};
use ritsukage_image_codecs::{write_static, AnimationFormat, AnimationWriter, StaticFormat};
use std::io::Write;

fn optional_int(opts: &Value, key: &str) -> Result<Option<i32>> {
    opts.get(key)
        .map(|v| {
            v.as_f64()
                .filter(|n| n.fract() == 0. && (i32::MIN as f64..=i32::MAX as f64).contains(n))
                .map(|n| n as i32)
                .ok_or_else(|| fail(tr!(script_integer_required, key)))
        })
        .transpose()
}

fn optional_num(opts: &Value, key: &str) -> Result<Option<u32>> {
    optional_int(opts, key)?
        .map(|n| u32::try_from(n).map_err(|_| fail(tr!(script_nonnegative_integer_required, key))))
        .transpose()
}

fn count(opts: &Value, key: &str, default: u32, max: u32) -> Result<u32> {
    let n = optional_num(opts, key)?.unwrap_or(default);
    if !(1..=max).contains(&n) {
        return Err(fail(tr!(script_positive_integer_range, key, max)));
    }
    Ok(n)
}

fn scalar(opts: &Value, key: &str, default: f64, min: f64, max: f64) -> Result<f64> {
    match opts.get(key) {
        None => Ok(default),
        Some(v) => v
            .as_f64()
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| fail(tr!(script_value_range, key, min, max))),
    }
}

fn list<'a>(opts: &'a Value, key: &str, max: usize) -> Result<&'a [Value]> {
    match opts.get(key) {
        None => Ok(&[]),
        Some(Value::Array(items)) if items.len() <= max => Ok(items),
        _ => Err(fail(tr!(script_array_size_limit, key, max))),
    }
}

fn hex_color(text: &str) -> Result<Rgba<u8>> {
    let hex = text
        .strip_prefix('#')
        .filter(|hex| matches!(hex.len(), 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| fail(tr!(script_color_format)))?;
    let [a, r, g, b] = u32::from_str_radix(hex, 16).map_err(fail)?.to_be_bytes();
    Ok(Rgba([r, g, b, if hex.len() == 6 { 255 } else { a }]))
}

pub(super) fn color(text: &str) -> Result<Rgba<u8>> {
    if text == "transparent" {
        return Ok(Rgba([0; 4]));
    }
    hex_color(text)
}

fn canvas(w: u32, h: u32, opts: &Value) -> Result<RgbaImage> {
    if w == 0 || h == 0 || w as u64 * h as u64 > 16 * 1024 * 1024 {
        return Err(fail(tr!(script_invalid_composite_canvas)));
    }
    Ok(RgbaImage::from_pixel(
        w,
        h,
        match opts.get("background") {
            None => Rgba([0; 4]),
            Some(_) => color(string(opts, "background")?)?,
        },
    ))
}

// The script rectangle is signed. Clip its left/top edge here and leave the
// right/bottom edge to the transform, which knows the stage's actual dimensions.
fn effect_axis(rect: &Value, position: &str, size: &str, nested: bool) -> Result<(u32, u32)> {
    let start = optional_int(rect, position)?.unwrap_or_default();
    let extent = match optional_num(rect, size)? {
        Some(n) if n > 0 => n,
        None if !nested => u32::MAX,
        _ => return Err(fail(tr!(script_effect_positive_size_required, size))),
    };
    Ok((
        start.max(0) as u32,
        extent.saturating_sub(start.min(0).unsigned_abs()),
    ))
}

pub(super) fn effects(opts: &Value) -> Result<Vec<PixelEffect>> {
    let entries = list(opts, "effects", 32)?;
    let mut effects = Vec::with_capacity(entries.len());
    for item in entries {
        let kind = match string(item, "kind")? {
            "Invert" => PixelEffectKind::Invert,
            "Gray" | "Grayscale" => PixelEffectKind::Grayscale,
            "Mosaic" => PixelEffectKind::Mosaic,
            "Blur" => PixelEffectKind::Blur,
            "Fill" => PixelEffectKind::Fill,
            "BrightnessContrast" => PixelEffectKind::BrightnessContrast,
            other => return Err(fail(tr!(script_unsupported_effect, other))),
        };
        let space = match item.get("space") {
            None => EffectSpace::Source,
            Some(Value::String(s)) if s == "Source" => EffectSpace::Source,
            Some(Value::String(s)) if s == "Output" => EffectSpace::Output,
            _ => return Err(fail(tr!(script_invalid_effect_space))),
        };
        let rect = match &item["region"] {
            Value::Null => item,
            rect @ Value::Object(_) => rect,
            _ => return Err(fail(tr!(script_rectangular_effect_region_required))),
        };
        let nested = !item["region"].is_null();
        let (x, width) = effect_axis(rect, "x", "width", nested)?;
        let (y, height) = effect_axis(rect, "y", "height", nested)?;
        let color = match item.get("color") {
            None => 0xff000000,
            Some(_) => u32::from_le_bytes(hex_color(string(item, "color")?)?.0),
        };
        let effect = PixelEffect {
            kind,
            space,
            x,
            y,
            width,
            height,
            color,
            amount: scalar(item, "amount", 1., 0., 1.)? as f32,
            block_size: count(item, "blockSize", 8, 4096)?,
            radius: count(item, "radius", 4, 256)?,
            brightness: scalar(item, "brightness", 0., -1., 1.)? as f32,
            contrast: scalar(item, "contrast", 1., 0., 8.)? as f32,
        };
        if width != 0 && height != 0 {
            effects.push(effect);
        }
    }
    Ok(effects)
}

pub(super) fn effect_values(effects: &[PixelEffect]) -> Value {
    Value::Array(
        effects
            .iter()
            .map(|effect| {
                let [r, g, b, a] = effect.color.to_le_bytes();
                let region = match (effect.x, effect.y, effect.width, effect.height) {
                    (0, 0, u32::MAX, u32::MAX) => Value::Null,
                    (x, y, width, height) => json!({
                        "x": x, "y": y,
                        "width": width.min(i32::MAX as u32),
                        "height": height.min(i32::MAX as u32)
                    }),
                };
                json!({
                    "kind": effect.kind,
                    "space": effect.space,
                    "region": region,
                    "amount": effect.amount,
                    "blockSize": effect.block_size,
                    "radius": effect.radius,
                    "color": format!("#{a:02X}{r:02X}{g:02X}{b:02X}"),
                    "brightness": effect.brightness,
                    "contrast": effect.contrast
                })
            })
            .collect(),
    )
}

fn transform(mut doc: AnimationDocument, opts: &Value) -> Result<AnimationDocument> {
    if let Some(index) = optional_num(opts, "frameIndex")? {
        if index as usize >= doc.frames.len() {
            return Err(fail(tr!(frame_index_out_of_range)));
        }
        let frame = doc.frames.swap_remove(index as usize);
        doc.frames = vec![frame];
    }
    let mut transform = TransformOptions {
        width: optional_num(opts, "width")?,
        height: optional_num(opts, "height")?,
        flip_horizontal: opts["flipHorizontal"].as_bool().unwrap_or(false),
        flip_vertical: opts["flipVertical"].as_bool().unwrap_or(false),
        rotation: u16::try_from(optional_num(opts, "rotation")?.unwrap_or_default())
            .map_err(fail)?,
        effects: effects(opts)?,
        ..Default::default()
    };
    if let Some(crop) = opts.get("crop") {
        if !crop.is_object() {
            return Err(fail(tr!(script_rectangular_crop_required)));
        }
        transform.crop_x = optional_num(crop, "x")?;
        transform.crop_y = optional_num(crop, "y")?;
        transform.crop_width = optional_num(crop, "width")?;
        transform.crop_height = optional_num(crop, "height")?;
    } else {
        transform.crop_x = optional_num(opts, "cropX")?;
        transform.crop_y = optional_num(opts, "cropY")?;
        transform.crop_width = optional_num(opts, "cropWidth")?;
        transform.crop_height = optional_num(opts, "cropHeight")?;
    }
    let mut w = transform.crop_width.unwrap_or(doc.geometry.width);
    let mut h = transform.crop_height.unwrap_or(doc.geometry.height);
    if matches!(transform.rotation, 90 | 270) {
        std::mem::swap(&mut w, &mut h);
    }
    if let Some(percent) = optional_num(opts, "scalePercent")? {
        if !(1..=100).contains(&percent) {
            return Err(fail(tr!(script_screenshot_scale_range)));
        }
        transform.width = Some((u64::from(w) * u64::from(percent) / 100).max(1) as u32);
        transform.height = Some((u64::from(h) * u64::from(percent) / 100).max(1) as u32);
    } else if w > 0 && h > 0 {
        match (transform.width, transform.height) {
            (Some(width), None) => transform.height = Some(proportional(h, width, w)),
            (None, Some(height)) => transform.width = Some(proportional(w, height, h)),
            _ => {}
        }
    }
    if transform != TransformOptions::default() {
        doc.transform(&transform).map_err(fail)?;
    }
    Ok(doc)
}

fn proportional(side: u32, target: u32, reference: u32) -> u32 {
    (side as f64 * target as f64 / reference as f64)
        .round_ties_even()
        .max(1.) as u32
}

fn layer_image(mut source: AnimationDocument, layer: &Value) -> Result<RgbaImage> {
    if layer.get("frameIndex").is_none() {
        source.frames.truncate(1);
    }
    let mut doc = transform(source, layer)?;
    let data = doc.frames.pop().unwrap();
    RgbaImage::from_raw(
        doc.geometry.width,
        doc.geometry.height,
        Arc::unwrap_or_clone(data.pixels),
    )
    .ok_or_else(|| fail(tr!(script_invalid_pixel_buffer_length)))
}

fn info(path: &Path, doc: &AnimationDocument) -> Result<Value> {
    Ok(
        json!({"path":path,"width":doc.geometry.width,"height":doc.geometry.height,
        "frames":doc.frames.len(),"duration":doc.frames.iter().map(|f| f.delay_ms).sum::<u64>() as f64/1000.0,
        "format":path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase(),"bytes":fs::metadata(path).map_err(fail)?.len()}),
    )
}

pub(super) fn result(value: Result<Value>, path: &Path) -> Value {
    match value {
        Ok(value) => json!({"ok":true,"value":value}),
        Err(error) => {
            json!({"ok":false,"error":{"code":"operationFailed","path":path,"message":error.to_string()}})
        }
    }
}

fn persist(mut file: tempfile::NamedTempFile, path: &Path, replace: bool) -> Result<()> {
    file.flush().map_err(fail)?;
    if replace {
        file.persist(path).map_err(fail)?;
    } else {
        file.persist_noclobber(path).map_err(fail)?;
    }
    Ok(())
}

fn temporary(path: &Path) -> Result<tempfile::NamedTempFile> {
    let parent = path
        .parent()
        .ok_or_else(|| fail(tr!(script_output_directory_required)))?;
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent).map_err(fail)?;
        tempfile::NamedTempFile::new_in(parent).map_err(fail)
    } else {
        tempfile::NamedTempFile::new_in(".").map_err(fail)
    }
}

impl Host<'_> {
    fn save_media(&mut self, doc: AnimationDocument, path: &Path, opts: &Value) -> Result<Value> {
        let mut file = temporary(path)?;
        self.write_media(&doc, path, opts, &mut file)?;
        self.control.check()?;
        persist(file, path, opts["overwrite"].as_bool().unwrap_or(false))?;
        (self.notify)(Event::Saved(path.to_owned()));
        self.outputs = vec![path.to_owned()];
        info(path, &doc)
    }
    fn write_media(
        &self,
        doc: &AnimationDocument,
        path: &Path,
        opts: &Value,
        file: &mut tempfile::NamedTempFile,
    ) -> Result<()> {
        let ext = opts["format"]
            .as_str()
            .or_else(|| path.extension()?.to_str())
            .unwrap_or_default()
            .to_lowercase();
        let kind = match ext.as_str() {
            "gif" => Some(AnimationFormat::Gif),
            "webp" => Some(AnimationFormat::WebP),
            "apng" => Some(AnimationFormat::Apng),
            _ => None,
        };
        let quality = optional_num(opts, "quality")?.unwrap_or(90);
        if quality > 100 {
            return Err(fail(tr!(script_image_quality_range)));
        }
        let mut quality = quality as u8;
        if ext == "webp" && opts["lossless"].as_bool().unwrap_or(true) {
            quality = 100;
        }
        if let Some(kind) = kind {
            let mut writer =
                AnimationWriter::new(file, kind, doc.geometry, doc.loop_count, quality)
                    .map_err(fail)?;
            for frame in &doc.frames {
                self.control.check()?;
                writer
                    .write_distinct(&frame.pixels, frame.delay_ms)
                    .map_err(fail)?;
            }
            writer.finish().map_err(fail)?;
        } else {
            let kind = match ext.as_str() {
                "jpg" | "jpeg" => StaticFormat::Jpeg,
                "png" => StaticFormat::Png,
                "bmp" => StaticFormat::Bmp,
                "avif" => StaticFormat::Avif,
                _ => return Err(fail(tr!(unknown_image_format))),
            };
            let mut pixels = std::borrow::Cow::Borrowed(doc.frames[0].pixels.as_slice());
            if matches!(kind, StaticFormat::Jpeg) {
                let bg = color(opts["background"].as_str().unwrap_or("#ffffff"))?;
                if pixels.chunks_exact(4).any(|pixel| pixel[3] != 255) {
                    for pixel in pixels.to_mut().chunks_exact_mut(4) {
                        let alpha = u16::from(pixel[3]);
                        for (v, b) in pixel[..3].iter_mut().zip(bg.0) {
                            *v = ((u16::from(*v) * alpha + u16::from(b) * (255 - alpha) + 127)
                                / 255) as u8;
                        }
                        pixel[3] = 255;
                    }
                }
            }
            write_static(file, kind, &pixels, doc.geometry, quality).map_err(fail)?;
        }
        Ok(())
    }

    fn sheet(&mut self, doc: AnimationDocument, path: &Path, opts: &Value) -> Result<Value> {
        let first = optional_num(opts, "firstFrame")?.unwrap_or(0);
        if first as usize >= doc.frames.len() {
            return Err(fail(tr!(frame_index_out_of_range)));
        }
        let step = count(opts, "frameStep", 1, i32::MAX as u32)?;
        let len = (doc.frames.len() as u32 - first).div_ceil(step).min(count(
            opts,
            "maxFrames",
            64,
            1024,
        )?);
        let cols = count(opts, "columns", 4, 128)?.min(len);
        let w = optional_num(opts, "thumbnailWidth")?.unwrap_or(160);
        let h = optional_num(opts, "thumbnailHeight")?.unwrap_or(120);
        let mut sheet = canvas(
            cols.saturating_mul(w),
            len.div_ceil(cols).saturating_mul(h),
            opts,
        )?;
        let width = doc.geometry.width;
        let height = doc.geometry.height;
        let (tw, th) = if u64::from(width) * u64::from(h) >= u64::from(height) * u64::from(w) {
            (w, proportional(height, w, width))
        } else {
            (proportional(width, h, height), h)
        };
        for idx in 0..len {
            self.control.check()?;
            let data = &doc.frames[(first + idx * step) as usize];
            let frame = ImageBuffer::<Rgba<u8>, _>::from_raw(width, height, data.pixels.as_slice())
                .ok_or_else(|| fail(tr!(script_invalid_pixel_buffer_length)))?;
            let thumb = imageops::resize(&frame, tw, th, imageops::FilterType::Triangle);
            imageops::overlay(
                &mut sheet,
                &thumb,
                ((idx % cols) * w + (w - tw) / 2) as i64,
                ((idx / cols) * h + (h - th) / 2) as i64,
            );
        }
        self.save_media(
            AnimationDocument::from_rgba(sheet).map_err(fail)?,
            path,
            opts,
        )
    }

    fn compose(&mut self, path: &Path, opts: &Value) -> Result<Value> {
        let layers = list(opts, "layers", 128)?;
        let mut sheet = canvas(
            optional_num(opts, "width")?.unwrap_or_default(),
            optional_num(opts, "height")?.unwrap_or_default(),
            opts,
        )?;
        for layer in layers {
            self.control.check()?;
            let x = optional_int(layer, "x")?.unwrap_or_default();
            let y = optional_int(layer, "y")?.unwrap_or_default();
            let opacity = scalar(layer, "opacity", 1., 0., 1.)?;
            let source =
                AnimationDocument::open(self.base.join(string(layer, "path")?)).map_err(fail)?;
            let mut rgba = layer_image(source, layer)?;
            if opacity < 1. {
                for px in rgba.pixels_mut() {
                    px[3] = (px[3] as f64 * opacity).round() as u8;
                }
            }
            imageops::overlay(&mut sheet, &rgba, i64::from(x), i64::from(y));
        }
        self.save_media(
            AnimationDocument::from_rgba(sheet).map_err(fail)?,
            path,
            opts,
        )
    }

    fn service(&mut self, action: &str, args: &[Value]) -> Result<Value> {
        let arg = |i: usize| args.get(i).unwrap_or(&Value::Null);
        let base = self.base.clone();
        let path = |i: usize| {
            arg(i)
                .as_str()
                .map(|v| base.join(v))
                .ok_or_else(|| fail(tr!(missing_file_path)))
        };
        match action {
            "files.exists" => Ok(json!(path(0)?.try_exists().map_err(fail)?)),
            "files.createDirectory" => {
                fs::create_dir_all(path(0)?).map_err(fail)?;
                Ok(Value::Null)
            }
            "files.info" => {
                let p = path(0)?;
                let meta = fs::metadata(&p).map_err(fail)?;
                Ok(
                    json!({"path":p,"size":meta.len(),"name":p.file_name().unwrap_or_default().to_string_lossy(),"isDirectory":meta.is_dir()}),
                )
            }
            "files.copy" => {
                let mut src = fs::File::open(path(0)?).map_err(fail)?;
                let dest = path(1)?;
                let mut tmp = temporary(&dest)?;
                io::copy(&mut src, &mut tmp).map_err(fail)?;
                persist(tmp, &dest, arg(2).as_bool().unwrap_or(false))?;
                (self.notify)(Event::Saved(dest));
                Ok(Value::Null)
            }
            "capture.save" | "capture.saveOutputs" => {
                self.capture_outputs(arg(0), arg(1), action == "capture.saveOutputs")
            }
            "media.inspect" => {
                let p = path(0)?;
                info(&p, &AnimationDocument::open(&p).map_err(fail)?)
            }
            "media.process" => {
                let src = AnimationDocument::open(path(0)?).map_err(fail)?;
                let dest = path(1)?;
                self.save_media(transform(src, arg(2))?, &dest, arg(2))
            }
            "image.contactSheet" => {
                let src = AnimationDocument::open(path(0)?).map_err(fail)?;
                let dest = path(1)?;
                self.sheet(src, &dest, arg(2))
            }
            "image.compose" => {
                let dest = path(0)?;
                self.compose(&dest, arg(1))
            }
            _ => Err(fail(tr!(script_unsupported_service, action))),
        }
    }

    pub(super) fn media(&mut self, action: &str, args: &[Value]) -> Result<Value> {
        let path = self
            .base
            .join(args.first().and_then(Value::as_str).unwrap_or_default());
        if action == "media.processMany" {
            let targets = args
                .get(1)
                .and_then(Value::as_array)
                .ok_or_else(|| fail(tr!(script_output_destination_required)))?;
            let source = AnimationDocument::open(&path).map_err(fail)?;
            let mut results = Vec::new();
            for item in targets {
                self.control.check()?;
                let dest = self.base.join(string(item, "path")?);
                let opts = &item["options"];
                results.push(result(
                    transform(source.clone(), opts)
                        .and_then(|doc| self.save_media(doc, &dest, opts)),
                    &dest,
                ));
            }
            Ok(Value::Array(results))
        } else {
            Ok(result(self.service(action, args), &path))
        }
    }
}
