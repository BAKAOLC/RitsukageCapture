use super::{Content, Pins};
use crate::selection;
use egui::{vec2, Context, ViewportBuilder, ViewportCommand, ViewportId};
use image::RgbaImage;
use ritsukage_settings_core::storage::{
    AfterSave, Conflict, NameContext, SaveProfile, StorageSettings,
};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
        Arc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub(super) enum Source {
    Pixels((u32, u32), Arc<Vec<u8>>),
    Document(Receiver<RgbaImage>),
    #[cfg(not(target_os = "linux"))]
    Hdr(Arc<selection::HdrPin>, bool),
}

enum Image {
    Sdr(RgbaImage),
    #[cfg(not(target_os = "linux"))]
    Hdr(Arc<selection::HdrPin>, bool),
}

struct Encoded {
    size: (u32, u32),
    files: Vec<PathBuf>,
    copy: Option<Image>,
}

struct Saved {
    paths: Vec<PathBuf>,
    copy: Option<Image>,
}

#[derive(Default)]
struct State {
    cancel: AtomicBool,
    completed: AtomicUsize,
}

impl State {
    fn check(&self) -> Result<(), String> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(tr!(cancelled).into())
        } else {
            Ok(())
        }
    }
}

pub(super) struct Progress {
    owner: Option<u64>,
    total: usize,
    position: egui::Pos2,
    state: Arc<State>,
    worker: Option<JoinHandle<Result<Saved, String>>>,
}

impl Drop for Progress {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.state.cancel.store(true, Ordering::Relaxed);
            let _ = worker.join();
        }
    }
}

impl Source {
    fn resolve(self, state: &State) -> Result<Image, String> {
        match self {
            Self::Pixels((w, h), bytes) => Ok(Image::Sdr(
                RgbaImage::from_raw(w, h, Arc::unwrap_or_clone(bytes)).unwrap(),
            )),
            Self::Document(rx) => loop {
                state.check()?;
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(doc) => return Ok(Image::Sdr(doc)),
                    Err(RecvTimeoutError::Disconnected) => {
                        return Err(tr!(pin_document_render_failed).into())
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                }
            },
            #[cfg(not(target_os = "linux"))]
            Self::Hdr(pin, both) => Ok(Image::Hdr(pin, both)),
        }
    }
}

impl Image {
    fn encode(
        &self,
        base: &Path,
        settings: &StorageSettings,
        scale: f32,
    ) -> Result<Encoded, String> {
        let dpi = settings.dpi;
        let dimensions = match self {
            Self::Sdr(image) => image.dimensions(),
            #[cfg(not(target_os = "linux"))]
            Self::Hdr(pin, _) => (pin.image.width(), pin.image.height()),
        };
        let size = settings
            .manual
            .output_size
            .resolve(dimensions, dpi.scale_for(dpi.screenshot_save, scale))?;
        let mut files = Vec::new();
        match self {
            Self::Sdr(image) => {
                let target = base.with_extension(settings.manual.format.extension());
                let scaled;
                let image = if dimensions == size {
                    image
                } else {
                    scaled = image::imageops::resize(
                        image,
                        size.0,
                        size.1,
                        image::imageops::FilterType::Triangle,
                    );
                    &scaled
                };
                selection::save_image(&target, image, false, settings.quality, None)?;
                files.push(target);
            }
            #[cfg(not(target_os = "linux"))]
            Self::Hdr(pin, both) => {
                let resized;
                let pin = if dimensions == size {
                    pin.as_ref()
                } else {
                    let (image, alpha) =
                        selection::resize_hdr(&pin.image, pin.alpha.as_deref(), size);
                    resized = selection::HdrPin {
                        image,
                        alpha,
                        tone: pin.tone,
                        both: *both,
                    };
                    &resized
                };
                if *both {
                    let sdr = base.with_extension("sdr.png");
                    selection::save_image(&sdr, &pin.preview(), false, settings.quality, None)?;
                    files.push(sdr);
                }
                let hdr = base.with_extension(if *both { "hdr.png" } else { "png" });
                ritsukage_recording::save_hdr_masked_png(&pin.image, pin.alpha.as_deref(), &hdr)
                    .map_err(|e| e.to_string())?;
                files.push(hdr);
            }
        }
        Ok(Encoded {
            size,
            files,
            copy: None,
        })
    }
}

fn reserve(
    directory: &Path,
    profile: &SaveProfile,
    name: &NameContext,
    files: &[PathBuf],
    reserved: &mut HashSet<String>,
    tray_index: Option<usize>,
) -> Result<Vec<PathBuf>, String> {
    let ext = files[0].extension().unwrap().to_str().unwrap();
    let name = profile.file_name(name, ext)?;
    let stem = Path::new(&name).file_stem().unwrap().to_string_lossy();
    for serial in 0.. {
        let suffix = match (tray_index, serial) {
            (Some(i), 0) => format!("_({i})"),
            (Some(i), n) => format!("_({i})_{n}"),
            (None, 0) => String::new(),
            (None, n) => format!(" ({n})"),
        };
        let base = directory.join(format!("{stem}{suffix}.{ext}"));
        let paths = if files.len() == 2 {
            vec![
                base.with_extension("sdr.png"),
                base.with_extension("hdr.png"),
            ]
        } else {
            vec![base]
        };
        let keys = paths
            .iter()
            .map(|p| p.to_string_lossy().to_lowercase())
            .collect::<Vec<_>>();
        if keys.iter().any(|k| reserved.contains(k)) {
            continue;
        }
        if let Some(path) = paths.iter().find(|p| p.exists()) {
            match profile.conflict {
                Conflict::Rename => continue,
                Conflict::Fail => return Err(tr!(output_file_exists, path.display())),
                Conflict::Overwrite => {}
            }
        }
        reserved.extend(keys);
        return Ok(paths);
    }
    unreachable!()
}

fn publish(
    stage: tempfile::TempDir,
    staged: Vec<PathBuf>,
    paths: &[PathBuf],
    overwrite: bool,
    state: &State,
) -> Result<(), String> {
    let mut previous = Vec::with_capacity(paths.len());
    for (i, destination) in paths.iter().enumerate() {
        state.check()?;
        if overwrite && destination.exists() {
            let backup = stage.path().join(format!("backup-{i}"));
            std::fs::copy(destination, &backup).map_err(|e| e.to_string())?;
            previous.push(Some(backup));
        } else {
            previous.push(None);
        }
    }
    // Commit the prepared batch as a unit. Cancellation is honored until the first rename.
    state.check()?;
    for (i, (source, destination)) in staged.into_iter().zip(paths).enumerate() {
        let result = tempfile::TempPath::try_from_path(source).and_then(|temp| {
            if overwrite {
                temp.persist(destination)
            } else {
                temp.persist_noclobber(destination)
            }
            .map_err(|e| e.error)
        });
        if let Err(error) = result {
            let mut rolled_back = true;
            for (path, backup) in paths.iter().zip(&previous).take(i).rev() {
                let restored = if let Some(backup) = backup {
                    std::fs::rename(backup, path)
                } else {
                    std::fs::remove_file(path)
                };
                rolled_back &= restored.is_ok();
            }
            if !rolled_back {
                return Err(tr!(pin_save_failed_with_backup, stage.keep().display()));
            }
            return Err(error.to_string());
        }
    }
    Ok(())
}

fn save(
    directory: &Path,
    mut sources: Vec<(Source, f32)>,
    settings: &StorageSettings,
    state: &State,
    all: bool,
) -> Result<Saved, String> {
    let mut name = NameContext::new((0, 0));
    let stage = tempfile::Builder::new()
        .prefix(".capture-")
        .tempdir_in(directory)
        .map_err(|e| e.to_string())?;
    let encode = |sources: Vec<(Source, f32)>, start: usize| -> Result<Vec<Encoded>, String> {
        sources
            .into_iter()
            .enumerate()
            .map(|(offset, (source, scale))| {
                state.check()?;
                let index = start + offset;
                let image = source.resolve(state)?;
                let mut result =
                    image.encode(&stage.path().join(index.to_string()), settings, scale)?;
                if index == 0 && settings.after_save == AfterSave::CopyImage {
                    result.copy = Some(image);
                }
                state.completed.fetch_add(1, Ordering::Relaxed);
                Ok(result)
            })
            .collect()
    };
    let middle = sources.len().div_ceil(2);
    let second = sources.split_off(middle);
    let outputs = thread::scope(|scope| -> Result<Vec<Encoded>, String> {
        let worker = scope.spawn(|| encode(second, middle));
        let mut first = encode(sources, 0)?;
        first.extend(worker.join().map_err(|_| tr!(save_failed))??);
        Ok(first)
    })?;
    let mut reserved = HashSet::new();
    let mut paths = Vec::new();
    let mut staged = Vec::new();
    let mut copy = None;
    for (index, output) in outputs.into_iter().enumerate() {
        state.check()?;
        if !all {
            name.size = output.size;
        }
        paths.extend(reserve(
            directory,
            &settings.manual,
            &name,
            &output.files,
            &mut reserved,
            all.then_some(index),
        )?);
        staged.extend(output.files);
        copy = copy.or(output.copy);
    }
    publish(
        stage,
        staged,
        &paths,
        settings.manual.conflict == Conflict::Overwrite,
        state,
    )?;
    Ok(Saved { paths, copy })
}

fn title() -> &'static str {
    tr!(save_selected_images)
}

impl Pins {
    pub(super) fn can_save_all(&self) -> bool {
        self.batch.is_none()
            && !self.active.is_empty()
            && self.active.iter().all(|pin| pin.can_save_selection())
    }

    pub(super) fn save_all(&mut self, ctx: &Context) -> Result<(), String> {
        if !self.can_save_all() {
            return Ok(());
        }
        self.save_batch(ctx, None)
    }

    pub(super) fn save_selection(&mut self, ctx: &Context, owner: u64) -> Result<(), String> {
        if self.batch.is_some() {
            return Ok(());
        }
        if self
            .active
            .iter()
            .any(|pin| pin.selected && !pin.can_save_selection())
        {
            return Err(tr!(pin_cannot_save_selection).into());
        }
        self.save_batch(ctx, Some(owner))
    }

    fn save_batch(&mut self, ctx: &Context, owner: Option<u64>) -> Result<(), String> {
        let mut settings = selection::save_settings(ctx);
        let dialog = rfd::FileDialog::new();
        let dialog = if owner.is_some() {
            let directory = settings
                .manual
                .directory(&self.output_directory, &NameContext::new((0, 0)))?;
            dialog.set_title(title()).set_directory(directory)
        } else {
            let settings = Arc::make_mut(&mut settings);
            settings.manual = SaveProfile {
                name: std::mem::take(&mut settings.manual.name),
                notify: false,
                ..Default::default()
            };
            settings.dpi.screenshot_save = Some(false);
            settings.after_save = AfterSave::None;
            let dialog = dialog.set_title(tr!(save_all_pin_images_to));
            match std::env::home_dir() {
                Some(home) => dialog.set_directory(home),
                None => dialog,
            }
        };
        let Some(directory) = dialog.pick_folder() else {
            return Ok(());
        };
        let size = vec2(360., 112.);
        let mut position = crate::tool_bounds(ctx, size, size).min;
        let mut sources = Vec::new();
        for pin in self
            .active
            .iter_mut()
            .filter(|pin| owner.is_none() || pin.selected)
        {
            let scale = pin.batch_scale(ctx);
            if Some(pin.id) == owner {
                if let Some(bounds) = pin.pixel_rect() {
                    position = bounds.center() / (scale * ctx.zoom_factor()) - vec2(180., 56.);
                }
            }
            let source = match &pin.content {
                Content::Pixels(image) => image.batch_image(self.batch_color),
                _ => {
                    let (tx, rx) = mpsc::channel();
                    pin.batch_frame = Some(tx);
                    ctx.request_repaint_of(ViewportId::from_hash_of(("pin", pin.id)));
                    Source::Document(rx)
                }
            };
            sources.push((source, scale));
        }
        let total = sources.len();
        let state = Arc::new(State::default());
        let progress = state.clone();
        let worker =
            thread::spawn(move || save(&directory, sources, &settings, &progress, owner.is_none()));
        self.batch = Some(Progress {
            owner,
            total,
            position,
            state,
            worker: Some(worker),
        });
        Ok(())
    }

    pub(super) fn batch_progress(&mut self, ctx: &Context) {
        let Some(job) = self.batch.as_ref() else {
            return;
        };
        if job.worker.as_ref().unwrap().is_finished() {
            let mut job = self.batch.take().unwrap();
            for pin in &mut self.active {
                pin.batch_frame = None;
            }
            let result = job
                .worker
                .take()
                .unwrap()
                .join()
                .unwrap_or_else(|_| Err(tr!(save_failed).into()));
            match result {
                Ok(saved) => {
                    self.message = tr!(editor_saved_to, saved.paths[0].display());
                    if job.owner.is_none() {
                        ctx.request_repaint();
                        return;
                    }
                    let first = match &saved.copy {
                        Some(Image::Sdr(image)) => Some(image),
                        _ => None,
                    };
                    #[cfg(not(target_os = "linux"))]
                    let hdr = match &saved.copy {
                        Some(Image::Hdr(pin, both)) => Some((pin.as_ref(), *both)),
                        _ => None,
                    };
                    selection::pin_batch_saved(
                        ctx,
                        &saved.paths,
                        first,
                        #[cfg(not(target_os = "linux"))]
                        hdr,
                    );
                }
                Err(error) if !job.state.cancel.load(Ordering::Relaxed) => {
                    self.message = error.clone();
                    if let Some(owner) = self
                        .active
                        .iter_mut()
                        .find(|pin| job.owner.map_or(pin.visible, |id| pin.id == id))
                    {
                        owner.notice(error);
                    }
                }
                Err(_) => {}
            }
            ctx.request_repaint();
            return;
        }
        if job
            .owner
            .is_some_and(|id| self.suspended || !self.active.iter().any(|pin| pin.id == id))
        {
            job.state.cancel.store(true, Ordering::Relaxed);
        }
        // Render one hidden document at a time using the same layout and GL
        // readback as a visible pin, without changing groups or showing it.
        if !job.state.cancel.load(Ordering::Relaxed) {
            if let Some(pin) = self
                .active
                .iter_mut()
                .find(|pin| pin.batch_frame.is_some() && (self.suspended || !pin.visible))
            {
                pin.render_hidden_document(ctx);
            }
        }
        let builder = ViewportBuilder::default()
            .with_title(if job.owner.is_some() {
                title()
            } else {
                tr!(save_all_pins)
            })
            .with_position(job.position)
            .with_inner_size([360., 112.])
            .with_taskbar(false)
            .with_resizable(false)
            .with_always_on_top();
        crate::show_viewport(
            ctx,
            ViewportId::from_hash_of("pin-batch-save"),
            builder,
            |ui, _| {
                let close = ui.input(|i| i.viewport().close_requested());
                if close {
                    ui.ctx().send_viewport_cmd(ViewportCommand::CancelClose);
                }
                let mut cancel = close || ui.input(|i| i.key_pressed(egui::Key::Escape));
                egui::Frame::central_panel(ui.style())
                    .inner_margin(16)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 12.;
                        let done = job.state.completed.load(Ordering::Relaxed);
                        let total = job.total;
                        ui.label(tr!(pin_save_progress, done, total));
                        ui.add(
                            egui::ProgressBar::new(done as f32 / total as f32).desired_height(6.),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                            cancel |= ui
                                .add_enabled(
                                    !job.state.cancel.load(Ordering::Relaxed),
                                    egui::Button::new(tr!(cancel)).min_size(vec2(72., 28.)),
                                )
                                .clicked();
                        });
                    });
                if cancel {
                    job.state.cancel.store(true, Ordering::Relaxed);
                }
            },
        );
        ctx.request_repaint_after(Duration::from_millis(40));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ritsukage_settings_core::storage::{Format, SizeMode};

    #[test]
    fn names_use_final_dimensions_and_reserve_collisions_for_the_whole_batch() {
        let folder = tempfile::tempdir().unwrap();
        let path = |suffix: &str| folder.path().join(format!("capture-2x1{suffix}.bmp"));
        std::fs::write(path(""), b"old").unwrap();
        let mut settings = StorageSettings::default();
        settings.manual.name = "capture-%width%x%height%".into();
        settings.manual.output_size.mode = SizeMode::Percent;
        settings.manual.output_size.percent = 50.;
        settings.manual.format = Format::Bmp;
        let state = State::default();
        let image = || (Source::Pixels((4, 2), Arc::new(vec![255; 32])), 1.);
        let saved = save(
            folder.path(),
            vec![image(), image()],
            &settings,
            &state,
            false,
        )
        .unwrap();
        assert_eq!(saved.paths, [path(" (1)"), path(" (2)")]);
        assert_eq!(image::image_dimensions(&saved.paths[0]).unwrap(), (2, 1));
        assert_eq!(std::fs::read(path("")).unwrap(), b"old");
        assert_eq!(state.completed.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn tray_export_numbers_pins_and_skips_taken_names() {
        let folder = tempfile::tempdir().unwrap();
        let mut settings = StorageSettings::default();
        settings.manual.name = "pin".into();
        let path = |suffix: &str| folder.path().join(format!("pin_{suffix}.png"));
        std::fs::write(path("(0)"), b"old").unwrap();
        let image = || (Source::Pixels((1, 1), Arc::new(vec![255; 4])), 1.);
        let saved = save(
            folder.path(),
            vec![image(), image()],
            &settings,
            &State::default(),
            true,
        )
        .unwrap();
        assert_eq!(saved.paths, [path("(0)_1"), path("(1)")]);
        assert_eq!(std::fs::read(path("(0)")).unwrap(), b"old");
    }

    #[test]
    fn cancelled_or_failed_publication_keeps_existing_files_and_cleans_staging() {
        let folder = tempfile::tempdir().unwrap();
        let paths = [folder.path().join("a.png"), folder.path().join("b.png")];
        std::fs::write(&paths[0], b"original").unwrap();
        for cancel in [true, false] {
            let state = State::default();
            let stage = tempfile::tempdir_in(folder.path()).unwrap();
            let staged = vec![stage.path().join("0.png"), stage.path().join("1.png")];
            std::fs::write(&staged[0], b"replacement").unwrap();
            if cancel {
                std::fs::write(&staged[1], b"new").unwrap();
                state.cancel.store(true, Ordering::Relaxed);
            }
            assert!(publish(stage, staged, &paths, true, &state).is_err());
            assert_eq!(std::fs::read(&paths[0]).unwrap(), b"original");
            assert_eq!(folder.path().read_dir().unwrap().count(), 1);
        }
    }

    #[test]
    fn hdr_pairs_keep_a_common_suffix_even_if_only_one_name_exists() {
        let folder = tempfile::tempdir().unwrap();
        let profile = SaveProfile {
            name: "pin".into(),
            ..Default::default()
        };
        let mut reserved = HashSet::new();
        std::fs::write(folder.path().join("pin.hdr.png"), b"old").unwrap();
        let placeholder = [PathBuf::from("0.sdr.png"), PathBuf::from("0.hdr.png")];
        for n in 1..=2 {
            let paths = reserve(
                folder.path(),
                &profile,
                &NameContext::new((1, 1)),
                &placeholder,
                &mut reserved,
                None,
            )
            .unwrap();
            assert_eq!(
                paths,
                ["sdr", "hdr"].map(|kind| folder.path().join(format!("pin ({n}).{kind}.png")))
            );
        }
    }
}
