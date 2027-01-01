use crate::{bool_property, property, string_property, u32_property};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TranslationSettings {
    pub recognition: RecognitionSettings,
    pub provider: u8,
    pub endpoint: String,
    pub region: String,
    pub model: String,
    pub source_language: String,
    pub target_language: String,
    pub fallback_language: String,
    pub timeout_seconds: u64,
    pub use_api_key: bool,
    pub image_to_image: bool,
    pub image_display_mode: u8,
    pub show_original_text: bool,
    pub window_topmost: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecognitionSettings {
    pub layout: u8,
    pub punctuation: u8,
    pub language_tag: String,
    pub show_dialog_on_recognition: bool,
    pub show_dialog_on_copy_selected: bool,
    pub show_dialog_on_copy_all: bool,
    pub show_original_image: bool,
    pub copy_format: u8,
    pub latex_format: u8,
    pub remove_spaces: bool,
    pub dialog_layout: Option<u8>,
    pub dialog_punctuation: Option<u8>,
    pub vertical_right_to_left: bool,
    pub highlight_selected_text: bool,
    pub copy_text_on_close: bool,
    pub close_after_copy_all: bool,
    pub close_after_copy_selected: bool,
    pub topmost: bool,
    pub width: u32,
    pub height: u32,
}

impl Default for RecognitionSettings {
    fn default() -> Self {
        Self {
            layout: 0,
            punctuation: 0,
            language_tag: String::new(),
            show_dialog_on_recognition: true,
            show_dialog_on_copy_selected: true,
            show_dialog_on_copy_all: true,
            show_original_image: true,
            copy_format: 0,
            latex_format: 2,
            remove_spaces: false,
            dialog_layout: None,
            dialog_punctuation: None,
            vertical_right_to_left: true,
            highlight_selected_text: false,
            copy_text_on_close: false,
            close_after_copy_all: true,
            close_after_copy_selected: false,
            topmost: true,
            width: 0,
            height: 0,
        }
    }
}

impl Default for TranslationSettings {
    fn default() -> Self {
        Self {
            recognition: RecognitionSettings::default(),
            provider: 0,
            endpoint: String::new(),
            region: String::new(),
            model: String::new(),
            source_language: "auto".into(),
            target_language: "zh".into(),
            fallback_language: "en".into(),
            timeout_seconds: 30,
            use_api_key: false,
            image_to_image: false,
            image_display_mode: 0,
            show_original_text: true,
            window_topmost: false,
        }
    }
}

fn choice(value: &Value, key: &str, names: &[&str], default: u8) -> u8 {
    u32_property(value, key)
        .map(|i| i as usize)
        .filter(|&i| i < names.len())
        .or_else(|| {
            let name = property(value, key)?.as_str()?;
            names
                .iter()
                .position(|item| item.eq_ignore_ascii_case(name))
        })
        .map_or(default, |i| i as u8)
}

fn text(value: &Value, key: &str) -> String {
    string_property(value, key)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

impl TranslationSettings {
    pub const SERVICES: [&'static str; 4] =
        ["LibreTranslate", "DeepL", "Azure", "OpenAiCompatible"];

    pub fn from_legacy(value: &Value) -> Self {
        let mut settings = Self::default();
        if let Some(ocr) = property(value, "Recognition") {
            let r = &mut settings.recognition;
            r.layout = choice(ocr, "Layout", &["Auto", "SingleLine", "MultiLine"], 0);
            r.punctuation = choice(ocr, "Punctuation", &["None", "HalfWidth", "FullWidth"], 0);
            r.copy_format = choice(
                ocr,
                "CopyFormat",
                &["Latex", "Text", "Image", "MathMl", "AsciiMath", "Typst"],
                0,
            );
            r.latex_format = choice(
                ocr,
                "LatexFormat",
                &[
                    "FormulaOnly",
                    "InlineDollar",
                    "DisplayDollar",
                    "DisplayBrackets",
                    "InlineBrackets",
                    "Equation",
                    "EquationStar",
                ],
                2,
            );
            r.language_tag = text(ocr, "LanguageTag");
            r.show_dialog_on_recognition =
                bool_property(ocr, "ShowDialogOnRecognition").unwrap_or(true);
            r.show_dialog_on_copy_selected =
                bool_property(ocr, "ShowDialogOnCopySelected").unwrap_or(true);
            r.show_dialog_on_copy_all = bool_property(ocr, "ShowDialogOnCopyAll").unwrap_or(true);
            r.show_original_image = bool_property(ocr, "ShowOriginalImage").unwrap_or(true);
            if let Some(dialog) = property(ocr, "Dialog") {
                r.remove_spaces = bool_property(dialog, "RemoveSpaces").unwrap_or(false);
                r.dialog_layout = property(dialog, "Layout")
                    .filter(|v| !v.is_null())
                    .map(|_| {
                        choice(
                            dialog,
                            "Layout",
                            &["Auto", "SingleLine", "MultiLine"],
                            r.layout,
                        )
                    });
                r.dialog_punctuation = property(dialog, "Punctuation")
                    .filter(|v| !v.is_null())
                    .map(|_| {
                        choice(
                            dialog,
                            "Punctuation",
                            &["None", "HalfWidth", "FullWidth"],
                            r.punctuation,
                        )
                    });
                r.vertical_right_to_left =
                    bool_property(dialog, "VerticalRightToLeft").unwrap_or(true);
                r.highlight_selected_text =
                    bool_property(dialog, "HighlightSelectedText").unwrap_or(false);
                r.copy_text_on_close = bool_property(dialog, "CopyTextOnClose").unwrap_or(false);
                r.close_after_copy_all = bool_property(dialog, "CloseAfterCopyAll").unwrap_or(true);
                r.close_after_copy_selected =
                    bool_property(dialog, "CloseAfterCopySelected").unwrap_or(false);
                r.topmost = bool_property(dialog, "Topmost").unwrap_or(true);
                r.width = u32_property(dialog, "Width").unwrap_or(0);
                r.height = u32_property(dialog, "Height").unwrap_or(0);
            }
        }
        if let Some(t) = property(value, "Translation") {
            settings.provider = choice(t, "Provider", &Self::SERVICES, 0);
            settings.endpoint = text(t, "Endpoint");
            settings.region = text(t, "Region");
            settings.model = text(t, "Model");
            settings.source_language = text(t, "SourceLanguage");
            settings.target_language = text(t, "TargetLanguage");
            if property(t, "FallbackLanguage").is_some() {
                settings.fallback_language = text(t, "FallbackLanguage");
            }
            settings.timeout_seconds = property(t, "TimeoutSeconds")
                .and_then(Value::as_i64)
                .unwrap_or(30)
                .clamp(1, 300) as u64;
            settings.use_api_key = bool_property(t, "UseApiKey").unwrap_or(false);
            settings.image_to_image = choice(t, "Mode", &["ImageToText", "ImageToImage"], 0) == 1;
            settings.image_display_mode = choice(
                t,
                "ImageDisplayMode",
                &["TextAndImage", "ImageOnly", "TextOnly"],
                0,
            );
            settings.show_original_text = bool_property(t, "ShowOriginalText").unwrap_or(true);
            settings.window_topmost = bool_property(t, "WindowTopmost").unwrap_or(false);
        }
        settings.normalize();
        settings
    }

    pub fn normalize(&mut self) {
        self.timeout_seconds = self.timeout_seconds.clamp(1, 300);
        if self.provider >= Self::SERVICES.len() as u8 {
            self.provider = 0;
        }
        if self.image_display_mode > 2 {
            self.image_display_mode = 0;
        }
        for (field, fallback) in [
            (&mut self.source_language, "auto"),
            (&mut self.target_language, "zh"),
            (&mut self.fallback_language, ""),
            (&mut self.endpoint, ""),
            (&mut self.region, ""),
            (&mut self.model, ""),
        ] {
            let trimmed = field.trim();
            if trimmed.is_empty() {
                *field = fallback.to_owned()
            } else if trimmed.len() != field.len() {
                *field = trimmed.to_owned()
            }
        }
        let r = &mut self.recognition;
        if !(1..=32768).contains(&r.width) || !(1..=32768).contains(&r.height) {
            r.width = 0;
            r.height = 0;
        }
        let tag = &mut self.recognition.language_tag;
        if tag.len() > 85
            || !tag
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            tag.clear();
        }
    }
}

impl RecognitionSettings {
    pub fn format(&self, text: &str) -> String {
        self.format_text(text, self.layout, self.punctuation, false)
    }

    pub fn format_dialog(&self, text: &str) -> String {
        self.format_text(
            text,
            self.dialog_layout.unwrap_or(self.layout),
            self.dialog_punctuation.unwrap_or(self.punctuation),
            self.remove_spaces,
        )
    }

    fn format_text(&self, text: &str, layout: u8, punctuation: u8, remove_spaces: bool) -> String {
        let mut out = if layout == 2 {
            text.to_owned()
        } else {
            let mut out = String::with_capacity(text.len());
            let mut paragraph = false;
            for line in text
                .lines()
                .flat_map(|line| line.split('\r'))
                .map(str::trim)
            {
                let Some(first) = line.chars().next() else {
                    paragraph = true;
                    continue;
                };
                if let Some(last) = out.chars().next_back() {
                    if layout == 0 && (paragraph || ".!?。！？:：".contains(last)) {
                        out.push('\n');
                    } else if !is_cjk(last) || !is_cjk(first) {
                        out.push(' ');
                    }
                }
                out.push_str(line);
                paragraph = false;
            }
            out
        };
        if remove_spaces {
            out.retain(|c| c != ' ' && c != '\u{3000}');
        }
        match punctuation {
            1 => out.chars().map(half_width).collect(),
            2 => out
                .chars()
                .map(|c| {
                    if c.is_ascii_punctuation() {
                        char::from_u32(c as u32 + 0xfee0).unwrap()
                    } else {
                        c
                    }
                })
                .collect(),
            _ => out,
        }
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{9fff}'|'\u{ac00}'..='\u{d7af}'|'\u{f900}'..='\u{faff}'|'\u{ff00}'..='\u{ffef}')
}

fn half_width(c: char) -> char {
    match c {
        '！'..='～' => {
            let narrow = (c as u32 - 0xfee0) as u8 as char;
            if narrow.is_ascii_punctuation() {
                narrow
            } else {
                c
            }
        }
        '。' => '.',
        '、' => ',',
        '“' | '”' => '"',
        '‘' | '’' => '\'',
        '【' => '[',
        '】' => ']',
        '《' => '<',
        '》' => '>',
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_preferences_without_credentials_and_reflows_ocr() {
        let settings = TranslationSettings::from_legacy(&serde_json::json!({
            "recognition": { "languageTag":"zh-Hans", "punctuation":1, "showDialogOnRecognition":false },
            "translation": { "provider":"Azure", "mode":1, "endpoint":" https://example.com/ ",
                "useApiKey": true, "apiKey":"private-value", "timeoutSeconds":999 }
        }));
        assert_eq!(settings.provider, 2);
        assert_eq!(settings.timeout_seconds, 300);
        assert!(settings.image_to_image && settings.use_api_key);
        assert_eq!(settings.endpoint, "https://example.com/");
        assert!(!serde_json::to_string(&settings)
            .unwrap()
            .contains("private-value"));
        let r = settings.recognition;
        assert!(!r.show_dialog_on_recognition);
        assert_eq!(
            r.format("中文\r\n识别。\nNext\nline\n\nＡ１，"),
            "中文识别.\nNext line\nＡ１,"
        );
    }
}
