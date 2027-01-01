use super::{AnimationDocument, Icon};
use egui::{
    pos2, scroll_area::ScrollSource, vec2, Align2, Color32, ColorImage, FontId, Pos2, Rect,
    ScrollArea, Sense, TextureHandle, TextureOptions, Ui,
};
use ritsukage_animation_editor::{CachedPixels, PixelSource};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{mpsc, Arc, OnceLock, Weak},
    time::{Duration, Instant},
};

const STEP: f32 = 108.;
pub(super) const STRIP_HEIGHT: f32 = 100.;

pub(super) struct Timeline {
    pub current: usize,
    pub selected: BTreeSet<usize>,
    anchor: usize,
    deadline: Option<Instant>,
    pub speed: f32,
    pub repeat: bool,
    pub skip_late: bool,
    pub scale_percent: u32,
    pub shift_ms: i32,
    pub jump: bool,
    pub import_paths: Option<Vec<std::path::PathBuf>>,
    pub has_still: bool,
    times_revision: Option<u64>,
    offsets: Vec<u64>,
    follow: bool,
    scroll_x: f32,
    strip_rect: Rect,
    thumbnails: HashMap<usize, Thumbnail>,
    loader: Option<mpsc::Sender<ThumbnailRequest>>,
}
type ThumbnailResult = OnceLock<Result<TextureHandle, String>>;

struct Thumbnail {
    source: Weak<CachedPixels>,
    result: Arc<ThumbnailResult>,
}

struct ThumbnailRequest {
    source: Weak<CachedPixels>,
    result: Weak<ThumbnailResult>,
    width: u32,
    height: u32,
}

// One reader per open timeline. Expired requests do not pin frame buffers.
fn thumbnail_loader(ui: &Ui) -> mpsc::Sender<ThumbnailRequest> {
    let ctx = ui.ctx().clone();
    let viewport = ctx.viewport_id();
    let (tx, rx) = mpsc::channel::<ThumbnailRequest>();
    std::thread::spawn(move || {
        for job in rx {
            let Some(result) = job.result.upgrade() else {
                continue;
            };
            let Some(frame) = job.source.upgrade() else {
                continue;
            };
            let thumbnail = frame
                .read()
                .map(|pixels| {
                    let image = sample(&pixels, job.width, job.height, 96, 54);
                    ctx.load_texture("animation-thumbnail", image, TextureOptions::LINEAR)
                })
                .map_err(super::message);
            let _ = result.set(thumbnail);
            ctx.request_repaint_of(viewport);
        }
    });
    tx
}

struct DragFrame(usize);
pub(super) enum Action {
    Edit(Icon),
    Move { from: usize, to: usize },
    Timing,
    DeleteBefore,
    DeleteAfter,
    Reverse,
}
impl Default for Timeline {
    fn default() -> Self {
        Self {
            current: 0,
            selected: BTreeSet::from([0]),
            anchor: 0,
            deadline: None,
            speed: 1.,
            repeat: true,
            skip_late: true,
            scale_percent: 100,
            shift_ms: 10,
            jump: false,
            import_paths: None,
            has_still: false,
            times_revision: None,
            offsets: Vec::new(),
            follow: true,
            scroll_x: 0.,
            strip_rect: Rect::NOTHING,
            thumbnails: HashMap::new(),
            loader: None,
        }
    }
}
impl Timeline {
    pub fn drop_on_strip(&self, ui: &Ui) -> bool {
        // OLE can hold pointer capture while the cursor moves across the window.
        #[cfg(windows)]
        if let (Ok((x, y)), Some(view)) = (
            ritsukage_desktop::cursor_position(),
            ui.input(|i| i.viewport().inner_rect),
        ) {
            let point = pos2(x as f32, y as f32) / ui.ctx().pixels_per_point();
            return self.strip_rect.contains(point - view.min.to_vec2());
        }
        ui.rect_contains_pointer(self.strip_rect)
    }
    pub fn select(&mut self, index: usize) {
        self.stop();
        self.show_frame(index);
    }
    fn show_frame(&mut self, index: usize) {
        self.current = index;
        self.anchor = index;
        self.selected.clear();
        self.selected.insert(index);
        self.follow = true;
    }
    pub fn click(&mut self, index: usize, shift: bool, command: bool) {
        self.stop();
        if shift {
            if !command {
                self.selected.clear();
            }
            self.selected
                .extend(self.anchor.min(index)..=self.anchor.max(index));
            self.current = index;
        } else if command {
            if !self.selected.insert(index) && self.selected.len() > 1 {
                self.selected.remove(&index);
                if self.current == index {
                    self.current = *self
                        .selected
                        .range(index..)
                        .next()
                        .or_else(|| self.selected.last())
                        .unwrap();
                }
            } else {
                self.current = index;
            }
            self.anchor = self.current;
        } else {
            self.show_frame(index);
        }
        self.follow = self.current == index;
    }
    pub fn set_selection(&mut self, indices: impl IntoIterator<Item = usize>) {
        self.selected = indices.into_iter().collect();
        self.set_primary(*self.selected.first().unwrap());
    }
    pub fn select_all(&mut self, count: usize) {
        self.selected = (0..count).collect();
        self.set_primary(self.current);
    }
    pub fn set_primary(&mut self, current: usize) {
        self.current = current;
        self.anchor = current;
        self.follow = true;
        self.deadline = None;
    }
    pub fn stop(&mut self) {
        self.deadline = None;
    }
    pub fn playing(&self) -> bool {
        self.deadline.is_some()
    }
    pub fn reschedule(&mut self, doc: &AnimationDocument) {
        if self.playing() {
            self.deadline = Some(Instant::now() + self.delay(doc, self.current));
        }
    }
    pub fn refresh_times(&mut self, doc: &AnimationDocument) {
        if self.times_revision == Some(doc.revision()) {
            return;
        }
        self.times_revision = Some(doc.revision());
        self.offsets.clear();
        self.has_still = false;
        let mut ms: u64 = 0;
        for frame in &doc.frames {
            self.offsets.push(ms);
            self.has_still |= frame.hold;
            ms = ms.saturating_add(frame.delay_ms);
        }
        self.offsets.push(ms);
    }
    pub fn elapsed(&self) -> u64 {
        self.offsets[self.current]
    }
    pub fn duration(&self) -> u64 {
        *self.offsets.last().unwrap()
    }
    fn delay(&self, doc: &AnimationDocument, index: usize) -> Duration {
        Duration::from_millis(doc.frames[index].delay_ms).div_f32(self.speed)
    }
    pub fn toggle(&mut self, doc: &AnimationDocument) {
        if self.deadline.take().is_none() && doc.frames.len() > 1 {
            if !self.repeat && self.current + 1 == doc.frames.len() {
                self.select(0);
            } else {
                self.show_frame(self.current);
            }
            self.deadline = Some(Instant::now() + self.delay(doc, self.current));
        }
    }
    pub fn advance(&mut self, ui: &Ui, doc: &AnimationDocument) {
        if self.deadline.is_none() {
            return;
        }
        // Freeze the frame under the pointer on press, before the playback
        // clock can move the strip between pointer-down and click/drag.
        if ui.rect_contains_pointer(self.strip_rect)
            && ui.input(|i| i.pointer.any_pressed() || i.smooth_scroll_delta() != egui::Vec2::ZERO)
        {
            self.stop();
            self.follow = false;
            return;
        }
        let now = Instant::now();
        self.tick(doc, now);
        if let Some(next) = self.deadline {
            ui.ctx()
                .request_repaint_after(next.saturating_duration_since(now));
        }
    }
    fn tick(&mut self, doc: &AnimationDocument, now: Instant) {
        let Some(mut next) = self.deadline else {
            return;
        };
        if now >= next {
            let mut frame = self.current;
            for _ in 0..doc.frames.len() {
                if next > now {
                    break;
                }
                frame += 1;
                if frame == doc.frames.len() {
                    if !self.repeat {
                        self.stop();
                        self.show_frame(frame - 1);
                        return;
                    }
                    frame = 0;
                }
                if !self.skip_late {
                    next = now + self.delay(doc, frame);
                    break;
                }
                next += self.delay(doc, frame);
            }
            if frame != self.current {
                if frame < self.current {
                    self.scroll_x = 0.;
                }
                self.show_frame(frame);
            }
            if next <= now {
                next = now + self.delay(doc, frame);
            }
            self.deadline = Some(next);
        }
    }
    pub fn navigate(&mut self, icon: Icon, doc: &AnimationDocument) {
        let last = doc.frames.len() - 1;
        match icon {
            Icon::First => self.select(0),
            Icon::Previous => self.select(self.current.saturating_sub(1)),
            Icon::Next => self.select((self.current + 1).min(last)),
            Icon::Last => self.select(last),
            Icon::Play | Icon::Pause => self.toggle(doc),
            _ => unreachable!(),
        }
    }

    pub fn navigation(&self, count: usize) -> [(Icon, &'static str, bool); 5] {
        let before = self.current > 0;
        let after = self.current + 1 < count;
        [
            (Icon::First, tr!(first), before),
            (Icon::Previous, tr!(previous_frame_short), before),
            if self.playing() {
                (Icon::Pause, tr!(pause), true)
            } else {
                (Icon::Play, tr!(play), count > 1)
            },
            (Icon::Next, tr!(next_frame_short), after),
            (Icon::Last, tr!(last), after),
        ]
    }
    pub fn strip(
        &mut self,
        ui: &mut Ui,
        doc: &AnimationDocument,
    ) -> Result<Option<Action>, String> {
        let mut action = None;
        let width = ui.available_width();
        let height = ui.available_height();
        let frame_height = height - 13.;
        let reveal =
            (std::mem::take(&mut self.follow) || self.deadline.is_some()).then_some(self.current);
        let offset = strip_offset(self.scroll_x, width, doc.frames.len(), reveal);
        if ui.spacing().scroll.kinetic.rubber_band {
            ui.spacing_mut().scroll.kinetic.rubber_band = false;
        }
        let area = ScrollArea::horizontal()
            .id_salt("animation-frame-strip")
            .max_height(height)
            .min_scrolled_width(0.)
            .content_margin(0)
            .animated(false)
            .scroll_source(ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL)
            .horizontal_scroll_offset(offset)
            .auto_shrink([false, false]);
        let strip = area.show_viewport(ui, |ui, view| -> Result<(), String> {
            ui.set_min_size(vec2(doc.frames.len() as f32 * STEP, frame_height + 2.));
            let origin = ui.min_rect().min;
            let start = (view.left() / STEP).floor() as usize;
            let end = ((view.right() / STEP).ceil() as usize).min(doc.frames.len());
            // Keep the first viewport warm for an immediate wrap from the last frame.
            let first_page = ((view.width() / STEP).ceil() as usize).min(doc.frames.len());
            self.thumbnails
                .retain(|idx, _| *idx < first_page || (start..end).contains(idx));
            for idx in start..end {
                let frame = &doc.frames[idx];
                let slot = Rect::from_min_size(
                    origin + vec2(idx as f32 * STEP, 0.),
                    vec2(STEP, frame_height),
                );
                let rect = Rect::from_min_max(slot.min, slot.max - vec2(5., 0.));
                let response = ui.interact(slot, ui.scope_id().with(idx), Sense::click_and_drag());
                if response.clicked() {
                    let m = ui.input(|i| i.modifiers);
                    self.click(idx, m.shift, m.command);
                }
                if response.double_clicked() {
                    action = Some(Action::Timing);
                }
                if response.secondary_clicked() {
                    self.stop();
                    if !self.selected.contains(&idx) {
                        self.select(idx);
                        self.follow = false;
                    }
                }
                if response.drag_started_by(egui::PointerButton::Primary) {
                    self.stop();
                    self.follow = false;
                    response.dnd_set_drag_payload(DragFrame(idx));
                }
                if ui.is_enabled() {
                    if let Some(from) = response
                        .dnd_release_payload::<DragFrame>()
                        .filter(|f| f.0 != idx)
                    {
                        self.stop();
                        action = Some(Action::Move {
                            from: from.0,
                            to: idx,
                        });
                    }
                    response.context_menu(|ui| {
                        let count = doc.frames.len();
                        let last = count - 1;
                        let item = |ui: &mut Ui, icon: Icon, text: &str, keys: &str, enabled| {
                            let button = egui::Button::image_and_text(icon.image(ui, 16.), text)
                                .image_tint_follows_text_color(true)
                                .shortcut_text(keys);
                            let clicked = ui.add_enabled(enabled, button).clicked();
                            if clicked {
                                ui.close();
                            }
                            clicked
                        };
                        if item(ui, Icon::Select, tr!(select_all_frames), "Ctrl+A", true) {
                            self.select_all(count);
                        }
                        if item(
                            ui,
                            Icon::First,
                            tr!(extend_to_first_frame),
                            "Shift+Home",
                            true,
                        ) {
                            self.click(0, true, false);
                        }
                        if item(ui, Icon::Last, tr!(extend_to_last_frame), "Shift+End", true) {
                            self.click(last, true, false);
                        }
                        ui.separator();
                        for (icon, label, keys, enabled) in [
                            (Icon::Undo, tr!(undo), "Ctrl+Z", doc.can_undo()),
                            (Icon::Redo, tr!(redo), "Ctrl+Y", doc.can_redo()),
                            (Icon::Blank, tr!(add_blank_frame), "", true),
                            (Icon::Import, tr!(import_frames), "Ctrl+I", true),
                            (Icon::Duplicate, tr!(duplicate), "Ctrl+D", true),
                            (
                                Icon::Delete,
                                tr!(delete_frame),
                                "Delete",
                                self.selected.len() < count,
                            ),
                        ] {
                            if icon == Icon::Blank {
                                ui.separator();
                            }
                            if item(ui, icon, label, keys, enabled) {
                                action = Some(Action::Edit(icon));
                            }
                        }
                        if item(ui, Icon::First, tr!(delete_before), "", self.current > 0) {
                            action = Some(Action::DeleteBefore);
                        }
                        if item(ui, Icon::Last, tr!(delete_after), "", self.current < last) {
                            action = Some(Action::DeleteAfter);
                        }
                        ui.separator();
                        if item(
                            ui,
                            Icon::Earlier,
                            tr!(move_frame_left),
                            "Alt+←",
                            !self.selected.contains(&0),
                        ) {
                            action = Some(Action::Edit(Icon::Earlier));
                        }
                        if item(
                            ui,
                            Icon::Later,
                            tr!(move_frame_right),
                            "Alt+→",
                            !self.selected.contains(&last),
                        ) {
                            action = Some(Action::Edit(Icon::Later));
                        }
                        if item(ui, Icon::FlipX, tr!(reverse), "", count > 1) {
                            action = Some(Action::Reverse);
                        }
                        if item(ui, Icon::Panel, tr!(timing), "", true) {
                            action = Some(Action::Timing);
                        }
                        ui.separator();
                        if item(ui, Icon::Save, tr!(export), "Ctrl+S", true) {
                            action = Some(Action::Edit(Icon::Save));
                        }
                    });
                }
                let selected = self.selected.contains(&idx);
                let accent = ui.visuals().hyperlink_color;
                let bg = if selected {
                    accent.gamma_multiply(if ui.visuals().dark_mode { 0.22 } else { 0.14 })
                } else if response.hovered() || response.dnd_hover_payload::<DragFrame>().is_some()
                {
                    ui.visuals().widgets.hovered.bg_fill
                } else {
                    Color32::TRANSPARENT
                };
                let painter = ui.painter();
                painter.rect_filled(rect, 4., bg);
                let preview_height = frame_height - 28.;
                if preview_height >= 12. {
                    let src = Arc::downgrade(&frame.pixels);
                    if !self
                        .thumbnails
                        .get(&idx)
                        .is_some_and(|thumb| thumb.source.ptr_eq(&src))
                    {
                        let result = Arc::new(OnceLock::new());
                        self.loader
                            .get_or_insert_with(|| thumbnail_loader(ui))
                            .send(ThumbnailRequest {
                                source: src.clone(),
                                result: Arc::downgrade(&result),
                                width: doc.geometry.width,
                                height: doc.geometry.height,
                            })
                            .map_err(|_| tr!(animation_thumbnail_loading_stopped).to_string())?;
                        self.thumbnails.insert(
                            idx,
                            Thumbnail {
                                source: src,
                                result,
                            },
                        );
                    }
                    if let Some(result) = self.thumbnails[&idx].result.get() {
                        let tex = result.as_ref().map_err(Clone::clone)?;
                        let dest = Rect::from_center_size(
                            rect.center_top() + vec2(0., 4. + preview_height * 0.5),
                            tex.resolution_vec2()
                                * (preview_height / tex.resolution_vec2().y).min(1.),
                        );
                        painter.image(
                            tex.id(),
                            dest,
                            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                            Color32::WHITE,
                        );
                    }
                }
                let caption = painter.with_clip_rect(rect.shrink(2.));
                let number = format!("{}{}", idx + 1, if frame.hold { " *" } else { "" });
                let delay = format!("{} ms", frame.delay_ms);
                let size = if number.len() + delay.len() > 13 {
                    10.
                } else {
                    12.
                };
                caption.text(
                    rect.left_bottom() + vec2(6., -13.),
                    Align2::LEFT_CENTER,
                    number,
                    FontId::proportional(size),
                    if selected {
                        accent
                    } else {
                        ui.visuals().text_color()
                    },
                );
                caption.text(
                    rect.right_bottom() - vec2(6., 13.),
                    Align2::RIGHT_CENTER,
                    delay,
                    FontId::proportional(size),
                    ui.visuals().weak_text_color(),
                );
                if idx == self.current {
                    painter.rect_stroke(rect, 4., (2., accent), egui::StrokeKind::Inside);
                }
            }
            Ok(())
        });
        strip.inner?;
        self.strip_rect = Rect::from_min_size(strip.inner_rect.min, vec2(width, height));
        let hovered = ui.input(|i| i.raw.hovered_files.len());
        if ui.is_enabled() && hovered != 0 && (hovered > 1 || self.drop_on_strip(ui)) {
            self.stop();
            ui.painter().rect_stroke(
                self.strip_rect,
                4.,
                (2., ui.visuals().hyperlink_color),
                egui::StrokeKind::Inside,
            );
        }
        self.scroll_x = strip.state.clamped_offset().x;
        if egui::DragAndDrop::has_payload_of_type::<DragFrame>(ui.ctx()) {
            if let Some(pos) = ui
                .input(|i| i.pointer.interact_pos())
                .filter(|&p| self.strip_rect.contains(p))
            {
                let edge = 24_f32.min(width * 0.25);
                let left = (edge - (pos.x - self.strip_rect.left())).max(0.);
                let right = (edge - (self.strip_rect.right() - pos.x)).max(0.);
                let delta = (right - left) * 18. * ui.input(|i| i.stable_dt.min(0.05));
                let next = strip_offset(self.scroll_x + delta, width, doc.frames.len(), None);
                if next != self.scroll_x {
                    self.scroll_x = next;
                    ui.ctx().request_repaint();
                }
            }
        }
        Ok(action)
    }
}
// ScrollArea applies its bounds *after* painting. Keep the initial viewport
// valid even when the animation wraps, the window widens or frames are removed.
fn strip_offset(previous: f32, width: f32, count: usize, reveal: Option<usize>) -> f32 {
    let max = (count as f32 * STEP - width).max(0.);
    let mut offset = previous;
    if let Some(index) = reveal {
        let left = index as f32 * STEP;
        offset = offset.clamp(left - (width - STEP).max(0.), left);
    }
    offset.clamp(0., max)
}

// Generate just the pixels displayed by the preview, without copying the source frame.
pub(super) fn sample(src: &[u8], w: u32, h: u32, max_w: u32, max_h: u32) -> ColorImage {
    let scale = (max_w as f32 / w as f32)
        .min(max_h as f32 / h as f32)
        .min(1.);
    let (dw, dh) = (
        (w as f32 * scale).round().max(1.) as usize,
        (h as f32 * scale).round().max(1.) as usize,
    );
    if dw == w as usize && dh == h as usize {
        return ColorImage::from_rgba_unmultiplied([dw, dh], src);
    }
    let mut colors = Vec::with_capacity(dw * dh);
    for y in 0..dh {
        let row = ((2 * y + 1) * h as usize / (2 * dh)) * w as usize;
        for x in 0..dw {
            let off = 4 * (row + (2 * x + 1) * w as usize / (2 * dw));
            colors.push(Color32::from_rgba_unmultiplied(
                src[off],
                src[off + 1],
                src[off + 2],
                src[off + 3],
            ));
        }
    }
    ColorImage::new([dw, dh], colors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_offsets_stay_bounded_through_repaints_and_wrap() {
        let mut doc = AnimationDocument::from_rgba(image::RgbaImage::new(1, 1)).unwrap();
        let blank = doc.frames[0].clone();
        doc.frames.resize(8, blank);
        let mut t = Timeline::default();
        let width = 3.5 * STEP;
        t.toggle(&doc);
        for frame in 0..8 {
            assert_eq!(t.current, frame);
            let x = strip_offset(t.scroll_x, width, 8, Some(frame));
            assert!(x >= t.scroll_x && x <= t.scroll_x + STEP);
            assert_eq!(strip_offset(x, width, 8, None), x);
            assert_eq!(strip_offset(x, width, 8, Some(frame)), x);
            t.scroll_x = x;
            t.tick(&doc, t.deadline.unwrap());
        }
        assert_eq!((t.current, t.scroll_x), (0, 0.));
        t.click(2, false, false);
        assert!(t.deadline.is_none());
        assert_eq!(strip_offset(4.5 * STEP, width, 2, Some(1)), 0.);

        t.repeat = false;
        t.select(6);
        t.toggle(&doc);
        t.tick(&doc, t.deadline.unwrap());
        t.tick(&doc, t.deadline.unwrap());
        assert_eq!(t.current, 7);
        assert!(t.deadline.is_none());
        t.toggle(&doc);
        assert_eq!(t.current, 0);
    }

    #[test]
    fn range_and_toggle_never_leave_current_unselected() {
        let mut t = Timeline::default();
        t.select(4);
        t.click(2, true, false);
        t.click(4, false, true);
        assert_eq!(t.selected, BTreeSet::from([2, 3]));
        t.click(3, false, true);
        t.click(2, false, true);
        assert_eq!(t.selected, BTreeSet::from([t.current]));
        t.select_all(5);
        assert_eq!((t.current, t.selected.len()), (2, 5));
    }
}
