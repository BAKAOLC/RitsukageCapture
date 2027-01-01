use crate::selection::{
    ink::{self, Mark, Styles, Tool},
    palette::{canonical, order, variants, COLUMNS},
};
use egui::{emath::RectTransform, vec2, Context, Key, Pos2, Rect, Sense, Ui, Vec2};
use ritsukage_settings_core::AnnotationSettings;
use std::sync::Arc;

pub(super) fn document_frame(ui: &Ui, area: Rect) -> std::sync::mpsc::Receiver<image::RgbaImage> {
    let (tx, rx) = std::sync::mpsc::channel();
    send_document_frame(ui, area, tx);
    rx
}

pub(super) fn send_document_frame(
    ui: &Ui,
    area: Rect,
    tx: std::sync::mpsc::Sender<image::RgbaImage>,
) {
    let wake = ui.ctx().clone();
    let callback = eframe::egui_glow::CallbackFn::new(move |info, painter| {
        let view = info.viewport_in_pixels();
        let frame = painter.read_screen_rgba(info.screen_size_px);
        let doc = image::RgbaImage::from_fn(view.width_px as u32, view.height_px as u32, |x, y| {
            let pixel = frame[(
                x as usize + view.left_px as usize,
                y as usize + view.top_px as usize,
            )];
            image::Rgba(pixel.to_srgba_unmultiplied())
        });
        if tx.send(doc).is_ok() {
            wake.request_repaint_of(egui::ViewportId::ROOT);
        }
    });
    ui.painter().add(egui::PaintCallback {
        rect: area,
        callback: Arc::new(callback),
    });
}

fn settings_id() -> egui::Id {
    egui::Id::unique("pin-annotation-options")
}
fn last_id() -> egui::Id {
    egui::Id::unique("pin-annotation-last")
}
pub(super) fn configure(ctx: &Context, settings: &AnnotationSettings) {
    ctx.data_mut(|d| {
        let stored = d.get_temp_mut_or_default::<Arc<AnnotationSettings>>(settings_id());
        if stored.as_ref() != settings {
            *stored = Arc::new(settings.clone());
        }
    });
}
pub(super) fn last_tool(ctx: &Context) -> Option<&'static str> {
    ctx.data_mut(|d| d.remove_temp::<Tool>(last_id()))
        .map(ink::tool_name)
}

pub(super) enum Edit {
    Insert(usize, Mark),
    Remove(usize),
    Replace(usize, Mark),
    Undo,
    Redo,
}

#[derive(Default)]
pub(super) struct Layer {
    pub(super) source: Option<Arc<Vec<u8>>>,
    pub marks: Vec<Mark>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
}
impl Layer {
    fn apply(&mut self, edit: Edit) -> Edit {
        match edit {
            Edit::Insert(i, mark) => {
                self.marks.insert(i, mark);
                Edit::Remove(i)
            }
            Edit::Remove(i) => Edit::Insert(i, self.marks.remove(i)),
            Edit::Replace(i, mark) => Edit::Replace(i, std::mem::replace(&mut self.marks[i], mark)),
            _ => unreachable!(),
        }
    }
    pub(super) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub(super) fn edit(
        &mut self,
        ctx: &Context,
        change: Edit,
        width: u32,
        height: u32,
        pixels: &mut Arc<Vec<u8>>,
    ) {
        match change {
            Edit::Undo => {
                let Some(change) = self.undo.pop() else {
                    return;
                };
                let reverse = self.apply(change);
                self.redo.push(reverse);
            }
            Edit::Redo => {
                let Some(change) = self.redo.pop() else {
                    return;
                };
                let reverse = self.apply(change);
                self.undo.push(reverse);
            }
            edit => {
                let reverse = self.apply(edit);
                self.undo.push(reverse);
                self.redo.clear();
            }
        }
        let source = self.source.get_or_insert_with(|| pixels.clone());
        if self.marks.is_empty() {
            *pixels = source.clone();
            return;
        }
        let old = std::mem::take(pixels);
        let mut bytes = Arc::try_unwrap(old).unwrap_or_default();
        bytes.clone_from(source.as_ref());
        let image = image::RgbaImage::from_raw(width, height, bytes).unwrap();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(width as f32, height as f32));
        *pixels = Arc::new(ink::render(ctx, &image, area, &self.marks).into_raw());
    }
}

#[derive(Default)]
pub(super) struct Brush {
    tool: Tool,
    styles: Styles,
    settings: Arc<AnnotationSettings>,
    active: bool,
    draft: Option<Mark>,
    editing: Option<usize>,
    origin: Option<Pos2>,
    writing: bool,
    focus: bool,
    icons: Option<egui::TextureHandle>,
}
impl Brush {
    pub(super) fn cancel(&mut self) {
        self.clear();
        self.active = false;
    }
    fn clear(&mut self) {
        self.draft = None;
        self.editing = None;
        self.origin = None;
        self.writing = false;
        self.focus = false;
    }
    pub(super) fn escape(&mut self) -> bool {
        let pending = self.draft.is_some();
        self.clear();
        pending
    }
    pub(super) fn writing(&self) -> bool {
        self.writing
    }
    fn begin(&mut self, ctx: &Context) {
        if self.active {
            return;
        }
        self.active = true;
        self.settings = ctx.data(|d| d.get_temp(settings_id())).unwrap_or_default();
        self.styles = Styles::from_preferences(&self.settings);
        self.tool = if self.settings.remember_pinned_tool {
            ink::from_name(&self.settings.pinned_last_tool)
        } else {
            Tool::Pen
        };
        if self.tool == Tool::Move {
            self.tool = Tool::Pen;
        }
    }
    fn select(&mut self, ctx: &Context, tool: Tool) {
        self.clear();
        self.tool = tool;
        if self.settings.remember_pinned_tool {
            ctx.data_mut(|d| d.insert_temp(last_id(), tool));
        }
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
    fn icon(&mut self, ui: &mut Ui, tool: Tool, icons: egui::TextureId) {
        let (index, label, hint) = tool.info();
        let active = canonical(self.tool) == tool || self.tool == tool;
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(28.), Sense::click());
        if active || response.hovered() {
            ui.painter().rect_filled(
                rect,
                4.,
                if active {
                    ui.visuals().selection.bg_fill
                } else {
                    ui.visuals().widgets.hovered.bg_fill
                },
            );
        }
        let tint = if active {
            ui.visuals().selection.stroke.color
        } else {
            ui.visuals().text_color()
        };
        ui.painter()
            .image(icons, rect.shrink(4.), crate::selection::uv(index), tint);
        if response.on_hover_text(format!("{label}\n{hint}")).clicked() {
            self.select(ui.ctx(), tool);
        }
    }
    pub(super) fn toolbar(&mut self, ui: &mut Ui) -> egui::TextureId {
        self.begin(ui.ctx());
        let icons = self
            .icons
            .get_or_insert_with(|| crate::selection::atlas(ui.ctx()))
            .id();
        ui.spacing_mut().interact_size.y = 28.;
        ui.spacing_mut().item_spacing.x = 2.;
        for i in order::<7>(&self.settings.tool_order) {
            for &tool in COLUMNS[i] {
                self.icon(ui, tool, icons);
            }
        }
        self.icon(ui, Tool::Adjust, icons);
        icons
    }
    pub(super) fn properties(&mut self, ui: &mut Ui) {
        let Some(icons) = self.icons.as_ref().map(egui::TextureHandle::id) else {
            return;
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            ui.spacing_mut().slider_width = 85.;
            for &variant in variants(self.tool) {
                self.icon(ui, variant, icons);
            }
            let tool = self.tool;
            if matches!(tool, Tool::DeleteStroke | Tool::Adjust | Tool::SmartErase) {
                return;
            }
            let style = &mut self.styles[tool];
            if matches!(tool, Tool::Rectangle | Tool::Ellipse) {
                ui.checkbox(&mut style.fill, tr!(fill));
            }
            if tool == Tool::Magnify {
                ui.add(
                    egui::Slider::new(&mut style.width, 1.1..=10.)
                        .suffix("×")
                        .text(tr!(zoom_factor)),
                );
                return;
            }
            if tool == Tool::Spotlight {
                let mut strength = style.width * 10.;
                if ui
                    .add(
                        egui::Slider::new(&mut strength, 0.0..=100.)
                            .integer()
                            .suffix("%")
                            .text(tr!(opacity_strength)),
                    )
                    .changed()
                {
                    style.width = strength / 10.;
                }
                return;
            }
            let (label, scale, base) = match tool {
                Tool::Number | Tool::Text | Tool::Watermark => (tr!(font_size), 3., 12.),
                Tool::Marker | Tool::Eraser => (tr!(stroke_width), 4., 5.),
                Tool::Mosaic => (tr!(color_block_size), 3., 0.),
                Tool::Blur => (tr!(radius), 1.6, 0.),
                _ => (tr!(stroke_width), 1., 0.),
            };
            let min = if tool == Tool::Mosaic { 5. } else { base + 1. };
            let max = if tool == Tool::Pen {
                self.settings.maximum_brush_thickness
            } else {
                base + 24. * scale
            };
            let mut width = style.width * scale + base;
            if ui
                .add(
                    egui::Slider::new(&mut width, min..=max)
                        .integer()
                        .text(label),
                )
                .changed()
            {
                style.width = (width - base) / scale;
            }
            if !matches!(tool, Tool::Mosaic | Tool::Blur | Tool::Eraser) {
                let mut color = style.color;
                ui.color_edit_button_srgba(&mut color);
                let n = (ui.available_width() / 23.) as usize;
                for &value in self.settings.color_palette.iter().take(n) {
                    let swatch = crate::dashboard::color(value);
                    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(19.), Sense::click());
                    ui.painter().circle(
                        rect.center(),
                        7.,
                        swatch,
                        (1., ui.visuals().weak_text_color()),
                    );
                    if swatch == color || resp.hovered() {
                        ui.painter().circle_stroke(
                            rect.center(),
                            9.,
                            (1.5, ui.visuals().selection.stroke.color),
                        );
                    }
                    if resp.clicked() {
                        color = swatch;
                    }
                }
                if color != style.color {
                    if self.settings.shared_color {
                        for tool in COLUMNS.iter().flat_map(|group| group.iter().copied()) {
                            self.styles[tool].color = color;
                            for &sub in variants(tool) {
                                self.styles[sub].color = color;
                            }
                        }
                    } else {
                        self.styles[tool].color = color;
                    }
                }
            }
        });
    }
    fn commit(&mut self, marks: &[Mark]) -> Option<Edit> {
        let draft = self.draft.take()?;
        let index = self.editing;
        self.clear();
        if matches!(draft.tool, Tool::Text | Tool::Watermark | Tool::Number)
            && draft.text.trim().is_empty()
        {
            return None;
        }
        Some(if let Some(i) = index {
            Edit::Replace(i, draft)
        } else {
            Edit::Insert(marks.len(), draft)
        })
    }
    pub(super) fn gesture(
        &mut self,
        ui: &mut Ui,
        view: RectTransform,
        marks: &[Mark],
    ) -> Option<Edit> {
        self.begin(ui.ctx());
        let (pos, pressed, down, click, double, shift, key) = ui.input(|i| {
            (
                i.pointer.latest_pos(),
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.pointer.primary_clicked(),
                i.pointer
                    .button_double_clicked(egui::PointerButton::Primary),
                i.modifiers.shift,
                i.keys_down.iter().copied().find(|k| i.key_pressed(*k)),
            )
        });
        if self.writing {
            let draft = self.draft.as_mut()?;
            let anchor = view * draft.points[0];
            let inset = ui.max_rect().shrink(2.);
            let size = vec2(inset.width().min(280.), inset.height().min(68.));
            let rect = Rect::from_min_size(anchor.min(inset.max - size).max(inset.min), size);
            let submit = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));
            let resp = ui.put(
                rect,
                egui::TextEdit::multiline(&mut draft.text)
                    .desired_rows(2)
                    .desired_width(size.x),
            );
            if self.focus {
                resp.request_focus();
                self.focus = false;
            } else if submit || resp.clicked_elsewhere() {
                return self.commit(marks);
            }
            return None;
        }
        if shift {
            if let Some(k) = key {
                let tool = match k {
                    Key::Num0 => Tool::Spotlight,
                    Key::Num1 => Tool::Rectangle,
                    Key::Num2 => Tool::Polyline,
                    Key::Num3 => Tool::Arrow,
                    Key::Num4 => Tool::Number,
                    Key::Num5 => Tool::Pen,
                    Key::Num6 => Tool::Marker,
                    Key::Num7 => Tool::Mosaic,
                    Key::Num8 => Tool::Text,
                    Key::Num9 => Tool::Eraser,
                    _ => self.tool,
                };
                if tool != self.tool {
                    self.select(ui.ctx(), tool);
                }
            }
        }
        let screen = pos?;
        let bounds = *view.from();
        let inside = view.to().contains(screen);
        let pt = bounds.clamp(view.inverse() * screen);
        if inside {
            ui.ctx().set_cursor_icon(if self.tool == Tool::Text {
                egui::CursorIcon::Text
            } else if self.tool == Tool::Adjust {
                egui::CursorIcon::Move
            } else {
                egui::CursorIcon::Crosshair
            });
        }
        if pressed && inside && self.draft.is_none() {
            if matches!(self.tool, Tool::Adjust | Tool::DeleteStroke) {
                let index = marks.iter().rposition(|m| m.near(pt))?;
                if self.tool == Tool::DeleteStroke {
                    return Some(Edit::Remove(index));
                }
                self.draft = Some(marks[index].clone());
                self.editing = Some(index);
                self.origin = Some(pt);
            } else {
                let style = self.styles[self.tool];
                let text = if self.tool == Tool::Number {
                    let first = u32::from(!self.settings.number_starts_at_zero);
                    let n = if self.settings.global_number_counter {
                        ui.ctx().data_mut(|d| {
                            let next =
                                d.get_temp_mut_or_default::<u32>(egui::Id::unique("pin-number"));
                            *next += 1;
                            first + *next - 1
                        })
                    } else {
                        marks
                            .iter()
                            .filter(|m| m.tool == Tool::Number)
                            .filter_map(|m| m.text.parse::<u32>().ok())
                            .max()
                            .map_or(first, |n| n.saturating_add(1))
                    };
                    n.to_string()
                } else {
                    String::new()
                };
                self.draft = Some(Mark {
                    options: (&*self.settings).into(),
                    tool: self.tool,
                    points: vec![pt],
                    width: style.width,
                    color: style.color,
                    fill: style.fill,
                    text,
                });
                if matches!(self.tool, Tool::Text | Tool::Watermark) {
                    self.writing = true;
                    self.focus = true;
                    ui.ctx().request_repaint();
                    return None;
                }
            }
        }
        let mark = self.draft.as_mut()?;
        if let (Some(i), Some(from)) = (self.editing, self.origin) {
            if double
                && matches!(
                    mark.tool,
                    Tool::Text | Tool::Number | Tool::Watermark | Tool::Arrow
                )
            {
                self.writing = true;
                self.focus = true;
                ui.ctx().request_repaint();
                return None;
            }
            let limit = Rect::from_points(&marks[i].points);
            let delta = (pt - from).clamp(
                (bounds.min - limit.min).min(Vec2::ZERO),
                (bounds.max - limit.max).max(Vec2::ZERO),
            );
            for (p, start) in mark.points.iter_mut().zip(&marks[i].points) {
                *p = *start + delta;
            }
            if !down {
                if delta == Vec2::ZERO {
                    self.clear();
                    return None;
                }
                return self.commit(marks);
            }
        } else if self.tool == Tool::Polyline {
            mark.update(pt, shift, bounds);
            if double || key == Some(Key::Enter) {
                return self.commit(marks);
            }
            if click && inside && !(mark.points.len() == 2 && mark.points[0] == pt) {
                mark.points.push(pt);
            }
        } else {
            mark.update(pt, shift, bounds);
            if !down {
                return self.commit(marks);
            }
        }
        mark.preview(ui.painter(), view);
        None
    }
}

#[cfg(test)]
#[test]
fn annotation_history_restores_source_pixels_and_reapplies_marks() {
    let mut layer = Layer::default();
    let original = Arc::new(vec![255; 16 * 16 * 4]);
    let mut pixels = original.clone();
    let ctx = Context::default();
    let mark = Mark {
        options: (&AnnotationSettings::default()).into(),
        tool: Tool::Rectangle,
        points: vec![egui::pos2(3., 3.), egui::pos2(13., 13.)],
        width: 1.,
        color: egui::Color32::RED,
        fill: true,
        text: String::new(),
    };
    layer.edit(&ctx, Edit::Insert(0, mark), 16, 16, &mut pixels);
    assert_eq!(&pixels[544..548], &[255, 0, 0, 255]);
    layer.edit(&ctx, Edit::Undo, 16, 16, &mut pixels);
    assert_eq!(pixels, original);
    layer.edit(&ctx, Edit::Redo, 16, 16, &mut pixels);
    assert_eq!(&pixels[544..548], &[255, 0, 0, 255]);
}
