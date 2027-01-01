use super::*;
use egui::{ComboBox, DragValue, Grid, Key, Window};
use ritsukage_document_output::{
    page_layouts, DocumentMargins, DocumentOrientation as Orientation, DocumentPageMode as Paging,
    DocumentPaginationDirection as Direction, DocumentPaperSize as Paper,
};

fn choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    label: &str,
    current: &mut T,
    items: &[(T, &str)],
    enabled: bool,
) {
    ui.add_enabled(enabled, egui::Label::new(label));
    ui.add_enabled_ui(enabled, |ui| {
        let text = items.iter().find(|(v, _)| v == current).unwrap().1;
        ComboBox::from_id_salt(label)
            .width(190.)
            .selected_text(text)
            .show_ui(ui, |ui| {
                for &(id, name) in items {
                    ui.selectable_value(current, id, name);
                }
            });
    });
    ui.end_row();
}

fn number(
    ui: &mut Ui,
    label: &str,
    field: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    enabled: bool,
) {
    ui.add_enabled(enabled, egui::Label::new(label));
    ui.add_enabled_ui(enabled, |ui| {
        ui.add_sized(
            [190., 28.],
            DragValue::new(field).range(range).max_decimals(2),
        );
    });
    ui.end_row();
}

impl Selection {
    pub(super) fn pdf_window(&mut self, ctx: &Context, action: &mut Option<Action>) {
        let mut open = true;
        let mut cancel = ctx.input(|i| i.key_pressed(Key::Escape));
        let options = self.pdf.as_mut().unwrap();
        let [_, _, w, h] = region(self.selected.unwrap());
        Window::new(tr!(export_pdf))
            .open(&mut open)
            .collapsible(false)
            .default_width(420.)
            .resizable(false)
            .show(ctx, |ui| {
                Grid::new("screenshot-pdf-properties")
                    .num_columns(2)
                    .spacing([12., 6.])
                    .min_col_width(182.)
                    .show(ui, |ui| {
                        choice(
                            ui,
                            tr!(paper_size),
                            &mut options.paper_size,
                            &[
                                (Paper::Original, tr!(original_size)),
                                (Paper::A4, "A4"),
                                (Paper::A3, "A3"),
                                (Paper::Letter, tr!(us_letter)),
                                (Paper::Custom, tr!(custom)),
                            ],
                            true,
                        );
                        let custom = options.paper_size == Paper::Custom;
                        let pages = options.paper_size != Paper::Original;
                        number(
                            ui,
                            tr!(capture_page_width_mm),
                            &mut options.width_millimeters,
                            1.0..=5080.,
                            custom,
                        );
                        number(
                            ui,
                            tr!(capture_page_height_mm),
                            &mut options.height_millimeters,
                            1.0..=5080.,
                            custom,
                        );
                        choice(
                            ui,
                            tr!(orientation),
                            &mut options.orientation,
                            &[
                                (Orientation::Automatic, tr!(auto)),
                                (Orientation::Portrait, tr!(portrait)),
                                (Orientation::Landscape, tr!(landscape)),
                            ],
                            pages,
                        );
                        choice(
                            ui,
                            tr!(page_layout),
                            &mut options.page_mode,
                            &[
                                (Paging::Fit, tr!(fit_to_one_page)),
                                (Paging::Paginate, tr!(split_across_pages)),
                            ],
                            pages,
                        );
                        choice(
                            ui,
                            tr!(split_direction),
                            &mut options.pagination_direction,
                            &[
                                (Direction::Vertical, tr!(vertical)),
                                (Direction::Horizontal, tr!(horizontal)),
                            ],
                            pages && options.page_mode == Paging::Paginate,
                        );
                        let mut margin = options.margins.left;
                        number(
                            ui,
                            tr!(capture_page_margins_mm),
                            &mut margin,
                            0.0..=1000.,
                            true,
                        );
                        options.margins = DocumentMargins::uniform(margin);
                        number(
                            ui,
                            tr!(capture_page_resolution_dpi),
                            &mut options.dpi,
                            1.0..=2400.,
                            true,
                        );
                        ui.add_enabled(
                            !options.lossless,
                            egui::Label::new(tr!(compression_quality)),
                        );
                        ui.add_enabled(
                            !options.lossless,
                            egui::Slider::new(&mut options.quality, 0..=100),
                        );
                        ui.end_row();
                    });
                ui.checkbox(&mut options.lossless, tr!(lossless_compression));
                let valid = match page_layouts(w as u32, h as u32, options) {
                    Ok(layout) => {
                        let pages = layout.len();
                        ui.small(if pages == 1 {
                            tr!(capture_single_page_summary, w, h)
                        } else {
                            tr!(capture_multiple_page_summary, w, h, pages)
                        });
                        true
                    }
                    Err(error) => {
                        ui.colored_label(ui.visuals().error_fg_color, error.to_string());
                        false
                    }
                };
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(valid, egui::Button::new(tr!(export_pdf)))
                        .clicked()
                    {
                        *action = Some(Action::Pdf);
                    }
                    cancel |= ui.button(tr!(cancel)).clicked();
                });
            });
        if !open || cancel {
            self.pdf = None;
        }
    }
}
