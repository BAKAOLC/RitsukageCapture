use crate::{bool_property, property, string_property, u32_property};
use chrono::{DateTime, Datelike, Local, Timelike};
use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    env,
    fmt::Write,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    #[default]
    Png,
    Jpeg,
    Bmp,
    WebP,
    Avif,
}

impl Format {
    pub const ALL: [Self; 5] = [Self::Png, Self::Jpeg, Self::Bmp, Self::WebP, Self::Avif];

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Bmp => "bmp",
            Self::WebP => "webp",
            Self::Avif => "avif",
        }
    }

    pub fn from_extension(extension: &str) -> Option<Self> {
        let ext = extension.trim_start_matches('.');
        if ext.eq_ignore_ascii_case("jpeg") {
            return Some(Self::Jpeg);
        }
        Self::ALL
            .into_iter()
            .find(|f| f.extension().eq_ignore_ascii_case(ext))
    }

    fn legacy(value: &Value) -> Option<Self> {
        match value {
            Value::String(name) => Self::from_extension(name),
            _ => Self::ALL.get(value.as_u64()? as usize).copied(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipboardFormat {
    Disabled,
    #[default]
    Auto,
    File(Format),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Conflict {
    #[default]
    Rename,
    Overwrite,
    Fail,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AfterSave {
    #[default]
    None,
    CopyImage,
    CopyFile,
    CopyPath,
    OpenFolder,
    CopyFileAndPath,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SizeMode {
    #[default]
    Original,
    Percent,
    Fit,
    Exact,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputSize {
    pub mode: SizeMode,
    pub percent: f64,
    pub width: u32,
    pub height: u32,
}

impl Default for OutputSize {
    fn default() -> Self {
        Self {
            mode: SizeMode::Original,
            percent: 100.,
            width: 1920,
            height: 1080,
        }
    }
}

impl OutputSize {
    pub const PIXEL_LIMIT: u32 = 128 * 1024 * 1024;

    fn from_legacy(parent: &Value) -> Self {
        let Some(v) = property(parent, "OutputSize") else {
            return Self::default();
        };
        Self {
            mode: legacy_enum(
                v,
                "Mode",
                &[
                    SizeMode::Original,
                    SizeMode::Percent,
                    SizeMode::Fit,
                    SizeMode::Exact,
                ],
            ),
            percent: property(v, "Percent")
                .and_then(Value::as_f64)
                .filter(|v| *v > 0. && *v <= 10000.)
                .unwrap_or(100.),
            width: u32_property(v, "Width")
                .unwrap_or(1920)
                .clamp(1, Self::PIXEL_LIMIT),
            height: u32_property(v, "Height")
                .unwrap_or(1080)
                .clamp(1, Self::PIXEL_LIMIT),
        }
    }

    pub fn resolve(
        self,
        (width, height): (u32, u32),
        reduction: f64,
    ) -> Result<(u32, u32), String> {
        let (w, h) = (f64::from(width), f64::from(height));
        let (width, height) = match self.mode {
            SizeMode::Original => (w, h),
            SizeMode::Percent => (w * self.percent / 100., h * self.percent / 100.),
            SizeMode::Fit => {
                let scale = (f64::from(self.width) / w).min(f64::from(self.height) / h);
                (w * scale, h * scale)
            }
            SizeMode::Exact => (f64::from(self.width), f64::from(self.height)),
        };
        let dimension = |px: f64| ((px.round().max(1.) * reduction).round() as u32).max(1);
        let size = (dimension(width), dimension(height));
        if u64::from(size.0) * u64::from(size.1) > u64::from(Self::PIXEL_LIMIT) {
            return Err(tr!(screenshot_output_pixel_limit).into());
        }
        Ok(size)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipboardSettings {
    pub format: ClipboardFormat,
    pub output_size: OutputSize,
    pub hdpi_target_percent: u16,
    pub paste_after_copy: bool,
}

impl ClipboardSettings {
    pub fn reduction(&self, scale: f32) -> f64 {
        if self.hdpi_target_percent == 0 || !(1.0..=16.).contains(&scale) {
            1.
        } else {
            (f64::from(self.hdpi_target_percent) / (f64::from(scale) * 100.)).min(1.)
        }
    }
}

const DEFAULT_NAME: &str = "RitsukageCapture_$yyyy-MM-dd_HH-mm-ss$";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveProfile {
    pub directory: String,
    pub name: String,
    pub format: Format,
    pub conflict: Conflict,
    pub output_size: OutputSize,
    pub notify: bool,
}

impl Default for SaveProfile {
    fn default() -> Self {
        Self {
            directory: String::new(),
            name: DEFAULT_NAME.to_owned(),
            format: Format::Png,
            conflict: Conflict::Rename,
            output_size: OutputSize::default(),
            notify: true,
        }
    }
}

impl SaveProfile {
    fn from_legacy(v: &Value, notify: bool) -> Self {
        Self {
            directory: string_property(v, "Directory")
                .unwrap_or_default()
                .trim()
                .to_owned(),
            name: string_property(v, "NameTemplate").unwrap_or_else(|| DEFAULT_NAME.to_owned()),
            format: property(v, "Format")
                .and_then(Format::legacy)
                .unwrap_or_default(),
            conflict: legacy_enum(
                v,
                "ConflictPolicy",
                &[Conflict::Rename, Conflict::Overwrite, Conflict::Fail],
            ),
            output_size: OutputSize::from_legacy(v),
            notify: bool_property(v, "Notify").unwrap_or(notify),
        }
    }

    pub fn template(&self) -> &str {
        if self.name.trim().is_empty() {
            DEFAULT_NAME
        } else {
            &self.name
        }
    }

    pub fn file_name(&self, context: &NameContext, extension: &str) -> Result<String, String> {
        let name = context
            .expand(self.template())?
            .replace(['/', '\\', ':'], "_");
        let name = name.trim_matches([' ', '.']);
        let stem = if name.is_empty() { "Screenshot" } else { name };
        Ok(format!("{stem}.{extension}"))
    }

    pub fn directory(&self, fallback: &Path, context: &NameContext) -> Result<PathBuf, String> {
        if self.directory.trim().is_empty() {
            Ok(fallback.to_owned())
        } else {
            context.expand(&self.directory).map(PathBuf::from)
        }
    }

    pub fn path(
        &self,
        fallback: &Path,
        context: &NameContext,
        extension: &str,
    ) -> Result<PathBuf, String> {
        let directory = self.directory(fallback, context)?;
        let stem = context.expand(self.template())?;
        let path = directory.join(format!("{stem}.{extension}"));
        std::path::absolute(path).map_err(|e| e.to_string())
    }

    pub fn resolve_conflict(&self, path: PathBuf) -> Result<PathBuf, String> {
        if self.conflict == Conflict::Overwrite || !path.exists() {
            return Ok(path);
        }
        if self.conflict == Conflict::Fail {
            return Err(tr!(output_file_exists, path.display()));
        }
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let ext = path.extension().unwrap_or_default().to_string_lossy();
        for index in 1.. {
            let candidate = path.with_file_name(format!("{stem} ({index}).{ext}"));
            if !candidate.exists() {
                return Ok(candidate);
            }
        }
        unreachable!()
    }
}

pub mod triggers {
    pub const COPY: u8 = 1;
    pub const PIN: u8 = 2;
    pub const RECOGNIZE: u8 = 4;
    pub const SAVE: u8 = 8;
    pub const SCROLLING: u8 = 16;
    pub const TRANSLATE: u8 = 32;
    pub const SCREENSHOT: u8 = 64;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageSettings {
    pub recording_cleanup: CleanupRules,
    pub clipboard: ClipboardSettings,
    pub dpi: DpiOutput,
    pub quality: u8,
    pub after_save: AfterSave,
    pub manual: SaveProfile,
    pub quick: SaveProfile,
    pub automatic: SaveProfile,
    pub remember_extension: bool,
    pub last_extension: Option<String>,
    pub notification_action: AfterSave,
    pub auto_enabled: bool,
    pub triggers: u8,
    pub cleanup_days: Option<u32>,
}

impl Default for StorageSettings {
    fn default() -> Self {
        Self {
            recording_cleanup: CleanupRules::default(),
            clipboard: ClipboardSettings::default(),
            dpi: DpiOutput::default(),
            quality: 100,
            after_save: AfterSave::None,
            manual: SaveProfile::default(),
            quick: SaveProfile::default(),
            automatic: SaveProfile {
                notify: false,
                ..Default::default()
            },
            remember_extension: true,
            last_extension: None,
            notification_action: AfterSave::OpenFolder,
            auto_enabled: false,
            triggers: 0,
            cleanup_days: None,
        }
    }
}

fn legacy_enum<T: Copy + Default + std::fmt::Debug>(v: &Value, key: &str, variants: &[T]) -> T {
    property(v, key)
        .and_then(|value| match value {
            Value::String(name) => variants
                .iter()
                .find(|item| format!("{item:?}").eq_ignore_ascii_case(name)),
            _ => variants.get(value.as_u64()? as usize),
        })
        .copied()
        .unwrap_or_default()
}

impl StorageSettings {
    pub fn needs_window_metadata(&self, quick_directory: Option<&str>) -> bool {
        [
            self.manual.name.as_str(),
            self.manual.directory.as_str(),
            self.quick.name.as_str(),
            quick_directory.unwrap_or(&self.quick.directory),
            self.automatic.name.as_str(),
            self.automatic.directory.as_str(),
        ]
        .into_iter()
        .any(|s| s.contains("%process") || s.contains("%title"))
    }

    pub fn manual_extension(&self) -> &str {
        if self.remember_extension {
            if let Some(extension) = self
                .last_extension
                .as_deref()
                .filter(|s| Format::from_extension(s).is_some())
            {
                return extension.trim_start_matches('.');
            }
        }
        self.manual.format.extension()
    }

    pub fn from_legacy(value: &Value) -> Self {
        let mut settings = Self {
            recording_cleanup: CleanupRules {
                enabled: bool_property(value, "CleanupEnabled").unwrap_or(false),
                days: u32_property(value, "CleanupMaxAgeDays").filter(|v| *v > 0),
                files: u32_property(value, "CleanupMaxFiles").filter(|v| *v > 0),
                mib: u32_property(value, "CleanupMaxSizeMiB").filter(|v| *v > 0),
            },
            ..Self::default()
        };
        if let Some(v) = property(value, "DpiOutput") {
            settings.dpi = DpiOutput {
                logical_pixels: bool_property(v, "LogicalPixels").unwrap_or(false),
                screenshot_save: bool_property(v, "ScreenshotSave"),
                screenshot_copy: bool_property(v, "ScreenshotCopy"),
                long_screenshot_save: bool_property(v, "LongScreenshotSave"),
                long_screenshot_copy: bool_property(v, "LongScreenshotCopy"),
                quick_recording: bool_property(v, "QuickRecording"),
                screenshot_recording: bool_property(v, "ScreenshotRecording"),
                video_recording: bool_property(v, "VideoRecording"),
            };
        }
        if let Some(v) = property(value, "ScreenshotClipboard") {
            settings.clipboard = ClipboardSettings {
                format: match property(v, "FileFormat") {
                    Some(Value::String(name)) if name.eq_ignore_ascii_case("Disabled") => {
                        ClipboardFormat::Disabled
                    }
                    Some(Value::String(name)) => Format::from_extension(name)
                        .map(ClipboardFormat::File)
                        .unwrap_or_default(),
                    file => match file.and_then(Value::as_i64) {
                        Some(-1) => ClipboardFormat::Disabled,
                        Some(0) => ClipboardFormat::File(Format::Png),
                        Some(1) => ClipboardFormat::File(Format::Jpeg),
                        Some(2) => ClipboardFormat::File(Format::WebP),
                        Some(3) => ClipboardFormat::File(Format::Bmp),
                        Some(7) => ClipboardFormat::File(Format::Avif),
                        _ => ClipboardFormat::Auto,
                    },
                },
                output_size: OutputSize::from_legacy(v),
                hdpi_target_percent: u32_property(v, "HdpiTargetPercent")
                    .filter(|v| matches!(v, 100 | 150 | 200 | 250 | 300))
                    .unwrap_or(0) as u16,
                paste_after_copy: bool_property(v, "PasteAfterCopy").unwrap_or(false),
            };
        }
        if let Some(v) = property(value, "ScreenshotSave") {
            settings.manual = SaveProfile::from_legacy(v, true);
            settings.quality = u32_property(v, "Quality").unwrap_or(100).min(100) as u8;
            settings.after_save = legacy_enum(
                v,
                "AfterSave",
                &[
                    AfterSave::None,
                    AfterSave::CopyImage,
                    AfterSave::CopyFile,
                    AfterSave::CopyPath,
                    AfterSave::OpenFolder,
                    AfterSave::CopyFileAndPath,
                ],
            );
            if let Some(quick) = property(v, "Quick") {
                settings.quick = SaveProfile::from_legacy(quick, true);
            }
            if let Some(automatic) = property(v, "Automatic") {
                settings.automatic = SaveProfile::from_legacy(automatic, false);
            }
            settings.notification_action = match u32_property(v, "QuickNotificationAction") {
                Some(1) => AfterSave::CopyFile,
                Some(2) => AfterSave::CopyPath,
                _ => match string_property(v, "QuickNotificationAction").as_deref() {
                    Some("CopyFile") => AfterSave::CopyFile,
                    Some("CopyPath") => AfterSave::CopyPath,
                    _ => AfterSave::OpenFolder,
                },
            };
            settings.remember_extension = bool_property(v, "RememberExtension").unwrap_or(true);
            settings.last_extension = string_property(v, "LastExtension")
                .filter(|s| {
                    Format::from_extension(s).is_some()
                        || s.trim_start_matches('.').eq_ignore_ascii_case("exr")
                })
                .map(|s| s.trim_start_matches('.').to_ascii_lowercase())
                .or_else(|| {
                    property(v, "LastFormat")
                        .and_then(Format::legacy)
                        .map(|f| f.extension().to_owned())
                });
            settings.auto_enabled = bool_property(v, "AutoSaveEnabled").unwrap_or(false);
            settings.triggers = if let Some(names) = string_property(v, "AutoSaveTriggers") {
                names
                    .split(',')
                    .map(|name| match name.trim() {
                        "Copy" => triggers::COPY,
                        "Pin" => triggers::PIN,
                        "Recognize" => triggers::RECOGNIZE,
                        "Translate" => triggers::TRANSLATE,
                        "Save" => triggers::SAVE,
                        "Scrolling" => triggers::SCROLLING,
                        "Screenshot" => triggers::SCREENSHOT,
                        "All" => 127,
                        _ => 0,
                    })
                    .fold(0, |a, b| a | b)
            } else {
                (u32_property(v, "AutoSaveTriggers").unwrap_or(0) & 127) as u8
            };
            settings.cleanup_days = u32_property(v, "AutomaticCleanupMaxAgeDays")
                .filter(|d| *d > 0)
                .map(|d| d.min(36500));
        }
        settings
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DpiOutput {
    pub logical_pixels: bool,
    pub screenshot_save: Option<bool>,
    pub screenshot_copy: Option<bool>,
    pub long_screenshot_save: Option<bool>,
    pub long_screenshot_copy: Option<bool>,
    pub quick_recording: Option<bool>,
    pub screenshot_recording: Option<bool>,
    pub video_recording: Option<bool>,
}

impl DpiOutput {
    pub fn scale_for(self, feature: Option<bool>, scale: f32) -> f64 {
        if feature.unwrap_or(self.logical_pixels) && (1.0..=16.).contains(&scale) {
            1. / f64::from(scale)
        } else {
            1.
        }
    }
}

#[derive(Clone)]
pub struct NameContext {
    pub title: String,
    pub process: String,
    pub size: (u32, u32),
    timestamp: DateTime<Local>,
    id: Uuid,
    ordered: Uuid,
}

impl NameContext {
    pub fn new(size: (u32, u32)) -> Self {
        Self {
            title: String::new(),
            process: String::new(),
            size,
            timestamp: Local::now(),
            id: Uuid::new_v4(),
            ordered: Uuid::now_v7(),
        }
    }

    pub fn expand(&self, mut template: &str) -> Result<String, String> {
        let mut text = String::with_capacity(template.len() + 16);
        while let Some(start) = template.find(['$', '%']) {
            text.push_str(&template[..start]);
            let delimiter = template.as_bytes()[start] as char;
            template = &template[start + 1..];
            let (key, rest) = template
                .split_once(delimiter)
                .ok_or_else(|| tr!(template_missing_closing_delimiter, delimiter))?;
            if key.is_empty() {
                text.push(delimiter);
            } else if delimiter == '$' {
                self.date(&mut text, key);
            } else {
                self.variable(&mut text, key)?;
            }
            template = rest;
        }
        text.push_str(template);
        text.retain(|c| !matches!(c, '*' | '?' | '"' | '<' | '>' | '|'));
        Ok(text)
    }

    fn variable(&self, text: &mut String, key: &str) -> Result<(), String> {
        let (key, limit) = if let Some((key, len)) = key.rsplit_once('#') {
            let length: i32 = len
                .trim()
                .parse()
                .map_err(|_| tr!(invalid_variable_length))?;
            (key, usize::try_from(length).unwrap_or(usize::MAX))
        } else {
            (key, usize::MAX)
        };
        let strip = key.ends_with('!');
        let key = key.strip_suffix('!').unwrap_or(key);
        let key_name = key.strip_suffix('&').unwrap_or(key);
        let mut raw = key.ends_with('&');
        let folder = match key_name.to_ascii_uppercase().as_str() {
            "MYDOCUMENTS" => dirs::document_dir(),
            "MYDESKTOP" => dirs::desktop_dir(),
            "ONEDRIVE" => ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]
                .into_iter()
                .find_map(env::var_os)
                .map(PathBuf::from)
                .or_else(|| dirs::home_dir().map(|p| p.join("OneDrive"))),
            _ => None,
        };
        let first_nonempty = |a: &str, b: &str| {
            if !a.is_empty() {
                a.to_owned()
            } else if !b.is_empty() {
                b.to_owned()
            } else {
                "unknown".to_owned()
            }
        };
        let mut value = if let Some(folder) = folder {
            raw = true;
            folder.display().to_string()
        } else {
            match key_name {
                "width" => self.size.0.to_string(),
                "height" => self.size.1.to_string(),
                "title" => first_nonempty(&self.title, &self.process),
                "process" => first_nonempty(&self.process, &self.title),
                "uuid" => self.id.braced().to_string(),
                "uuidv7" => self.ordered.to_string(),
                "os" => env::consts::OS.to_owned(),
                "timestampS" => self.timestamp.timestamp().to_string(),
                "timestampMS" => self.timestamp.timestamp_millis().to_string(),
                k if k.eq_ignore_ascii_case("COMPUTERNAME") => env::var("COMPUTERNAME")
                    .or_else(|_| env::var("HOSTNAME"))
                    .or_else(|_| std::fs::read_to_string("/etc/hostname"))
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
                k if k.eq_ignore_ascii_case("USERNAME") => env::var("USERNAME")
                    .or_else(|_| env::var("USER"))
                    .unwrap_or_default(),
                k => env::var(k).map_err(|_| tr!(template_unknown_variable, k))?,
            }
        };
        if strip {
            if let Some(dot) = value.rfind('.') {
                value.truncate(dot);
            }
        }
        let mut units = 0;
        for c in value.chars() {
            units += c.len_utf16();
            if units > limit {
                break;
            }
            text.push(
                if matches!(c, '*' | '?' | '"' | '<' | '>' | '|')
                    || (!raw && matches!(c, '\\' | '/' | ':'))
                {
                    '-'
                } else {
                    c
                },
            );
        }
        Ok(())
    }

    fn date(&self, out: &mut String, pattern: &str) {
        let t = self.timestamp;
        let am_pm = pattern
            .split('\'')
            .step_by(2)
            .any(|s| s.contains(['a', 'A']));
        let mut quoted = false;
        let mut chars = pattern.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\'' {
                if chars.next_if_eq(&'\'').is_some() {
                    out.push('\'');
                } else {
                    quoted = !quoted;
                }
                continue;
            }
            if quoted {
                out.push(c);
                continue;
            }
            let run = 1 + chars.clone().take(3).take_while(|ch| *ch == c).count();
            let count = match c {
                'd' | 'M' => run,
                'y' if run >= 4 => 4,
                'y' | 'h' | 'H' | 'm' | 's' => run.min(2),
                'z' if run >= 3 => 3,
                'A' if chars.peek() == Some(&'P') => 2,
                'a' if chars.peek() == Some(&'p') => 2,
                _ => 1,
            };
            for _ in 1..count {
                chars.next();
            }
            let number = match c {
                'y' if count == 4 => t.year() as u32,
                'y' if count == 2 => t.year() as u32 % 100,
                'M' if count >= 3 => {
                    let month = if count == 3 {
                        tr!(date_short_month)
                    } else {
                        tr!(date_month)
                    };
                    let _ = write!(out, "{}", t.format(month));
                    continue;
                }
                'M' => t.month(),
                'd' if count >= 3 => {
                    let days = if count == 3 {
                        [
                            ritsukage_locale::tr::date_short_monday,
                            ritsukage_locale::tr::date_short_tuesday,
                            ritsukage_locale::tr::date_short_wednesday,
                            ritsukage_locale::tr::date_short_thursday,
                            ritsukage_locale::tr::date_short_friday,
                            ritsukage_locale::tr::date_short_saturday,
                            ritsukage_locale::tr::date_short_sunday,
                        ]
                    } else {
                        [
                            ritsukage_locale::tr::date_monday,
                            ritsukage_locale::tr::date_tuesday,
                            ritsukage_locale::tr::date_wednesday,
                            ritsukage_locale::tr::date_thursday,
                            ritsukage_locale::tr::date_friday,
                            ritsukage_locale::tr::date_saturday,
                            ritsukage_locale::tr::date_sunday,
                        ]
                    };
                    out.push_str(days[t.weekday().num_days_from_monday() as usize]());
                    continue;
                }
                'd' => t.day(),
                'h' if am_pm => t.hour12().1,
                'h' | 'H' => t.hour(),
                'm' => t.minute(),
                's' => t.second(),
                'z' if count == 3 => t.timestamp_subsec_millis(),
                'z' => {
                    let milliseconds = format!("{:03}", t.timestamp_subsec_millis());
                    out.push_str(if milliseconds == "000" {
                        "0"
                    } else {
                        milliseconds.trim_end_matches('0')
                    });
                    continue;
                }
                'a' | 'A' => {
                    out.push_str(match (t.hour() < 12, c) {
                        (true, 'a') => tr!(date_am_lower),
                        (true, _) => tr!(date_am),
                        (false, 'a') => tr!(date_pm_lower),
                        (false, _) => tr!(date_pm),
                    });
                    continue;
                }
                't' => {
                    let _ = write!(out, "UTC{}", t.format("%z"));
                    continue;
                }
                _ => {
                    out.push(c);
                    continue;
                }
            };
            let _ = write!(out, "{number:0count$}");
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CleanupRules {
    pub enabled: bool,
    pub days: Option<u32>,
    pub files: Option<u32>,
    pub mib: Option<u32>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Tracked {
    path: PathBuf,
    size: u64,
    modified: std::time::SystemTime,
    created: Option<std::time::SystemTime>,
}

impl Tracked {
    fn read(path: &Path) -> std::io::Result<Self> {
        let info = std::fs::symlink_metadata(path)?;
        if !info.is_file() {
            return Err(std::io::Error::other(tr!(storage_regular_files_only)));
        }
        Ok(Self {
            path: path.to_owned(),
            size: info.len(),
            modified: info.modified()?,
            created: info.created().ok(),
        })
    }
}

impl CleanupRules {
    pub fn track(&self, path: &Path, group: &str) -> std::io::Result<()> {
        let manifest = crate::data_directory().join(format!("{group}.json"));
        self.track_at(path, &manifest)
    }

    fn track_at(&self, path: &Path, manifest: &Path) -> std::io::Result<()> {
        use std::fs;
        let mut entries: Vec<Tracked> = match fs::read(manifest) {
            Ok(data) => serde_json::from_slice(&data)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        let output = Tracked::read(&fs::canonicalize(path)?)?;
        entries.retain(|entry| entry.path != output.path);
        if self.enabled && (self.days.is_some() || self.files.is_some() || self.mib.is_some()) {
            // Never walk the destination directory. A modified or replaced file is no longer ours.
            entries.retain(|entry| {
                Tracked::read(&entry.path).is_ok_and(|current| current == *entry)
                    && fs::canonicalize(&entry.path).is_ok_and(|p| p == entry.path)
            });
            entries.sort_by_key(|e| e.modified);
            let mut count = entries.len() + 1;
            let mut total = entries.iter().map(|e| e.size).sum::<u64>() + output.size;
            entries.retain(|entry| {
                let expired = self.days.is_some_and(|days| {
                    entry
                        .modified
                        .elapsed()
                        .is_ok_and(|age| age.as_secs() >= u64::from(days) * 86400)
                });
                let exceeds = self.files.is_some_and(|limit| count > limit as usize)
                    || self
                        .mib
                        .is_some_and(|limit| total > u64::from(limit) * 1024 * 1024);
                if (expired || exceeds) && fs::remove_file(&entry.path).is_ok() {
                    if manifest
                        .file_name()
                        .is_some_and(|name| name == "clipboard-images.json")
                    {
                        if let Some(parent) = entry.path.parent().filter(|p| {
                            p.file_name().is_some_and(|name| {
                                name.to_string_lossy().starts_with("Screenshot-")
                            })
                        }) {
                            let _ = fs::remove_dir(parent);
                        }
                    }
                    count -= 1;
                    total -= entry.size;
                    false
                } else {
                    true
                }
            });
        }
        entries.push(output);
        if let Some(parent) = manifest.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = manifest.with_extension("json.tmp");
        fs::write(&temporary, serde_json::to_vec(&entries)?)?;
        fs::rename(temporary, manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_respects_disabled_rules_and_untracked_or_changed_files() {
        let temp = tempfile::tempdir().unwrap();
        let ledger = temp.path().join("recordings.json");
        let mut rules = CleanupRules {
            files: Some(1),
            ..Default::default()
        };
        let create = |name: &str| {
            let path = temp.path().join(name);
            std::fs::write(&path, b"media").unwrap();
            path
        };
        let untouched = create("other.mp4");
        let edited = create("edited.mp4");
        let old = create("old.mp4");
        rules.track_at(&edited, &ledger).unwrap();
        rules.track_at(&old, &ledger).unwrap();
        assert!(edited.exists());
        std::fs::write(&edited, b"edited").unwrap();
        rules.enabled = true;
        let fresh = create("new.mp4");
        rules.track_at(&fresh, &ledger).unwrap();
        assert!(!old.exists());
        assert!(untouched.exists() && edited.exists() && fresh.exists());
    }

    #[test]
    fn legacy_profiles_and_clipboard_keep_distinct_enum_order() {
        let s = StorageSettings::from_legacy(&serde_json::json!({
            "screenshotSave":{"Format":2,"Quick":{"Format":3,"NameTemplate":"foo"},"LastExtension":".jpeg","AfterSave":5,"AutoSaveTriggers":33},
            "ScreenshotClipboard":{"FileFormat":2,"HdpiTargetPercent":150,"OutputSize":{"Mode":2,"Width":360,"Height":160}},
            "DpiOutput":{"LogicalPixels":true,"ScreenshotSave":false}
        }));
        assert_eq!(s.manual.format, Format::Bmp);
        assert_eq!(s.manual_extension(), "jpeg");
        assert_eq!(s.quick.format, Format::WebP);
        assert_eq!(s.clipboard.format, ClipboardFormat::File(Format::WebP));
        assert_eq!(s.after_save, AfterSave::CopyFileAndPath);
        assert_eq!(s.triggers, triggers::COPY | triggers::TRANSLATE);
        assert_eq!(s.dpi.scale_for(s.dpi.screenshot_save, 2.), 1.);
        assert_eq!(s.dpi.scale_for(s.dpi.screenshot_copy, 2.), 0.5);
        assert_eq!(
            s.clipboard
                .output_size
                .resolve((1280, 640), s.clipboard.reduction(2.))
                .unwrap(),
            (240, 120)
        );
    }

    #[test]
    fn templates_share_identifiers_and_handle_quoted_dates() {
        let mut ctx = NameContext::new((123, 456));
        ctx.title = "x:/文😀".into();
        ctx.process = "abc.exe".into();
        assert_eq!(
            ctx.expand("%title#4%-%process!%-%width%x%height%_$$-%%-$'day 'dd$")
                .unwrap(),
            format!("x--文-abc-123x456_$-%-day {:02}", ctx.timestamp.day())
        );
        assert_eq!(ctx.expand("%uuid%").unwrap(), ctx.expand("%uuid%").unwrap());
        assert!(ctx.expand("%missing").is_err());
    }
}
