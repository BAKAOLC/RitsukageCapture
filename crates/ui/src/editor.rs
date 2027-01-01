//! Image and animation editors share an RGBA canvas and undoable pixel operations.
//! Only animation sessions expose frame ordering, timing and multiframe export.
mod animation;
mod canvas;
pub(super) mod icons;
mod output;
mod properties;
mod recognition;
mod ribbon;
mod still;
mod timeline;

use crate::Tool;
use canvas::Canvas;
use egui::{vec2, DragValue, Key, Ui, ViewportCommand};
use icons::Icon;
use image::RgbaImage;
use output::Output;
use ritsukage_animation_editor::{
    CachedAnimationDocument as AnimationDocument, PixelEffect, PixelEffectKind, TransformOptions,
};
use ritsukage_desktop::Target;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
    time::Duration,
};
use timeline::Timeline;

#[derive(Default)]
pub(crate) struct EditorTools {
    images: std::collections::BTreeMap<Tool, Editor>,
    next_id: u64,
    animation: Editor,
}
impl EditorTools {
    pub(crate) fn take_translation(&mut self) -> Option<String> {
        self.images
            .values_mut()
            .find_map(|editor| editor.session.as_mut()?.recognition.translation.take())
    }
    pub(crate) fn confirm_exit(&self) -> bool {
        self.images.values().all(Editor::confirm_discard) && self.animation.confirm_discard()
    }

    pub(crate) fn poll(&mut self, ctx: &egui::Context) {
        for editor in self.images.values_mut().chain([&mut self.animation]) {
            editor
                .output
                .poll(ctx, &mut editor.status, editor.session.as_mut());
        }
    }

    pub(crate) fn close(&mut self, tool: Tool) -> bool {
        let editor = if tool == Tool::AnimationEditor {
            &mut self.animation
        } else if let Some(editor) = self.images.get_mut(&tool) {
            editor
        } else {
            return true;
        };
        if !editor.confirm_discard() {
            return false;
        }
        editor.output.cancel();
        if tool == Tool::AnimationEditor {
            self.animation = Editor::default();
        } else {
            self.images.remove(&tool);
        }
        true
    }

    pub(crate) fn take_last_export(&mut self) -> Option<PathBuf> {
        self.images
            .values_mut()
            .find_map(|editor| editor.output.last.take())
            .or_else(|| self.animation.output.last.take())
    }

    fn new_image_window(&mut self) -> Tool {
        if self.images.get(&Tool::ImageEditor).is_none_or(|editor| {
            editor.session.is_none() && editor.loading.is_none() && editor.new_size.is_none()
        }) {
            Tool::ImageEditor
        } else {
            self.next_id += 1;
            Tool::ImageDocument(self.next_id)
        }
    }

    pub(crate) fn open_file(&mut self, path: &Path, animation: bool) -> Result<Tool, String> {
        if animation {
            self.animation.open(path, true, Vec::new())?;
            return Ok(Tool::AnimationEditor);
        }
        let tool = self.new_image_window();
        self.images
            .entry(tool)
            .or_default()
            .open(path, false, Vec::new())?;
        Ok(tool)
    }

    fn add_image(&mut self, doc: AnimationDocument, path: Option<PathBuf>) -> Tool {
        let tool = self.new_image_window();
        self.images
            .entry(tool)
            .or_default()
            .install_image(doc, path);
        tool
    }

    pub(crate) fn open_image(&mut self, image: RgbaImage) -> Result<Tool, String> {
        let doc = AnimationDocument::from_rgba(image).map_err(message)?;
        Ok(self.add_image(doc, None))
    }

    pub(crate) fn image_ui(
        &mut self,
        tool: Tool,
        ui: &mut Ui,
        target: Target,
        output_directory: &Path,
    ) -> Option<Tool> {
        let editor = self.images.entry(tool).or_default();
        editor.show(ui, target, output_directory, false);
        let (doc, path) = editor.next_image.take()?;
        Some(self.add_image(doc, path))
    }

    pub(crate) fn animation_ui(&mut self, ui: &mut Ui, target: Target, output_directory: &Path) {
        if self.animation.session.is_none()
            && self.animation.loading.is_none()
            && self.animation.status.is_empty()
        {
            match AnimationDocument::from_rgba(RgbaImage::new(640, 480)) {
                Ok(doc) => self.animation.install(doc, None, true),
                Err(error) => self.animation.status = message(error),
            }
        }
        self.animation.show(ui, target, output_directory, true);
    }
}

#[derive(Default)]
struct Editor {
    session: Option<Session>,
    next_image: Option<(AnimationDocument, Option<PathBuf>)>,
    loading: Option<Loading>,
    output: Output,
    status: String,
    new_size: Option<[u32; 2]>,
    pinned: bool,
}

enum LoadTarget {
    Open(PathBuf, bool),
    Combine,
    Insert,
}
struct Loading {
    target: LoadTarget,
    count: Arc<AtomicUsize>,
    result: Receiver<Result<AnimationDocument, String>>,
}
struct LayerImport {
    path: PathBuf,
    result: Receiver<Result<RgbaImage, String>>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    File,
    Home,
    Playback,
    Edit,
    Draw,
    Image,
    Statistics,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    Recognition,
    Timing,
    AdjustDelay,
    ScaleDelay,
    Draw,
    Layer,
    Resize,
    Crop,
    Effects,
    Export,
}
struct Session {
    doc: AnimationDocument,
    path: Option<PathBuf>,
    animated: bool,
    layer_import: Option<LayerImport>,
    canvas: Canvas,
    timeline: Timeline,
    tab: Tab,
    ribbon_collapsed: bool,
    panel: Panel,
    sidebar: bool,
    resize: [u32; 2],
    lock_ratio: bool,
    delay: u64,
    loops: u16,
    brightness: f32,
    contrast: f32,
    amount: f32,
    recognition: recognition::Recognition,
}
impl Session {
    fn revision(&self) -> (u64, u64) {
        (self.doc.revision(), self.canvas.revision())
    }
}
fn message(err: impl std::fmt::Display) -> String {
    err.to_string()
}
fn file_dialog() -> rfd::FileDialog {
    rfd::FileDialog::new().add_filter(
        tr!(images_and_animations),
        &["gif", "webp", "apng", "png", "jpg", "jpeg", "bmp"],
    )
}
fn load_rgba(path: &Path) -> Result<RgbaImage, String> {
    ritsukage_image_editor::ImageDocument::open_path(path)
        .and_then(|document| document.into_rgba())
        .map_err(message)
}
fn hotkey(ui: &Ui, key: Key, command: bool) -> bool {
    shortcut(ui, key, command, false)
}
fn shortcut(ui: &Ui, key: Key, command: bool, shift: bool) -> bool {
    ui.is_enabled()
        && !ui.ctx().egui_wants_keyboard_input()
        && ui.input(|i| {
            i.modifiers.command == command
                && !i.modifiers.alt
                && i.modifiers.shift == shift
                && i.key_pressed(key)
        })
}
fn size_fields(ui: &mut Ui, size: &mut [u32; 2], ratio: Option<f32>) {
    ui.horizontal(|ui| {
        let field = vec2(88., 28.);
        if ui
            .add_sized(
                field,
                DragValue::new(&mut size[0]).range(1..=65_535).suffix(" px"),
            )
            .changed()
        {
            if let Some(r) = ratio {
                size[1] = (size[0] as f32 / r).round().max(1.) as u32;
            }
        }
        ui.label("×");
        if ui
            .add_sized(
                field,
                DragValue::new(&mut size[1]).range(1..=65_535).suffix(" px"),
            )
            .changed()
        {
            if let Some(r) = ratio {
                size[0] = (size[1] as f32 * r).round().max(1.) as u32;
            }
        }
    });
}
impl Editor {
    fn confirm_discard(&self) -> bool {
        let Some(session) = &self.session else {
            return true;
        };
        if !self.output.busy() && self.output.saved_revision == Some(session.revision()) {
            return true;
        }
        rfd::MessageDialog::new()
            .set_title(if session.animated {
                tr!(animation_editor)
            } else {
                tr!(image_editor)
            })
            .set_description(if self.output.busy() {
                tr!(editor_confirm_cancel_export_and_discard)
            } else {
                tr!(editor_confirm_discard_changes)
            })
            .set_buttons(rfd::MessageButtons::OkCancel)
            .show()
            == rfd::MessageDialogResult::Ok
    }

    fn load(
        &mut self,
        doc: AnimationDocument,
        path: Option<PathBuf>,
        animated: bool,
    ) -> Result<(), String> {
        if !animated {
            self.install_image(doc, path);
            return Ok(());
        }
        if !self.confirm_discard() {
            return Err(tr!(editor_document_kept).into());
        }
        self.install(doc, path, true);
        self.output.saved_revision = None;
        Ok(())
    }
    fn install_image(&mut self, doc: AnimationDocument, path: Option<PathBuf>) {
        if self.session.is_some() {
            self.next_image = Some((doc, path));
            return;
        }
        let unsaved = path.is_none();
        self.install(doc, path, false);
        if unsaved {
            self.output.saved_revision = None;
        }
    }

    fn install(&mut self, doc: AnimationDocument, path: Option<PathBuf>, animated: bool) {
        self.output.reset(animated, path.as_deref());
        self.loading = None;
        self.new_size = None;
        self.status.clear();
        self.session = Some(Session {
            resize: [doc.geometry.width, doc.geometry.height],
            delay: doc.frames[0].delay_ms,
            loops: doc.loop_count,
            doc,
            path,
            animated,
            layer_import: None,
            canvas: Canvas::default(),
            timeline: Timeline::default(),
            tab: if animated { Tab::Home } else { Tab::Draw },
            ribbon_collapsed: false,
            panel: if animated { Panel::Timing } else { Panel::Draw },
            sidebar: false,
            lock_ratio: true,
            brightness: 0.,
            contrast: 1.,
            amount: 1.,
            recognition: Default::default(),
        });
    }
    fn open(
        &mut self,
        path: &Path,
        animated: bool,
        additional: Vec<PathBuf>,
    ) -> Result<(), String> {
        if self.loading.is_some() {
            return Err(tr!(editor_cancel_import_first).into());
        }
        if animated {
            if !self.confirm_discard() {
                return Err(tr!(editor_document_kept).into());
            }
            self.output.cancel();
        }
        if let Some(session) = &mut self.session {
            session.timeline.stop();
        }
        let count = Arc::new(AtomicUsize::new(0));
        let progress = Arc::downgrade(&count);
        let (tx, result) = mpsc::channel();
        let source = path.to_owned();
        let target = if animated && !additional.is_empty() {
            LoadTarget::Combine
        } else {
            LoadTarget::Open(path.to_owned(), animated)
        };
        std::thread::spawn(move || {
            let doc = std::fs::File::open(source)
                .map_err(message)
                .and_then(|file| {
                    let update = |n| {
                        let Some(count) = progress.upgrade() else {
                            return false;
                        };
                        count.store(n, Ordering::Relaxed);
                        true
                    };
                    if !animated {
                        if !update(1) {
                            return Err(tr!(editor_canceled).into());
                        }
                        let image = ritsukage_image_codecs::read_editing_image(
                            std::io::BufReader::new(file),
                        )
                        .map_err(message)?;
                        if !update(2) {
                            return Err(tr!(editor_canceled).into());
                        }
                        return AnimationDocument::from_rgba(image).map_err(message);
                    }
                    let mut doc =
                        AnimationDocument::open_with_progress(file, update).map_err(message)?;
                    if !additional.is_empty() {
                        let first = doc.frames.len();
                        let import = doc.prepare_import(additional, |n| update(first + n));
                        doc.insert_import(import().map_err(message)?, first)
                            .map_err(message)?;
                    }
                    Ok(doc)
                });
            let _ = tx.send(doc);
        });
        self.loading = Some(Loading {
            target,
            count,
            result,
        });
        self.new_size = None;
        Ok(())
    }
    fn loading_ui(&mut self, ui: &mut Ui, directory: &Path) -> bool {
        let Some(loading) = self.loading.take() else {
            return false;
        };
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            self.status = tr!(editor_canceled).into();
            return false;
        }
        let result = match loading.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => {
                Err(tr!(dashboard_image_decoding_interrupted).to_owned())
            }
            Err(TryRecvError::Empty) => {
                let count = loading.count.load(Ordering::Relaxed);
                let cancel = match &loading.target {
                    LoadTarget::Open(path, false) => self.still_loading(ui, path, directory, count),
                    LoadTarget::Open(_, true) => {
                        self.animation_loading(ui, directory, &tr!(animation_open_progress, count))
                    }
                    LoadTarget::Insert | LoadTarget::Combine => self.animation_loading(
                        ui,
                        directory,
                        &tr!(animation_import_progress, count),
                    ),
                };
                if cancel {
                    self.status = tr!(editor_canceled).into();
                    ui.ctx().request_repaint();
                } else {
                    self.loading = Some(loading);
                    ui.ctx().request_repaint_after(Duration::from_millis(80));
                }
                return true;
            }
        };
        match (result, loading.target) {
            (Ok(doc), LoadTarget::Insert) => {
                let s = self.session.as_mut().unwrap();
                let start = s.timeline.current + 1;
                match s.doc.insert_import(doc, start) {
                    Ok(count) => {
                        s.timeline.set_selection(start..start + count);
                        s.delay = s.doc.frames[start].delay_ms;
                        s.canvas.discard();
                        self.status.clear();
                    }
                    Err(err) => self.status = message(err),
                }
            }
            (Ok(doc), LoadTarget::Open(path, false)) => self.install_image(doc, Some(path)),
            (Ok(doc), LoadTarget::Open(path, true)) => self.install(doc, Some(path), true),
            (Ok(doc), LoadTarget::Combine) => {
                self.install(doc, None, true);
                self.output.saved_revision = None;
            }
            (Err(error), _) => self.status = error,
        }
        false
    }
    fn layer_loading(&mut self, ui: &mut Ui, directory: &Path) -> bool {
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        let Some(job) = session.layer_import.take() else {
            return false;
        };
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            self.status = tr!(editor_canceled).into();
            return false;
        }
        match job.result.try_recv() {
            Ok(Ok(image)) => {
                session.insert_image(image);
                self.status.clear();
            }
            Ok(Err(error)) => self.status = error,
            Err(TryRecvError::Disconnected) => {
                self.status = tr!(dashboard_image_decoding_interrupted).into();
            }
            Err(TryRecvError::Empty) => {
                let cancel = if session.animated {
                    self.animation_loading(ui, directory, tr!(editor_decoding_image))
                } else {
                    self.still_loading(ui, &job.path, directory, 1)
                };
                if cancel {
                    self.status = tr!(editor_canceled).into();
                    ui.ctx().request_repaint();
                } else {
                    self.session.as_mut().unwrap().layer_import = Some(job);
                    ui.ctx().request_repaint_after(Duration::from_millis(80));
                }
                return true;
            }
        }
        false
    }
    fn show(&mut self, ui: &mut Ui, target: Target, output_directory: &Path, animated: bool) {
        if self.loading_ui(ui, output_directory) || self.layer_loading(ui, output_directory) {
            return;
        }
        let creating = self.new_size.is_some();
        let result = if creating {
            ui.add_enabled_ui(false, |ui| {
                self.layout(ui, target, output_directory, animated)
            })
            .inner
        } else {
            self.layout(ui, target, output_directory, animated)
        };
        if let Err(err) = result {
            self.status = err;
            ui.ctx().request_repaint();
        }
        if self
            .session
            .as_ref()
            .is_some_and(|s| s.layer_import.is_some())
        {
            ui.ctx().request_repaint();
        }
        if let Some(mut size) = self.new_size {
            let mut open = true;
            egui::Window::new(tr!(new_transparent_canvas))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    size_fields(ui, &mut size, None);
                    self.new_size = Some(size);
                    if ui.button(tr!(new)).clicked() {
                        let [w, h] = size;
                        if w as u64 * h as u64 > 64 * 1024 * 1024 {
                            self.status = tr!(editor_canvas_too_large).into();
                            return;
                        }
                        let result = AnimationDocument::from_rgba(RgbaImage::new(w, h))
                            .map_err(message)
                            .and_then(|doc| self.load(doc, None, animated));
                        match result {
                            Ok(()) => self.new_size = None,
                            Err(err) => self.status = err,
                        }
                    }
                });
            if !open || hotkey(ui, Key::Escape, false) {
                self.new_size = None;
            }
        }
    }
    fn layout(
        &mut self,
        ui: &mut Ui,
        target: Target,
        output_directory: &Path,
        animated: bool,
    ) -> Result<(), String> {
        use ribbon::FileAction;

        if self.output.busy()
            && hotkey(ui, Key::Escape, false)
            && !egui::Popup::is_any_open(ui.ctx())
        {
            self.output.cancel();
            self.status = tr!(editor_export_canceled).into();
            ui.ctx().request_repaint();
        } else if hotkey(ui, Key::Escape, false) && !egui::Popup::is_any_open(ui.ctx()) {
            if let Some(s) = self.session.as_mut().filter(|s| {
                (!animated && matches!(s.canvas.tool, Icon::Crop | Icon::Rows | Icon::Columns))
                    || s.canvas.editing_gesture()
                    || s.canvas.selection.is_some()
                    || s.canvas.active.is_some()
                    || s.canvas.still.ink.is_some()
            }) {
                if animated || !s.cancel_strip() {
                    s.canvas.clear_selection();
                }
            } else {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
        }
        let blocked = animated && self.session.as_ref().is_some_and(|s| s.canvas.has_draft());
        let command = if animated {
            self.command_bar(ui, blocked)
        } else {
            self.still_bar(ui)?
        };
        let mut dropped = if ui.is_enabled() {
            ui.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .map(|file| file.path().to_owned())
                    .collect::<Vec<_>>()
            })
        } else {
            Vec::new()
        };
        if animated && !dropped.is_empty() {
            if let Some(s) = &mut self.session {
                let empty = s.path.is_none() && self.output.saved_revision == Some(s.revision());
                if (dropped.len() > 1 && !empty) || s.timeline.drop_on_strip(ui) {
                    if blocked {
                        return Err(tr!(editor_apply_or_discard_draft).into());
                    }
                    s.timeline.stop();
                    s.timeline.import_paths = Some(std::mem::take(&mut dropped));
                }
            }
        }
        if blocked
            && matches!(
                command,
                Some(FileAction::Export | FileAction::ExportNow | FileAction::Copy)
            )
        {
            self.status = tr!(editor_apply_or_discard_draft).into();
        } else if command == Some(FileAction::Open) || !dropped.is_empty() {
            let mut paths = dropped.into_iter();
            if let Some(path) = paths.next().or_else(|| file_dialog().pick_file()) {
                self.open(&path, animated, paths.collect())?;
                if self.loading.is_some() {
                    ui.ctx().request_repaint();
                    if let Some(s) = self.session.as_mut() {
                        s.canvas.cancel_gesture();
                        let mut body = ui.new_child(egui::UiBuilder::new().disabled());
                        if animated {
                            self.animation_layout(&mut body, output_directory, true)?;
                        } else {
                            self.still_layout(&mut body, output_directory)?;
                        }
                    }
                    return Ok(());
                }
            }
        } else if command == Some(FileAction::New) {
            let initial = if animated { [800, 600] } else { [1280, 720] };
            self.new_size = Some(
                self.session
                    .as_ref()
                    .map_or(initial, |s| [s.doc.geometry.width, s.doc.geometry.height]),
            );
            if let Some(s) = &mut self.session {
                s.timeline.stop();
                s.canvas.cancel_gesture();
            }
        } else if matches!(command, Some(FileAction::Capture | FileAction::Paste)) {
            let image = if command == Some(FileAction::Capture) {
                target.snapshot().map_err(message)?
            } else {
                self.output.paste()?
            };
            if let Some(s) = self
                .session
                .as_mut()
                .filter(|_| animated && command == Some(FileAction::Paste))
            {
                s.insert_image(image);
            } else {
                self.load(
                    AnimationDocument::from_rgba(image).map_err(message)?,
                    None,
                    animated,
                )?;
            }
        } else if let Some(s) = &mut self.session {
            if command == Some(FileAction::ExportNow) {
                s.timeline.stop();
                if self.output.save(s, output_directory, ui) && !animated {
                    self.status = tr!(editor_export_in_progress).into();
                }
            }
            if command == Some(FileAction::Export) {
                s.panel = Panel::Export;
                s.sidebar = true;
                s.timeline.stop();
            }
            if command == Some(FileAction::Print) {
                if ritsukage_document_output::print_image(&Output::current_image(s)?, tr!(image))
                    .map_err(message)?
                {
                    self.status = tr!(editor_sent_to_printer).into();
                }
            } else if command == Some(FileAction::QuickSave) && !self.output.busy() {
                let path = crate::selection::pin_quick_save(
                    ui.ctx(),
                    output_directory,
                    &Output::current_image(s)?,
                )?;
                self.status = tr!(editor_saved_to, path.display());
                self.output.saved_revision = Some(s.revision());
                s.path = Some(path.clone());
                self.output.last = Some(path);
            } else if command == Some(FileAction::Copy) {
                self.output.copy(s)?;
                self.status = tr!(editor_image_copied).into();
            }
        }
        if !animated {
            return self.still_layout(ui, output_directory);
        }
        if self.session.is_none() {
            ui.separator();
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.35).max(12.));
                ui.heading(tr!(animation_editor));
                ui.label(tr!(drop_a_file_here));
                if !self.status.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &self.status);
                }
            });
            return Ok(());
        }
        self.animation_layout(ui, output_directory, false)
    }
}

#[cfg(test)]
#[test]
fn a_second_image_preserves_the_first_canvas_and_its_history() {
    let mut tools = EditorTools::default();
    let first = tools.open_image(RgbaImage::new(24, 30)).unwrap();
    let editor = tools.images.get_mut(&first).unwrap();
    let session = editor.session.as_mut().unwrap();
    session.insert_image(RgbaImage::new(10, 10));
    let revision = session.revision();
    let doc = AnimationDocument::from_rgba(RgbaImage::new(64, 40)).unwrap();
    editor.install_image(doc, Some("second.png".into()));
    let (doc, path) = editor.next_image.take().unwrap();
    let second = tools.add_image(doc, path);
    assert_ne!(first, second);
    assert_eq!(
        tools.images[&second]
            .session
            .as_ref()
            .unwrap()
            .doc
            .geometry
            .width,
        64
    );
    assert!(tools.close(second));
    let session = tools
        .images
        .get_mut(&first)
        .unwrap()
        .session
        .as_mut()
        .unwrap();
    assert_eq!(session.revision(), revision);
    assert_eq!(session.canvas.layers.len(), 1);
    session.apply_history(true, false);
    assert!(session.canvas.layers.is_empty());
}

#[cfg(test)]
#[test]
fn drop_images_on_a_fresh_canvas_and_append_frames() {
    #[derive(Debug)]
    struct ImageFile(PathBuf);
    impl egui::DroppedFile for ImageFile {
        fn path(&self) -> &Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            std::fs::read(self.path()).map_err(message)
        }
    }
    let context = egui::Context::default();
    let folder = tempfile::tempdir().unwrap();
    let mut files = Vec::<egui::DroppedFileHandle>::new();
    for (n, width) in [32, 48].into_iter().enumerate() {
        let path = folder.path().join(format!("{n}.png"));
        RgbaImage::new(width, 24).save(&path).unwrap();
        files.push(Arc::new(ImageFile(path)));
    }
    let mut tools = EditorTools::default();
    for expected in [2, 4] {
        let mut dropped_files = files.clone();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(850., 560.),
                )),
                dropped_files: std::mem::take(&mut dropped_files),
                ..Default::default()
            };
            context
                .run_ui(input, |ui| {
                    tools.animation_ui(ui, Target::default(), folder.path())
                })
                .drop_without_applying_deltas();
            if tools.animation.loading.is_none() {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        let session = tools.animation.session.as_mut().unwrap();
        assert_eq!(session.doc.geometry.width, 32, "{}", tools.animation.status);
        assert_eq!(session.doc.frames.len(), expected);
        assert_ne!(
            tools.animation.output.saved_revision,
            Some(session.revision())
        );
    }
    let doc = &mut tools.animation.session.as_mut().unwrap().doc;
    assert!(doc.undo());
    assert_eq!(doc.frames.len(), 2);
}
