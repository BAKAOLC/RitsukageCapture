use super::*;
use ritsukage_recognition_core::{ocr_capabilities, RecognitionCapabilities};
use ritsukage_settings_core::RecognitionSettings;

#[derive(Default)]
pub(crate) struct OcrLanguages {
    languages: Option<RecognitionCapabilities>,
    loading: Option<Receiver<RecognitionCapabilities>>,
}

impl OcrLanguages {
    pub(crate) fn show(&mut self, ui: &mut Ui, recognition: &mut RecognitionSettings) {
        if self.languages.is_none() && self.loading.is_none() {
            let (tx, rx) = mpsc::channel();
            self.loading = Some(rx);
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let _ = tx.send(ocr_capabilities());
                ctx.request_repaint();
            });
        }
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(caps) => {
                    self.languages = Some(caps);
                    self.loading = None;
                }
                Err(TryRecvError::Empty) => {
                    ui.spinner();
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.loading = None;
                    ui.label(tr!(ocr_unavailable));
                    return;
                }
            }
        }
        let Some(caps) = &self.languages else { return };
        let current = &mut recognition.language_tag;
        let follow = tr!(follow_application);
        let label = |tag: &str| {
            let base = match tag {
                "chi_sim" => "zh-Hans",
                "chi_tra" => "zh-Hant",
                "eng" => "en",
                "jpn" => "ja",
                "kor" => "ko",
                _ => tag.split('-').next().unwrap_or(tag),
            };
            let name = language_name(base);
            if name == base {
                tag.to_owned()
            } else {
                format!("{name} ({tag})")
            }
        };
        let response = ui.add_enabled_ui(caps.available, |ui| {
            egui::ComboBox::from_id_salt("ocr-language")
                .width(ui.available_width())
                .selected_text(if current.is_empty() {
                    follow.to_owned()
                } else {
                    label(current)
                })
                .truncate()
                .show_ui(ui, |ui| {
                    ui.selectable_value(current, String::new(), follow);
                    for tag in &caps.languages {
                        ui.selectable_value(current, tag.clone(), label(tag));
                    }
                })
        });
        if let Some(reason) = &caps.reason {
            response.response.on_disabled_hover_text(reason);
        }
    }
}
