use super::*;

fn shape(ui: &mut Ui, palette: &Palette, choices: [Tool; 2], second: &mut bool) {
    for (index, tool) in choices.into_iter().enumerate() {
        let (icon, label, _) = tool.info();
        let (_, rect) = ui.allocate_space(Vec2::splat(28.));
        if palette
            .button(ui, rect, icon, label, *second == (index == 1), true)
            .clicked()
        {
            *second = index == 1;
        }
    }
}

fn thickness(ui: &mut Ui, enabled: bool, value: &mut f32, max: f32) {
    ui.add_enabled(
        enabled,
        egui::DragValue::new(value)
            .range(1.0..=max)
            .fixed_decimals(0),
    )
    .on_hover_text(tr!(stroke_width));
}

// Returns true when this tool provides its entire property row here.
pub(super) fn properties(
    ui: &mut Ui,
    palette: &Palette,
    tool: Tool,
    style: &mut ink::Style,
    max_width: f32,
) -> bool {
    let effect = &mut style.effect;
    match tool {
        Tool::Mosaic | Tool::Blur | Tool::SmartErase => {
            shape(ui, palette, [Tool::Rectangle, Tool::Pen], &mut effect.brush);
            thickness(ui, effect.brush, &mut effect.thickness, max_width);
            if tool != Tool::SmartErase {
                let (scale, range, label) = if tool == Tool::Mosaic {
                    (3., 2.0..=28., tr!(color_block_size))
                } else {
                    (1.6, 3.0..=50., tr!(radius))
                };
                let mut value = (style.width * scale).round();
                if ui
                    .add(egui::Slider::new(&mut value, range).integer())
                    .on_hover_text(label)
                    .changed()
                {
                    style.width = value / scale;
                }
            }
        }
        Tool::Eraser | Tool::Marker => {
            let marker = tool == Tool::Marker;
            let mut line = !effect.rectangle;
            shape(
                ui,
                palette,
                [Tool::Rectangle, if marker { Tool::Line } else { Tool::Pen }],
                &mut line,
            );
            effect.rectangle = !line;
            if marker {
                let labels = [tr!(multiply), tr!(translucent)];
                let mut which = usize::from(effect.translucent);
                egui::ComboBox::from_id_salt("marker-blend")
                    .width(114.)
                    .show_index(ui, &mut which, 2, |n| labels[n]);
                effect.translucent = which == 1;
            }
            return false;
        }
        Tool::Spotlight => {
            shape(
                ui,
                palette,
                [Tool::Rectangle, Tool::Ellipse],
                &mut effect.ellipse,
            );
            let mut opacity = style.width * 10.;
            if ui
                .add(
                    egui::Slider::new(&mut opacity, 1.0..=100.)
                        .integer()
                        .suffix("%"),
                )
                .on_hover_text(tr!(opacity_strength))
                .changed()
            {
                style.width = opacity / 10.;
            }
            ui.checkbox(&mut effect.border, tr!(outline));
            thickness(ui, effect.border, &mut effect.thickness, 50.);
            ui.add_enabled_ui(effect.border, |ui| {
                ui.color_edit_button_srgba(&mut style.color)
                    .on_hover_text(tr!(color));
            });
        }
        Tool::Magnify => {
            ui.add(
                egui::Slider::new(&mut style.width, 1.1..=10.)
                    .step_by(0.1)
                    .suffix("×")
                    .text(tr!(zoom_factor)),
            );
        }
        _ => return false,
    }
    true
}
