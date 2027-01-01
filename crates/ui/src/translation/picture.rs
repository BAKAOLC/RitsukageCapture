use super::layout::{control, Icon};
use super::*;
use egui::{ColorImage, Rect, TextureHandle, TextureOptions};
use image::{imageops, RgbaImage};

// Each OCR line has its own position. Translation services may reflow or
// reorder newlines when asked to translate the entire page in one request.
pub(super) fn translate_lines(
    request: &TranslationRequest,
    service: &TranslationOptions,
    cancel: &AtomicBool,
    proxy: Option<&ProxyClient>,
) -> Result<TranslationResponse, String> {
    let lines: Vec<_> = request.text.split('\n').collect();
    let mut output = vec![String::new(); lines.len()];
    let mut languages = vec![String::new(); lines.len()];
    let stop = AtomicBool::new(false);
    let batch = lines.len().div_ceil(4).max(1);
    std::thread::scope(|scope| -> Result<(), String> {
        let mut jobs = Vec::new();
        for ((src, dst), detected) in lines
            .chunks(batch)
            .zip(output.chunks_mut(batch))
            .zip(languages.chunks_mut(batch))
        {
            let stop = &stop;
            let job = std::thread::Builder::new()
                .name("translation-line".into())
                .spawn_scoped(scope, move || -> Result<(), String> {
                    for ((text, result), language) in src.iter().zip(dst).zip(detected) {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if text.trim().is_empty() {
                            continue;
                        }
                        let line = TranslationRequest {
                            source_language: request.source_language.clone(),
                            target_language: request.target_language.clone(),
                            text: (*text).to_owned(),
                        };
                        let response =
                            service.translate_via(&line, cancel, proxy).map_err(|e| {
                                stop.store(true, Ordering::Relaxed);
                                e.to_string()
                            })?;
                        *result = response.translated_text.replace(['\r', '\n'], " ");
                        *language = response.source_language;
                    }
                    Ok(())
                })
                .map_err(|e| e.to_string())?;
            jobs.push(job);
        }
        for job in jobs {
            job.join().map_err(|_| tr!(translation_stopped))??;
        }
        Ok(())
    })?;
    let mut detected = languages
        .iter()
        .filter(|tag| !tag.is_empty() && !tag.eq_ignore_ascii_case("auto"));
    let source_language = match detected.next() {
        Some(tag) if detected.all(|other| other.eq_ignore_ascii_case(tag)) => tag.clone(),
        _ => request.source_language.clone(),
    };
    Ok(TranslationResponse {
        source_language,
        target_language: request.target_language.clone(),
        translated_text: output.join("\n"),
    })
}

pub(crate) struct TranslationSource {
    pub(super) text: String,
    pub(super) picture: Option<Picture>,
}

impl From<String> for TranslationSource {
    fn from(text: String) -> Self {
        Self {
            text,
            picture: None,
        }
    }
}

impl TranslationSource {
    pub(crate) fn scanned(text: String, pixels: Arc<RgbaImage>) -> Self {
        Self::image(text, pixels, Vec::new(), Vec::new())
    }

    pub(crate) fn image(
        text: String,
        pixels: Arc<RgbaImage>,
        regions: Vec<Rect>,
        words: Vec<Rect>,
    ) -> Self {
        Self {
            text,
            picture: Some(Picture {
                pixels,
                regions: regions.into(),
                words: words.into(),
            }),
        }
    }
}

#[derive(Clone)]
pub(super) struct Picture {
    pub(super) pixels: Arc<RgbaImage>,
    pub(super) regions: Arc<[Rect]>,
    words: Arc<[Rect]>,
}

impl Picture {
    pub(super) fn image_mode(&self) -> bool {
        !self.regions.is_empty()
    }

    pub(super) fn render(self, text: &str, cancel: &AtomicBool) -> Result<RgbaImage, String> {
        if text.split('\n').count() != self.regions.len() {
            return Err(tr!(translation_image_line_mismatch).into());
        }
        let mut bitmap = Arc::unwrap_or_clone(self.pixels);
        let area = Rect::from_min_size(
            egui::Pos2::ZERO,
            vec2(bitmap.width() as f32, bitmap.height() as f32),
        );
        let mut words = &self.words[..];
        for (bounds, line) in self.regions.iter().zip(text.split('\n')) {
            if cancel.load(Ordering::Acquire) {
                return Err(tr!(translation_stopped).into());
            }
            let rect = bounds.expand(1.).intersect(area).round();
            if !rect.is_positive() {
                continue;
            }
            let (x, y, h) = (rect.left() as u32, rect.top() as u32, rect.height() as u32);
            let count = words
                .iter()
                .take_while(|word| bounds.contains_rect(**word))
                .count();
            let color = super::background::restore(&mut bitmap, rect, &words[..count]);
            words = &words[count..];
            if line.trim().is_empty() {
                continue;
            }
            let glyphs =
                ritsukage_annotation_core::text_image(line, rect.height().clamp(24., 128.), color)
                    .map_err(|err| err.to_string())?;
            let scale =
                (rect.width() / glyphs.width() as f32).min(rect.height() / glyphs.height() as f32);
            let width = (glyphs.width() as f32 * scale).round().max(1.) as u32;
            let height = (glyphs.height() as f32 * scale).round().max(1.) as u32;
            let label = imageops::resize(&glyphs, width, height, imageops::FilterType::Triangle);
            imageops::overlay(&mut bitmap, &label, x as i64, (y + (h - height) / 2) as i64);
        }
        Ok(bitmap)
    }
}

#[derive(Default)]
pub(crate) struct ImagePreview {
    texture: Option<TextureHandle>,
    zoom: Option<f32>,
    selection: Option<((usize, usize), (usize, usize))>,
    selection_id: Option<egui::Id>,
}

fn color_image(image: &RgbaImage) -> ColorImage {
    ColorImage::from_rgba_unmultiplied([image.width() as usize, image.height() as usize], image)
}

impl ImagePreview {
    pub(super) fn reset_texture(&mut self) {
        self.texture = None;
        self.selection = None;
    }

    pub(super) fn tools(
        &mut self,
        ui: &mut Ui,
        image: &RgbaImage,
        original: &mut bool,
        translated: bool,
    ) {
        let before = *original;
        let fit = ((ui.available_height() - 32.) / image.height() as f32)
            .min(ui.available_width() / image.width() as f32)
            .clamp(0.01, 1.);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.;
            let width = ((ui.available_width() - 178.) * 0.5).max(52.);
            for (show_original, label) in
                [(false, tr!(translated)), (true, tr!(original_image_short))]
            {
                if ui
                    .add_sized(
                        [width, 30.],
                        Button::new(label)
                            .selected(*original == show_original)
                            .truncate(),
                    )
                    .clicked()
                {
                    *original = show_original;
                }
            }
            ui.add_space(4.);
            if control(ui, Icon::Copy, before || translated) {
                ui.ctx().copy_image(color_image(image));
            }

            let zoom = self.zoom.unwrap_or(fit);
            if control(ui, Icon::ZoomIn, true) {
                self.zoom = Some((zoom * 1.25).min(16.));
            }
            if control(ui, Icon::ZoomOut, true) {
                self.zoom = Some((zoom / 1.25).max(0.01));
            }
            if control(ui, Icon::Fit, true) {
                self.zoom = None;
            }
            if control(ui, Icon::Actual, true) {
                self.zoom = Some(ui.ctx().pixels_per_point().recip());
            }
        });
        if *original != before {
            self.reset_texture();
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, image: &RgbaImage, height: f32) -> Rect {
        let texture = self.texture.get_or_insert_with(|| {
            let limit = (ui.input(|i| i.max_texture_side) as u32).min(2048);
            let pixels = if image.width().max(image.height()) > limit {
                let (w, h) = image.dimensions();
                let ratio = limit as f32 / w.max(h) as f32;
                color_image(&imageops::thumbnail(
                    image,
                    (w as f32 * ratio).round().max(1.) as u32,
                    (h as f32 * ratio).round().max(1.) as u32,
                ))
            } else {
                color_image(image)
            };
            ui.ctx()
                .load_texture("recognition-preview", pixels, TextureOptions::LINEAR)
        });
        let available = vec2(ui.available_width(), height);
        let size = vec2(image.width() as f32, image.height() as f32);
        let scale = self
            .zoom
            .unwrap_or_else(|| (available / size).min_elem().min(1.));
        let rect = egui::ScrollArea::both()
            .id_salt("picture-scroll")
            .max_height(height)
            .min_scrolled_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let viewport = (size * scale).max(available);
                let (rect, _) = ui.allocate_exact_size(viewport, egui::Sense::hover());
                let rect = Rect::from_center_size(rect.center(), size * scale);
                ui.painter().image(
                    texture.id(),
                    rect,
                    Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                    egui::Color32::WHITE,
                );
                rect
            })
            .inner;
        if ui.rect_contains_pointer(rect) {
            let factor = ui.input(|i| i.zoom_delta());
            if factor != 1. {
                self.zoom = Some((scale * factor).clamp(0.01, 16.));
            }
        }
        rect
    }

    pub(crate) fn has_selection(&self, ctx: &egui::Context) -> bool {
        self.selection.is_some()
            && self
                .selection_id
                .is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    }

    pub(crate) fn select_text<'a>(
        &mut self,
        ui: &mut Ui,
        image_rect: Rect,
        dimensions: (u32, u32),
        rows: impl Iterator<Item = (&'a str, Rect)> + Clone,
    ) {
        use egui::{emath::RectTransform, Color32, FontId, Pos2};
        let area = Rect::from_min_size(Pos2::ZERO, vec2(dimensions.0 as f32, dimensions.1 as f32));
        let map = RectTransform::from_to(area, image_rect);
        let id = ui.scope_id().with("text-on-image");
        self.selection_id = Some(id);
        let response = ui.interact(
            image_rect.intersect(ui.clip_rect()),
            id,
            egui::Sense::click_and_drag(),
        );
        let typeset = |text: &str| {
            ui.painter()
                .layout_no_wrap(text.to_owned(), FontId::proportional(24.), Color32::WHITE)
        };
        let hit = |p: Pos2, nearest: bool| {
            let point = map.inverse().transform_pos(p);
            let (index, (text, rect)) = rows
                .clone()
                .enumerate()
                .filter(|(_, (line, r))| {
                    !line.is_empty() && r.is_positive() && (nearest || r.contains(point))
                })
                .min_by(|(_, (_, a)), (_, (_, b))| {
                    a.distance_sq_to_pos(point)
                        .total_cmp(&b.distance_sq_to_pos(point))
                })?;
            let layout = typeset(text);
            let row = layout.rows.first()?;
            let x = (point.x - rect.left()) / rect.width() * row.size.x;
            let column = row
                .glyphs
                .partition_point(|g| g.max_x() < x)
                .min(row.glyphs.len().saturating_sub(1));
            Some((index, column))
        };
        if response.hovered() && response.hover_pos().and_then(|p| hit(p, false)).is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        if response.double_clicked() {
            response.request_focus();
            self.selection = response
                .interact_pointer_pos()
                .and_then(|p| hit(p, false))
                .map(|(index, _)| ((index, 0), (index, usize::MAX)));
        } else if response.clicked() {
            self.selection = None;
        } else if response.dragged() {
            response.request_focus();
            let start = ui
                .input(|i| i.pointer.press_origin())
                .and_then(|p| hit(p, false));
            let end = response.interact_pointer_pos().and_then(|p| hit(p, true));
            self.selection = start.zip(end);
        }
        let Some((a, b)) = self.selection else {
            return;
        };
        let (first, last) = (a.min(b), a.max(b));
        let copy = response.has_focus()
            && ui.input(|i| {
                i.events
                    .iter()
                    .any(|event| matches!(event, egui::Event::Copy))
            });
        let mut copied = String::new();
        let fill = ui.visuals().selection.bg_fill.linear_multiply(0.35);
        for (index, (text, bounds)) in rows.enumerate().skip(first.0).take(last.0 - first.0 + 1) {
            let from = if index == first.0 { first.1 } else { 0 };
            let to = if index == last.0 {
                last.1.saturating_add(1)
            } else {
                usize::MAX
            };
            if copy {
                if index > first.0 {
                    copied.push('\n');
                }
                copied.extend(text.chars().skip(from).take(to.saturating_sub(from)));
            }
            let mut rect = map.transform_rect(bounds);
            if !ui.is_rect_visible(rect) {
                continue;
            }
            if from > 0 || to != usize::MAX {
                let layout = typeset(text);
                let Some(row) = layout.rows.first().filter(|row| row.size.x > 0.) else {
                    continue;
                };
                let x = |index: usize| {
                    rect.left()
                        + rect.width() * row.glyphs.get(index).map_or(row.size.x, |g| g.pos.x)
                            / row.size.x
                };
                let (left, right) = (x(from), x(to));
                rect.min.x = left;
                rect.max.x = right;
            }
            ui.painter().rect_filled(rect, 1., fill);
        }
        if copy && !copied.is_empty() {
            ui.ctx().copy_text(copied);
        }
    }
}
