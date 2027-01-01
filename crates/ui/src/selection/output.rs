use super::*;
use crate::translation::{ImagePreview, TranslationSource};
use ritsukage_recognition_core::{recognize_image_with_language, RecognitionItem, SpeechSession};
use std::sync::Arc;
mod dialog;
mod window;
pub(crate) use window::RecognitionWindow;
#[cfg(not(target_os = "linux"))]
mod hdr;
#[cfg(not(target_os = "linux"))]
pub(crate) use hdr::{resize_hdr, HdrPin};
#[cfg(not(target_os = "linux"))]
pub(crate) mod scroll_hdr;
pub(crate) use dialog::ScrollRecognition;
mod save_dialog;
pub(crate) use save_dialog::{SaveChoice, SaveDialog};
mod privacy;
use std::{
    io::{BufWriter, Write},
    path::Path,
    sync::mpsc::Receiver,
};

use image::{ImageEncoder, ImageFormat};
use ritsukage_settings_core::storage::{
    triggers, AfterSave, CleanupRules, ClipboardFormat, Conflict, Format, NameContext, SaveProfile,
    SizeMode, StorageSettings,
};
use std::borrow::Cow;

fn write_output(
    path: &Path,
    overwrite: bool,
    encode: impl FnOnce(&mut BufWriter<&mut std::fs::File>) -> Result<(), String>,
) -> Result<(), String> {
    let directory = path
        .parent()
        .ok_or(tr!(selection_invalid_output_location))?;
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
    // Encoding failure must leave an existing file intact even after an overwrite confirmation.
    {
        let mut out = BufWriter::new(temp.as_file_mut());
        encode(&mut out)?;
        out.flush().map_err(|e| e.to_string())?;
    }
    if overwrite {
        temp.persist(path)
    } else {
        temp.persist_noclobber(path)
    }
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn save_exr(
    path: &Path,
    overwrite: bool,
    image: &desktop::HdrImage,
    alpha: Option<&[u8]>,
) -> Result<(), String> {
    write_output(path, overwrite, |out| {
        ritsukage_recording::write_hdr_exr(image, alpha, out).map_err(|e| e.to_string())
    })
}

// JPEG and 24-bit BMP flatten transparent screenshot edges against white.
// The JPEG encoder reads blocks directly, so keep this conversion lazy.
struct WhiteBackground<'a>(&'a RgbaImage);

impl image::GenericImageView for WhiteBackground<'_> {
    type Pixel = image::Rgb<u8>;

    fn dimensions(&self) -> (u32, u32) {
        self.0.dimensions()
    }

    fn get_pixel(&self, x: u32, y: u32) -> Self::Pixel {
        let [r, g, b, a] = self.0.get_pixel(x, y).0;
        let rgb = [r, g, b];
        image::Rgb(if a == 255 {
            rgb
        } else {
            rgb.map(|c| 255 - ((u16::from(255 - c) * u16::from(a) + 127) / 255) as u8)
        })
    }
}

pub(crate) fn save_image(
    path: &Path,
    image: &RgbaImage,
    overwrite: bool,
    quality: u8,
    pdf: Option<ritsukage_document_output::DocumentOutputOptions>,
) -> Result<(), String> {
    write_output(path, overwrite, |out| {
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        {
            return ritsukage_document_output::write_image_pdf(
                out,
                image,
                &pdf.unwrap_or_default(),
            )
            .map(|_| ())
            .map_err(|e| e.to_string());
        }
        let (w, h) = image.dimensions();
        match ImageFormat::from_path(path).map_err(|e| e.to_string())? {
            ImageFormat::Jpeg => {
                image::codecs::jpeg::JpegEncoder::new_with_quality(out, quality.clamp(1, 100))
                    .encode_image(&WhiteBackground(image))
            }
            ImageFormat::Avif => image::codecs::avif::AvifEncoder::new_with_speed_quality(
                out,
                6,
                quality.clamp(1, 100),
            )
            .write_image(image, w, h, image::ExtendedColorType::Rgba8),
            ImageFormat::WebP => {
                let mut encoder = image_webp::WebPEncoder::new(out);
                let mut params = image_webp::EncoderParams::default();
                params.use_lossy = quality < 100;
                params.lossy_quality = quality;
                encoder.set_params(params);
                return encoder
                    .encode(image, w, h, image_webp::ColorType::Rgba8)
                    .map_err(|e| e.to_string());
            }
            ImageFormat::Bmp => {
                use image::GenericImageView;
                let source = WhiteBackground(image);
                image::RgbImage::from_fn(w, h, |x, y| source.get_pixel(x, y))
                    .write_to(out, ImageFormat::Bmp)
            }
            ImageFormat::Png => image.write_to(out, ImageFormat::Png),
            _ => return Err(tr!(capture_unsupported_format).into()),
        }
        .map_err(|e| e.to_string())
    })
}

fn scaled(image: &RgbaImage, size: (u32, u32)) -> Cow<'_, RgbaImage> {
    if image.dimensions() == size {
        Cow::Borrowed(image)
    } else {
        Cow::Owned(image::imageops::resize(
            image,
            size.0,
            size.1,
            image::imageops::FilterType::Triangle,
        ))
    }
}

fn clipboard_with(
    write: impl FnOnce(&mut arboard::Clipboard) -> Result<(), arboard::Error>,
) -> Result<(), String> {
    // On X11 we must keep the selection owner alive after publishing.
    thread_local! {
        static OWNER:std::cell::RefCell<Option<arboard::Clipboard>>=const {std::cell::RefCell::new(None)};
    }
    let mut clipboard = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    write(&mut clipboard).map_err(|e| tr!(capture_clipboard_write_failed, e))?;
    if cfg!(target_os = "linux") {
        OWNER.with(|owner| owner.replace(Some(clipboard)));
    }
    Ok(())
}

pub(crate) fn publish_clipboard(image: &RgbaImage, files: &[&Path]) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if let Some(path) = files.first() {
        return platform_clipboard::publish(path, Some(image));
    }
    clipboard_with(|clip| {
        clip.set_image(arboard::ImageData {
            width: image.width() as usize,
            height: image.height() as usize,
            bytes: image.as_raw().as_slice().into(),
        })
    })?;
    #[cfg(not(target_os = "linux"))]
    if !files.is_empty() {
        platform_clipboard::append_files(files)?;
    }
    Ok(())
}

pub(crate) fn copy_recording(paths: &[&Path]) -> Result<(), String> {
    file_action(paths, AfterSave::CopyFile)
}

pub(crate) fn recordings_saved(ctx: &Context, paths: &[&Path], quick: bool) {
    let shot = Shot::scrolling(ctx, paths[0].parent().unwrap(), (0, 0));
    let profile = if quick {
        &shot.settings.quick
    } else {
        &shot.settings.manual
    };
    shot.saved_paths(paths, profile, false, || copy_recording(paths));
}

pub(crate) fn file_action(paths: &[&Path], action: AfterSave) -> Result<(), String> {
    let path = paths[0];
    let path_text = || {
        paths
            .iter()
            .map(|p| p.to_string_lossy())
            .collect::<Vec<_>>()
            .join(if cfg!(windows) { "\r\n" } else { "\n" })
    };
    match action {
        AfterSave::CopyFile => clipboard_with(|clip| clip.set().file_list(paths)),
        AfterSave::CopyPath => clipboard_with(|clip| clip.set_text(path_text())),
        AfterSave::CopyFileAndPath => {
            #[cfg(not(target_os = "linux"))]
            {
                clipboard_with(|clip| clip.set_text(path_text()))?;
                platform_clipboard::append_files(paths)
            }
            #[cfg(target_os = "linux")]
            platform_clipboard::publish(path, None)
        }
        AfterSave::OpenFolder => {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                std::process::Command::new("explorer.exe")
                    .raw_arg(format!("/select,\"{}\"", path.display()))
                    .spawn()
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }
            #[cfg(target_os = "macos")]
            {
                std::process::Command::new("open")
                    .arg("-R")
                    .arg(path)
                    .spawn()
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            }
            #[cfg(target_os = "linux")]
            {
                crate::preferences::open(path.parent().unwrap_or(path)).map_err(|e| e.to_string())
            }
        }
        _ => Ok(()),
    }
}

#[derive(Clone)]
struct Notice {
    paths: Vec<PathBuf>,
    action: AfterSave,
    until: Instant,
}

pub(crate) fn storage(ctx: &Context) -> Arc<StorageSettings> {
    ctx.data(|d| d.get_temp(egui::Id::unique("screenshot-storage")))
        .unwrap_or_default()
}

fn post_error(ctx: &Context, error: String) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("screenshot-save-error"), error));
    ctx.request_repaint_of(ViewportId::ROOT);
}

fn notify(ctx: &Context, paths: &[&Path], action: AfterSave) {
    ctx.data_mut(|d| {
        d.insert_temp(
            egui::Id::unique("screenshot-notice"),
            Notice {
                paths: paths.iter().map(|p| p.to_path_buf()).collect(),
                action,
                until: Instant::now() + Duration::from_secs(4),
            },
        )
    });
    ctx.request_repaint_of(ViewportId::ROOT);
}

pub(crate) fn storage_frame(
    ctx: &Context,
    settings: &mut StorageSettings,
    message: &mut String,
    task_host: bool,
) {
    save_dialog::poll_pin(ctx);
    let notice_id = egui::Id::unique("screenshot-notice");
    let notice = ctx.data_mut(|d| {
        if let Some(ext) = d.remove_temp::<String>(egui::Id::unique("screenshot-last-extension")) {
            settings.last_extension = Some(ext);
        }
        if let Some(error) = d.remove_temp::<String>(egui::Id::unique("screenshot-save-error")) {
            *message = error;
        }
        let id = egui::Id::unique("screenshot-storage");
        let source = d.get_temp::<Arc<StorageSettings>>(id);
        let previous = d.get_temp::<bool>(egui::Id::unique("screenshot-host"));
        if previous != Some(task_host) || (!task_host && source.as_deref() != Some(settings)) {
            let mut active = settings.clone();
            if task_host {
                active.auto_enabled = false;
                active.manual.notify = false;
                active.quick.notify = false;
                active.after_save = AfterSave::None;
                active.clipboard.paste_after_copy = false;
            }
            d.insert_temp(id, Arc::new(active));
            d.insert_temp(egui::Id::unique("screenshot-host"), task_host);
        }
        d.get_temp::<Notice>(notice_id)
    });
    let Some(notice) = notice else { return };
    let remaining = notice.until.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        ctx.data_mut(|d| d.remove::<Notice>(notice_id));
        return;
    }
    let screen = ctx
        .input(|i| i.viewport().monitor_size)
        .unwrap_or(vec2(1024., 720.));
    let builder = ViewportBuilder::default()
        .with_title(tr!(screenshot_saved))
        .with_inner_size([310., 76.])
        .with_position(pos2((screen.x - 334.).max(0.), (screen.y - 140.).max(0.)))
        .with_decorations(false)
        .with_taskbar(false)
        .with_always_on_top()
        .with_resizable(false)
        .with_active(false);
    let (close, clicked) = crate::show_viewport(
        ctx,
        ViewportId::from_hash_of("screenshot-notice"),
        builder,
        |ui, _| {
            let mut close = ui.input(|i| i.viewport().close_requested());
            let mut clicked = false;
            egui::CentralPanel::default().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(tr!(screenshot_saved));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close |= ui.small_button("×").clicked()
                    });
                });
                clicked = ui
                    .add(
                        egui::Label::new(
                            notice
                                .paths
                                .iter()
                                .map(|p| p.file_name().unwrap_or_default().to_string_lossy())
                                .collect::<Vec<_>>()
                                .join(", "),
                        )
                        .truncate()
                        .sense(egui::Sense::click()),
                    )
                    .on_hover_text(
                        notice
                            .paths
                            .iter()
                            .map(|p| p.to_string_lossy())
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                    .clicked();
            });
            (close, clicked)
        },
    );
    if close || clicked {
        ctx.data_mut(|d| d.remove::<Notice>(notice_id));
        if clicked {
            let files: Vec<_> = notice.paths.iter().map(PathBuf::as_path).collect();
            if let Err(e) = file_action(&files, notice.action) {
                *message = e;
            }
        }
    } else {
        ctx.request_repaint_after_for(remaining, ViewportId::ROOT);
    }
}

#[cfg(windows)]
mod windows_clipboard;
#[cfg(windows)]
use windows_clipboard as platform_clipboard;
#[cfg(target_os = "macos")]
mod macos_clipboard;
#[cfg(target_os = "macos")]
use macos_clipboard as platform_clipboard;
#[cfg(target_os = "linux")]
mod linux_clipboard;
#[cfg(target_os = "linux")]
use linux_clipboard as platform_clipboard;

pub(crate) fn capture_paste_target(ctx: &Context) {
    let target = storage(ctx)
        .clipboard
        .paste_after_copy
        .then(platform_clipboard::focus)
        .flatten();
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("screenshot-paste-focus"), target));
}

struct Shot<'a> {
    #[cfg(not(target_os = "linux"))]
    tone_map: u8,
    #[cfg(not(target_os = "linux"))]
    both: bool,
    ctx: &'a Context,
    settings: Arc<StorageSettings>,
    directory: &'a Path,
    name: NameContext,
    scale: f32,
    scrolling: bool,
}

impl<'a> Shot<'a> {
    fn new(ctx: &'a Context, directory: &'a Path, size: (u32, u32), scale: f32) -> Self {
        Self {
            #[cfg(not(target_os = "linux"))]
            tone_map: 0,
            #[cfg(not(target_os = "linux"))]
            both: false,
            ctx,
            settings: storage(ctx),
            directory,
            name: NameContext::new(size),
            scale,
            scrolling: false,
        }
    }

    fn scrolling(ctx: &'a Context, directory: &'a Path, size: (u32, u32)) -> Self {
        let scale = ctx
            .data(|d| d.get_temp(egui::Id::unique("scroll-capture-scale")))
            .unwrap_or(1.);
        Self {
            scrolling: true,
            ..Self::new(ctx, directory, size, scale)
        }
    }

    fn wants(&self, trigger: u8) -> bool {
        self.settings.auto_enabled && self.settings.triggers & trigger != 0
    }

    fn save_scale(&self) -> f64 {
        let dpi = self.settings.dpi;
        dpi.scale_for(
            if self.scrolling {
                dpi.long_screenshot_save
            } else {
                dpi.screenshot_save
            },
            self.scale,
        )
    }

    fn size(&self, profile: &SaveProfile) -> Result<(u32, u32), String> {
        profile
            .output_size
            .resolve(self.name.size, self.save_scale())
    }

    fn name_for(&self, size: (u32, u32)) -> NameContext {
        let mut context = self.name.clone();
        context.size = size;
        context
    }

    fn copy_size(&self, dimensions: (u32, u32)) -> Result<(u32, u32), String> {
        let settings = &self.settings;
        let clip = &settings.clipboard;
        let dpi = settings.dpi;
        let mode = if self.scrolling {
            dpi.long_screenshot_copy
        } else {
            dpi.screenshot_copy
        };
        let factor = if mode.is_none() && clip.hdpi_target_percent != 0 {
            clip.reduction(self.scale)
        } else {
            dpi.scale_for(mode, self.scale)
        };
        clip.output_size.resolve(dimensions, factor)
    }

    fn copy(&self, image: &RgbaImage) -> Result<(), String> {
        let size = self.copy_size(image.dimensions())?;
        let image = scaled(image, size);
        let format = match self.settings.clipboard.format {
            ClipboardFormat::Disabled => None,
            ClipboardFormat::Auto => image.pixels().any(|px| px[3] != 255).then_some(Format::Png),
            ClipboardFormat::File(format) => Some(format),
        };
        self.publish_copy(&image, format, None, false)
    }

    #[cfg(not(target_os = "linux"))]
    fn copy_hdr(&self, source: &hdr::Frame<'_>) -> Result<(), String> {
        let format = match self.settings.clipboard.format {
            ClipboardFormat::Disabled => None,
            ClipboardFormat::Auto | ClipboardFormat::File(Format::Png) => Some(Format::Png),
            ClipboardFormat::File(format) if self.both => Some(format),
            _ => return Err(tr!(capture_hdr_clipboard_png_required).into()),
        };
        let dimensions = (source.image.width(), source.image.height());
        let size = self.copy_size(dimensions)?;
        let resized;
        let frame = if size == dimensions {
            source
        } else {
            let (image, alpha) = hdr::resize_hdr(&source.image, source.alpha.as_deref(), size);
            resized = hdr::Frame {
                image: Cow::Owned(image),
                alpha,
            };
            &resized
        };
        let mut png = Vec::new();
        ritsukage_recording::write_hdr_png(&frame.image, frame.alpha.as_deref(), &mut png)
            .map_err(|e| e.to_string())?;
        self.publish_copy(&frame.preview(self.tone_map), format, Some(&png), self.both)?;
        platform_clipboard::append_png(&png)
    }

    fn publish_copy(
        &self,
        image: &RgbaImage,
        format: Option<Format>,
        png: Option<&[u8]>,
        both: bool,
    ) -> Result<(), String> {
        let settings = &self.settings;
        if let Some(format) = format {
            let base = std::env::temp_dir()
                .join("RitsukageCapture")
                .join("Clipboard");
            std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
            let folder = tempfile::Builder::new()
                .prefix("Screenshot-")
                .tempdir_in(&base)
                .map_err(|e| e.to_string())?;
            let name = self.name_for(image.dimensions());
            let path_for = |suffix: &str, ext: &str| -> Result<PathBuf, String> {
                let mut path = folder.path().join(settings.manual.file_name(&name, ext)?);
                if !suffix.is_empty() {
                    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                    path.set_file_name(format!("{stem}{suffix}.{ext}"));
                }
                Ok(path)
            };
            let mut files = Vec::new();
            if both || png.is_none() {
                let path = path_for(if both { "-SDR" } else { "" }, format.extension())?;
                save_image(&path, image, false, settings.quality, None)?;
                files.push(path);
            }
            if let Some(bytes) = png {
                let path = path_for(if both { "-HDR" } else { "" }, "png")?;
                std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
                files.push(path);
            }
            let files: Vec<_> = files.iter().map(PathBuf::as_path).collect();
            publish_clipboard(image, &files)?;
            let _ = folder.keep();
            let rules = CleanupRules {
                enabled: true,
                days: Some(7),
                ..Default::default()
            };
            for path in files {
                if let Err(error) = rules.track(path, "clipboard-images") {
                    post_error(self.ctx, error.to_string());
                }
            }
        } else {
            publish_clipboard(image, &[])?;
        }
        Ok(())
    }

    fn automatic(&self, image: &RgbaImage, trigger: u8) {
        if self.wants(trigger) {
            if let Err(error) = self.save_profile(image, &self.settings.automatic, true) {
                post_error(self.ctx, error);
            }
        }
    }

    fn saved(
        &self,
        path: &Path,
        profile: &SaveProfile,
        automatic: bool,
        image: Option<&RgbaImage>,
    ) {
        self.saved_paths(&[path], profile, automatic, || match image {
            Some(image) => self.copy(image),
            // A file-only scrolling capture exceeds the in-memory image limit.
            None => file_action(&[path], AfterSave::CopyFile),
        });
    }

    #[cfg(not(target_os = "linux"))]
    fn saved_hdr(
        &self,
        path: &Path,
        profile: &SaveProfile,
        automatic: bool,
        frame: &hdr::Frame<'_>,
    ) {
        let copy = || self.copy_hdr(frame);
        if self.both {
            let sdr = path.with_extension("").with_extension("sdr.png");
            self.saved_paths(&[&sdr, path], profile, automatic, copy);
        } else {
            self.saved_paths(&[path], profile, automatic, copy);
        }
    }

    fn saved_paths(
        &self,
        paths: &[&Path],
        profile: &SaveProfile,
        automatic: bool,
        copy: impl FnOnce() -> Result<(), String>,
    ) {
        let settings = &self.settings;
        let action = if automatic {
            AfterSave::None
        } else {
            settings.after_save
        };
        let result = if action == AfterSave::CopyImage {
            copy()
        } else {
            file_action(paths, action)
        };
        if let Err(e) = result {
            post_error(self.ctx, e);
        }
        if profile.notify {
            notify(self.ctx, paths, settings.notification_action);
        }
        if automatic {
            let rules = CleanupRules {
                enabled: settings.cleanup_days.is_some(),
                days: settings.cleanup_days,
                ..Default::default()
            };
            for path in paths {
                if let Err(e) = rules.track(path, "automatic-screenshots") {
                    post_error(self.ctx, e.to_string());
                }
            }
        }
    }

    fn remember(&self, path: &Path) {
        if self.settings.remember_extension {
            if let Some(extension) = path
                .extension()
                .and_then(|v| v.to_str())
                .filter(|s| Format::from_extension(s).is_some() || s.eq_ignore_ascii_case("exr"))
            {
                self.ctx.data_mut(|d| {
                    d.insert_temp(
                        egui::Id::unique("screenshot-last-extension"),
                        extension.to_ascii_lowercase(),
                    )
                });
                self.ctx.request_repaint_of(ViewportId::ROOT);
            }
        }
    }

    fn save_manual(
        &self,
        path: &Path,
        image: &RgbaImage,
        confirmed: bool,
        pdf: Option<ritsukage_document_output::DocumentOutputOptions>,
    ) -> Result<(), String> {
        let profile = &self.settings.manual;
        let size = profile
            .output_size
            .resolve(image.dimensions(), self.save_scale())?;
        save_image(
            path,
            &scaled(image, size),
            confirmed,
            self.settings.quality,
            pdf,
        )?;
        self.remember(path);
        self.saved(path, profile, false, Some(image));
        Ok(())
    }

    fn save_profile(
        &self,
        image: &RgbaImage,
        profile: &SaveProfile,
        automatic: bool,
    ) -> Result<PathBuf, String> {
        let size = self.size(profile)?;
        let path = profile.path(
            self.directory,
            &self.name_for(size),
            profile.format.extension(),
        )?;
        let path = profile.resolve_conflict(path)?;
        save_image(
            &path,
            &scaled(image, size),
            profile.conflict == Conflict::Overwrite,
            self.settings.quality,
            None,
        )?;
        self.saved(&path, profile, automatic, Some(image));
        Ok(path)
    }

    #[cfg(not(target_os = "linux"))]
    fn hdr(
        &self,
        source: &hdr::Frame<'_>,
        profile: &SaveProfile,
        selected: Option<(&Path, bool)>,
        automatic: bool,
    ) -> Result<PathBuf, String> {
        let size = self.size(profile)?;
        let (path, overwrite) = if let Some((path, overwrite)) = selected {
            (path.to_owned(), overwrite)
        } else {
            let path = profile.path(self.directory, &self.name_for(size), "png")?;
            (
                if self.both {
                    path
                } else {
                    profile.resolve_conflict(path)?
                },
                profile.conflict == Conflict::Overwrite,
            )
        };
        let resized;
        let frame = if size == (source.image.width(), source.image.height()) {
            source
        } else {
            let (image, alpha) = hdr::resize_hdr(&source.image, source.alpha.as_deref(), size);
            resized = hdr::Frame {
                image: Cow::Owned(image),
                alpha,
            };
            &resized
        };
        let path = if self.both {
            frame.pair(&path, profile.conflict, self.tone_map)?
        } else {
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exr"))
            {
                save_exr(&path, overwrite, &frame.image, frame.alpha.as_deref())?;
            } else if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
            {
                write_output(&path, overwrite, |out| {
                    ritsukage_recording::write_hdr_png(&frame.image, frame.alpha.as_deref(), out)
                        .map_err(|e| e.to_string())
                })?;
            } else {
                return Err(tr!(capture_hdr_format_required).into());
            }
            path
        };
        if selected.is_some() {
            self.remember(&path);
        }
        self.saved_hdr(&path, profile, automatic, source);
        Ok(path)
    }
}

fn pinned<'a>(ctx: &'a Context, directory: &'a Path, image: &RgbaImage) -> Shot<'a> {
    Shot::new(
        ctx,
        directory,
        image.dimensions(),
        ctx.pixels_per_point() / ctx.zoom_factor(),
    )
}

pub(crate) fn pin_copy(ctx: &Context, output_dir: &Path, image: &RgbaImage) -> Result<(), String> {
    let shot = pinned(ctx, output_dir, image);
    shot.copy(image)?;
    shot.automatic(image, triggers::COPY);
    Ok(())
}

pub(crate) fn pin_batch_saved(
    ctx: &Context,
    paths: &[PathBuf],
    first: Option<&RgbaImage>,
    #[cfg(not(target_os = "linux"))] hdr: Option<(&HdrPin, bool)>,
) {
    let paths = paths.iter().map(PathBuf::as_path).collect::<Vec<_>>();
    let directory = paths[0].parent().unwrap();
    let shot = Shot::new(
        ctx,
        directory,
        (0, 0),
        ctx.pixels_per_point() / ctx.zoom_factor(),
    );
    #[cfg(not(target_os = "linux"))]
    if let Some((pin, both)) = hdr {
        let shot = Shot {
            tone_map: pin.tone,
            both,
            ..shot
        };
        shot.saved_paths(&paths, &shot.settings.manual, false, || {
            shot.copy_hdr(&hdr::Frame {
                image: Cow::Borrowed(&pin.image),
                alpha: pin.alpha.clone(),
            })
        });
        return;
    }
    shot.saved_paths(&paths, &shot.settings.manual, false, || {
        first.map_or(Ok(()), |image| shot.copy(image))
    });
}

pub(crate) fn pin_save_as(
    ctx: &Context,
    output_dir: &Path,
    image: RgbaImage,
) -> Result<Option<PathBuf>, String> {
    let shot = pinned(ctx, output_dir, &image);
    let dialog = SaveDialog::new(&shot, false, false, false)?;
    let id = egui::Id::unique("pin-save-dialog");
    let pending = save_dialog::PinSave {
        dialog,
        image: save_dialog::PinPixels::Sdr(Arc::new(image)),
        directory: output_dir.to_owned(),
        scale: shot.scale,
    };
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Option<save_dialog::PinSave>>(id)
            .get_or_insert(pending);
    });
    ctx.request_repaint_of(ViewportId::ROOT);
    Ok(None)
}

pub(crate) fn pin_quick_save(
    ctx: &Context,
    output_dir: &Path,
    image: &RgbaImage,
) -> Result<PathBuf, String> {
    let shot = pinned(ctx, output_dir, image);
    let path = shot.save_profile(image, &shot.settings.quick, false)?;
    shot.automatic(image, triggers::SAVE);
    Ok(path)
}

pub(crate) fn scroll_copy(ctx: &Context, image: &RgbaImage) -> Result<(), String> {
    Shot::scrolling(ctx, Path::new(""), image.dimensions()).copy(image)
}

pub(crate) fn scroll_autosave(
    ctx: &Context,
    output_dir: &Path,
    image: &RgbaImage,
) -> Result<(), String> {
    let shot = Shot::scrolling(ctx, output_dir, image.dimensions());
    if shot.wants(triggers::SCROLLING) {
        shot.save_profile(image, &shot.settings.automatic, true)?;
    }
    Ok(())
}

pub(crate) fn scroll_quick_save(
    ctx: &Context,
    output_dir: &Path,
    image: &RgbaImage,
) -> Result<PathBuf, String> {
    let shot = Shot::scrolling(ctx, output_dir, image.dimensions());
    shot.save_profile(image, &shot.settings.quick, false)
}

pub(crate) fn scroll_save_as(
    ctx: &Context,
    output_dir: &Path,
    image: &RgbaImage,
    path: &Path,
    overwrite: bool,
) -> Result<(), String> {
    let shot = Shot::scrolling(ctx, output_dir, image.dimensions());
    shot.save_manual(path, image, overwrite, None)
}

pub(crate) fn scroll_saved_path(ctx: &Context, output_dir: &Path, path: &Path, quick: bool) {
    let shot = Shot::scrolling(ctx, output_dir, (0, 0));
    let profile = if quick {
        &shot.settings.quick
    } else {
        shot.remember(path);
        &shot.settings.manual
    };
    shot.saved(path, profile, false, None);
}

pub(crate) fn scroll_quick_path(
    ctx: &Context,
    output_dir: &Path,
    width: u32,
    height: u32,
) -> Result<(PathBuf, bool), String> {
    let shot = Shot::scrolling(ctx, output_dir, (width, height));
    let profile = &shot.settings.quick;
    let path = profile.resolve_conflict(profile.path(output_dir, &shot.name, "png")?)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    Ok((path, profile.conflict == Conflict::Overwrite))
}

pub(crate) fn scroll_autosave_path(
    ctx: &Context,
    output_dir: &Path,
    file: &Path,
) -> Result<(), String> {
    let dimensions = image::image_dimensions(file).map_err(|e| e.to_string())?;
    let shot = Shot::scrolling(ctx, output_dir, dimensions);
    let settings = &shot.settings;
    let profile = &settings.automatic;
    if !shot.wants(triggers::SCROLLING) {
        return Ok(());
    }
    if profile.format == Format::Png
        && profile.output_size.mode == SizeMode::Original
        && shot.save_scale() == 1.
    {
        let path = profile.resolve_conflict(profile.path(output_dir, &shot.name, "png")?)?;
        write_output(&path, profile.conflict == Conflict::Overwrite, |out| {
            std::fs::File::open(file)
                .and_then(|mut input| std::io::copy(&mut input, out))
                .map(|_| ())
                .map_err(|e| e.to_string())
        })?;
        shot.saved(&path, profile, true, None);
        return Ok(());
    }
    if u64::from(dimensions.0) * u64::from(dimensions.1)
        > u64::from(ritsukage_settings_core::storage::OutputSize::PIXEL_LIMIT)
    {
        return Err(tr!(capture_large_image_autosave_requirement).into());
    }
    let image = image::open(file).map_err(|e| e.to_string())?.into_rgba8();
    shot.save_profile(&image, profile, true)?;
    Ok(())
}

impl Selection {
    #[cfg(target_os = "linux")]
    pub(crate) fn output_color_mode(&self) -> u8 {
        0
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn output_color_mode(&self) -> u8 {
        if self.hdr.is_none() {
            return 0;
        }
        self.output_color.unwrap_or_else(|| {
            if self.mode == Mode::Hdr {
                self.capture.color_mode.max(1)
            } else {
                self.capture.color_mode
            }
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn output_hdr(&self) -> Option<&desktop::HdrImage> {
        self.hdr.as_ref().filter(|_| self.output_color_mode() != 0)
    }

    pub(super) fn capture_scale(&self) -> f32 {
        if self.history_image.is_some() || desktop::portal_session() {
            return self.scale;
        }
        let Some([x, y, w, h]) = self.selected_bounds() else {
            return self.scale;
        };
        let region = Rect::from_min_size(pos2(x as f32, y as f32), vec2(w as f32, h as f32));
        let monitors;
        let screens = if self.screen {
            self.monitors.as_slice()
        } else {
            monitors = desktop::selection_monitors().unwrap_or_default();
            monitors.as_slice()
        };
        screens
            .iter()
            .filter_map(|m| {
                let overlap = region.intersect(monitor_rect(m));
                overlap
                    .is_positive()
                    .then_some((overlap.area() as u64, m.scale_factor))
            })
            .max_by_key(|(area, _)| *area)
            .map_or(self.scale, |(_, scale)| scale)
    }

    fn shot<'a>(&'a self, ctx: &'a Context, size: (u32, u32)) -> Shot<'a> {
        let mut shot = Shot::new(ctx, &self.save_dir, size, self.scale);
        #[cfg(not(target_os = "linux"))]
        {
            shot.tone_map = self.capture.tone_map;
            shot.both = self.output_color_mode() == 2;
        }
        let dpi = shot.settings.dpi;
        let uses_density = dpi.screenshot_save.unwrap_or(dpi.logical_pixels)
            || dpi.screenshot_copy.unwrap_or(dpi.logical_pixels)
            || shot.settings.clipboard.hdpi_target_percent != 0;
        if uses_density {
            shot.scale = self.capture_scale();
        }
        if let Some(directory) = &self.quick_directory {
            Arc::make_mut(&mut shot.settings)
                .quick
                .directory
                .clone_from(directory);
        }
        if shot.settings.needs_window_metadata(None) {
            let handle = self.source.window.or_else(|| {
                self.selected
                    .and_then(|r| self.window_at(r.center()))
                    .map(|w| w.handle)
            });
            if let Some(info) = handle.and_then(|id| {
                desktop::window_details()
                    .ok()?
                    .into_iter()
                    .find(|w| w.id == id)
            }) {
                shot.name.title = info.title;
                shot.name.process = info.app_name;
            }
        }
        shot
    }

    #[cfg(not(target_os = "linux"))]
    fn save_hdr(
        &self,
        ctx: &Context,
        area: Rect,
        hdr: &desktop::HdrImage,
        path: Option<(&Path, bool)>,
    ) -> Result<Outcome, String> {
        let frame = self.hdr_frame(ctx, area, hdr)?;
        let source = &*frame.image;
        let shot = self.shot(ctx, (source.width(), source.height()));
        let profile = if path.is_some() {
            &shot.settings.manual
        } else {
            &shot.settings.quick
        };
        let saved = shot.hdr(&frame, profile, path, false)?;
        shot.automatic_hdr(&frame, triggers::SAVE);
        self.remember_hdr_output(ctx, area, hdr, frame);
        Ok(if shot.both {
            Outcome::SavedPair(saved.with_extension("").with_extension("sdr.png"), saved)
        } else {
            Outcome::Saved(saved)
        })
    }
}

pub(super) struct Recognition {
    privacy: Option<privacy::Candidates>,
    autosaved: bool,
    error: String,
    cancelled: bool,
    receiver: Option<Receiver<Result<Vec<RecognitionItem>, String>>>,
    operation: Action,
    format: extract::Format,
    text: String,
    source: Option<Arc<RgbaImage>>,
    preview: ImagePreview,
    languages: crate::translation::OcrLanguages,
    raw_lines: Vec<String>,
    words: Vec<(String, Rect)>,
    code_index: usize,
    copied: bool,
    regions: Vec<Rect>,
    speech: ReadAloud,
    split_ratio: Option<f32>,
}

impl Recognition {
    fn new(operation: Action, source: Option<Arc<RgbaImage>>) -> Self {
        Self {
            privacy: None,
            autosaved: false,
            error: String::new(),
            cancelled: false,
            receiver: None,
            operation,
            format: extract::Format::new(operation),
            text: String::new(),
            source,
            languages: Default::default(),
            raw_lines: Vec::new(),
            words: Vec::new(),
            code_index: 0,
            copied: false,
            preview: ImagePreview::default(),
            regions: Vec::new(),
            speech: ReadAloud::default(),
            split_ratio: None,
        }
    }

    fn poll(&mut self, ctx: &Context) -> Option<Result<Vec<RecognitionItem>, String>> {
        let result = match self.receiver.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(50));
                return None;
            }
            Err(_) => Err(tr!(recognition_stopped).into()),
        };
        self.receiver = None;
        if self.cancelled {
            return None;
        }
        Some(result.and_then(|items| {
            if items.is_empty()
                || (!matches!(self.operation, Action::Privacy)
                    && items.iter().all(|item| item.text.trim().is_empty()))
            {
                Err(tr!(nothing_detected).into())
            } else {
                Ok(items)
            }
        }))
    }

    fn cancel(&mut self) {
        self.cancelled = true;
        self.error = tr!(recognition_cancelled).into();
    }

    fn retry(&mut self, ctx: &Context, language: String) {
        let Some(source) = self.source.clone() else {
            return;
        };
        self.speech.stop();
        self.error.clear();
        self.cancelled = false;
        self.copied = false;
        if !self.raw_lines.is_empty() {
            self.preview = ImagePreview::default();
        }
        self.text.clear();
        self.raw_lines.clear();
        self.words.clear();
        self.regions.clear();
        self.code_index = 0;
        self.format = extract::Format::new(self.operation);
        let codes = matches!(self.operation, Action::Codes);
        let (tx, rx) = std::sync::mpsc::channel();
        self.receiver = Some(rx);
        let wake = ctx.clone();
        std::thread::spawn(move || {
            if tx.send(recognize(&source, codes, &language)).is_ok() {
                wake.request_repaint();
            }
        });
        ctx.request_repaint();
    }

    fn populate(
        &mut self,
        items: Vec<RecognitionItem>,
        preferences: &ritsukage_settings_core::RecognitionSettings,
        initial_scan: bool,
        direct_code: bool,
        image_mode: bool,
    ) {
        self.text = match self.operation {
            Action::Table => extract::table(items),
            Action::Codes if direct_code => {
                items
                    .into_iter()
                    .min_by(|a, b| {
                        a.bounds[1]
                            .total_cmp(&b.bounds[1])
                            .then_with(|| a.bounds[0].total_cmp(&b.bounds[0]))
                    })
                    .unwrap()
                    .text
            }
            Action::Codes => {
                self.raw_lines = items.into_iter().map(|item| item.text).collect();
                self.code_index = 0;
                self.raw_lines[0].clone()
            }
            _ => {
                if (matches!(self.operation, Action::Ocr)
                    && (preferences.show_dialog_on_recognition || !initial_scan))
                    || (matches!(self.operation, Action::Translate) && image_mode)
                {
                    self.words = items
                        .iter()
                        .map(|item| {
                            let [x, y, w, h] = item.bounds;
                            (
                                item.text.clone(),
                                Rect::from_min_size(pos2(x, y), vec2(w, h)),
                            )
                        })
                        .collect();
                }
                let (words, regions): (Vec<_>, Vec<_>) = lines(items).into_iter().unzip();
                self.regions = regions;
                self.raw_lines = words;
                if matches!(self.operation, Action::Formula)
                    || (matches!(self.operation, Action::Translate) && image_mode)
                {
                    self.raw_lines.join("\n")
                } else if matches!(self.operation, Action::Ocr)
                    && (preferences.show_dialog_on_recognition || !initial_scan)
                {
                    self.formatted(preferences)
                } else {
                    preferences.format(&self.raw_lines.join("\n"))
                }
            }
        };
    }

    fn translation_source(&mut self, image_mode: bool) -> TranslationSource {
        let text = std::mem::take(&mut self.text);
        if let Some(source) = self.source.take() {
            if image_mode && self.regions.len() == text.split('\n').count() {
                let words = std::mem::take(&mut self.words)
                    .into_iter()
                    .map(|(_, bounds)| bounds)
                    .collect();
                return TranslationSource::image(
                    text,
                    source,
                    std::mem::take(&mut self.regions),
                    words,
                );
            }
            if matches!(self.operation, Action::Translate) {
                return TranslationSource::scanned(text, source);
            }
        }
        text.into()
    }

    fn copy(
        &self,
        ctx: &Context,
        text: &str,
        preferences: &ritsukage_settings_core::RecognitionSettings,
    ) {
        use ritsukage_document_output::{formula_to, FormulaFormat};
        if !matches!(self.operation, Action::Formula) {
            ctx.copy_text(text.to_owned());
            return;
        }
        if preferences.copy_format == 2 {
            if let Some(source) = &self.source {
                ctx.copy_image(egui::ColorImage::from_rgba_unmultiplied(
                    [source.width() as _, source.height() as _],
                    source,
                ));
            }
            return;
        }
        let value = match preferences.copy_format {
            0 => match preferences.latex_format {
                1 => format!("${text}$"),
                2 => format!("$$\n{text}\n$$"),
                3 => format!("\\[\n{text}\n\\]"),
                4 => format!("\\({text}\\)"),
                5 => format!("\\begin{{equation}}\n{text}\n\\end{{equation}}"),
                6 => format!("\\begin{{equation*}}\n{text}\n\\end{{equation*}}"),
                _ => text.to_owned(),
            },
            kind => formula_to(
                text,
                match kind {
                    3 => FormulaFormat::MathMl,
                    4 => FormulaFormat::AsciiMath,
                    5 => FormulaFormat::Typst,
                    _ => FormulaFormat::Text,
                },
            )
            .unwrap_or_else(|_| text.to_owned()),
        };
        ctx.copy_text(value);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpokenText {
    Recognition,
    Source,
    Translation,
}

#[derive(Default)]
pub(crate) struct ReadAloud {
    session: Option<SpeechSession>,
    active: Option<SpokenText>,
    failed: Option<SpokenText>,
}

impl ReadAloud {
    pub fn stop(&mut self) {
        if let Some(session) = &mut self.session {
            session.stop();
        }
        self.active = None;
        self.failed = None;
    }

    pub fn button(&mut self, ui: &mut Ui, side: SpokenText, text: &str, language: &str) {
        let text = text.trim();
        if text.is_empty() {
            if self.active == Some(side) {
                self.stop();
            }
            return;
        }
        let session = self.session.get_or_insert_with(SpeechSession::default);
        if let Some(ok) = session.poll() {
            if !ok {
                self.failed = self.active;
            }
            self.active = None;
        }
        if session.checking() {
            ui.ctx().request_repaint_after(Duration::from_millis(60));
            return;
        }
        if self.active == Some(side) && session.speaking() != Some(text) {
            session.stop();
            self.active = None;
        }
        if !session.supports(language) {
            return;
        }
        let playing = self.active == Some(side);
        let label = if playing {
            tr!(stop_reading)
        } else {
            match side {
                SpokenText::Recognition => tr!(read_selection_or_all_text),
                SpokenText::Source => tr!(read_source_aloud),
                SpokenText::Translation => tr!(read_translation_aloud),
            }
        };
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(24.), egui::Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        let failed = self.failed == Some(side);
        let response = response.on_hover_text(if failed {
            tr!(capture_read_aloud_failed)
        } else {
            label
        });
        let color = if failed {
            ui.visuals().error_fg_color
        } else if playing || response.hovered() {
            ui.visuals().hyperlink_color
        } else {
            ui.visuals().text_color()
        };
        let painter = ui.painter();
        if response.hovered() || response.has_focus() {
            painter.rect_filled(rect, 4., ui.visuals().widgets.hovered.weak_bg_fill);
        }
        let center = rect.center();
        if playing {
            painter.circle_stroke(center, 7.5, (1.4, color));
            painter.rect_filled(Rect::from_center_size(center, Vec2::splat(6.)), 1., color);
        } else {
            let points = [
                (-7., -2.5),
                (-4., -2.5),
                (0., -6.),
                (0., 6.),
                (-4., 2.5),
                (-7., 2.5),
            ];
            painter.add(egui::Shape::closed_line(
                points
                    .into_iter()
                    .map(|(x, y)| center + vec2(x, y))
                    .collect(),
                (1.4, color),
            ));
            for radius in [4., 7.] {
                let arc = (0..=8)
                    .map(|i| center + Vec2::angled((i as f32 - 4.) * 0.19) * radius)
                    .collect();
                painter.add(egui::Shape::line(arc, (1.4, color)));
            }
        }
        if response.clicked() {
            self.failed = None;
            if playing {
                session.stop();
                self.active = None;
            } else if session.speak(text, language) {
                self.active = Some(side);
            } else {
                self.failed = Some(side);
            }
            ui.ctx().request_repaint();
        }
        if self.active.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(85));
        }
    }
}

pub(crate) fn recognize(
    image: &RgbaImage,
    codes: bool,
    language: &str,
) -> Result<Vec<RecognitionItem>, String> {
    recognize_image_with_language(image, codes, Some(language)).map_err(|e| e.to_string())
}

pub(crate) fn lines(items: Vec<RecognitionItem>) -> Vec<(String, Rect)> {
    let mut result: Vec<(String, Rect)> = Vec::new();
    for item in items {
        let [x, y, w, h] = item.bounds;
        let r = Rect::from_min_size(pos2(x, y), vec2(w, h));
        if let Some((text, last)) = result.last_mut() {
            if (r.center().y - last.center().y).abs() < 0.5 * last.height().max(r.height())
                && r.left() >= last.left()
            {
                if r.left() - last.right() > h * 0.3
                    || text.ends_with(|c: char| c.is_ascii_alphanumeric())
                {
                    text.push(' ');
                }
                text.push_str(&item.text);
                *last = last.union(r);
                continue;
            }
        }
        result.push((item.text, r));
    }
    result
}

impl Selection {
    pub(crate) fn publish_full(&mut self, ctx: &Context) -> Result<Option<Outcome>, String> {
        if self.selected.is_none() {
            self.set_area(self.clip);
        }
        if self.mode == Mode::SaveAs {
            return self.save_as(ctx, false);
        }
        self.dispatch(ctx, Action::Confirm)
    }

    pub(super) fn ocr_window(&mut self, ctx: &Context, map: RectTransform) -> Option<Outcome> {
        let rec = self.recognition.as_mut().unwrap();
        let preferences = &mut self.translation.recognition;
        let code_dialog = matches!(rec.operation, Action::Codes) && self.mode != Mode::Codes;
        if let Some(message) = rec.poll(ctx) {
            match message {
                Ok(items) if matches!(rec.operation, Action::Privacy) => {
                    rec.privacy = Some(privacy::Candidates::new(
                        items,
                        self.selected.unwrap(),
                        self.annotation.auto_select_privacy_mosaic,
                    ));
                }
                Ok(items) => {
                    if !rec.autosaved {
                        if let Some(image) = &rec.source {
                            let trigger = if matches!(rec.operation, Action::Translate) {
                                triggers::TRANSLATE
                            } else {
                                triggers::RECOGNIZE
                            };
                            Shot::new(ctx, &self.save_dir, image.dimensions(), self.scale)
                                .automatic(image, trigger);
                        }
                        rec.autosaved = true;
                    }
                    rec.populate(
                        items,
                        preferences,
                        true,
                        self.mode == Mode::Codes,
                        self.translation.image_to_image,
                    );
                    if matches!(rec.operation, Action::Translate) {
                        return Some(Outcome::Translate(
                            rec.translation_source(self.translation.image_to_image),
                        ));
                    }
                    if !code_dialog {
                        ctx.copy_text(std::mem::take(&mut rec.text));
                        return Some(Outcome::Copied);
                    }
                }
                Err(error) if code_dialog => rec.error = error,
                Err(error) => {
                    self.status = error;
                    self.recognition = None;
                    return None;
                }
            }
        }
        if let Some(candidates) = &mut rec.privacy {
            if let Some(rects) = candidates.show(ctx, map, self.selected.unwrap()) {
                self.recognition = None;
                if !rects.is_empty() {
                    self.apply_masks(rects);
                }
            }
            return None;
        }
        let mut open = true;
        let mut close = !egui::Popup::is_any_open(ctx)
            && ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                    || i.consume_key(egui::Modifiers::COMMAND, egui::Key::W)
            });
        if !code_dialog {
            egui::Area::new(egui::Id::unique("recognition-pending"))
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .fade_in(false)
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr!(capture_reading_selection));
                            close |= ui.button(tr!(cancel)).clicked();
                        });
                    });
                });
        } else {
            let maximum = (ctx.content_rect().size() - vec2(32., 64.)).max(vec2(320., 200.));
            let mut action = None;
            egui::Window::new(tr!(qr_codes_and_barcodes))
                .open(&mut open)
                .default_size(vec2(680., 500.).min(maximum))
                .min_size(vec2(420., 300.).min(maximum))
                .max_size(maximum)
                .collapsible(false)
                .fade_in(false)
                .fade_out(false)
                .show(ctx, |ui| {
                    ui.spacing_mut().item_spacing = vec2(8., 12.);
                    ui.spacing_mut().button_padding.x = 5.;
                    ui.spacing_mut().interact_size.y = 30.;
                    action = rec.code_body(ui);
                });
            match action {
                Some(Action::Cancel) => close = true,
                Some(Action::Copy) => super::capture_sound(&self.capture, 16),
                Some(Action::Translate) => {
                    return Some(Outcome::Translate(rec.translation_source(false)));
                }
                Some(Action::SaveRecognition) => {
                    if let Err(error) = self.dispatch(ctx, Action::SaveRecognition) {
                        self.status = error;
                    }
                }
                _ => {}
            }
        }
        if !open || close {
            self.recognition = None;
            return self.mode.auto_publish().then_some(Outcome::Cancel);
        }
        None
    }

    pub(super) fn save_recognition(&self) -> Result<Option<Outcome>, String> {
        let rec = self
            .recognition
            .as_ref()
            .ok_or(tr!(recognition_results_closed))?;
        rec.format.save(&rec.text, &self.save_dir)
    }

    pub(super) fn dispatch(
        &mut self,
        ctx: &Context,
        mut action: Action,
    ) -> Result<Option<Outcome>, String> {
        if matches!(action, Action::Cancel) {
            return Ok(Some(Outcome::Cancel));
        }
        if matches!(action, Action::WindowPin) {
            return self
                .live_pin_request()
                .map(|request| Some(Outcome::WindowPin(request)));
        }
        if matches!(action, Action::CopyText) && self.mode != Mode::CopyText {
            action = Action::Ocr;
        }
        if matches!(action, Action::Confirm) {
            action = match self.mode {
                Mode::Screenshot | Mode::Copy => Action::Copy,
                Mode::Pin => Action::Pin,
                Mode::Save | Mode::Hdr => Action::Save,
                Mode::SaveAs => Action::SaveAs,
                Mode::Ocr => Action::Ocr,
                Mode::CopyText => Action::CopyText,
                Mode::Translate => Action::Translate,
                Mode::Codes => Action::Codes,
                Mode::Table => Action::Table,
                Mode::Formula => Action::Formula,
                mode => Action::Record(mode),
            };
        }
        if matches!(
            action,
            Action::Refresh
                | Action::RefreshHold
                | Action::SaveAs
                | Action::Pdf
                | Action::Print
                | Action::SaveRecognition
                | Action::SwitchSource(_)
        ) {
            self.deferred = Some((Instant::now(), action));
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            ctx.request_repaint_after_for(Duration::from_millis(130), ViewportId::ROOT);
            return Ok(None);
        }
        let area = self.selected.ok_or(tr!(select_an_area_first))?;
        #[cfg(not(target_os = "linux"))]
        if let (Action::Pin, Some(hdr)) = (action, self.output_hdr()) {
            let frame = self.hdr_frame(ctx, area, hdr)?;
            let shot = self.shot(ctx, (frame.image.width(), frame.image.height()));
            if self.capture.pin_and_copy {
                shot.copy_hdr(&frame)?;
            }
            shot.automatic_hdr(&frame, triggers::PIN);
            self.remember_hdr_output(
                ctx,
                area,
                hdr,
                hdr::Frame {
                    image: Cow::Borrowed(&frame.image),
                    alpha: frame.alpha.clone(),
                },
            );
            let (tone, both) = (shot.tone_map, shot.both);
            let hdr::Frame { image, alpha } = frame;
            let image = match image {
                Cow::Owned(image) => image,
                Cow::Borrowed(_) => self.hdr.take().unwrap(),
            };
            return Ok(Some(Outcome::PinHdr(HdrPin {
                image,
                alpha,
                tone,
                both,
            })));
        }
        #[cfg(not(target_os = "linux"))]
        if let (Action::Copy, Some(hdr)) = (action, self.output_hdr()) {
            let frame = self.hdr_frame(ctx, area, hdr)?;
            let shot = self.shot(ctx, (frame.image.width(), frame.image.height()));
            shot.copy_hdr(&frame)?;
            if shot.settings.clipboard.paste_after_copy {
                platform_clipboard::paste(ctx);
            }
            shot.automatic_hdr(&frame, triggers::COPY);
            self.remember_hdr_output(ctx, area, hdr, frame);
            return Ok(Some(Outcome::Copied));
        }
        #[cfg(not(target_os = "linux"))]
        if let (Action::Save, Some(hdr)) = (action, self.output_hdr()) {
            let output = self.save_hdr(ctx, area, hdr, None)?;
            capture_sound(&self.capture, 8);
            return Ok(Some(output));
        }
        if let Action::Record(mode) = action {
            if self.history_image.is_some() {
                return Err(tr!(capture_record_live_screen_hint).into());
            }
            if self.outline.complete() {
                return Err(tr!(capture_rectangle_required).into());
            }
            let source_area = if self.screen {
                RectTransform::from_to(
                    self.clip,
                    Rect::from_min_size(Pos2::ZERO, self.bounds.size()),
                )
                .transform_rect(area)
                .round()
            } else if cfg!(target_os = "macos") && self.source.window.is_some() {
                let [_, _, width, height] = self.source.bounds().map_err(|e| e.to_string())?;
                RectTransform::from_to(
                    self.clip,
                    Rect::from_min_size(Pos2::ZERO, vec2(width as f32, height as f32)),
                )
                .transform_rect(area)
                .round()
            } else {
                area
            };
            if !source_area.is_positive() {
                return Err(tr!(select_a_larger_area).into());
            }
            if mode == Mode::Scroll {
                self.remember_scroll_cursor(ctx);
                #[cfg(not(target_os = "linux"))]
                scroll_hdr::select(ctx, self.output_color_mode(), self.capture.tone_map);
            }
            return Ok(Some(Outcome::Region(
                mode,
                geometry::recording_target(
                    self.source,
                    &self.monitors,
                    self.bounds,
                    source_area,
                    self.screen,
                ),
            )));
        }
        let image = self.render(ctx, area, false);
        let (image, original) = if matches!(
            action,
            Action::Copy | Action::Save | Action::Pin | Action::Edit
        ) {
            self.prepare_output(image)
        } else {
            (image, None)
        };
        match action {
            Action::Copy => {
                let shot = self.shot(ctx, image.dimensions());
                shot.copy(&image)?;
                if shot.settings.clipboard.paste_after_copy {
                    platform_clipboard::paste(ctx);
                }
                shot.automatic(&image, triggers::COPY);
                self.remember_screenshot(ctx, || original.unwrap_or(image));
                Ok(Some(Outcome::Copied))
            }
            Action::Pin => {
                let shot = self.shot(ctx, image.dimensions());
                if self.capture.pin_and_copy {
                    shot.copy(&image)?;
                }
                shot.automatic(&image, triggers::PIN);
                self.remember_screenshot(ctx, || original.unwrap_or_else(|| image.clone()));
                Ok(Some(Outcome::Pin(image)))
            }
            Action::Edit => {
                self.shot(ctx, image.dimensions())
                    .automatic(&image, triggers::SCREENSHOT);
                self.remember_screenshot(ctx, || original.unwrap_or_else(|| image.clone()));
                Ok(Some(Outcome::Edit(image)))
            }
            Action::Save => {
                let shot = self.shot(ctx, image.dimensions());
                let path = shot.save_profile(&image, &shot.settings.quick, false)?;
                capture_sound(&self.capture, 8);
                shot.automatic(&image, triggers::SAVE);
                self.remember_screenshot(ctx, || original.unwrap_or(image));
                Ok(Some(Outcome::Saved(path)))
            }
            Action::Translate if self.translation.image_to_image => {
                let (image, original) = self.prepare_output(image);
                self.shot(ctx, image.dimensions())
                    .automatic(&image, triggers::TRANSLATE | triggers::PIN);
                self.remember_screenshot(ctx, || original.unwrap_or_else(|| image.clone()));
                Ok(Some(Outcome::TranslatePin(image)))
            }
            Action::Ocr
            | Action::Codes
            | Action::Privacy
            | Action::Translate
            | Action::Table
            | Action::Formula
            | Action::CopyText => {
                let (tx, rx) = std::sync::mpsc::channel();
                let language = self.translation.recognition.language_tag.clone();
                let source_language = matches!(action, Action::Translate)
                    .then(|| self.translation.source_language.clone());
                let image = Arc::new(image);
                let source = (!matches!(action, Action::Privacy)).then(|| Arc::clone(&image));
                std::thread::spawn(move || {
                    let language = if let Some(source) = source_language {
                        crate::translation::ocr_language(&source, language)
                    } else {
                        language
                    };
                    let items = if matches!(action, Action::Privacy) {
                        privacy::detect(&image, &language)
                    } else {
                        recognize(&image, matches!(action, Action::Codes), &language)
                    };
                    let _ = tx.send(items);
                });
                let rec = Recognition {
                    receiver: Some(rx),
                    ..Recognition::new(action, source)
                };
                if matches!(action, Action::Table | Action::Formula)
                    || (matches!(action, Action::Ocr)
                        && self.translation.recognition.show_dialog_on_recognition)
                {
                    let shot = rec
                        .source
                        .as_ref()
                        .map(|image| self.shot(ctx, image.dimensions()));
                    return Ok(Some(Outcome::Recognize(Box::new(RecognitionWindow::new(
                        rec,
                        self.save_dir.clone(),
                        shot,
                    )))));
                }
                self.recognition = Some(rec);
                ctx.request_repaint();
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    pub(super) fn print(&self, ctx: &Context) -> Result<Option<Outcome>, String> {
        let image = self.render(ctx, self.selected.ok_or(tr!(select_an_area_first))?, false);
        ritsukage_document_output::print_image(&self.decorate(image), tr!(screenshot))
            .map(|sent| sent.then_some(Outcome::Printed))
            .map_err(|e| e.to_string())
    }

    pub(super) fn save_as(&mut self, ctx: &Context, pdf: bool) -> Result<Option<Outcome>, String> {
        let area = self.selected.ok_or(tr!(select_an_area_first))?;
        let [_, _, w, h] = region(area);
        let shot = self.shot(ctx, (w as u32, h as u32));
        #[cfg(not(target_os = "linux"))]
        let hdr = self.output_hdr().is_some() && !pdf;
        #[cfg(target_os = "linux")]
        let hdr = false;
        self.save_dialog = Some(SaveDialog::new(&shot, hdr, pdf, false)?);
        ctx.request_repaint_of(ViewportId::ROOT);
        Ok(None)
    }

    pub(super) fn poll_save(&mut self, ctx: &Context) -> Result<Option<Outcome>, String> {
        let Some(mut dialog) = self.save_dialog.take() else {
            return Ok(None);
        };
        let (path, confirmed) = match dialog.poll(ctx)? {
            SaveChoice::Pending => {
                self.save_dialog = Some(dialog);
                return Ok(None);
            }
            SaveChoice::Cancel => return Ok((!self.positioned).then_some(Outcome::Cancel)),
            SaveChoice::Save(path, overwrite) => (path, overwrite),
        };
        let area = self.selected.ok_or(tr!(select_an_area_first))?;
        #[cfg(not(target_os = "linux"))]
        let hdr = self.output_hdr().is_some()
            && !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        #[cfg(not(target_os = "linux"))]
        if hdr {
            let source = self.hdr.as_ref().ok_or(tr!(hdr_screenshot_unavailable))?;
            let saved = self.save_hdr(ctx, area, source, Some((&path, confirmed)))?;
            capture_sound(&self.capture, 4);
            return Ok(Some(saved));
        }
        let (image, original) = self.prepare_output(self.render(ctx, area, false));
        let shot = self.shot(ctx, image.dimensions());
        shot.save_manual(&path, &image, confirmed, self.pdf)?;
        capture_sound(&self.capture, 4);
        shot.automatic(&image, triggers::SAVE);
        self.remember_screenshot(ctx, || original.unwrap_or(image));
        Ok(Some(Outcome::Saved(path)))
    }
    // History keeps the annotation and redaction pixels but allows editing
    // the border, shadow and corner radius independently on a later export.
    fn prepare_output(&self, image: RgbaImage) -> (RgbaImage, Option<RgbaImage>) {
        if self.needs_raw_history() {
            (self.decorate_image(Cow::Borrowed(&image)), Some(image))
        } else {
            (self.decorate(image), None)
        }
    }
}

#[cfg(test)]
mod storage_tests {
    use super::*;

    #[test]
    fn quick_save_applies_density_format_and_collision_policy() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut settings = StorageSettings::default();
        settings.quick.name = "capture-%width%x%height%".into();
        settings.quick.notify = false;
        settings.quick.format = Format::WebP;
        settings.dpi.screenshot_save = Some(true);
        settings.quality = 78;
        storage_frame(&ctx, &mut settings, &mut String::new(), false);
        let shot = Shot::new(&ctx, dir.path(), (24, 16), 2.);
        let image = RgbaImage::from_pixel(24, 16, image::Rgba([70, 100, 190, 255]));
        let path = shot
            .save_profile(&image, &shot.settings.quick, false)
            .unwrap();
        assert_eq!(path.file_name().unwrap(), "capture-12x8.webp");
        assert_eq!(image::image_dimensions(&path).unwrap(), (12, 8));
        let renamed = shot
            .save_profile(&image, &shot.settings.quick, false)
            .unwrap();
        assert_eq!(renamed.file_name().unwrap(), "capture-12x8 (1).webp");
        let mut refuse = shot.settings.quick.clone();
        refuse.conflict = Conflict::Fail;
        assert!(shot.save_profile(&image, &refuse, false).is_err());
    }
}
