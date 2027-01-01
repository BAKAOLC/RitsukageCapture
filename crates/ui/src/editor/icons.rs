use egui::{
    pos2, vec2, Button, ColorImage, Image, Rect, Response, Role, Sense, StrokeKind, TextStyle,
    TextureHandle, TextureOptions, Ui, Vec2, WidgetInfo,
};

// The editor uses 48 px cells on a 9 × 5 grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Icon {
    New,
    Open,
    Save,
    Undo,
    Redo,
    Blank,
    Import,
    Duplicate,
    Delete,
    Earlier,
    Later,
    Image,
    Text,
    Select,
    Brush,
    Eraser,
    Line,
    Arrow,
    Rectangle,
    Ellipse,
    Resize,
    Crop,
    Rotate,
    FlipX,
    FlipY,
    Mosaic,
    Blur,
    Effects,
    Fit,
    Actual,
    Out,
    In,
    Pan,
    Panel,
    First,
    Previous,
    Play,
    Pause,
    Next,
    Last,
    Rows,
    Columns,
    Copy,
    Pin,
    Highlight,
}

impl Icon {
    pub(crate) fn button(self, ui: &mut Ui, label: &str) -> bool {
        self.show(ui, label, false, true).clicked()
    }
    pub(super) fn image(self, ui: &Ui, side: f32) -> Image<'static> {
        let id = egui::Id::unique("editor-toolbar");
        let texture = ui
            .ctx()
            .data_mut(|d| d.get_temp::<TextureHandle>(id))
            .unwrap_or_else(|| {
                let img = image::load_from_memory(include_bytes!("tools.png"))
                    .unwrap()
                    .into_rgba8();
                let tex = ui.ctx().load_texture(
                    "editor-tools",
                    ColorImage::from_rgba_unmultiplied([432, 240], &img),
                    TextureOptions::LINEAR,
                );
                ui.ctx().data_mut(|d| d.insert_temp(id, tex.clone()));
                tex
            });
        let n = self as u8;
        let uv = Rect::from_min_size(
            pos2(f32::from(n % 9) / 9., f32::from(n / 9) / 5.),
            vec2(1. / 9., 1. / 5.),
        );
        Image::new((texture.id(), Vec2::splat(side))).uv(uv)
    }
    pub(super) fn tile(self, ui: &mut Ui, label: &str, selected: bool, enabled: bool) -> Response {
        self.ribbon_button(ui, label, selected, enabled, false)
    }
    pub(super) fn ribbon_button(
        self,
        ui: &mut Ui,
        label: &str,
        selected: bool,
        enabled: bool,
        compact: bool,
    ) -> Response {
        ui.add_enabled(enabled, |ui: &mut Ui| {
            let text = (!compact).then(|| {
                ui.painter().layout_no_wrap(
                    label.to_owned(),
                    TextStyle::Button.resolve(ui.style()),
                    egui::Color32::PLACEHOLDER,
                )
            });
            let width = text
                .as_ref()
                .map_or(30., |text| (text.size().x + 13.).max(56.));
            let size = vec2(width, 60.);
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            response.widget_info(|| {
                WidgetInfo::selected(Role::Button, ui.is_enabled(), selected, label)
            });
            if ui.is_rect_visible(rect) {
                let style = ui.style().interact_selectable(&response, selected);
                if selected
                    || response.hovered()
                    || response.has_focus()
                    || response.is_pointer_button_down_on()
                {
                    ui.painter().rect(
                        rect,
                        style.corner_radius,
                        style.weak_bg_fill,
                        style.bg_stroke,
                        StrokeKind::Inside,
                    );
                }
                let center = if compact {
                    rect.center()
                } else {
                    rect.center_top() + vec2(0., 18.)
                };
                let tint = style.text_color();
                let side = if compact { 20. } else { 24. };
                self.image(ui, side)
                    .tint(tint)
                    .paint_at(ui, Rect::from_center_size(center, Vec2::splat(side)));
                if let Some(text) = text {
                    ui.painter().galley(
                        rect.center_top() + vec2(-text.size().x * 0.5, 36.),
                        text,
                        tint,
                    );
                }
            }
            if compact {
                response.on_hover_text(label)
            } else {
                response
            }
        })
    }
    pub(crate) fn show(self, ui: &mut Ui, label: &str, selected: bool, enabled: bool) -> Response {
        let image = self.image(ui, 17.);
        let button = if label.is_empty() {
            Button::image(image)
        } else {
            Button::image_and_text(image, label)
        };
        ui.add_enabled(
            enabled,
            button
                .frame_when_inactive(!label.is_empty())
                .image_tint_follows_text_color(true)
                .selected(selected),
        )
    }
}
