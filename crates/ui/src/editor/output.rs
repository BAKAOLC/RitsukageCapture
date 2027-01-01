use super::{Icon, Session};
use arboard::{Clipboard, ImageData};
use egui::{ComboBox, Ui};
use image::RgbaImage;
use ritsukage_animation_editor::PixelSource;
use ritsukage_image_codecs::{write_static, AnimationFormat, AnimationWriter, StaticFormat};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Animation(AnimationFormat),
    Still(StaticFormat),
    Pdf,
}
impl Format {
    fn extension(self) -> &'static str {
        match self {
            Self::Animation(AnimationFormat::Gif) => "gif",
            Self::Animation(AnimationFormat::Apng) => "apng",
            Self::Animation(AnimationFormat::WebP) => "webp",
            Self::Still(StaticFormat::Png) => "png",
            Self::Still(StaticFormat::Jpeg) => "jpg",
            Self::Still(StaticFormat::Bmp) => "bmp",
            Self::Still(StaticFormat::Avif) => "avif",
            Self::Pdf => "pdf",
        }
    }
}

struct Export {
    path: PathBuf,
    revision: Option<(u64, u64)>,
    result: Receiver<Result<tempfile::NamedTempFile, String>>,
    completed: Arc<AtomicUsize>,
    total: usize,
}

pub(super) struct Output {
    format: Format,
    quality: u8,
    gif_colors: u16,
    dither: bool,
    lossless: bool,
    busy: Option<Export>,
    pub saved_revision: Option<(u64, u64)>,
    clipboard: Option<Clipboard>,
    pub last: Option<PathBuf>,
}

impl Default for Output {
    fn default() -> Self {
        Self {
            format: Format::Still(StaticFormat::Png),
            quality: 92,
            gif_colors: 256,
            dither: false,
            lossless: true,
            busy: None,
            saved_revision: None,
            clipboard: None,
            last: None,
        }
    }
}
impl Output {
    pub fn reset(&mut self, animated: bool, path: Option<&Path>) {
        self.cancel();
        self.saved_revision = Some((0, 0));
        let ext = path
            .and_then(Path::extension)
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        self.format = if animated {
            Format::Animation(match ext.as_str() {
                "webp" => AnimationFormat::WebP,
                "apng" | "png" => AnimationFormat::Apng,
                _ => AnimationFormat::Gif,
            })
        } else {
            Format::Still(StaticFormat::Png)
        };
    }
    fn clipboard(&mut self) -> Result<&mut Clipboard, String> {
        if self.clipboard.is_none() {
            self.clipboard = Some(Clipboard::new().map_err(|e| e.to_string())?);
        }
        Ok(self.clipboard.as_mut().unwrap())
    }
    pub fn paste(&mut self) -> Result<RgbaImage, String> {
        let image = self.clipboard()?.get_image().map_err(|e| e.to_string())?;
        RgbaImage::from_raw(
            image.width as u32,
            image.height as u32,
            image.bytes.into_owned(),
        )
        .ok_or_else(|| tr!(editor_invalid_clipboard_image_size).into())
    }
    fn current_pixels(session: &Session) -> Result<std::borrow::Cow<'_, [u8]>, String> {
        let doc = &session.doc;
        let mut bytes = doc.frames[session.timeline.current]
            .pixels
            .read()
            .map_err(super::message)?;
        if let Some(draft) = session.canvas.composition() {
            draft.render(doc.geometry.width, doc.geometry.height, bytes.to_mut())?;
        }
        Ok(bytes)
    }
    pub fn current_image(session: &Session) -> Result<RgbaImage, String> {
        let g = session.doc.geometry;
        RgbaImage::from_raw(
            g.width,
            g.height,
            Self::current_pixels(session)?.into_owned(),
        )
        .ok_or_else(|| tr!(editor_invalid_image_size).into())
    }
    pub fn copy(&mut self, session: &Session) -> Result<(), String> {
        let g = session.doc.geometry;
        self.clipboard()?
            .set_image(ImageData {
                width: g.width as usize,
                height: g.height as usize,
                bytes: Self::current_pixels(session)?,
            })
            .map_err(|e| e.to_string())
    }
    pub fn busy(&self) -> bool {
        self.busy.is_some()
    }
    pub fn progress(&self) -> Option<(usize, usize)> {
        self.busy
            .as_ref()
            .map(|task| (task.completed.load(Ordering::Relaxed), task.total))
    }
    pub fn cancel(&mut self) {
        self.busy = None;
    }
    pub fn poll(
        &mut self,
        ctx: &egui::Context,
        status: &mut String,
        session: Option<&mut Session>,
    ) {
        let Some(task) = &self.busy else { return };
        let result = match task.result.try_recv() {
            Ok(result) => result.and_then(|file| file.persist(&task.path).map_err(super::message)),
            Err(TryRecvError::Disconnected) => Err(tr!(editor_encoding_stopped).into()),
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
        };
        match result {
            Ok(_) => {
                let path = &task.path;
                *status = tr!(editor_saved_to, path.display());
                self.last = Some(path.clone());
                if let Some(saved) = task.revision {
                    self.saved_revision = Some(saved);
                    if let Some(session) = session {
                        session.path = Some(path.clone());
                    }
                }
            }
            Err(err) => *status = err,
        }
        self.busy = None;
    }
    pub fn panel(&mut self, ui: &mut Ui, animated: bool, status: &mut String) -> bool {
        ComboBox::from_label(tr!(file_format))
            .selected_text(self.format.extension().to_uppercase())
            .show_ui(ui, |ui| {
                let options: &[Format] = if animated {
                    &[
                        Format::Animation(AnimationFormat::Gif),
                        Format::Animation(AnimationFormat::WebP),
                        Format::Animation(AnimationFormat::Apng),
                        Format::Still(StaticFormat::Png),
                    ]
                } else {
                    &[
                        Format::Still(StaticFormat::Png),
                        Format::Still(StaticFormat::Jpeg),
                        Format::Still(StaticFormat::Bmp),
                        Format::Still(StaticFormat::Avif),
                        Format::Pdf,
                    ]
                };
                for &fmt in options {
                    ui.selectable_value(&mut self.format, fmt, fmt.extension().to_uppercase());
                }
            });
        match self.format {
            Format::Animation(AnimationFormat::Gif) => {
                ComboBox::from_label(tr!(max_colors))
                    .selected_text(self.gif_colors.to_string())
                    .show_ui(ui, |ui| {
                        for n in [64, 128, 256] {
                            ui.selectable_value(&mut self.gif_colors, n, n.to_string());
                        }
                    });
                ui.checkbox(&mut self.dither, tr!(ordered_dithering));
            }
            Format::Animation(AnimationFormat::WebP) => {
                ui.checkbox(&mut self.lossless, tr!(lossless_encoding));
                if !self.lossless {
                    ui.add(egui::Slider::new(&mut self.quality, 1..=99).text(tr!(quality)));
                }
            }
            Format::Still(StaticFormat::Avif | StaticFormat::Jpeg) => {
                ui.add(egui::Slider::new(&mut self.quality, 1..=100).text(tr!(quality)));
            }
            _ => {}
        }
        if self.busy.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                if ui.button(tr!(cancel_export)).clicked() {
                    self.cancel();
                    *status = tr!(editor_export_canceled).into();
                }
            });
            false
        } else {
            let label = match (animated, self.format) {
                (true, Format::Still(_)) => tr!(editor_export_current_frame),
                (true, Format::Animation(_)) => tr!(editor_export_animation),
                _ => tr!(editor_export_dialog),
            };
            Icon::Save.button(ui, label)
        }
    }
    pub fn choose_pdf(&mut self) {
        self.format = Format::Pdf;
    }

    pub fn save(&mut self, session: &Session, directory: &Path, ui: &Ui) -> bool {
        if self.busy.is_some() {
            return false;
        }
        let doc = &session.doc;
        let path = session.path.as_deref();
        let stem = path
            .and_then(Path::file_stem)
            .and_then(|s| s.to_str())
            .unwrap_or(if session.animated {
                tr!(editor_animation_stem)
            } else {
                tr!(editor_image_stem)
            });
        let format = self.format;
        let ext = format.extension();
        let dialog = rfd::FileDialog::new()
            .set_directory(path.and_then(Path::parent).unwrap_or(directory))
            .add_filter(ext.to_uppercase(), &[ext])
            .set_file_name(tr!(editor_edited_filename, stem, ext));
        let Some(dest) = dialog.save_file() else {
            return false;
        };
        let quality = if self.lossless && format == Format::Animation(AnimationFormat::WebP) {
            100
        } else {
            self.quality
        };
        let colors = self.gif_colors;
        let dither = self.dither;
        let frames = if matches!(format, Format::Still(_) | Format::Pdf) {
            vec![doc.frames[session.timeline.current].clone()]
        } else {
            doc.frames.clone()
        };
        let geometry = doc.geometry;
        let loops = doc.loop_count;
        let revision =
            (format != Format::Pdf && frames.len() == doc.frames.len()).then(|| session.revision());
        let draft = session.canvas.composition();
        let (tx, result) = mpsc::channel();
        let completed = Arc::new(AtomicUsize::new(0));
        let pending = Arc::downgrade(&completed);
        let directory = dest.parent().unwrap_or(Path::new(".")).to_owned();
        self.busy = Some(Export {
            path: dest,
            result,
            revision,
            completed,
            total: frames.len(),
        });
        std::thread::spawn(move || {
            let result = (|| -> Result<tempfile::NamedTempFile, String> {
                let mut file =
                    tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
                match format {
                    Format::Animation(fmt) => {
                        let mut writer =
                            AnimationWriter::new(file.as_file_mut(), fmt, geometry, loops, quality)
                                .map_err(|e| e.to_string())?;
                        for (index, frame) in frames.into_iter().enumerate() {
                            if pending.strong_count() == 0 {
                                return Err(tr!(export_canceled).into());
                            }
                            let mut data = frame.pixels.read().map_err(super::message)?;
                            if fmt == AnimationFormat::Gif && (colors < 256 || dither) {
                                gif_palette(data.to_mut(), geometry.width, colors, dither);
                            }
                            writer
                                .write_distinct(&data, frame.delay_ms)
                                .map_err(|e| e.to_string())?;
                            let Some(progress) = pending.upgrade() else {
                                return Err(tr!(export_canceled).into());
                            };
                            progress.store(index + 1, Ordering::Relaxed);
                        }
                        writer.finish().map_err(|e| e.to_string())?;
                    }
                    Format::Still(_) | Format::Pdf => {
                        let mut pixels = frames[0].pixels.read().map_err(super::message)?;
                        if let Some(draft) = draft {
                            draft.render(geometry.width, geometry.height, pixels.to_mut())?;
                        }
                        if let Format::Still(fmt) = format {
                            write_static(file.as_file_mut(), fmt, &pixels, geometry, quality)
                                .map_err(super::message)?;
                        } else {
                            let image = RgbaImage::from_raw(
                                geometry.width,
                                geometry.height,
                                pixels.into_owned(),
                            )
                            .ok_or_else(|| tr!(editor_invalid_image_size).to_owned())?;
                            ritsukage_document_output::write_image_pdf(
                                file.as_file_mut(),
                                &image,
                                &Default::default(),
                            )
                            .map_err(super::message)?;
                        }
                    }
                }
                Ok(file)
            })();
            let _ = tx.send(result);
        });
        ui.ctx().request_repaint();
        true
    }
}

// A fixed palette keeps ordered dither stable between frames and reserves a
// transparent index. The default path uses the encoder's adaptive palette.
fn gif_palette(pixels: &mut [u8], width: u32, colors: u16, dither: bool) {
    const BAYER: [[u32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let divisions = match colors {
        64 => [2, 4, 3], // 3 × 5 × 4
        128 => [4, 4, 4],
        _ => [5, 6, 5],
    };
    for (y, row) in pixels.chunks_exact_mut(width as usize * 4).enumerate() {
        for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
            if pixel[3] == 0 {
                continue;
            }
            let bias = if dither {
                (BAYER[y % 4][x % 4] * 2 + 1) * 255 / 32
            } else {
                127
            };
            for (channel, levels) in pixel[..3].iter_mut().zip(divisions) {
                let index = (u32::from(*channel) * levels + bias) / 255;
                *channel = ((index * 255 + levels / 2) / levels) as u8;
            }
        }
    }
}
