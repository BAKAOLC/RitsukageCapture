use super::*;
use egui::{
    text::{CCursor, CCursorRange},
    Id, TextBuffer, TextEdit,
};

#[derive(Clone, Default)]
struct Draft {
    items: Vec<ColorFormat>,
    editing: Option<(usize, ColorFormat)>,
    icons: Option<egui::TextureHandle>,
}

pub(super) fn format_editor(ui: &mut Ui, settings: &mut CaptureSettings) {
    let id = Id::unique("capture-formats");
    let title = tr!(manage_color_formats);
    let mut dialog = if ui.button(title).clicked() {
        Draft {
            items: settings.color_formats.clone(),
            ..Default::default()
        }
    } else if let Some(draft) = ui.ctx().data_mut(|d| d.remove_temp::<Draft>(id)) {
        draft
    } else {
        return;
    };
    let mut apply = false;
    let mut cancel = false;
    let ctx = ui.ctx();
    let size = ctx.content_rect().size() - vec2(52., 52.);
    let modal = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width(size.x.clamp(300., 696.));
        ui.spacing_mut().item_spacing = vec2(6., 8.);
        ui.label(emphasis(title));
        ui.weak(tr!(color_formats_list_hint));
        let icons = dialog
            .icons
            .get_or_insert_with(|| selection::atlas(ctx))
            .id();
        let h = (size.y - 106.).clamp(80., 316.);
        egui::ScrollArea::vertical()
            .min_scrolled_height(h)
            .max_height(h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                let mut moved = None;
                let mut remove = None;
                let mut edit = None;
                let edit_title = tr!(edit_color_format);
                let delete_title = tr!(delete_format);
                for (index, item) in dialog.items.iter_mut().enumerate() {
                    let id = id.with(&item.id);
                    let row = ui
                        .allocate_ui_with_layout(
                            vec2(ui.available_width(), 38.),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.dnd_drag_source(id, index, |ui| {
                                    ui.add_sized([20., 28.], egui::Label::new("≡"))
                                });
                                ui.checkbox(&mut item.enabled, "");
                                let available = (ui.available_width() - 74.).max(0.);
                                let name_width = 120.0_f32.min(available * 0.4);
                                let name = ui.add_sized(
                                    [name_width, 34.],
                                    egui::Label::new(&item.name)
                                        .truncate()
                                        .sense(Sense::click()),
                                );
                                let template = ui.add_sized(
                                    [available - name_width, 34.],
                                    egui::Label::new(RichText::new(&item.template).weak())
                                        .truncate()
                                        .sense(Sense::click()),
                                );
                                let text = name.union(template);
                                if icon(ui, icons, true, edit_title) || text.double_clicked() {
                                    edit = Some(index);
                                }
                                if icon(ui, icons, false, delete_title) {
                                    remove = Some(index);
                                }
                                text.context_menu(|ui| {
                                    if ui.button(edit_title).clicked() {
                                        edit = Some(index);
                                        ui.close();
                                    }
                                    if ui.button(delete_title).clicked() {
                                        remove = Some(index);
                                        ui.close();
                                    }
                                });
                            },
                        )
                        .response;
                    let stroke = if row.dnd_hover_payload::<usize>().is_some() {
                        ui.visuals().selection.stroke
                    } else {
                        ui.visuals().widgets.noninteractive.bg_stroke
                    };
                    ui.painter()
                        .hline(row.rect.x_range(), row.rect.bottom(), stroke);
                    if let Some(source) = row.dnd_release_payload::<usize>() {
                        moved = Some((*source, index));
                    }
                }
                if let Some(index) = edit {
                    dialog.editing = Some((index, dialog.items[index].clone()));
                } else if let Some(index) = remove {
                    dialog.items.remove(index);
                } else if let Some((from, to)) = moved {
                    let item = dialog.items.remove(from);
                    dialog.items.insert(to, item);
                }
            });
        ui.horizontal(|ui| {
            if ui.button(tr!(add_format)).clicked() {
                let mut next = dialog.items.len() + 1;
                while dialog
                    .items
                    .iter()
                    .any(|item| item.id == format!("custom-{next}"))
                {
                    next += 1;
                }
                dialog.editing = Some((
                    dialog.items.len(),
                    ColorFormat {
                        id: format!("custom-{next}"),
                        template: "rgb(%Re, %Gr, %Bl)".into(),
                        ..Default::default()
                    },
                ));
            }
            if ui.button(tr!(restore_defaults)).clicked() {
                dialog.items = CaptureSettings::default().color_formats;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                apply = ui.button(tr!(save)).clicked();
                cancel = ui.button(tr!(cancel)).clicked();
            });
        });
    });
    if let Some((index, mut item)) = dialog.editing.take() {
        let mut save = false;
        let mut discard = false;
        let edit_modal = egui::Modal::new(id.with("edit")).show(ctx, |ui| {
            ui.set_width(size.x.clamp(270., 556.));
            ui.spacing_mut().item_spacing = vec2(8., 8.);
            ui.label(emphasis(tr!(edit_color_format)));
            let field_width = (ui.available_width() - 84.).max(90.);
            let mut template = egui::Grid::new(id.with("fields"))
                .num_columns(2)
                .min_row_height(28.)
                .show(ui, |ui| {
                    ui.label(tr!(name));
                    ui.add(TextEdit::singleline(&mut item.name).desired_width(field_width));
                    ui.end_row();
                    ui.label(tr!(template));
                    let editor = TextEdit::singleline(&mut item.template)
                        .desired_width(field_width)
                        .show(ui);
                    ui.end_row();
                    ui.label(tr!(preview));
                    ui.add_sized(
                        [field_width, 28.],
                        egui::Label::new(item.preview().unwrap_or_default()).truncate(),
                    );
                    ui.end_row();
                    editor
                })
                .inner;
            let h = (size.y - 186.).clamp(70., 238.);
            let mut insert = None;
            egui::ScrollArea::vertical()
                .min_scrolled_height(h)
                .max_height(h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.label(emphasis(tr!(parameters)));
                    ui.weak(parameter_hint());
                    let columns = (ui.available_width() / 68.).floor().max(1.) as usize;
                    egui::Grid::new(id.with("parameters"))
                        .spacing([4., 4.])
                        .num_columns(columns)
                        .show(ui, |ui| {
                            for (i, (token, label)) in parameters().into_iter().enumerate() {
                                if ui
                                    .add_sized([64., 24.], Button::new(token))
                                    .on_hover_text(label)
                                    .clicked()
                                {
                                    insert = Some(token);
                                }
                                if (i + 1) % columns == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                });
            if let Some(token) = insert {
                let value = &mut item.template;
                let range = template
                    .state
                    .cursor
                    .char_range()
                    .unwrap_or_else(|| CCursorRange::one(CCursor::end_of_str(value)));
                let [mut caret, _] = range.sorted_cursors();
                value.delete_char_range(range.as_sorted_char_range());
                value.insert_text_at(&mut caret, token, usize::MAX);
                template
                    .state
                    .cursor
                    .set_char_range(Some(CCursorRange::one(caret)));
                template.state.store(ctx, template.response.id);
                template.response.request_focus();
            }
            let error = if item.name.trim().is_empty() || item.template.is_empty() {
                Some(tr!(color_format_name_and_template_required).to_owned())
            } else {
                item.preview().err()
            };
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                save = ui
                    .add_enabled(error.is_none(), Button::new(tr!(save)))
                    .clicked();
                discard = ui.button(tr!(cancel)).clicked();
                if let Some(message) = error {
                    ui.colored_label(ui.visuals().error_fg_color, message);
                }
            });
        });
        if save {
            item.name = item.name.trim().into();
            if index == dialog.items.len() {
                dialog.items.push(item)
            } else {
                dialog.items[index] = item
            }
        } else if !discard && !edit_modal.should_close() {
            dialog.editing = Some((index, item));
        }
    } else if apply {
        settings.color_formats = dialog.items;
        settings.normalize();
        return;
    } else if cancel || modal.should_close() {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(id, dialog));
}

fn icon(ui: &mut Ui, atlas: egui::TextureId, edit: bool, label: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(28., 28.), Sense::click());
    let paint = ui.painter();
    if response.hovered() {
        paint.rect_filled(rect, 4., ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let color = ui.visuals().text_color();
    if edit {
        paint.image(atlas, rect.shrink(5.), selection::uv(28), color);
    } else {
        let stroke = Stroke::new(1.4, color);
        let p = |x, y| rect.center() + vec2(x, y);
        paint.line_segment([p(-7., -5.), p(7., -5.)], stroke);
        paint.line_segment([p(-3., -7.), p(3., -7.)], stroke);
        paint.add(egui::Shape::line(
            vec![p(-5., -5.), p(-4., 7.), p(4., 7.), p(5., -5.)],
            stroke,
        ));
        for x in [-1.5, 1.5] {
            paint.line_segment([p(x, -2.), p(x, 4.)], stroke);
        }
    }
    response.on_hover_text(label).clicked()
}

fn parameter_hint() -> &'static str {
    tr!(color_format_parameters_hint)
}

fn parameters() -> [(&'static str, &'static str); 40] {
    [
        ("%Re", tr!(color_red_byte)),
        ("%Gr", tr!(color_green_byte)),
        ("%Bl", tr!(color_blue_byte)),
        ("%Al", tr!(color_alpha_byte)),
        ("%Cy", tr!(color_cyan_percent)),
        ("%Ma", tr!(color_magenta_percent)),
        ("%Ye", tr!(color_yellow_percent)),
        ("%Bk", tr!(color_black_percent)),
        ("%Hu", tr!(color_hue_degrees)),
        ("%Hn", tr!(color_natural_hue)),
        ("%Si", tr!(color_hsi_saturation_percent)),
        ("%In", tr!(color_intensity_percent)),
        ("%Sl", tr!(color_hsl_saturation_percent)),
        ("%Ll", tr!(color_hsl_lightness_percent)),
        ("%Li", tr!(color_lightness_percent)),
        ("%Sb", tr!(color_hsv_saturation_percent)),
        ("%Va", tr!(color_value_percent)),
        ("%Br", tr!(color_brightness_percent)),
        ("%Wh", tr!(color_whiteness_percent)),
        ("%Bn", tr!(color_blackness_percent)),
        ("%Lc", tr!(cie_lab_lightness)),
        ("%Ca", tr!(cie_lab_a)),
        ("%Cb", tr!(cie_lab_b)),
        ("%Lo", tr!(oklab_lightness)),
        ("%Oa", tr!(oklab_a)),
        ("%Ob", tr!(oklab_b)),
        ("%Oc", tr!(oklch_chroma)),
        ("%Oh", tr!(color_oklch_hue_degrees)),
        ("%Xv", tr!(color_xyz_d65_x)),
        ("%Yv", tr!(color_xyz_d65_y)),
        ("%Zv", tr!(color_xyz_d65_z)),
        ("%Dr", tr!(packed_rgb_decimal)),
        ("%Dv", tr!(packed_bgr_decimal)),
        ("%Na", tr!(exact_color_name_or_hex)),
        ("%Mx", tr!(pointer_x_pixels)),
        ("%My", tr!(pointer_y_pixels)),
        ("%Rx", tr!(selection_x_pixels)),
        ("%Ry", tr!(selection_y_pixels)),
        ("%Rw", tr!(selection_width_pixels)),
        ("%Rh", tr!(selection_height_pixels)),
    ]
}
