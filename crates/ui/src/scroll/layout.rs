use super::*;
use egui::{pos2, vec2, Pos2, Rect, Vec2, ViewportBuilder, ViewportCommand};

const PADDING: f32 = 6.;
const TOOLBAR_HEIGHT: f32 = 42.;
const TOOLBAR_WIDTH: f32 = 600.;

#[derive(Default)]
pub(super) struct Layout {
    pub screens: Vec<Rect>,
    pub work_areas: Vec<Rect>,
    pub panel: Option<Rect>,
    pub desired: Option<Rect>,
    pub dragging: Option<([i32; 4], (i32, i32), bool)>,
    pub minimized: bool,
    pub ready: bool,
    pub scale: f32,
    pub source_scale: f32,
    #[cfg(not(windows))]
    resize: Option<Resize>,
    #[cfg(windows)]
    pub mask: super::mask::Mask,
}

#[derive(Clone, Copy)]
pub(crate) struct Resize {
    area: Rect,
    pointer: Pos2,
    pub x: i8,
    pub y: i8,
}

impl Resize {
    pub fn begin(area: Rect, pointer: Pos2) -> Self {
        fn side(p: f32, low: f32, high: f32) -> i8 {
            let pad = ((high - low) / 3.).min(11.);
            if p <= low + pad {
                -1
            } else if p >= high - pad {
                1
            } else {
                0
            }
        }
        Self {
            area,
            pointer,
            x: side(pointer.x, area.left(), area.right()),
            y: side(pointer.y, area.top(), area.bottom()),
        }
    }
    pub fn update(self, point: Pos2) -> Rect {
        let delta = point - self.pointer;
        let mut area = self.area;
        if self.x < 0 {
            area.min.x += delta.x;
        } else if self.x > 0 {
            area.max.x += delta.x;
        }
        if self.y < 0 {
            area.min.y += delta.y;
        } else if self.y > 0 {
            area.max.y += delta.y;
        }
        area
    }
}

pub(super) fn rect([x, y, w, h]: [i32; 4]) -> Rect {
    Rect::from_min_size(pos2(x as f32, y as f32), vec2(w as f32, h as f32))
}

pub(super) fn scale(ctx: &egui::Context) -> f32 {
    if cfg!(target_os = "macos") {
        ctx.zoom_factor()
    } else {
        ctx.pixels_per_point()
    }
}

pub(super) fn actual_rect(ctx: &egui::Context) -> Option<Rect> {
    let outer = ctx.input(|i| i.viewport().outer_rect)?;
    let s = scale(ctx);
    Some(Rect::from_min_size(
        (outer.min.to_vec2() * s).to_pos2(),
        outer.size() * s,
    ))
}

// A region can span neighbouring monitors, but not the empty corner of an
// offset display arrangement. Check each strip between two monitor edges.
pub(crate) fn covered(area: Rect, screens: &[Rect]) -> bool {
    let mut x = area.left();
    while x < area.right() {
        let right = screens
            .iter()
            .flat_map(|r| [r.left(), r.right()])
            .filter(|&v| v > x)
            .fold(area.right(), f32::min);
        let mut y = area.top();
        while y < area.bottom() {
            let bottom = screens
                .iter()
                .filter(|d| d.left() <= x && d.right() >= right && d.top() <= y)
                .map(Rect::bottom)
                .fold(y, f32::max);
            if bottom <= y {
                return false;
            }
            y = bottom;
        }
        x = right;
    }
    true
}

// Original toolbar alignment: right edge, below first, then above. Tall
// selections can also use side space or another display.
pub(super) fn panel_position(
    area: Rect,
    size: Vec2,
    displays: &[Rect],
    scale: f32,
) -> Option<Pos2> {
    let gap = PADDING * scale;
    for display in displays {
        let safe = display.shrink(gap);
        if size.x > safe.width() || size.y > safe.height() {
            continue;
        }
        for candidate in [
            pos2(area.right() - size.x, area.bottom() + gap),
            pos2(area.right() - size.x, area.top() - gap - size.y),
            pos2(area.right() + gap, area.top()),
            pos2(area.left() - gap - size.x, area.top()),
        ] {
            let min = candidate.clamp(safe.min, safe.max - size);
            let panel = Rect::from_min_size(min, size);
            if !panel.intersects(area.expand(gap - 1.)) {
                return Some(min);
            }
        }
    }
    None
}

impl ScrollTool {
    pub(crate) fn viewport(
        &mut self,
        ctx: &egui::Context,
        builder: ViewportBuilder,
    ) -> ViewportBuilder {
        if !self.layout.ready {
            self.layout.ready = true;
            let monitors = ritsukage_desktop::monitor_details().unwrap_or_default();
            let mut displays: Vec<_> = monitors
                .into_iter()
                .map(|m| {
                    let display = rect([m.x, m.y, m.width as i32, m.height as i32]);
                    let overlap = self
                        .bounds
                        .map_or(0., |v| display.intersect(rect(v)).area());
                    (display, overlap, m.scale_factor)
                })
                .collect();
            displays.sort_by(|a, b| b.1.total_cmp(&a.1));
            self.layout.source_scale = displays.first().map_or_else(
                || ctx.pixels_per_point() / ctx.zoom_factor(),
                |display| display.2.max(0.5),
            );
            self.layout.scale = if cfg!(target_os = "macos") {
                ctx.zoom_factor()
            } else {
                self.layout.source_scale * ctx.zoom_factor()
            };
            self.layout.screens = displays.into_iter().map(|d| d.0).collect();
            #[cfg(windows)]
            {
                self.layout.work_areas = self
                    .layout
                    .screens
                    .iter()
                    .copied()
                    .map(super::mask::work_area)
                    .collect();
            }
            #[cfg(not(windows))]
            {
                self.layout.work_areas.clone_from(&self.layout.screens);
            }
        }
        let s = self.layout.scale;
        let width = self.layout.work_areas.first().map_or(TOOLBAR_WIDTH, |d| {
            (d.width() / s - 24.).clamp(280., TOOLBAR_WIDTH)
        });
        let mut size = vec2(width, TOOLBAR_HEIGHT);
        if self.controls.hide_start && !self.obstructed && self.active() {
            size.x = size.x.min(TOOLBAR_WIDTH - 34.);
        }
        if self.controls.details() {
            size.y += 38.;
        }
        if self.notice().is_some() {
            size.y += 27.;
        }
        self.layout.desired = self.bounds.and_then(|bounds| {
            let area = rect(bounds);
            let mut origin = panel_position(area, size * s, &self.layout.work_areas, s);
            if origin.is_none() {
                let spare = self
                    .layout
                    .work_areas
                    .iter()
                    .map(|d| {
                        let left = area.left().min(d.right()) - d.left();
                        let right = d.right() - area.right().max(d.left());
                        (left.max(right) / s - PADDING * 2.).floor()
                    })
                    .fold(0., f32::max);
                if spare >= 280. && spare < size.x {
                    let smaller = vec2(spare, size.y);
                    origin = panel_position(area, smaller * s, &self.layout.work_areas, s);
                    if origin.is_some() {
                        size = smaller;
                    }
                }
            }
            Some(Rect::from_min_size(origin?, size * s))
        });
        let mut window = builder
            .with_always_on_top()
            .with_decorations(false)
            .with_inner_size(size)
            .with_min_inner_size([280., TOOLBAR_HEIGHT])
            .with_resizable(false);
        if let Some(panel) = self.layout.desired {
            window = window.with_position((panel.min.to_vec2() / s).to_pos2());
        } else if let (Some(bounds), Some(display)) = (self.bounds, self.layout.work_areas.first())
        {
            let corner = rect(bounds).max - size * s - Vec2::splat(10. * s);
            let p = corner.clamp(display.min, (display.max - size * s).max(display.min));
            window = window.with_position((p.to_vec2() / s).to_pos2());
        }
        // If there is no external space, the taskbar is the way back from
        // the explicitly minimized capture mode.
        window.with_taskbar(self.layout.desired.is_none() || ritsukage_desktop::portal_session())
    }

    pub(super) fn place(&mut self, ctx: &egui::Context) {
        let minimized = ctx.input(|i| {
            i.viewport().minimized.unwrap_or_else(|| {
                // Wayland may not expose minimized state. Only accept a focus
                // loss after our own explicit request to minimize.
                ritsukage_desktop::portal_session()
                    && (self.minimizing.is_some() || self.layout.minimized)
                    && !i.focused
            })
        });
        self.layout.minimized = minimized;
        if minimized {
            self.obstructed = false;
            if self.minimizing.take().is_some() {
                self.open_source(ctx);
                self.next = Instant::now() + Duration::from_millis(150);
            }
            return;
        }
        let on_desktop = self.target.window.is_none() && self.target.control.is_none();
        let Some(bounds) = self.bounds else {
            self.obstructed = on_desktop && ritsukage_desktop::portal_session();
            if self.obstructed
                && self.active()
                && self
                    .minimizing
                    .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
            {
                self.pause();
            }
            return;
        };
        let area = rect(bounds);
        let panel = actual_rect(ctx);
        let s = scale(ctx);
        if (s - self.layout.scale).abs() > 0.01 {
            self.layout.scale = s;
            ctx.request_repaint();
        }
        #[cfg(windows)]
        if !self.excluded {
            self.excluded = super::mask::exclude(&super::panel_title());
        }
        self.layout.panel = panel;
        if let (Some(actual), Some(desired)) = (panel, self.layout.desired) {
            // Winit does not know the destination monitor's scale at creation.
            if actual.min.distance(desired.min) > 2.
                && actual.intersects(area)
                && self.layout.dragging.is_none()
            {
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(
                    (desired.min.to_vec2() / s).to_pos2(),
                ));
            }
        }
        self.obstructed = on_desktop
            && !self.excluded
            && panel.map_or(ritsukage_desktop::portal_session(), |p| {
                p.intersects(area.expand(2.))
            });
        if self.obstructed
            && self.active()
            && self
                .minimizing
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            self.pause();
            self.message = tr!(scroll_capture_toolbar_overlap_paused).into();
        }
    }

    fn can_resize(&self) -> bool {
        self.capture.is_none()
            && !self.active()
            && !self.controls.confirming()
            && self.target.window.is_none()
            && self.target.control.is_none()
            && !ritsukage_desktop::portal_session()
    }

    fn adjust_area(&mut self, ctx: &egui::Context, area: Rect) {
        let area = area.round();
        let usable = area.width().min(area.height()) >= 16. && covered(area, &self.layout.screens);
        if !usable {
            return;
        }
        let bounds = [
            area.left() as i32,
            area.top() as i32,
            area.width() as i32,
            area.height() as i32,
        ];
        if self.bounds == Some(bounds) {
            return;
        }
        self.bounds = Some(bounds);
        self.target = Target {
            desktop_region: Some(bounds),
            ..Target::default()
        };
        self.matched = false;
        ctx.request_repaint();
    }

    #[cfg(windows)]
    pub(super) fn show_borders(&mut self, ctx: &egui::Context) {
        let Some(bounds) = self.bounds else { return };
        let resize = self.can_resize();
        if let Some(next) = self
            .layout
            .mask
            .show(ctx, rect(bounds), &self.layout.screens, resize)
        {
            self.adjust_area(ctx, next);
        }
    }

    #[cfg(not(windows))]
    pub(super) fn show_borders(&mut self, ctx: &egui::Context) {
        let Some(bounds) = self.bounds else { return };
        if self.layout.minimized || ritsukage_desktop::portal_session() {
            return;
        }
        let area = rect(bounds);
        let outside = area.expand(3.);
        let edges = [
            Rect::from_min_max(outside.min, pos2(outside.right(), area.top())),
            Rect::from_min_max(pos2(outside.left(), area.bottom()), outside.max),
            Rect::from_min_max(pos2(outside.left(), area.top()), area.left_bottom()),
            Rect::from_min_max(area.right_top(), pos2(outside.right(), area.bottom())),
        ];
        let style = crate::selection::appearance(ctx);
        let color = crate::dashboard::color(style.border.unwrap_or(style.accent));
        let resize = self.can_resize();
        for (i, edge) in edges.into_iter().enumerate() {
            if !self
                .layout
                .screens
                .iter()
                .any(|r| r.intersect(edge).is_positive())
            {
                continue;
            }
            let scale = self.layout.scale;
            let builder = ViewportBuilder::default()
                .with_active(false)
                .with_always_on_top()
                .with_taskbar(false)
                .with_decorations(false)
                .with_mouse_passthrough(!resize)
                .with_resizable(false)
                .with_inner_size(edge.size() / scale)
                .with_position((edge.min.to_vec2() / scale).to_pos2());
            crate::show_viewport(
                ctx,
                egui::ViewportId::from_hash_of(("scroll-edge", i)),
                builder,
                |ui, _| {
                    if actual_rect(ui.ctx()).is_some_and(|p| p.intersect(area).is_positive()) {
                        ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false));
                    } else {
                        ui.painter().rect_filled(ui.max_rect(), 0., color);
                        if resize {
                            let r = ui.interact(
                                ui.max_rect(),
                                ui.scope_id().with("size"),
                                egui::Sense::drag(),
                            );
                            if let Ok((x, y)) = ritsukage_desktop::cursor_position() {
                                let cursor = pos2(x as f32, y as f32);
                                let grip = Resize::begin(area, cursor);
                                if r.is_pointer_button_down_on() || r.dragged() {
                                    let start = *self.layout.resize.get_or_insert(grip);
                                    self.adjust_area(ctx, start.update(cursor));
                                }
                                if r.drag_stopped() {
                                    self.layout.resize = None;
                                }
                                r.on_hover_cursor(match (grip.x, grip.y) {
                                    (0, _) => egui::CursorIcon::ResizeVertical,
                                    (_, 0) => egui::CursorIcon::ResizeHorizontal,
                                    (a, b) if a == b => egui::CursorIcon::ResizeNwSe,
                                    _ => egui::CursorIcon::ResizeNeSw,
                                });
                            }
                        }
                    }
                },
            );
        }
    }

    pub(super) fn drag_region(&mut self, response: &egui::Response) {
        if response.drag_started() {
            if let (Some(bounds), Ok(cursor)) = (self.bounds, ritsukage_desktop::cursor_position())
            {
                let resume = self.running;
                self.pause();
                self.layout.dragging = Some((bounds, cursor, resume));
            }
        }
        let Some((origin, cursor, resume)) = self.layout.dragging else {
            return;
        };
        if response.drag_stopped() || !response.ctx.input(|i| i.pointer.primary_down()) {
            self.layout.dragging = None;
            if resume && !self.obstructed {
                self.start(&response.ctx, self.target, None);
            }
            return;
        }
        let Ok((x, y)) = ritsukage_desktop::cursor_position() else {
            return;
        };
        let mut moved = origin;
        if self.capture.is_none() || self.options.axis == ScrollAxis::Horizontal {
            moved[0] += x - cursor.0;
        }
        if self.capture.is_none() || self.options.axis == ScrollAxis::Vertical {
            moved[1] += y - cursor.1;
        }
        self.adjust_area(&response.ctx, rect(moved));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn region_may_cross_shared_edge_but_not_monitor_gap() {
        let left = Rect::from_min_max(pos2(-1280., 120.), pos2(0., 840.));
        let right = Rect::from_min_max(pos2(0., 0.), pos2(1920., 1080.));
        let mut area = Rect::from_min_size(pos2(-220., 160.), vec2(440., 320.));
        assert!(covered(area, &[left, right]));
        area.min.y = 98.;
        assert!(!covered(area, &[left, right]));
    }
    #[test]
    fn toolbar_aligns_below_or_above_and_avoids_large_selections() {
        let display = Rect::from_min_size(Pos2::ZERO, vec2(1920., 1080.));
        let size = vec2(590., 42.);
        let mut region = Rect::from_min_size(pos2(240., 80.), vec2(800., 750.));
        assert_eq!(
            panel_position(region, size, &[display], 1.),
            Some(pos2(450., 836.))
        );
        region.max.y = 1080.;
        assert_eq!(
            panel_position(region, size, &[display], 1.),
            Some(pos2(450., 32.))
        );
        assert!(panel_position(display, size, &[display], 1.).is_none());
        let left = display.translate(vec2(-1920., 0.));
        let pos = panel_position(display, size, &[display, left], 1.).unwrap();
        assert!(left.contains_rect(Rect::from_min_size(pos, size)));
    }
}
