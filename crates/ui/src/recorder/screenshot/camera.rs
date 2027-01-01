use super::{scale, CaptureApp, State};
use egui::{
    pos2, vec2, Context, Pos2, Rect, Sense, TextureHandle, TextureOptions, ViewportBuilder,
    ViewportCommand, ViewportId,
};
use ritsukage_camera::{CameraOptions, CameraSlot, Preview, PreviewFrame};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(in crate::recorder) struct CameraPreview {
    streams: Preview,
    views: [View; 2],
    last: CameraOptions,
    output: Option<(Rect, bool, [u32; 2])>,
}

#[derive(Default)]
struct View {
    frame: PreviewFrame,
    texture: Option<TextureHandle>,
    uploaded: Option<Instant>,
    drag: Option<(Pos2, bool, [u32; 2], [i32; 2])>,
    #[cfg(windows)]
    excluded: bool,
}

impl CameraPreview {
    pub(super) fn options(&self, camera: &CameraOptions) -> CameraOptions {
        if !self.last.enabled {
            return CameraOptions::default();
        }
        let mut options = camera.clone();
        options.preview = self.streams.link();
        options
    }
}

impl CaptureApp {
    pub(super) fn update_camera_preview(
        &mut self,
        ctx: &Context,
        region: Option<Rect>,
        available: bool,
        state: &mut State,
    ) {
        let target = self.recording_target();
        let video = self.screenshot_video();
        let camera = &mut self.recorder.screenshot.camera;
        let preview = &mut self.recorder.devices.preview;
        if !camera.enabled || !available || camera.validate().is_err() {
            if preview.last.enabled {
                *preview = CameraPreview::default();
                if let Some(job) = self.tasks.interactive() {
                    job.set_camera(&CameraOptions::default());
                }
            }
            return;
        }
        let Some(region) = region.filter(|r| r.is_positive()) else {
            return;
        };
        if preview.last != *camera {
            if let Err(error) = preview.streams.configure(camera) {
                camera.enabled = false;
                state.notice = Some((error.to_string(), Instant::now()));
                ctx.request_repaint();
                return;
            }
            for (i, view) in preview.views.iter_mut().enumerate() {
                if preview.last.slots[i].device_id != camera.slots[i].device_id {
                    *view = View::default();
                }
            }
        }
        let previous_size = preview.output.map(|(_, _, size)| size);
        let size = match preview.output {
            Some((r, v, size)) if r == region && v == video => size,
            _ => {
                let dpi = &self.settings.storage.dpi;
                let density = if dpi.screenshot_recording.unwrap_or(dpi.logical_pixels) {
                    dpi.scale_for(
                        dpi.screenshot_recording,
                        super::super::recording_display_scale(target),
                    )
                } else {
                    1.
                };
                let width = region.width() as u32;
                let height = region.height() as u32;
                let size = ritsukage_recording::preview_size(width, height, density, video)
                    .unwrap_or([width, height]);
                preview.output = Some((region, video, size));
                size
            }
        };
        let protected =
            target.window.is_some() || target.control.is_some() || cfg!(target_os = "macos");
        let allow =
            !ritsukage_desktop::portal_session() && (!self.recording || protected || cfg!(windows));
        if allow {
            for (index, view) in preview.views.iter_mut().enumerate() {
                let slot = &mut camera.slots[index];
                if slot.device_id.is_none() {
                    continue;
                }
                if previous_size != Some(size)
                    || preview.last.slots[index] != *slot
                    || view
                        .uploaded
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(33))
                    || view.drag.is_some()
                {
                    match preview.streams.render(index, slot, size, &mut view.frame) {
                        Ok(true) => view.upload(ctx),
                        Ok(false) => {}
                        Err(error) => {
                            camera.enabled = false;
                            state.notice = Some((error.to_string(), Instant::now()));
                            ctx.request_repaint();
                            break;
                        }
                    }
                }
                view.show(ctx, index, slot, region, size, self.recording && !protected);
            }
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        if preview.last != *camera {
            preview.last = camera.clone();
            if let Some(job) = self.tasks.interactive() {
                job.set_camera(&preview.options(camera));
            }
        }
        if !camera.enabled {
            *preview = Default::default();
        }
    }
}

impl View {
    fn upload(&mut self, ctx: &Context) {
        self.uploaded = Some(Instant::now());
        let [_, _, w, h] = self.frame.bounds;
        let image =
            egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &self.frame.rgba);
        if let Some(texture) = &mut self.texture {
            texture.set(image, TextureOptions::LINEAR);
        } else {
            self.texture = Some(ctx.load_texture("camera-preview", image, TextureOptions::LINEAR));
        }
    }

    fn show(
        &mut self,
        ctx: &Context,
        index: usize,
        slot: &mut CameraSlot,
        region: Rect,
        size: [u32; 2],
        require_exclusion: bool,
    ) {
        let Some(texture) = &self.texture else { return };
        let ratio = region.size() / vec2(size[0] as f32, size[1] as f32);
        let [x, y, w, h] = self.frame.bounds;
        let origin = region.min + vec2(x as f32, y as f32) * ratio;
        let extent = vec2(w as f32, h as f32) * ratio;
        let title = tr!(recorder_camera_preview, index + 1);
        let builder = ViewportBuilder::default()
            .with_title(&title)
            .with_active(false)
            .with_taskbar(false)
            .with_decorations(false)
            .with_resizable(false)
            .with_has_shadow(false)
            .with_always_on_top()
            .with_transparent(true)
            .with_position(origin / scale(ctx))
            .with_inner_size(extent / scale(ctx));
        crate::show_viewport(
            ctx,
            ViewportId::from_hash_of(("camera-preview", index)),
            builder,
            |ui, _| {
                let ctx = ui.ctx();
                #[cfg(windows)]
                {
                    if ctx.cumulative_frame_nr() == 0 || !self.excluded {
                        self.excluded = exclude(&title);
                    }
                    if require_exclusion && !self.excluded {
                        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                        return;
                    }
                }
                #[cfg(not(windows))]
                if require_exclusion {
                    return;
                }
                let ppp = scale(ctx);
                let rect = ui.max_rect();
                if ctx
                    .input(|i| i.viewport().outer_rect)
                    .is_none_or(|r| r.min.distance(origin / ppp) > 0.75)
                {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(origin / ppp));
                }
                if (rect.size() - extent / ppp).length() > 0.75 {
                    ctx.send_viewport_cmd(ViewportCommand::InnerSize(extent / ppp));
                }
                ui.painter().image(
                    texture.id(),
                    rect,
                    Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                    egui::Color32::WHITE,
                );
                let hit = ui
                    .interact(rect, ui.scope_id().with("move-camera"), Sense::drag())
                    .on_hover_cursor(egui::CursorIcon::Move);
                if hit.is_pointer_button_down_on() || hit.dragged() {
                    let Ok((px, py)) = ritsukage_desktop::cursor_position() else {
                        return;
                    };
                    let pointer = pos2(px as f32, py as f32);
                    let (start, pan, position, offset) = *self.drag.get_or_insert_with(|| {
                        (pointer, ctx.input(|i| i.modifiers.shift), [x, y], slot.pan)
                    });
                    let delta = ((pointer - start) / ratio).round();
                    if delta != egui::Vec2::ZERO || hit.dragged() {
                        if pan {
                            slot.pan = [
                                offset[0].saturating_sub(delta.x as i32),
                                offset[1].saturating_sub(delta.y as i32),
                            ];
                        } else {
                            slot.position = Some([
                                ((position[0] as f32 + delta.x) as u32).min(size[0] - w),
                                ((position[1] as f32 + delta.y) as u32).min(size[1] - h),
                            ]);
                        }
                        ctx.request_repaint_of(ViewportId::ROOT);
                    }
                } else {
                    self.drag = None;
                }
            },
        );
    }
}

#[cfg(windows)]
fn exclude(title: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetWindowThreadProcessId, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
    };
    let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        let mut pid = 0;
        !hwnd.is_null()
            && GetWindowThreadProcessId(hwnd, &mut pid) != 0
            && pid == std::process::id()
            && SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0
    }
}
