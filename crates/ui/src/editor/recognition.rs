use super::{message, Panel, Session, Ui};
use crate::selection::{lines, recognize, Action, Outcome, RecognitionFormat};
use egui::{pos2, vec2, Rect, TextEdit};
use image::RgbaImage;
use ritsukage_animation_editor::{CachedPixels, PixelSource};
use ritsukage_translation_core::{GlossaryTranslation, TranslationProvider, TranslationRequest};
use std::{
    sync::{
        mpsc::{self, Receiver, TryRecvError},
        Arc, Weak,
    },
    time::Duration,
};

type Lines = Vec<(String, Rect)>;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Scan {
    #[default]
    Text,
    Copy,
    Codes,
    Table,
    Formula,
    Translate,
}

#[derive(Default)]
pub(super) struct Recognition {
    task: Option<Receiver<Result<Lines, String>>>,
    settings: ritsukage_settings_core::RecognitionSettings,
    pub(super) translation: Option<String>,
    pub(super) requested: Option<Scan>,
    mode: Scan,
    format: Option<(Action, RecognitionFormat)>,
    source: Weak<CachedPixels>,
    text: String,
    glossary: String,
    candidates: Vec<Rect>,
}

impl Session {
    pub(super) fn recognition(
        &mut self,
        ui: &mut Ui,
        status: &mut String,
        directory: &std::path::Path,
    ) -> Result<(), String> {
        let rec = &mut self.recognition;
        let frame = &self.doc.frames[self.timeline.current].pixels;
        let geometry = self.doc.geometry;
        let full = Rect::from_min_size(
            pos2(0., 0.),
            vec2(geometry.width as f32, geometry.height as f32),
        );
        let area = self.canvas.selection.unwrap_or(full);
        if let Some(task) = &rec.task {
            ui.spinner();
            ui.label(tr!(editor_scan_in_progress));
            match task.try_recv() {
                Ok(result) => {
                    rec.task = None;
                    let items = result?;
                    rec.text = items
                        .iter()
                        .map(|(s, _)| s.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    if matches!(rec.mode, Scan::Text | Scan::Copy | Scan::Translate) {
                        rec.text = rec.settings.format(&rec.text);
                        if !rec.text.is_empty() {
                            if rec.mode == Scan::Translate {
                                rec.translation = Some(rec.text.clone());
                                ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                            } else if rec.mode == Scan::Copy
                                || !rec.settings.show_dialog_on_recognition
                            {
                                ui.ctx().copy_text(rec.text.clone());
                                *status = tr!(text_copied).into();
                            }
                        }
                    }
                    rec.candidates = items
                        .into_iter()
                        .filter(|(s, rect)| {
                            rect.is_positive()
                                && (s.contains('@')
                                    || s.chars().filter(char::is_ascii_digit).count() >= 7)
                        })
                        .map(|(_, r)| r)
                        .collect();
                    if rec.text.is_empty() {
                        *status = tr!(editor_scan_no_results).to_string();
                    }
                    ui.ctx().request_repaint();
                }
                Err(TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(75))
                }
                Err(TryRecvError::Disconnected) => {
                    rec.task = None;
                    return Err(tr!(editor_scan_stopped).into());
                }
            }
            return Ok(());
        }
        if self.canvas.selection.is_some() && ui.button(tr!(clear_selection)).clicked() {
            self.canvas.clear_selection();
        }
        let scan_hint = tr!(editor_scan_area_hint);
        let ocr = ui
            .button(tr!(recognize_text))
            .on_hover_text(scan_hint)
            .clicked();
        let codes = ui
            .button(tr!(editor_scan_qr_or_barcode))
            .on_hover_text(scan_hint)
            .clicked();
        if ocr || codes {
            rec.requested = Some(if codes { Scan::Codes } else { Scan::Text });
        }
        if let Some(mode) = rec.requested.take().filter(|_| ui.is_enabled()) {
            let (tx, rx) = mpsc::channel();
            rec.settings = ui
                .ctx()
                .data(|data| data.get_temp(egui::Id::unique("recognition-settings")))
                .unwrap_or_default();
            rec.mode = mode;
            rec.format = match mode {
                Scan::Table => Some(Action::Table),
                Scan::Formula => Some(Action::Formula),
                _ => None,
            }
            .map(|action| (action, RecognitionFormat::new(action)));
            let language = rec.settings.language_tag.clone();
            rec.task = Some(rx);
            rec.source = Arc::downgrade(frame);
            rec.text.clear();
            rec.candidates.clear();
            status.clear();
            self.timeline.stop();
            let pixels = Arc::clone(frame);
            let draft = self.canvas.composition();
            std::thread::spawn(move || {
                let mut src = match pixels.read() {
                    Ok(data) => data,
                    Err(err) => {
                        let _ = tx.send(Err(message(err)));
                        return;
                    }
                };
                if let Some(draft) = draft {
                    if let Err(error) = draft.render(geometry.width, geometry.height, src.to_mut())
                    {
                        let _ = tx.send(Err(error));
                        return;
                    }
                }
                let image =
                    RgbaImage::from_fn(area.width() as u32, area.height() as u32, |x, y| {
                        let offset = ((area.top() as u32 + y) * geometry.width
                            + area.left() as u32
                            + x) as usize
                            * 4;
                        image::Rgba([
                            src[offset],
                            src[offset + 1],
                            src[offset + 2],
                            src[offset + 3],
                        ])
                    });
                drop(src);
                drop(pixels);
                let result = recognize(&image, mode == Scan::Codes, &language).map(|items| {
                    if mode == Scan::Table {
                        return vec![(crate::selection::table(items), Rect::NOTHING)];
                    }
                    let mut result = lines(items);
                    for (_, bounds) in &mut result {
                        *bounds = bounds
                            .translate(area.min.to_vec2())
                            .expand(3.)
                            .intersect(full);
                    }
                    result
                });
                let _ = tx.send(result);
            });
            ui.ctx().request_repaint();
        }
        if rec.text.is_empty() {
            return Ok(());
        }
        ui.separator();
        if !rec.candidates.is_empty() && rec.source.ptr_eq(&Arc::downgrade(frame)) {
            if ui
                .button(tr!(editor_preview_mask_count, rec.candidates.len()))
                .on_hover_text(tr!(editor_mask_detection_limits))
                .clicked()
            {
                self.canvas.mosaic(&rec.candidates);
                self.panel = Panel::Draw;
            }
        }
        if let Some((action, format)) = &mut rec.format {
            format.edit(ui, *action, &mut rec.text, 208.);
            if ui.button(tr!(export_results)).clicked() {
                if let Some(Outcome::Saved(path)) = format.save(&rec.text, directory)? {
                    *status = tr!(editor_saved_to, path.display());
                }
            }
        } else {
            ui.add(
                TextEdit::multiline(&mut rec.text)
                    .desired_width(ui.available_width())
                    .desired_rows(6),
            );
        }
        if ui.button(tr!(copy_results)).clicked() {
            let text = rec
                .format
                .as_ref()
                .map_or(rec.text.as_str(), |(_, format)| {
                    format.selected_or_all(&rec.text)
                });
            ui.ctx().copy_text(text.to_owned());
        }
        if !self.animated && ui.button(tr!(translate)).clicked() {
            rec.translation = Some(rec.text.clone());
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }
        if ui.button(tr!(add_as_text_layer)).clicked() {
            self.canvas.text.clone_from(&rec.text);
            self.canvas.add_text(area.min, false)?;
            self.panel = Panel::Layer;
        }
        ui.collapsing(
            tr!(offline_glossary_translation),
            |ui| -> Result<(), String> {
                ui.add(
                    TextEdit::multiline(&mut rec.glossary)
                        .hint_text(tr!(editor_glossary_format_hint))
                        .desired_width(ui.available_width())
                        .desired_rows(3),
                );
                if ui.button(tr!(add_translated_text_layer)).clicked() {
                    let entries = rec
                        .glossary
                        .lines()
                        .filter_map(|s| s.split_once('='))
                        .map(|(a, b)| (a.trim().to_owned(), b.trim().to_owned()))
                        .filter(|(k, _)| !k.is_empty())
                        .collect::<Vec<_>>();
                    if entries.is_empty() {
                        return Err(tr!(editor_glossary_required).into());
                    }
                    let result = GlossaryTranslation::new(entries)
                        .translate(&TranslationRequest {
                            source_language: "auto".into(),
                            target_language: String::new(),
                            text: rec.text.clone(),
                        })
                        .map_err(message)?;
                    self.canvas.text = result.translated_text;
                    self.canvas.add_text(area.min, false)?;
                    self.panel = Panel::Layer;
                }
                Ok(())
            },
        )
        .body_returned
        .transpose()?;
        Ok(())
    }
}
