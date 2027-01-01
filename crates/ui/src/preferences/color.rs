use super::*;
use egui::{
    color_picker::{self, Alpha},
    ecolor::Hsva,
    Id,
};

#[derive(Clone)]
struct Draft {
    hsv: Hsva,
    hex: String,
}

fn hsva(value: u32) -> Hsva {
    let [a, r, g, b] = value.to_be_bytes();
    Hsva::from_srgba_unmultiplied([r, g, b, a])
}

fn argb(value: Hsva) -> u32 {
    let [r, g, b, a] = value.to_srgba_unmultiplied();
    u32::from_be_bytes([a, r, g, b])
}

fn hex(value: u32, alpha: bool) -> String {
    if alpha {
        format!("#{value:08X}")
    } else {
        format!("#{:06X}", value & 0xffffff)
    }
}

fn swatch(ui: &mut Ui, c: Color32, size: egui::Vec2) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    color_picker::show_color_at(ui.painter(), c, rect);
    ui.painter().rect_stroke(
        rect,
        2.,
        ui.style().interact(&r).bg_stroke,
        StrokeKind::Inside,
    );
    r
}

fn palette(ui: &mut Ui, draft: &mut Draft, alpha: bool) {
    ui.set_width(192.);
    ui.label(tr!(basic_colors));
    let mut chosen = None;
    let mut show = |ui: &mut Ui, values: &[u32]| {
        ui.spacing_mut().item_spacing = vec2(2., 2.);
        for row in values.chunks(8) {
            ui.horizontal(|ui| {
                for value in row {
                    if swatch(ui, hsva(*value).into(), vec2(22., 18.)).clicked() {
                        chosen = Some(*value);
                    }
                }
            });
        }
    };
    let colors: [u32; 48] = std::array::from_fn(|i| {
        let col = (i % 8) as f32;
        let row = i / 8;
        if row == 5 {
            argb(Hsva::from_srgb([(col * 255. / 7.).round() as u8; 3]))
        } else {
            argb(Hsva::new(
                col / 8.,
                [0.32, 0.67, 1., 1., 1.][row],
                [1., 1., 1., 0.52, 0.2][row],
                1.,
            ))
        }
    });
    show(ui, &colors);
    ui.add_space(8.);
    ui.label(tr!(custom_colors));
    let key = Id::unique("custom-colors");
    let mut custom = ui
        .ctx()
        .data(|d| d.get_temp::<[u32; 16]>(key))
        .unwrap_or([0xffffffff; 16]);
    show(ui, &custom);
    if let Some(color) = chosen {
        draft.hsv = hsva(if alpha { color } else { color | 0xff000000 });
        draft.hex = hex(argb(draft.hsv), alpha);
    }
    if ui.button(tr!(add_to_custom_colors)).clicked() {
        custom.rotate_right(1);
        custom[0] = argb(draft.hsv);
        ui.ctx().data_mut(|d| d.insert_temp(key, custom));
    }
}

pub(super) fn button(ui: &mut Ui, value: &mut u32, alpha: bool, label: bool) -> bool {
    edit(ui, value, alpha, label).0
}

fn parse_hex(text: &str, alpha: bool) -> Option<u32> {
    let trimmed = text.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    let color = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        6 => Some(color | 0xff000000),
        8 if alpha => Some(color),
        _ => None,
    }
}

pub(super) fn edit(ui: &mut Ui, value: &mut u32, alpha: bool, label: bool) -> (bool, Option<u32>) {
    let response = swatch(ui, hsva(*value).into(), vec2(36., 22.));
    let key = response.id.with("edit");
    let mut clicked = response.clicked();
    if label {
        clicked |= ui
            .add(
                egui::Label::new(RichText::new(hex(*value, alpha)).monospace())
                    .sense(Sense::click()),
            )
            .clicked();
    }
    if clicked {
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                key,
                Draft {
                    hsv: hsva(*value),
                    hex: hex(*value, alpha),
                },
            )
        });
    }
    let Some(mut draft) = ui.ctx().data(|d| d.get_temp::<Draft>(key)) else {
        return (false, None);
    };
    let classic = ui
        .ctx()
        .data(|d| d.get_temp::<u8>(Id::unique("color-dialog-style")))
        == Some(1);
    let result = egui::Modal::new(key.with("modal")).show(ui.ctx(), |ui| {
        ui.spacing_mut().item_spacing = vec2(6., 6.);
        ui.label(RichText::new(tr!(choose_color)).strong());
        ui.horizontal_top(|ui| {
            if classic {
                ui.vertical(|ui| palette(ui, &mut draft, alpha));
                ui.separator();
            }
            ui.vertical(|ui| {
                ui.set_width(248.);
                ui.spacing_mut().slider_width = 240.;
                ui.spacing_mut().interact_size = vec2(34., 20.);
                ui.spacing_mut().button_padding = vec2(3., 3.);
                if color_picker::color_picker_hsva_2d(
                    ui,
                    &mut draft.hsv,
                    if alpha {
                        Alpha::OnlyBlend
                    } else {
                        Alpha::Opaque
                    },
                ) {
                    draft.hex = hex(argb(draft.hsv), alpha);
                }
                ui.horizontal(|ui| {
                    ui.label("Hex");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut draft.hex)
                                .desired_width(108.)
                                .char_limit(9),
                        )
                        .changed()
                    {
                        if let Some(c) = parse_hex(&draft.hex, alpha) {
                            draft.hsv = hsva(c);
                        }
                    }
                });
            });
        });
        ui.separator();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button(tr!(cancel)).clicked() {
                ui.close();
            }
            let valid = parse_hex(&draft.hex, alpha).is_some();
            ui.add_enabled(valid, Button::new(tr!(ok))).clicked()
                || valid && ui.input(|i| i.key_pressed(egui::Key::Enter))
        })
        .inner
    });
    if result.inner || result.should_close() {
        ui.ctx().data_mut(|d| d.remove::<Draft>(key));
        if result.inner {
            let new = argb(draft.hsv);
            return (std::mem::replace(value, new) != new, None);
        }
        (false, None)
    } else {
        let preview = argb(draft.hsv);
        ui.ctx().data_mut(|d| d.insert_temp(key, draft));
        (false, Some(preview))
    }
}
