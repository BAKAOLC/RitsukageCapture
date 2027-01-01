use super::{AnimationDocument, Icon};
mod objects;
use egui::{
    emath::RectTransform, pos2, vec2, Color32, CursorIcon, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
};
use image::RgbaImage;
use ritsukage_animation_editor::{CachedPixels, PixelSource};
use ritsukage_annotation_core::{Annotation, AnnotationDocument, Point, Rect as Bounds};
use std::{
    collections::HashSet,
    sync::{Arc, Weak},
};

#[derive(Clone)]
pub(super) struct Layer {
    pub image: Arc<RgbaImage>,
    pub origin: Pos2,
    pub text: Option<String>,
    pub opacity: u8,
    pub size: [u32; 2],
    style: TextStyle,
    texture: Option<TextureHandle>,
}

#[derive(Clone)]
pub(super) struct TextStyle {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
    pub size: f32,
    pub color: [u8; 4],
}
impl Layer {
    pub fn rect(&self) -> Rect {
        Rect::from_min_size(
            self.origin,
            vec2(self.image.width() as f32, self.image.height() as f32),
        )
    }
}

enum Edit {
    Ink {
        index: usize,
        remove: usize,
        items: Vec<Annotation>,
    },
    MoveInk(usize, usize),
    StyleInk(usize, objects::Appearance),
    OffsetInk(usize, Vec2),
    Layers {
        layers: Vec<Layer>,
        ink: Option<Vec<Annotation>>,
    },
}

pub(super) struct Composition {
    ink: AnnotationDocument,
    layers: Vec<(Arc<RgbaImage>, i32, i32, u8)>,
}

impl Composition {
    pub fn render(&self, width: u32, height: u32, pixels: &mut [u8]) -> Result<(), String> {
        self.ink
            .render_rgba(width, height, pixels)
            .map_err(super::message)?;
        for (image, x, y, opacity) in &self.layers {
            ritsukage_annotation_core::overlay_opacity(
                width, height, pixels, image, *x, *y, *opacity,
            );
        }
        Ok(())
    }
}

pub(super) struct Canvas {
    pub tool: Icon,
    pub still: super::still::selection::Input,
    last_drawing: Icon,
    pub selection: Option<Rect>,
    pub color: [u8; 4],
    pub width: f32,
    pub block: u32,
    pub style: TextStyle,
    pub text: String,
    pub layers: Vec<Layer>,
    pub active: Option<usize>,
    pub apply_selected: bool,
    pub zoom: f32,
    pan: Vec2,
    fit: bool,
    ink: AnnotationDocument,
    undo: Vec<(u64, Edit)>,
    redo: Vec<(u64, Edit)>,
    revision: u64,
    next_revision: u64,
    pub adjusting_layer: bool,
    points: Vec<Pos2>,
    texture: Option<TextureHandle>,
    displayed: Weak<CachedPixels>,
    display_limit: u32,
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            tool: Icon::Pan,
            still: Default::default(),
            last_drawing: Icon::Brush,
            selection: None,
            color: [237, 57, 62, 255],
            width: 4.,
            block: 12,
            style: TextStyle {
                family: String::new(),
                bold: false,
                italic: false,
                size: 32.,
                color: [237, 57, 62, 255],
            },
            text: String::new(),
            layers: vec![],
            active: None,
            apply_selected: false,
            zoom: 1.,
            pan: Vec2::ZERO,
            fit: true,
            ink: AnnotationDocument::default(),
            undo: vec![],
            redo: vec![],
            revision: 0,
            next_revision: 0,
            adjusting_layer: false,
            points: vec![],
            texture: None,
            displayed: Weak::new(),
            display_limit: 0,
        }
    }
}

impl Canvas {
    pub fn fit(&mut self) {
        self.cancel_gesture();
        self.fit = true;
        self.still.fit_upscale = true;
        self.pan = Vec2::ZERO;
    }
    pub fn set_zoom(&mut self, value: f32) {
        self.cancel_gesture();
        self.fit = false;
        let new = value.clamp(0.001, 32.);
        self.pan *= new / self.zoom;
        self.zoom = new;
    }
    pub fn has_ink(&self) -> bool {
        !self.ink.items.is_empty()
    }
    pub fn mosaic(&mut self, areas: &[Rect]) {
        self.remember(Edit::Ink {
            index: self.ink.items.len(),
            remove: areas.len(),
            items: vec![],
        });
        for rect in areas {
            self.ink.add(Annotation::Mosaic {
                cell: self.block,
                bounds: Bounds {
                    x: rect.left(),
                    y: rect.top(),
                    width: rect.width(),
                    height: rect.height(),
                },
            });
        }
        self.tool = Icon::Mosaic;
        self.selection = None;
        self.displayed = Weak::new();
    }
    pub fn editing(&self) -> bool {
        !self.points.is_empty() || self.has_draft()
    }
    pub fn editing_gesture(&self) -> bool {
        !self.points.is_empty() || self.still.dragging()
    }
    pub fn cancel_gesture(&mut self) {
        self.points.clear();
        self.still.cancel();
    }
    pub fn has_draft(&self) -> bool {
        self.has_ink() || !self.layers.is_empty()
    }
    pub fn revision(&self) -> u64 {
        if self.has_draft() {
            self.revision
        } else {
            0
        }
    }
    pub fn composition(&self) -> Option<Composition> {
        self.has_draft().then(|| Composition {
            ink: self.ink.clone(),
            layers: self
                .layers
                .iter()
                .map(|l| {
                    (
                        l.image.clone(),
                        l.origin.x as i32,
                        l.origin.y as i32,
                        l.opacity,
                    )
                })
                .collect(),
        })
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn clear_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.adjusting_layer = false;
    }
    fn remember(&mut self, change: Edit) {
        self.redo.clear();
        self.undo.push((self.revision, change));
        self.next_revision += 1;
        self.revision = self.next_revision;
        if self.undo.len() > 16 {
            self.undo.remove(0);
        }
    }
    pub fn remember_layers(&mut self) {
        // Share immutable pixels with history, without retaining GPU textures.
        let mut layers = self.layers.clone();
        for layer in &mut layers {
            layer.texture = None;
            layer.size = [layer.image.width(), layer.image.height()];
        }
        self.remember(Edit::Layers { layers, ink: None });
    }
    pub fn clear_markup(&mut self) {
        if !self.has_draft() {
            return;
        }
        self.clear_selection();
        let mut layers = std::mem::take(&mut self.layers);
        for layer in &mut layers {
            layer.texture = None;
        }
        let ink = std::mem::take(&mut self.ink.items);
        self.remember(Edit::Layers {
            layers,
            ink: Some(ink),
        });
        self.displayed = Weak::new();
        self.trim_history();
    }
    fn trim_history(&mut self) {
        // Moving a layer shares its bitmap across snapshots. Count only pixels
        // retained exclusively by history, once per allocation.
        let mut remaining = 64 * 1024 * 1024;
        for history in [&mut self.undo, &mut self.redo] {
            let mut seen: HashSet<_> = self
                .layers
                .iter()
                .map(|layer| Arc::as_ptr(&layer.image))
                .collect();
            for idx in (0..history.len()).rev() {
                if let Edit::Layers { layers, .. } = &history[idx].1 {
                    let bytes = layers
                        .iter()
                        .filter(|layer| seen.insert(Arc::as_ptr(&layer.image)))
                        .map(|layer| layer.image.as_raw().len())
                        .sum::<usize>();
                    if bytes > remaining {
                        history.drain(..=idx);
                        break;
                    }
                    remaining -= bytes;
                }
            }
        }
    }
    pub fn replace_layer_image(&mut self, index: usize, image: RgbaImage) {
        self.remember_layers();
        let layer = &mut self.layers[index];
        layer.size = [image.width(), image.height()];
        layer.image = Arc::new(image);
        layer.texture = None;
        self.trim_history();
    }
    pub fn delete_layer(&mut self) {
        if let Some(index) = self.active.take() {
            self.cancel_gesture();
            self.remember_layers();
            self.layers.remove(index);
            self.trim_history();
        } else if let Some(index) = self.still.ink.take() {
            self.cancel_gesture();
            let item = self.ink.items.remove(index);
            self.remember(Edit::Ink {
                index,
                remove: 0,
                items: vec![item],
            });
            self.displayed = Weak::new();
        }
    }
    fn restore(&mut self, (revision, change): (u64, Edit)) -> (u64, Edit) {
        self.points.clear();
        self.adjusting_layer = false;
        self.still.ink = None;
        let inverse = match change {
            Edit::Ink {
                index,
                remove,
                items,
            } => {
                self.displayed = Weak::new();
                let count = items.len();
                let items = self
                    .ink
                    .items
                    .splice(index..index + remove, items)
                    .collect();
                Edit::Ink {
                    index,
                    remove: count,
                    items,
                }
            }
            Edit::MoveInk(from, to) => {
                self.move_ink(from, to);
                Edit::MoveInk(to, from)
            }
            Edit::StyleInk(index, style) => {
                Edit::StyleInk(index, self.replace_appearance(index, style))
            }
            Edit::OffsetInk(index, delta) => {
                self.translate_ink(index, delta);
                Edit::OffsetInk(index, -delta)
            }
            Edit::Layers { layers, ink } => {
                self.active = None;
                let ink = ink.map(|items| {
                    self.displayed = Weak::new();
                    std::mem::replace(&mut self.ink.items, items)
                });
                let mut replaced = std::mem::replace(&mut self.layers, layers);
                for layer in &mut replaced {
                    layer.texture = None;
                }
                Edit::Layers {
                    layers: replaced,
                    ink,
                }
            }
        };
        (std::mem::replace(&mut self.revision, revision), inverse)
    }
    pub fn undo(&mut self) {
        if let Some(edit) = self.undo.pop() {
            let redo = self.restore(edit);
            self.redo.push(redo);
            self.trim_history();
        }
    }
    pub fn redo(&mut self) {
        if let Some(edit) = self.redo.pop() {
            let undo = self.restore(edit);
            self.undo.push(undo);
            self.trim_history();
        }
    }
    pub fn discard(&mut self) {
        self.ink.clear();
        self.layers.clear();
        self.active = None;
        self.still.ink = None;
        self.clear_history();
        self.revision = 0;
        self.displayed = Weak::new();
        self.points.clear();
    }
    pub fn apply(
        &mut self,
        doc: &mut AnimationDocument,
        current: usize,
        selected: &[usize],
    ) -> Result<(), String> {
        let indices = if self.apply_selected && !self.has_ink() {
            selected
        } else {
            std::slice::from_ref(&current)
        };
        let layers: Vec<_> = self
            .layers
            .iter()
            .map(|l| {
                (
                    l.image.as_ref(),
                    l.origin.x as i32,
                    l.origin.y as i32,
                    l.opacity,
                )
            })
            .collect();
        doc.draw_layers(indices, &self.ink, &layers)
            .map_err(|e| e.to_string())?;
        self.discard();
        Ok(())
    }
    pub fn insert(&mut self, image: RgbaImage, origin: Pos2, text: Option<String>) {
        self.clear_selection();
        self.remember_layers();
        self.active = Some(self.layers.len());
        self.layers.push(Layer {
            size: [image.width(), image.height()],
            opacity: 255,
            style: self.style.clone(),
            image: Arc::new(image),
            origin,
            text,
            texture: None,
        });
        self.tool = Icon::Image;
    }
    pub fn add_text(&mut self, origin: Pos2, update: bool) -> Result<(), String> {
        if self.text.trim().is_empty() {
            return Err(tr!(editor_enter_text_first).into());
        }
        let image = ritsukage_annotation_core::styled_text_image(
            &self.text,
            self.style.size,
            self.style.color,
            &self.style.family,
            self.style.bold,
            self.style.italic,
        )
        .map_err(|e| e.to_string())?;
        if let Some(idx) = self.active.filter(|_| update) {
            self.replace_layer_image(idx, image);
            self.layers[idx].text = Some(self.text.clone());
            self.layers[idx].style = self.style.clone();
        } else {
            self.insert(image, origin, Some(self.text.clone()));
        }
        Ok(())
    }
    pub fn pick_layer(&mut self, idx: usize) {
        self.clear_selection();
        self.active = Some(idx);
        if let Some(text) = &self.layers[idx].text {
            self.text.clone_from(text);
            self.style.clone_from(&self.layers[idx].style);
        }
        self.tool = Icon::Image;
    }
    pub fn select_tool(&mut self, tool: Icon) {
        self.cancel_gesture();
        self.tool = tool;
        self.still.ink = None;
        if !matches!(
            tool,
            Icon::Rows | Icon::Columns | Icon::Crop | Icon::Select | Icon::Pan | Icon::Image
        ) {
            self.last_drawing = tool;
        }
        if !matches!(tool, Icon::Image | Icon::Text) {
            self.active = None;
        }
        if matches!(tool, Icon::Rows | Icon::Columns | Icon::Crop | Icon::Select) {
            self.selection = None;
        }
    }
    pub fn toggle_drawing(&mut self) {
        self.select_tool(if self.tool == Icon::Pan {
            self.last_drawing
        } else {
            Icon::Pan
        });
    }
    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.cancel_gesture();
        self.active = None;
        self.adjusting_layer = false;
        self.still.ink = None;
    }
    fn mark(&mut self, limit: Vec2) -> Result<(), String> {
        let first = self.points[0];
        let last = *self.points.last().unwrap();
        let mut rect = Rect::from_two_pos(first, last).round();
        let bounds = Bounds {
            x: rect.left(),
            y: rect.top(),
            width: rect.width(),
            height: rect.height(),
        };
        let color = self.color;
        let width = self.width;
        let point = |p: Pos2| Point { x: p.x, y: p.y };
        let item = match self.tool {
            Icon::Image => {
                if let Some(i) = self.active {
                    let origin = self.layers[i].origin;
                    let dest = (origin + (last - first)).round();
                    if dest != origin {
                        self.remember_layers();
                        self.layers[i].origin = dest;
                    }
                } else if self.still.ink.is_some() {
                    self.nudge_ink((last - first).round());
                }
                return Ok(());
            }
            Icon::Text => return self.add_text(first.round(), false),
            Icon::Select | Icon::Crop | Icon::Rows | Icon::Columns => {
                if self.tool == Icon::Rows {
                    rect.min.x = 0.;
                    rect.max.x = limit.x;
                }
                if self.tool == Icon::Columns {
                    rect.min.y = 0.;
                    rect.max.y = limit.y;
                }
                self.selection = rect.is_positive().then_some(rect);
                return Ok(());
            }
            Icon::Brush | Icon::Eraser | Icon::Highlight | Icon::Line => {
                let highlighting = self.tool == Icon::Highlight;
                let mut tint = color;
                if highlighting {
                    tint[3] = tint[3].min(100);
                }
                let points = if self.tool == Icon::Line {
                    vec![point(first), point(last)]
                } else {
                    self.points.iter().copied().map(point).collect()
                };
                Annotation::Stroke {
                    points,
                    color: tint,
                    width: if highlighting { width.max(12.) } else { width },
                    erase: self.tool == Icon::Eraser,
                }
            }
            Icon::Arrow => Annotation::Arrow {
                from: point(first),
                to: point(last),
                color,
                width,
            },
            Icon::Rectangle => Annotation::Rectangle {
                bounds,
                color,
                width,
            },
            Icon::Ellipse => Annotation::Ellipse {
                bounds,
                color,
                width,
            },
            Icon::Blur => Annotation::Blur {
                bounds,
                radius: self.block as f32,
            },
            Icon::Mosaic => Annotation::Mosaic {
                bounds,
                cell: self.block,
            },
            _ => return Ok(()),
        };
        self.remember(Edit::Ink {
            index: self.ink.items.len(),
            remove: 1,
            items: vec![],
        });
        self.ink.add(item);
        self.displayed = Weak::new();
        Ok(())
    }
    pub fn show(
        &mut self,
        ui: &mut Ui,
        doc: &AnimationDocument,
        current: usize,
        size: Vec2,
    ) -> Result<(), String> {
        self.render_frame(ui, doc, current, size, false)
    }
    pub fn show_still(
        &mut self,
        ui: &mut Ui,
        doc: &AnimationDocument,
        size: Vec2,
    ) -> Result<bool, String> {
        self.render_frame(ui, doc, 0, size, true)?;
        Ok(matches!(self.tool, Icon::Crop | Icon::Rows | Icon::Columns)
            && self.selection.is_some()
            && !self.still.dragging()
            && (super::hotkey(ui, egui::Key::Enter, false) || self.still.confirm))
    }
    fn render_frame(
        &mut self,
        ui: &mut Ui,
        doc: &AnimationDocument,
        current: usize,
        size: Vec2,
        still: bool,
    ) -> Result<(), String> {
        let (surface, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let w = doc.geometry.width;
        let h = doc.geometry.height;
        let dimensions = vec2(w as f32, h as f32);
        let source = Rect::from_min_size(Pos2::ZERO, dimensions);
        let pp = ui.ctx().pixels_per_point();
        if still && response.middle_clicked() {
            if (self.zoom - 1.).abs() < 0.0001 {
                self.fit();
            } else {
                self.set_zoom(1.);
            }
        }
        if self.fit {
            self.zoom = ((surface.width() - 24.) / dimensions.x)
                .min((surface.height() - 24.) / dimensions.y)
                .max(0.001)
                * pp;
            if still && !self.still.fit_upscale {
                self.zoom = self.zoom.min(1.);
            }
        }
        let mouse = ui.input(|i| i.pointer.interact_pos());
        if response.hovered() {
            let factor = ui.input(|i| i.zoom_delta() * (i.smooth_scroll_delta().y * 0.003).exp());
            if (factor - 1.).abs() > 0.0001 {
                let focus = mouse.unwrap_or(surface.center()) - surface.center();
                let before = self.zoom;
                self.set_zoom(before * factor);
                self.pan += focus * (1. - self.zoom / before);
            }
        }
        if response.dragged_by(egui::PointerButton::Middle)
            || (self.tool == Icon::Pan && response.dragged())
        {
            self.pan += response.drag_delta();
            self.fit = false;
        }
        let scale = self.zoom / pp;
        if still {
            let limit = ((dimensions * scale - surface.size()) * 0.5).max(Vec2::ZERO);
            self.pan = self.pan.clamp(-limit, limit);
        }
        let rect = Rect::from_center_size(surface.center() + self.pan, dimensions * scale);
        let map = RectTransform::from_to(source, rect);
        let inverse = map.inverse();
        let base = ui.painter_at(surface);
        base.rect_filled(
            surface,
            if still { 0. } else { 6. },
            ui.visuals().extreme_bg_color,
        );
        if still {
            base.rect_stroke(
                rect,
                0.,
                ui.visuals().widgets.noninteractive.bg_stroke,
                StrokeKind::Outside,
            );
            self.still
                .update(ui, &response, map, self.tool, &mut self.selection);
        }
        let visible = rect.intersect(surface);
        if visible.is_positive() {
            let painter = base.with_clip_rect(visible);
            let shade = if ui.visuals().dark_mode { 53 } else { 215 };
            painter.rect_filled(visible, 0., Color32::from_gray(shade));
            let cell = 16.;
            for y in 0..(visible.height() / cell).ceil() as usize {
                for x in ((y % 2)..(visible.width() / cell).ceil() as usize).step_by(2) {
                    let square = Rect::from_min_size(
                        visible.min + vec2(x as f32, y as f32) * cell,
                        Vec2::splat(cell),
                    );
                    painter.rect_filled(square, 0., Color32::from_gray(shade + 18));
                }
            }
            let pixels = &doc.frames[current].pixels;
            let limit = ui.input(|i| i.max_texture_side as u32);
            // Upload only as many pixels as the canvas can show. Quantize
            // the size so small changes to zoom do not re-read a disk frame.
            let display_limit = ((rect.width().max(rect.height()) * pp).ceil() as u32)
                .next_multiple_of(256)
                .min(limit)
                .min(w.max(h));
            let uv = Rect::from_min_max(Pos2::ZERO, pos2(1., 1.));
            if !self.displayed.ptr_eq(&Arc::downgrade(pixels))
                || display_limit > self.display_limit
                || display_limit < self.display_limit / 2
            {
                let mut data = pixels.read().map_err(super::message)?;
                if self.has_ink() {
                    self.ink
                        .render_rgba(w, h, data.to_mut())
                        .map_err(|e| e.to_string())?;
                }
                let img = super::timeline::sample(&data, w, h, display_limit, display_limit);
                if let Some(tex) = &mut self.texture {
                    tex.set(img, TextureOptions::LINEAR);
                } else {
                    self.texture = Some(ui.ctx().load_texture(
                        "editor-preview",
                        img,
                        TextureOptions::LINEAR,
                    ));
                }
                self.displayed = Arc::downgrade(pixels);
                self.display_limit = display_limit;
            }
            if let Some(image) = &self.texture {
                painter.image(image.id(), rect, uv, Color32::WHITE);
            }
            let accent = ui.visuals().selection.stroke.color;
            for (i, layer) in self.layers.iter_mut().enumerate() {
                let mut bounds = layer.rect();
                if self.active == Some(i) && self.tool == Icon::Image && !self.points.is_empty() {
                    bounds = bounds.translate(*self.points.last().unwrap() - self.points[0]);
                }
                let dest = map.transform_rect(bounds);
                let image = layer.texture.get_or_insert_with(|| {
                    let src = layer.image.as_ref();
                    ui.ctx().load_texture(
                        "editor-layer",
                        super::timeline::sample(src, src.width(), src.height(), limit, limit),
                        TextureOptions::LINEAR,
                    )
                });
                painter.image(
                    image.id(),
                    dest,
                    uv,
                    Color32::from_white_alpha(layer.opacity),
                );
                if self.active == Some(i) {
                    painter.rect_stroke(dest, 0., (1., accent), StrokeKind::Inside);
                }
            }
            if still {
                self.draw_selected_object(&painter, map, accent);
                if let Some(selection) = self.selection {
                    self.still.draw(&base, map, selection, self.tool, accent);
                }
            } else if let Some(selection) = self.selection {
                let dest = map.transform_rect(selection);
                let shade = if matches!(self.tool, Icon::Rows | Icon::Columns) {
                    Color32::from_rgba_unmultiplied(255, 95, 95, 75)
                } else {
                    Color32::from_rgba_unmultiplied(0, 145, 245, 35)
                };
                painter.rect_filled(dest, 0., shade);
                painter.rect_stroke(dest, 0., (1.5, accent), StrokeKind::Inside);
            }
            if let (Some(&start), Some(&end)) = (self.points.first(), self.points.last()) {
                let (start, end) = (map.transform_pos(start), map.transform_pos(end));
                let mut area = Rect::from_two_pos(start, end);
                let [r, g, b, a] = self.color;
                let stroke = Stroke::new(
                    (self.width * scale).max(1.),
                    Color32::from_rgba_unmultiplied(r, g, b, a),
                );
                match self.tool {
                    Icon::Arrow => {
                        painter.arrow(start, end - start, stroke);
                    }
                    Icon::Line => {
                        painter.line_segment([start, end], stroke);
                    }
                    Icon::Brush | Icon::Highlight | Icon::Eraser => {
                        let active = match self.tool {
                            Icon::Highlight => Stroke::new(
                                (self.width.max(12.) * scale).max(1.),
                                Color32::from_rgba_unmultiplied(r, g, b, 100),
                            ),
                            Icon::Eraser => Stroke::new(stroke.width, Color32::GRAY),
                            _ => stroke,
                        };
                        painter.line(
                            self.points.iter().map(|p| map.transform_pos(*p)).collect(),
                            active,
                        );
                    }
                    Icon::Ellipse => {
                        painter.add(Shape::ellipse_stroke(
                            area.center(),
                            area.size() * 0.5,
                            stroke,
                        ));
                    }
                    Icon::Rectangle => {
                        painter.rect_stroke(area, 0., stroke, StrokeKind::Middle);
                    }
                    Icon::Image | Icon::Text => {}
                    _ => {
                        if self.tool == Icon::Rows {
                            area.min.x = rect.left();
                            area.max.x = rect.right();
                        }
                        if self.tool == Icon::Columns {
                            area.min.y = rect.top();
                            area.max.y = rect.bottom();
                        }
                        painter.rect_stroke(area, 0., (1.5, accent), StrokeKind::Inside);
                    }
                }
            }
        }
        if !ui.is_enabled() {
            return Ok(());
        }
        if response.secondary_clicked() {
            self.clear_selection();
            return Ok(());
        }
        if still
            && matches!(
                self.tool,
                Icon::Select | Icon::Crop | Icon::Rows | Icon::Columns
            )
        {
            return Ok(());
        }
        let Some(mouse) = mouse else {
            self.points.clear();
            return Ok(());
        };
        let local = source.clamp(inverse.transform_pos(mouse));
        if response.hovered() && rect.contains(mouse) {
            ui.ctx().set_cursor_icon(match self.tool {
                Icon::Pan if response.dragged() => CursorIcon::Grabbing,
                Icon::Pan => CursorIcon::Grab,
                Icon::Image => CursorIcon::Move,
                Icon::Text => CursorIcon::Text,
                _ => CursorIcon::Crosshair,
            });
            if self.tool != Icon::Pan && ui.input(|i| i.pointer.primary_pressed()) {
                if self.tool == Icon::Image {
                    self.active = self.layers.iter().rposition(|l| l.rect().contains(local));
                    if let Some(i) = self.active {
                        self.pick_layer(i);
                    } else if still {
                        self.pick_ink_at(local, scale);
                    }
                }
                self.points = vec![local];
            }
        }
        if !self.points.is_empty() {
            let last = *self.points.last().unwrap();
            if local != last {
                if !matches!(self.tool, Icon::Brush | Icon::Highlight | Icon::Eraser) {
                    self.points.truncate(1);
                }
                self.points.push(local);
            }
            if !ui.input(|i| i.pointer.primary_down()) {
                let result = self.mark(dimensions);
                self.points.clear();
                ui.ctx().request_repaint();
                return result;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, PointerButton, RawInput};

    #[test]
    fn editing_a_still_object_preserves_undo_order_and_exported_pixels() {
        let mut canvas = Canvas::default();
        let size = vec2(32., 32.);
        canvas.select_tool(Icon::Line);
        canvas.points = vec![pos2(2., 3.), pos2(18., 3.)];
        canvas.mark(size).unwrap();
        canvas.pick_ink_at(pos2(8., 3.), 1.);
        canvas.duplicate_ink();
        canvas.nudge_ink(vec2(-10., 5.));
        let pair = canvas.ink.items.clone();
        canvas.reorder_ink(1, 0);
        assert_eq!(canvas.ink.items[0], pair[1]);
        canvas.undo();
        canvas.pick_ink_at(pos2(8., 3.), 1.);
        canvas.delete_layer();
        canvas.undo();
        assert_eq!(canvas.ink.items, pair);
        canvas.undo();
        canvas.undo();
        assert_eq!(canvas.ink.items, pair[..1]);
        canvas.redo();
        canvas.redo();
        canvas.redo();
        let mut pixels = vec![0; 32 * 32 * 4];
        canvas
            .composition()
            .unwrap()
            .render(32, 32, &mut pixels)
            .unwrap();
        assert_eq!(pixels[(3 * 32 + 8) * 4 + 3], 0);
        assert_eq!(pixels[(18 * 32 + 8) * 4 + 3], 255);
    }

    #[test]
    fn layer_gestures_and_clear_roundtrip_through_history_and_export() {
        let mut canvas = Canvas::default();
        let color = [12, 34, 56, 255];
        canvas.insert(
            RgbaImage::from_pixel(1, 1, image::Rgba(color)),
            Pos2::ZERO,
            None,
        );
        let initial = canvas.revision();
        canvas.points = vec![Pos2::ZERO, pos2(1., 0.)];
        canvas.cancel_gesture();
        assert_eq!(canvas.revision(), initial);
        canvas.points = vec![Pos2::ZERO, pos2(1., 0.)];
        canvas.mark(vec2(2., 1.)).unwrap();
        canvas.points.clear();
        let moved = canvas.revision();
        canvas.clear_markup();
        assert!(!canvas.has_draft());
        canvas.undo();
        assert_eq!(canvas.revision(), moved);
        canvas.undo();
        assert_eq!(canvas.revision(), initial);
        canvas.redo();
        let mut pixels = [0; 8];
        canvas
            .composition()
            .unwrap()
            .render(2, 1, &mut pixels)
            .unwrap();
        assert_eq!(pixels[..4], [0; 4]);
        assert_eq!(pixels[4..], color);
    }

    #[test]
    fn pointer_drag_maps_to_pixels_and_stays_a_draft_until_applied() {
        let ctx = egui::Context::default();
        let mut doc = AnimationDocument::from_rgba(RgbaImage::new(20, 20)).unwrap();
        let mut canvas = Canvas::default();
        canvas.select_tool(Icon::Brush);
        let size = Vec2::splat(220.);
        let start = pos2(40., 110.);
        let end = pos2(180., 110.);
        let mouse = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        for events in [
            vec![],
            vec![Event::PointerMoved(start), mouse(start, true)],
            vec![Event::PointerMoved(end)],
            vec![mouse(end, false)],
        ] {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| canvas.show(ui, &doc, 0, size).unwrap())
                .drop_without_applying_deltas();
        }
        assert!(canvas.has_draft());
        let center = (10 * 20 + 10) * 4;
        assert_eq!(doc.frames[0].pixels.read().unwrap()[center + 3], 0);
        canvas.apply(&mut doc, 0, &[0]).unwrap();
        assert_eq!(
            &doc.frames[0].pixels.read().unwrap()[center..center + 4],
            &canvas.color
        );
        assert!(doc.undo());
        assert_eq!(doc.frames[0].pixels.read().unwrap()[center + 3], 0);
    }
}
