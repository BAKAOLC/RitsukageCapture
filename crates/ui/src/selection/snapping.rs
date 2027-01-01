use super::*;

#[cfg(target_os = "linux")]
pub(super) mod atspi;

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod controls;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub(super) use controls::ControlProbe;

#[cfg_attr(target_os = "linux", derive(Clone))]
pub(super) struct Window {
    pub area: Rect,
    pub handle: u32,
    pub pid: u32,
    pub origin: Pos2,
    pub title: String,
    #[cfg(target_os = "linux")]
    size: Vec2,
}

#[cfg(windows)]
fn fully_transparent(handle: u32) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetLayeredWindowAttributes, GetWindowLongW, GWL_EXSTYLE, LWA_ALPHA, WS_EX_LAYERED,
    };
    let hwnd = handle as usize as windows_sys::Win32::Foundation::HWND;
    let mut alpha = 0;
    let mut flags = 0;
    unsafe {
        GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_LAYERED != 0
            && GetLayeredWindowAttributes(hwnd, std::ptr::null_mut(), &mut alpha, &mut flags) != 0
            && flags & LWA_ALPHA != 0
            && alpha == 0
    }
}

pub(super) fn windows(bounds: Rect, clip: Rect) -> Vec<Window> {
    let map = RectTransform::from_to(bounds, clip);
    desktop::selection_windows()
        .unwrap_or_default()
        .into_iter()
        .filter(|w| !w.minimized && w.pid != std::process::id() && !w.title.trim().is_empty())
        .map(|w| Window {
            area: map
                .transform_rect(Rect::from_min_size(
                    pos2(w.x as f32, w.y as f32),
                    vec2(w.width as f32, w.height as f32),
                ))
                .round()
                .intersect(clip),
            title: w.title,
            #[cfg(target_os = "linux")]
            size: vec2(w.width as f32, w.height as f32),
            handle: w.id,
            pid: w.pid,
            origin: pos2(w.x as f32, w.y as f32),
        })
        .filter(|w| {
            #[cfg(windows)]
            if fully_transparent(w.handle) {
                return false;
            }
            w.area.is_positive()
        })
        .collect()
}

pub(super) type EdgeHits = [Option<f32>; 2];

#[derive(Clone, Copy)]
pub(super) struct EdgeGuides {
    lines: [Rect; 2],
    pub(super) pointer: Pos2,
}

impl EdgeGuides {
    pub(super) fn bounds(self) -> [Rect; 2] {
        self.lines.map(|line| line.expand(2.))
    }

    pub(super) fn paint(self, painter: &Painter, color: Color32) {
        let pixel = painter.ctx().pixels_per_point().recip();
        for line in self.lines.into_iter().filter(Rect::is_positive) {
            painter.rect_filled(line.expand(pixel), 0., Color32::from_black_alpha(170));
        }
        for line in self.lines.into_iter().filter(Rect::is_positive) {
            painter.rect_filled(line, 0., color);
        }
    }
}

pub(super) fn aligned_point(p: Pos2, hits: EdgeHits) -> Pos2 {
    pos2(hits[0].unwrap_or(p.x), hits[1].unwrap_or(p.y))
}

#[derive(Default)]
struct EdgeRun {
    first: i32,
    last: i32,
    count: i32,
    magnitude: i32,
    sum: [i32; 3],
    near: bool,
}

impl EdgeRun {
    fn strength(&self, strong: i32, minimum: i32, faint_minimum: i32) -> i32 {
        let (required, density) = if self.magnitude < strong * self.count {
            (faint_minimum, 9)
        } else {
            (minimum, 8)
        };
        let span = self.last - self.first + 1;
        if !self.near || self.count < required || self.count * 10 < span * density {
            return 0;
        }
        let coherent = self.sum.iter().map(|v| v.abs()).sum::<i32>();
        if coherent * 5 < self.magnitude * 4 {
            return 0;
        }
        coherent
    }
}

impl Selection {
    fn edge_mode(&self) -> u8 {
        if self.capture.snap_radius == 0
            || self
                .shift_down
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(200))
        {
            0
        } else {
            self.capture.snapping_mode
        }
    }

    pub(super) fn snap_point(&self, p: Pos2) -> Pos2 {
        aligned_point(p, self.point_hits(p))
    }

    fn edge_scale(&self, scale: f32) -> f32 {
        // A macOS desktop snapshot is composed in display points, while an
        // individual Retina display is captured at its native resolution.
        let scale = if cfg!(target_os = "macos") && self.screen {
            self.clip.width() / self.bounds.width()
        } else {
            scale
        };
        scale.clamp(0.5, 8.)
    }

    pub(super) fn point_hits(&self, p: Pos2) -> EdgeHits {
        let mode = self.edge_mode();
        if mode == 0 {
            return [None; 2];
        }
        std::array::from_fn(|axis| {
            if mode & (2 >> axis) != 0 {
                self.find_edge(p, axis)
            } else {
                None
            }
        })
    }

    pub(super) fn snap_drag(
        &self,
        grip: Grip,
        base: Rect,
        anchor: Pos2,
        mut delta: Vec2,
    ) -> (Rect, EdgeHits) {
        let pointer = anchor + delta;
        let mut hits = [None; 2];
        if grip == Grip::New {
            hits = self.point_hits(pointer);
            delta = aligned_point(pointer, hits) - anchor;
        } else if !self.outline.complete() {
            let mode = self.edge_mode();
            let edges = grip.apply(base, anchor, pointer, self.clip);
            let cross = edges.clamp(pointer).min(edges.max - Vec2::splat(1.));
            for axis in 0..2 {
                if mode & (2 >> axis) == 0 || delta[axis] == 0. {
                    continue;
                }
                if grip == Grip::Move
                    && (edges.min[axis] == self.clip.min[axis]
                        || edges.max[axis] == self.clip.max[axis])
                {
                    continue;
                }
                let mut best = f32::INFINITY;
                let nearer = cross[axis] > edges.center()[axis];
                for far in [nearer, !nearer] {
                    let resizing = match (axis, far) {
                        (0, false) => matches!(grip, Grip::W | Grip::Nw | Grip::Sw),
                        (0, true) => matches!(grip, Grip::E | Grip::Ne | Grip::Se),
                        (_, false) => matches!(grip, Grip::N | Grip::Nw | Grip::Ne),
                        (_, true) => matches!(grip, Grip::S | Grip::Sw | Grip::Se),
                    };
                    if !resizing && grip != Grip::Move {
                        continue;
                    }
                    // A resize handle can be grabbed several pixels away from the edge.
                    let edge = if far {
                        edges.max[axis]
                    } else {
                        edges.min[axis]
                    };
                    let mut sample = cross;
                    sample[axis] = edge;
                    let Some(hit) = self.find_edge(sample, axis) else {
                        continue;
                    };
                    let offset = hit - edge;
                    let start = edges.min[axis]
                        + if !far || grip == Grip::Move {
                            offset
                        } else {
                            0.
                        };
                    let end = edges.max[axis]
                        + if far || grip == Grip::Move {
                            offset
                        } else {
                            0.
                        };
                    if offset.abs() >= best
                        || start >= end
                        || start < self.clip.min[axis]
                        || end > self.clip.max[axis]
                    {
                        continue;
                    }
                    best = offset.abs();
                    delta[axis] = hit - if far { base.max[axis] } else { base.min[axis] };
                    hits[axis] = Some(hit);
                }
            }
        }
        let area = if let (Grip::New, Some(size)) = (grip, self.fixed_size) {
            geometry::fixed_area(anchor, delta, size, self.clip)
        } else {
            grip.resize(base, anchor, anchor + delta, self.clip, self.ratio)
        };
        // A ratio constraint or fixed size may have displaced one or both edges.
        for axis in 0..2 {
            hits[axis] =
                hits[axis].filter(|&edge| edge == area.min[axis] || edge == area.max[axis]);
        }
        (area, hits)
    }

    pub(super) fn edge_guides(
        &self,
        map: RectTransform,
        pixels_per_point: f32,
        pointer: Pos2,
        hits: EdgeHits,
    ) -> EdgeGuides {
        let mut lines = [Rect::NOTHING; 2];
        for axis in 0..2 {
            let Some(edge) = hits[axis] else { continue };
            let other = 1 - axis;
            let bounds = self.selected.unwrap_or(self.clip);
            let mut point = bounds.clamp(pointer);
            point[axis] = edge;
            let mut sample = point;
            sample[other] = sample[other].min(bounds.max[other] - 1.);
            let (display, scale) = if self.screen {
                let (display, scale) = self.display_with_scale(sample);
                (display, self.edge_scale(scale))
            } else {
                (self.clip, self.pointer_scale(point, map))
            };
            let bounds = bounds.intersect(display);
            let half = (24. * scale).round();
            let mut start = point;
            let mut end = point;
            start[other] = (point[other] - half).max(bounds.min[other]);
            end[other] = (point[other] + half).min(bounds.max[other]);
            let mut rect = Rect::from_min_max(map.transform_pos(start), map.transform_pos(end));
            let edge = (rect.min[axis] * pixels_per_point).round() / pixels_per_point;
            let pixel = pixels_per_point.recip();
            rect.min[axis] = if scale >= 1.5 { edge - pixel } else { edge };
            rect.max[axis] = edge + pixel;
            lines[axis] = rect;
        }
        EdgeGuides { lines, pointer }
    }

    fn find_edge(&self, p: Pos2, axis: usize) -> Option<f32> {
        if !self.clip.contains(p) {
            return None;
        }
        if !self.screen || self.monitors.is_empty() {
            return self.scan_edge(p, self.clip, self.edge_scale(self.scale), axis);
        }
        // Right and bottom coordinates are exclusive. At a shared boundary,
        // compare both displays without ever treating the seam as a gradient.
        let map = RectTransform::from_to(self.bounds, self.clip);
        let mut nearest = None;
        let mut distance = f32::INFINITY;
        for monitor in &self.monitors {
            let area = map
                .transform_rect(monitor_rect(monitor))
                .round()
                .intersect(self.clip);
            if !area.is_positive() || !area.contains(p) {
                continue;
            }
            let Some(edge) = self.scan_edge(p, area, self.edge_scale(monitor.scale_factor), axis)
            else {
                continue;
            };
            let offset = (edge - p[axis]).abs();
            if offset == 0. {
                return Some(edge);
            }
            if offset < distance || offset == distance && contains_pixel(area, p) {
                distance = offset;
                nearest = Some(edge);
            }
        }
        nearest
    }

    // A boundary at n separates pixels n-1 and n. Score each local segment
    // independently so a distant line cannot validate a stroke under the cursor.
    fn scan_edge(&self, p: Pos2, area: Rect, scale: f32, axis: usize) -> Option<f32> {
        let other = 1 - axis;
        let primary = p[axis] as i32;
        let cross = (p[other] as i32).min(area.max[other] as i32 - 1);
        let reach = (self.capture.snap_radius as f32 * scale).ceil() as i32;
        let half = (32. * scale).ceil() as i32;
        let first = (cross - half).max(area.min[other] as i32);
        let last = (cross + half).min(area.max[other] as i32 - 1);
        let minimum = (12. * scale).ceil() as i32;
        if last - first + 1 < minimum {
            return None;
        }
        let faint_minimum = (24. * scale).ceil() as i32;
        let gap = (scale.ceil() as i32).clamp(1, 2);
        let threshold = self.capture.edge_threshold as i32;
        let weak = (threshold / 9).max(6);
        let strong = (threshold / 3).max(12);
        let stride = [4, 4 * self.image.width() as usize];
        let pixels = self.image.as_raw();
        let start = area.min[axis] as i32 + 1;
        let end = area.max[axis] as i32 - 1;
        let step = stride[axis];
        let gradient = |b: usize| {
            let delta = [0, 1, 2].map(|c| pixels[b + c] as i32 - pixels[b - step + c] as i32);
            (delta, delta.iter().map(|v| v.abs()).sum::<i32>())
        };
        let score = |boundary: i32| {
            if boundary < start || boundary > end {
                return 0;
            }
            let mut run = EdgeRun::default();
            let mut strongest = 0;
            for q in first..=last {
                let b = boundary as usize * step + q as usize * stride[other];
                let (delta, strength) = gradient(b);
                if strength < weak {
                    continue;
                }
                // Keep the peak of a blurred step. Opposite gradients are
                // separate boundaries of a one-pixel rule, not a blurred step.
                let dominates = |i, tie| {
                    let (d, n) = gradient(i);
                    (n > strength || tie && n == strength)
                        && d[0] * delta[0] + d[1] * delta[1] + d[2] * delta[2] > 0
                };
                if boundary > start && dominates(b - step, true)
                    || boundary < end && dominates(b + step, false)
                {
                    continue;
                }
                if run.count > 0 && q - run.last > gap + 1 {
                    strongest = strongest.max(run.strength(strong, minimum, faint_minimum));
                    run = EdgeRun::default();
                }
                if run.count == 0 {
                    run.first = q;
                }
                run.last = q;
                run.count += 1;
                run.magnitude += strength;
                for (sum, value) in run.sum.iter_mut().zip(delta) {
                    *sum += value;
                }
                run.near |= (q - cross).abs() <= reach;
            }
            strongest.max(run.strength(strong, minimum, faint_minimum))
        };
        for distance in 0..=reach {
            let left = score(primary - distance);
            let right = if distance == 0 {
                0
            } else {
                score(primary + distance)
            };
            if left > 0 || right > 0 {
                let boundary = if left >= right {
                    primary - distance
                } else {
                    primary + distance
                };
                return Some(boundary as f32);
            }
        }
        None
    }

    pub(super) fn window_at(&self, p: Pos2) -> Option<&Window> {
        self.windows.iter().find(|w| contains_pixel(w.area, p))
    }

    pub(super) fn remember_target(&mut self, p: Pos2) {
        if self.screen {
            self.target_title = self.window_at(p).map(|w| short_title(&w.title));
            #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
            {
                self.ax.pressed = self
                    .window_at(p)
                    .filter(|_| self.controls)
                    .and_then(|window| self.control_at(window, p));
            }
        }
    }

    pub(super) fn clear_target(&mut self) {
        if self.screen {
            self.target_title = None;
            #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
            {
                self.ax.pressed = None;
            }
        }
    }

    pub(super) fn active_area(&self, p: Pos2) -> Option<Rect> {
        if let Some(area) = self.outline.editing_area() {
            return Some(area);
        }
        if self.pick_window {
            return self.window_at(p).map(|w| w.area);
        }
        if self.outline.hover_window() && self.selected.is_none() {
            return self.window_at(p).map(|_| self.snap_rect(p));
        }
        if let Some(Drag::Select {
            candidate: Some(region),
            moved: false,
            ..
        }) = &self.drag
        {
            return Some(*region);
        }
        self.selected.or_else(|| {
            (self.drag.is_none() && self.snap && !self.outline.active()).then(|| self.snap_rect(p))
        })
    }

    pub(super) fn snap_rect(&self, p: Pos2) -> Rect {
        let Some(window) = self.window_at(p) else {
            return self.display(p);
        };
        let margin = self.capture.element_margin as f32;
        if self.outline.hover_window() {
            if let Some((_, area)) = self
                .outline
                .wheel_candidate
                .filter(|(id, _)| *id == window.handle)
            {
                return area;
            }
        } else {
            #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
            if self.controls {
                if let Some(area) = self.control_at(window, p) {
                    return area.expand(margin).intersect(self.clip);
                }
            }
        }
        window.area.expand(margin).intersect(self.clip)
    }

    pub(super) fn snap_click_rect(&self, p: Pos2) -> Rect {
        #[cfg(windows)]
        if self.controls && !self.outline.active() {
            if let Some(area) = self.quick_control(p) {
                return area
                    .expand(self.capture.element_margin as f32)
                    .intersect(self.clip);
            }
        }
        self.snap_rect(p)
    }

    pub(super) fn cycle_candidate(&mut self, p: Pos2, delta: f32) {
        if self.outline.hover_window() {
            if self.fixed_size.is_some() || self.capture.wheel_functions & 2 == 0 {
                return;
            }
            let Some(window) = self.window_at(p) else {
                return;
            };
            let next = self.snap_rect(p).expand(delta);
            if next.width() >= 5. && next.height() >= 5. && self.clip.contains_rect(next) {
                self.outline.wheel_candidate = Some((window.handle, next));
            }
            return;
        }
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        if self.controls && (!self.is_screenshot() || self.capture.wheel_functions & 1 != 0) {
            self.cycle_control(p, delta);
        }
    }
}

// Desktop rectangles own the left/top pixel. The next window owns the right/bottom edge.
pub(super) fn contains_pixel(area: Rect, p: Pos2) -> bool {
    p.x >= area.min.x && p.y >= area.min.y && p.x < area.max.x && p.y < area.max.y
}

pub(super) fn source_title(id: u32) -> Option<String> {
    #[cfg(windows)]
    {
        let mut title = [0; 320];
        let len = unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW(
                id as usize as _,
                title.as_mut_ptr(),
                title.len() as i32,
            )
        };
        (len > 0).then(|| short_title(&String::from_utf16_lossy(&title[..len as usize])))
    }
    #[cfg(not(windows))]
    desktop::selection_windows()
        .ok()?
        .into_iter()
        .find(|window| window.id == id && !window.title.is_empty())
        .map(|window| short_title(&window.title))
}

pub(super) fn short_title(title: &str) -> String {
    title
        .chars()
        .take(160)
        .map(|c| match c {
            '\r' | '\n' => ' ',
            _ => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(level: impl Fn(u32, u32) -> u8) -> Selection {
        let image = RgbaImage::from_fn(240, 120, |x, y| {
            let v = level(x, y);
            image::Rgba([v, v, v, 255])
        });
        Selection::frozen(
            Target::default(),
            Mode::Screenshot,
            PathBuf::new(),
            image,
            Rect::from_min_size(pos2(-120., -40.), vec2(240., 120.)),
            1.,
        )
    }

    #[test]
    fn nearby_segments_keep_thin_edges_and_reject_blur_shoulders() {
        let s = sample(|x, y| match x {
            0..25 => 0,
            25 => 24,
            26 => 185,
            40 if y != 32 => 0,
            60..80 => 207,
            100 if (31..34).contains(&y) || (46..66).contains(&y) => 0,
            _ => 200,
        });
        let vertical = |x| s.find_edge(pos2(x, 32.), 0);
        assert_eq!(vertical(25.), Some(26.));
        assert_eq!(vertical(27.), Some(26.));
        assert_eq!(vertical(40.), Some(40.));
        assert_eq!(vertical(41.), Some(41.));
        assert_eq!(vertical(58.), Some(60.));
        assert_eq!(vertical(100.), None);
        let s = sample(|x, y| {
            if y == 118 && (100..113).contains(&x) {
                255
            } else {
                0
            }
        });
        assert_eq!(s.find_edge(pos2(105., 120.), 1), Some(119.));
    }

    #[test]
    fn monitor_seams_are_not_edges_on_a_negative_origin_desktop() {
        let mut s = sample(|x, _| match x {
            0..115 => 0,
            115..120 => 200,
            120..130 => 50,
            _ => 255,
        });
        s.screen = true;
        s.monitors = [(-120, 1.), (0, 2.)]
            .into_iter()
            .map(|(x, scale_factor)| MonitorInfo {
                id: u32::from(x == 0),
                x,
                y: -40,
                width: 120,
                height: 120,
                scale_factor,
                name: String::new(),
                friendly_name: String::new(),
                rotation_degrees: 0.,
                refresh_hz: 0.,
                primary: x == 0,
            })
            .collect();
        assert_eq!(s.find_edge(pos2(120., 60.), 0), Some(115.));
        assert_eq!(s.find_edge(pos2(122., 60.), 0), Some(130.));
        assert_eq!(s.find_edge(pos2(102., 60.), 0), None);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(s.find_edge(pos2(143., 60.), 0), Some(130.));
    }
}
