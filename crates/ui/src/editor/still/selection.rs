use super::{Icon, Key};
use egui::{
    emath::RectTransform, pos2, vec2, Color32, CursorIcon, Painter, Pos2, Rect, Response,
    StrokeKind, Ui, Vec2,
};

#[derive(Default)]
pub struct Input {
    pub cursor: Option<Pos2>,
    pub confirm: bool,
    pub ink: Option<usize>,
    pub inspector_override: Option<bool>,
    pub wide: Option<bool>,
    pub fit_upscale: bool,
    pub shape: usize,
    pub brush: usize,
    pub mask: usize,
    drag: Option<Drag>,
}

struct Drag {
    start: Pos2,
    hit: Hit,
    original: Option<Rect>,
}

#[derive(Clone, Copy)]
enum Hit {
    New,
    Move,
    Edge(i8, i8),
}

fn hit_test(point: Pos2, selected: Option<Rect>, tool: Icon) -> Hit {
    let Some(rect) = selected.filter(|r| r.expand(5.).contains(point)) else {
        return Hit::New;
    };
    let side = |position: f32, min: f32, max: f32| {
        if (position - min).abs() <= 5. && position < (min + max) * 0.5 {
            -1
        } else if (position - max).abs() <= 5. {
            1
        } else {
            0
        }
    };
    let x = if tool == Icon::Rows {
        0
    } else {
        side(point.x, rect.left(), rect.right())
    };
    let y = if tool == Icon::Columns {
        0
    } else {
        side(point.y, rect.top(), rect.bottom())
    };
    if x == 0 && y == 0 {
        Hit::Move
    } else {
        Hit::Edge(x, y)
    }
}

fn move_rect(rect: Rect, delta: Vec2, bounds: Rect) -> Rect {
    rect.translate(delta.clamp(bounds.min - rect.min, bounds.max - rect.max))
}

pub(super) fn arrow_step(ui: &Ui) -> Option<Vec2> {
    let shift = ui.input(|i| i.modifiers.shift);
    let step = if shift { 10. } else { 1. };
    [
        (Key::ArrowLeft, vec2(-step, 0.)),
        (Key::ArrowRight, vec2(step, 0.)),
        (Key::ArrowUp, vec2(0., -step)),
        (Key::ArrowDown, vec2(0., step)),
    ]
    .into_iter()
    .find_map(|(key, delta)| super::shortcut(ui, key, false, shift).then_some(delta))
}

impl Drag {
    fn region(&self, point: Pos2, bounds: Rect, tool: Icon) -> Rect {
        let delta = (point - self.start).round();
        let mut rect = match (self.hit, self.original) {
            (Hit::Move, Some(rect)) => move_rect(rect, delta, bounds),
            (Hit::Edge(x, y), Some(mut rect)) => {
                for (axis, side) in [x, y].into_iter().enumerate() {
                    if side < 0 {
                        rect.min[axis] =
                            (rect.min[axis] + delta[axis]).clamp(0., rect.max[axis] - 1.);
                    } else if side > 0 {
                        rect.max[axis] = (rect.max[axis] + delta[axis])
                            .clamp(rect.min[axis] + 1., bounds.max[axis]);
                    }
                }
                rect
            }
            _ => Rect::from_two_pos(self.start.round(), point.round()),
        };
        if tool == Icon::Rows {
            rect.min.x = 0.;
            rect.max.x = bounds.right();
        } else if tool == Icon::Columns {
            rect.min.y = 0.;
            rect.max.y = bounds.bottom();
        }
        rect
    }
}

impl Input {
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn cancel(&mut self) {
        self.drag = None;
    }

    pub fn update(
        &mut self,
        ui: &Ui,
        response: &Response,
        map: RectTransform,
        tool: Icon,
        selection: &mut Option<Rect>,
    ) {
        self.confirm = false;
        let mouse = ui.input(|i| i.pointer.interact_pos());
        let bounds = *map.from();
        let image = *map.to();
        self.cursor = mouse
            .filter(|&point| response.hovered() && image.contains(point))
            .map(|point| {
                map.inverse()
                    .transform_pos(point)
                    .floor()
                    .min(bounds.max - Vec2::splat(1.))
            });
        if !ui.is_enabled()
            || !matches!(tool, Icon::Select | Icon::Crop | Icon::Rows | Icon::Columns)
        {
            return;
        }
        if let Some(selected) = selection.as_mut().filter(|_| self.drag.is_none()) {
            if let Some(delta) = arrow_step(ui) {
                *selected = move_rect(*selected, delta, bounds);
            }
        }
        let Some(mouse) = mouse else {
            self.cancel();
            return;
        };
        let local = map.inverse().transform_pos_clamped(mouse);
        let selected = selection.map(|r| map.transform_rect(r));
        let hit = self
            .drag
            .as_ref()
            .map_or_else(|| hit_test(mouse, selected, tool), |drag| drag.hit);
        if self.drag.is_some()
            || (response.hovered() && (image.contains(mouse) || matches!(hit, Hit::Edge(..))))
        {
            ui.ctx().set_cursor_icon(match hit {
                Hit::New => CursorIcon::Crosshair,
                Hit::Move => CursorIcon::Move,
                Hit::Edge(0, _) => CursorIcon::ResizeVertical,
                Hit::Edge(_, 0) => CursorIcon::ResizeHorizontal,
                Hit::Edge(x, y) if x == y => CursorIcon::ResizeNwSe,
                Hit::Edge(..) => CursorIcon::ResizeNeSw,
            });
            if ui.input(|i| i.pointer.primary_pressed()) {
                self.drag = Some(Drag {
                    start: local,
                    hit,
                    original: *selection,
                });
            }
        }
        if let Some(drag) = &self.drag {
            let rect = drag.region(local, bounds, tool);
            *selection = rect.is_positive().then_some(rect);
            if !ui.input(|i| i.pointer.primary_down()) {
                self.drag = None;
            }
        }
        self.confirm = response.double_clicked() && matches!(hit, Hit::Move);
    }

    pub fn draw(
        &self,
        painter: &Painter,
        map: RectTransform,
        selection: Rect,
        tool: Icon,
        accent: Color32,
    ) {
        let image = *map.to();
        let r = map.transform_rect(selection);
        if tool == Icon::Crop {
            for part in [
                Rect::from_min_max(image.min, pos2(image.right(), r.top())),
                Rect::from_min_max(pos2(image.left(), r.bottom()), image.max),
                Rect::from_min_max(pos2(image.left(), r.top()), r.left_bottom()),
                Rect::from_min_max(r.right_top(), pos2(image.right(), r.bottom())),
            ] {
                painter.rect_filled(part, 0., Color32::from_black_alpha(125));
            }
            if self.dragging() {
                for fraction in [1. / 3., 2. / 3.] {
                    let top = r.min + r.size() * fraction;
                    painter.vline(top.x, r.y_range(), (1., Color32::from_white_alpha(140)));
                    painter.hline(r.x_range(), top.y, (1., Color32::from_white_alpha(140)));
                }
            }
        } else {
            let color = if matches!(tool, Icon::Rows | Icon::Columns) {
                Color32::from_rgba_unmultiplied(255, 95, 95, 75)
            } else {
                accent.gamma_multiply(0.16)
            };
            painter.rect_filled(r, 0., color);
        }
        painter.rect_stroke(r, 0., (1.5, accent), StrokeKind::Middle);
        if tool == Icon::Pan {
            return;
        }
        let handle = |point| {
            painter.rect(
                Rect::from_center_size(point, Vec2::splat(7.)),
                1.,
                Color32::WHITE,
                (1., accent),
                StrokeKind::Inside,
            );
        };
        if tool != Icon::Rows && tool != Icon::Columns {
            for point in [
                r.left_top(),
                r.right_top(),
                r.left_bottom(),
                r.right_bottom(),
            ] {
                handle(point);
            }
        }
        if tool != Icon::Columns && r.width() > 30. {
            handle(r.center_top());
            handle(r.center_bottom());
        }
        if tool != Icon::Rows && r.height() > 30. {
            handle(r.left_center());
            handle(r.right_center());
        }
    }
}
