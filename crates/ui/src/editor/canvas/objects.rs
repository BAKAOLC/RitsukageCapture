use super::{
    pos2, vec2, Annotation, Canvas, Color32, Edit, Icon, Point, Pos2, Rect, RectTransform,
    StrokeKind, Ui, Vec2, Weak,
};
use egui::{Button, Painter};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Appearance {
    color: Option<[u8; 4]>,
    width: f32,
}

impl Appearance {
    fn read(item: &Annotation) -> Self {
        let (color, width) = match item {
            Annotation::Stroke {
                erase: true, width, ..
            } => (None, *width),
            Annotation::Stroke { color, width, .. }
            | Annotation::Arrow { color, width, .. }
            | Annotation::Ellipse { color, width, .. }
            | Annotation::Rectangle { color, width, .. } => (Some(*color), *width),
            Annotation::Mosaic { cell, .. } => (None, *cell as f32),
            Annotation::Blur { radius, .. } => (None, *radius),
            Annotation::Text { color, size, .. } => (Some(*color), *size),
        };
        Self { color, width }
    }
    fn apply(self, item: &mut Annotation) {
        match item {
            Annotation::Stroke { color, width, .. }
            | Annotation::Arrow { color, width, .. }
            | Annotation::Ellipse { color, width, .. }
            | Annotation::Rectangle { color, width, .. }
            | Annotation::Text {
                color, size: width, ..
            } => {
                if let Some(value) = self.color {
                    *color = value;
                }
                *width = self.width;
            }
            Annotation::Blur { radius, .. } => *radius = self.width,
            Annotation::Mosaic { cell, .. } => *cell = self.width.round() as u32,
        }
    }
}

fn position(p: &Point) -> Pos2 {
    pos2(p.x, p.y)
}

fn bounds(item: &Annotation) -> Rect {
    match item {
        Annotation::Stroke { points, width, .. } => {
            let mut region = Rect::NOTHING;
            for point in points {
                region.extend_with(position(point));
            }
            region.expand(width * 0.5)
        }
        Annotation::Arrow {
            from, to, width, ..
        } => Rect::from_two_pos(position(from), position(to)).expand(width * 0.5),
        Annotation::Rectangle { bounds, .. }
        | Annotation::Ellipse { bounds, .. }
        | Annotation::Blur { bounds, .. }
        | Annotation::Mosaic { bounds, .. } => {
            Rect::from_min_size(pos2(bounds.x, bounds.y), vec2(bounds.width, bounds.height))
        }
        Annotation::Text { origin, size, .. } => {
            Rect::from_min_size(position(origin), Vec2::splat(*size))
        }
    }
}

fn hit(item: &Annotation, point: Pos2, radius: f32) -> bool {
    let near = |start: &Point, end: &Point, width: f32| {
        let a = position(start);
        let delta = position(end) - a;
        let length = delta.length_sq();
        let along = if length == 0. {
            0.
        } else {
            ((point - a).dot(delta) / length).clamp(0., 1.)
        };
        (a + delta * along).distance(point) <= radius + width * 0.5
    };
    match item {
        Annotation::Stroke { points, width, .. } => match points.as_slice() {
            [p] => near(p, p, *width),
            _ => points
                .windows(2)
                .any(|pair| near(&pair[0], &pair[1], *width)),
        },
        Annotation::Arrow {
            from, to, width, ..
        } => near(from, to, *width),
        _ => bounds(item).expand(radius).contains(point),
    }
}

fn label(item: &Annotation) -> &'static str {
    match item {
        Annotation::Stroke { erase: true, .. } => tr!(eraser),
        Annotation::Stroke { points, .. } if points.len() == 2 => tr!(line),
        Annotation::Stroke { .. } => tr!(stroke),
        Annotation::Rectangle { .. } => tr!(rectangle),
        Annotation::Ellipse { .. } => tr!(ellipse),
        Annotation::Arrow { .. } => tr!(arrow),
        Annotation::Blur { .. } => tr!(blur),
        Annotation::Mosaic { .. } => tr!(mosaic),
        Annotation::Text { .. } => tr!(text_tool),
    }
}

impl Canvas {
    pub(super) fn replace_appearance(&mut self, index: usize, value: Appearance) -> Appearance {
        let item = &mut self.ink.items[index];
        let previous = Appearance::read(item);
        value.apply(item);
        self.displayed = Weak::new();
        previous
    }

    pub(in crate::editor) fn ink_options(&mut self, ui: &mut Ui, index: usize) {
        let item = &self.ink.items[index];
        let previous = Appearance::read(item);
        let mut next = previous;
        if let Some(color) = &mut next.color {
            ui.color_edit_button_srgba_unmultiplied(color);
            if ui.available_width() >= 480. {
                crate::editor::Session::swatches(ui, color);
            }
            ui.separator();
        }
        ui.label(match item {
            Annotation::Blur { .. } => tr!(radius),
            Annotation::Mosaic { .. } => tr!(block_size),
            _ => tr!(width),
        });
        ui.add(
            egui::Slider::new(&mut next.width, 1.0..=100.)
                .suffix(" px")
                .max_decimals(1),
        );
        if next != previous {
            if !self.adjusting_layer {
                self.remember(Edit::StyleInk(index, previous));
            }
            self.adjusting_layer = true;
            self.replace_appearance(index, next);
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.adjusting_layer = false;
        }
    }

    fn select_ink(&mut self, index: Option<usize>) {
        self.clear_selection();
        self.tool = Icon::Image;
        self.still.ink = index;
    }

    pub(super) fn pick_ink_at(&mut self, point: Pos2, scale: f32) {
        let index = self
            .ink
            .items
            .iter()
            .rposition(|item| hit(item, point, 4. / scale));
        self.select_ink(index);
    }

    pub(super) fn draw_selected_object(
        &self,
        painter: &Painter,
        map: RectTransform,
        accent: Color32,
    ) {
        let Some(index) = self.still.ink else { return };
        let mut region = bounds(&self.ink.items[index]);
        if let (Some(first), Some(last)) = (self.points.first(), self.points.last()) {
            region = region.translate((*last - *first).round());
        }
        painter.rect_stroke(
            map.transform_rect(region).expand(3.),
            2.,
            (1., accent),
            StrokeKind::Outside,
        );
    }

    pub(super) fn move_ink(&mut self, from: usize, to: usize) {
        let item = self.ink.items.remove(from);
        self.ink.items.insert(to, item);
        self.displayed = Weak::new();
    }

    pub(super) fn reorder_ink(&mut self, from: usize, to: usize) {
        self.remember(Edit::MoveInk(to, from));
        self.move_ink(from, to);
        self.still.ink = Some(to);
    }

    pub(super) fn translate_ink(&mut self, index: usize, delta: Vec2) {
        let offset = |p: &mut Point| {
            p.x += delta.x;
            p.y += delta.y;
        };
        match &mut self.ink.items[index] {
            Annotation::Stroke { points, .. } => points.iter_mut().for_each(offset),
            Annotation::Arrow { from, to, .. } => {
                offset(from);
                offset(to);
            }
            Annotation::Rectangle { bounds, .. }
            | Annotation::Ellipse { bounds, .. }
            | Annotation::Blur { bounds, .. }
            | Annotation::Mosaic { bounds, .. } => {
                bounds.x += delta.x;
                bounds.y += delta.y;
            }
            Annotation::Text { origin, .. } => offset(origin),
        }
        self.displayed = Weak::new();
    }

    pub(in crate::editor) fn nudge_ink(&mut self, delta: Vec2) {
        if let Some(index) = self.still.ink.filter(|_| delta != Vec2::ZERO) {
            self.remember(Edit::OffsetInk(index, -delta));
            self.translate_ink(index, delta);
        }
    }

    pub(in crate::editor) fn duplicate_ink(&mut self) {
        let Some(index) = self.still.ink else { return };
        self.remember(Edit::Ink {
            index: index + 1,
            remove: 1,
            items: vec![],
        });
        self.ink
            .items
            .insert(index + 1, self.ink.items[index].clone());
        self.translate_ink(index + 1, Vec2::splat(10.));
        self.select_ink(Some(index + 1));
    }

    pub(in crate::editor) fn ink_list(&mut self, ui: &mut Ui) {
        for index in (0..self.ink.items.len()).rev() {
            let text = format!("{}  {}", label(&self.ink.items[index]), index + 1);
            let button = Button::selectable(self.still.ink == Some(index), text).truncate();
            if ui.add_sized([ui.available_width(), 27.], button).clicked() {
                self.select_ink(Some(index));
            }
        }
    }

    pub(in crate::editor) fn ink_actions(&mut self, ui: &mut Ui) {
        let Some(index) = self.still.ink else { return };
        let region = bounds(&self.ink.items[index]);
        ui.weak(format!(
            "X {}   Y {}    {} × {} px",
            region.min.x.round() as i32,
            region.min.y.round() as i32,
            region.width().round() as u32,
            region.height().round() as u32
        ));
        ui.horizontal(|ui| {
            let size = vec2(
                (ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3.,
                28.,
            );
            for (to, text) in [(self.ink.items.len() - 1, tr!(front)), (0, tr!(back))] {
                if ui
                    .add_enabled(to != index, Button::new(text).min_size(size))
                    .clicked()
                {
                    self.reorder_ink(index, to);
                }
            }
            if ui.add_sized(size, Button::new(tr!(delete))).clicked() {
                self.delete_layer();
            }
        });
    }
}
