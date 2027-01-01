use super::*;
use egui::{
    pos2, vec2, Color32, Pos2, Rect, Stroke, StrokeKind, Vec2, ViewportBuilder, ViewportId,
};

#[derive(Default)]
pub(super) struct Preview {
    pan: Option<Vec2>,
    zoom: Option<f32>,
    texture: Option<egui::TextureHandle>,
    tile: Option<([usize; 4], [usize; 2])>,
    location: Option<Rect>,
    excluded: bool,
    unavailable: bool,
}

fn placement(
    available: Rect,
    region: Rect,
    panel: Rect,
    image: Vec2,
    vertical: bool,
    scale: f32,
) -> Option<Rect> {
    let gap = scale * 15.;
    let border = scale * 4.;
    let sides = if vertical { [0, 1, 2, 3] } else { [2, 3, 0, 1] };
    for side in sides {
        let mut space = available;
        match side {
            0 => space.min.x = space.left().max(region.right() + gap),
            1 => space.max.x = space.right().min(region.left() - gap),
            2 => space.min.y = space.top().max(region.bottom() + gap),
            _ => space.max.y = space.bottom().min(region.top() - gap),
        }
        if space.width().min(space.height()) < 64. * scale {
            continue;
        }
        let (short, long, aspect) = if vertical {
            (space.width(), space.height(), image.y / image.x)
        } else {
            (space.height(), space.width(), image.x / image.y)
        };
        let short = short.min(200. * scale);
        let long = long
            .min(300. * scale)
            .min((short * 0.5).max(((short - border) * aspect.min(2.)).ceil() + border));
        let size = if vertical {
            vec2(short, long)
        } else {
            vec2(long, short)
        };
        let ends = (space.max - size).max(space.min);
        let origin = match side {
            0 => pos2(space.left(), region.top()),
            1 => pos2(ends.x, region.top()),
            2 => pos2(region.left(), space.top()),
            _ => pos2(region.left(), ends.y),
        };
        for point in [
            origin,
            pos2(origin.x, panel.bottom() + gap),
            pos2(origin.x, panel.top() - gap - size.y),
            pos2(panel.right() + gap, origin.y),
            pos2(panel.left() - gap - size.x, origin.y),
            space.min,
            ends,
        ] {
            let candidate = Rect::from_min_size(point.clamp(space.min, ends), size);
            if !candidate.intersects(panel.expand(3.)) && !candidate.intersects(region) {
                return Some(candidate);
            }
        }
    }
    None
}

fn origin(size: Vec2, viewport: Vec2, pan: Vec2) -> Vec2 {
    fn axis(extent: f32, room: f32, offset: f32) -> f32 {
        if extent <= room {
            (room - extent) * 0.5
        } else {
            -offset.clamp(0., extent - room)
        }
    }
    vec2(
        axis(size.x, viewport.x, pan.x),
        axis(size.y, viewport.y, pan.y),
    )
}

impl Preview {
    fn draw(&mut self, ui: &mut egui::Ui, capture: &ScrollCapture, vertical: bool, matched: bool) {
        let full = ui.max_rect();
        let clip = full.shrink(4.);
        let size = vec2(capture.width() as f32, capture.height() as f32);
        let (offset, extent) = capture.viewport();
        let page = if vertical {
            Rect::from_min_size(pos2(0., offset as f32), vec2(size.x, extent as f32))
        } else {
            Rect::from_min_size(pos2(offset as f32, 0.), vec2(extent as f32, size.y))
        };
        let ratio = if vertical {
            clip.width() / size.x
        } else {
            clip.height() / size.y
        };
        let mut scale = ratio.min(1.) * self.zoom.unwrap_or(1.);
        let follow = |scale| page.center().to_vec2() * scale - clip.size() * 0.5;
        let response = ui.interact(full, ui.scope_id().with("preview"), egui::Sense::click());
        if response.double_clicked() {
            self.pan = None;
            self.zoom = None;
            scale = ratio.min(1.);
        } else if response.hovered() {
            let (delta, zoom, shift) =
                ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.modifiers.shift));
            if zoom != 1. || delta != Vec2::ZERO {
                let old = origin(
                    size * scale,
                    clip.size(),
                    self.pan.unwrap_or_else(|| follow(scale)),
                );
                let mut pan = -old;
                if zoom != 1. {
                    let previous = self.zoom.unwrap_or(1.);
                    let next = (previous * zoom).clamp(0.25, 3.);
                    let p = response.hover_pos().unwrap_or(clip.center()) - clip.min;
                    pan = (p - old) * (next / previous) - p;
                    scale = ratio.min(1.) * next;
                    self.zoom = Some(next);
                } else if vertical ^ shift {
                    pan.y -= delta.x + delta.y;
                } else {
                    pan.x -= delta.x + delta.y;
                }
                self.pan = Some(-origin(size * scale, clip.size(), pan));
            }
        }
        let offset = origin(
            size * scale,
            clip.size(),
            self.pan.unwrap_or_else(|| follow(scale)),
        );
        let image = Rect::from_min_size(clip.min + offset, size * scale);
        let visible = image.intersect(clip);
        let p = ((visible.min - image.min) / scale).floor().max(Vec2::ZERO);
        let q = ((visible.max - image.min) / scale).ceil().min(size);
        let tile = [
            p.x as usize,
            p.y as usize,
            (q.x - p.x) as usize,
            (q.y - p.y) as usize,
        ];
        let pixels = visible.size() * ui.ctx().pixels_per_point();
        let limit = [pixels.x.ceil() as usize, pixels.y.ceil() as usize];
        if self.tile != Some((tile, limit)) {
            if let Ok(thumb) = capture.preview_tile(tile, limit) {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [thumb.width, thumb.height],
                    &thumb.pixels,
                );
                if let Some(texture) = self.texture.as_mut() {
                    texture.set(image, egui::TextureOptions::LINEAR);
                } else {
                    self.texture = Some(ui.ctx().load_texture(
                        "scroll-preview",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                self.tile = Some((tile, limit));
            }
        }
        let painter = ui.painter();
        painter.rect_filled(full, 0., Color32::BLACK);
        if let Some(texture) = &self.texture {
            painter.image(
                texture.id(),
                visible,
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
        }
        painter.rect_stroke(
            image,
            0.,
            Stroke::new(4., ui.visuals().hyperlink_color),
            StrokeKind::Outside,
        );
        if matched {
            let page =
                Rect::from_min_size(image.min + page.min.to_vec2() * scale, page.size() * scale);
            painter.rect_stroke(
                page,
                0.,
                Stroke::new(4., Color32::from_rgb(149, 236, 105)),
                StrokeKind::Outside,
            );
        }
    }
}

impl ScrollTool {
    pub(super) fn invalidate_preview(&mut self) {
        self.preview.tile = None;
    }

    pub(super) fn show_preview(&mut self, ctx: &egui::Context) {
        let (Some(capture), Some(bounds), Some(panel)) =
            (self.capture.as_ref(), self.bounds, self.layout.panel)
        else {
            return;
        };
        if self.preview.unavailable
            || self.layout.minimized
            || self.layout.dragging.is_some()
            || ritsukage_desktop::portal_session()
        {
            return;
        }
        let region = layout::rect(bounds);
        let size = vec2(capture.width() as f32, capture.height() as f32);
        let vertical = self.options.axis == ScrollAxis::Vertical;
        let scale = self.layout.scale;
        let Some(position) = self
            .layout
            .work_areas
            .iter()
            .find_map(|display| placement(*display, region, panel, size, vertical, scale))
        else {
            return;
        };
        let title = tr!(scroll_capture_preview_title);
        let builder = ViewportBuilder::default()
            .with_title(title)
            .with_always_on_top()
            .with_active(false)
            .with_decorations(false)
            .with_taskbar(false)
            .with_resizable(false)
            .with_position((position.min.to_vec2() / scale).to_pos2())
            .with_inner_size(position.size() / scale);
        let mut overlap = false;
        crate::show_viewport(
            ctx,
            ViewportId::from_hash_of("scroll-preview"),
            builder,
            |ui, _| {
                let actual = layout::actual_rect(ui.ctx());
                if self.preview.location != Some(position)
                    || actual.is_some_and(|p| (p.min - position.min).length() > 2.)
                {
                    let s = layout::scale(ui.ctx());
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::OuterPosition(
                            (position.min.to_vec2() / s).to_pos2(),
                        ));
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::InnerSize(position.size() / s));
                    self.preview.location = Some(position);
                    #[cfg(windows)]
                    {
                        self.preview.excluded = super::mask::prepare_preview(title);
                    }
                }
                overlap = actual.is_some_and(|p| p.intersects(region));
                if overlap && !self.preview.excluded {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Visible(false));
                    self.preview.unavailable = true;
                    return;
                }
                self.preview.draw(ui, capture, vertical, self.matched);
            },
        );
        if overlap
            && !self.preview.excluded
            && self.active()
            && self.target.window.is_none()
            && self.target.control.is_none()
        {
            self.pause();
            self.message = tr!(scroll_capture_preview_hidden).into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_avoids_toolbar_and_region() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1024., 768.));
        let area = Rect::from_min_size(pos2(20., 120.), vec2(735., 452.));
        let panel = Rect::from_min_size(pos2(180., 580.), vec2(600., 42.));
        let image = vec2(735., 6000.);
        for vertical in [true, false] {
            let p = placement(screen, area, panel, image, vertical, 1.).unwrap();
            assert!(screen.contains_rect(p));
            assert!(!p.intersects(panel) && !p.intersects(area));
        }
        assert!(placement(screen, screen, panel, image, true, 1.).is_none());
    }
}
