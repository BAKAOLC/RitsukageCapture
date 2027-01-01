use super::*;
use ink::{LineStyle, FILLED_PATH};

#[derive(Clone, Copy)]
enum Choice {
    Pattern,
    Arrow,
    Start,
    End,
}

impl Choice {
    fn label(self) -> &'static str {
        match self {
            Self::Pattern => tr!(stroke_style),
            Self::Arrow => tr!(arrow_style),
            Self::Start => tr!(start_point),
            Self::End => tr!(end_point),
        }
    }
    fn value(self, line: LineStyle) -> u16 {
        match self {
            Self::Pattern => line.pattern,
            Self::Arrow => line.arrow as u16,
            Self::Start => line.start as u16,
            Self::End => line.end as u16,
        }
    }
    fn set(self, line: &mut LineStyle, value: u16) {
        match self {
            Self::Pattern => line.pattern = value,
            Self::Arrow => line.arrow = value as u8,
            Self::Start => line.start = value as u8,
            Self::End => line.end = value as u8,
        }
    }
    fn draw(self, ui: &Ui, rect: Rect, value: u16, ink: Color32) {
        let mut style = LineStyle::default();
        self.set(&mut style, value);
        let mut points = vec![rect.left_center(), rect.right_center()];
        if value == FILLED_PATH {
            points = vec![rect.left_bottom(), rect.center_top(), rect.right_bottom()];
        }
        style.preview(
            ui.painter(),
            if matches!(self, Self::Arrow) {
                Tool::Arrow
            } else {
                Tool::Polyline
            },
            points,
            Stroke::new(1.6, ink),
            false,
            1.,
        );
    }
    fn button(
        self,
        ui: &mut Ui,
        palette: &Palette,
        line: &mut LineStyle,
        tool: Tool,
        enabled: bool,
    ) {
        let patterns = [
            (1, tr!(solid_line)),
            (2, tr!(dash)),
            (3, tr!(dot)),
            (4, tr!(dash_dot)),
            (5, tr!(dash_dot_dot)),
            (FILLED_PATH, tr!(filled_path)),
        ];
        let arrows = [
            (1, tr!(straight)),
            (2, tr!(double_ended)),
            (3, tr!(outline_arrow)),
            (4, tr!(filled)),
            (5, tr!(dimension_line)),
            (6, tr!(solid_arrow_short)),
            (7, tr!(double_ended_solid)),
            (8, tr!(dimension_arrow)),
            (9, tr!(line_and_arrow)),
            (10, tr!(double_ended_line)),
        ];
        let endpoints = [
            (0, tr!(none)),
            (1, tr!(line_arrow)),
            (2, tr!(solid_arrow)),
            (3, tr!(hollow_arrow)),
            (4, tr!(solid_dot)),
            (5, tr!(hollow_circle)),
            (6, tr!(solid_diamond)),
            (7, tr!(diamond)),
            (8, tr!(tick)),
            (9, tr!(cross)),
            (10, tr!(open_arrow)),
            (11, tr!(closed_arrow)),
            (12, tr!(notched_arrow)),
        ];
        let items: &[(u16, &str)] = match self {
            Self::Pattern if tool == Tool::Polyline => &patterns,
            Self::Pattern => &patterns[..5],
            Self::Arrow => &arrows,
            _ => &endpoints,
        };
        let width = if matches!(self, Self::Start | Self::End) {
            52.
        } else {
            66.
        };
        let (_, rect) = ui.allocate_space(vec2(width, 28.));
        let hit = palette.hit(ui, rect, self.label(), false, enabled);
        let color = if enabled {
            palette.ink
        } else {
            palette.ink.gamma_multiply(0.35)
        };
        let c = rect.right_center() - vec2(8., 0.);
        ui.painter().add(egui::Shape::line(
            vec![c - vec2(3., 1.5), c + vec2(0., 1.5), c + vec2(3., -1.5)],
            (1.35, color),
        ));
        let (preview, _) = rect.split_left_right_at_x(rect.right() - 13.);
        self.draw(ui, preview.shrink(6.), self.value(*line), color);
        if !enabled {
            return;
        }
        if hit.hovered() && !Popup::is_any_open(ui.ctx()) {
            let delta = ui.input(|i| {
                i.events
                    .iter()
                    .find_map(|e| match e {
                        egui::Event::MouseWheel { delta, .. } => Some(delta.y),
                        _ => None,
                    })
                    .unwrap_or(0.)
            });
            if delta != 0. {
                let index = items
                    .iter()
                    .position(|(id, _)| *id == self.value(*line))
                    .unwrap_or(0);
                let i = (index + if delta > 0. { items.len() - 1 } else { 1 }) % items.len();
                self.set(line, items[i].0);
            }
        }
        Popup::menu(&hit)
            .frame(palette.frame(ui))
            .width(212.)
            .gap(4.)
            .show(|ui| {
                ui.set_width(204.);
                ui.spacing_mut().item_spacing = Vec2::splat(3.);
                for row in items.chunks(3) {
                    ui.horizontal(|ui| {
                        for &(value, label) in row {
                            let (_, cell) = ui.allocate_space(vec2(66., 30.));
                            let response =
                                palette.hit(ui, cell, label, value == self.value(*line), true);
                            self.draw(ui, cell.shrink(7.), value, palette.ink);
                            if response.clicked() {
                                self.set(line, value);
                                ui.close();
                            }
                        }
                    });
                }
            });
    }
}

pub(super) fn properties(ui: &mut Ui, palette: &Palette, tool: Tool, style: &mut ink::Style) {
    let line = &mut style.line;
    let geometry = matches!(tool, Tool::Rectangle | Tool::Ellipse);
    let polyline = matches!(tool, Tool::Polyline | Tool::Line);
    if geometry {
        ui.checkbox(&mut style.fill, tr!(fill));
    } else if tool == Tool::Arrow {
        Choice::Arrow.button(ui, palette, line, tool, true);
    } else if tool == Tool::Polyline {
        ui.toggle_value(&mut line.curved, tr!(curve));
    }
    if geometry || polyline || matches!(tool, Tool::Arrow | Tool::Pen) {
        Choice::Pattern.button(ui, palette, line, tool, !geometry || !style.fill);
    }
    if geometry {
        ui.add_enabled(
            tool == Tool::Rectangle,
            egui::DragValue::new(&mut line.radius)
                .range(0..=90)
                .fixed_decimals(0)
                .prefix("R "),
        )
        .on_hover_text(tr!(corner_radius));
    } else if polyline {
        let enabled = line.pattern != FILLED_PATH;
        let mut checked = line.endpoints_enabled();
        if ui
            .add_enabled(enabled, egui::Checkbox::new(&mut checked, tr!(arrow)))
            .on_hover_text("Tab")
            .changed()
        {
            line.toggle_endpoints(ui.ctx());
        }
        Choice::Start.button(ui, palette, line, tool, enabled && checked);
        Choice::End.button(ui, palette, line, tool, enabled && checked);
    }
}
