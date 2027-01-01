use super::*;

pub(super) fn card<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(12, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(8., 2.);
            contents(ui)
        })
        .inner
}

pub(super) fn section<R>(ui: &mut Ui, title: &str, contents: impl FnOnce(&mut Ui) -> R) -> R {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.;
        ui.add_space(6.);
        ui.label(emphasis(title));
        card(ui, contents)
    })
    .inner
}

pub(super) fn row<R>(ui: &mut Ui, label: &str, contents: impl FnOnce(&mut Ui) -> R) -> R {
    field_row(ui, RichText::new(label), contents)
}

pub(super) fn field_row<R>(ui: &mut Ui, label: RichText, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let w = ((ui.available_width() - 12.) * 0.5).max(0.);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.;
        ui.allocate_ui_with_layout(vec2(w, 34.), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_size(vec2(w, 34.));
            ui.add(egui::Label::new(label).wrap());
        });
        ui.allocate_ui_with_layout(vec2(w, 34.), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_size(vec2(w, 34.));
            ui.spacing_mut().item_spacing.x = 6.;
            contents(ui)
        })
        .inner
    })
    .inner
}

pub(super) fn toggle(ui: &mut Ui, value: &mut bool, label: &str) -> bool {
    ui.checkbox(value, label).changed()
}

pub(crate) fn chevron(ui: &Ui, rect: Rect, up: bool, width: f32, color: Color32) {
    let center = rect.center();
    let rise = if up { width * 0.25 } else { -width * 0.25 };
    ui.painter().add(egui::Shape::line(
        vec![
            center + vec2(-width * 0.5, rise),
            center - vec2(0., rise),
            center + vec2(width * 0.5, rise),
        ],
        Stroke::new(1.4, color),
    ));
}

pub(crate) fn dropdown(id: impl egui::AsIdSalt) -> egui::ComboBox<'static> {
    egui::ComboBox::from_id_salt(id).icon(|ui, rect, visuals, _| {
        chevron(ui, rect, false, 10., visuals.fg_stroke.color);
    })
}

pub(super) fn choice<T: Clone + PartialEq>(
    ui: &mut Ui,
    id: &str,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let name = options
        .iter()
        .find(|(v, _)| v == value)
        .map_or("", |(_, label)| *label);
    let mut changed = false;
    dropdown(id)
        .width(ui.available_width())
        .selected_text(name)
        .truncate()
        .show_ui(ui, |ui| {
            for (v, name) in options {
                if ui.selectable_label(v == value, *name).clicked() && v != value {
                    *value = v.clone();
                    changed = true;
                }
            }
        });
    changed
}

pub(crate) fn step_pressed(ui: &Ui, hit: &egui::Response) -> bool {
    let id = hit.id.with("repeat");
    if hit.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down()) {
        let now = ui.input(|i| i.time);
        if let Some(next) = ui.data(|data| data.get_temp::<f64>(id)) {
            if now < next {
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f64(next - now));
                return false;
            }
            ui.data_mut(|data| data.insert_temp(id, now + 0.075));
        } else {
            ui.data_mut(|data| data.insert_temp(id, now + 0.4));
        }
        ui.ctx().request_repaint();
        true
    } else {
        let held = ui.data_mut(|data| data.remove_temp::<f64>(id)).is_some();
        !held && hit.clicked()
    }
}

pub(super) fn number<T: egui::emath::Numeric>(
    ui: &mut Ui,
    value: &mut T,
    range: std::ops::RangeInclusive<T>,
    suffix: &str,
) -> bool {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let (id, bounds) = ui.allocate_space(vec2(100., 28.));
        let (field, arrows) = bounds.split_left_right_at_x(bounds.right() - 18.);
        let mut changed = ui
            .place(
                field,
                egui::DragValue::new(value)
                    .min_size(field.size())
                    .range(range.clone())
                    .suffix(suffix),
            )
            .changed();
        let (top, bottom) = arrows.split_top_bottom_at_fraction(0.5);
        for (up, rect) in [(true, top), (false, bottom)] {
            let hit = ui.interact(rect, id.with(up), Sense::click());
            let label = if up { tr!(increase) } else { tr!(decrease) };
            hit.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
            });
            let visuals = ui.style().interact(&hit);
            ui.painter().rect_filled(rect, 2., visuals.weak_bg_fill);
            chevron(ui, rect, up, 8., visuals.fg_stroke.color);
            if step_pressed(ui, &hit) {
                let next = (value.to_f64() + if up { 1. } else { -1. })
                    .clamp(range.start().to_f64(), range.end().to_f64());
                let next = T::from_f64(next);
                changed |= *value != next;
                *value = next;
            }
        }
        changed
    })
    .inner
}

pub(super) fn color_field(ui: &mut Ui, value: &mut u32) -> bool {
    color::button(ui, value, true, true)
}

pub(super) fn emphasis_style() -> egui::TextStyle {
    static STYLE: std::sync::OnceLock<egui::TextStyle> = std::sync::OnceLock::new();
    STYLE
        .get_or_init(|| egui::TextStyle::Name("settings-bold".into()))
        .clone()
}

pub(super) fn emphasis(label: &str) -> RichText {
    RichText::new(label)
        .text_style(emphasis_style())
        .variation(b"wght", 700.)
        .strong()
}

pub(super) fn text_setting(label: &str, modified: bool, normal_weight: bool) -> RichText {
    if modified && !normal_weight {
        emphasis(label)
    } else {
        RichText::new(label)
    }
}
