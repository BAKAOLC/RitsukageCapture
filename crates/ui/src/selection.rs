//! Frozen desktop selection and screenshot editor. All geometry and annotations
//! use the original image's pixel grid, including on mixed-DPI desktops.
mod cursor;
mod extract;
mod feedback;
mod history;
pub(crate) use extract::{table, Format as RecognitionFormat};
pub(crate) use feedback::capture_sound;
pub(crate) use history::{clear_records, sync_history};
#[cfg(not(target_os = "linux"))]
pub(crate) use history::{decode_hdr, encode_hdr};
mod geometry;
mod hints;
pub(crate) mod ink;
mod options;
mod output;
pub(crate) use output::RecognitionWindow;
#[cfg(not(target_os = "linux"))]
pub(crate) use output::{resize_hdr, HdrPin};
#[cfg(not(target_os = "linux"))]
pub(crate) use tone_map::paint_table as pin_hdr_paint_table;
pub(crate) mod palette;
pub(crate) use palette::{atlas, configure_tools, uv};
pub(crate) fn appearance(ctx: &Context) -> ritsukage_settings_core::Appearance {
    ctx.data(|d| d.get_temp(egui::Id::unique("selection-appearance")))
        .unwrap_or_default()
}
mod pdf_options;
mod shape;
mod snapping;
#[cfg(not(target_os = "linux"))]
mod tone_map;
#[cfg(not(target_os = "linux"))]
pub(crate) use {output::scroll_hdr, tone_map::preview as hdr_preview};
mod toolbar;
pub(crate) use output::{
    capture_paste_target, copy_recording, file_action, lines, pin_batch_saved, pin_copy,
    pin_quick_save, pin_save_as, publish_clipboard, recognize, recordings_saved, save_image,
    scroll_autosave, scroll_autosave_path, scroll_copy, scroll_quick_path, scroll_quick_save,
    scroll_save_as, scroll_saved_path, storage as save_settings, storage_frame, ReadAloud,
    SaveChoice, SaveDialog, ScrollRecognition, SpokenText,
};

use egui::{
    emath::RectTransform, pos2, vec2, Align2, Color32, ColorImage, Context, FontId, Painter, Pos2,
    Rect, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, ViewportBuilder,
    ViewportCommand, ViewportId,
};
use geometry::{monitor_rect, region, Grip};
use image::RgbaImage;
use ink::{Mark, Tool};
use ritsukage_desktop::{self as desktop, MonitorInfo, Target};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Screenshot,
    Hdr,
    Pin,
    Copy,
    Save,
    SaveAs,
    Ocr,
    CopyText,
    Translate,
    Codes,
    Table,
    Formula,
    Quick,
    Video,
    Scroll,
}
impl Mode {
    fn auto_publish(self) -> bool {
        !matches!(
            self,
            Self::Screenshot | Self::Hdr | Self::Quick | Self::Video | Self::Scroll
        )
    }
}

pub(crate) enum Outcome {
    Cancel,
    Copied,
    Printed,
    Saved(PathBuf),
    #[cfg(not(target_os = "linux"))]
    SavedPair(PathBuf, PathBuf),
    #[cfg(not(target_os = "linux"))]
    PinHdr(HdrPin),
    Pin(RgbaImage),
    WindowPin(crate::live_pin::Request),
    Edit(RgbaImage),
    Translate(crate::translation::TranslationSource),
    TranslatePin(RgbaImage),
    Recognize(Box<RecognitionWindow>),
    Region(Mode, Target),
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Confirm,
    Copy,
    Save,
    SaveAs,
    Pdf,
    SaveRecognition,
    Print,
    Pin,
    WindowPin,
    Edit,
    Record(Mode),
    Cancel,
    Ocr,
    CopyText,
    Translate,
    Codes,
    Table,
    Formula,
    Privacy,
    Refresh,
    RefreshHold,
    SwitchSource(Target),
}

enum Drag {
    Select {
        grip: Grip,
        base: Rect,
        anchor: Pos2,
        pressed: Pos2,
        candidate: Option<Rect>,
        hits: snapping::EdgeHits,
        moved: bool,
    },
    Ink(Mark),
    Adjust {
        index: usize,
        anchor: Pos2,
        draft: Mark,
    },
}

struct Tile {
    area: Rect,
    image: TextureHandle,
}

impl Tile {
    fn upload(
        ctx: &Context,
        image: &RgbaImage,
        offset: Pos2,
        smooth: bool,
        opaque: bool,
    ) -> Vec<Self> {
        let limit = ctx.input(|input| input.max_texture_side) as u32;
        let filter = if smooth {
            TextureOptions::LINEAR
        } else {
            TextureOptions::NEAREST
        };
        let mut tiles = Vec::new();
        let (w, h) = image.dimensions();
        for y in (0..h).step_by(limit as usize) {
            for x in (0..w).step_by(limit as usize) {
                let width = (w - x).min(limit);
                let height = (h - y).min(limit);
                let size = [width as usize, height as usize];
                let color =
                    if width == w {
                        let start = y as usize * w as usize * 4;
                        let rgba = &image.as_raw()[start..start + size[0] * size[1] * 4];
                        if opaque {
                            ColorImage::from_rgba_premultiplied(size, rgba)
                        } else {
                            ColorImage::from_rgba_unmultiplied(size, rgba)
                        }
                    } else {
                        // A wide desktop can exceed GL_MAX_TEXTURE_SIZE. Read the
                        // original rows directly into the final texture allocation.
                        let mut pixels = Vec::with_capacity(size[0] * size[1]);
                        let stride = w as usize * 4;
                        let start = y as usize * stride;
                        let rows = &image.as_raw()[start..start + size[1] * stride];
                        let left = x as usize * 4;
                        for row in rows.chunks_exact(stride) {
                            let rgba = row[left..left + size[0] * 4].as_chunks::<4>().0;
                            if opaque {
                                pixels.extend(rgba.iter().map(|&[r, g, b, a]| {
                                    Color32::from_rgba_premultiplied(r, g, b, a)
                                }));
                            } else {
                                pixels.extend(rgba.iter().map(|&[r, g, b, a]| {
                                    Color32::from_rgba_unmultiplied(r, g, b, a)
                                }));
                            }
                        }
                        ColorImage::new(size, pixels)
                    };
                tiles.push(Tile {
                    area: Rect::from_min_size(
                        offset + vec2(x as f32, y as f32),
                        vec2(width as f32, height as f32),
                    ),
                    image: ctx.load_texture("capture-tile", color, filter),
                });
            }
        }
        tiles
    }
    fn paint(&self, painter: &Painter, map: RectTransform) {
        painter.image(
            self.image.id(),
            map.transform_rect(self.area),
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::WHITE,
        );
    }
}

pub(crate) struct Snapshot {
    pub(crate) preview: RgbaImage,
    #[cfg(not(target_os = "linux"))]
    pub(crate) hdr: Option<desktop::HdrImage>,
}

impl Snapshot {
    fn use_hdr(mode: Mode, capture: &ritsukage_settings_core::CaptureSettings) -> bool {
        mode == Mode::Hdr
            || (cfg!(not(target_os = "linux"))
                && capture.color_mode != 0
                && matches!(
                    mode,
                    Mode::Screenshot
                        | Mode::Save
                        | Mode::SaveAs
                        | Mode::Copy
                        | Mode::Pin
                        | Mode::Scroll
                ))
    }
    fn capture(
        target: Target,
        mode: Mode,
        capture: &ritsukage_settings_core::CaptureSettings,
    ) -> Result<Self, String> {
        if Self::use_hdr(mode, capture) {
            #[cfg(target_os = "linux")]
            return Err(tr!(capture_platform_hdr_unsupported).into());
            #[cfg(windows)]
            let image = if mode != Mode::Hdr && capture.color_mode == 2 {
                target.snapshot_hdr_if_available()
            } else {
                target.snapshot_hdr_with_alpha().map(Some)
            };
            #[cfg(target_os = "macos")]
            let image = target.snapshot_hdr_with_alpha().map(Some);
            #[cfg(not(target_os = "linux"))]
            if let Some((hdr, alpha)) = image.map_err(|e| e.to_string())? {
                let mut preview = tone_map::preview(&hdr, capture.tone_map);
                if let Some(alpha) = alpha {
                    for (pixel, a) in preview.pixels_mut().zip(alpha) {
                        pixel[3] = a;
                    }
                }
                return Ok(Self {
                    preview,
                    hdr: Some(hdr),
                });
            }
        }
        Ok(Self {
            preview: target.snapshot().map_err(|e| e.to_string())?,
            #[cfg(not(target_os = "linux"))]
            hdr: None,
        })
    }
}

pub(crate) struct Selection {
    capture: ritsukage_settings_core::CaptureSettings,
    annotation: ritsukage_settings_core::AnnotationSettings,
    pub(super) quick_directory: Option<String>,
    pub(super) translation: ritsukage_settings_core::TranslationSettings,
    key_guard: feedback::KeyGuard,
    focus: feedback::FocusState,
    history_image: Option<usize>,
    cursor_patch: Option<cursor::Patch>,
    history_load: Option<history::Pending>,
    history_restore: Option<history::Restore>,
    #[cfg(not(target_os = "linux"))]
    output_color: Option<u8>,
    decoration_enabled: bool,
    codes: options::CodeDetection,
    pub(super) source: Target,
    return_screen: Option<Target>,
    pick_window: bool,
    mode: Mode,
    save_dir: PathBuf,
    screen: bool,
    monitors: Vec<MonitorInfo>,
    bounds: Rect,
    clip: Rect,
    windows: Vec<snapping::Window>,
    target_title: Option<String>,
    image: RgbaImage,
    #[cfg(not(target_os = "linux"))]
    hdr: Option<desktop::HdrImage>,
    backdrop: Vec<Tile>,
    overlay: Vec<Tile>,
    toolbar_icons: Option<TextureHandle>,
    toolbar_origin: Option<Pos2>,
    selected: Option<Rect>,
    selected_at: Instant,
    ratio: Option<f32>,
    fixed_size: Option<Vec2>,
    outline: shape::Outline,
    drag: Option<Drag>,
    tool: Tool,
    marks: Vec<Mark>,
    focused_mark: Option<usize>,
    dragging_style: bool,
    hide_marks: bool,
    undo: Vec<Change>,
    redo: Vec<Change>,
    line: Option<Mark>,
    input: Option<Mark>,
    editing: Option<usize>,
    styles: ink::Styles,
    snap: bool,
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    controls: bool,
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    ax: snapping::ControlProbe,
    show_bar: bool,
    show_size: bool,
    relative: bool,
    shift_pending: Option<bool>,
    shift_down: Option<Instant>,
    last_wheel: Option<Instant>,
    deferred: Option<(Instant, Action)>,
    save_dialog: Option<SaveDialog>,
    status: String,
    recognition: Option<output::Recognition>,
    pdf: Option<ritsukage_document_output::DocumentOutputOptions>,
    positioned: bool,
    placement_passes: u8,
    scale: f32,
    hover: Option<Pos2>,
    history_index: Option<usize>,
}

enum Change {
    Batch(Vec<Change>),
    Add(usize),
    Remove(usize, Mark),
    Modify(usize, Mark),
    Renumber(Vec<(usize, String)>),
    Clear(Vec<Mark>),
    Restore,
}

impl Selection {
    pub(crate) fn configure(&mut self, settings: &ritsukage_settings_core::Settings) {
        self.capture.clone_from(&settings.capture);
        self.annotation.clone_from(&settings.annotation);
        self.translation.clone_from(&settings.translation);
        self.decoration_enabled = self.capture.keep_decoration;
        self.relative = self.capture.relative_coordinates;
        self.snap = self.capture.detection_mode != 0;
        #[cfg(windows)]
        {
            self.controls = self.capture.detection_mode == 2;
        }
        #[cfg(target_os = "linux")]
        {
            self.controls =
                self.capture.detection_mode == 2 && self.screen && !desktop::portal_session();
        }
        #[cfg(target_os = "macos")]
        {
            self.controls =
                self.capture.detection_mode == 2 && self.screen && desktop::controls_access(false);
        }
    }

    pub(crate) fn is_screenshot(&self) -> bool {
        matches!(self.mode, Mode::Screenshot | Mode::Hdr)
    }

    pub(crate) fn begin_window_pick(&mut self) {
        if self.screen && !self.windows.is_empty() {
            self.selected = None;
            self.pick_window = true;
        }
    }

    /// Direct commands already resolved their source and crop. Preserve both,
    /// without enumerating unrelated windows or freezing the rest of the desktop.
    pub(crate) fn open_direct(
        target: Target,
        mode: Mode,
        save_dir: PathBuf,
        capture: &ritsukage_settings_core::CaptureSettings,
    ) -> Result<Self, String> {
        let snapshot = Snapshot::capture(target, mode, capture)?;
        let image = snapshot.preview;
        let clip = Rect::from_min_size(
            Pos2::ZERO,
            vec2(image.width() as f32, image.height() as f32),
        );
        let monitor = if desktop::portal_session()
            || matches!(mode, Mode::Pin | Mode::Copy | Mode::Save | Mode::SaveAs)
        {
            None
        } else {
            desktop::selection_monitors()
                .ok()
                .and_then(|v| v.into_iter().find(|m| m.primary))
        };
        let (bounds, scale) = monitor.map_or((clip, 1.), |m| (monitor_rect(&m), m.scale_factor));
        let mut selection = Self::frozen(target, mode, save_dir, image, bounds, scale);
        #[cfg(not(target_os = "linux"))]
        {
            selection.hdr = snapshot.hdr;
        }
        selection.selected = Some(clip);
        Ok(selection)
    }

    pub(crate) fn open(
        mut target: Target,
        mode: Mode,
        save_dir: PathBuf,
        capture: &ritsukage_settings_core::CaptureSettings,
    ) -> Result<Self, String> {
        let wayland = desktop::portal_session();
        let monitors = if wayland {
            Vec::new()
        } else {
            desktop::selection_monitors().map_err(|e| e.to_string())?
        };
        let screen = target.window.is_none() && target.control.is_none() && !wayland;
        target.region = None;
        target.desktop_region = None;
        let (bounds, scale) = if wayland {
            target.monitor = None;
            (Rect::NOTHING, 1.)
        } else {
            let primary = monitors
                .iter()
                .find(|m| m.primary)
                .or(monitors.first())
                .ok_or(tr!(no_display_available))?;
            let display = monitors
                .iter()
                .find(|m| Some(m.id) == target.monitor)
                .unwrap_or(primary);
            let bounds = if !screen {
                monitor_rect(primary)
            } else if Snapshot::use_hdr(mode, capture)
                || target.monitor.is_some()
                || monitors.len() == 1
            {
                if Snapshot::use_hdr(mode, capture)
                    && target.monitor.is_some_and(|id| id != display.id)
                {
                    return Err(tr!(display_disconnected).into());
                }
                target.monitor = Some(display.id);
                monitor_rect(display)
            } else {
                let bounds = monitors
                    .iter()
                    .map(monitor_rect)
                    .fold(Rect::NOTHING, Rect::union);
                target.desktop_region = Some(region(bounds));
                bounds
            };
            let scale = if screen && target.monitor.is_some() {
                display.scale_factor
            } else {
                primary.scale_factor
            };
            (bounds, scale)
        };
        let (snapshot, cursor_patch) = cursor::capture(target, screen, bounds, mode, capture)?;
        let image = snapshot.preview;
        let clip = Rect::from_min_size(
            Pos2::ZERO,
            vec2(image.width() as f32, image.height() as f32),
        );
        let bounds = if wayland { clip } else { bounds };
        let mut selection = Self::frozen(target, mode, save_dir, image, bounds, scale);
        selection.cursor_patch = cursor_patch;
        #[cfg(not(target_os = "linux"))]
        {
            selection.hdr = snapshot.hdr;
        }
        if screen {
            selection.windows = snapping::windows(bounds, clip);
            selection.screen = true;
            selection.monitors = monitors;
        } else if !wayland {
            selection.selected = Some(clip);
            if capture.show_information && capture.selection_hints != 2 {
                selection.target_title = target.window.and_then(snapping::source_title);
            }
        }
        Ok(selection)
    }

    fn frozen(
        source: Target,
        mode: Mode,
        save_dir: PathBuf,
        image: RgbaImage,
        bounds: Rect,
        scale: f32,
    ) -> Self {
        let clip = Rect::from_min_size(
            Pos2::ZERO,
            vec2(image.width() as f32, image.height() as f32),
        );
        Self {
            capture: Default::default(),
            annotation: Default::default(),
            quick_directory: None,
            translation: Default::default(),
            key_guard: Default::default(),
            focus: Default::default(),
            history_image: None,
            cursor_patch: None,
            history_load: None,
            history_restore: None,
            #[cfg(not(target_os = "linux"))]
            output_color: None,
            decoration_enabled: false,
            codes: Default::default(),
            source,
            return_screen: None,
            pick_window: false,
            mode,
            save_dir,
            screen: false,
            monitors: Vec::new(),
            bounds,
            clip,
            windows: Vec::new(),
            target_title: None,
            image,
            #[cfg(not(target_os = "linux"))]
            hdr: None,
            backdrop: Vec::new(),
            overlay: Vec::new(),
            toolbar_icons: None,
            toolbar_origin: None,
            selected: None,
            selected_at: Instant::now(),
            ratio: None,
            fixed_size: None,
            outline: shape::Outline::default(),
            drag: None,
            tool: Tool::Move,
            marks: Vec::new(),
            focused_mark: None,
            dragging_style: false,
            hide_marks: false,
            undo: Vec::new(),
            redo: Vec::new(),
            line: None,
            input: None,
            editing: None,
            styles: ink::Styles::default(),
            snap: true,
            #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
            controls: false,
            #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
            ax: Default::default(),
            show_bar: true,
            show_size: false,
            relative: false,
            shift_pending: None,
            shift_down: None,
            last_wheel: None,
            deferred: None,
            save_dialog: None,
            status: String::new(),
            recognition: None,
            pdf: None,
            positioned: false,
            placement_passes: 0,
            scale,
            hover: None,
            history_index: None,
        }
    }

    pub(super) fn prepare_backdrop(&mut self, ctx: &Context) {
        // A fixed save/copy/pin can complete without ever presenting the overlay.
        if !self.mode.auto_publish() || self.selected.is_none() {
            self.upload_backdrop(ctx);
        }
    }

    fn upload_backdrop(&mut self, ctx: &Context) {
        if self.backdrop.is_empty() {
            // Only a live SDR screen snapshot on Windows comes from the
            // opaque DIB. Keep straight alpha for windows, history and HDR.
            let opaque = cfg!(windows)
                && self.screen
                && !Snapshot::use_hdr(self.mode, &self.capture)
                && self.history_image.is_none();
            self.backdrop = Tile::upload(
                ctx,
                &self.image,
                Pos2::ZERO,
                self.capture.smooth_magnifier,
                opaque,
            );
        }
    }

    fn overlay_size(&self) -> Vec2 {
        // Keep a Windows OpenGL surface out of the driver's monitor-sized
        // fullscreen path. The extra transparent row is outside the image.
        let mut extent = self.bounds.size();
        if cfg!(windows) && self.screen {
            extent.y += 1.;
        }
        extent
    }

    #[cfg(windows)]
    fn overlay_adjustment(
        &self,
        viewport: &egui::ViewportInfo,
        ppp: f32,
    ) -> Option<ViewportCommand> {
        let inner = viewport.inner_rect?;
        let offset = self.bounds.min - (inner.min * ppp).round();
        if offset != Vec2::ZERO {
            // Moving across monitors can change the DPI before winit processes
            // the next command. Size the client on the next hidden frame.
            return Some(ViewportCommand::OuterPosition(
                viewport.outer_rect.unwrap_or(inner).min + offset / ppp,
            ));
        }
        let size = self.overlay_size();
        ((inner.size() * ppp).round() != size).then_some(ViewportCommand::InnerSize(size / ppp))
    }

    pub(crate) fn show(&mut self, ctx: &Context) -> Option<Outcome> {
        self.poll_history(ctx);
        let saving = self.save_dialog.is_some();
        if saving {
            match self.poll_save(ctx) {
                Ok(Some(outcome)) => return self.finish(ctx, Some(outcome)),
                Ok(None) if self.save_dialog.is_some() => return None,
                Ok(None) => {}
                Err(error) => self.status = error,
            }
        }
        let portal = desktop::portal_session();
        let local = !self.screen && !portal;
        let id = ViewportId::from_hash_of(("ritsukage-selection", local));
        self.prepare_backdrop(ctx);
        let scale = if cfg!(target_os = "macos") {
            1.
        } else {
            self.scale.max(0.5)
        } * ctx.zoom_factor();
        let placement = if local {
            crate::tool_bounds(
                ctx,
                self.clip.size() / scale,
                vec2(360., 240.).min(self.clip.size() / scale),
            )
        } else {
            Rect::from_min_size(
                (self.bounds.min.to_vec2() / scale).to_pos2(),
                self.overlay_size() / scale,
            )
        };
        let mut builder = ViewportBuilder::default()
            .with_title(tr!(capture_select_area_title))
            // Activate with the first SW_SHOW. A later winit Focus on Windows
            // synthesizes an Alt keypress to force foreground activation.
            .with_active(cfg!(windows))
            .with_visible(false)
            .with_transparent(cfg!(windows) && self.screen)
            .with_decorations(local)
            .with_resizable(false)
            .with_always_on_top()
            .with_taskbar(false)
            .with_clamp_size_to_monitor_size(false)
            .with_position(placement.min)
            .with_inner_size(placement.size());
        if portal {
            builder = builder.with_fullscreen(true);
        }
        let mut result = None;
        crate::show_viewport(ctx, id, builder, |ui, _| {
            if result.is_none() && self.save_dialog.is_none() {
                let first = saving
                    || !self.positioned
                    || self.deferred.is_some()
                    || self.placement_passes != 0;
                // A save dialog can outlive the native viewport. Recheck its
                // replacement without reinitializing the annotation session.
                #[cfg(windows)]
                if first && self.screen {
                    let adjustment =
                        ui.input(|i| self.overlay_adjustment(i.viewport(), i.pixels_per_point));
                    if let Some(command) = adjustment {
                        // Both move and resize can trigger WM_DPICHANGED. If the
                        // desktop rejects the bounds, release the capture task.
                        if self.placement_passes >= 4 {
                            result = Some(Outcome::Cancel);
                            return;
                        }
                        self.placement_passes += 1;
                        ui.ctx().send_viewport_cmd(command);
                        ui.ctx().request_repaint_of(ViewportId::ROOT);
                        return;
                    }
                }
                self.placement_passes = 0;
                result = self.frame(ui);
                if result.is_some() {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false));
                } else if first
                    && self.positioned
                    && self.placement_passes == 0
                    && self.deferred.is_none()
                    && self.save_dialog.is_none()
                {
                    // eframe applies viewport commands after swapping the rendered buffers.
                    ui.ctx().send_viewport_cmd(ViewportCommand::Visible(true));
                    #[cfg(not(windows))]
                    ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
                }
            }
        });
        self.finish(ctx, result)
    }

    fn finish(&self, ctx: &Context, result: Option<Outcome>) -> Option<Outcome> {
        if result.is_some() {
            if !matches!(result, Some(Outcome::Cancel)) {
                self.record_region(ctx);
            }
            ctx.request_repaint();
        }
        result
    }

    /// Desktop rectangle for a CLI reply. Reading it must not change the quick
    /// recorder's source when the user only took a screenshot.
    pub(crate) fn selected_bounds(&self) -> Option<[i32; 4]> {
        if self.history_image.is_some() {
            return None;
        }
        let area = self.selected?;
        let bounds = if self.screen {
            self.bounds
        } else if desktop::portal_session() {
            self.clip
        } else {
            let [x, y, width, height] = self.source.bounds().ok()?;
            Rect::from_min_size(pos2(x as f32, y as f32), vec2(width as f32, height as f32))
        };
        Some(region(
            RectTransform::from_to(self.clip, bounds)
                .transform_rect(area)
                .round(),
        ))
    }

    fn frame(&mut self, ui: &mut Ui) -> Option<Outcome> {
        let ctx = ui.ctx();
        self.key_guard
            .update(ctx, self.capture.blocked_windows_keys, self.positioned);
        if self.focus.cancel(
            ctx,
            self.capture.quit_on_foreign_activation && self.positioned && self.deferred.is_none(),
        ) {
            return Some(Outcome::Cancel);
        }
        crate::input_runtime::remap_current(ctx, crate::Tool::Screenshot);
        if ctx.input(|i| i.viewport().close_requested()) {
            return Some(Outcome::Cancel);
        }
        if !self.positioned {
            self.positioned = true;
            self.configure_styles(ctx);
            if self.history_image.is_none() {
                capture_sound(&self.capture, 1);
            }
            #[cfg(target_os = "linux")]
            if self.screen {
                // The containing monitor is not known until the native window exists.
                let ppp = ctx.pixels_per_point();
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(
                    (self.bounds.min.to_vec2() / ppp).to_pos2(),
                ));
                let size = self.overlay_size();
                if (ctx.content_rect().size() * ppp).round() != size {
                    self.placement_passes = 1;
                    ctx.send_viewport_cmd(ViewportCommand::InnerSize(size / ppp));
                    ctx.request_repaint_of(ViewportId::ROOT);
                }
            }
            if self.selected.is_some()
                && self.mode.auto_publish()
                && self.recognition.is_none()
                && self.deferred.is_none()
            {
                match self.dispatch(ctx, Action::Confirm) {
                    Ok(Some(outcome)) => return Some(outcome),
                    Err(message) => self.status = message,
                    _ => {}
                }
            }
        }
        if let Some((start, action)) = self.deferred {
            #[cfg(windows)]
            if matches!(action, Action::RefreshHold)
                && unsafe {
                    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                        GetAsyncKeyState, VK_LBUTTON,
                    };
                    GetAsyncKeyState(VK_LBUTTON as i32) < 0
                }
            {
                ctx.request_repaint_after_for(Duration::from_millis(16), ViewportId::ROOT);
                return None;
            }
            let wait = Duration::from_millis(if cfg!(windows) { 1 } else { 120 })
                .saturating_sub(start.elapsed());
            if !wait.is_zero() {
                ctx.request_repaint_after_for(wait, ViewportId::ROOT);
                return None;
            }
            self.deferred = None;
            #[cfg(windows)]
            unsafe {
                windows_sys::Win32::Graphics::Dwm::DwmFlush();
            }
            if let Action::SwitchSource(target) = action {
                let restore = self.history_restore.take();
                let source = Self::open(target, self.mode, self.save_dir.clone(), &self.capture)
                    .and_then(|mut replacement| {
                        if restore.is_some_and(|entry| !entry.apply(&mut replacement)) {
                            Err(tr!(capture_history_selection_expired).into())
                        } else {
                            Ok(replacement)
                        }
                    });
                match source {
                    Ok(mut replacement) => {
                        if let Some(id) = target.window {
                            replacement.target_title = replacement
                                .target_title
                                .or_else(|| {
                                    self.windows
                                        .iter()
                                        .find(|w| w.handle == id)
                                        .map(|w| snapping::short_title(&w.title))
                                })
                                .or_else(|| {
                                    self.target_title
                                        .clone()
                                        .filter(|_| self.source.window == Some(id))
                                });
                            replacement.return_screen = self
                                .return_screen
                                .or_else(|| self.screen.then_some(self.source));
                        }
                        replacement.capture = std::mem::take(&mut self.capture);
                        replacement.annotation = std::mem::take(&mut self.annotation);
                        replacement.quick_directory = self.quick_directory.take();
                        replacement.translation = std::mem::take(&mut self.translation);
                        replacement.decoration_enabled = self.decoration_enabled;
                        replacement.relative = self.relative;
                        replacement.snap = self.snap;
                        replacement.ratio = self.ratio;
                        #[cfg(not(target_os = "linux"))]
                        {
                            replacement.output_color = self.output_color;
                        }
                        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
                        {
                            replacement.controls = self.controls;
                        }
                        *self = replacement;
                        ctx.request_repaint_of(ViewportId::ROOT);
                        return None;
                    }
                    Err(err) => self.status = err,
                }
            } else if matches!(
                action,
                Action::SaveAs | Action::Pdf | Action::Print | Action::SaveRecognition
            ) {
                let result = match action {
                    Action::Print => self.print(ctx),
                    Action::SaveRecognition => self.save_recognition(),
                    _ => self.save_as(ctx, matches!(action, Action::Pdf)),
                };
                match result {
                    Ok(Some(outcome)) => return Some(outcome),
                    Ok(None) => {}
                    Err(error) => self.status = error,
                }
            } else {
                match cursor::capture(
                    self.source,
                    self.screen,
                    self.bounds,
                    self.mode,
                    &self.capture,
                ) {
                    Ok((snapshot, patch))
                        if snapshot.preview.dimensions() == self.image.dimensions() =>
                    {
                        self.image = snapshot.preview;
                        self.cursor_patch = patch;
                        self.selected_at = Instant::now();
                        #[cfg(not(target_os = "linux"))]
                        {
                            self.hdr = snapshot.hdr;
                        }
                        self.backdrop.clear();
                        self.overlay.clear();
                        if self.screen {
                            self.windows = snapping::windows(self.bounds, self.clip);
                        } else if self.capture.show_information && self.capture.selection_hints != 2
                        {
                            self.target_title = self.source.window.and_then(snapping::source_title);
                        }
                    }
                    Ok(_) => self.status = tr!(capture_source_resize_reselect).into(),
                    Err(e) => self.status = e.to_string(),
                }
            }
        }

        let viewport = ctx.content_rect();
        let canvas = if self.screen && cfg!(windows) {
            Rect::from_min_size(viewport.min, self.bounds.size() / ctx.pixels_per_point())
        } else if self.screen {
            viewport
        } else {
            let fit = (viewport.width() / self.clip.width())
                .min(viewport.height() / self.clip.height())
                .min(1. / ctx.pixels_per_point());
            Rect::from_center_size(viewport.center(), self.clip.size() * fit)
        };
        let map = RectTransform::from_to(self.clip, canvas);
        let cursor = ctx.pointer_interact_pos();
        if let Some(p) = cursor {
            self.hover = Some(map.inverse().transform_pos_clamped(p).round());
        }
        let p = self.hover.unwrap_or_else(|| self.clip.center());
        let monitor = self.display(self.selected.map_or(p, |r| r.center()));
        let zone = if self.screen {
            map.transform_rect(monitor)
        } else {
            viewport
        };
        let painter = ui.painter();
        if !self.screen {
            painter.rect_filled(viewport, 0., Color32::BLACK);
        }
        self.upload_backdrop(ctx);
        for tile in &self.backdrop {
            tile.paint(painter, map);
        }
        let mut action = None;
        let mut controls = [Rect::NOTHING; 2];
        let mut frame_bar = Rect::NOTHING;
        let mut information = Rect::NOTHING;
        let modal = self.input.is_some() || self.recognition.is_some() || self.pdf.is_some();
        let menu_active = egui::Popup::is_any_open(ctx);
        let mut blocked = modal || menu_active;
        if self.input.is_some() {
            self.text_input(ctx, map);
        } else if self.pdf.is_some() {
            self.pdf_window(ctx, &mut action);
        } else if self.recognition.is_some() {
            if let Some(outcome) = self.ocr_window(ctx, map) {
                return Some(outcome);
            }
        } else {
            if self.show_bar
                && self.drag.is_none()
                && !self.outline.drawing()
                && self.outline.pending.is_none()
                && self.line.is_none()
            {
                let options = self.options(ctx, zone, map, &mut action);
                controls[0] = options;
                blocked |=
                    cursor.is_some_and(|q| options.contains(q)) || egui::Popup::is_any_open(ctx);
            }
            if !menu_active && !ctx.text_edit_focused() && !egui::Popup::is_any_open(ctx) {
                self.display_keys(ctx);
            }
            if self.pick_window {
                if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    return Some(Outcome::Cancel);
                }
                if ctx.input(|i| i.pointer.secondary_clicked()) {
                    self.pick_window = false;
                } else if !blocked
                    && ctx.input(|i| i.pointer.primary_clicked() || i.key_pressed(egui::Key::Enter))
                {
                    if let Some(window) = self.window_at(p) {
                        action = Some(Action::SwitchSource(Target {
                            window: Some(window.handle),
                            cursor: self.source.cursor,
                            ..Default::default()
                        }));
                    } else {
                        self.status = tr!(no_window_to_capture_here).into();
                    }
                }
            } else if self.selected.is_none() && self.outline.active() {
                if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    if let Some(area) = self.outline.cancel_edit() {
                        self.set_area(area);
                    } else if !self.outline.cancel_pending() {
                        return Some(Outcome::Cancel);
                    }
                } else if !blocked {
                    ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
                    self.wheel(ctx, p);
                    let window = self.window_at(p).map(|w| (w.handle, self.snap_rect(p)));
                    if let Some(area) = self.outline.input(
                        ctx,
                        map,
                        self.clip,
                        window,
                        self.capture.polygon_corner_radius,
                    ) {
                        self.set_area(area);
                    } else if !self.outline.active() {
                        self.overlay.clear();
                    }
                }
            } else {
                let previous_tool = self.tool;
                if self.selected.is_some()
                    && self.show_bar
                    && self.drag.is_none()
                    && self.line.is_none()
                {
                    let bar = self.toolbar(ctx, map, zone, &mut action);
                    controls[1] = bar;
                    frame_bar = self.frame_controls(ctx, zone, map, controls, &mut action);
                    information =
                        self.region_edit_bar(ctx, map, zone, [controls[0], bar, frame_bar]);
                    blocked |= cursor.is_some_and(|c| {
                        bar.contains(c) || frame_bar.contains(c) || information.contains(c)
                    }) || egui::Popup::is_any_open(ctx);
                }
                if !menu_active && !ctx.text_edit_focused() && !egui::Popup::is_any_open(ctx) {
                    self.keys(ctx, map, p, blocked, &mut action);
                }
                if self.tool != previous_tool || self.hide_marks {
                    self.focused_mark = None;
                }
                if !ctx.input(|i| i.pointer.primary_down()) {
                    self.dragging_style = false;
                }
                if action.is_none()
                    && (self.drag.is_some()
                        || (!blocked && cursor.is_some_and(|q| canvas.contains(q))))
                {
                    self.pointer(ctx, map, p, &mut action);
                }
            }
        }
        let active = self.active_area(p);
        if let Some(rect) = self.selected.or_else(|| self.outline.editing_area()) {
            if ((!self.hide_marks && self.marks.len() > usize::from(self.moving_mark().is_some()))
                || self.outline.complete())
                && self.overlay.is_empty()
                && !matches!(self.drag, Some(Drag::Select { .. }))
            {
                self.overlay = Tile::upload(
                    ctx,
                    &self.render(ctx, rect, true),
                    rect.min,
                    self.capture.smooth_magnifier,
                    false,
                );
            }
            let crop = painter.with_clip_rect(map.transform_rect(rect));
            for tile in &self.overlay {
                tile.paint(&crop, map);
            }
            if let Some(mark) = self.preview_mark() {
                mark.preview(&crop, map);
            }
            if let Some(line) = &self.line {
                let mut draft = line.clone();
                if line.point_line() {
                    draft.update(p, ctx.input(|i| i.modifiers.shift), self.ink_clip());
                } else {
                    draft.points.push(rect.clamp(p));
                }
                draft.preview(&crop, map);
            }
        }
        let show_lens = !blocked
            && self.capture.selection_hints != 2
            && (self.selected.is_none() || self.tool == Tool::Move)
            && self.focused_mark.is_none()
            && !matches!(self.drag, Some(Drag::Ink(_) | Drag::Adjust { .. }))
            && self.line.is_none();
        let hits = match &self.drag {
            Some(Drag::Select { hits, .. }) => *hits,
            None if !blocked
                && self.hover.is_some()
                && cursor.is_none_or(|q| canvas.contains(q))
                && !self.pick_window
                && self.selected.is_none()
                && !self.outline.active() =>
            {
                self.point_hits(p)
            }
            _ => [None; 2],
        };
        let focus = match self.drag {
            Some(Drag::Select {
                grip: Grip::Move, ..
            }) => p,
            None if self.selected.is_some()
                && !blocked
                && (show_lens || self.capture.guide_cursor && self.auxiliary(ctx)) =>
            {
                self.snap_point(p)
            }
            _ => snapping::aligned_point(p, hits),
        };
        let guides = self.edge_guides(map, ctx.pixels_per_point(), focus, hits);
        let occupied = guides.bounds();
        let caption = self.paint_frame(painter, map, active, controls, guides);
        if !self.outline.complete() {
            self.outline.paint(painter, map, p);
        }
        let mut lens = Rect::NOTHING;
        if show_lens {
            let cursor_zone = if self.screen {
                map.transform_rect(self.display(p))
            } else {
                zone
            };
            lens = self.magnifier(painter, map, focus, cursor_zone, active, occupied);
        }
        let mut shortcuts = Rect::NOTHING;
        if self.capture.selection_hints != 2
            && self.capture.show_shortcut_hints
            && self.drag.is_none()
            && self.line.is_none()
            && self.outline.preview.is_none()
            && !modal
            && !egui::Popup::is_any_open(ctx)
        {
            if self.selected.is_none() && (self.pick_window || self.outline.active()) {
                if self.status.is_empty() && self.capture.selection_hints == 0 {
                    let hint = if self.pick_window {
                        tr!(capture_window_selection_hint)
                    } else {
                        self.outline.hint()
                    };
                    label(
                        painter,
                        zone.center_bottom() - vec2(0., 22.),
                        Align2::CENTER_BOTTOM,
                        zone.width() - 32.,
                        hint,
                    );
                }
            } else {
                shortcuts = self.shortcut_hints(
                    painter,
                    zone,
                    map.transform_pos(p),
                    active.map(|r| map.transform_rect(r)),
                    &[
                        controls[0],
                        controls[1],
                        frame_bar,
                        information,
                        caption,
                        lens,
                        occupied[0],
                        occupied[1],
                    ],
                );
            }
        }
        if self.capture.guide_measurements && self.auxiliary(ctx) {
            if let Some(area) = self.selected {
                self.draw_measurements(
                    painter,
                    map,
                    area,
                    &[
                        controls[0],
                        controls[1],
                        frame_bar,
                        information,
                        caption,
                        lens,
                        shortcuts,
                        occupied[0],
                        occupied[1],
                    ],
                );
            }
        }
        if self.hide_marks && !self.marks.is_empty() {
            label(
                painter,
                zone.center_bottom() - vec2(0., 22.),
                Align2::CENTER_BOTTOM,
                zone.width() - 32.,
                tr!(capture_hidden_annotations_export_warning),
            );
        } else if !self.status.is_empty() {
            label(
                painter,
                zone.center_bottom() - vec2(0., 22.),
                Align2::CENTER_BOTTOM,
                zone.width() - 32.,
                &self.status,
            );
        }
        if matches!(action, Some(Action::RefreshHold)) {
            self.deferred = Some((Instant::now(), Action::RefreshHold));
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            ctx.request_repaint_of(ViewportId::ROOT);
            return None;
        }
        if let Some(action) = action {
            match self.dispatch(ctx, action) {
                Ok(outcome) => return outcome,
                Err(message) => self.status = message,
            }
        }
        None
    }

    fn display(&self, p: Pos2) -> Rect {
        self.display_with_scale(p).0
    }

    fn display_with_scale(&self, p: Pos2) -> (Rect, f32) {
        self.display_at(p).unwrap_or((self.clip, self.scale))
    }

    fn display_at(&self, p: Pos2) -> Option<(Rect, f32)> {
        if self.screen && !self.monitors.is_empty() {
            let local = RectTransform::from_to(self.bounds, self.clip);
            for monitor in &self.monitors {
                let r = local
                    .transform_rect(monitor_rect(monitor))
                    .round()
                    .intersect(self.clip);
                if r.is_positive() && snapping::contains_pixel(r, p) {
                    return Some((r, monitor.scale_factor));
                }
            }
            None
        } else {
            snapping::contains_pixel(self.clip, p).then_some((self.clip, self.scale))
        }
    }

    fn render(&self, ctx: &Context, area: Rect, preview: bool) -> RgbaImage {
        let marks: &[Mark] = if self.hide_marks { &[] } else { &self.marks };
        let omit = if preview { self.moving_mark() } else { None };
        let mut image = ink::render_marks(ctx, &self.image, area, marks, omit);
        self.outline.mask(
            &mut image,
            preview,
            self.capture.polygon_corner_radius as f32,
        );
        image
    }

    fn set_area(&mut self, r: Rect) {
        if r.is_positive() && self.selected != Some(r) {
            self.focused_mark = None;
            self.selected = Some(r);
            self.selected_at = Instant::now();
            self.overlay.clear();
        }
    }

    fn reset(&mut self) {
        self.selected = None;
        self.clear_target();
        self.toolbar_origin = None;
        self.outline.reset();
        self.line = None;
        self.focused_mark = None;
        self.dragging_style = false;
        self.marks.clear();
        self.hide_marks = false;
        self.overlay.clear();
        self.undo.clear();
        self.redo.clear();
        self.drag = None;
        self.tool = Tool::Move;
        self.status.clear();
    }

    fn add(&mut self, mark: Mark) {
        self.hide_marks = false;
        self.focused_mark = self.can_edit(&mark).then_some(self.marks.len());
        self.undo.push(Change::Add(self.marks.len()));
        self.marks.push(mark);
        self.redo.clear();
        self.overlay.clear();
    }

    fn modify(&mut self, index: usize, replacement: Mark) {
        let undo = self.change(Change::Modify(index, replacement));
        self.focused_mark = Some(index);
        self.undo.push(undo);
        self.redo.clear();
    }

    fn change(&mut self, change: Change) -> Change {
        self.focused_mark = None;
        self.dragging_style = false;
        self.hide_marks = false;
        self.overlay.clear();
        match change {
            Change::Batch(changes) => Change::Batch(
                changes
                    .into_iter()
                    .rev()
                    .map(|change| self.change(change))
                    .collect(),
            ),
            Change::Add(index) => Change::Remove(index, self.marks.remove(index)),
            Change::Modify(index, mark) => {
                Change::Modify(index, std::mem::replace(&mut self.marks[index], mark))
            }
            Change::Renumber(mut labels) => {
                for (index, text) in &mut labels {
                    std::mem::swap(&mut self.marks[*index].text, text);
                }
                Change::Renumber(labels)
            }
            Change::Remove(index, mark) => {
                self.marks.insert(index, mark);
                Change::Add(index)
            }
            Change::Clear(marks) => {
                self.marks = marks;
                Change::Restore
            }
            Change::Restore => Change::Clear(std::mem::take(&mut self.marks)),
        }
    }
    fn undo(&mut self) {
        if let Some(change) = self.undo.pop() {
            let inverse = self.change(change);
            self.redo.push(inverse);
        }
    }
    fn redo(&mut self) {
        if let Some(change) = self.redo.pop() {
            let inverse = self.change(change);
            self.undo.push(inverse);
        }
    }
    fn mark(&self, p: Pos2) -> Mark {
        let style = self.styles[self.tool];
        Mark {
            options: ink::MarkOptions::from(&self.annotation),
            tool: self.tool,
            points: vec![p],
            width: style.width,
            color: style.color,
            fill: style.fill,
            text: String::new(),
        }
    }
}

fn label(painter: &Painter, pos: Pos2, align: Align2, wrap_width: f32, text: &str) {
    let galley = painter.layout(
        text.to_owned(),
        FontId::proportional(13.),
        Color32::WHITE,
        wrap_width.max(1.),
    );
    let rect = align.anchor_size(pos, galley.size());
    painter.rect_filled(
        rect.expand2(vec2(8., 5.)),
        5.,
        Color32::from_black_alpha(206),
    );
    painter.galley(rect.min, galley, Color32::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers, PointerButton, RawInput};

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }
    fn hotkey(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            modifiers,
            repeat: false,
        }
    }
    fn frame(ctx: &Context, selection: &mut Selection, events: Vec<Event>) -> Option<Outcome> {
        let mut outcome = None;
        let input = RawInput {
            events,
            screen_rect: Some(selection.clip),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            if outcome.is_none() {
                outcome = selection.frame(ui);
            }
        });
        output.textures_delta.clear();
        outcome
    }

    #[cfg(windows)]
    #[test]
    fn restored_overlay_uses_the_new_monitor_dpi_after_moving() {
        let bounds = Rect::from_min_size(pos2(-3072., -120.), vec2(6912., 2160.));
        let mut selection = Selection::frozen(
            Target::default(),
            Mode::Screenshot,
            PathBuf::new(),
            RgbaImage::new(0, 0),
            bounds,
            1.5,
        );
        selection.screen = true;
        selection.positioned = true;
        let mut viewport = egui::ViewportInfo {
            inner_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(4608., 1440.))),
            ..Default::default()
        };
        assert_eq!(
            selection.overlay_adjustment(&viewport, 1.5),
            Some(ViewportCommand::OuterPosition(pos2(-2048., -80.)))
        );
        let origin = pos2(-1536., -60.);
        viewport.inner_rect = Some(Rect::from_min_size(origin, vec2(4608., 1440.)));
        let size = vec2(3456., 1080.5);
        assert_eq!(
            selection.overlay_adjustment(&viewport, 2.),
            Some(ViewportCommand::InnerSize(size))
        );
        viewport.inner_rect = Some(Rect::from_min_size(origin, size));
        assert_eq!(selection.overlay_adjustment(&viewport, 2.), None);
    }

    #[test]
    fn edge_snapping_and_two_click_lines() {
        let ctx = Context::default();
        let image = RgbaImage::from_fn(320, 240, |x, y| {
            let level = if x >= 40 && y >= 45 { 255 } else { 0 };
            image::Rgba([level, level, level, 255])
        });
        let mut s = Selection::frozen(
            Target::default(),
            Mode::Screenshot,
            PathBuf::new(),
            image,
            Rect::from_min_size(Pos2::ZERO, vec2(320., 240.)),
            1.,
        );
        s.positioned = true;
        s.show_bar = false;
        let p = pos2(37., 41.);
        assert_eq!(s.snap_point(p), pos2(40., 45.));
        assert_eq!(s.point_hits(pos2(40., 45.)), [Some(40.), Some(45.)]);
        let base = Rect::from_min_max(pos2(20., 25.), pos2(150., 155.));
        let (moved, hits) = s.snap_drag(Grip::Move, base, base.center(), vec2(17., 16.));
        assert_eq!((moved.min, moved.size()), (pos2(40., 45.), base.size()));
        assert_eq!(hits, [Some(40.), Some(45.)]);
        let (sized, hits) = s.snap_drag(Grip::W, base, pos2(14., 90.), vec2(17., 13.));
        assert_eq!((sized.min, sized.max), (pos2(40., 25.), base.max));
        assert_eq!(hits, [Some(40.), None]);
        s.ratio = Some(1.);
        let (square, hits) = s.snap_drag(Grip::New, Rect::NOTHING, pos2(10., 10.), vec2(27., 31.));
        assert_eq!((square.max, hits), (pos2(45., 45.), [None, Some(45.)]));
        s.ratio = None;
        frame(
            &ctx,
            &mut s,
            vec![
                hotkey(Key::F1, Modifiers::NONE),
                hotkey(Key::Tab, Modifiers::SHIFT),
                hotkey(Key::P, Modifiers::NONE),
            ],
        );
        assert_eq!(s.snap_point(p), p);
        assert!(s.snap);
        let mut saved = Default::default();
        assert!(s.update_frame_settings(&mut saved));
        assert_eq!((saved.selection_hints, saved.snapping_mode), (1, 0));
        assert!(saved.relative_coordinates);
        s.capture.snapping_mode = 1;
        assert_eq!(s.snap_point(p), pos2(37., 45.));
        s.capture.snapping_mode = 2;
        assert_eq!(s.snap_point(p), pos2(40., 41.));
        s.set_area(s.clip);
        let end = pos2(190., 104.);
        for tool in [Tool::Arrow, Tool::Line, Tool::Marker] {
            s.tool = tool;
            frame(
                &ctx,
                &mut s,
                vec![Event::PointerMoved(p), button(p, true), button(p, false)],
            );
            frame(&ctx, &mut s, vec![Event::PointerMoved(end)]);
            assert!(s.line.is_some() && s.marks.is_empty());
            frame(&ctx, &mut s, vec![button(end, true), button(end, false)]);
            assert!(s.line.is_none());
            assert_eq!(s.marks[0].points, [p, end]);
            s.undo();
        }
    }

    #[test]
    fn drag_draw_undo_and_publish_frozen_pixels() {
        let directory = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let image = RgbaImage::from_pixel(800, 500, image::Rgba([10, 20, 30, 255]));
        let bounds = Rect::from_min_size(pos2(-400., -100.), vec2(800., 500.));
        let mut selection = Selection::frozen(
            Target::default(),
            Mode::Screenshot,
            directory.path().to_owned(),
            image,
            bounds,
            1.,
        );
        selection.screen = true;
        selection.positioned = true;
        frame(&ctx, &mut selection, vec![]);
        let a = pos2(200., 180.);
        let b = pos2(344., 276.);
        let candidate = selection.active_area(a);
        frame(
            &ctx,
            &mut selection,
            vec![Event::PointerMoved(a), button(a, true)],
        );
        assert_eq!(selection.active_area(a), candidate);
        frame(
            &ctx,
            &mut selection,
            vec![Event::PointerMoved(b), button(b, false)],
        );
        assert_eq!(selection.selected_bounds(), Some([-200, 80, 144, 96]));
        frame(
            &ctx,
            &mut selection,
            vec![hotkey(Key::Num5, Modifiers::SHIFT)],
        );
        let from = a + vec2(5., 30.);
        let end = a + vec2(98., 30.);
        frame(
            &ctx,
            &mut selection,
            vec![Event::PointerMoved(from), button(from, true)],
        );
        frame(
            &ctx,
            &mut selection,
            vec![Event::PointerMoved(end), button(end, false)],
        );
        assert_eq!(selection.marks.len(), 1);
        selection.undo();
        assert!(selection.marks.is_empty());
        selection.redo();

        selection.tool = Tool::Rectangle;
        let corner = a + vec2(36., 56.);
        let mut rect = selection.mark(corner);
        rect.points.push(corner + vec2(66., 20.));
        selection.add(rect);
        frame(
            &ctx,
            &mut selection,
            vec![hotkey(Key::Escape, Modifiers::NONE)],
        );
        assert!(selection.focused_mark.is_none());
        let edge = corner + vec2(33., 0.);
        frame(
            &ctx,
            &mut selection,
            vec![Event::PointerMoved(edge), button(edge, true)],
        );
        frame(&ctx, &mut selection, vec![button(edge, false)]);
        assert_eq!(selection.focused_mark, Some(1));
        frame(
            &ctx,
            &mut selection,
            vec![hotkey(Key::ArrowRight, Modifiers::NONE)],
        );
        assert_eq!(selection.marks[1].points[0], corner + Vec2::X);
        frame(
            &ctx,
            &mut selection,
            vec![hotkey(Key::Delete, Modifiers::NONE)],
        );
        assert_eq!(selection.selected_bounds(), Some([-200, 80, 144, 96]));
        assert_eq!(selection.marks.len(), 1);
        selection.undo();
        assert_eq!(selection.marks[1].points[0], corner + Vec2::X);
        selection.redo();
        let Some(Outcome::Saved(path)) = selection.dispatch(&ctx, Action::Save).unwrap() else {
            panic!("screenshot was not saved");
        };
        let file = image::open(path).unwrap().into_rgba8();
        assert_eq!(file.dimensions(), (144, 96));
        assert_eq!(file.get_pixel(20, 30).0, [255, 15, 0, 255]);
        assert_eq!(file.get_pixel(20, 42).0, [10, 20, 30, 255]);
    }
}
