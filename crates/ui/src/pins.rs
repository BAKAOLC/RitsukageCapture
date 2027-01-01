use crate::CaptureApp;
use egui::{Context, Ui};
use image::RgbaImage;
use ritsukage_animation_editor::AnimationDocument;
use ritsukage_settings_core::{mouse::MouseSettings, pins::*, RecognitionSettings};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;

mod annotation;
mod batch;
mod files;
mod groups;
#[cfg(not(target_os = "linux"))]
mod hdr;
mod layout;
mod rich;

mod content {
    use egui::{vec2, ColorImage, Context, TextureHandle, TextureOptions, Ui, Vec2};
    use image::RgbaImage;
    use ritsukage_animation_editor::{AnimationDocument, AnimationFrameData};
    use ritsukage_settings_core::pins::{COLOR, FILES, FORMULA, IMAGES, TEXT};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    pub(super) enum Content {
        Pixels(Raster),
        Text(String),
        Html(Box<super::rich::Document>),
        Files(Vec<PathBuf>, String),
        Color(String, [u8; 4]),
        Formula(String),
    }

    #[derive(Clone, Copy, Default, PartialEq)]
    pub(super) struct Tone {
        gray: bool,
        inverted: bool,
        tenths: i32,
    }
    impl Tone {
        fn change(&mut self, op: u8) {
            match op {
                5 if !self.gray => self.gray = true,
                6 => {
                    self.inverted = !self.inverted;
                    self.tenths = -self.tenths;
                }
                7 => self.tenths += 1,
                8 => self.tenths -= 1,
                _ => *self = Self::default(),
            }
        }
        pub(super) fn rgb(self, rgb: [f32; 3], white: f32) -> [f32; 3] {
            let rgb = if self.gray {
                let [r, g, b] = rgb;
                [0.2126 * r + 0.7152 * g + 0.0722 * b; 3]
            } else {
                rgb
            };
            let offset = self.tenths as f32 * (white / 10.);
            rgb.map(|v| {
                if self.inverted {
                    white - v + offset
                } else {
                    v + offset
                }
            })
        }
    }
    pub(super) struct Raster {
        #[cfg(not(target_os = "linux"))]
        hdr: Option<super::hdr::Source>,
        width: u32,
        height: u32,
        frames: Vec<AnimationFrameData>,
        frame: usize,
        loop_count: u16,
        remaining: u16,
        playing: bool,
        speed: f64,
        live_orientation: u8,
        pub(super) marks_hidden: bool,
        next: Option<Instant>,
        texture: Option<TextureHandle>,
        uploaded: Option<usize>,
        smooth: bool,
        original: Option<(u32, u32, Vec<AnimationFrameData>)>,
        tone: Tone,
        before_tone: Option<Vec<AnimationFrameData>>,
        layers: std::collections::HashMap<usize, super::annotation::Layer>,
        pub(super) output_original: bool,
        pub(super) crop: Option<egui::Rect>,
        pub(super) output_size: Option<(u32, u32)>,
        pub(super) output_opacity: u8,
        pub(super) output_smooth: bool,
    }

    #[derive(serde::Serialize, serde::Deserialize)]
    pub(super) enum StoredContent {
        #[cfg(not(target_os = "linux"))]
        Hdr(super::hdr::Record),
        Image {
            delays: Vec<(u64, bool)>,
            loop_count: u16,
            frame: usize,
            playing: bool,
            original: bool,
        },
        Text(String),
        Html(String, String, bool),
        Files(Vec<PathBuf>),
        Color(String, [u8; 4]),
        Formula(String),
    }
    impl Content {
        pub(super) fn describe(&self) -> StoredContent {
            match self {
                #[cfg(not(target_os = "linux"))]
                Self::Pixels(Raster {
                    hdr: Some(source), ..
                }) => StoredContent::Hdr(source.record()),
                Self::Pixels(p) => StoredContent::Image {
                    delays: p.frames.iter().map(|f| (f.delay_ms, f.hold)).collect(),
                    loop_count: p.loop_count,
                    frame: p.frame,
                    playing: p.playing,
                    original: p.original.is_some(),
                },
                Self::Text(text) => StoredContent::Text(text.clone()),
                Self::Html(doc) => {
                    StoredContent::Html(doc.html.clone(), doc.plain.clone(), doc.ignore)
                }
                Self::Files(paths, _) => StoredContent::Files(paths.clone()),
                Self::Color(text, color) => StoredContent::Color(text.clone(), *color),
                Self::Formula(text) => StoredContent::Formula(text.clone()),
            }
        }
        pub(super) fn write_frames(&self, stream: &mut impl std::io::Write) -> std::io::Result<()> {
            use image::ImageEncoder;
            let Self::Pixels(p) = self else {
                return Ok(());
            };
            #[cfg(not(target_os = "linux"))]
            if let Some(source) = &p.hdr {
                return source.write(stream);
            }
            let mut bytes = Vec::new();
            let mut encode = |w, h, frames: &[AnimationFrameData]| -> std::io::Result<()> {
                for frame in frames {
                    bytes.clear();
                    image::codecs::png::PngEncoder::new(&mut bytes)
                        .write_image(&frame.pixels, w, h, image::ExtendedColorType::Rgba8)
                        .map_err(std::io::Error::other)?;
                    stream.write_all(&(bytes.len() as u64).to_le_bytes())?;
                    stream.write_all(&bytes)?;
                }
                Ok(())
            };
            encode(p.width, p.height, &p.frames)?;
            if let Some((w, h, frames)) = &p.original {
                encode(*w, *h, frames)?;
            }
            Ok(())
        }
    }
    impl StoredContent {
        pub(super) fn load(self, stream: &mut impl std::io::Read) -> std::io::Result<Content> {
            use std::io::{Error, ErrorKind, Read};
            Ok(match self {
                #[cfg(not(target_os = "linux"))]
                Self::Hdr(record) => {
                    let (source, preview, original) = record.read(stream)?;
                    let mut p = Raster::image(preview);
                    p.hdr = Some(source);
                    if let Some(original) = original {
                        let data = Raster::image(original);
                        p.original = Some((data.width, data.height, data.frames));
                    }
                    Content::Pixels(p)
                }
                Self::Text(s) => Content::Text(s),
                Self::Html(html, plain, ignore) => Content::html(html, plain, ignore),
                Self::Formula(s) => Content::Formula(s),
                Self::Color(s, rgba) => Content::Color(s, rgba),
                Self::Files(paths) => Content::files(paths),
                Self::Image {
                    delays,
                    loop_count,
                    frame,
                    playing,
                    original,
                } => {
                    let invalid = || Error::from(ErrorKind::InvalidData);
                    if frame >= delays.len() {
                        return Err(invalid());
                    }
                    let mut decode = || -> std::io::Result<(u32, u32, Vec<AnimationFrameData>)> {
                        let mut frames = Vec::new();
                        let mut size = None;
                        let mut bytes = Vec::new();
                        for &(delay_ms, hold) in &delays {
                            let mut len = [0; 8];
                            stream.read_exact(&mut len)?;
                            let length = u64::from_le_bytes(len);
                            bytes.clear();
                            if (&mut *stream).take(length).read_to_end(&mut bytes)? as u64 != length
                            {
                                return Err(invalid());
                            }
                            let image = image::load_from_memory_with_format(
                                &bytes,
                                image::ImageFormat::Png,
                            )
                            .map_err(Error::other)?
                            .into_rgba8();
                            if *size.get_or_insert(image.dimensions()) != image.dimensions() {
                                return Err(invalid());
                            }
                            frames.push(AnimationFrameData {
                                delay_ms,
                                hold,
                                pixels: Arc::new(image.into_raw()),
                            });
                        }
                        let (w, h) = size.ok_or_else(invalid)?;
                        Ok((w, h, frames))
                    };
                    let (w, h, frames) = decode()?;
                    let mut p = Raster::new(w, h, frames, loop_count);
                    p.frame = frame;
                    p.playing = playing;
                    if original {
                        p.original = Some(decode()?);
                    }
                    Content::Pixels(p)
                }
            })
        }
    }

    pub(super) fn clipboard(kinds: u8, _hdr: (u8, bool)) -> Result<Content, String> {
        #[cfg(any(windows, target_os = "macos"))]
        if kinds & IMAGES != 0 {
            if let Some(pin) = super::hdr::clipboard(_hdr) {
                return Ok(Content::hdr(pin));
            }
        }
        let mut clipboard = arboard::Clipboard::new().map_err(|err| err.to_string())?;
        if kinds & IMAGES != 0 {
            if let Ok(image) = clipboard.get_image() {
                return RgbaImage::from_raw(
                    image.width as u32,
                    image.height as u32,
                    image.bytes.into_owned(),
                )
                .map(Content::image)
                .ok_or(tr!(pin_invalid_clipboard_image_size).into());
            }
        }
        if let Ok(files) = clipboard.get().file_list() {
            if !files.is_empty() {
                if files.len() == 1 && kinds & IMAGES != 0 {
                    #[cfg(not(target_os = "linux"))]
                    if let Ok(Some(pin)) = super::hdr::open(&files[0], _hdr) {
                        return Ok(Content::hdr(pin));
                    }
                    if let Ok(doc) = AnimationDocument::open(&files[0]) {
                        return Ok(Content::animation(doc));
                    }
                }
                if kinds & FILES != 0 {
                    return Ok(Content::files(files));
                }
            }
        }
        let plain = clipboard.get_text().unwrap_or_default();
        if kinds & TEXT != 0 {
            if let Some(html) = clipboard.get().html().ok().filter(|s| !s.trim().is_empty()) {
                return Ok(Content::html(html, plain, false));
            }
        }
        if let Some(content) = parse_text(plain, kinds) {
            return Ok(content);
        }
        Err(tr!(pin_no_enabled_clipboard_type).into())
    }

    pub(super) fn parse_text(text: String, kinds: u8) -> Option<Content> {
        let t = text.trim();
        if kinds & COLOR != 0 {
            if let Some(color) = ritsukage_settings_core::pins::parse_pin_color(t) {
                return Some(Content::Color(text, color));
            }
        }
        let wrapped = (t.starts_with('$') && t.ends_with('$') && t.len() > 2)
            || (t.starts_with("\\(") && t.ends_with("\\)"))
            || (t.starts_with("\\[") && t.ends_with("\\]"));
        let commands = || {
            !t.as_bytes()
                .windows(3)
                .any(|s| s[0].is_ascii_alphabetic() && s[1..] == *b":\\")
                && t.as_bytes()
                    .windows(2)
                    .any(|s| s[0] == b'\\' && s[1].is_ascii_alphabetic())
        };
        if kinds & FORMULA != 0 && (wrapped || commands()) {
            return Some(Content::Formula(text));
        }
        (kinds & TEXT != 0 && !text.is_empty()).then_some(Content::Text(text))
    }

    impl Content {
        pub(super) fn html(html: String, plain: String, ignore: bool) -> Self {
            Self::Html(Box::new(super::rich::Document::parse(html, plain, ignore)))
        }
        pub(super) fn files(files: Vec<PathBuf>) -> Self {
            let names = files
                .iter()
                .map(|p| p.to_string_lossy())
                .collect::<Vec<_>>()
                .join("\n");
            Self::Files(files, names)
        }
        pub(super) fn text(&self) -> Option<&str> {
            match self {
                Self::Pixels(_) => None,
                Self::Html(doc) => Some(&doc.plain),
                Self::Text(t) | Self::Files(_, t) | Self::Formula(t) | Self::Color(t, _) => Some(t),
            }
        }
        pub(super) fn same(&self, other: &Self) -> bool {
            match (self, other) {
                (Self::Html(a), Self::Html(b)) => a.html == b.html,
                (Self::Pixels(a), Self::Pixels(b)) => {
                    #[cfg(not(target_os = "linux"))]
                    match (&a.hdr, &b.hdr) {
                        (Some(left), Some(right)) => {
                            return a.width == b.width
                                && a.height == b.height
                                && left.matches(right)
                        }
                        (None, None) => {}
                        _ => return false,
                    }
                    a.width == b.width
                        && a.height == b.height
                        && a.frames.len() == b.frames.len()
                        && a.frames
                            .iter()
                            .zip(&b.frames)
                            .all(|(x, y)| x.delay_ms == y.delay_ms && x.pixels == y.pixels)
                }
                _ => {
                    std::mem::discriminant(self) == std::mem::discriminant(other)
                        && self.text() == other.text()
                }
            }
        }
        pub(super) fn image(image: RgbaImage) -> Self {
            Self::Pixels(Raster::image(image))
        }
        #[cfg(not(target_os = "linux"))]
        pub(super) fn hdr(pin: crate::selection::HdrPin) -> Self {
            let mut raster = Raster::image(pin.preview());
            raster.hdr = Some(super::hdr::Source::new(pin));
            Self::Pixels(raster)
        }
        pub(super) fn animation(doc: AnimationDocument) -> Self {
            Self::Pixels(Raster::new(
                doc.geometry.width,
                doc.geometry.height,
                doc.frames,
                doc.loop_count,
            ))
        }
        pub(super) fn size(&self) -> Vec2 {
            match self {
                Self::Pixels(p) => vec2(p.width as f32, p.height as f32),
                Self::Color(_, _) => vec2(236., 116.),
                Self::Formula(text) => vec2(
                    (text.chars().count() as f32 * 14. + 36.).clamp(140., 760.),
                    106.,
                ),
                _ => vec2(440., 320.),
            }
        }
        pub(super) fn description(&self) -> String {
            match self {
                #[cfg(not(target_os = "linux"))]
                Self::Pixels(p) if p.hdr.is_some() => format!("{} × {} · HDR", p.width, p.height),
                Self::Pixels(p) if p.frames.len() > 1 => {
                    tr!(pin_animation_details, p.width, p.height, p.frames.len())
                }
                Self::Pixels(p) => format!("{} × {}", p.width, p.height),
                Self::Files(paths, _) => tr!(pin_file_count, paths.len()),
                Self::Html(doc) => tr!(pin_rich_text_character_count, doc.plain.chars().count()),
                Self::Formula(_) => tr!(latex_formula).into(),
                Self::Color(c, _) => c.clone(),
                Self::Text(t) => tr!(pin_character_count, t.chars().count()),
            }
        }
        pub(super) fn bytes(&self) -> usize {
            match self {
                Self::Pixels(p) => {
                    let bytes = p
                        .frames
                        .iter()
                        .map(|frame| frame.pixels.len())
                        .sum::<usize>();
                    #[cfg(not(target_os = "linux"))]
                    let bytes = bytes + p.hdr.as_ref().map_or(0, super::hdr::Source::bytes);
                    bytes
                }
                Self::Html(doc) => doc.plain.len() + doc.html.len(),
                _ => self.text().unwrap().len(),
            }
        }
        pub(super) fn copy(
            &self,
            ctx: &Context,
            directory: &std::path::Path,
        ) -> Result<(), String> {
            match self {
                Self::Pixels(p) => {
                    #[cfg(not(target_os = "linux"))]
                    if let Some(hdr) = p.hdr_output() {
                        return hdr.copy(ctx, directory);
                    }
                    return crate::selection::pin_copy(ctx, directory, &p.output());
                }
                Self::Html(doc) if !doc.ignore => {
                    return arboard::Clipboard::new()
                        .and_then(|mut cb| cb.set_html(doc.html.as_str(), Some(doc.plain.as_str())))
                        .map_err(|e| e.to_string())
                }
                Self::Files(files, _)
                    if arboard::Clipboard::new()
                        .and_then(|mut cb| cb.set().file_list(files))
                        .is_ok() => {}
                _ => ctx.copy_text(self.text().unwrap().to_owned()),
            }
            Ok(())
        }
        pub(super) fn save_to(&self, directory: &std::path::Path, id: u64) -> Result<(), String> {
            let name = format!("pin-{id}");
            let path = crate::unique_output_path(directory, &name, self.extension());
            self.write(&path)
        }
        pub(super) fn extension(&self) -> &'static str {
            match self {
                Self::Pixels(_) => "png",
                Self::Html(doc) if !doc.ignore => "html",
                Self::Formula(_) => "tex",
                _ => "txt",
            }
        }
        pub(super) fn write(&self, path: &std::path::Path) -> Result<(), String> {
            match self {
                Self::Html(doc)
                    if path.extension().is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm")
                    }) =>
                {
                    std::fs::write(path, &doc.html).map_err(|err| err.to_string())
                }
                Self::Pixels(p) => {
                    #[cfg(not(target_os = "linux"))]
                    if let Some(hdr) = p.hdr_output() {
                        return ritsukage_recording::save_hdr_masked_png(
                            &hdr.image,
                            hdr.alpha.as_deref(),
                            path,
                        )
                        .map_err(|err| err.to_string());
                    }
                    p.output()
                        .save_with_format(path, image::ImageFormat::Png)
                        .map_err(|err| err.to_string())
                }
                _ => std::fs::write(path, self.text().unwrap()).map_err(|err| err.to_string()),
            }
        }
        pub(super) fn save(
            &self,
            ctx: &Context,
            directory: &std::path::Path,
            quick: bool,
            id: u64,
        ) -> Result<Option<String>, String> {
            if let Self::Pixels(p) = self {
                #[cfg(not(target_os = "linux"))]
                if let Some(hdr) = p.hdr_output() {
                    let path = if quick {
                        Some(hdr.quick_save(ctx, directory)?)
                    } else {
                        hdr.save_as(ctx, directory)?
                    };
                    return Ok(path.map(|path| tr!(editor_saved_to, path.display())));
                }
                let image = p.output();
                let path = if quick {
                    Some(crate::selection::pin_quick_save(ctx, directory, &image)?)
                } else {
                    crate::selection::pin_save_as(ctx, directory, image)?
                };
                return Ok(path.map(|path| tr!(editor_saved_to, path.display())));
            }
            if quick {
                std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
                self.save_to(directory, id)?;
                return Ok(Some(tr!(editor_saved_to, directory.display())));
            }
            let dialog = rfd::FileDialog::new();
            let path = match self {
                Self::Html(doc) if !doc.ignore => dialog
                    .add_filter("HTML", &["html", "htm"])
                    .add_filter(tr!(text), &["txt"])
                    .set_file_name(tr!(pin_html_filename)),
                Self::Formula(_) => dialog
                    .add_filter("LaTeX", &["tex"])
                    .set_file_name(tr!(pin_formula_filename)),
                _ => dialog
                    .add_filter(tr!(text), &["txt"])
                    .set_file_name(tr!(pin_text_filename)),
            }
            .save_file();
            let Some(path) = path else { return Ok(None) };
            self.write(&path)?;
            Ok(Some(tr!(editor_saved_to, path.display())))
        }
    }

    impl Raster {
        fn image(image: RgbaImage) -> Self {
            let (w, h) = image.dimensions();
            Self::new(
                w,
                h,
                vec![AnimationFrameData {
                    pixels: Arc::new(image.into_raw()),
                    delay_ms: 0,
                    hold: false,
                }],
                1,
            )
        }
        fn new(width: u32, height: u32, frames: Vec<AnimationFrameData>, loop_count: u16) -> Self {
            Self {
                #[cfg(not(target_os = "linux"))]
                hdr: None,
                width,
                height,
                playing: frames.len() > 1,
                speed: 1.,
                live_orientation: 0,
                marks_hidden: false,
                frames,
                frame: 0,
                loop_count,
                remaining: loop_count,
                next: None,
                texture: None,
                uploaded: None,
                smooth: false,
                original: None,
                tone: Tone::default(),
                before_tone: None,
                layers: Default::default(),
                output_original: false,
                crop: None,
                output_size: None,
                output_opacity: 100,
                output_smooth: false,
            }
        }
        fn shown_pixels(&self) -> &Arc<Vec<u8>> {
            if self.marks_hidden {
                if let Some(source) = self.layers.get(&self.frame).and_then(|l| l.source.as_ref()) {
                    return source;
                }
            }
            &self.frames[self.frame].pixels
        }
        pub(super) fn batch_image(&self, _color_mode: u8) -> super::batch::Source {
            #[cfg(not(target_os = "linux"))]
            if _color_mode != 0 {
                if let Some(hdr) = &self.hdr {
                    return super::batch::Source::Hdr(
                        hdr.output(false, self.marks_hidden, None, None, 100),
                        _color_mode == 2,
                    );
                }
            }
            super::batch::Source::Pixels((self.width, self.height), self.shown_pixels().clone())
        }
        pub(super) fn show_marks(&mut self, visible: bool) {
            self.marks_hidden = !visible;
            self.uploaded = None;
        }
        fn color_image(&self) -> ColorImage {
            ColorImage::from_rgba_unmultiplied(
                [self.width as usize, self.height as usize],
                self.shown_pixels(),
            )
        }
        pub(super) fn current_image(&self) -> RgbaImage {
            RgbaImage::from_raw(self.width, self.height, self.shown_pixels().to_vec())
                .expect(tr!(pin_decoded_frame_size_mismatch))
        }
        pub(super) fn still(&self) -> bool {
            self.frames.len() == 1
        }
        fn crop_bounds(&self) -> Option<[u32; 4]> {
            let crop = self.crop?;
            let x = (crop.left() * self.width as f32).round() as u32;
            let y = (crop.top() * self.height as f32).round() as u32;
            let (x, y) = (x.min(self.width - 1), y.min(self.height - 1));
            let w = ((crop.width() * self.width as f32).round() as u32).clamp(1, self.width - x);
            let h = ((crop.height() * self.height as f32).round() as u32).clamp(1, self.height - y);
            Some([x, y, w, h])
        }
        #[cfg(not(target_os = "linux"))]
        pub(super) fn hdr_output(&self) -> Option<Arc<crate::selection::HdrPin>> {
            Some(self.hdr.as_ref()?.output(
                self.output_original,
                self.marks_hidden,
                self.crop_bounds(),
                self.output_size,
                self.output_opacity,
            ))
        }
        pub(super) fn output(&self) -> RgbaImage {
            if self.output_original {
                if let Some((w, h, frames)) = &self.original {
                    return RgbaImage::from_raw(*w, *h, frames[self.frame].pixels.as_ref().clone())
                        .unwrap();
                }
                return self.current_image();
            }
            let mut image = if let Some([x, y, w, h]) = self.crop_bounds() {
                let image = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
                    self.width,
                    self.height,
                    self.shown_pixels().as_slice(),
                )
                .unwrap();
                RgbaImage::from_fn(w, h, |px, py| *image.get_pixel(x + px, y + py))
            } else {
                self.current_image()
            };
            if let Some((w, h)) = self.output_size.filter(|size| *size != image.dimensions()) {
                let filter = if self.output_smooth {
                    image::imageops::FilterType::Triangle
                } else {
                    image::imageops::FilterType::Nearest
                };
                image = image::imageops::resize(&image, w, h, filter);
            }
            if self.output_opacity < 100 {
                for alpha in image.as_mut().iter_mut().skip(3).step_by(4) {
                    *alpha = ((*alpha as u16 * self.output_opacity as u16 + 50) / 100) as u8;
                }
            }
            image
        }
        fn snapshot(&mut self) {
            if self.original.is_none() {
                self.original = Some((self.width, self.height, self.frames.clone()));
            }
        }
        pub(super) fn update_live(&mut self, image: RgbaImage, live: &crate::live_pin::LivePin) {
            (self.width, self.height) = image.dimensions();
            self.layers.clear();
            let old = self.original.take();
            let previous =
                std::mem::replace(&mut self.frames[0].pixels, Arc::new(image.into_raw()));
            let previous = old
                .and_then(|(_, _, mut frames)| frames.pop())
                .map_or(previous, |f| f.pixels);
            if let Ok(bytes) = Arc::try_unwrap(previous) {
                live.recycle(bytes);
            }
            self.render_live_frame();
        }
        fn render_live_frame(&mut self) {
            if self.live_orientation != 0 {
                self.snapshot();
                let orientation = self.live_orientation;
                let stride = self.width;
                if orientation & 4 != 0 {
                    std::mem::swap(&mut self.width, &mut self.height);
                }
                let src = &self.frames[0].pixels;
                let rendered = RgbaImage::from_fn(self.width, self.height, |x, y| {
                    let x = if orientation & 1 != 0 {
                        self.width - 1 - x
                    } else {
                        x
                    };
                    let y = if orientation & 2 != 0 {
                        self.height - 1 - y
                    } else {
                        y
                    };
                    let (col, row) = if orientation & 4 != 0 { (y, x) } else { (x, y) };
                    let at = ((row * stride + col) * 4) as usize;
                    image::Rgba(src[at..at + 4].try_into().unwrap())
                });
                self.frames[0].pixels = Arc::new(rendered.into_raw());
            }
            self.uploaded = None;
        }
        pub(super) fn commit_live_frame(&mut self) {
            self.live_orientation = 0;
            self.original = None;
        }
        pub(super) fn transform_live(&mut self, op: u8) {
            // Swap axes first (bit 2), then mirror the output X/Y axes (bits 0/1).
            let old = self.live_orientation;
            self.live_orientation = match op {
                1 | 2 => (((old & 1) << 1) | ((old & 2) >> 1) | ((old ^ 4) & 4)) ^ op,
                3 => old ^ 1,
                4 => old ^ 2,
                _ => 0,
            };
            self.transform(op);
        }
        pub(super) fn transform(&mut self, operation: u8) {
            use image::imageops;
            self.marks_hidden = false;
            self.layers.clear();
            self.tone.change(operation);
            if operation < 5 {
                self.before_tone = None;
            }
            #[cfg(not(target_os = "linux"))]
            if self.hdr.is_some() {
                if operation == 0 {
                    self.original = None;
                } else {
                    self.snapshot();
                }
                let preview = self.hdr.as_mut().unwrap().transform(operation, self.tone);
                (self.width, self.height) = preview.dimensions();
                self.frames[0].pixels = Arc::new(preview.into_raw());
                self.uploaded = None;
                return;
            }
            if operation == 0 {
                if let Some((w, h, frames)) = self.original.take() {
                    self.width = w;
                    self.height = h;
                    self.frames = frames;
                }
            } else if operation >= 5 {
                self.snapshot();
                if self.tone == Tone::default() {
                    if let Some(source) = self.before_tone.take() {
                        self.frames = source;
                    }
                } else {
                    let source = self.before_tone.get_or_insert_with(|| self.frames.clone());
                    for (frame, original) in self.frames.iter_mut().zip(source) {
                        let target = Arc::make_mut(&mut frame.pixels);
                        for (to, from) in target
                            .chunks_exact_mut(4)
                            .zip(original.pixels.chunks_exact(4))
                        {
                            let rgb = self
                                .tone
                                .rgb([from[0] as f32, from[1] as f32, from[2] as f32], 255.);
                            to[..3].copy_from_slice(&rgb.map(|v| v.round_ties_even() as u8));
                        }
                    }
                }
            } else {
                self.snapshot();
                for frame in &mut self.frames {
                    let src = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
                        self.width,
                        self.height,
                        frame.pixels.as_slice(),
                    )
                    .unwrap();
                    let image = match operation {
                        1 => imageops::rotate90(&src),
                        2 => imageops::rotate270(&src),
                        3 => imageops::flip_horizontal(&src),
                        4 => imageops::flip_vertical(&src),
                        _ => unreachable!(),
                    };
                    frame.pixels = Arc::new(image.into_raw());
                }
                if matches!(operation, 1 | 2) {
                    std::mem::swap(&mut self.width, &mut self.height);
                }
            }
            self.uploaded = None;
        }
        pub(super) fn marks(&self) -> &[crate::selection::ink::Mark] {
            self.layers
                .get(&self.frame)
                .map_or(&[], |layer| &layer.marks)
        }
        pub(super) fn can_undo(&self) -> bool {
            self.layers.get(&self.frame).is_some_and(|l| l.can_undo())
        }
        pub(super) fn apply(&mut self, ctx: &Context, change: super::annotation::Edit) {
            self.snapshot();
            self.tone = Tone::default();
            self.before_tone = None;
            self.layers.entry(self.frame).or_default().edit(
                ctx,
                change,
                self.width,
                self.height,
                &mut self.frames[self.frame].pixels,
            );
            #[cfg(not(target_os = "linux"))]
            if let Some(source) = &mut self.hdr {
                source.paint(
                    ctx,
                    &self.layers[&self.frame].marks,
                    &self.frames[self.frame].pixels,
                );
            }
            self.uploaded = None;
        }
        pub(super) fn pause(&mut self) {
            self.playing = false;
            self.next = None;
        }
        pub(super) fn alpha(&self, uv: egui::Pos2) -> u8 {
            let x = ((uv.x * self.width as f32) as u32).min(self.width - 1);
            let y = ((uv.y * self.height as f32) as u32).min(self.height - 1);
            self.shown_pixels()[((y * self.width + x) * 4 + 3) as usize]
        }
        pub(super) fn sleep(&mut self) {
            self.texture = None;
            self.uploaded = None;
            self.next = None;
        }
        fn delay(&self) -> Duration {
            Duration::from_millis(self.frames[self.frame].delay_ms.max(1)).div_f64(self.speed)
        }
        fn tick(&mut self, now: Instant) -> Option<Duration> {
            if !self.playing {
                return None;
            }
            let mut next = self.next.unwrap_or_else(|| now + self.delay());
            while now >= next {
                if self.frame + 1 == self.frames.len() {
                    if self.remaining == 1 {
                        self.playing = false;
                        self.remaining = 0;
                        self.next = None;
                        return None;
                    }
                    self.remaining = self.remaining.saturating_sub(1);
                    self.frame = 0;
                } else {
                    self.frame += 1;
                }
                next += self.delay();
                if now.saturating_duration_since(next) > Duration::from_millis(250) {
                    next = now + self.delay();
                }
            }
            self.next = Some(next);
            Some(next.saturating_duration_since(now))
        }
        pub(super) fn toggle(&mut self) {
            if self.frames.len() > 1 {
                if !self.playing && self.loop_count != 0 && self.remaining == 0 {
                    self.remaining = self.loop_count;
                    self.frame = 0;
                }
                self.playing = !self.playing;
                self.next = None;
            }
        }
        fn seek(&mut self, index: usize) {
            self.frame = index;
            self.pause();
            self.remaining = self.loop_count;
        }
        pub(super) fn animate(&mut self, id: &str) {
            let n = self.frames.len();
            match id {
                "builtin.dynamic.toggle" => self.toggle(),
                "builtin.dynamic.next" => self.seek((self.frame + 1) % n),
                "builtin.dynamic.previous" => self.seek((self.frame + n - 1) % n),
                "builtin.dynamic.speed-up" => self.speed = (self.speed * 1.5).min(8.),
                "builtin.dynamic.speed-down" => self.speed = (self.speed / 1.5).max(0.1),
                "builtin.dynamic.speed-reset" => self.speed = 1.,
                _ => return,
            }
            self.next = None;
        }
        pub(super) fn controls(&mut self, ui: &mut Ui) {
            if self.frames.len() == 1 {
                return;
            }
            let n = self.frames.len();
            let mut index = self.frame + 1;
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr!(previous_frame_short)).clicked() {
                    index = (self.frame + n - 1) % n + 1;
                }
                if ui
                    .button(if self.playing { tr!(pause) } else { tr!(play) })
                    .clicked()
                {
                    self.toggle();
                    index = self.frame + 1;
                }
                if ui.button(tr!(next_frame_short)).clicked() {
                    index = (self.frame + 1) % n + 1;
                }
                ui.add(egui::Slider::new(&mut index, 1..=n).suffix(format!("/{n}")));
            });
            if index != self.frame + 1 {
                self.seek(index - 1);
            }
            ui.horizontal(|ui| {
                ui.label(tr!(playback_speed));
                if ui
                    .add(
                        egui::DragValue::new(&mut self.speed)
                            .speed(0.05)
                            .range(0.1..=8.)
                            .suffix("×"),
                    )
                    .changed()
                {
                    self.next = None;
                }
                if ui.button(tr!(reset)).clicked() {
                    self.animate("builtin.dynamic.speed-reset");
                }
            });
        }
        pub(super) fn texture(&mut self, ctx: &Context, smooth: bool) -> egui::TextureId {
            if smooth != self.smooth {
                self.smooth = smooth;
                self.uploaded = None;
            }
            let options = if smooth {
                TextureOptions::LINEAR
            } else {
                TextureOptions::NEAREST
            };
            if let Some(delay) = self.tick(Instant::now()) {
                ctx.request_repaint_after(delay);
            }
            if self.uploaded != Some(self.frame) {
                let max_side = ctx.input(|i| i.max_texture_side) as u32;
                let color = if self.width.max(self.height) > max_side {
                    let scale = max_side as f32 / self.width.max(self.height) as f32;
                    let source = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
                        self.width,
                        self.height,
                        self.shown_pixels().as_slice(),
                    )
                    .unwrap();
                    let preview = image::imageops::resize(
                        &source,
                        ((self.width as f32 * scale) as u32).max(1),
                        ((self.height as f32 * scale) as u32).max(1),
                        image::imageops::FilterType::Triangle,
                    );
                    ColorImage::from_rgba_unmultiplied(
                        [preview.width() as usize, preview.height() as usize],
                        &preview,
                    )
                } else {
                    self.color_image()
                };
                if let Some(texture) = self.texture.as_mut() {
                    texture.set(color, options);
                } else {
                    self.texture = Some(ctx.load_texture("pin", color, options));
                }
                self.uploaded = Some(self.frame);
            }
            self.texture.as_ref().unwrap().id()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn stored_animation_keeps_edits_and_original_pixels() {
            let frames = [10, 40].map(|delay_ms| AnimationFrameData {
                pixels: Arc::new(vec![11, 12, 13, 222, 120, 0, 46, 255]),
                delay_ms,
                hold: false,
            });
            let mut raster = Raster::new(2, 1, frames.into(), 3);
            raster.frame = 1;
            raster.playing = false;
            let original = raster.current_image();
            raster.transform(1);
            let current = raster.current_image();
            let content = Content::Pixels(raster);
            let mut stream = Vec::new();
            content.write_frames(&mut stream).unwrap();
            let Content::Pixels(mut restored) =
                content.describe().load(&mut stream.as_slice()).unwrap()
            else {
                panic!()
            };
            assert_eq!(
                (restored.frame, restored.loop_count, restored.playing),
                (1, 3, false)
            );
            assert_eq!(restored.frames[1].delay_ms, 40);
            assert_eq!(restored.output(), current);
            restored.output_original = true;
            assert_eq!(restored.output(), original);
        }
        #[test]
        fn live_frame_rotation_and_reflections_remain_applied_on_refresh() {
            let image = RgbaImage::from_fn(3, 2, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
            let mut raster = Raster::image(image.clone());
            for operation in [1, 3, 2, 4, 1, 1, 4] {
                raster.transform_live(operation);
                let mut update = Raster::image(image.clone());
                update.live_orientation = raster.live_orientation;
                update.render_live_frame();
                assert_eq!(update.current_image(), raster.current_image());
            }
            let converted = raster.current_image();
            raster.commit_live_frame();
            raster.transform(7);
            raster.transform(0);
            assert_eq!(raster.current_image(), converted);
        }
        #[test]
        fn adjusting_brightness_preserves_alpha_and_reset_restores_clipped_pixels() {
            let original = RgbaImage::from_raw(1, 1, vec![244, 4, 84, 111]).unwrap();
            let mut raster = Raster::image(original.clone());
            raster.transform(7);
            assert_eq!(raster.current_image().as_raw(), &[255, 30, 110, 111]);
            raster.transform(8);
            assert_eq!(raster.current_image(), original);
            raster.transform(7);
            raster.transform(0);
            assert_eq!(raster.current_image(), original);
            raster.transform(8);
            assert_eq!(raster.current_image().as_raw(), &[218, 0, 58, 111]);
        }

        #[test]
        fn stepping_pauses_animation_and_speed_does_not_modify_export_delays() {
            let frames = [15, 30].map(|delay_ms| AnimationFrameData {
                pixels: Arc::new(vec![0; 4]),
                hold: false,
                delay_ms,
            });
            let mut raster = Raster::new(1, 1, frames.into(), 0);
            raster.animate("builtin.dynamic.previous");
            assert_eq!(raster.frame, 1);
            assert!(!raster.playing);
            raster.animate("builtin.dynamic.speed-up");
            assert_eq!(raster.delay(), Duration::from_millis(20));
            assert_eq!(raster.frames[1].delay_ms, 30);
            raster.animate("builtin.dynamic.speed-reset");
            raster.animate("builtin.dynamic.next");
            assert_eq!(raster.frame, 0);
            assert_eq!(raster.delay(), Duration::from_millis(15));
        }
        #[test]
        fn finite_playback_stops_after_final_frame_duration_and_can_replay() {
            let frames = [10, 30].map(|delay_ms| AnimationFrameData {
                pixels: Arc::new(vec![0; 4]),
                hold: false,
                delay_ms,
            });
            let mut p = Raster::new(1, 1, frames.into(), 2);
            let start = Instant::now();
            for (elapsed, frame, wait) in [(0, 0, 10), (10, 1, 30), (45, 0, 5), (50, 1, 30)] {
                assert_eq!(
                    p.tick(start + Duration::from_millis(elapsed)),
                    Some(Duration::from_millis(wait))
                );
                assert_eq!(p.frame, frame);
            }
            assert_eq!(p.tick(start + Duration::from_millis(80)), None);
            assert_eq!(p.frame, 1);
            p.toggle();
            assert_eq!(p.frame, 0);
            assert!(p.playing);
        }
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
enum PinName {
    Screenshot,
    Clipboard,
    User(String),
}
impl PinName {
    fn label(&self) -> &str {
        match self {
            Self::Screenshot => crate::Tool::Screenshot.title(),
            Self::Clipboard => tr!(clipboard),
            Self::User(name) => name,
        }
    }

    fn edit(&mut self, ui: &mut Ui) {
        let mut text = std::borrow::Cow::Borrowed(self.label());
        if ui
            .add(egui::TextEdit::singleline(&mut text).desired_width(135.))
            .changed()
        {
            *self = Self::User(text.into_owned());
        }
    }
}
mod window {
    use super::{Content, PinName};
    use super::{MouseSettings, PinsSettings, RecognitionSettings};
    use crate::input_runtime::Scope;
    use crate::selection::Mode;
    use egui::{
        pos2, vec2, Color32, Context, Event, Key, MouseWheelUnit, PointerButton, Pos2, Rect, Sense,
        Ui, Vec2, ViewportBuilder, ViewportCommand, ViewportId, WindowLevel,
    };
    use ritsukage_settings_core::{
        mouse::{Gesture, GestureKind as Kind, MouseAction as Action, ALT, CTRL, META, SHIFT},
        pins::{LOCK_DROP, LOCK_KEY_CLOSE, LOCK_MOVE, LOCK_POINTER_CLOSE},
    };
    use std::{
        path::PathBuf,
        sync::{mpsc::Receiver, Arc},
        time::{Duration, Instant},
    };

    const INSET: Vec2 = Vec2::splat(15.);

    pub(super) struct Pin {
        pub id: u64,
        pub name: PinName,
        pub group: String,
        pub content: Content,
        pub(super) live: Option<crate::live_pin::LivePin>,
        pub visible: bool,
        pub(super) hidden_in_group: bool,
        pub selected: bool,
        pub passthrough: bool,
        pub edit: Option<image::RgbaImage>,
        pub(super) locked: bool,
        topmost: bool,
        opacity: f32,
        zoom: f32,
        scroll: Vec2,
        normal_view: Option<(f32, Vec2)>,
        thumbnail_zoom: Option<f32>,
        before_reset: (f32, f32),
        natural_size: Vec2,
        monitor: Vec2,
        monitor_origin: Pos2,
        shadow: bool,
        shade_started: Instant,
        position: Option<Pos2>,
        thumbnail: Option<Rect>,
        selecting: Option<Pos2>,
        select_region: bool,
        document_selected: bool,
        prefs: Arc<PinsSettings>,
        output_directory: Arc<PathBuf>,
        pub(super) requests: Vec<Request>,
        pub(super) capture_origin: Option<(i32, i32)>,
        pub(super) focus: bool,
        pub(super) flash: Option<Instant>,
        pub(super) through_pixels: bool,
        scale: f32,
        dragging: Option<(PointerButton, Action)>,
        resize: Option<(Rect, Pos2, Vec2, f32)>,
        pending_click: Option<(Action, Pos2, Instant)>,
        title: bool,
        editing_title: bool,
        annotation: bool,
        brush: super::annotation::Brush,
        toolbar_pos: Option<Pos2>,
        toolbar_expanded: bool,
        menu_focused: bool,
        files: super::files::Grid,
        menu_file: Option<usize>,
        selectable: Option<bool>,
        measured: Option<bool>,
        ocr: TextRecognition,
        translation: crate::translation::PinTranslation,
        pub(super) alternate: Option<Box<Content>>,
        document_frame: Option<Receiver<image::RgbaImage>>,
        pub(super) batch_frame: Option<std::sync::mpsc::Sender<image::RgbaImage>>,
        translated: bool,
        shake: Shake,
        menu_pos: Option<Pos2>,
        message: Option<(String, Instant)>,
        #[cfg(windows)]
        drag_folder: Option<tempfile::TempDir>,
    }
    #[derive(serde::Serialize, serde::Deserialize)]
    pub(super) struct StoredPin {
        pub id: u64,
        name: PinName,
        group: String,
        pub(super) visible: bool,
        #[serde(default)]
        hidden_in_group: bool,
        locked: bool,
        topmost: bool,
        passthrough: bool,
        #[serde(default)]
        shadow: Option<bool>,
        #[serde(default)]
        selectable: Option<bool>,
        title: bool,
        opacity: u8,
        zoom: f32,
        scale: f32,
        scroll: [f32; 2],
        position: Option<[f32; 2]>,
        thumbnail: Option<[[f32; 2]; 2]>,
        normal_view: Option<(f32, [f32; 2])>,
        thumbnail_zoom: Option<f32>,
        content: super::content::StoredContent,
        #[serde(default)]
        alternate: Option<super::content::StoredContent>,
        #[serde(default)]
        translated: bool,
    }
    impl StoredPin {
        pub(super) fn read(
            self,
            stream: &mut impl std::io::Read,
            prefs: Arc<PinsSettings>,
            directory: Arc<PathBuf>,
        ) -> std::io::Result<Pin> {
            let content = self.content.load(stream)?;
            let mut pin = Pin::new(self.id, self.name, content, prefs, directory);
            pin.alternate = self
                .alternate
                .map(|image| image.load(stream).map(Box::new))
                .transpose()?;
            pin.translated = self.translated;
            pin.group = self.group;
            pin.visible = self.visible;
            pin.hidden_in_group = self.hidden_in_group;
            pin.locked = self.locked;
            pin.topmost = self.topmost;
            pin.passthrough = self.passthrough;
            pin.shadow &= self.shadow.unwrap_or(true);
            pin.selectable = self.selectable;
            pin.title = self.title;
            pin.opacity = f32::from(self.opacity);
            pin.scale = self.scale;
            pin.zoom = self.zoom;
            pin.scroll = self.scroll.into();
            pin.position = self.position.map(Into::into);
            pin.thumbnail = self
                .thumbnail
                .map(|[min, max]| Rect::from_min_max(min.into(), max.into()));
            pin.normal_view = self.normal_view.map(|(zoom, scroll)| (zoom, scroll.into()));
            pin.thumbnail_zoom = self.thumbnail_zoom;
            pin.focus = false;
            pin.flash = None;
            if matches!(pin.content, Content::Pixels(_)) {
                pin.natural_size = pin.content.size() / pin.scale;
            }
            pin.sync_output();
            Ok(pin)
        }
    }
    impl Pin {
        pub(super) fn stored(&self) -> StoredPin {
            StoredPin {
                id: self.id,
                name: self.name.clone(),
                group: self.group.clone(),
                visible: self.visible,
                hidden_in_group: self.hidden_in_group,
                locked: self.locked,
                topmost: self.topmost,
                passthrough: self.passthrough,
                shadow: Some(self.shadow),
                selectable: self.selectable,
                title: self.title,
                opacity: self.opacity.round() as u8,
                zoom: self.zoom,
                scale: self.scale,
                scroll: self.scroll.into(),
                position: self.position.map(Into::into),
                thumbnail: self.thumbnail.map(|r| [r.min.into(), r.max.into()]),
                normal_view: self.normal_view.map(|(zoom, scroll)| (zoom, scroll.into())),
                thumbnail_zoom: self.thumbnail_zoom,
                content: self.content.describe(),
                alternate: self.alternate.as_deref().map(Content::describe),
                translated: self.translated,
            }
        }
    }

    pub(super) struct Selection {
        count: usize,
        locked: bool,
        hiding: bool,
        counts: Vec<(usize, usize)>,
    }

    impl Selection {
        pub(super) fn snapshot(pins: &super::Pins) -> Self {
            let mut state = Self {
                count: 0,
                locked: true,
                hiding: !pins.hidden_by_pin.is_empty(),
                counts: Vec::new(),
            };
            for pin in &pins.active {
                if pin.selected {
                    state.count += 1;
                    state.locked &= pin.locked;
                }
                if pin.menu_pos.is_some() && state.counts.is_empty() {
                    state.counts = super::groups::rows(&pins.prefs.groups)
                        .into_iter()
                        .map(|(id, _, _)| pins.group_counts(id))
                        .collect();
                }
            }
            state
        }
    }

    pub(super) enum Request {
        HideOthers,
        Layout(&'static str),
        Settings,
        Scan(Mode),
        CopyFile,
        MovePeers(Vec2),
        OpacityPeers(f32),
        ResetPeers,
        Group,
        MoveGroup(String),
        LockSelection(bool),
        Paste,
        Drop(Vec<PathBuf>),
        Cycle(bool),
        #[cfg(not(windows))]
        Drag,
    }
    #[derive(Default)]
    struct Shake {
        x: Option<f32>,
        direction: f32,
        last: Option<Instant>,
        turns: u8,
    }
    impl Shake {
        fn moved(&mut self, x: f32) -> bool {
            let dx = x - *self.x.get_or_insert(x);
            if dx.abs() < 22. {
                return false;
            }
            self.x = Some(x);
            if self
                .last
                .is_none_or(|t| t.elapsed() > Duration::from_millis(330))
            {
                self.turns = 0;
            } else if dx.signum() != self.direction {
                self.turns += 1;
            }
            self.direction = dx.signum();
            self.last = Some(Instant::now());
            if self.turns >= 3 {
                *self = Self::default();
                true
            } else {
                false
            }
        }
    }
    #[derive(Default)]
    struct TextRecognition {
        receiver: Option<Receiver<Result<Vec<(String, Rect)>, String>>>,
        lines: Vec<(String, Rect)>,
        selected: Option<(usize, usize)>,
        highlight: Vec<(usize, usize, u32)>,
        dialog: Option<String>,
        copy_all: bool,
        recognition: bool,
        menu: bool,
        select_all: bool,
        attempted: bool,
    }
    fn modifiers(keys: egui::Modifiers) -> u8 {
        #[cfg(windows)]
        let meta = unsafe {
            #[link(name = "user32")]
            extern "system" {
                fn GetAsyncKeyState(key: i32) -> i16;
            }
            GetAsyncKeyState(0x5b) < 0 || GetAsyncKeyState(0x5c) < 0
        };
        #[cfg(not(windows))]
        let meta = keys.mac_cmd;
        u8::from(keys.ctrl) * CTRL
            | u8::from(keys.shift) * SHIFT
            | u8::from(keys.alt) * ALT
            | u8::from(meta) * META
    }
    const FULL: Rect = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));

    impl Pin {
        pub(super) fn new(
            id: u64,
            name: PinName,
            content: Content,
            prefs: Arc<PinsSettings>,
            output_directory: Arc<PathBuf>,
        ) -> Self {
            Self {
                id,
                name,
                group: String::new(),
                natural_size: content.size(),
                monitor: vec2(1280., 800.),
                monitor_origin: Pos2::ZERO,
                shadow: prefs.show_window_shadow,
                shade_started: Instant::now(),
                content,
                live: None,
                selected: false,
                visible: true,
                hidden_in_group: false,
                locked: false,
                topmost: prefs.topmost,
                passthrough: false,
                edit: None,
                opacity: prefs.opacity * 100.,
                zoom: 0.,
                scroll: Vec2::ZERO,
                normal_view: None,
                thumbnail_zoom: None,
                before_reset: (1., 100.),
                position: None,
                thumbnail: None,
                selecting: None,
                select_region: false,
                document_selected: false,
                capture_origin: None,
                requests: Vec::new(),
                focus: prefs.activate_on_new_pin,
                flash: prefs.flash_on_new_pin.then(Instant::now),
                through_pixels: false,
                prefs,
                output_directory,
                scale: 1.,
                dragging: None,
                resize: None,
                pending_click: None,
                title: false,
                editing_title: false,
                annotation: false,
                brush: Default::default(),
                toolbar_pos: None,
                toolbar_expanded: false,
                menu_focused: false,
                files: Default::default(),
                menu_file: None,
                selectable: None,
                measured: None,
                ocr: TextRecognition::default(),
                translation: Default::default(),
                alternate: None,
                document_frame: None,
                batch_frame: None,
                translated: false,
                shake: Shake::default(),
                menu_pos: None,
                message: None,
                #[cfg(windows)]
                drag_folder: None,
            }
        }

        pub(super) fn bytes(&self) -> usize {
            self.content.bytes() + self.alternate.as_deref().map_or(0, Content::bytes)
        }
        pub(super) fn sleep(&mut self) {
            if let Some(live) = &mut self.live {
                live.pause(true);
            }
            self.selecting = None;
            self.dragging = None;
            self.pending_click = None;
            self.resize = None;
            self.brush.cancel();
            if let Content::Pixels(raster) = &mut self.content {
                raster.sleep();
            }
        }

        pub(super) fn set_preferences(
            &mut self,
            prefs: Arc<PinsSettings>,
            directory: Arc<PathBuf>,
        ) {
            if self.prefs.show_window_shadow != prefs.show_window_shadow {
                self.shadow = prefs.show_window_shadow;
            }
            self.prefs = prefs;
            self.output_directory = directory;
            self.sync_output();
        }
        fn sync_output(&mut self) {
            let use_view = self.zoom > 0. && (self.thumbnail.is_some() || self.zoom != 1.);
            let crop = use_view.then(|| self.visible_uv());
            let output_size = use_view.then(|| {
                let size = self.extent() * self.scale;
                (size.x.ceil().max(1.) as u32, size.y.ceil().max(1.) as u32)
            });
            if let Content::Pixels(p) = &mut self.content {
                p.crop = crop.filter(|rect| *rect != FULL);
                p.output_size = output_size;
                p.output_smooth = self.prefs.smooth_scaling;
                p.output_opacity = self.opacity.round() as u8;
                p.output_original = self.prefs.output_content == 1;
            }
        }
        fn blocked(&self, mask: u8) -> bool {
            self.locked && self.prefs.lock_restrictions & mask != 0
        }
        fn reset(&mut self) {
            if self.blocked(LOCK_MOVE) {
                return;
            }
            self.zoom = 1.;
            self.opacity = 100.;
            self.scroll = Vec2::ZERO;
            self.sync_output();
        }

        pub(super) fn toggle_reset(&mut self) {
            if self.blocked(LOCK_MOVE) {
                return;
            }
            if self.zoom == 1. && self.opacity == 100. {
                (self.zoom, self.opacity) = self.before_reset;
                self.scroll = Vec2::ZERO;
                self.sync_output();
            } else {
                self.before_reset = (self.zoom, self.opacity);
                self.reset();
            }
        }

        pub(super) fn controls(&mut self, ui: &mut Ui, status: &mut String) {
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.topmost, tr!(always_on_top));
                ui.checkbox(&mut self.locked, tr!(lock_position));
                ui.checkbox(&mut self.passthrough, tr!(click_through))
                    .on_hover_text(tr!(pin_disable_click_through_hint));
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().slider_width = (ui.available_width() - 330.).clamp(64., 120.);
                ui.add(
                    egui::Slider::new(&mut self.opacity, 0.0..=100.0)
                        .integer()
                        .suffix("%")
                        .text(tr!(opacity)),
                );
                if ui.button(tr!(reset_position)).clicked() {
                    self.reset();
                }
                if ui.button(tr!(copy)).clicked() {
                    self.copy(ui.ctx());
                }
                if ui.button(tr!(pin_save_as_dialog)).clicked() {
                    self.save(ui.ctx(), status, false);
                }
            });
            if let Content::Pixels(p) = &mut self.content {
                p.controls(ui);
            }
        }

        fn output_content(&self) -> &Content {
            if self.prefs.output_content == 1 && matches!(self.content, Content::Pixels(_)) {
                if let Some(source) = self
                    .alternate
                    .as_deref()
                    .filter(|item| item.text().is_some())
                {
                    return source;
                }
            }
            &self.content
        }
        fn copy(&mut self, ctx: &Context) -> bool {
            match self.output_content().copy(ctx, &self.output_directory) {
                Ok(()) => true,
                Err(err) => {
                    self.notice(err);
                    false
                }
            }
        }

        fn save(&mut self, ctx: &Context, status: &mut String, quick: bool) {
            match self
                .output_content()
                .save(ctx, &self.output_directory, quick, self.id)
            {
                Ok(Some(message)) | Err(message) => {
                    status.clone_from(&message);
                    self.notice(message);
                }
                Ok(None) => {}
            }
        }

        fn source_size(&self) -> Vec2 {
            self.natural_size * self.thumbnail.unwrap_or(FULL).size()
        }

        fn viewport_limit(&self) -> Vec2 {
            (self.monitor * 0.9).min(Vec2::splat(
                self.prefs.maximum_window_size as f32 / self.scale,
            ))
        }
        fn clamp_zoom(&self, value: f32) -> f32 {
            let pixels = self.content.size();
            let minimum = (24. / pixels.min_elem())
                .min(2048. / pixels.max_elem())
                .min(1.);
            value.clamp(minimum, if self.thumbnail.is_some() { 128. } else { 8. })
        }
        fn visible_uv(&self) -> Rect {
            let region = self.thumbnail.unwrap_or(FULL);
            let size = self.natural_size * self.zoom;
            let min = region.min + self.scroll / size;
            Rect::from_min_max(min, (min + self.extent() / size).min(region.max))
        }
        fn scroll_to(&mut self, offset: Vec2) {
            let max = (self.source_size() * self.zoom - self.extent()).max(Vec2::ZERO);
            self.scroll = offset.clamp(Vec2::ZERO, max);
        }
        fn extent(&self) -> Vec2 {
            (self.source_size() * self.zoom)
                .min(self.viewport_limit())
                .max(Vec2::splat(1.))
        }
        fn measure_document(&mut self, ctx: &Context) {
            let rich = match &self.content {
                Content::Text(_) => false,
                Content::Html(doc) => doc.formatted(),
                _ => return,
            };
            if self.measured == Some(rich) {
                return;
            }
            let minimum = vec2(120., 72.);
            let maximum = (self.monitor * 0.8).min(vec2(800., 720.)).max(minimum);
            let width = maximum.x - 20.;
            let size = match &self.content {
                Content::Html(doc) if rich => doc.measure(ctx, width),
                _ => {
                    let text = self.content.text().unwrap().chars().take(4096).collect();
                    ctx.fonts_mut(|fonts| {
                        fonts.layout(text, egui::FontId::proportional(14.), Color32::BLACK, width)
                    })
                    .size()
                }
            };
            self.natural_size = (size + Vec2::splat(24.)).clamp(minimum, maximum);
            self.measured = Some(rich);
        }
        fn initialize(&mut self, ctx: &Context) {
            self.scale = ctx.pixels_per_point();
            self.monitor = ctx
                .input(|i| i.viewport().monitor_size)
                .unwrap_or(self.monitor);
            let origin = self
                .capture_origin
                .filter(|_| self.prefs.display_position == 0);
            let pointer = ritsukage_desktop::cursor_position().ok();
            let target = origin.or(pointer);
            let mut center = None;
            if let Ok(monitors) = ritsukage_desktop::monitor_details() {
                let monitor = monitors
                    .iter()
                    .find(|m| {
                        self.prefs.display_position != 2
                            && target.is_some_and(|(x, y)| {
                                x >= m.x
                                    && y >= m.y
                                    && x < m.x + m.width as i32
                                    && y < m.y + m.height as i32
                            })
                    })
                    .or_else(|| monitors.iter().find(|m| m.primary));
                if let Some(m) = monitor {
                    self.scale = m.scale_factor.max(0.25) * ctx.zoom_factor();
                    self.monitor = vec2(m.width as f32, m.height as f32) / self.scale;
                    self.monitor_origin = pos2(m.x as f32, m.y as f32) / self.scale;
                    center = Some(pos2(m.x as f32, m.y as f32) / self.scale + self.monitor * 0.5);
                }
            }
            if matches!(self.content, Content::Pixels(_)) {
                self.natural_size = self.content.size() / self.scale;
            } else if let Content::Files(paths, _) = &self.content {
                self.natural_size = self.files.layout(paths.len(), self.monitor);
            } else {
                self.measure_document(ctx);
            }
            self.zoom = if self.prefs.auto_fit && self.capture_origin.is_none() {
                let size = self.source_size();
                let ratio = self.monitor * 0.8 / size;
                ratio.x.min(if size.y > size.x * 4. {
                    1.
                } else {
                    ratio.y.min(1.)
                })
            } else {
                1.
            };
            self.position = origin
                .map(|(x, y)| pos2(x as f32, y as f32) / self.scale)
                .or_else(|| {
                    let center = if self.prefs.display_position == 1 {
                        pointer
                            .map(|(x, y)| pos2(x as f32, y as f32) / self.scale)
                            .or(center)
                    } else {
                        center
                    };
                    center.map(|center| center - self.extent() * 0.5)
                });
        }

        pub(super) fn thumbnail(&mut self, on: bool) {
            let center = if self.zoom > 0. {
                self.visible_uv().center()
            } else {
                FULL.center()
            };
            self.toggle_crop(on, center);
        }

        fn toggle_crop(&mut self, on: bool, anchor: Pos2) {
            if self.blocked(LOCK_MOVE) || on == self.thumbnail.is_some() {
                return;
            }
            if on {
                let standard = vec2(
                    self.prefs.quick_thumbnail_width.unwrap_or(160) as f32,
                    self.prefs.quick_thumbnail_height.unwrap_or(160) as f32,
                );
                let zoom = self
                    .thumbnail_zoom
                    .unwrap_or(if self.zoom > 0. { self.zoom } else { 1. })
                    .max(standard.min_elem() / self.natural_size.min_elem());
                let size = (standard / (self.natural_size * zoom)).min(Vec2::splat(1.));
                let crop = Rect::from_min_size(
                    (anchor - size * 0.5).clamp(Pos2::ZERO, FULL.max - size),
                    size,
                );
                self.set_crop(Some(crop), zoom);
            } else {
                self.thumbnail_zoom = Some(self.zoom);
                self.set_crop(None, self.normal_view.map_or(1., |v| v.0));
            }
        }

        fn set_crop(&mut self, crop: Option<Rect>, zoom: f32) {
            let old = self.thumbnail.unwrap_or(FULL);
            let anchor = crop.unwrap_or(old).center();
            let old_anchor = (anchor - old.min) * self.natural_size * self.zoom - self.scroll;
            if self.thumbnail.is_none() {
                self.normal_view = Some((self.zoom, self.scroll));
            }
            self.thumbnail = crop;
            self.zoom = zoom;
            let scroll = if crop.is_some() {
                Vec2::ZERO
            } else {
                self.normal_view.take().map_or(Vec2::ZERO, |v| v.1)
            };
            self.scroll_to(scroll);
            let new_anchor =
                (anchor - crop.unwrap_or(FULL).min) * self.natural_size * self.zoom - self.scroll;
            if let Some(pos) = &mut self.position {
                *pos += old_anchor - new_anchor;
            }
            self.ocr.selected = None;
            self.ocr.menu = false;
            self.sync_output();
        }
        pub(super) fn arrange(&mut self, ctx: &Context, areas: &[Rect], center: egui::Pos2) {
            let Some(position) = self.position else {
                return;
            };
            let units = if cfg!(target_os = "macos") {
                ctx.zoom_factor()
            } else {
                self.scale
            };
            let bounds = Rect::from_min_size(position * units, self.extent() * units);
            if areas.iter().any(|area| {
                let visible = area.intersect(bounds);
                visible == bounds || (visible.width() >= 33. && visible.height() >= 33.)
            }) {
                return;
            }
            let pos = center / units - self.extent() * 0.5;
            self.position = Some(pos);
            if self.visible {
                ctx.send_viewport_cmd_to(
                    ViewportId::from_hash_of(("pin", self.id)),
                    ViewportCommand::OuterPosition(pos - INSET),
                );
            }
        }
        pub(super) fn pixel_rect(&self) -> Option<Rect> {
            Some(Rect::from_min_size(
                self.position? * self.scale,
                self.extent() * self.scale,
            ))
        }
        pub(super) fn batch_scale(&self, ctx: &Context) -> f32 {
            self.scale / ctx.zoom_factor()
        }
        pub(super) fn can_save_selection(&self) -> bool {
            !self.annotation
        }

        pub(super) fn render_hidden_document(&mut self, ctx: &Context) {
            let Some(tx) = self.batch_frame.take() else {
                return;
            };
            if self.zoom == 0. {
                self.initialize(ctx);
            } else {
                self.measure_document(ctx);
            }
            let mut builder = ViewportBuilder::default()
                .with_visible(false)
                .with_taskbar(false)
                .with_active(false)
                .with_decorations(false)
                .with_clamp_size_to_monitor_size(false)
                .with_inner_size(self.extent());
            if let Some(pos) = self.position {
                builder = builder.with_position(pos);
            }
            let id = ViewportId::from_hash_of(("pin-export", self.id));
            crate::show_viewport(ctx, id, builder, |ui, _| {
                let area = ui.max_rect();
                self.render(ui, area, 1., false);
                super::annotation::send_document_frame(ui, area, tx.clone());
            });
        }
        fn nudge(&mut self, ctx: &Context, pixels: Vec2) {
            if self.move_by_pixels(ctx, pixels) && self.selected {
                self.requests.push(Request::MovePeers(pixels));
            }
        }
        fn adjust_opacity(&mut self, step: f32) {
            if step == 0. {
                return;
            }
            self.apply_opacity_step(step);
            if self.selected {
                self.requests.push(Request::OpacityPeers(step));
            }
        }
        pub(super) fn apply_opacity_step(&mut self, step: f32) {
            let level = (self.opacity / step + 0.5).floor() + 1.;
            self.opacity = (level * step).clamp(0., 100.);
            self.sync_output();
            self.notice(tr!(pin_opacity_percent, self.opacity.round() as u8));
        }
        pub(super) fn move_by_pixels(&mut self, ctx: &Context, pixels: Vec2) -> bool {
            !self.blocked(LOCK_MOVE) && self.arrange_by_pixels(ctx, pixels)
        }
        pub(super) fn arrange_by_pixels(&mut self, ctx: &Context, pixels: Vec2) -> bool {
            let Some(pos) = &mut self.position else {
                return false;
            };
            *pos += pixels / self.scale;
            ctx.send_viewport_cmd_to(
                ViewportId::from_hash_of(("pin", self.id)),
                ViewportCommand::OuterPosition(*pos - INSET),
            );
            true
        }
        fn live_running(&self) -> bool {
            self.live.as_ref().is_some_and(|live| !live.frozen())
        }
        fn convert_live(&mut self) {
            self.live = None;
            if let Content::Pixels(p) = &mut self.content {
                p.commit_live_frame();
            }
        }
        pub(super) fn start_translation(&mut self, ctx: &Context) {
            let source = if self.translated {
                self.alternate.as_deref()
            } else {
                Some(&self.content)
            };
            if let Some(Content::Pixels(image)) = source {
                self.translation.start(ctx, image.current_image());
            }
        }
        pub(super) fn stop_translation(&mut self) {
            self.translation.cancel();
        }
        fn document_pair(&self) -> bool {
            self.alternate
                .as_deref()
                .is_some_and(|other| self.content.text().is_some() || other.text().is_some())
        }
        fn switch_view(&mut self) {
            let document = self.document_pair();
            if let Some(other) = &mut self.alternate {
                if let Content::Pixels(image) = &mut self.content {
                    image.sleep();
                }
                std::mem::swap(&mut self.content, other.as_mut());
                if document {
                    self.zoom = 1.;
                    self.scroll = Vec2::ZERO;
                    self.thumbnail = None;
                    self.normal_view = None;
                } else {
                    self.translated = !self.translated;
                }
                self.refresh_view();
            }
        }
        fn refresh_view(&mut self) {
            self.ocr = TextRecognition::default();
            self.measured = None;
            self.natural_size = match &self.content {
                Content::Pixels(_) => self.content.size() / self.scale,
                Content::Files(files, _) => self.files.layout(files.len(), self.monitor),
                _ => self.content.size(),
            };
            self.brush.cancel();
            self.scroll_to(self.scroll);
            self.sync_output();
        }
        fn poll_translation(&mut self, ctx: &Context) {
            match self.translation.poll(ctx) {
                Some(Ok(image)) => {
                    let previous = std::mem::replace(&mut self.content, Content::image(image));
                    if !self.translated {
                        let mut original = Box::new(previous);
                        if let Content::Pixels(p) = original.as_mut() {
                            p.sleep();
                        }
                        self.alternate = Some(original);
                        self.translated = true;
                    }
                    self.refresh_view();
                }
                Some(Err(err)) => self.notice(err),
                None => {}
            }
        }
        fn update_live(&mut self, ctx: &Context) {
            let Some(live) = &mut self.live else {
                return;
            };
            live.pause(false);
            match live.poll(ctx) {
                Ok(Some(image)) => {
                    if let Content::Pixels(raster) = &mut self.content {
                        raster.update_live(image, live);
                        self.natural_size = self.content.size() / self.scale;
                        self.ocr = TextRecognition::default();
                        if self.annotation {
                            self.toggle_annotation();
                        }
                    }
                }
                Err(message) => self.notice(message),
                Ok(None) => {}
            }
        }
        pub(super) fn show(
            &mut self,
            ctx: &Context,
            status: &mut String,
            mouse: &MouseSettings,
            ocr: &RecognitionSettings,
            input: &ritsukage_settings_core::InputSettings,
            selection: &Selection,
        ) -> Option<bool> {
            if self.zoom == 0. {
                self.initialize(ctx);
            } else if let Content::Files(paths, _) = &self.content {
                self.natural_size = self.files.layout(paths.len(), self.monitor);
            } else {
                self.measure_document(ctx);
            }
            self.update_live(ctx);
            if let Some(rx) = &self.document_frame {
                match rx.try_recv() {
                    Ok(image) => {
                        self.document_frame = None;
                        self.alternate = Some(Box::new(Content::image(image)));
                        self.switch_view();
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.document_frame = None;
                        self.toggle_annotation();
                        self.notice(tr!(pin_document_render_failed).into());
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                }
            }
            self.poll_translation(ctx);
            self.scroll_to(self.scroll);
            self.sync_output();
            let size = self.extent();
            let id = ViewportId::from_hash_of(("pin", self.id));
            self.through_pixels = false;
            if self.prefs.transparent_layer == 0
                && !self.passthrough
                && self.dragging.is_none()
                && self.menu_pos.is_none()
                && !self.annotation
            {
                if let (Content::Pixels(raster), Some(pos), Ok((x, y))) = (
                    &self.content,
                    self.position,
                    ritsukage_desktop::cursor_position(),
                ) {
                    let pointer = pos2(x as f32, y as f32) / self.scale;
                    if Rect::from_min_size(pos, size).contains(pointer) {
                        let uv = self.visible_uv();
                        self.through_pixels =
                            raster.alpha(uv.min + (pointer - pos) / size * uv.size()) == 0;
                    }
                    ctx.request_repaint_after(Duration::from_millis(40));
                }
            }
            let window_title = tr!(pin_numbered_title, self.name.label(), self.id);
            let show_taskbar = !self.topmost && self.prefs.show_taskbar_when_not_topmost;
            let mut builder = ViewportBuilder::default()
                .with_title(window_title.as_str())
                .with_inner_size(size + INSET * 2.)
                .with_decorations(false)
                .with_transparent(true)
                .with_active(self.prefs.activate_on_new_pin)
                .with_resizable(false)
                .with_taskbar(show_taskbar)
                .with_mouse_passthrough(self.passthrough || self.through_pixels)
                .with_window_level(if self.topmost {
                    WindowLevel::AlwaysOnTop
                } else {
                    WindowLevel::Normal
                });
            #[cfg(target_os = "macos")]
            {
                builder = builder.with_has_shadow(false);
            }
            if let Some(pos) = self.position {
                builder = builder.with_position(pos - INSET);
            }
            let mut close = crate::show_viewport(ctx, id, builder, |ui, _| {
                let scale = ui.ctx().pixels_per_point();
                if self.scale != scale {
                    self.scroll *= self.scale / scale;
                    if let Some((_, scroll)) = &mut self.normal_view {
                        *scroll *= self.scale / scale;
                    }
                    self.scale = scale;
                    if matches!(self.content, Content::Pixels(_)) {
                        self.natural_size = self.content.size() / scale;
                    }
                    ui.ctx().request_repaint();
                }
                if self.focus {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
                    self.focus = false;
                }
                let pos = ui.input(|i| i.viewport().outer_rect.map(|r| r.min + INSET));
                if let Some(pos) = pos {
                    if self.prefs.hide_others_on_shake
                        && ui.input(|i| i.focused)
                        && self.shake.moved(pos.x)
                    {
                        self.requests.push(Request::HideOthers);
                    }
                    self.position = Some(pos);
                }
                self.monitor = ui
                    .input(|i| i.viewport().monitor_size)
                    .unwrap_or(self.monitor);
                let area = ui.max_rect().shrink2(INSET);
                self.paint_shadow(ui, area);
                let result = ui
                    .scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                        ui.set_clip_rect(area);
                        self.window(ui, status, mouse, ocr, input)
                    })
                    .inner;
                self.sync_output();
                if !self.visible || result.is_some() || !self.requests.is_empty() {
                    ui.ctx().request_repaint();
                }
                result
            });
            if close.is_none() && self.visible {
                if let Some(point) = self.menu_pos {
                    close = self.context_menu(ctx, point, status, ocr, input, selection);
                }
                if self.annotation
                    && !self.passthrough
                    && matches!(self.content, Content::Pixels(_))
                {
                    self.annotation_toolbar(ctx, status);
                }
            }
            if self.passthrough && self.prefs.show_mouse_through_toolbar {
                let pos = self.position.unwrap_or_default();
                let builder = ViewportBuilder::default()
                    .with_title(tr!(click_through))
                    .with_inner_size([140., 32.])
                    .with_position(self.on_screen(pos - vec2(0., 34.), vec2(140., 32.)))
                    .with_decorations(false)
                    .with_always_on_top()
                    .with_taskbar(false)
                    .with_active(false)
                    .with_resizable(false);
                crate::show_viewport(
                    ctx,
                    ViewportId::from_hash_of(("pin-through", self.id)),
                    builder,
                    |ui, _| {
                        if ui
                            .add_sized(
                                ui.available_size(),
                                egui::Button::new(tr!(disable_click_through)),
                            )
                            .clicked()
                            || ui.input(|i| i.viewport().close_requested())
                        {
                            self.passthrough = false;
                        }
                    },
                );
            }
            if self.editing_title {
                let builder = ViewportBuilder::default()
                    .with_title(tr!(pin_title))
                    .with_always_on_top()
                    .with_resizable(false)
                    .with_inner_size([280., 68.]);
                crate::show_viewport(
                    ctx,
                    ViewportId::from_hash_of(("pin-title", self.id)),
                    builder,
                    |ui, _| {
                        ui.horizontal(|ui| {
                            self.name.edit(ui);
                            ui.checkbox(&mut self.title, tr!(show_title));
                        });
                        if ui.button(tr!(done)).clicked()
                            || ui.input(|i| {
                                i.viewport().close_requested()
                                    || i.key_pressed(Key::Enter)
                                    || i.key_pressed(Key::Escape)
                            })
                        {
                            self.editing_title = false;
                        }
                    },
                );
            }
            if let Some(text) = &mut self.ocr.dialog {
                let mut done = false;
                let builder = ViewportBuilder::default()
                    .with_title(tr!(recognized_text))
                    .with_always_on_top()
                    .with_inner_size([420., 260.]);
                crate::show_viewport(
                    ctx,
                    ViewportId::from_hash_of(("pin-ocr", self.id)),
                    builder,
                    |ui, _| {
                        ui.horizontal(|ui| {
                            if ui.button(tr!(copy_all)).clicked() {
                                ui.ctx().copy_text(text.clone());
                                done = ocr.close_after_copy_all;
                            }
                            if ui.button(tr!(close)).clicked()
                                || ui.input(|i| {
                                    i.viewport().close_requested() || i.key_pressed(Key::Escape)
                                })
                            {
                                if ocr.copy_text_on_close {
                                    ui.ctx().copy_text(text.clone());
                                }
                                done = true;
                            }
                        });
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(text)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(10),
                            );
                        });
                    },
                );
                if done {
                    self.ocr.dialog = None;
                }
            }
            close
        }
        fn on_screen(&self, pos: Pos2, size: Vec2) -> Pos2 {
            pos.clamp(
                self.monitor_origin,
                self.monitor_origin + (self.monitor - size).max(Vec2::ZERO),
            )
        }
        fn context_menu(
            &mut self,
            ctx: &Context,
            point: Pos2,
            status: &mut String,
            settings: &RecognitionSettings,
            input: &ritsukage_settings_core::InputSettings,
            selection: &Selection,
        ) -> Option<bool> {
            let size = vec2(
                278.,
                if self.selected && selection.count > 1 {
                    272.
                } else if matches!(self.content, Content::Pixels(_)) {
                    570.
                } else {
                    354.
                },
            )
            .min(self.monitor * 0.9);
            let position =
                self.on_screen(self.position.unwrap_or_default() + point.to_vec2(), size);
            let builder = ViewportBuilder::default()
                .with_title(tr!(pin))
                .with_inner_size(size)
                .with_position(position)
                .with_decorations(false)
                .with_taskbar(false)
                .with_resizable(false)
                .with_always_on_top();
            crate::show_viewport(
                ctx,
                ViewportId::from_hash_of(("pin-menu", self.id)),
                builder,
                |ui, _| {
                    let focused = ui.input(|i| i.focused);
                    let dismiss = self.menu_focused && !focused
                        || ui.input(|i| {
                            i.key_pressed(Key::Escape) || i.viewport().close_requested()
                        });
                    self.menu_focused |= focused;
                    let mut close = None;
                    let response = ui
                        .scope_builder(egui::UiBuilder::new().closable(), |ui| {
                            egui::Frame::popup(ui.style()).show(ui, |ui| {
                                ui.set_min_size(ui.available_size());
                                egui::ScrollArea::vertical().show(ui, |ui| {
                                    ui.with_layout(
                                        egui::Layout::top_down_justified(egui::Align::Min),
                                        |ui| {
                                            close =
                                                self.menu(ui, status, settings, input, selection);
                                        },
                                    );
                                });
                            });
                        })
                        .response;
                    if dismiss || response.should_close() || close.is_some() || self.passthrough {
                        self.menu_pos = None;
                        self.menu_file = None;
                        self.menu_focused = false;
                        ui.ctx().request_repaint();
                    }
                    close
                },
            )
        }
        fn undo(&mut self, ctx: &Context, redo: bool) {
            self.brush.escape();
            if let Content::Pixels(p) = &mut self.content {
                p.apply(
                    ctx,
                    if redo {
                        super::annotation::Edit::Redo
                    } else {
                        super::annotation::Edit::Undo
                    },
                );
                self.ocr = TextRecognition::default();
            }
        }
        fn annotation_toolbar(&mut self, ctx: &Context, status: &mut String) {
            let size = vec2(500., if self.toolbar_expanded { 378. } else { 78. });
            let origin = self.position.unwrap_or_default();
            let below = origin.y + self.extent().y + 5.;
            let point = pos2(
                origin.x + self.extent().x - size.x,
                if below + size.y < self.monitor_origin.y + self.monitor.y {
                    below
                } else {
                    origin.y - size.y - 5.
                },
            );
            let position = self.on_screen(self.toolbar_pos.unwrap_or(point), size);
            let builder = ViewportBuilder::default()
                .with_title(tr!(annotation_toolbar))
                .with_decorations(false)
                .with_inner_size(size)
                .with_position(position)
                .with_taskbar(false)
                .with_active(false)
                .with_transparent(true)
                .with_resizable(false)
                .with_window_level(if self.topmost {
                    WindowLevel::AlwaysOnTop
                } else {
                    WindowLevel::Normal
                });
            crate::show_viewport(
                ctx,
                ViewportId::from_hash_of(("pin-annotation", self.id)),
                builder,
                |ui, _| {
                    let mut done =
                        ui.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape));
                    egui::Frame::popup(ui.style())
                        .inner_margin(5)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.;
                                let (r, drag) =
                                    ui.allocate_exact_size(vec2(14., 28.), Sense::click_and_drag());
                                for row in [-5., 0., 5.] {
                                    for x in [-2., 2.] {
                                        ui.painter().circle_filled(
                                            r.center() + vec2(x, row),
                                            1.2,
                                            ui.visuals().weak_text_color(),
                                        );
                                    }
                                }
                                if drag.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::Move);
                                }
                                if drag.dragged() {
                                    self.toolbar_pos = Some(position + drag.drag_delta());
                                }
                                if drag.double_clicked() {
                                    self.toolbar_pos = None;
                                }
                                let icons = self.brush.toolbar(ui);
                                let button = |ui: &mut Ui, index, label: &str, enabled: bool| {
                                    let (rect, response) =
                                        ui.allocate_exact_size(Vec2::splat(28.), Sense::click());
                                    if enabled && response.hovered() {
                                        ui.painter().rect_filled(
                                            rect,
                                            4.,
                                            ui.visuals().widgets.hovered.bg_fill,
                                        );
                                    }
                                    let tint = if enabled {
                                        ui.visuals().text_color()
                                    } else {
                                        ui.visuals().weak_text_color()
                                    };
                                    ui.painter().image(
                                        icons,
                                        rect.shrink(4.),
                                        crate::selection::uv(index),
                                        tint,
                                    );
                                    response.on_hover_text(label).clicked() && enabled
                                };
                                let can_undo =
                                    matches!(&self.content, Content::Pixels(p) if p.can_undo());
                                if button(ui, 19, tr!(pin_undo_shortcut), can_undo)
                                    || ui.input(|i| i.modifiers.command && i.key_pressed(Key::Z))
                                {
                                    self.undo(ui.ctx(), ui.input(|i| i.modifiers.shift));
                                } else if ui.input(|i| i.modifiers.command && i.key_pressed(Key::Y))
                                {
                                    self.undo(ui.ctx(), true);
                                }
                                if button(ui, 30, tr!(pin_save_image_shortcut), true)
                                    || ui.input(|i| i.modifiers.command && i.key_pressed(Key::S))
                                {
                                    self.save(ui.ctx(), status, false);
                                }
                                done |= button(ui, 33, tr!(done), true);
                            });
                            self.brush.properties(ui);
                        });
                    let expanded = egui::Popup::is_any_open(ui.ctx());
                    if expanded != self.toolbar_expanded {
                        self.toolbar_expanded = expanded;
                        ui.ctx().request_repaint();
                    }
                    if done {
                        self.toggle_annotation();
                    }
                },
            );
        }
        pub(super) fn notice(&mut self, message: String) {
            self.message = Some((message, Instant::now()));
        }
        fn recognize(
            &mut self,
            ctx: &Context,
            settings: &RecognitionSettings,
            copy_all: bool,
            explicit: bool,
        ) {
            let Content::Pixels(p) = &self.content else {
                if copy_all {
                    self.copy(ctx);
                }
                return;
            };
            self.ocr.copy_all |= copy_all;
            self.ocr.recognition |= explicit;
            if !self.ocr.lines.is_empty() {
                self.complete_recognition(ctx, settings);
                return;
            }
            if self.ocr.receiver.is_some()
                || self.ocr.attempted && !copy_all && !explicit && !self.ocr.select_all
            {
                return;
            }
            self.ocr.attempted = true;
            let img = p.current_image();
            let tag = settings.language_tag.clone();
            let wake = ctx.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            self.ocr.receiver = Some(rx);
            std::thread::spawn(move || {
                let scale = vec2(img.width() as f32, img.height() as f32);
                let result = ritsukage_recognition_core::recognize_image_with_language(
                    &img,
                    false,
                    (!tag.is_empty() && tag != "auto").then_some(tag.as_str()),
                )
                .map(|items| {
                    crate::selection::lines(items)
                        .into_iter()
                        .map(|(text, rect)| {
                            (
                                text,
                                Rect::from_min_max(
                                    (rect.min.to_vec2() / scale).to_pos2(),
                                    (rect.max.to_vec2() / scale).to_pos2(),
                                ),
                            )
                        })
                        .collect()
                })
                .map_err(|e| e.to_string());
                let _ = tx.send(result);
                wake.request_repaint();
            });
        }
        fn copy_lines(
            &mut self,
            ctx: &Context,
            settings: &RecognitionSettings,
            selected: bool,
            show: bool,
        ) {
            let span = self.ocr.selected.filter(|_| selected);
            let text = self
                .ocr
                .lines
                .iter()
                .enumerate()
                .filter(|(i, (_, rect))| {
                    self.thumbnail.is_none_or(|crop| crop.intersects(*rect))
                        && span
                            .is_none_or(|(start, end)| *i >= start.min(end) && *i <= start.max(end))
                })
                .map(|(_, line)| line.0.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if text.is_empty() {
                self.notice(tr!(no_text_detected).into());
                return;
            }
            let text = settings.format(&text);
            if show {
                self.ocr.dialog = Some(text);
            } else {
                ctx.copy_text(text);
            }
        }
        fn complete_recognition(&mut self, ctx: &Context, settings: &RecognitionSettings) {
            if std::mem::take(&mut self.ocr.select_all) {
                let mut visible = self
                    .ocr
                    .lines
                    .iter()
                    .enumerate()
                    .filter(|(_, (_, rect))| {
                        self.thumbnail.is_none_or(|crop| crop.intersects(*rect))
                    })
                    .map(|(index, _)| index);
                if let Some(start) = visible.next() {
                    self.ocr.selected = Some((start, visible.next_back().unwrap_or(start)));
                    self.ocr.menu = self.prefs.show_text_popup_menu;
                } else {
                    self.notice(tr!(no_text_detected).into());
                }
            }
            if std::mem::take(&mut self.ocr.copy_all) {
                self.copy_lines(ctx, settings, false, settings.show_dialog_on_copy_all);
            }
            if std::mem::take(&mut self.ocr.recognition) {
                self.copy_lines(ctx, settings, false, settings.show_dialog_on_recognition);
            }
        }
        fn poll_recognition(&mut self, ctx: &Context, settings: &RecognitionSettings) {
            let Some(rx) = &self.ocr.receiver else {
                return;
            };
            match rx.try_recv() {
                Ok(Ok(lines)) => {
                    self.ocr.receiver = None;
                    self.ocr.lines = lines;
                    self.complete_recognition(ctx, settings);
                }
                Ok(Err(message)) => {
                    self.ocr.receiver = None;
                    if self.ocr.copy_all || self.ocr.recognition || self.ocr.select_all {
                        self.notice(message);
                    }
                    self.ocr.copy_all = false;
                    self.ocr.recognition = false;
                    self.ocr.select_all = false;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.ocr.receiver = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100))
                }
            }
        }
        fn render(&mut self, ui: &mut Ui, area: Rect, opacity: f32, selectable: bool) -> Rect {
            let zoom = self.zoom;
            let uv = self.visible_uv();
            ui.set_opacity(opacity);
            match &mut self.content {
                Content::Pixels(p) => {
                    let texture = p.texture(ui.ctx(), self.prefs.smooth_scaling);
                    if self.prefs.transparent_layer == 2 {
                        let step = (area.width().max(area.height()) / 80.).max(10.);
                        ui.painter().rect_filled(area, 0., Color32::from_gray(224));
                        for row in 0..(area.height() / step).ceil() as i32 {
                            for col in ((row & 1)..(area.width() / step).ceil() as i32).step_by(2) {
                                let tile = Rect::from_min_size(
                                    area.min + vec2(col as f32, row as f32) * step,
                                    Vec2::splat(step),
                                );
                                ui.painter().rect_filled(
                                    tile.intersect(area),
                                    0.,
                                    Color32::from_gray(180),
                                );
                            }
                        }
                    }
                    ui.painter().image(texture, area, uv, Color32::WHITE);
                    area
                }
                Content::Color(text, color) => {
                    let [r, g, b, a] = *color;
                    let painter = ui.painter();
                    painter.rect_filled(area, 0., Color32::WHITE);
                    painter.rect_filled(
                        Rect::from_min_size(area.min, vec2(area.width(), 20. * zoom)),
                        0.,
                        Color32::from_rgba_unmultiplied(r, g, b, a),
                    );
                    painter.text(
                        area.center_top() + vec2(0., 20. * zoom),
                        egui::Align2::CENTER_TOP,
                        text.as_str(),
                        egui::FontId::proportional(14. * zoom),
                        Color32::BLACK,
                    );
                    painter.text(
                        area.center_top() + vec2(0., 38. * zoom),
                        egui::Align2::CENTER_TOP,
                        ritsukage_settings_core::pins::describe_color(*color),
                        egui::FontId::monospace(13. * zoom),
                        Color32::BLACK,
                    );
                    area
                }
                Content::Formula(text) => {
                    ui.painter().rect_filled(area, 0., Color32::WHITE);
                    formula::render(ui.painter(), area, text, zoom);
                    area
                }
                Content::Files(paths, _) => {
                    self.files.paint(ui, paths, area, uv, self.menu_file);
                    area
                }
                content => {
                    let fg = ui.visuals().text_color();
                    let bg = if matches!(content,Content::Html(doc) if doc.formatted()) {
                        Color32::WHITE
                    } else {
                        ui.visuals().window_fill()
                    };
                    ui.painter().rect_filled(area, 0., bg);
                    let margin = (10. * zoom).round().max(1.);
                    let header = Rect::from_min_size(area.min, vec2(area.width(), margin));
                    egui::Frame::NONE.inner_margin(margin).show(ui, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            if let Content::Html(doc) = content {
                                if doc.formatted() {
                                    doc.show(ui, zoom, selectable, self.document_selected);
                                    return;
                                }
                            }
                            let mut text = egui::RichText::new(content.text().unwrap())
                                .color(fg)
                                .size(14. * zoom);
                            if self.document_selected {
                                text = text.background_color(ui.visuals().selection.bg_fill);
                            }
                            ui.add(egui::Label::new(text).wrap().selectable(selectable));
                        });
                    });
                    if selectable {
                        header
                    } else {
                        area
                    }
                }
            }
        }
        fn transform(&mut self, op: u8) {
            if self.blocked(LOCK_MOVE) {
                return;
            }
            if let Content::Pixels(p) = &mut self.content {
                self.translation.cancel();
                if self.live.is_some() {
                    p.transform_live(op);
                } else {
                    p.transform(op);
                }
                if let Some(Content::Pixels(other)) = self.alternate.as_deref_mut() {
                    other.transform(op);
                }
                self.thumbnail = None;
                self.normal_view = None;
                self.scroll = Vec2::ZERO;
                self.ocr = TextRecognition::default();
                self.natural_size = self.content.size() / self.scale;
                self.sync_output();
            }
        }
        fn print(&mut self) {
            if let Content::Pixels(p) = &self.content {
                if let Err(err) =
                    ritsukage_document_output::print_image(&p.output(), self.name.label())
                {
                    self.notice(err.to_string());
                }
            }
        }
        #[cfg(windows)]
        fn drag_content(&mut self) {
            let paths = match &self.content {
                Content::Files(paths, _) => paths.clone(),
                content => {
                    let dir = match tempfile::tempdir() {
                        Ok(dir) => dir,
                        Err(err) => {
                            self.notice(err.to_string());
                            return;
                        }
                    };
                    let path = dir.path().join(format!("pin.{}", content.extension()));
                    if let Err(err) = content.write(&path) {
                        self.notice(err);
                        return;
                    }
                    self.drag_folder = Some(dir);
                    vec![path]
                }
            };
            if let Err(err) = super::native_drag(&paths) {
                self.notice(err);
            }
        }
        fn toggle_annotation(&mut self) {
            if self.live_running() && !self.annotation {
                self.notice(tr!(freeze_the_live_pin_first).into());
                return;
            }
            self.annotation = !self.annotation;
            if self.annotation {
                if self.content.text().is_some() && self.document_pair() {
                    self.switch_view();
                }
                if let Content::Pixels(p) = &mut self.content {
                    p.show_marks(true);
                    p.pause();
                }
            } else {
                self.brush.cancel();
                self.toolbar_pos = None;
                self.toolbar_expanded = false;
            }
            self.ocr.menu = false;
        }
        fn apply_click(
            &mut self,
            action: Action,
            ui: &Ui,
            area: Rect,
            point: Pos2,
            settings: &RecognitionSettings,
        ) -> Option<bool> {
            match action {
                Action::Close if !self.blocked(LOCK_POINTER_CLOSE) => return Some(false),
                Action::Destroy if !self.blocked(LOCK_POINTER_CLOSE) => return Some(true),
                Action::CopyClose => {
                    if self.copy(ui.ctx()) && !self.blocked(LOCK_POINTER_CLOSE) {
                        return Some(false);
                    }
                }
                Action::Copy => {
                    self.copy(ui.ctx());
                }
                Action::CopyText => self.recognize(ui.ctx(), settings, true, false),
                Action::Reset => {
                    self.toggle_reset();
                    if self.selected && !self.blocked(LOCK_MOVE) {
                        self.requests.push(Request::ResetPeers);
                    }
                }
                Action::Thumbnail => self.toggle_crop(
                    self.thumbnail.is_none(),
                    self.visible_uv().min
                        + (point - area.min) / area.size() * self.visible_uv().size(),
                ),
                Action::Menu => {
                    if let Content::Files(paths, _) = &self.content {
                        let uv =
                            egui::emath::RectTransform::from_to(area, self.visible_uv()) * point;
                        self.menu_file = self.files.hit(uv, paths.len());
                    }
                    self.menu_pos = Some((point - area.min).to_pos2());
                    self.menu_focused = false;
                }
                Action::MultiSelect => self.selected = !self.selected,
                Action::Annotate => self.toggle_annotation(),
                _ => {}
            }
            None
        }
        fn wheel(&mut self, ui: &Ui, mouse: &MouseSettings) {
            ui.input(|i| {
                for event in &i.events {
                    if let Event::MouseWheel {
                        unit,
                        delta,
                        modifiers: keys,
                        ..
                    } = event
                    {
                        self.wheel_delta(mouse, *keys, *unit, *delta);
                    }
                }
            });
        }
        fn wheel_delta(
            &mut self,
            mouse: &MouseSettings,
            keys: egui::Modifiers,
            unit: MouseWheelUnit,
            delta: Vec2,
        ) {
            let amount = if delta.y.abs() >= delta.x.abs() {
                delta.y
            } else {
                delta.x
            };
            if amount == 0. {
                return;
            }
            let steps = match unit {
                MouseWheelUnit::Point => amount / 40.,
                _ => amount,
            };
            match mouse.resolve(Gesture {
                modifiers: modifiers(keys),
                kind: Kind::Wheel,
            }) {
                Some(Action::Opacity) => {
                    self.adjust_opacity(steps * self.prefs.opacity_step * 100.);
                }
                Some(action @ (Action::Zoom | Action::FineZoom))
                    if !self.blocked(LOCK_MOVE)
                        && (self.thumbnail.is_none() || self.prefs.thumbnail_wheel_zoom) =>
                {
                    let step = if action == Action::Zoom {
                        self.prefs.zoom_step
                    } else {
                        self.prefs.fine_zoom_step
                    };
                    self.zoom = self.clamp_zoom(self.zoom * (1. + step).powf(steps));
                }
                None if !self.blocked(LOCK_MOVE) => {
                    let speed = match unit {
                        MouseWheelUnit::Point => 1.,
                        MouseWheelUnit::Line => 40.,
                        MouseWheelUnit::Page => self.extent().y,
                    };
                    let delta = if keys.shift
                        && self.source_size().x * self.zoom > self.extent().x
                        && delta.x == 0.
                    {
                        vec2(delta.y, 0.)
                    } else {
                        delta
                    };
                    self.scroll_to(self.scroll - delta * speed);
                }
                _ => {}
            }
        }
        fn pointer(
            &mut self,
            ui: &mut Ui,
            response: &egui::Response,
            area: Rect,
            point: Pos2,
            mouse: &MouseSettings,
            settings: &RecognitionSettings,
            selectable: bool,
        ) -> Option<bool> {
            let (mods, pressed, down, origin, delta) = ui.input(|i| {
                (
                    modifiers(i.modifiers),
                    i.pointer.primary_pressed(),
                    i.pointer.primary_down(),
                    i.pointer.press_origin().unwrap_or(point),
                    i.pointer.delta(),
                )
            });
            let uv = self.visible_uv();
            let map = egui::emath::RectTransform::from_to(area, uv);
            let blocked = self.blocked(LOCK_MOVE);
            if self.select_region {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                if pressed && area.contains(origin) {
                    self.selecting = Some(origin);
                }
                if let Some(start) = self.selecting {
                    let rect = Rect::from_two_pos(start, point).intersect(area);
                    ui.painter().rect_stroke(
                        rect,
                        0.,
                        (2., Color32::LIGHT_BLUE),
                        egui::StrokeKind::Inside,
                    );
                    if !down {
                        if !blocked && rect.width() >= 8. && rect.height() >= 8. {
                            self.set_crop(Some(map.transform_rect(rect)), self.zoom);
                        }
                        self.select_region = false;
                        self.selecting = None;
                    }
                }
                return None;
            }
            let mut selecting_text = false;
            if selectable && !self.annotation {
                let line_at = |point: Pos2| {
                    self.ocr
                        .lines
                        .iter()
                        .position(|(_, rect)| rect.contains(map * point))
                };
                let hit = line_at(point);
                if hit.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                }
                if mods == 0 && pressed {
                    self.ocr.selected = hit.map(|line| (line, line));
                    self.ocr.menu = false;
                }
                if down && mods == 0 && line_at(origin).is_some() && self.ocr.selected.is_some() {
                    selecting_text = true;
                    if let Some(line) = hit {
                        self.ocr.selected.as_mut().unwrap().1 = line;
                    }
                }
                if ui.input(|i| i.pointer.primary_released())
                    && self.ocr.selected.is_some()
                    && self.prefs.show_text_popup_menu
                {
                    self.ocr.menu = true;
                }
            }
            if response.hovered() && !self.annotation {
                self.wheel(ui, mouse);
            }
            if self.annotation {
                let size = self.content.size();
                if let Content::Pixels(p) = &mut self.content {
                    let source = Rect::from_min_max(
                        (uv.min.to_vec2() * size).to_pos2(),
                        (uv.max.to_vec2() * size).to_pos2(),
                    );
                    let view = egui::emath::RectTransform::from_to(source, area);
                    if let Some(change) = self.brush.gesture(ui, view, p.marks()) {
                        p.apply(ui.ctx(), change);
                        self.ocr = TextRecognition::default();
                        ui.ctx().request_repaint();
                    }
                }
                return None;
            }
            let edge_at = |point: Pos2| {
                let axis = |min: f32, pos: f32, max: f32| {
                    if pos - min < 5. {
                        -1.
                    } else if max - pos < 5. {
                        1.
                    } else {
                        0.
                    }
                };
                vec2(
                    axis(area.left(), point.x, area.right()),
                    axis(area.top(), point.y, area.bottom()),
                )
            };
            let can_resize = self.prefs.resize_from_border && !blocked && !selecting_text;
            if can_resize
                && response.hovered()
                && [Action::Move, Action::MoveIgnoringText]
                    .iter()
                    .any(|action| {
                        let g = mouse.bindings[*action as usize];
                        g.kind != Kind::None && g.modifiers == mods
                    })
            {
                let edge = edge_at(point);
                if edge != Vec2::ZERO {
                    ui.ctx().set_cursor_icon(if edge.x == 0. {
                        egui::CursorIcon::ResizeVertical
                    } else if edge.y == 0. {
                        egui::CursorIcon::ResizeHorizontal
                    } else if edge.x * edge.y > 0. {
                        egui::CursorIcon::ResizeNwSe
                    } else {
                        egui::CursorIcon::ResizeNeSw
                    });
                }
            }
            let mut click = None;
            let buttons = [
                (
                    PointerButton::Primary,
                    Kind::LeftClick,
                    Kind::LeftDoubleClick,
                    Kind::LeftDrag,
                ),
                (
                    PointerButton::Secondary,
                    Kind::RightClick,
                    Kind::RightDoubleClick,
                    Kind::RightDrag,
                ),
                (
                    PointerButton::Middle,
                    Kind::MiddleClick,
                    Kind::MiddleDoubleClick,
                    Kind::MiddleDrag,
                ),
                (
                    PointerButton::Extra1,
                    Kind::X1Click,
                    Kind::X1DoubleClick,
                    Kind::X1Drag,
                ),
                (
                    PointerButton::Extra2,
                    Kind::X2Click,
                    Kind::X2DoubleClick,
                    Kind::X2Drag,
                ),
            ];
            let resolve = |kind| {
                mouse.resolve(Gesture {
                    kind,
                    modifiers: mods,
                })
            };
            for (button, single, double, drag) in buttons {
                let hovered =
                    area.contains(point) && ui.input(|i| i.viewport().focused.unwrap_or(true));
                if response.clicked_by(button)
                    || hovered && ui.input(|i| i.pointer.button_clicked(button))
                {
                    let double_action = resolve(double);
                    if ui.input(|i| i.pointer.button_double_clicked(button))
                        && double_action.is_some()
                    {
                        self.pending_click = None;
                        click = double_action;
                    } else if let Some(action) = resolve(single) {
                        if double_action.is_some() {
                            let delay = Duration::from_secs_f64(
                                ui.ctx().options(|o| o.input_options.max_double_click_delay),
                            );
                            self.pending_click = Some((action, point, Instant::now() + delay));
                            ui.ctx().request_repaint_after(delay);
                        } else {
                            click = Some(action);
                        }
                    }
                }
                if response.drag_started_by(button)
                    || (hovered
                        && ui.input(|i| {
                            i.pointer.button_down(button) && i.pointer.is_decidedly_dragging()
                        })
                        && self.dragging.is_none()
                        && !response.hovered())
                {
                    if let Some(action) = resolve(drag) {
                        if action == Action::Move
                            && (selecting_text || (!response.rect.contains(origin) && selectable))
                        {
                            continue;
                        }
                        self.dragging = Some((button, action));
                        match action {
                            Action::Move | Action::MoveIgnoringText if !blocked => {
                                let edge = if can_resize {
                                    edge_at(origin)
                                } else {
                                    Vec2::ZERO
                                };
                                if let Some(pos) = self.position {
                                    self.resize = Some((
                                        Rect::from_min_size(pos, area.size()),
                                        pos + (origin - area.min),
                                        edge,
                                        self.zoom,
                                    ));
                                } else {
                                    ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                                }
                            }
                            Action::SelectThumbnail if !blocked => self.selecting = Some(origin),
                            #[cfg(windows)]
                            Action::DragContent => self.drag_content(),
                            _ => {}
                        }
                    }
                }
            }
            if let Some((button, action)) = self.dragging {
                let finished = ui.input(|i| !i.pointer.button_down(button));
                match action {
                    Action::Move | Action::MoveIgnoringText if !blocked && !finished => {
                        if let Some((initial, start, edge, zoom)) = self.resize {
                            let previous = self.position.unwrap_or(initial.min);
                            let pointer = ritsukage_desktop::cursor_position()
                                .ok()
                                .map(|(x, y)| {
                                    let pointer = pos2(x as f32, y as f32);
                                    #[cfg(target_os = "macos")]
                                    let pointer = pointer / ui.ctx().zoom_factor();
                                    #[cfg(not(target_os = "macos"))]
                                    let pointer = pointer / self.scale;
                                    pointer
                                })
                                .unwrap_or(previous + (point - area.min));
                            let offset = pointer - start;
                            let next = if edge == Vec2::ZERO {
                                initial.min + offset
                            } else {
                                let factor = edge * offset / initial.size();
                                let change = if factor.x.abs() >= factor.y.abs() {
                                    factor.x
                                } else {
                                    factor.y
                                };
                                self.zoom = self.clamp_zoom(zoom * (1. + change).max(0.01));
                                let movement = initial.size() - self.extent();
                                initial.min
                                    + vec2(
                                        if edge.x < 0. { movement.x } else { 0. },
                                        if edge.y < 0. { movement.y } else { 0. },
                                    )
                            };
                            self.position = Some(next);
                            if previous != next {
                                ui.ctx().send_viewport_cmd(ViewportCommand::OuterPosition(
                                    next - INSET,
                                ));
                                if edge == Vec2::ZERO && self.selected {
                                    self.requests
                                        .push(Request::MovePeers((next - previous) * self.scale));
                                }
                            }
                            ui.ctx().request_repaint();
                        }
                    }
                    #[cfg(not(windows))]
                    Action::DragContent => {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
                        if finished {
                            self.requests.push(Request::Drag);
                        }
                    }
                    Action::MoveThumbnail if !blocked => {
                        if let Some(crop) = &mut self.thumbnail {
                            let min = (crop.min - delta / area.size() * uv.size())
                                .clamp(Pos2::ZERO, FULL.max - crop.size());
                            *crop = Rect::from_min_size(min, crop.size());
                        }
                    }
                    Action::SelectThumbnail if !blocked => {
                        if let Some(start) = self.selecting {
                            let selection = Rect::from_two_pos(start, point).intersect(area);
                            ui.painter().rect_stroke(
                                selection,
                                0.,
                                (2., Color32::LIGHT_BLUE),
                                egui::StrokeKind::Inside,
                            );
                            if finished && selection.width() >= 8. && selection.height() >= 8. {
                                self.set_crop(Some(map.transform_rect(selection)), self.zoom);
                            }
                        }
                    }
                    _ => {}
                }
                if finished {
                    self.dragging = None;
                    self.resize = None;
                    self.selecting = None;
                }
            }
            if let Some((action, position, deadline)) = self.pending_click {
                if Instant::now() >= deadline {
                    self.pending_click = None;
                    return self.apply_click(action, ui, area, position, settings);
                }
            }
            click.and_then(|action| self.apply_click(action, ui, area, point, settings))
        }
        fn scope(&self) -> Scope {
            match &self.content {
                _ if self.annotation => Scope::Pin,
                _ if self.live.is_some() => Scope::PinLive,
                Content::Pixels(image) if !image.still() => Scope::PinDynamic,
                Content::Pixels(_) => Scope::PinImage,
                Content::Text(_) | Content::Html(_) => Scope::PinText,
                _ => Scope::Pin,
            }
        }

        fn source_document(&self) -> Option<&Content> {
            std::iter::once(&self.content)
                .chain(self.alternate.as_deref())
                .find(|item| item.text().is_some())
        }

        fn copy_source(&mut self, ctx: &Context, html: bool) {
            if html {
                if let Some(Content::Html(doc)) = self.source_document() {
                    if let Err(err) = arboard::Clipboard::new()
                        .and_then(|mut cb| cb.set_html(doc.html.as_str(), Some(doc.plain.as_str())))
                    {
                        self.notice(err.to_string());
                    }
                } else {
                    self.notice(tr!(no_html_to_copy).into());
                }
            } else if let Some(text) = self.source_document().and_then(Content::text) {
                ctx.copy_text(text.to_owned());
            } else {
                self.notice(tr!(no_plain_text_to_copy).into());
            }
        }

        fn toggle_selectable(&mut self, ctx: &Context, settings: &RecognitionSettings) {
            let enabled = !self.selectable.unwrap_or(self.prefs.selectable_text);
            self.selectable = Some(enabled);
            if !enabled {
                self.ocr.selected = None;
                self.ocr.menu = false;
                self.ocr.select_all = false;
                self.document_selected = false;
                ctx.plugin::<egui::text_selection::LabelSelectionState>()
                    .lock()
                    .clear_selection();
            } else if matches!(self.content, Content::Pixels(_)) {
                self.recognize(ctx, settings, false, false);
            }
        }

        fn select_all(&mut self, ctx: &Context, settings: &RecognitionSettings) {
            if !self.selectable.unwrap_or(self.prefs.selectable_text)
                || self.thumbnail.is_some() && !self.prefs.thumbnail_selectable_text
            {
                return;
            }
            if matches!(self.content, Content::Pixels(_)) {
                self.ocr.select_all = true;
                self.recognize(ctx, settings, false, false);
            } else {
                ctx.plugin::<egui::text_selection::LabelSelectionState>()
                    .lock()
                    .clear_selection();
                self.document_selected = true;
            }
        }

        fn toggle_marks(&mut self) {
            if self.document_pair() {
                self.switch_view();
            } else if let Content::Pixels(p) = &mut self.content {
                p.show_marks(p.marks_hidden);
                self.ocr = TextRecognition::default();
            }
        }

        fn toggle_region(&mut self) {
            if self.live.is_none() && !self.blocked(LOCK_MOVE) {
                self.ocr.menu = false;
                self.ocr.selected = None;
                self.select_region = !self.select_region;
                self.selecting = None;
            }
        }

        fn reset_processing(&mut self) {
            if !self.blocked(LOCK_MOVE) {
                self.transform(0);
                self.reset();
                self.opacity = self.prefs.opacity * 100.;
                self.sync_output();
            }
        }

        fn keyboard(
            &mut self,
            ui: &mut Ui,
            status: &mut String,
            settings: &RecognitionSettings,
            mouse: &MouseSettings,
            commands: &[&'static str],
        ) -> Option<bool> {
            let ctx = ui.ctx();
            if self.annotation {
                if ui.input(|i| i.key_pressed(Key::Escape)) {
                    if !self.brush.escape() {
                        self.toggle_annotation();
                    }
                    return None;
                }
                if self.brush.writing() {
                    return None;
                }
                if let Some(redo) = ui.input(|i| {
                    (i.modifiers.command && (i.key_pressed(Key::Z) || i.key_pressed(Key::Y)))
                        .then_some(i.key_pressed(Key::Y) || i.modifiers.shift)
                }) {
                    self.undo(ctx, redo);
                }
            } else if !self.blocked(LOCK_DROP) && ui.input(|i| !i.raw.dropped_files.is_empty()) {
                self.requests.push(Request::Drop(ui.input(|i| {
                    i.raw
                        .dropped_files
                        .iter()
                        .map(|f| f.path().to_path_buf())
                        .collect()
                })));
            }
            for &id in commands {
                match id {
                    "builtin.selection.cancel.0" if self.annotation => {
                        if !self.brush.escape() {
                            self.toggle_annotation();
                        }
                    }
                    "builtin.selection.cancel.0" if self.select_region => self.toggle_region(),
                    "builtin.selection.cancel.0" if self.ocr.menu => self.ocr.menu = false,
                    "builtin.selection.cancel.0" | "builtin.selection.cancel.1"
                        if !self.blocked(LOCK_KEY_CLOSE) =>
                    {
                        return Some(false)
                    }
                    "builtin.pinned.destroy" | "builtin.pinned.destroy-alternate"
                        if !self.blocked(LOCK_KEY_CLOSE) =>
                    {
                        return Some(true)
                    }
                    "builtin.selection.save.0" => self.save(ctx, status, false),
                    "builtin.selection.quicksave.0" => self.save(ctx, status, true),
                    "builtin.pinned.print" => self.print(),
                    "builtin.pinned.annotate" | "builtin.pinned.annotate-toolbar" => {
                        self.toggle_annotation()
                    }
                    _ if self.annotation => continue,
                    "builtin.selection.recognizetextandcopy.0" => {
                        self.recognize(ctx, settings, true, false)
                    }
                    "builtin.selection.copy.0" => {
                        if self.ocr.selected.is_some() {
                            self.copy_lines(
                                ctx,
                                settings,
                                true,
                                settings.show_dialog_on_copy_selected,
                            );
                        } else if self.document_selected {
                            self.copy_source(ctx, false);
                        } else if matches!(self.content, Content::Pixels(_))
                            || !self.selectable.unwrap_or(self.prefs.selectable_text)
                            || !ctx
                                .plugin::<egui::text_selection::LabelSelectionState>()
                                .lock()
                                .has_selection()
                        {
                            self.copy(ctx);
                        }
                    }
                    "builtin.pinned.copy-plain-text" => self.copy_source(ctx, false),
                    "builtin.pinned.copy-html" => self.copy_source(ctx, true),
                    "builtin.pinned.copy-file" => self.requests.push(Request::CopyFile),
                    "builtin.pinned.paste" if !self.blocked(LOCK_DROP) => {
                        self.requests.push(Request::Paste)
                    }
                    "builtin.pinned.switch-next" | "builtin.pinned.switch-previous" => {
                        self.requests.push(Request::Cycle(id.ends_with("previous")))
                    }
                    "builtin.pinned.move-up" => self.nudge(ctx, vec2(0., -1.)),
                    "builtin.pinned.move-down" => self.nudge(ctx, vec2(0., 1.)),
                    "builtin.pinned.move-left" => self.nudge(ctx, vec2(-1., 0.)),
                    "builtin.pinned.move-right" => self.nudge(ctx, vec2(1., 0.)),
                    "builtin.pinned.wheel-up" | "builtin.pinned.wheel-down" => {
                        let steps = if id.ends_with("up") { 1. } else { -1. };
                        self.wheel_delta(
                            mouse,
                            egui::Modifiers::NONE,
                            MouseWheelUnit::Line,
                            vec2(0., steps),
                        );
                    }
                    "builtin.pinned.lock" => self.locked = !self.locked,
                    "builtin.pinned.topmost" => self.topmost = !self.topmost,
                    "builtin.pinned.window-shade" => self.shadow = !self.shadow,
                    "builtin.pinned.through" => self.passthrough = !self.passthrough,
                    "builtin.pinned.title" => {
                        self.editing_title = true;
                        self.title = true;
                    }
                    "builtin.pinned.hide" => self.visible = false,
                    "builtin.pinned.hide-mark" => self.toggle_marks(),
                    "builtin.pinned.configuration" => self.requests.push(Request::Settings),
                    "builtin.pinned.new-group" => self.requests.push(Request::Group),
                    "builtin.pinned.hide-others" => self.requests.push(Request::HideOthers),
                    "builtin.pinned.thumbnail" => self.thumbnail(self.thumbnail.is_none()),
                    "builtin.pinned.select-roi" => self.toggle_region(),
                    "builtin.pinned.restore-roi" => self.thumbnail(false),
                    "builtin.pinned.select" => self.selected = !self.selected,
                    action if action.starts_with("builtin.pinned.selection-") => {
                        self.requests.push(Request::Layout(action))
                    }
                    "builtin.pinned.reset" => self.toggle_reset(),
                    "builtin.pinned.menu" | "builtin.pinned.menu-alternate" => {
                        let area = ui.max_rect();
                        let point = ui
                            .input(|i| i.pointer.latest_pos())
                            .filter(|p| area.contains(*p))
                            .unwrap_or(area.center());
                        self.apply_click(Action::Menu, ui, area, point, settings);
                    }
                    "builtin.pinned.image.opacity-increase"
                    | "builtin.pinned.image.opacity-decrease" => {
                        self.adjust_opacity(if id.ends_with("increase") { 10. } else { -10. });
                    }
                    "builtin.pinned.image.text-selectable" | "builtin.pinned.text.selection" => {
                        self.toggle_selectable(ctx, settings)
                    }
                    "builtin.pinned.image.select-all" | "builtin.pinned.text.select-all" => {
                        self.select_all(ctx, settings)
                    }
                    "builtin.pinned.text.ignore-format" => {
                        if let Content::Html(doc) = &mut self.content {
                            doc.ignore = !doc.ignore;
                        }
                    }
                    "builtin.pinned.image.qr" => self.requests.push(Request::Scan(Mode::Codes)),
                    "builtin.pinned.image.table" => self.requests.push(Request::Scan(Mode::Table)),
                    "builtin.pinned.image.formula" => {
                        self.requests.push(Request::Scan(Mode::Formula))
                    }
                    "builtin.pinned.image.translate" if !self.document_pair() => {
                        if self.translation.busy() {
                            self.stop_translation();
                        } else if self.alternate.is_some() {
                            self.switch_view();
                        } else {
                            self.start_translation(ctx);
                        }
                    }
                    "builtin.window-roi.convert" => self.convert_live(),
                    "builtin.pinned.image.reset-processing" | "builtin.window-roi.reset" => {
                        self.reset_processing()
                    }
                    "builtin.pinned.rotate-clockwise" | "builtin.window-roi.rotate-clockwise" => {
                        self.transform(1)
                    }
                    "builtin.pinned.rotate-counterclockwise"
                    | "builtin.window-roi.rotate-counterclockwise" => self.transform(2),
                    "builtin.pinned.flip-horizontal" | "builtin.window-roi.flip-horizontal" => {
                        self.transform(3)
                    }
                    "builtin.pinned.flip-vertical" | "builtin.window-roi.flip-vertical" => {
                        self.transform(4)
                    }
                    "builtin.pinned.grayscale" => self.transform(5),
                    "builtin.pinned.invert" => self.transform(6),
                    "builtin.pinned.image.brightness-increase" => self.transform(7),
                    "builtin.pinned.image.brightness-decrease" => self.transform(8),
                    id if id.starts_with("builtin.dynamic.") => {
                        if let Content::Pixels(image) = &mut self.content {
                            image.animate(id);
                        }
                    }
                    _ => {}
                }
                ctx.request_repaint();
            }
            None
        }
        fn menu(
            &mut self,
            ui: &mut Ui,
            status: &mut String,
            settings: &RecognitionSettings,
            input: &ritsukage_settings_core::InputSettings,
            selection: &Selection,
        ) -> Option<bool> {
            let scope = self.scope();
            let shortcuts = self.prefs.show_menu_shortcuts;
            let gesture = |hint: &str| {
                if shortcuts && !hint.is_empty() {
                    crate::input_runtime::pin_gesture(scope, input, hint)
                } else {
                    None
                }
            };
            let clicked = |ui: &mut Ui, label: &str, hint: &str| {
                let mut button = egui::Button::new(label);
                if let Some(key) = gesture(hint) {
                    button = button.shortcut_text(key);
                }
                let run = ui.add(button).clicked();
                if run {
                    ui.close();
                }
                run
            };
            let check = |ui: &mut Ui, enabled: &mut bool, label: &str, hint: &str| {
                let label = gesture(hint)
                    .map_or_else(|| label.to_owned(), |key| format!("{label}   {key}"));
                ui.checkbox(enabled, label).changed()
            };
            let move_group = |ui: &mut Ui, pin: &mut Self| {
                ui.collapsing(tr!(move_to_group), |ui| {
                    for (index, (id, name, color)) in super::groups::rows(&pin.prefs.groups)
                        .into_iter()
                        .enumerate()
                    {
                        ui.horizontal(|ui| {
                            if let Some(color) = color {
                                let (_, rect) = ui.allocate_space(vec2(14., 14.));
                                ui.painter().circle_filled(
                                    rect.center(),
                                    5.,
                                    crate::dashboard::color(color),
                                );
                            }
                            let mut entry = egui::Button::selectable(id == pin.group, name)
                                .min_size(vec2(ui.available_width(), 24.))
                                .truncate();
                            if let Some((current, total)) = selection.counts.get(index) {
                                entry = entry.shortcut_text(format!("{current}/{total}"));
                            }
                            if ui.add_enabled(id != pin.group, entry).clicked() {
                                pin.requests.push(Request::MoveGroup(id.to_owned()));
                                ui.close();
                            }
                        });
                    }
                    ui.separator();
                    if clicked(ui, tr!(pin_move_to_new_group), "builtin.pinned.new-group") {
                        pin.requests.push(Request::Group);
                    }
                });
            };
            if self.selected && selection.count > 1 {
                ui.weak(tr!(pin_selection_count, selection.count));
                ui.separator();
                if clicked(
                    ui,
                    tr!(pin_save_displayed_images_as),
                    "builtin.pinned.selection-save",
                ) {
                    self.requests
                        .push(Request::Layout("builtin.pinned.selection-save"));
                }
                ui.separator();
                let mut hiding = selection.hiding;
                if check(
                    ui,
                    &mut hiding,
                    tr!(hide_other_pins),
                    "builtin.pinned.hide-others",
                ) {
                    self.requests.push(Request::HideOthers);
                    ui.close();
                }
                ui.collapsing(tr!(align), |ui| {
                    for (id, title) in super::layout::actions() {
                        if clicked(ui, title, id) {
                            self.requests.push(Request::Layout(id));
                        }
                    }
                });
                move_group(ui, self);
                let mut locked = selection.locked;
                if check(ui, &mut locked, tr!(lock), "builtin.pinned.lock") {
                    self.requests.push(Request::LockSelection(locked));
                    ui.close();
                }
                if clicked(ui, tr!(close), "Escape") {
                    return Some(false);
                }
                if clicked(ui, tr!(destroy), "Ctrl+D") {
                    return Some(true);
                }
                return None;
            }
            if matches!(scope, Scope::PinImage | Scope::PinText) {
                let mut enabled = self.selectable.unwrap_or(self.prefs.selectable_text);
                let (selectable, all) = if scope == Scope::PinText {
                    (
                        "builtin.pinned.text.selection",
                        "builtin.pinned.text.select-all",
                    )
                } else {
                    (
                        "builtin.pinned.image.text-selectable",
                        "builtin.pinned.image.select-all",
                    )
                };
                if check(ui, &mut enabled, tr!(selectable_text), selectable) {
                    self.toggle_selectable(ui.ctx(), settings);
                }
                if enabled && clicked(ui, tr!(select_all_text), all) {
                    self.select_all(ui.ctx(), settings);
                }
                if let Content::Html(doc) = &mut self.content {
                    check(
                        ui,
                        &mut doc.ignore,
                        tr!(ignore_formatting),
                        "builtin.pinned.text.ignore-format",
                    );
                }
                ui.separator();
            }
            if let Content::Files(paths, _) = &self.content {
                if let Err(err) = super::files::menu(ui, paths, self.menu_file) {
                    self.notice(err);
                }
            } else if clicked(ui, tr!(copy), "Ctrl+C") {
                self.copy(ui.ctx());
            }
            if self.source_document().is_some() && clicked(ui, tr!(copy_plain_text), "Ctrl+Shift+C")
            {
                self.copy_source(ui.ctx(), false);
            }
            if matches!(self.source_document(), Some(Content::Html(_)))
                && clicked(ui, tr!(copy_html), "Ctrl+Alt+C")
            {
                self.copy_source(ui.ctx(), true);
            }
            if !matches!(self.content, Content::Files(..))
                && clicked(ui, tr!(copy_as_file), "builtin.pinned.copy-file")
            {
                self.requests.push(Request::CopyFile);
            }
            if clicked(ui, tr!(pin_save_as_dialog), "Ctrl+S") {
                self.save(ui.ctx(), status, false);
            }
            if clicked(ui, tr!(quick_save), "Ctrl+Shift+S") {
                self.save(ui.ctx(), status, true);
            }
            if self.document_pair()
                && clicked(
                    ui,
                    if self.content.text().is_some() {
                        tr!(show_annotations)
                    } else {
                        tr!(show_source_document)
                    },
                    "H",
                )
            {
                self.switch_view();
            }
            if !self.document_pair() && !self.annotation {
                if let Content::Pixels(p) = &self.content {
                    let mut hidden = p.marks_hidden;
                    if !p.marks().is_empty() && check(ui, &mut hidden, tr!(hide_annotations), "H") {
                        self.toggle_marks();
                    }
                }
            }
            if clicked(ui, tr!(annotation_toolbar), "Ctrl+E") {
                self.toggle_annotation();
            }
            if matches!(self.content, Content::Pixels(_)) {
                if self.live.as_mut().is_some_and(|live| live.menu(ui)) {
                    self.convert_live();
                }
                if clicked(ui, tr!(print), "Ctrl+P") {
                    self.print();
                }
                if clicked(ui, tr!(recognize_text), "") {
                    if settings.show_dialog_on_recognition {
                        self.requests.push(Request::Scan(Mode::Ocr));
                    } else {
                        self.recognize(ui.ctx(), settings, false, true);
                    }
                }
                if clicked(ui, tr!(copy_recognized_text), "Shift+C") {
                    self.recognize(ui.ctx(), settings, true, false);
                }
                if scope == Scope::PinImage {
                    for (label, key, mode) in [
                        (tr!(recognize_barcode), "Shift+D", Mode::Codes),
                        (tr!(table_recognition), "Shift+Q", Mode::Table),
                        (tr!(formula_recognition), "Shift+F", Mode::Formula),
                    ] {
                        if clicked(ui, label, key) {
                            self.requests.push(Request::Scan(mode));
                        }
                    }
                }
                if self.live.is_none()
                    && !self.document_pair()
                    && matches!(&self.content, Content::Pixels(p) if p.still())
                {
                    if self.translation.busy() {
                        if clicked(ui, tr!(cancel_translation), "Ctrl+Q") {
                            self.stop_translation();
                        }
                    } else {
                        if self.alternate.is_some()
                            && clicked(
                                ui,
                                if self.translated {
                                    tr!(show_original)
                                } else {
                                    tr!(show_translation)
                                },
                                "Ctrl+Q",
                            )
                        {
                            self.switch_view();
                        }
                        if clicked(
                            ui,
                            if self.alternate.is_some() {
                                tr!(translate_again)
                            } else {
                                tr!(translate)
                            },
                            if self.alternate.is_some() {
                                ""
                            } else {
                                "Ctrl+Q"
                            },
                        ) {
                            self.start_translation(ui.ctx());
                        }
                    }
                }
                if !self.blocked(LOCK_MOVE) {
                    ui.collapsing(tr!(image_processing), |ui| {
                        for (op, label, key) in [
                            (1, tr!(rotate_clockwise), "1"),
                            (2, tr!(rotate_counterclockwise), "2"),
                            (3, tr!(flip_horizontally), "3"),
                            (4, tr!(flip_vertically), "4"),
                            (5, tr!(grayscale), "5"),
                            (6, tr!(invert), "6"),
                            (7, tr!(increase_brightness), "7"),
                            (8, tr!(decrease_brightness), "8"),
                        ] {
                            if self.live.is_some() && op > 4 {
                                continue;
                            }
                            if clicked(ui, label, key) {
                                self.transform(op);
                            }
                        }
                        if scope == Scope::PinImage {
                            for (label, key, delta) in [
                                (tr!(increase_opacity), "CloseBracket", 10.),
                                (tr!(decrease_opacity), "OpenBracket", -10.),
                            ] {
                                if clicked(ui, label, key) {
                                    self.adjust_opacity(delta);
                                }
                            }
                        }
                        if clicked(ui, tr!(reset_image), "0") {
                            self.reset_processing();
                        }
                    });
                }
                if let Content::Pixels(p) = &mut self.content {
                    if clicked(ui, tr!(edit_current_image), "") {
                        self.edit = Some(p.output());
                    }
                    p.controls(ui);
                }
            }
            ui.separator();
            check(ui, &mut self.topmost, tr!(always_on_top), "T");
            check(ui, &mut self.locked, tr!(lock), "L");
            check(
                ui,
                &mut self.passthrough,
                tr!(click_through),
                "builtin.pinned.through",
            );
            check(ui, &mut self.shadow, tr!(window_shadow), "Y");
            check(
                ui,
                &mut self.selected,
                tr!(multi_select),
                "builtin.pinned.select",
            );
            if clicked(ui, tr!(pin_title), "F2") {
                self.title = true;
                self.editing_title = true;
            }
            if clicked(ui, tr!(thumbnail), "builtin.pinned.thumbnail") {
                self.thumbnail(self.thumbnail.is_none());
            }
            if self.live.is_none()
                && !self.blocked(LOCK_MOVE)
                && clicked(
                    ui,
                    tr!(select_thumbnail_region),
                    "builtin.pinned.select-roi",
                )
            {
                self.toggle_region();
            }
            if self.thumbnail.is_some()
                && clicked(ui, tr!(restore_region), "builtin.pinned.restore-roi")
            {
                self.thumbnail(false);
            }
            if clicked(ui, tr!(reset), "builtin.pinned.reset") {
                self.toggle_reset();
            }
            if clicked(ui, tr!(hide_other_pins), "V") {
                self.requests.push(Request::HideOthers);
            }
            move_group(ui, self);
            if clicked(ui, tr!(pin_settings), "Ctrl+Shift+P") {
                self.requests.push(Request::Settings);
            }
            if clicked(ui, tr!(hide), "builtin.pinned.hide") {
                self.visible = false;
            }
            if !self.blocked(LOCK_POINTER_CLOSE) {
                if clicked(ui, tr!(close), "Escape") {
                    return Some(false);
                }
                if clicked(ui, tr!(destroy), "Ctrl+D") {
                    return Some(true);
                }
            }
            None
        }
        fn paint_shadow(&self, ui: &Ui, area: Rect) {
            let appearance = crate::selection::appearance(ui.ctx());
            let target = if self.passthrough {
                appearance.click_through_shade
            } else if !ui.input(|i| i.focused) {
                if self.thumbnail.is_some() {
                    0xff969696
                } else {
                    0xff646464
                }
            } else if self.locked {
                appearance.locked
            } else {
                self.prefs
                    .groups
                    .iter()
                    .find(|g| g.id == self.group)
                    .and_then(|g| g.color)
                    .unwrap_or(appearance.accent)
            };
            let step = self.shade_started.elapsed().as_millis() / 33;
            let color = if appearance.animate && step < 30 {
                ui.ctx().request_repaint_after(Duration::from_millis(33));
                let t = step as f32 / 30.;
                let (offset, height) = if t >= 10. / 11. {
                    (10.5 / 11., 0.984375)
                } else if t >= 8. / 11. {
                    (9. / 11., 0.9375)
                } else if t >= 4. / 11. {
                    (6. / 11., 0.75)
                } else {
                    (0., 0.)
                };
                let amount = 7.5625 * (t - offset).powi(2) + height;
                let channel = |value: u8| (255. + (value as f32 - 255.) * amount).round() as u8;
                let [_, r, g, b] = target.to_be_bytes();
                Color32::from_rgba_unmultiplied(
                    channel(r),
                    channel(g),
                    channel(b),
                    if self.shadow { 255 } else { channel(0) },
                )
            } else if self.shadow {
                crate::dashboard::color(target)
            } else {
                return;
            };
            let shadow = egui::epaint::Shadow {
                offset: [0, 0],
                blur: 15,
                spread: 2,
                color,
            }
            .as_shape(area, 0.);
            let outer = ui.max_rect();
            for clip in [
                Rect::from_min_max(outer.min, pos2(outer.right(), area.top())),
                Rect::from_min_max(pos2(outer.left(), area.bottom()), outer.max),
                Rect::from_min_max(pos2(outer.left(), area.top()), area.left_bottom()),
                Rect::from_min_max(area.right_top(), pos2(outer.right(), area.bottom())),
            ] {
                ui.painter().with_clip_rect(clip).add(shadow.clone());
            }
        }
        fn window(
            &mut self,
            ui: &mut Ui,
            status: &mut String,
            mouse: &MouseSettings,
            settings: &RecognitionSettings,
            input: &ritsukage_settings_core::InputSettings,
        ) -> Option<bool> {
            let area = ui.max_rect();
            if let Some(tx) = self.batch_frame.take() {
                self.render(ui, area, 1., false);
                super::annotation::send_document_frame(ui, area, tx);
                ui.ctx().request_repaint();
                return None;
            }
            if self.annotation && self.content.text().is_some() {
                self.render(ui, area, 1., false);
                if self.document_frame.is_none() {
                    self.document_frame = Some(super::annotation::document_frame(ui, area));
                }
                return None;
            }
            let zoom = self.zoom;
            let commands = if self.editing_title || self.menu_pos.is_some() || self.brush.writing()
            {
                Vec::new()
            } else {
                if self.ocr.selected.is_some()
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
                {
                    self.ocr.selected = None;
                    self.ocr.menu = false;
                }
                crate::input_runtime::pin_commands(ui.ctx(), self.scope(), input)
            };
            if ui.input(|i| i.pointer.primary_pressed()) {
                self.document_selected = false;
            }
            let thumbnail = self.thumbnail;
            let mut opacity = self.opacity / 100.;
            if self.passthrough {
                opacity = opacity.min(self.prefs.mouse_through_opacity);
            }
            let attention = self
                .flash
                .is_some_and(|time| time.elapsed() < Duration::from_millis(900));
            if attention && self.prefs.translucent_on_attention {
                opacity = opacity.min(0.65);
            }
            let selectable = self.selectable.unwrap_or(self.prefs.selectable_text)
                && (self.thumbnail.is_none() || self.prefs.thumbnail_selectable_text);
            let drag_rect = self.render(ui, area, opacity, selectable);
            ui.set_opacity(1.);
            if selectable && !self.annotation {
                let to_screen = egui::emath::RectTransform::from_to(self.visible_uv(), area);
                let highlight = |a: usize, b: usize, color: Color32| {
                    for (_, rect) in &self.ocr.lines[a.min(b)..=a.max(b)] {
                        let bounds = to_screen.transform_rect(*rect).intersect(area);
                        if bounds.is_positive() {
                            ui.painter().rect_filled(bounds, 1., color);
                        }
                    }
                };
                for &(start, end, color) in &self.ocr.highlight {
                    let [_, r, g, b] = color.to_be_bytes();
                    highlight(start, end, Color32::from_rgba_unmultiplied(r, g, b, 100));
                }
                if let Some((a, b)) = self.ocr.selected {
                    highlight(a, b, Color32::from_rgba_unmultiplied(55, 137, 245, 82));
                }
            }
            let progress = if self.translation.busy() {
                Some(tr!(pin_translation_in_progress))
            } else {
                self.live.as_ref().and_then(|live| live.status())
            };
            if let Some(status) = progress {
                let galley = ui.painter().layout(
                    status.into(),
                    egui::FontId::proportional(14.),
                    Color32::WHITE,
                    (area.width() - 20.).max(20.),
                );
                let rect = Rect::from_center_size(area.center(), galley.size());
                ui.painter()
                    .rect_filled(rect.expand(5.), 3., Color32::from_black_alpha(188));
                ui.painter().galley(rect.min, galley, Color32::WHITE);
            }
            let response = ui.interact(
                drag_rect,
                ui.scope_id().with("pin-content"),
                Sense::click_and_drag(),
            );
            let point = ui
                .input(|i| i.pointer.latest_pos())
                .unwrap_or(area.center());
            if selectable
                && response.hovered()
                && !self.live_running()
                && !self.ocr.attempted
                && matches!(self.content, Content::Pixels(_))
            {
                self.recognize(ui.ctx(), settings, false, false);
            }
            self.poll_recognition(ui.ctx(), settings);
            let mut close = None;
            if ui.input(|i| i.viewport().close_requested()) {
                if self.blocked(LOCK_KEY_CLOSE) {
                    ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
                } else {
                    close = Some(false);
                }
            }
            if self.menu_pos.is_none() && !self.editing_title {
                close = close.or_else(|| self.keyboard(ui, status, settings, mouse, &commands));
                if !self.ocr.menu {
                    close = close.or_else(|| {
                        self.pointer(ui, &response, area, point, mouse, settings, selectable)
                    });
                }
            }

            if self.ocr.menu {
                if let Some((a, b)) = self.ocr.selected {
                    let popup = egui::Area::new(ui.scope_id().with("ocr-popup"))
                        .fixed_pos(area.left_top())
                        .show(ui.ctx(), |ui| {
                            egui::Frame::popup(ui.style()).show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    if ui.button(tr!(copy)).clicked() {
                                        self.copy_lines(
                                            ui.ctx(),
                                            settings,
                                            true,
                                            settings.show_dialog_on_copy_selected,
                                        );
                                        self.ocr.menu = false;
                                    }
                                    for color in &self.prefs.text_highlight_colors {
                                        let [_, red, green, blue] = color.to_be_bytes();
                                        if ui
                                            .add(
                                                egui::Button::new("  ")
                                                    .fill(Color32::from_rgb(red, green, blue)),
                                            )
                                            .clicked()
                                        {
                                            self.ocr.highlight.push((a.min(b), a.max(b), *color));
                                            self.ocr.menu = false;
                                        }
                                    }
                                    if ui.button(tr!(clear)).clicked() {
                                        self.ocr.highlight.clear();
                                        self.ocr.menu = false;
                                    }
                                    if ui.button("×").clicked() {
                                        self.ocr.menu = false;
                                    }
                                });
                            });
                        });
                    if ui.input(|i| i.pointer.any_pressed()) && !popup.response.rect.contains(point)
                    {
                        self.ocr.menu = false;
                    }
                } else {
                    self.ocr.menu = false;
                }
            }
            if self.selected || attention {
                if !attention || self.flash.unwrap().elapsed().as_millis() / 150 % 2 == 0 {
                    ui.painter().rect_stroke(
                        area,
                        0.,
                        (2., Color32::from_rgb(0, 100, 250)),
                        egui::StrokeKind::Inside,
                    );
                }
                if attention {
                    ui.ctx().request_repaint_after(Duration::from_millis(60));
                }
            }
            if self.locked && self.prefs.show_lock_indicator {
                let r = Rect::from_min_size(area.min + vec2(6., 9.), vec2(12., 9.));
                ui.painter().circle_stroke(
                    r.center_top(),
                    4.,
                    (2., Color32::from_rgb(250, 168, 0)),
                );
                ui.painter()
                    .rect_filled(r, 2., Color32::from_rgb(250, 168, 0));
            }
            let notice = self
                .message
                .as_ref()
                .filter(|(_, t)| t.elapsed() < Duration::from_secs(1));
            if self.title || notice.is_some() {
                let text = notice.map_or(self.name.label(), |(s, _)| s.as_str());
                let point = if self.prefs.title_position == 1 {
                    area.center_top() + vec2(0., 13.)
                } else {
                    area.center_bottom() - vec2(0., 13.)
                };
                let galley = ui.painter().layout_no_wrap(
                    text.into(),
                    egui::FontId::proportional(13.),
                    Color32::WHITE,
                );
                let bounds = Rect::from_center_size(point, galley.size());
                ui.painter()
                    .rect_filled(bounds.expand(4.), 4., Color32::from_black_alpha(175));
                ui.painter().galley(bounds.min, galley, Color32::WHITE);
                if notice.is_some() {
                    ui.ctx().request_repaint_after(Duration::from_millis(500));
                }
            }
            if self.zoom != zoom && self.resize.is_none() && self.thumbnail == thumbnail {
                let wheel = commands
                    .iter()
                    .any(|id| id.starts_with("builtin.pinned.wheel-"))
                    || ui.input(|i| {
                        i.events
                            .iter()
                            .any(|e| matches!(e, Event::MouseWheel { .. }))
                    });
                let mode = if wheel {
                    self.prefs.wheel_zoom_anchor
                } else {
                    self.prefs.reset_zoom_anchor
                };
                let anchor = match mode {
                    1 => point,
                    2 => area.center(),
                    _ => area.min,
                };
                let ratio = self.extent() / area.size();
                if wheel {
                    let offset = anchor - area.min;
                    self.scroll_to((self.scroll + offset) * (self.zoom / zoom) - offset * ratio);
                }
                if let Some(pos) = &mut self.position {
                    *pos += (anchor - area.min) * (Vec2::splat(1.) - ratio);
                }
                ui.ctx().request_repaint();
            }
            close
        }
    }
    mod formula {
        use egui::{emath::TSTransform, pos2, vec2, Color32, FontId, Painter, Rect, Shape, Vec2};
        use std::{iter::Peekable, str::Chars};

        #[derive(Default)]
        struct Layout {
            width: f32,
            above: f32,
            below: f32,
            shapes: Vec<Shape>,
        }
        impl Layout {
            fn text(painter: &Painter, text: &str, size: f32) -> Self {
                let galley =
                    painter.layout_no_wrap(text.into(), FontId::proportional(size), Color32::BLACK);
                let half = galley.size().y * 0.5;
                Self {
                    width: galley.size().x,
                    above: half,
                    below: half,
                    shapes: vec![Shape::galley(pos2(0., -half), galley, Color32::BLACK)],
                }
            }
            fn place(&mut self, mut child: Self, at: Vec2) {
                self.width = self.width.max(at.x + child.width);
                self.above = self.above.max(child.above - at.y);
                self.below = self.below.max(at.y + child.below);
                for shape in &mut child.shapes {
                    shape.translate(at);
                }
                self.shapes.extend(child.shapes);
            }
        }
        struct Parser<'a> {
            painter: &'a Painter,
            chars: Peekable<Chars<'a>>,
        }
        impl Parser<'_> {
            fn row(&mut self, size: f32, depth: usize) -> Option<Layout> {
                let mut row = Layout::default();
                while let Some(&ch) = self.chars.peek() {
                    if ch == '}' {
                        break;
                    }
                    if ch.is_whitespace() {
                        self.chars.next();
                        continue;
                    }
                    let mut atom = self.atom(size, depth + 1)?;
                    let x = atom.width;
                    while let Some(&script @ ('^' | '_')) = self.chars.peek() {
                        self.chars.next();
                        let y = if script == '^' {
                            -size * 0.45
                        } else {
                            size * 0.36
                        };
                        atom.place(self.atom(size * 0.68, depth + 1)?, vec2(x, y));
                    }
                    row.place(atom, vec2(row.width, 0.));
                }
                Some(row)
            }
            fn atom(&mut self, size: f32, depth: usize) -> Option<Layout> {
                if depth > 48 {
                    return None;
                }
                while self.chars.peek().is_some_and(|ch| ch.is_whitespace()) {
                    self.chars.next();
                }
                match self.chars.next()? {
                    '{' => {
                        let row = self.row(size, depth)?;
                        (self.chars.next() == Some('}')).then_some(row)
                    }
                    '}' => None,
                    '\\' => {
                        let mut name = String::new();
                        while self.chars.peek().is_some_and(|ch| ch.is_ascii_alphabetic()) {
                            name.push(self.chars.next()?);
                        }
                        let mut layout = Layout::default();
                        let stroke = ((size * 0.045).max(1.), Color32::BLACK);
                        match name.as_str() {
                            "frac" | "tfrac" | "dfrac" => {
                                let top = self.atom(size * 0.85, depth + 1)?;
                                let bottom = self.atom(size * 0.85, depth + 1)?;
                                let width = top.width.max(bottom.width) + size * 0.35;
                                let t = vec2((width - top.width) * 0.5, -top.below - size * 0.08);
                                let b =
                                    vec2((width - bottom.width) * 0.5, bottom.above + size * 0.08);
                                layout.place(top, t);
                                layout.place(bottom, b);
                                layout.width = width;
                                layout.shapes.push(Shape::line_segment(
                                    [pos2(0., 0.), pos2(width, 0.)],
                                    stroke,
                                ));
                            }
                            "sqrt" => {
                                let body = self.atom(size, depth + 1)?;
                                let top = -body.above - size * 0.08;
                                let low = body.below;
                                let end = body.width + size * 0.73;
                                layout.place(body, vec2(size * 0.65, 0.));
                                layout.width = end;
                                layout.above = -top;
                                layout.shapes.push(Shape::line(
                                    vec![
                                        pos2(0., 0.),
                                        pos2(size * 0.16, -size * 0.09),
                                        pos2(size * 0.35, low),
                                        pos2(size * 0.55, top),
                                        pos2(end, top),
                                    ],
                                    stroke,
                                ));
                            }
                            "left" | "right" | "displaystyle" | "mathrm" | "text" | "mathbf" => {}
                            "" => {
                                let c = self.chars.next()?;
                                return Some(Layout::text(self.painter, &c.to_string(), size));
                            }
                            name => {
                                let glyph = match name {
                                    "alpha" => "α",
                                    "beta" => "β",
                                    "gamma" => "γ",
                                    "delta" => "δ",
                                    "epsilon" => "ε",
                                    "zeta" => "ζ",
                                    "eta" => "η",
                                    "theta" => "θ",
                                    "iota" => "ι",
                                    "kappa" => "κ",
                                    "lambda" => "λ",
                                    "mu" => "μ",
                                    "nu" => "ν",
                                    "xi" => "ξ",
                                    "pi" => "π",
                                    "rho" => "ρ",
                                    "sigma" => "σ",
                                    "tau" => "τ",
                                    "upsilon" => "υ",
                                    "phi" => "φ",
                                    "chi" => "χ",
                                    "psi" => "ψ",
                                    "omega" => "ω",
                                    "Delta" => "Δ",
                                    "Gamma" => "Γ",
                                    "Theta" => "Θ",
                                    "Lambda" => "Λ",
                                    "Sigma" => "Σ",
                                    "Phi" => "Φ",
                                    "Omega" => "Ω",
                                    "sum" => "∑",
                                    "prod" => "∏",
                                    "int" => "∫",
                                    "oint" => "∮",
                                    "partial" => "∂",
                                    "nabla" => "∇",
                                    "cdot" => "·",
                                    "times" => "×",
                                    "div" => "÷",
                                    "pm" => "±",
                                    "infty" => "∞",
                                    "leq" | "le" => "≤",
                                    "geq" | "ge" => "≥",
                                    "neq" | "ne" => "≠",
                                    "approx" => "≈",
                                    "equiv" => "≡",
                                    "rightarrow" | "to" => "→",
                                    "leftarrow" => "←",
                                    "in" => "∈",
                                    "forall" => "∀",
                                    "exists" => "∃",
                                    "sin" | "cos" | "tan" | "ln" | "log" | "lim" | "exp"
                                    | "max" | "min" => name,
                                    _ => return None,
                                };
                                layout = Layout::text(self.painter, glyph, size);
                            }
                        }
                        Some(layout)
                    }
                    ch => Some(Layout::text(self.painter, &ch.to_string(), size)),
                }
            }
        }
        pub(super) fn render(painter: &Painter, area: Rect, source: &str, zoom: f32) {
            let source = source
                .trim()
                .trim_matches('$')
                .trim_start_matches("\\(")
                .trim_end_matches("\\)")
                .trim_start_matches("\\[")
                .trim_end_matches("\\]");
            let size = 28. * zoom;
            let mut parser = Parser {
                painter,
                chars: source.chars().peekable(),
            };
            let mut layout = parser
                .row(size, 0)
                .filter(|l| !l.shapes.is_empty() && parser.chars.peek().is_none())
                .unwrap_or_else(|| Layout::text(painter, source, size));
            let bounds = vec2(layout.width, layout.above + layout.below).max(Vec2::splat(1.));
            let scale = ((area.size() - Vec2::splat(12.)).max(Vec2::splat(1.)) / bounds)
                .min_elem()
                .min(1.);
            let offset =
                area.center().to_vec2() - bounds * (scale * 0.5) + vec2(0., layout.above * scale);
            for shape in &mut layout.shapes {
                shape.transform(TSTransform::new(offset, scale));
            }
            painter.extend(layout.shapes);
        }
    }
}
use content::Content;
use window::Pin;

#[cfg(windows)]
fn native_drag(paths: &[PathBuf]) -> Result<(), String> {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr};
    #[link(name = "shell32")]
    extern "system" {
        fn ILCreateFromPathW(path: *const u16) -> *mut c_void;
        fn ILFree(pidl: *mut c_void);
        fn SHCreateDataObject(
            folder: *const c_void,
            count: u32,
            items: *const *mut c_void,
            inner: *mut c_void,
            iid: *const u128,
            object: *mut *mut c_void,
        ) -> i32;
        fn SHDoDragDrop(
            owner: *mut c_void,
            object: *mut c_void,
            source: *mut c_void,
            effects: u32,
            result: *mut u32,
        ) -> i32;
    }
    #[link(name = "ole32")]
    extern "system" {
        fn OleInitialize(reserved: *mut c_void) -> i32;
        fn OleUninitialize();
    }
    // IDataObject (0000010e-0000-0000-c000-000000000046), in native GUID byte order.
    let iid = 0x46000000000000c0000000000000010eu128;
    let error = || tr!(could_not_drag_pin_content).to_owned();
    unsafe {
        if OleInitialize(ptr::null_mut()) < 0 {
            return Err(error());
        }
        let items = paths
            .iter()
            .filter_map(|path| {
                let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
                let item = ILCreateFromPathW(name.as_ptr());
                (!item.is_null()).then_some(item)
            })
            .collect::<Vec<_>>();
        let mut object = ptr::null_mut();
        let mut result = Err(error());
        if !items.is_empty()
            && SHCreateDataObject(
                ptr::null(),
                items.len() as u32,
                items.as_ptr(),
                ptr::null_mut(),
                &iid,
                &mut object,
            ) >= 0
        {
            let mut effect = 0;
            if SHDoDragDrop(ptr::null_mut(), object, ptr::null_mut(), 1, &mut effect) >= 0 {
                result = Ok(());
            }
            let table = *(object as *const *const *const c_void);
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(*table.add(2));
            release(object);
        }
        for item in items {
            ILFree(item);
        }
        OleUninitialize();
        result
    }
}

mod session {
    use super::{window::StoredPin, Pin, Pins, PinsSettings};
    use std::{
        fs::File,
        io::{self, BufReader, BufWriter, Read, Write},
        path::PathBuf,
        sync::Arc,
    };

    const FORMAT: &[u8; 8] = b"RCPINS01";
    #[derive(serde::Serialize, serde::Deserialize)]
    struct Manifest {
        suspended: bool,
        active: Vec<StoredPin>,
        closed: Vec<StoredPin>,
    }
    pub(super) struct Loaded {
        pub suspended: bool,
        pub active: Vec<Pin>,
        pub closed: Vec<Pin>,
    }
    pub(super) fn path() -> PathBuf {
        ritsukage_settings_core::data_directory()
            .join("pins")
            .join("session.rgp")
    }
    pub(super) fn load(prefs: Arc<PinsSettings>, directory: Arc<PathBuf>) -> io::Result<Loaded> {
        let mut input = BufReader::new(File::open(path())?);
        let mut id = [0; 8];
        input.read_exact(&mut id)?;
        if &id != FORMAT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut len = [0; 8];
        input.read_exact(&mut len)?;
        let len = u64::from_le_bytes(len);
        if len > 64 * 1024 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let manifest: Manifest = serde_json::from_reader(input.by_ref().take(len))?;
        let mut read = |views: Vec<StoredPin>| {
            views
                .into_iter()
                .map(|view| view.read(&mut input, prefs.clone(), directory.clone()))
                .collect::<io::Result<Vec<_>>>()
        };
        Ok(Loaded {
            suspended: manifest.suspended,
            active: read(manifest.active)?,
            closed: read(manifest.closed)?,
        })
    }
    pub(super) fn save(pins: &Pins) -> io::Result<()> {
        let path = path();
        let directory = path.parent().unwrap();
        if pins.active.is_empty() && pins.deferred.is_empty() && pins.closed.is_empty() {
            if path.exists() {
                std::fs::remove_file(path)?;
            }
            return Ok(());
        }
        let active = || pins.active.iter().chain(&pins.deferred);
        let manifest = Manifest {
            suspended: pins.suspended,
            active: active()
                .map(|pin| {
                    let mut saved = pin.stored();
                    if pin.group == pins.active_group && pins.hidden_by_pin.contains(&pin.id) {
                        saved.visible = true;
                    }
                    saved
                })
                .collect(),
            closed: pins.closed.iter().map(Pin::stored).collect(),
        };
        let metadata = serde_json::to_vec(&manifest)?;
        std::fs::create_dir_all(directory)?;
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        {
            let mut stream = BufWriter::new(temp.as_file_mut());
            stream.write_all(FORMAT)?;
            stream.write_all(&(metadata.len() as u64).to_le_bytes())?;
            stream.write_all(&metadata)?;
            for pin in active().chain(&pins.closed) {
                pin.content.write_frames(&mut stream)?;
                if let Some(other) = &pin.alternate {
                    other.write_frames(&mut stream)?;
                }
            }
            stream.flush()?;
        }
        temp.persist(path).map_err(|err| err.error)?;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Pins {
    hdr_settings: (u8, bool),
    batch_color: u8,
    batch: Option<batch::Progress>,
    session_enabled: bool,
    loading: Option<Receiver<std::io::Result<session::Loaded>>>,
    deferred: Vec<Pin>,
    prefs: std::sync::Arc<PinsSettings>,
    output_directory: std::sync::Arc<PathBuf>,
    mouse: MouseSettings,
    recognition: RecognitionSettings,
    scan: Option<Box<crate::selection::RecognitionWindow>>,
    show_settings: bool,
    copied_file: Option<tempfile::TempDir>,
    last_group: String,
    hidden_by_pin: Vec<u64>,
    replace: Option<u64>,
    confirmation: Option<(Content, Option<u64>, bool)>,
    skip_long_text: bool,
    group_windows: groups::Windows,
    next_id: u64,
    tray: tray::State,
    suspended: bool,
    active: Vec<Pin>,
    closed: VecDeque<Pin>,
    active_group: String,
    message: String,
    importing: Option<Receiver<Result<(String, Content), String>>>,
}

impl Pins {
    pub(super) fn has_pending_viewport(&self) -> bool {
        self.group_windows.open()
            || self.confirmation.is_some()
            || self.batch.is_some()
            || self.scan.is_some()
            || self.loading.is_some()
            || self.importing.is_some()
            || (!self.suspended && self.active.iter().any(|pin| pin.visible))
    }
    pub(super) fn add_image(&mut self, image: RgbaImage) {
        self.add(PinName::Screenshot, Content::image(image));
    }

    fn add(&mut self, name: PinName, content: Content) {
        self.insert(name, content, None);
    }
    fn insert(&mut self, name: PinName, content: Content, replace: Option<u64>) -> Option<u64> {
        let group = &self.active_group;
        let same = |p: &Pin| p.live.is_none() && p.group == *group && p.content.same(&content);
        if self.prefs.duplicate_behavior == 2 {
            if let Some(i) = self.closed.iter().rposition(same) {
                let id = self.closed[i].id;
                self.restore_at(i);
                return Some(id);
            }
        }
        if self.prefs.duplicate_behavior != 3 {
            if let Some(pin) = self.active.iter_mut().find(|p| same(p)) {
                if self.prefs.duplicate_behavior != 1 {
                    self.suspended = false;
                    pin.visible = true;
                    pin.focus = self.prefs.duplicate_behavior == 0;
                }
                return None;
            }
        }
        Some(self.create(name, content, replace))
    }

    fn create(&mut self, name: PinName, content: Content, replace: Option<u64>) -> u64 {
        if self.suspended && self.prefs.keep_others_hidden_on_new_pin {
            for p in &mut self.active {
                p.visible = false;
            }
        } else if !self.prefs.keep_others_hidden_on_new_pin {
            self.reveal_peers();
        }
        self.suspended = false;
        self.next_id += 1;
        let mut pin = Pin::new(
            self.next_id,
            name,
            content,
            self.prefs.clone(),
            self.output_directory.clone(),
        );
        pin.set_preferences(self.prefs.clone(), self.output_directory.clone());
        pin.group.clone_from(&self.active_group);
        self.active.push(pin);
        self.message = tr!(pin_created_with_id, self.next_id);
        if let Some(source) = replace.filter(|_| self.prefs.replacement_action != 0) {
            self.close(source, self.prefs.replacement_action == 2);
        }
        self.next_id
    }

    fn close(&mut self, id: u64, discard: bool) {
        let Some(index) = self.active.iter().position(|pin| pin.id == id) else {
            return;
        };
        let mut pin = self.active.remove(index);
        self.hidden_by_pin.retain(|&hidden| hidden != id);
        pin.sleep();
        pin.stop_translation();
        if discard || self.prefs.history_limit == 0 {
            return;
        }
        if pin.bytes() > 128 * 1024 * 1024 {
            self.message = tr!(pin_too_large_for_history).into();
            return;
        }
        self.closed.push_back(pin);
        self.trim_history();
    }
    fn trim_history(&mut self) {
        while self.closed.len() > self.prefs.history_limit
            || self.closed.iter().map(Pin::bytes).sum::<usize>() > 128 * 1024 * 1024
        {
            self.closed.pop_front();
        }
    }

    fn restorable_count(&self) -> usize {
        self.closed
            .iter()
            .filter(|pin| pin.group == self.active_group)
            .count()
    }
    fn restore(&mut self) {
        let index = if self.prefs.restore_order == 1 {
            self.closed
                .iter()
                .enumerate()
                .filter(|(_, pin)| pin.group == self.active_group)
                .max_by_key(|(_, p)| p.id)
                .map(|(i, _)| i)
        } else {
            self.closed
                .iter()
                .rposition(|pin| pin.group == self.active_group)
        };
        if let Some(i) = index {
            self.restore_at(i);
        }
    }
    fn restore_at(&mut self, i: usize) {
        if let Some(mut pin) = self.closed.remove(i) {
            self.suspended = false;
            pin.visible = true;
            pin.hidden_in_group = false;
            pin.passthrough = false;
            pin.focus = self.prefs.activate_on_new_pin;
            pin.set_preferences(self.prefs.clone(), self.output_directory.clone());
            self.active.push(pin);
        }
    }
    fn reveal_peers(&mut self) {
        if self.hidden_by_pin.is_empty() {
            return;
        }
        for pin in &mut self.active {
            if pin.group == self.active_group && self.hidden_by_pin.contains(&pin.id) {
                pin.visible = true;
            }
        }
        self.hidden_by_pin.clear();
    }
    fn toggle_peers(&mut self, id: u64) {
        if !self.hidden_by_pin.is_empty() {
            self.reveal_peers();
            return;
        }
        let protect_selection = self.active.iter().any(|p| p.id == id && p.selected);
        self.hide_pins(|pin| pin.id == id || (protect_selection && pin.selected));
    }
    fn hide_pins(&mut self, keep: impl Fn(&Pin) -> bool) {
        for pin in &mut self.active {
            if pin.visible && !keep(pin) {
                pin.visible = false;
                self.hidden_by_pin.push(pin.id);
            }
        }
    }

    fn decode(path: PathBuf, _hdr: (u8, bool)) -> Result<(String, Content), String> {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        #[cfg(not(target_os = "linux"))]
        if let Some(source) = hdr::open(&path, _hdr)? {
            return Ok((name, Content::hdr(source)));
        }
        let doc = AnimationDocument::open(path).map_err(|e| e.to_string())?;
        Ok((name, Content::animation(doc)))
    }

    fn open(&mut self, path: PathBuf) {
        self.replace = None;
        let (tx, rx) = std::sync::mpsc::channel();
        self.importing = Some(rx);
        let settings = self.hdr_settings;
        std::thread::spawn(move || {
            let _ = tx.send(Self::decode(path, settings));
        });
    }
    pub(super) fn drop_files(&mut self, paths: Vec<PathBuf>, replace: Option<u64>) {
        let kinds = self.prefs.supported_content_kinds;
        if paths.is_empty() || self.importing.is_some() {
            return;
        }
        if kinds & IMAGES != 0 && paths.len() == 1 {
            let (tx, rx) = std::sync::mpsc::channel();
            self.importing = Some(rx);
            self.replace = replace;
            let settings = self.hdr_settings;
            std::thread::spawn(move || {
                let decoded = Self::decode(paths[0].clone(), settings).or_else(|error| {
                    if kinds & FILES != 0 {
                        Ok((tr!(files).to_owned(), Content::files(paths)))
                    } else {
                        Err(error)
                    }
                });
                let _ = tx.send(decoded);
            });
        } else if kinds & FILES != 0 {
            self.insert(
                PinName::User(tr!(files).into()),
                Content::files(paths),
                replace,
            );
        } else {
            self.message = tr!(file_pins_are_disabled).into();
        }
    }

    fn paste(&mut self) -> bool {
        self.paste_into(None)
    }
    pub(super) fn drop_text(&mut self, text: String) {
        if let Some(content) = content::parse_text(text, self.prefs.supported_content_kinds) {
            self.paste_content(content, None);
        } else {
            self.message = tr!(this_pin_type_is_disabled).into();
        }
    }
    fn paste_content(&mut self, content: Content, source: Option<u64>) {
        if self.prefs.confirm_long_text_paste
            && matches!(&content, Content::Text(_) | Content::Html(_))
            && content.text().unwrap().encode_utf16().count() > 2048
        {
            self.confirmation = Some((content, source, false));
        } else {
            self.insert(PinName::Clipboard, content, source);
        }
    }
    fn paste_into(&mut self, source: Option<u64>) -> bool {
        match content::clipboard(self.prefs.supported_content_kinds, self.hdr_settings) {
            Ok(content) => {
                self.paste_content(content, source);
                true
            }
            Err(err) => {
                self.message = err;
                false
            }
        }
    }

    #[cfg(not(windows))]
    fn finish_drag(&mut self, ctx: &Context, source: u64) {
        let Ok((x, y)) = ritsukage_desktop::cursor_position() else {
            return;
        };
        let pointer = egui::pos2(x as f32, y as f32);
        #[cfg(target_os = "macos")]
        let pointer = pointer / ctx.zoom_factor();
        let target = ctx.input(|i| {
            self.active
                .iter()
                .rev()
                .find(|pin| {
                    if !pin.visible || pin.passthrough || pin.through_pixels {
                        return false;
                    }
                    let viewport = egui::ViewportId::from_hash_of(("pin", pin.id));
                    let Some(view) = i.raw.viewports.get(&viewport) else {
                        return false;
                    };
                    #[cfg(not(target_os = "macos"))]
                    let pointer = pointer / view.native_pixels_per_point.unwrap_or(1.);
                    view.outer_rect.is_some_and(|r| r.contains(pointer))
                })
                .map(|p| (p.id, p.locked))
        });
        let Some(pin) = self.active.iter_mut().find(|p| p.id == source) else {
            return;
        };
        let Some((id, locked)) = target else {
            pin.notice(tr!(pin_drag_target_hint).into());
            return;
        };
        if id == source || locked && self.prefs.lock_restrictions & LOCK_DROP != 0 {
            return;
        }
        let kinds = self.prefs.supported_content_kinds;
        let content = match &pin.content {
            Content::Pixels(raster) if kinds & IMAGES != 0 => {
                #[cfg(not(target_os = "linux"))]
                if let Some(pin) = raster.hdr_output() {
                    return self.paste_content(
                        Content::hdr(std::sync::Arc::unwrap_or_clone(pin)),
                        Some(id),
                    );
                }
                Some(Content::image(raster.output()))
            }
            Content::Files(paths, _) if kinds & FILES != 0 => Some(Content::files(paths.clone())),
            Content::Html(doc) if kinds & TEXT != 0 => Some(Content::html(
                doc.html.clone(),
                doc.plain.clone(),
                doc.ignore,
            )),
            content => content
                .text()
                .and_then(|text| content::parse_text(text.to_owned(), kinds)),
        };
        if let Some(content) = content {
            self.paste_content(content, Some(id));
        }
    }

    fn copy_file(content: &Content) -> Result<Option<tempfile::TempDir>, String> {
        if let Content::Files(paths, _) = content {
            arboard::Clipboard::new()
                .and_then(|mut cb| cb.set().file_list(paths))
                .map_err(|e| e.to_string())?;
            Ok(None)
        } else {
            let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
            let path = dir.path().join(format!("pin.{}", content.extension()));
            content.write(&path)?;
            crate::selection::copy_recording(&[&path])?;
            Ok(Some(dir))
        }
    }
    fn show_windows(&mut self, ctx: &Context, input: &ritsukage_settings_core::InputSettings) {
        if let Some((content, _, skip)) = &mut self.confirmation {
            let mut result = None;
            let title = tr!(long_text_confirmation);
            let builder = egui::ViewportBuilder::default()
                .with_title(title)
                .with_always_on_top()
                .with_inner_size([410., 130.])
                .with_resizable(false);
            crate::show_viewport(
                ctx,
                egui::ViewportId::from_hash_of("long-pin"),
                builder,
                |ui, _| {
                    ui.label(tr!(
                        pin_confirm_large_clipboard_text,
                        content.text().unwrap().encode_utf16().count()
                    ));
                    ui.checkbox(skip, tr!(pin_do_not_ask_again));
                    ui.horizontal(|ui| {
                        if ui.button(tr!(pin)).clicked()
                            || ui.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            result = Some(true);
                        }
                        if ui.button(tr!(cancel)).clicked()
                            || ui.input(|i| {
                                i.key_pressed(egui::Key::Escape) || i.viewport().close_requested()
                            })
                        {
                            result = Some(false);
                        }
                    });
                },
            );
            if let Some(accepted) = result {
                let (content, source, skip) = self.confirmation.take().unwrap();
                self.skip_long_text = skip;
                if accepted {
                    self.insert(PinName::Clipboard, content, source);
                }
            }
        }
        if let Some(rx) = &self.importing {
            match rx.try_recv() {
                Ok(result) => {
                    self.importing = None;
                    match result {
                        Ok((name, content)) => {
                            let source = self.replace.take();
                            self.insert(PinName::User(name), content, source);
                        }
                        Err(err) => self.message = err,
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.importing = None;
                    self.message = tr!(image_loading_interrupted).into();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(60))
                }
            }
        }
        if self.suspended {
            for pin in &mut self.active {
                if pin.live.is_some() {
                    pin.sleep();
                }
            }
            return;
        }
        let mut closed = Vec::new();
        let mut requests = Vec::new();
        let selection = window::Selection::snapshot(self);
        let switched = self.last_group != self.active_group;
        if switched {
            self.last_group.clone_from(&self.active_group);
        }
        for pin in &mut self.active {
            if pin.visible {
                if switched && self.prefs.flash_after_group_switch && pin.group == self.active_group
                {
                    pin.flash = Some(std::time::Instant::now());
                }
                if let Some(discard) = pin.show(
                    ctx,
                    &mut self.message,
                    &self.mouse,
                    &self.recognition,
                    input,
                    &selection,
                ) {
                    closed.push((pin.id, discard));
                }
                let id = pin.id;
                requests.extend(pin.requests.drain(..).map(|request| (id, request)));
            } else {
                pin.sleep();
            }
        }
        for (id, discard) in closed {
            if self.active.iter().any(|p| p.id == id && p.selected) {
                let selection: Vec<_> = self
                    .active
                    .iter()
                    .filter(|pin| pin.selected)
                    .map(|pin| pin.id)
                    .collect();
                for id in selection {
                    self.close(id, discard);
                }
            } else {
                self.close(id, discard);
            }
        }
        for (id, request) in requests {
            match request {
                window::Request::HideOthers => self.toggle_peers(id),
                window::Request::Layout(action) => {
                    if let Err(message) = self.apply_selection(ctx, id, action) {
                        if let Some(source) = self.active.iter_mut().find(|pin| pin.id == id) {
                            source.notice(message);
                        }
                    }
                }
                window::Request::Settings => self.show_settings = true,
                window::Request::Scan(mode) => {
                    if let Some(Content::Pixels(p)) =
                        self.active.iter().find(|p| p.id == id).map(|p| &p.content)
                    {
                        self.scan = Some(Box::new(crate::selection::RecognitionWindow::from_pin(
                            ctx,
                            p.current_image(),
                            mode,
                            self.recognition.language_tag.clone(),
                            self.output_directory.as_ref().clone(),
                        )));
                    }
                }
                window::Request::CopyFile => {
                    if let Some(pin) = self.active.iter_mut().find(|pin| pin.id == id) {
                        match Self::copy_file(&pin.content) {
                            Ok(dir) => self.copied_file = dir,
                            Err(error) => pin.notice(error),
                        }
                    }
                }
                window::Request::MovePeers(delta) => {
                    for pin in &mut self.active {
                        if pin.id != id && pin.selected {
                            pin.move_by_pixels(ctx, delta);
                        }
                    }
                }
                window::Request::OpacityPeers(step) => {
                    for pin in &mut self.active {
                        if pin.id != id && pin.selected {
                            pin.apply_opacity_step(step);
                        }
                    }
                }
                window::Request::ResetPeers => {
                    if let Some(group) = self
                        .active
                        .iter()
                        .find(|p| p.id == id)
                        .map(|p| p.group.clone())
                    {
                        for pin in &mut self.active {
                            if pin.id != id && pin.selected && pin.group == group {
                                pin.toggle_reset();
                            }
                        }
                    }
                }
                window::Request::Group => self.group_windows.create(Some(id)),
                window::Request::MoveGroup(group) => self.move_selection_to(id, &group),
                window::Request::LockSelection(locked) => {
                    for pin in self.active.iter_mut().filter(|pin| pin.selected) {
                        pin.locked = locked;
                    }
                }
                window::Request::Paste => {
                    self.paste_into(Some(id));
                }
                window::Request::Drop(paths) => self.drop_files(paths, Some(id)),
                window::Request::Cycle(backward) => {
                    let next = self
                        .active
                        .iter()
                        .filter(|p| p.visible && p.id != id)
                        .min_by_key(|p| {
                            if backward {
                                id.wrapping_sub(p.id)
                            } else {
                                p.id.wrapping_sub(id)
                            }
                        })
                        .map(|p| p.id);
                    if let Some(target) = self.active.iter_mut().find(|p| Some(p.id) == next) {
                        target.focus = true;
                    }
                }
                #[cfg(not(windows))]
                window::Request::Drag => self.finish_drag(ctx, id),
            }
            ctx.request_repaint();
        }
    }

    fn manager(&mut self, ui: &mut Ui) {
        let mut to_close = None;
        if self.importing.is_none() && ui.input(|i| !i.raw.dropped_files.is_empty()) {
            self.drop_files(
                ui.input(|i| {
                    i.raw
                        .dropped_files
                        .iter()
                        .map(|f| f.path().to_path_buf())
                        .collect()
                }),
                None,
            );
        }
        if !ui.ctx().egui_wants_keyboard_input()
            && ui.input(|i| {
                i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)))
                    || (i.modifiers.command && i.key_pressed(egui::Key::V))
            })
        {
            self.paste();
        }
        if !self.deferred.is_empty() || self.suspended {
            ui.horizontal(|ui| {
                if !self.deferred.is_empty() && ui.button(tr!(restore_previous_pins)).clicked() {
                    self.active.append(&mut self.deferred);
                    self.suspended = false;
                }
                if self.suspended && ui.button(tr!(show_pins)).clicked() {
                    self.suspended = false;
                }
            });
        }
        ui.horizontal(|ui| {
            if ui.button(tr!(pin_from_clipboard)).clicked() {
                self.paste();
            }
            if ui
                .add_enabled(
                    self.importing.is_none(),
                    egui::Button::new(tr!(pin_open_image_dialog)),
                )
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter(
                        tr!(pin_images_and_animations),
                        &["png", "jpg", "jpeg", "gif", "webp", "bmp", "apng"],
                    )
                    .pick_file()
                {
                    self.open(path);
                }
            }
            let closed = self.restorable_count();
            if ui
                .add_enabled(
                    closed > 0,
                    egui::Button::new(tr!(pin_restore_closed_count, closed)),
                )
                .clicked()
            {
                self.restore();
            }
            if self.importing.is_some() {
                ui.spinner();
            }
        });
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        ui.separator();
        if self.active.is_empty() {
            ui.label(tr!(no_pins));
            return;
        }
        let count = self.active.iter().filter(|p| p.selected).count();
        ui.horizontal(|ui| {
            let mut all = count == self.active.len();
            if ui
                .checkbox(
                    &mut all,
                    tr!(pin_select_all_count, count, self.active.len()),
                )
                .changed()
            {
                for p in &mut self.active {
                    p.selected = all;
                }
            }
            let labels = if count == 0 {
                [tr!(show_all), tr!(hide_all)]
            } else {
                [tr!(show_selected), tr!(hide_selected)]
            };
            for (visible, title) in [true, false].into_iter().zip(labels) {
                if ui.button(title).clicked() {
                    if visible {
                        self.suspended = false;
                    }
                    for p in &mut self.active {
                        if count == 0 || p.selected {
                            p.visible = visible;
                        }
                    }
                }
            }
            ui.menu_button(tr!(batch_actions), |ui| {
                if ui
                    .add_enabled(
                        self.can_save_all(),
                        egui::Button::new(tr!(pin_save_all_images_dialog)),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Err(error) = self.save_all(ui.ctx()) {
                        self.message = error;
                    }
                }
                let Some(owner) = self
                    .active
                    .iter()
                    .filter(|p| p.selected)
                    .max_by_key(|p| p.visible)
                    .map(|p| p.id)
                else {
                    return;
                };
                if ui
                    .add_enabled(
                        self.batch.is_none(),
                        egui::Button::new(tr!(pin_save_selection_dialog)),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Err(error) = self.save_selection(ui.ctx(), owner) {
                        self.message = error;
                    }
                }
                if count >= 2 {
                    ui.menu_button(tr!(align), |ui| {
                        for (action, title) in layout::actions() {
                            if ui.button(title).clicked() {
                                ui.close();
                                if let Err(error) = self.apply_selection(ui.ctx(), owner, action) {
                                    self.message = error;
                                }
                            }
                        }
                    });
                }
                ui.menu_button(tr!(move_to_group), |ui| {
                    let prefs = self.prefs.clone();
                    for (id, title, _) in groups::rows(&prefs.groups) {
                        if ui.button(title).clicked() {
                            self.move_selection_to(owner, id);
                            ui.close();
                        }
                    }
                    ui.separator();
                    if ui.button(tr!(pin_move_to_new_group)).clicked() {
                        self.group_windows.create(Some(owner));
                        ui.close();
                    }
                });
                let mut locked = self.active.iter().all(|pin| !pin.selected || pin.locked);
                if ui.checkbox(&mut locked, tr!(lock)).changed() {
                    for pin in self.active.iter_mut().filter(|pin| pin.selected) {
                        pin.locked = locked;
                    }
                    ui.close();
                }
                ui.separator();
                for (discard, label) in
                    [(false, tr!(close_selected)), (true, tr!(discard_selected))]
                {
                    if ui.button(label).clicked() {
                        let ids = self
                            .active
                            .iter()
                            .filter(|p| p.selected)
                            .map(|p| p.id)
                            .collect::<Vec<_>>();
                        for id in ids {
                            self.close(id, discard);
                        }
                        ui.close();
                    }
                }
            });
        });
        let mut groups = groups::rows(&self.prefs.groups)
            .into_iter()
            .map(|(id, _, _)| id.to_owned())
            .filter(|id| self.active.iter().any(|pin| pin.group == *id))
            .collect::<Vec<_>>();
        for pin in &self.active {
            if !groups.contains(&pin.group) {
                groups.push(pin.group.clone());
            }
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for group in groups {
                ui.horizontal(|ui| {
                    ui.strong(groups::label(&self.prefs.groups, &group));
                    if ui.small_button(tr!(select_group)).clicked() {
                        for p in &mut self.active {
                            p.selected = p.group == group;
                        }
                    }
                    let show = !self.active.iter().any(|p| p.group == group && p.visible);
                    if ui
                        .small_button(if show {
                            tr!(show_group)
                        } else {
                            tr!(hide_group)
                        })
                        .clicked()
                    {
                        for p in &mut self.active {
                            if p.group == group {
                                p.visible = show;
                            }
                        }
                    }
                });
                for pin in self.active.iter_mut().filter(|p| p.group == group) {
                    ui.push_id(pin.id, |ui| {
                        ui.group(|ui| {
                            ui.set_min_width(ui.available_width());
                            let compact = ui.available_width() < 550.;
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut pin.selected, format!("#{}", pin.id));
                                pin.name.edit(ui);
                                if !compact {
                                    ui.add_sized(
                                        [
                                            (ui.available_width() - 220.).max(40.),
                                            ui.spacing().interact_size.y,
                                        ],
                                        egui::Label::new(pin.content.description()).truncate(),
                                    );
                                }
                                ui.checkbox(&mut pin.visible, tr!(show));
                                if ui.button(tr!(close)).clicked() {
                                    to_close = Some((pin.id, false));
                                }
                                if ui
                                    .button(tr!(discard_changes))
                                    .on_hover_text(tr!(pin_discard_without_history))
                                    .clicked()
                                {
                                    to_close = Some((pin.id, true));
                                }
                            });
                            if compact {
                                ui.small(pin.content.description());
                            }
                            pin.controls(ui, &mut self.message);
                        });
                    });
                }
            }
        });
        if let Some((id, discard)) = to_close {
            self.close(id, discard);
        }
    }
}

impl CaptureApp {
    pub(super) fn preserved_pin_folder(&self) -> Option<PathBuf> {
        if self.pins.session_enabled {
            return None;
        }
        let path = session::path();
        path.is_file().then(|| path.parent().unwrap().to_owned())
    }

    pub(crate) fn restore_pin_session(&mut self) {
        self.sync_pin_preferences();
        self.pins.session_enabled = true;
        if !session::path().is_file() {
            return;
        }
        let prefs = self.pins.prefs.clone();
        let directory = self.pins.output_directory.clone();
        let wake = self.ctx.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.pins.loading = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(session::load(prefs, directory));
            wake.request_repaint();
        });
    }
    fn finish_pin_restore(&mut self, wait: bool) {
        let Some(receiver) = self.pins.loading.as_ref() else {
            return;
        };
        let result = if wait {
            receiver.recv().ok()
        } else {
            match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
            }
        };
        self.pins.loading = None;
        let Some(Ok(mut loaded)) = result else {
            self.pins.session_enabled = false;
            self.output_message = tr!(pin_session_read_failed_preserved).into();
            return;
        };
        let pins = &mut self.pins;
        let offset = pins.next_id;
        for pin in loaded.active.iter_mut().chain(&mut loaded.closed) {
            pin.id += offset;
            pins.next_id = pins.next_id.max(pin.id);
            pin.set_preferences(pins.prefs.clone(), pins.output_directory.clone());
        }
        if self.settings.pins.restore_on_start {
            if pins.active.is_empty() {
                pins.suspended = loaded.suspended;
            }
            pins.active.append(&mut loaded.active);
        } else {
            pins.deferred = loaded.active;
        }
        pins.closed = loaded
            .closed
            .into_iter()
            .chain(pins.closed.drain(..))
            .collect();
        pins.trim_history();
        self.ctx.request_repaint();
    }
    pub(crate) fn save_pin_session(&mut self) {
        self.finish_pin_restore(true);
        if self.pins.session_enabled {
            if let Err(err) = session::save(&self.pins) {
                self.output_message = tr!(pin_session_save_failed, err);
            }
        }
    }
    pub(crate) fn sync_pin_preferences(&mut self) {
        self.pins.batch_color = self.settings.capture.color_mode;
        self.pins.hdr_settings = (
            self.settings.capture.tone_map,
            self.settings.capture.color_mode == 2,
        );
        self.finish_pin_restore(false);
        annotation::configure(&self.ctx, &self.settings.annotation);
        crate::translation::pin_settings(
            &self.ctx,
            &self.settings.translation,
            &self.settings.network,
        );
        if *self.pins.prefs != self.settings.pins
            || *self.pins.output_directory != self.settings.output_directory
        {
            self.settings.pins.normalize();
            if self.settings.pins.active_group != self.pins.prefs.active_group {
                self.pins
                    .active_group
                    .clone_from(&self.settings.pins.active_group);
            }
            self.pins.prefs = std::sync::Arc::new(self.settings.pins.clone());
            self.pins.output_directory =
                std::sync::Arc::new(self.settings.output_directory.clone());
            for pin in &mut self.pins.active {
                pin.set_preferences(self.pins.prefs.clone(), self.pins.output_directory.clone());
            }
            self.pins.trim_history();
        }
        if self.pins.mouse != self.settings.mouse && self.settings.mouse.valid() {
            self.pins.mouse = self.settings.mouse;
        }
        if self.pins.recognition != self.settings.translation.recognition {
            self.pins
                .recognition
                .clone_from(&self.settings.translation.recognition);
        }
    }
    pub(super) fn pin_window(&mut self, request: crate::live_pin::Request) {
        self.sync_pin_preferences();
        let group = &self.pins.active_group;
        let same = |pin: &Pin| {
            pin.group == *group && pin.live.as_ref().is_some_and(|live| live.matches(&request))
        };
        if self.settings.pins.duplicate_behavior == 2 {
            if let Some(index) = self.pins.closed.iter().rposition(same) {
                self.pins.restore_at(index);
                return;
            }
        }
        if self.settings.pins.duplicate_behavior != 3 {
            if let Some(pin) = self.pins.active.iter_mut().find(|p| same(p)) {
                if self.settings.pins.duplicate_behavior != 1 {
                    pin.visible = true;
                    pin.focus = true;
                    self.pins.suspended = false;
                }
                return;
            }
        }
        let [x, y] = request.position();
        match request.start(&self.ctx) {
            Ok((name, image, live)) => {
                self.pins
                    .create(PinName::User(name), Content::image(image), None);
                let pin = self.pins.active.last_mut().unwrap();
                pin.live = Some(live);
                pin.capture_origin = Some((x, y));
                self.output_message.clone_from(&self.pins.message);
            }
            Err(message) => {
                self.pins.message.clone_from(&message);
                self.output_message = message;
            }
        }
    }
    pub(crate) fn pin_for_translation(&mut self, image: RgbaImage, x: i32, y: i32) {
        self.sync_pin_preferences();
        self.pins
            .create(PinName::Screenshot, Content::image(image), None);
        let pin = self.pins.active.last_mut().unwrap();
        pin.capture_origin = Some((x, y));
        pin.start_translation(&self.ctx);
        self.output_message.clone_from(&self.pins.message);
    }
    #[cfg(not(target_os = "linux"))]
    pub(crate) fn pin_hdr(&mut self, hdr: crate::selection::HdrPin, origin: Option<[i32; 2]>) {
        self.sync_pin_preferences();
        if let Some(id) = self
            .pins
            .insert(PinName::Screenshot, Content::hdr(hdr), None)
        {
            if let Some(pin) = self.pins.active.iter_mut().find(|pin| pin.id == id) {
                pin.capture_origin = origin.map(|[x, y]| (x, y));
            }
        }
        self.output_message.clone_from(&self.pins.message);
    }
    pub(super) fn pin_image_at(&mut self, image: RgbaImage, x: i32, y: i32) {
        self.sync_pin_preferences();
        if let Some(id) = self
            .pins
            .insert(PinName::Screenshot, Content::image(image), None)
        {
            if let Some(pin) = self.pins.active.iter_mut().find(|pin| pin.id == id) {
                pin.capture_origin = Some((x, y));
            }
        }
        self.output_message.clone_from(&self.pins.message);
    }
    pub(super) fn pin_image(&mut self, image: RgbaImage) {
        self.sync_pin_preferences();
        self.pins.add_image(image);
        self.output_message.clone_from(&self.pins.message);
    }

    pub(super) fn show_pins(&mut self, ctx: &Context) {
        self.sync_pin_preferences();
        self.pins.show_windows(ctx, &self.settings.input);
        self.show_pin_groups(ctx);
        self.pins.batch_progress(ctx);
        if std::mem::take(&mut self.pins.show_settings) {
            self.preferences.select_pins();
            self.open_tool(crate::Tool::Settings);
        }
        if let Some(outcome) =
            self.pins.scan.as_mut().and_then(|scan| {
                scan.show(ctx, &mut self.settings.translation, &self.settings.capture)
            })
        {
            self.pins.scan = None;
            match outcome {
                crate::selection::Outcome::Translate(source) => {
                    self.translation_tool.set_text(source);
                    self.present(crate::Tool::Translation);
                }
                crate::selection::Outcome::Copied => {
                    crate::selection::capture_sound(&self.settings.capture, 16)
                }
                crate::selection::Outcome::Saved(path) => {
                    self.output_message = path.display().to_string()
                }
                _ => {}
            }
            ctx.request_repaint();
        }
        if self.pins.active_group != self.settings.pins.active_group {
            self.settings
                .pins
                .active_group
                .clone_from(&self.pins.active_group);
            self.persist();
        }
        if let Some(tool) = annotation::last_tool(ctx) {
            if self.settings.annotation.remember_pinned_tool
                && self.settings.annotation.pinned_last_tool != tool
            {
                self.settings.annotation.pinned_last_tool = tool.to_owned();
                self.persist();
            }
        }
        if std::mem::take(&mut self.pins.skip_long_text) {
            self.settings.pins.confirm_long_text_paste = false;
            self.persist();
        }
        if let Some(image) = self.pins.active.iter_mut().find_map(|p| p.edit.take()) {
            self.edit_image(image);
        }
    }

    pub(super) fn set_pins_visible(&mut self, visible: bool) {
        self.pins.suspended = !visible;
        if visible {
            self.pins.hidden_by_pin.clear();
            for pin in &mut self.pins.active {
                pin.visible = pin.group == self.pins.active_group;
            }
        } else {
            for pin in &mut self.pins.active {
                pin.sleep();
            }
        }
    }

    pub(crate) fn pins_panel_real(&mut self, ui: &mut Ui) {
        self.sync_pin_preferences();
        ui.horizontal(|ui| {
            ui.heading(crate::Tool::Pins.title());
            if ui
                .button(tr!(pin_screenshot_dialog))
                .on_hover_text(tr!(pin_select_area_hint))
                .clicked()
            {
                self.open_tool(crate::Tool::Screenshot);
            }
        });
        ui.horizontal(|ui| {
            let mut active = self.pins.active_group.clone();
            egui::ComboBox::from_id_salt("pin-active-group")
                .width((ui.available_width() - 290.).clamp(110., 210.))
                .selected_text(groups::label(&self.settings.pins.groups, &active))
                .show_ui(ui, |ui| {
                    for (id, title, _) in groups::rows(&self.settings.pins.groups) {
                        ui.selectable_value(&mut active, id.to_owned(), title);
                    }
                });
            if self.pins.active_group != active {
                self.pins.switch_group(active);
            }
            if ui.button(tr!(create_pin_group)).clicked() {
                self.create_pin_group();
            }
            if ui.button(tr!(manage_pin_groups)).clicked() {
                self.manage_pin_groups();
            }
        });
        self.pins.manager(ui);
    }
}

mod tray;
