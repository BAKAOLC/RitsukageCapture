use super::*;
use crate::rgscript::layout::Layout;

#[derive(Clone)]
pub(in crate::host) struct CaptureSource {
    target: Target,
    layout: Option<Layout>,
    root: PathBuf,
    scene: Scene,
    fps: u32,
    divisor: u32,
    tone: u8,
}

impl CaptureSource {
    pub(in crate::host) fn new(
        opts: &Options,
        layout: Option<Layout>,
        root: PathBuf,
        scene: Scene,
    ) -> Self {
        Self {
            target: Target {
                cursor: opts.cursor,
                ..opts.target
            },
            layout,
            root,
            scene,
            fps: opts.fps,
            divisor: opts.divisor,
            tone: opts.tone_map,
        }
    }

    fn snapshot(self, needs_hdr: bool, needs_sdr: bool, opts: &Value) -> Result<Frames> {
        let tone = opts
            .get("toneMap")
            .or_else(|| opts.get("tone_map"))
            .map(video::tone_map)
            .transpose()?
            .unwrap_or(self.tone);
        let percent = optional_num(opts, "scalePercent")?;
        if percent.is_some_and(|n| !(1..=100).contains(&n)) {
            return Err(fail(tr!(script_screenshot_scale_range)));
        }
        let scale = |side: u32| match percent {
            Some(p) => proportional(side, p, 100),
            None => (side / self.divisor).max(1),
        };
        #[cfg(any(windows, target_os = "macos"))]
        if needs_hdr || tone == 1 || opts.get("toneMap").is_some() {
            #[cfg(windows)]
            let capture = if let Some(layout) = &self.layout {
                Some(self.scene.snapshot_hdr(
                    layout.clone(),
                    self.root.clone(),
                    self.fps,
                    self.target.cursor,
                    needs_hdr,
                )?)
            } else {
                self.target.snapshot_hdr_if_available().map_err(fail)?
            };
            #[cfg(target_os = "macos")]
            let capture = if self.layout.is_none() && (needs_hdr || desktop::hdr_supported()) {
                Some(self.target.snapshot_hdr_with_alpha().map_err(fail)?)
            } else {
                None
            };
            if let Some((image, alpha)) = capture {
                let (w, h) = (scale(image.width()), scale(image.height()));
                let frame = resize_hdr(image, alpha, w, h);
                let sdr = if needs_sdr {
                    Some(AnimationDocument::from_rgba(preview(&frame, tone)).map_err(fail)?)
                } else {
                    None
                };
                return Ok(Frames {
                    sdr,
                    hdr: Some(frame),
                });
            }
        }
        #[cfg(target_os = "linux")]
        let _ = (tone, needs_sdr);
        if needs_hdr {
            return Err(fail(tr!(script_screenshot_source_lacks_hdr)));
        }
        let image = if let Some(layout) = self.layout {
            self.scene
                .snapshot(layout, self.root, self.fps, self.target.cursor)?
        } else {
            self.target.snapshot().map_err(fail)?
        };
        let (w, h) = image.dimensions();
        let document = AnimationDocument::from_rgba(image).map_err(fail)?;
        let mut settings = opts.clone();
        if (percent.is_some() || self.divisor != 1)
            && settings.get("crop").is_none()
            && settings.get("rotation").is_none()
        {
            if let Some(obj) = settings.as_object_mut() {
                obj.remove("scalePercent");
            }
            if (scale(w), scale(h)) != (w, h) {
                settings["width"] = json!(scale(w));
                settings["height"] = json!(scale(h));
            }
        }
        Ok(Frames {
            sdr: Some(transform(document, &settings)?),
            #[cfg(any(windows, target_os = "macos"))]
            hdr: None,
        })
    }
}

struct Frames {
    sdr: Option<AnimationDocument>,
    #[cfg(any(windows, target_os = "macos"))]
    hdr: Option<desktop::HdrSnapshot>,
}

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Sdr,
    Png,
    Exr,
}

struct Destination<'a> {
    path: PathBuf,
    opts: &'a Value,
    kind: Kind,
    format: String,
}

impl<'a> Destination<'a> {
    fn new(path: PathBuf, opts: &'a Value, batch: bool) -> Result<Self> {
        let color: ColorMode = opts
            .get("color")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(fail)?
            .unwrap_or_default();
        if color == ColorMode::Both
            || color == ColorMode::Hdr
                && ["format", "quality", "background"]
                    .iter()
                    .any(|key| opts.get(*key).is_some())
            || color == ColorMode::Sdr && opts.get("hdrFormat").is_some()
        {
            return Err(fail(tr!(script_screenshot_hdr_destinations)));
        }
        if batch && opts["overwrite"] == true {
            return Err(fail(tr!(script_batch_screenshot_overwrite_forbidden)));
        }
        let key = if color == ColorMode::Hdr {
            "hdrFormat"
        } else {
            "format"
        };
        let format = match opts.get(key) {
            Some(_) => string(opts, key)?,
            None => path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or_default(),
        }
        .to_ascii_lowercase();
        let kind = if color == ColorMode::Hdr {
            match format.as_str() {
                "png" => Kind::Png,
                "exr" => Kind::Exr,
                _ => return Err(fail(tr!(script_screenshot_hdr_formats))),
            }
        } else {
            Kind::Sdr
        };
        Ok(Self {
            path,
            opts,
            kind,
            format,
        })
    }
}

impl Host<'_> {
    fn capture_source(&mut self, opts: &Value) -> Result<CaptureSource> {
        let mut source = if let Some(name) = opts["outputName"].as_str().filter(|s| !s.is_empty()) {
            self.capture_sources
                .get(name)
                .cloned()
                .ok_or_else(|| fail(tr!(script_screenshot_output_not_found, name)))?
        } else {
            let settings =
                ritsukage_settings_core::load_or_default(&ritsukage_settings_core::settings_path())
                    .map_err(fail)?;
            let target = if let Some(target) = opts.get("target") {
                serde_json::from_value(target.clone()).map_err(fail)?
            } else if self.preset.layout.is_some() {
                Target::default()
            } else {
                self.target()?
            };
            let record = &self.preset.record;
            let cursor = record
                .get("cursor")
                .and_then(Value::as_bool)
                .unwrap_or(settings.recording.include_cursor);
            CaptureSource {
                target: Target { cursor, ..target },
                layout: self.preset.layout.clone(),
                root: self.base.clone(),
                scene: self.scene.clone(),
                fps: record
                    .get("fps")
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::from(settings.recording.fps)) as u32,
                divisor: record
                    .get("scale")
                    .or_else(|| settings.panel.get("quick_divisor"))
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .clamp(1, 100) as u32,
                tone: record
                    .get("toneMap")
                    .map(video::tone_map)
                    .transpose()?
                    .unwrap_or(settings.capture.tone_map),
            }
        };
        if let Some(cursor) = opts["includeCursor"].as_bool() {
            source.target.cursor = cursor;
        }
        Ok(source)
    }

    fn encode_capture(
        &self,
        dest: &Destination<'_>,
        frames: &Frames,
        file: &mut tempfile::NamedTempFile,
    ) -> Result<Value> {
        let (w, h) = match dest.kind {
            Kind::Sdr => {
                let doc = frames.sdr.as_ref().unwrap();
                self.write_media(doc, &dest.path, dest.opts, file)?;
                (doc.geometry.width, doc.geometry.height)
            }
            #[cfg(any(windows, target_os = "macos"))]
            kind => {
                let (image, alpha) = frames.hdr.as_ref().unwrap();
                match kind {
                    Kind::Png => ritsukage_recording::write_hdr_png(
                        image,
                        alpha.as_deref(),
                        file.as_file_mut(),
                    ),
                    _ => ritsukage_recording::write_hdr_exr(
                        image,
                        alpha.as_deref(),
                        file.as_file_mut(),
                    ),
                }
                .map_err(fail)?;
                (image.width(), image.height())
            }
            #[cfg(target_os = "linux")]
            _ => return Err(fail(tr!(script_screenshot_hdr_unavailable_linux))),
        };
        let bytes = file.as_file().metadata().map_err(fail)?.len();
        Ok(
            json!({"path":dest.path,"width":w,"height":h,"frames":1,"duration":0,"format":dest.format,"bytes":bytes}),
        )
    }

    pub(in crate::host) fn capture_outputs(
        &mut self,
        output: &Value,
        opts: &Value,
        batch: bool,
    ) -> Result<Value> {
        let mut outputs = Vec::new();
        if batch {
            let entries = output
                .as_array()
                .filter(|o| (1..=16).contains(&o.len()))
                .ok_or_else(|| fail(tr!(specify_1_to_16_outputs)))?;
            for item in entries {
                outputs.push(Destination::new(
                    self.base.join(string(item, "path")?),
                    item,
                    true,
                )?);
            }
        } else {
            let path = output
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| fail(tr!(missing_file_path)))?;
            outputs.push(Destination::new(self.base.join(path), opts, false)?);
        }
        let paths = outputs.iter().map(|d| d.path.clone()).collect::<Vec<_>>();
        let replace = !batch && opts["overwrite"] == true;
        video::reserve_paths(&mut BTreeSet::new(), &paths, replace)?;
        let source = self.capture_source(opts)?;
        let frames = source.snapshot(
            outputs.iter().any(|d| d.kind != Kind::Sdr),
            outputs.iter().any(|d| d.kind == Kind::Sdr),
            opts,
        )?;
        let mut saved = Vec::with_capacity(paths.len());
        let mut staged = Vec::with_capacity(paths.len());
        for dest in &outputs {
            self.control.check()?;
            let mut file = temporary(&dest.path)?;
            saved.push(self.encode_capture(dest, &frames, &mut file)?);
            staged.push(file);
        }
        for (index, (file, path)) in staged.into_iter().zip(&paths).enumerate() {
            if let Err(error) = self
                .control
                .check()
                .and_then(|_| persist(file, path, replace))
            {
                for previous in &paths[..index] {
                    fs::remove_file(previous).map_err(fail)?;
                }
                return Err(error);
            }
        }
        for path in &paths {
            (self.notify)(Event::Saved(path.clone()));
        }
        if self.active.is_none() {
            self.outputs = paths;
        }
        Ok(if batch {
            Value::Array(saved)
        } else {
            saved.pop().unwrap()
        })
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn preview((image, alpha): &desktop::HdrSnapshot, tone: u8) -> RgbaImage {
    let mapper = ritsukage_image_codecs::ToneMapper::new(
        image.reference_white_nits() / image.sdr_white_nits(),
        tone == 0,
    );
    let mut output = RgbaImage::new(image.width(), image.height());
    for (i, (pixel, bytes)) in output
        .pixels_mut()
        .zip(image.as_bytes().as_chunks::<6>().0)
        .enumerate()
    {
        let [a, b, c, d, e, f] = *bytes;
        let [r, g, b] = mapper.rgb([[a, b], [c, d], [e, f]].map(u16::from_le_bytes));
        *pixel = Rgba([r, g, b, alpha.as_ref().map_or(255, |m| m[i])]);
    }
    output
}

// Filter in linear light with associated alpha. Keep both whites and restore
// straight alpha before feeding the PNG, EXR and SDR writers.
#[cfg(any(windows, target_os = "macos"))]
fn resize_hdr(
    image: desktop::HdrImage,
    alpha: Option<Vec<u8>>,
    width: u32,
    height: u32,
) -> desktop::HdrSnapshot {
    use half::f16;
    let (w, h) = (image.width(), image.height());
    if (w, h) == (width, height) {
        return (image, alpha);
    }
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 6);
    let mut mask = alpha
        .as_ref()
        .map(|_| Vec::with_capacity(width as usize * height as usize));
    let bounds =
        |n: u32, src: u32, dst: u32| (u64::from(n) * u64::from(src) / u64::from(dst)) as u32;
    for y in 0..height {
        let rows = bounds(y, h, height)..bounds(y + 1, h, height);
        for x in 0..width {
            let cols = bounds(x, w, width)..bounds(x + 1, w, width);
            let mut sums = [0f32; 3];
            let mut weight = 0.;
            for sy in rows.clone() {
                for sx in cols.clone() {
                    let a = alpha.as_ref().map_or(255, |m| m[(sy * w + sx) as usize]) as f32;
                    weight += a;
                    for (sum, v) in sums.iter_mut().zip(image.pixel_f32(sx, sy)) {
                        *sum += v * a;
                    }
                }
            }
            if let Some(mask) = &mut mask {
                mask.push((weight / (rows.len() * cols.len()) as f32).round() as u8);
            }
            for sample in sums {
                rgb.extend_from_slice(&f16::from_f32(sample / weight.max(1.)).to_le_bytes());
            }
        }
    }
    let scaled = desktop::HdrImage::new(width, height, rgb, image.reference_white_nits())
        .with_sdr_white(image.sdr_white_nits());
    (scaled, mask)
}

#[cfg(all(test, any(windows, target_os = "macos")))]
#[test]
fn scaled_hdr_keeps_linear_highlights_and_window_alpha_for_both_outputs() {
    let raw = [0x4000u16, 0x0000, 0x4800, 0x4800]
        .into_iter()
        .flat_map(|bits| bits.to_le_bytes().repeat(3))
        .collect();
    let source = desktop::HdrImage::new(4, 1, raw, 80.).with_sdr_white(160.);
    let frame = resize_hdr(source, Some(vec![255, 0, 255, 255]), 2, 1);
    assert_eq!(frame.0.pixel_f32(0, 0), [2.; 3]);
    assert_eq!(frame.0.pixel_f32(1, 0), [8.; 3]);
    assert_eq!(frame.0.sdr_white_nits(), 160.);
    assert_eq!(frame.1.as_deref().unwrap(), &[128, 255]);
    let highlights = preview(&frame, 0);
    assert!(highlights[(0, 0)][0] < highlights[(1, 0)][0]);
    assert_eq!(preview(&frame, 1)[(0, 0)].0, [255, 255, 255, 128]);
}
