use super::{Mark, RectTransform, Selection, Tool};
use egui::{pos2, vec2, CursorIcon, Pos2, Rect, Vec2};
use ritsukage_desktop::{MonitorInfo, Target};

impl Selection {
    pub(super) fn pointer_scale(&self, p: Pos2, map: RectTransform) -> f32 {
        if self.screen {
            self.display_with_scale(p).1
        } else {
            map.scale().x.recip()
        }
    }

    /// Screen presets use signed desktop coordinates. A window and a portal
    /// stream use their own local pixel coordinates.
    pub(crate) fn set_geometry(
        &mut self,
        x: Option<i32>,
        y: Option<i32>,
        width: Option<u32>,
        height: Option<u32>,
        ratio: Option<f32>,
    ) -> Result<(), String> {
        self.ratio = ratio;
        let (Some(width), Some(height)) = (width, height) else {
            return Ok(());
        };
        let bounds = if self.screen { self.bounds } else { self.clip };
        let size = vec2(width as f32, height as f32);
        let origin = bounds.center() - size * 0.5;
        let area = Rect::from_min_size(
            pos2(
                x.map_or(origin.x, |v| v as f32),
                y.map_or(origin.y, |v| v as f32),
            ),
            size,
        )
        .round()
        .intersect(bounds);
        if !area.is_positive() {
            return Err(tr!(capture_selection_out_of_bounds).into());
        }
        self.set_area(
            RectTransform::from_to(bounds, self.clip)
                .transform_rect(area)
                .round(),
        );
        Ok(())
    }
}

pub(super) fn fit_ratio(area: Rect, ratio: f32, fixed: Pos2) -> Rect {
    let w = area.width().min(area.height() * ratio);
    let size = vec2(w, w / ratio);
    let min = (fixed - size * 0.5).max(area.min).min(area.max - size);
    Rect::from_min_size(min, size).round()
}

pub(super) fn fixed_area(anchor: Pos2, delta: Vec2, size: Vec2, clip: Rect) -> Rect {
    let size = size.min(clip.size());
    let origin = anchor
        - vec2(
            if delta.x < 0. { size.x } else { 0. },
            if delta.y < 0. { size.y } else { 0. },
        );
    Rect::from_min_size(origin.max(clip.min).min(clip.max - size), size)
}

pub(super) fn monitor_rect(monitor: &MonitorInfo) -> Rect {
    Rect::from_min_size(
        pos2(monitor.x as f32, monitor.y as f32),
        vec2(monitor.width as f32, monitor.height as f32),
    )
}

pub(super) fn region(r: Rect) -> [i32; 4] {
    [
        r.min.x as i32,
        r.min.y as i32,
        r.width() as i32,
        r.height() as i32,
    ]
}

pub(super) fn recording_target(
    source: Target,
    displays: &[MonitorInfo],
    bounds: Rect,
    selection: Rect,
    screen: bool,
) -> Target {
    let [x, y, w, h] = region(selection);
    if !screen {
        let [left, top, ..] = source.region.unwrap_or_default();
        return Target {
            region: Some([left + x as u32, top + y as u32, w as u32, h as u32]),
            ..source
        };
    }
    let area = selection.translate(bounds.min.to_vec2());
    let mut target = Target {
        cursor: source.cursor,
        ..Target::default()
    };
    if let Some(display) = displays
        .iter()
        .find(|m| monitor_rect(m).contains_rect(area))
    {
        let offset = area.min - monitor_rect(display).min;
        target.monitor = Some(display.id);
        target.region = Some([offset.x as u32, offset.y as u32, w as u32, h as u32]);
    } else {
        target.desktop_region = Some(region(area));
    }
    target
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Grip {
    New,
    Move,
    N,
    E,
    S,
    W,
    Nw,
    Ne,
    Sw,
    Se,
}

impl Grip {
    fn anchor(self, base: Rect, origin: Pos2) -> Pos2 {
        match self {
            Self::Nw => base.right_bottom(),
            Self::Ne => base.left_bottom(),
            Self::Sw => base.right_top(),
            Self::Se => base.left_top(),
            Self::N => base.center_bottom(),
            Self::S => base.center_top(),
            Self::W => base.right_center(),
            Self::E => base.left_center(),
            _ => origin,
        }
    }
    pub fn handles(r: Rect) -> [(Self, Pos2); 8] {
        [
            (Self::Nw, r.left_top()),
            (Self::Ne, r.right_top()),
            (Self::Sw, r.left_bottom()),
            (Self::Se, r.right_bottom()),
            (Self::N, r.center_top()),
            (Self::E, r.right_center()),
            (Self::S, r.center_bottom()),
            (Self::W, r.left_center()),
        ]
    }
    pub fn at(r: Rect, p: Pos2, radius: f32) -> Self {
        if let Some((grip, _)) = Self::handles(r)
            .into_iter()
            .filter(|(_, pt)| pt.distance_sq(p) <= radius * radius)
            .min_by(|(_, a), (_, b)| a.distance_sq(p).total_cmp(&b.distance_sq(p)))
        {
            return grip;
        }
        if r.contains(p) {
            Self::Move
        } else {
            Self::New
        }
    }

    pub fn screenshot(r: Rect, p: Pos2, radius: f32) -> Self {
        if !r.expand(radius).contains(p) {
            return Self::New;
        }
        let edge = |v: f32, min: f32, max: f32| {
            let low = (min - v).abs();
            let high = (max - v).abs();
            if low < high && low <= radius {
                -1
            } else if high < low && high <= radius {
                1
            } else {
                0
            }
        };
        Self::edges(edge(p.x, r.min.x, r.max.x), edge(p.y, r.min.y, r.max.y))
    }

    pub fn outside(r: Rect, p: Pos2) -> Self {
        let side = |v: f32, min: f32, max: f32| i8::from(v >= max) - i8::from(v < min);
        Self::edges(side(p.x, r.min.x, r.max.x), side(p.y, r.min.y, r.max.y))
    }

    fn edges(x: i8, y: i8) -> Self {
        match (x, y) {
            (-1, -1) => Self::Nw,
            (1, -1) => Self::Ne,
            (-1, 1) => Self::Sw,
            (1, 1) => Self::Se,
            (-1, _) => Self::W,
            (1, _) => Self::E,
            (_, -1) => Self::N,
            (_, 1) => Self::S,
            _ => Self::Move,
        }
    }
    pub fn cursor(self) -> CursorIcon {
        match self {
            Self::New => CursorIcon::Crosshair,
            Self::Move => CursorIcon::Move,
            Self::N | Self::S => CursorIcon::ResizeVertical,
            Self::E | Self::W => CursorIcon::ResizeHorizontal,
            Self::Nw | Self::Se => CursorIcon::ResizeNwSe,
            Self::Ne | Self::Sw => CursorIcon::ResizeNeSw,
        }
    }
    pub fn apply(self, mut r: Rect, start: Pos2, end: Pos2, clip: Rect) -> Rect {
        let d = end - start;
        if self == Self::Move {
            return translated(r, d, clip);
        }
        if self == Self::New {
            return Rect::from_two_pos(start, end).intersect(clip).round();
        }
        match self {
            Self::Nw | Self::W | Self::Sw => r.min.x = (r.min.x + d.x).min(r.max.x - 1.),
            Self::Ne | Self::E | Self::Se => r.max.x = (r.max.x + d.x).max(r.min.x + 1.),
            _ => {}
        }
        match self {
            Self::Nw | Self::N | Self::Ne => r.min.y = (r.min.y + d.y).min(r.max.y - 1.),
            Self::Sw | Self::S | Self::Se => r.max.y = (r.max.y + d.y).max(r.min.y + 1.),
            _ => {}
        }
        r.intersect(clip).round()
    }

    pub fn resize(
        self,
        base: Rect,
        start: Pos2,
        end: Pos2,
        clip: Rect,
        ratio: Option<f32>,
    ) -> Rect {
        let area = self.apply(base, start, end, clip);
        let Some(ratio) = ratio.filter(|_| self != Self::Move) else {
            return area;
        };
        let anchor = self.anchor(base, start);
        let d = end - start;
        let horizontal = !matches!(self, Self::N | Self::S);
        let vertical = !matches!(self, Self::E | Self::W);
        let left = matches!(self, Self::W | Self::Nw | Self::Sw) || self == Self::New && d.x < 0.;
        let top = matches!(self, Self::N | Self::Nw | Self::Ne) || self == Self::New && d.y < 0.;
        let extent = |v: f32, min: f32, max: f32, edge: bool, reverse: bool| {
            if !edge {
                2. * (v - min).min(max - v)
            } else if reverse {
                v - min
            } else {
                max - v
            }
        };
        let max_width = extent(anchor.x, clip.min.x, clip.max.x, horizontal, left);
        let max_height = extent(anchor.y, clip.min.y, clip.max.y, vertical, top);
        let width = if self == Self::New {
            area.width().max(area.height() * ratio)
        } else if !horizontal || (vertical && d.x.abs() <= d.y.abs() * ratio) {
            area.height() * ratio
        } else {
            area.width()
        }
        .min(max_width)
        .min(max_height * ratio);
        let size = vec2(width, width / ratio).round().max(Vec2::splat(1.));
        let offset = |edge: bool, reverse: bool| {
            if !edge {
                0.5
            } else if reverse {
                1.
            } else {
                0.
            }
        };
        let min = anchor - size * vec2(offset(horizontal, left), offset(vertical, top));
        Rect::from_min_size(min.round().max(clip.min).min(clip.max - size), size)
    }
}

fn translated(r: Rect, d: Vec2, clip: Rect) -> Rect {
    r.translate(d.max(clip.min - r.min).min(clip.max - r.max))
        .round()
}

#[derive(Clone, Copy)]
pub(super) enum MarkGrip {
    Point(usize),
    Corner(Grip),
    Curve,
}

impl Selection {
    pub(super) fn mark_handles(&self, mark: &Mark, mut draw: impl FnMut(MarkGrip, Pos2)) {
        if self.annotation.control_point_visibility == 2
            || mark.points.len() < 2
            || mark.pixel_brush()
        {
            return;
        }
        let start = mark.points[0];
        let end = mark.end();
        match mark.tool {
            Tool::Line | Tool::Arrow => {
                draw(MarkGrip::Point(0), start);
                draw(MarkGrip::Point(mark.points.len() - 1), end);
                if self.annotation.arrow_curve_control_points {
                    let ctrl = if mark.points.len() == 3 {
                        mark.points[1]
                    } else {
                        start.lerp(end, 0.5)
                    };
                    draw(MarkGrip::Curve, ctrl);
                }
            }
            Tool::Number if mark.number_arrow() => {
                draw(MarkGrip::Point(mark.points.len() - 1), end)
            }
            Tool::Polyline => {
                for (index, &point) in mark.points.iter().enumerate() {
                    draw(MarkGrip::Point(index), point);
                }
            }
            Tool::Marker if !mark.options.effect.rectangle => {
                draw(MarkGrip::Point(0), start);
                draw(MarkGrip::Point(mark.points.len() - 1), end);
            }
            Tool::Eraser if !mark.options.effect.rectangle => {}
            Tool::Marker
            | Tool::Eraser
            | Tool::Rectangle
            | Tool::Ellipse
            | Tool::Mosaic
            | Tool::Blur
            | Tool::SmartErase
            | Tool::Spotlight
            | Tool::Magnify => {
                for (grip, point) in Grip::handles(Rect::from_two_pos(start, end))
                    .into_iter()
                    .take(4)
                {
                    draw(MarkGrip::Corner(grip), point);
                }
            }
            _ => {}
        }
    }

    pub(super) fn mark_handle_at(&self, mark: &Mark, p: Pos2) -> Option<MarkGrip> {
        let mut nearest = 7. * 7.;
        let mut hit = None;
        self.mark_handles(mark, |grip, point| {
            let distance = p.distance_sq(point);
            if distance <= nearest {
                nearest = distance;
                hit = Some(grip);
            }
        });
        hit
    }

    pub(super) fn drag_mark(
        &self,
        original: &Mark,
        draft: &mut Mark,
        anchor: Pos2,
        p: Pos2,
        clip: Rect,
    ) {
        let delta = p - anchor;
        if delta == Vec2::ZERO {
            draft.points.clone_from(&original.points);
            return;
        }
        match self.mark_handle_at(original, anchor) {
            Some(MarkGrip::Point(index)) => {
                draft.points[index] = clip.clamp(original.points[index] + delta);
            }
            Some(MarkGrip::Curve) => {
                let a = original.points[0];
                let b = original.end();
                let ctrl = if original.points.len() == 3 {
                    original.points[1]
                } else {
                    a.lerp(b, 0.5)
                };
                if draft.points.len() == 2 {
                    draft.points.insert(1, ctrl);
                }
                draft.points[1] = clip.clamp(ctrl + delta);
            }
            Some(MarkGrip::Corner(grip)) => {
                let area = grip.apply(Rect::from_points(&original.points), anchor, p, clip);
                draft.points[0] = area.min;
                draft.points[1] = area.max;
            }
            None => {
                let area = Rect::from_points(&original.points);
                let delta = delta.max(clip.min - area.min).min(clip.max - area.max);
                for (point, previous) in draft.points.iter_mut().zip(&original.points) {
                    *point = *previous + delta;
                }
            }
        }
    }
}

pub(super) fn nudge(mut r: Rect, d: Vec2, clip: Rect, expand: bool, shrink: bool) -> Rect {
    if !expand && !shrink {
        return translated(r, d, clip);
    }
    let step = if shrink { -1. } else { 1. };
    r.min += d.min(Vec2::ZERO) * step;
    r.max += d.max(Vec2::ZERO) * step;
    if shrink {
        if d.x < 0. || d.y < 0. {
            r.min = r.min.min(r.max - Vec2::splat(1.));
        } else {
            r.max = r.max.max(r.min + Vec2::splat(1.));
        }
    }
    r.intersect(clip)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_area_uses_drag_direction_and_clamps_position_without_cropping() {
        let clip = Rect::from_min_size(Pos2::ZERO, vec2(400., 300.));
        let size = vec2(120., 80.);
        let a = fixed_area(pos2(340., 106.), vec2(-10., 10.), size, clip);
        assert_eq!(a.min, pos2(220., 106.));
        assert_eq!(
            fixed_area(pos2(395., 20.), vec2(2., -8.), size, clip),
            Rect::from_min_size(pos2(280., 0.), size)
        );
    }

    #[test]
    fn drag_reverses_and_stays_in_bounds() {
        let clip = Rect::from_min_size(Pos2::ZERO, vec2(100., 50.));
        let r = Grip::New.apply(clip, pos2(70., 40.), pos2(10., 10.), clip);
        assert_eq!(region(r), [10, 10, 60, 30]);
        assert_eq!(
            region(Grip::Move.apply(r, r.min, pos2(99., 99.), clip)),
            [40, 20, 60, 30]
        );
        assert_eq!(
            region(Grip::Nw.apply(r, r.min, pos2(80., 1.), clip)),
            [69, 1, 1, 39]
        );
        assert_eq!(
            region(nudge(r, -Vec2::X, clip, false, true)),
            [11, 10, 59, 30]
        );
        let thin = Rect::from_min_size(pos2(4., 3.), vec2(2., 20.));
        assert_eq!(
            region(nudge(thin, -Vec2::X * 10., clip, false, true)),
            [5, 3, 1, 20]
        );
    }
    #[test]
    fn locked_ratio_follows_dominant_axis_and_preserves_opposite_edge() {
        let clip = Rect::from_min_size(Pos2::ZERO, vec2(100., 80.));
        let origin = pos2(20., 20.);
        let r = Grip::New.resize(Rect::NOTHING, origin, pos2(80., 21.), clip, Some(2.));
        assert_eq!(region(r), [20, 20, 60, 30]);
        let wider = Grip::E.resize(r, r.right_center(), pos2(98., 35.), clip, Some(2.));
        assert_eq!(wider.left(), r.left());
        assert!((wider.center().y - r.center().y).abs() <= 0.5);
        assert_eq!(wider.width(), 78.);
        assert!(clip.contains_rect(wider));
    }
    #[test]
    fn region_uses_offsets_once() {
        let clip = Rect::from_min_size(pos2(-100., -5.), vec2(400., 200.));
        let sel = Rect::from_min_size(pos2(20., 10.), vec2(9., 11.));
        let source = Target {
            window: Some(7),
            region: Some([10, 5, 100, 100]),
            ..Default::default()
        };
        let t = recording_target(source, &[], clip, sel, false);
        assert_eq!(t.region, Some([30, 15, 9, 11]));
        assert_eq!(t.window, Some(7));
        let t = recording_target(Target::default(), &[], clip, sel, true);
        assert_eq!(t.desktop_region, Some([-80, 5, 9, 11]));
    }
}
