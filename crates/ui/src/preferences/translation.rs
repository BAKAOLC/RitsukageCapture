use super::*;
use crate::translation::{language_picker, OcrLanguages};
use ritsukage_settings_core::{credentials, TranslationSettings};
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Default)]
pub(super) struct TranslationDraft {
    languages: OcrLanguages,
    key: String,
    pending: Option<Receiver<Result<bool, String>>>,
    status: Option<Result<bool, String>>,
}

impl CaptureApp {
    pub(super) fn reset_translation_preferences(&mut self) {
        self.settings.translation = TranslationSettings::default();
        self.preferences.translation = TranslationDraft::default();
    }

    pub(super) fn translation_preferences(&mut self, ui: &mut Ui) {
        let normal = self.settings.system.normal_weight;
        let d = &defaults().translation;
        let settings = &mut self.settings.translation;
        let draft = &mut self.preferences.translation;
        section(ui, tr!(recognize_text), |ui| {
            let r = &mut settings.recognition;
            field_row(
                ui,
                text_setting(tr!(text_layout), r.layout != d.recognition.layout, normal),
                |ui| {
                    choice(
                        ui,
                        "ocr-layout",
                        &mut r.layout,
                        &[
                            (0, tr!(auto)),
                            (1, tr!(single_line)),
                            (2, tr!(multiple_lines)),
                        ],
                    )
                },
            );
            field_row(
                ui,
                text_setting(
                    tr!(show_dialog_when),
                    r.show_dialog_on_recognition != d.recognition.show_dialog_on_recognition
                        || r.show_dialog_on_copy_selected
                            != d.recognition.show_dialog_on_copy_selected
                        || r.show_dialog_on_copy_all != d.recognition.show_dialog_on_copy_all,
                    normal,
                ),
                |ui| {
                    let mut entries = [
                        (&mut r.show_dialog_on_recognition, tr!(screenshot)),
                        (
                            &mut r.show_dialog_on_copy_selected,
                            tr!(copy_selected_pin_text),
                        ),
                        (&mut r.show_dialog_on_copy_all, tr!(copy_all_pin_text)),
                    ];
                    let selected = entries
                        .iter()
                        .filter_map(|(enabled, label)| (**enabled).then_some(*label))
                        .collect::<Vec<_>>();
                    let label = match selected.len() {
                        0 => tr!(none).to_owned(),
                        3 => tr!(all).to_owned(),
                        _ => selected.join(tr!(list_separator)),
                    };
                    dropdown("ocr-dialog")
                        .selected_text(label)
                        .width(ui.available_width())
                        .truncate()
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show_ui(ui, |ui| {
                            for (enabled, label) in &mut entries {
                                ui.checkbox(enabled, *label);
                            }
                        });
                },
            );
            field_row(
                ui,
                text_setting(
                    tr!(punctuation_processing),
                    r.punctuation != d.recognition.punctuation,
                    normal,
                ),
                |ui| {
                    choice(
                        ui,
                        "ocr-punctuation",
                        &mut r.punctuation,
                        &[
                            (0, tr!(no_action)),
                            (1, tr!(convert_to_half_width)),
                            (2, tr!(convert_to_full_width)),
                        ],
                    )
                },
            );
            field_row(
                ui,
                text_setting(
                    tr!(language),
                    r.language_tag != d.recognition.language_tag,
                    normal,
                ),
                |ui| draft.languages.show(ui, r),
            );
        });
        section(ui, tr!(translation), |ui| {
            field_row(
                ui,
                text_setting(
                    tr!(translation_mode),
                    settings.image_to_image != d.image_to_image,
                    normal,
                ),
                |ui| {
                    choice(
                        ui,
                        "translation-mode",
                        &mut settings.image_to_image,
                        &[(false, tr!(image_to_text)), (true, tr!(image_to_image))],
                    )
                },
            );
            let mut changed = field_row(
                ui,
                text_setting(tr!(service), settings.provider != d.provider, normal),
                |ui| {
                    ui.add_enabled_ui(draft.pending.is_none(), |ui| {
                        choice(
                            ui,
                            "translation-service",
                            &mut settings.provider,
                            &[
                                (0, "LibreTranslate"),
                                (1, "DeepL"),
                                (2, tr!(azure_translator)),
                                (3, tr!(openai_compatible)),
                            ],
                        )
                    })
                    .inner
                },
            );
            changed |= field_row(
                ui,
                text_setting(tr!(api_endpoint), settings.endpoint != d.endpoint, normal),
                |ui| {
                    ui.add_enabled(
                        draft.pending.is_none(),
                        egui::TextEdit::singleline(&mut settings.endpoint)
                            .desired_width(ui.available_width()),
                    )
                    .changed()
                },
            );
            if changed {
                draft.key.clear();
                draft.status = None;
            }
            if settings.provider == 2 {
                field_row(
                    ui,
                    text_setting(tr!(region), settings.region != d.region, normal),
                    |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut settings.region)
                                .desired_width(ui.available_width()),
                        )
                    },
                );
            } else if settings.provider == 3 {
                field_row(
                    ui,
                    text_setting(tr!(model), settings.model != d.model, normal),
                    |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut settings.model)
                                .desired_width(ui.available_width()),
                        )
                    },
                );
            }
            for (id, label, tag, default_tag, auto, none) in [
                (
                    "source",
                    tr!(source_language),
                    &mut settings.source_language,
                    &d.source_language,
                    true,
                    false,
                ),
                (
                    "target",
                    tr!(target_language),
                    &mut settings.target_language,
                    &d.target_language,
                    false,
                    false,
                ),
                (
                    "fallback",
                    tr!(fallback_language),
                    &mut settings.fallback_language,
                    &d.fallback_language,
                    false,
                    true,
                ),
            ] {
                field_row(
                    ui,
                    text_setting(label, *tag != *default_tag, normal),
                    |ui| language_picker(ui, id, tag, auto, none, ui.available_width()),
                );
            }
            field_row(
                ui,
                text_setting(
                    tr!(timeout_seconds),
                    settings.timeout_seconds != d.timeout_seconds,
                    normal,
                ),
                |ui| number(ui, &mut settings.timeout_seconds, 1..=300, ""),
            );
            draft.credentials(ui, settings, normal);
        });
    }
}

impl TranslationDraft {
    fn credentials(&mut self, ui: &mut Ui, settings: &mut TranslationSettings, normal: bool) {
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(result) => {
                    if let Ok(enabled) = result {
                        settings.use_api_key = enabled;
                    }
                    self.status = Some(result);
                    self.pending = None;
                }
                Err(TryRecvError::Empty) => (),
                Err(TryRecvError::Disconnected) => {
                    self.status = Some(Err(tr!(credential_store_unavailable).into()));
                    self.pending = None;
                }
            }
        }
        let mut action = None;
        ui.add_enabled_ui(self.pending.is_none(), |ui| {
            let label = text_setting(
                tr!(use_a_saved_api_key),
                settings.use_api_key != defaults().translation.use_api_key,
                normal,
            );
            ui.checkbox(&mut settings.use_api_key, label);
            row(ui, tr!(api_key), |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.key)
                        .password(true)
                        .desired_width(ui.available_width()),
                )
            });
            ui.horizontal(|ui| {
                if ui.button(tr!(save_key)).clicked() {
                    action = Some(true);
                }
                if ui.button(tr!(delete_key)).clicked() {
                    action = Some(false);
                }
            });
        });
        if let Some(save) = action {
            if let Err(error) = ritsukage_translation_core::validate_endpoint(&settings.endpoint) {
                self.status = Some(Err(error.to_string()));
            } else if save && self.key.trim().is_empty() {
                self.status = Some(Err(tr!(api_key_required).into()));
            } else {
                let (tx, rx) = mpsc::channel();
                self.pending = Some(rx);
                self.status = None;
                let secret = std::mem::take(&mut self.key);
                let account = credentials::translation_key(
                    TranslationSettings::SERVICES[settings.provider as usize],
                    &settings.endpoint,
                );
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let result = if save {
                        credentials::write(&account, &secret)
                    } else {
                        credentials::delete(&account)
                    };
                    let _ = tx.send(result.map(|_| save));
                    ctx.request_repaint();
                });
            }
        }
        if self.pending.is_some() {
            ui.spinner();
        }
        match &self.status {
            Some(Ok(true)) => {
                ui.label(tr!(api_key_saved_in_credential_store));
            }
            Some(Ok(false)) => {
                ui.label(tr!(api_key_deleted));
            }
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            None => (),
        }
    }
}
