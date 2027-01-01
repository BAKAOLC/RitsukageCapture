use crate::selection::{ReadAloud, SpokenText};
mod background;
mod languages;
mod layout;
mod picture;
mod pin;
use egui::{
    vec2, Align, Button, ComboBox, Layout, RichText, ScrollArea, TextEdit, Ui, ViewportCommand,
    WindowLevel,
};
pub(crate) use languages::OcrLanguages;
use picture::Picture;
pub(crate) use picture::{ImagePreview, TranslationSource};
pub(crate) use pin::{pin_settings, PinTranslation};
use ritsukage_recognition_core::{RecognitionKind, RecognitionRequest};
use ritsukage_settings_core::network::NetworkSettings;
use ritsukage_settings_core::{credentials, TranslationSettings};
use ritsukage_translation_core::{
    GlossaryTranslation, ProxyClient, TranslationOptions, TranslationProviderKind as Service,
    TranslationRequest, TranslationResponse, MAX_INPUT_LENGTH,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
    time::{Duration, Instant},
};

fn language_options() -> [(&'static str, &'static str); 22] {
    [
        ("auto", tr!(auto_detect)),
        ("", tr!(none)),
        ("en", tr!(english)),
        ("zh", tr!(chinese)),
        ("zh-Hans", tr!(simplified_chinese)),
        ("zh-Hant", tr!(traditional_chinese)),
        ("ja", tr!(japanese)),
        ("ko", tr!(korean)),
        ("fr", tr!(french)),
        ("de", tr!(german)),
        ("es", tr!(spanish)),
        ("it", tr!(italian)),
        ("pt", tr!(portuguese)),
        ("ru", tr!(russian)),
        ("ar", tr!(arabic)),
        ("hi", tr!(hindi)),
        ("nl", tr!(dutch)),
        ("pl", tr!(polish)),
        ("tr", tr!(turkish)),
        ("uk", tr!(ukrainian)),
        ("vi", tr!(vietnamese)),
        ("th", tr!(thai)),
    ]
}

fn provider(index: u8) -> Service {
    match index {
        1 => Service::DeepL,
        2 => Service::Azure,
        3 => Service::OpenAiCompatible,
        _ => Service::LibreTranslate,
    }
}

fn service_from(settings: &TranslationSettings) -> TranslationOptions {
    TranslationOptions {
        provider: provider(settings.provider),
        endpoint: settings.endpoint.clone(),
        region: (!settings.region.is_empty()).then(|| settings.region.clone()),
        model: (!settings.model.is_empty()).then(|| settings.model.clone()),
        timeout_seconds: settings.timeout_seconds,
        api_key: None,
    }
}

fn connect(
    settings: &TranslationSettings,
    options: &mut TranslationOptions,
    network: &NetworkSettings,
) -> Result<Option<ProxyClient>, String> {
    let proxy = ProxyClient::configured(network)?;
    if settings.use_api_key
        && options.endpoint.trim() == settings.endpoint.trim()
        && options.provider == provider(settings.provider)
        && options.api_key.as_deref().is_none_or(str::is_empty)
    {
        let account = credentials::translation_key(
            TranslationSettings::SERVICES[settings.provider as usize],
            &settings.endpoint,
        );
        options.api_key = Some(
            credentials::read(&account)?
                .filter(|key| !key.trim().is_empty())
                .ok_or(tr!(translation_saved_key_missing))?,
        );
    }
    Ok(proxy)
}

fn same_language(first: &str, second: &str) -> bool {
    if first.eq_ignore_ascii_case(second) {
        return true;
    }
    let mut a = first.split(['-', '_']);
    let mut b = second.split(['-', '_']);
    let base = a.next().unwrap_or_default();
    if !base.eq_ignore_ascii_case(b.next().unwrap_or_default()) {
        return false;
    }
    match (a.find(|s| s.len() == 4), b.find(|s| s.len() == 4)) {
        (None, None) => !base.eq_ignore_ascii_case("zh"),
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => false,
    }
}

fn service_options() -> [(Option<Service>, &'static str); 5] {
    [
        (None, tr!(offline_glossary)),
        (Some(Service::LibreTranslate), "LibreTranslate"),
        (Some(Service::DeepL), "DeepL"),
        (Some(Service::Azure), tr!(azure_translator)),
        (
            Some(Service::OpenAiCompatible),
            tr!(openai_compatible_endpoint),
        ),
    ]
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Preferences {
    offline: bool,
    service: TranslationOptions,
    source: String,
    target: String,
    fallback: String,
    glossary: String,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            offline: true,
            service: TranslationOptions::default(),
            source: "auto".into(),
            target: "zh".into(),
            fallback: "en".into(),
            glossary: String::new(),
        }
    }
}

enum Output {
    Recognized(TranslationSource),
    Translated(
        TranslationResponse,
        Option<Result<image::RgbaImage, String>>,
    ),
}

struct Job {
    rx: Receiver<Result<Output, String>>,
    cancel: Arc<AtomicBool>,
    deadline: Option<Instant>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub(crate) struct TranslationTool {
    prefs: Preferences,
    applied: Option<TranslationSettings>,
    original: bool,
    picture: Option<Picture>,
    rendered: Option<image::RgbaImage>,
    preview: ImagePreview,
    text: String,
    result: String,
    status: String,
    failed: bool,
    offer_fallback: bool,
    expanded: bool,
    topmost: Option<bool>,
    job: Option<Job>,
    speech: ReadAloud,
    detected: String,
    auto_translate: bool,
    split_ratio: Option<f32>,
}

pub(crate) fn language_name(tag: &str) -> &str {
    language_options()
        .iter()
        .find(|(code, _)| tag.eq_ignore_ascii_case(code))
        .map_or(tag, |(_, name)| *name)
}

pub(crate) fn language_picker(
    ui: &mut Ui,
    label: &str,
    tag: &mut String,
    auto: bool,
    none: bool,
    width: f32,
) -> bool {
    let mut changed = false;
    ComboBox::from_id_salt(label)
        .width(width)
        .truncate()
        .selected_text(language_name(tag).to_owned())
        .show_ui(ui, |ui| {
            ui.label(tr!(custom_language_code));
            changed |= ui
                .add(TextEdit::singleline(tag).desired_width(110.).char_limit(64))
                .changed();
            ui.separator();
            for (code, name) in language_options() {
                if (code == "auto" && !auto) || (code.is_empty() && !none) {
                    continue;
                }
                changed |= ui.selectable_value(tag, code.to_owned(), name).changed();
            }
        });
    changed
}

pub(crate) fn ocr_language(source: &str, fallback: String) -> String {
    if source.is_empty() || source.eq_ignore_ascii_case("auto") {
        return fallback;
    }
    let caps = ritsukage_recognition_core::ocr_capabilities();
    let requested = if caps.backend == "tesseract" {
        ritsukage_recognition_core::tess_language(source)
    } else {
        source.to_owned()
    };
    caps.languages
        .into_iter()
        .find(|tag| same_language(&requested, tag))
        .unwrap_or(fallback)
}

fn recognize_file(path: &Path, settings: &TranslationSettings) -> Result<Output, String> {
    if fs::metadata(path).map_err(|e| e.to_string())?.len() > 64 * 1024 * 1024 {
        return Err(tr!(translation_image_too_large).into());
    }
    let request = RecognitionRequest {
        kind: RecognitionKind::Ocr,
        encoded_image: fs::read(path).map_err(|e| e.to_string())?,
        language: None,
    };
    let image = ritsukage_recognition_core::decode_image(&request)
        .map_err(|e| e.to_string())?
        .into_rgba8();
    drop(request);
    scan_image(Arc::new(image), settings).map(Output::Recognized)
}

fn scan_image(
    image: Arc<image::RgbaImage>,
    settings: &TranslationSettings,
) -> Result<TranslationSource, String> {
    let language = ocr_language(
        &settings.source_language,
        settings.recognition.language_tag.clone(),
    );
    let items = crate::selection::recognize(&image, false, &language)?;
    let words = if settings.image_to_image {
        items
            .iter()
            .map(|item| {
                let [x, y, w, h] = item.bounds;
                egui::Rect::from_min_size(egui::pos2(x, y), vec2(w, h))
            })
            .collect()
    } else {
        Vec::new()
    };
    let (lines, regions): (Vec<_>, Vec<_>) = crate::selection::lines(items).into_iter().unzip();
    let text = lines.join("\n");
    if text.trim().is_empty() {
        return Err(tr!(translation_image_no_text).into());
    }
    Ok(if settings.image_to_image {
        TranslationSource::image(text, image, regions, words)
    } else {
        TranslationSource::scanned(settings.recognition.format(&text), image)
    })
}

fn glossary(text: &str) -> Result<GlossaryTranslation, String> {
    let mut entries = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let Some((term, value)) = line
            .split_once('=')
            .filter(|(term, _)| !term.trim().is_empty())
        else {
            return Err(tr!(translation_glossary_invalid_line, index + 1));
        };
        entries.push((term.trim().to_owned(), value.trim().to_owned()));
    }
    Ok(GlossaryTranslation::new(entries))
}

impl TranslationTool {
    pub(crate) fn window_size(&self) -> ([f32; 2], [f32; 2]) {
        match &self.picture {
            None => ([960., 600.], [720., 420.]),
            Some(p) if p.image_mode() => ([1100., 720.], [720., 480.]),
            Some(_) => ([780., 720.], [720., 480.]),
        }
    }

    pub(crate) fn stop_speech(&mut self) {
        self.speech = ReadAloud::default();
    }

    pub(crate) fn set_text(&mut self, source: impl Into<TranslationSource>) {
        self.accept_source(source.into());
        self.auto_translate = !self.text.trim().is_empty();
        self.applied = None;
    }

    fn accept_source(&mut self, source: TranslationSource) {
        self.invalidate();
        self.text = source.text;
        self.picture = source.picture;
        self.preview = ImagePreview::default();
        self.original = false;
    }

    fn invalidate(&mut self) {
        self.speech.stop();
        self.detected.clear();
        self.job = None;
        self.status.clear();
        self.result.clear();
        if self.rendered.take().is_some() {
            self.preview.reset_texture();
        }
        self.offer_fallback = false;
        self.failed = false;
    }

    fn fail(&mut self, message: String) {
        self.job = None;
        self.auto_translate = false;
        self.status = message;
        self.failed = true;
    }

    fn start(
        &mut self,
        timeout: Option<Duration>,
        work: impl FnOnce(&AtomicBool) -> Result<Output, String> + Send + 'static,
    ) {
        self.invalidate();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let token = cancel.clone();
        match std::thread::Builder::new()
            .name("translation".into())
            .spawn(move || {
                let _ = tx.send(work(&token));
            }) {
            Ok(_) => {
                self.job = Some(Job {
                    rx,
                    cancel,
                    deadline: timeout.map(|t| Instant::now() + t),
                })
            }
            Err(error) => self.fail(error.to_string()),
        }
    }

    fn run(&mut self, settings: &TranslationSettings, network: &NetworkSettings) {
        if self.prefs.offline && self.prefs.glossary.trim().is_empty() {
            self.expanded = true;
            self.fail(tr!(translation_glossary_or_service_required).into());
            return;
        }
        if !self.prefs.offline && self.prefs.service.endpoint.trim().is_empty() {
            self.expanded = true;
            self.fail(tr!(translation_endpoint_required).into());
            return;
        }
        if !self.prefs.offline
            && !self.picture.as_ref().is_some_and(Picture::image_mode)
            && !self.prefs.source.eq_ignore_ascii_case("auto")
            && same_language(&self.prefs.source, &self.prefs.target)
            && !self.prefs.fallback.is_empty()
        {
            self.prefs.target.clone_from(&self.prefs.fallback);
        }
        let request = TranslationRequest {
            source_language: self.prefs.source.trim().into(),
            target_language: self.prefs.target.trim().into(),
            text: self.text.clone(),
        };
        let picture = self.picture.as_ref().filter(|p| p.image_mode()).cloned();
        let image_mode = picture.is_some();
        if picture
            .as_ref()
            .is_some_and(|p| p.regions.len() != request.text.split('\n').count())
        {
            self.fail(tr!(translation_preserve_line_count).into());
            return;
        }
        let complete = move |response: TranslationResponse, cancel: &AtomicBool| {
            let rendered = picture.map(|p| p.render(&response.translated_text, cancel));
            Output::Translated(response, rendered)
        };
        if self.prefs.offline {
            let terms = self.prefs.glossary.clone();
            self.start(None, move |cancel| {
                glossary(&terms)?
                    .translate_cancelable(&request, cancel)
                    .map(|r| complete(r, cancel))
                    .map_err(|e| e.to_string())
            });
        } else {
            let mut options = self.prefs.service.clone();
            let network = network.clone();
            let fallback = self.prefs.fallback.trim().to_owned();
            let settings = settings.clone();
            self.start(
                (!image_mode).then(|| Duration::from_secs(options.timeout_seconds * 2)),
                move |cancel| {
                    let proxy = connect(&settings, &mut options, &network)?;
                    let mut response = if image_mode {
                        picture::translate_lines(&request, &options, cancel, proxy.as_ref())?
                    } else {
                        options
                            .translate_via(&request, cancel, proxy.as_ref())
                            .map_err(|e| e.to_string())?
                    };
                    if !image_mode
                        && !fallback.is_empty()
                        && !same_language(&fallback, &response.target_language)
                        && same_language(&response.source_language, &response.target_language)
                    {
                        let alternate = TranslationRequest {
                            target_language: fallback,
                            ..request
                        };
                        response = options
                            .translate_via(&alternate, cancel, proxy.as_ref())
                            .map_err(|e| e.to_string())?;
                    }
                    Ok(complete(response, cancel))
                },
            );
        }
    }

    fn poll(&mut self, ui: &Ui) {
        let Some(job) = &self.job else {
            return;
        };
        let message = match job.rx.try_recv() {
            Ok(message) => message,
            Err(TryRecvError::Disconnected) => Err(tr!(translation_task_interrupted).into()),
            Err(TryRecvError::Empty) if job.deadline.is_some_and(|t| Instant::now() >= t) => {
                Err(tr!(translation_timed_out).into())
            }
            Err(TryRecvError::Empty) => {
                ui.ctx().request_repaint_after(Duration::from_millis(75));
                return;
            }
        };
        self.job = None;
        match message {
            Err(message) => self.fail(message),
            Ok(Output::Recognized(text)) => {
                self.accept_source(text);
            }
            Ok(Output::Translated(response, rendered)) => {
                self.speech.stop();
                self.prefs.target.clone_from(&response.target_language);
                self.detected.clone_from(&response.source_language);
                self.offer_fallback = !self.prefs.offline
                    && !self.prefs.fallback.is_empty()
                    && !self
                        .prefs
                        .fallback
                        .eq_ignore_ascii_case(&response.target_language)
                    && response
                        .source_language
                        .eq_ignore_ascii_case(&response.target_language);
                self.result = response.translated_text;
                self.status = if self.prefs.offline {
                    if self.result == self.text {
                        tr!(translation_glossary_no_matches).into()
                    } else {
                        tr!(translation_glossary_applied).into()
                    }
                } else if self.prefs.source == "auto" && response.source_language != "auto" {
                    tr!(
                        translation_complete_with_language,
                        language_name(&response.source_language)
                    )
                } else {
                    tr!(translation_complete).into()
                };
                if let Some(rendered) = rendered {
                    match rendered {
                        Ok(image) => {
                            self.rendered = Some(image);
                            self.preview.reset_texture();
                            self.original = false;
                        }
                        Err(error) => self.fail(error),
                    }
                }
            }
        }
    }

    fn file(&mut self, save: bool) -> Result<(), String> {
        let dialog = rfd::FileDialog::new().add_filter(tr!(translation_settings), &["json"]);
        if save {
            let Some(path) = dialog.set_file_name(tr!(translation_filename)).save_file() else {
                return Ok(());
            };
            let data = serde_json::to_vec_pretty(&self.prefs).map_err(|e| e.to_string())?;
            fs::write(path, data).map_err(|e| e.to_string())?;
            self.status = tr!(translation_settings_exported).into();
        } else {
            let Some(path) = dialog.pick_file() else {
                return Ok(());
            };
            let bytes = fs::read(path).map_err(|e| e.to_string())?;
            let mut prefs: Preferences =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            prefs.service.api_key = None;
            prefs.service.timeout_seconds = prefs.service.timeout_seconds.clamp(1, 300);
            self.invalidate();
            self.prefs = prefs;
            self.expanded = true;
            self.status = tr!(translation_settings_imported).into();
        }
        Ok(())
    }

    fn settings(&mut self, ui: &mut Ui) {
        let mut selected = (!self.prefs.offline).then_some(self.prefs.service.provider);
        let old = selected;
        let mut action = None;
        ui.horizontal(|ui| {
            ui.label(tr!(translation_service));
            ComboBox::from_id_salt("service")
                .width(155.)
                .selected_text(
                    service_options()
                        .iter()
                        .find(|(kind, _)| *kind == selected)
                        .map_or(tr!(offline_glossary), |(_, label)| *label),
                )
                .show_ui(ui, |ui| {
                    for (kind, label) in service_options() {
                        ui.selectable_value(&mut selected, kind, label);
                    }
                });
            if old != selected {
                self.invalidate();
                self.prefs.offline = selected.is_none();
                if let Some(provider) = selected {
                    if provider != self.prefs.service.provider {
                        self.prefs.service = TranslationOptions {
                            provider,
                            ..Default::default()
                        };
                    }
                }
                self.expanded = true;
            }
            if ui.button(tr!(import_glossary)).clicked() {
                action = Some(false);
            }
            if ui
                .button(tr!(export_glossary))
                .on_hover_text(tr!(translation_export_hint))
                .clicked()
            {
                action = Some(true);
            }
            if self.picture.is_some() {
                ui.label(tr!(fallback));
            }
            if self.picture.is_some()
                && language_picker(ui, "fallback", &mut self.prefs.fallback, false, true, 120.)
            {
                self.invalidate();
            }
        });
        if let Some(save) = action {
            if let Err(e) = self.file(save) {
                self.fail(e);
            }
        }
        if !self.expanded {
            return;
        }
        let mut changed = false;
        egui::Frame::group(ui.style())
            .inner_margin(8)
            .show(ui, |ui| {
                if self.prefs.offline {
                    ScrollArea::vertical()
                        .id_salt("glossary")
                        .max_height(65.)
                        .min_scrolled_height(55.)
                        .show(ui, |ui| {
                            changed |= ui
                                .add(
                                    TextEdit::multiline(&mut self.prefs.glossary)
                                        .desired_rows(3)
                                        .desired_width(f32::INFINITY)
                                        .hint_text(tr!(translation_glossary_example)),
                                )
                                .on_hover_text(tr!(translation_glossary_hint))
                                .changed();
                        });
                } else {
                    let service = &mut self.prefs.service;
                    ui.horizontal(|ui| {
                        ui.label(tr!(service_endpoint));
                        if ui
                            .add(
                                TextEdit::singleline(&mut service.endpoint)
                                    .desired_width(ui.available_width())
                                    .hint_text(tr!(translation_endpoint_hint)),
                            )
                            .changed()
                        {
                            service.api_key = None;
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr!(api_key));
                        let key = service.api_key.get_or_insert_with(String::new);
                        changed |= ui
                            .add(
                                TextEdit::singleline(key)
                                    .password(true)
                                    .desired_width(145.)
                                    .hint_text(tr!(this_session_only)),
                            )
                            .changed();
                        if ui.small_button(tr!(clear)).clicked() {
                            key.clear();
                            changed = true;
                        }
                        let extra = match service.provider {
                            Service::Azure => Some((tr!(region), &mut service.region)),
                            Service::OpenAiCompatible => Some((tr!(model), &mut service.model)),
                            _ => None,
                        };
                        if let Some((label, value)) = extra {
                            ui.label(label);
                            changed |= ui
                                .add(
                                    TextEdit::singleline(value.get_or_insert_with(String::new))
                                        .desired_width(125.),
                                )
                                .changed();
                        }
                        ui.label(tr!(timeout));
                        changed |= ui
                            .add(
                                egui::DragValue::new(&mut service.timeout_seconds)
                                    .range(1..=300)
                                    .suffix(tr!(seconds_suffix)),
                            )
                            .changed();
                    });
                    if service.endpoint.trim().starts_with("http://") {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            tr!(translation_insecure_http_warning),
                        );
                    }
                }
            });
        if changed {
            self.invalidate();
        }
    }

    fn sync(&mut self, settings: &TranslationSettings) {
        if self.applied.as_ref() == Some(settings) {
            return;
        }
        self.invalidate();
        self.prefs.source.clone_from(&settings.source_language);
        self.prefs.target.clone_from(&settings.target_language);
        self.prefs.fallback.clone_from(&settings.fallback_language);
        self.prefs.offline = false;
        self.prefs.service = service_from(settings);
        self.applied = Some(settings.clone());
    }

    fn import_image(&mut self, settings: &TranslationSettings) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(tr!(images), &["png", "jpg", "jpeg", "bmp", "webp", "gif"])
            .pick_file()
        {
            let mut options = settings.clone();
            options.source_language.clone_from(&self.prefs.source);
            self.start(None, move |_| recognize_file(&path, &options));
            self.status = tr!(capture_recognizing).into();
        }
    }
}
