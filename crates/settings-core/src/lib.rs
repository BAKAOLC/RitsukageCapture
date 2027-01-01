pub mod actions;
pub mod credentials;
pub mod desktop_toolbar;
pub mod network;
pub mod startup;
pub use translation::RecognitionSettings;
pub mod capture;
pub use capture::CaptureSettings;
pub mod annotation;
pub use annotation::AnnotationSettings;
pub mod pins;
pub use pins::PinsSettings;
pub mod mouse;
pub use mouse::MouseSettings;
pub mod input;
pub use input::InputSettings;
pub mod global_mouse;
pub use global_mouse::GlobalMouseSettings;
pub mod storage;
pub use storage::StorageSettings;
pub mod translation;
pub use translation::TranslationSettings;
pub mod system;
use directories::ProjectDirs;
use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
pub use system::SystemPreferences;
use thiserror::Error;

pub const CURRENT_SCHEMA: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub accent: u32,
    pub mask: u32,
    pub locked: u32,
    pub border: Option<u32>,
    pub inactive_border: Option<u32>,
    pub width: f32,
    pub anchors: u32,
    pub animate: bool,
    pub toolbar_size: u32,
    pub click_through_shade: u32,
    pub color_dialog_style: u8,
    pub save_dialog_style: u8,
}
impl Default for Appearance {
    fn default() -> Self {
        Self {
            accent: 0xff0064fa,
            mask: 0x66000000,
            locked: 0xffffa000,
            border: None,
            inactive_border: None,
            width: 4.,
            anchors: 2,
            animate: false,
            toolbar_size: 1,
            click_through_shade: 0x663aa167,
            color_dialog_style: 0,
            save_dialog_style: 0,
        }
    }
}
impl Appearance {
    pub fn custom_border(&self) -> Option<u32> {
        self.border.or(self.inactive_border)
    }

    pub fn follow_theme_border(&mut self, follow: bool) {
        let custom = self.custom_border();
        if follow {
            self.inactive_border = custom;
            self.border = None;
        } else {
            self.border = Some(custom.unwrap_or(self.accent));
            self.inactive_border = None;
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    pub schema_version: u32,
    #[serde(default)]
    pub legacy_prompt_handled: bool,
    #[serde(default)]
    pub network: network::NetworkSettings,
    #[serde(default)]
    pub desktop_toolbar: desktop_toolbar::DesktopToolbarPreferences,
    #[serde(default)]
    pub capture: CaptureSettings,
    #[serde(default)]
    pub annotation: AnnotationSettings,
    #[serde(default)]
    pub pins: PinsSettings,
    #[serde(default)]
    pub mouse: MouseSettings,
    #[serde(default)]
    pub input: InputSettings,
    #[serde(default)]
    pub global_mouse: GlobalMouseSettings,
    #[serde(default)]
    pub storage: StorageSettings,
    #[serde(default)]
    pub translation: TranslationSettings,
    #[serde(default)]
    pub system: SystemPreferences,
    #[serde(default = "system_language")]
    pub language: String,
    pub theme: String,
    #[serde(default)]
    pub appearance: Appearance,
    pub shortcuts: Vec<ShortcutBinding>,
    #[serde(default)]
    pub shortcuts_disabled: bool,
    #[serde(default = "default_hidden")]
    pub startup_hidden: bool,
    #[serde(default = "default_hidden")]
    pub close_to_tray: bool,
    #[serde(default = "original_icon")]
    pub tray_icon: u32,
    #[serde(default)]
    pub tray_color: Option<u32>,
    #[serde(default = "actions::default_actions")]
    pub global_actions: Vec<serde_json::Value>,
    pub presets: Vec<CapturePreset>,
    #[serde(default)]
    pub preset_files: Vec<PathBuf>,
    pub output_directory: PathBuf,
    #[serde(default)]
    pub use_ffmpeg: bool,
    pub recording: RecordingSettings,
    #[serde(default)]
    pub panel: serde_json::Value,
    #[serde(default)]
    pub tray_actions: [String; 3],
    #[serde(default)]
    pub disable_in_fullscreen: bool,
    #[serde(default)]
    pub history_since: u64,
    #[serde(default)]
    pub capture_delay: u32,
    #[serde(default = "quick_format")]
    pub quick_format: String,
    #[serde(default = "video_format")]
    pub video_format: String,
    #[serde(default)]
    pub prefer_window_source: bool,
    #[serde(default)]
    pub last_area: Option<[i32; 4]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ShortcutBinding {
    pub action: String,
    pub gesture: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CapturePreset {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub format: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RecordingSettings {
    pub fps: u32,
    pub include_cursor: bool,
    pub include_system_audio: bool,
    pub include_microphone: bool,
    #[serde(default)]
    pub record_input: bool,
    #[serde(default = "default_show_clicks")]
    pub show_clicks: bool,
    #[serde(default)]
    pub show_keys: bool,
    #[serde(default = "default_click_radius")]
    pub click_radius: u16,
}

impl Default for RecordingSettings {
    fn default() -> Self {
        Self {
            fps: 20,
            include_cursor: false,
            include_system_audio: false,
            include_microphone: false,
            record_input: false,
            show_clicks: default_show_clicks(),
            show_keys: false,
            click_radius: default_click_radius(),
        }
    }
}

fn default_show_clicks() -> bool {
    true
}

fn default_click_radius() -> u16 {
    24
}

fn default_hidden() -> bool {
    true
}
fn system_language() -> String {
    "system".into()
}
fn quick_format() -> String {
    "gif".into()
}
fn video_format() -> String {
    "mp4".into()
}
fn original_icon() -> u32 {
    1
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA,
            legacy_prompt_handled: false,
            network: Default::default(),
            desktop_toolbar: Default::default(),
            capture: Default::default(),
            annotation: Default::default(),
            pins: Default::default(),
            mouse: Default::default(),
            input: Default::default(),
            global_mouse: Default::default(),
            storage: Default::default(),
            translation: Default::default(),
            system: Default::default(),
            language: system_language(),
            theme: "light".into(),
            appearance: Appearance::default(),
            shortcuts: Vec::new(),
            shortcuts_disabled: false,
            startup_hidden: true,
            close_to_tray: true,
            tray_icon: 1,
            tray_color: None,
            global_actions: actions::default_actions(),
            presets: Vec::new(),
            preset_files: Vec::new(),
            output_directory: default_output_directory(),
            use_ffmpeg: false,
            panel: serde_json::Value::Null,
            tray_actions: Default::default(),
            disable_in_fullscreen: false,
            history_since: 0,
            capture_delay: 0,
            quick_format: quick_format(),
            video_format: video_format(),
            prefer_window_source: false,
            last_area: None,
            recording: RecordingSettings::default(),
        }
    }
}

impl Settings {
    pub fn set_cursor_visible(&mut self, visible: bool) {
        self.capture.cursor_policy = u8::from(visible);
        self.recording.include_cursor = visible;
    }
}

#[derive(Debug, Error)]
pub enum SettingsError {
    #[error("{label}: {0}", label = tr!(cannot_read_settings))]
    Read(#[from] std::io::Error),
    #[error("{label}: {0}", label = tr!(settings_parse_failed))]
    Parse(#[from] serde_json::Error),
    #[error("{}", tr!(missing_settings_version))]
    MissingVersion,
    #[error("{label} {0}", label = tr!(settings_version_unsupported))]
    FutureVersion(u32),
}

pub fn default_output_directory() -> PathBuf {
    dirs::picture_dir()
        .map(|pictures| pictures.join("RitsukageCapture"))
        .unwrap_or_else(|| {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join("RitsukageCapture")
        })
}
pub fn data_directory() -> PathBuf {
    if let Some(dir) = std::env::var_os("RITSUKAGE_CAPTURE_DATA")
        .or_else(|| std::env::var_os("RITSUKAGE_GIF_DATA"))
    {
        return dir.into();
    }
    ProjectDirs::from("cn", "Ritsukage", "RitsukageCapture")
        .map(|dirs| dirs.data_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".RitsukageCapture"))
}
pub fn settings_path() -> PathBuf {
    data_directory().join("settings.json")
}

pub fn load_or_default(path: &Path) -> Result<Settings, SettingsError> {
    if !path.exists() {
        return Ok(Settings::default());
    }
    let data = fs::read_to_string(path)?;
    from_document(serde_json::from_str(data.trim_start_matches('\u{feff}'))?)
}

pub fn from_document(raw: serde_json::Value) -> Result<Settings, SettingsError> {
    let raw_version = raw
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0) as u32;
    if raw_version == 0 {
        return Err(SettingsError::MissingVersion);
    }
    if raw_version > CURRENT_SCHEMA {
        return Err(SettingsError::FutureVersion(raw_version));
    }
    let has_cursor_policy = raw.pointer("/capture/CursorPolicy").is_some();
    let mut settings: Settings = serde_json::from_value(raw)?;
    settings.schema_version = CURRENT_SCHEMA;
    settings.network.normalize();
    settings.translation.normalize();
    settings.capture.normalize();
    settings.set_cursor_visible(if has_cursor_policy {
        settings.capture.cursor_policy == 1
    } else {
        settings.recording.include_cursor
    });
    settings.annotation.normalize();
    settings.input.merge_recording_shortcuts();
    Ok(settings)
}

pub fn save(path: &Path, settings: &Settings) -> Result<(), SettingsError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    fs::write(&temporary, serde_json::to_vec_pretty(settings)?)?;
    fs::rename(temporary, path)?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationStatus {
    NotFound,
    Migrated,
    Failed,
}

#[derive(Debug, Clone)]
pub struct MigrationReport {
    pub status: MigrationStatus,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub message: String,
}

fn property<'a>(value: &'a serde_json::Value, name: &str) -> Option<&'a serde_json::Value> {
    value
        .as_object()?
        .iter()
        .find_map(|(key, value)| key.eq_ignore_ascii_case(name).then_some(value))
}

fn string_property(value: &serde_json::Value, name: &str) -> Option<String> {
    property(value, name)
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned)
}

fn bool_property(value: &serde_json::Value, name: &str) -> Option<bool> {
    property(value, name).and_then(serde_json::Value::as_bool)
}

fn u32_property(value: &serde_json::Value, name: &str) -> Option<u32> {
    property(value, name)
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
}

fn map_legacy_format(value: &serde_json::Value) -> Option<String> {
    if let Some(format) = value.as_str() {
        return Some(format.to_ascii_lowercase());
    }
    let number = value.as_u64()?;
    Some(
        match number {
            0 => "gif",
            1 => "webp",
            2 => "apng",
            3 => "png",
            4 => "jpeg",
            5 => "bmp",
            6 => "avif",
            _ => return None,
        }
        .into(),
    )
}

fn append_migration_log(destination: &Path, message: &str) -> Result<(), SettingsError> {
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let log = parent.join("migration.log");
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |value| value.as_secs());
    use std::io::Write;
    let mut file = fs::OpenOptions::new().create(true).append(true).open(log)?;
    writeln!(file, "{timestamp} {message}")?;
    Ok(())
}

pub fn migrate_from_old(
    source: &Path,
    destination: &Path,
) -> Result<MigrationReport, SettingsError> {
    if !source.exists() {
        return Ok(MigrationReport {
            status: MigrationStatus::NotFound,
            source: source.into(),
            destination: destination.into(),
            message: tr!(no_previous_settings_found).into(),
        });
    }
    let old = match fs::read_to_string(source) {
        Ok(old) => old,
        Err(error) => {
            let _ = append_migration_log(
                destination,
                &format!("failed source={} read_error={error}", source.display()),
            );
            return Err(error.into());
        }
    };
    let value: serde_json::Value = match serde_json::from_str(&old) {
        Ok(value) => value,
        Err(error) => {
            let _ = append_migration_log(
                destination,
                &format!("failed source={} error={error}", source.display()),
            );
            return Err(error.into());
        }
    };
    let settings = if value.get("schema_version").is_some() {
        load_or_default(source)?
    } else {
        from_legacy(&value)
    };
    if let Err(error) = save(destination, &settings) {
        let _ = append_migration_log(
            destination,
            &format!(
                "failed source={} destination={} error={error}",
                source.display(),
                destination.display()
            ),
        );
        return Err(error);
    }
    let message = format!(
        "migrated source={} destination={} shortcuts={} preset_files={}",
        source.display(),
        destination.display(),
        settings.shortcuts.len(),
        settings.preset_files.len()
    );
    let _ = append_migration_log(destination, &message);
    Ok(MigrationReport {
        status: MigrationStatus::Migrated,
        source: source.into(),
        destination: destination.into(),
        message: tr!(settings_imported).into(),
    })
}

pub fn from_legacy(value: &serde_json::Value) -> Settings {
    let mut settings = Settings::default();
    settings.legacy_prompt_handled = true;
    settings.desktop_toolbar = desktop_toolbar::DesktopToolbarPreferences::from_legacy(value);
    settings.close_to_tray = bool_property(value, "CloseToTray").unwrap_or(settings.close_to_tray);
    settings.capture = CaptureSettings::from_legacy(value);
    settings.annotation = AnnotationSettings::from_legacy(value);
    settings.pins = PinsSettings::from_legacy(value);
    settings.mouse = MouseSettings::from_legacy(value);
    settings.input = InputSettings::from_legacy(value);
    settings.global_mouse = GlobalMouseSettings::from_legacy(value);
    settings.storage = StorageSettings::from_legacy(value);
    settings.network = network::NetworkSettings::from_legacy(value);
    settings.translation = TranslationSettings::from_legacy(value);
    settings.system = SystemPreferences::from_legacy(value);
    if let Some(language) = string_property(value, "Language") {
        settings.language = match language.as_str() {
            "zh-Hans" | "en" => language,
            _ => system_language(),
        };
    }
    if let Some(theme) = string_property(value, "theme")
        .or_else(|| string_property(property(value, "appearance")?, "themeMode"))
    {
        settings.theme = match theme.to_ascii_lowercase().as_str() {
            "dark" => "dark".into(),
            "light" => "light".into(),
            _ => "system".into(),
        };
    }
    if let Some(appearance) = property(value, "Appearance") {
        let a = &mut settings.appearance;
        a.accent = u32_property(appearance, "AccentColor").unwrap_or(a.accent) | 0xff00_0000;
        a.mask = u32_property(appearance, "SelectionMaskColor").unwrap_or(a.mask);
        a.click_through_shade =
            u32_property(appearance, "ClickThroughShadeColor").unwrap_or(a.click_through_shade);
        a.color_dialog_style = u32_property(appearance, "ColorDialogStyle")
            .unwrap_or(0)
            .min(1) as u8;
        a.save_dialog_style = u32_property(appearance, "SaveDialogStyle")
            .unwrap_or(0)
            .min(1) as u8;
        a.locked = u32_property(appearance, "LockedWindowColor").unwrap_or(a.locked);
        a.border = u32_property(appearance, "SelectionBorderColor");
        a.follow_theme_border(
            bool_property(appearance, "SelectionBorderFollowsTheme").unwrap_or(true),
        );
        a.width = property(appearance, "SelectionBorderWidth")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(4.)
            .clamp(0., 20.)
            .round() as f32;
        a.anchors = u32_property(appearance, "SelectionAnchors")
            .unwrap_or(2)
            .min(2);
        a.animate = bool_property(appearance, "AnimateSelection").unwrap_or_default();
        a.toolbar_size = u32_property(appearance, "ToolbarIconSize")
            .unwrap_or(1)
            .min(2);
        settings.tray_icon = u32_property(appearance, "TrayIcon").unwrap_or(1);
        settings.tray_color = u32_property(appearance, "TrayIconColor");
        if let Some(mode) = u32_property(appearance, "ThemeMode") {
            settings.theme = match mode {
                1 => "light",
                2 => "dark",
                _ => "system",
            }
            .into();
        }
    }
    if let Some(policy) = property(value, "HotkeyPolicy") {
        settings.shortcuts_disabled = !bool_property(policy, "ShortcutsEnabled").unwrap_or(true);
        settings.disable_in_fullscreen =
            bool_property(policy, "DisableInFullscreen").unwrap_or(false);
    }
    if let Some(system) = property(value, "System") {
        settings.startup_hidden = bool_property(system, "StartupHidden").unwrap_or(true);
        for (slot, key) in settings.tray_actions.iter_mut().zip([
            "TraySingleClick",
            "TrayDoubleClick",
            "TrayMiddleClick",
        ]) {
            *slot = match u32_property(system, key) {
                Some(0) => "none",
                Some(1) => "screenshot",
                Some(2) => "pin",
                Some(4) => "settings",
                Some(8) => "shortcuts",
                Some(16) => "pins",
                _ => continue,
            }
            .into();
        }
    }
    settings.prefer_window_source = u32_property(value, "CaptureSource") == Some(1)
        || string_property(value, "CaptureSource")
            .is_some_and(|source| source.eq_ignore_ascii_case("Window"));
    settings.panel = serde_json::json!({
        "quick_divisor":u32_property(value,"Divisor").unwrap_or(2).clamp(1,100),
        "quality":match u32_property(value,"Quality") {
            Some(0) => 45, Some(2) => 100, _ => 80,
        },
        "show_background":bool_property(value,"ShowBackground").unwrap_or(true),
        "custom_background":string_property(value,"BackgroundImage").filter(|s|!s.is_empty()),
    });
    if let Some(screen) = property(value, "ScreenshotRecording") {
        settings.panel["screenshot"] = screen.clone();
        if let Some(effects) = property(screen, "InputEffects") {
            settings.panel["input_effects"] = effects.clone();
        }
    }
    if let Some(video) = property(value, "VideoRecording") {
        settings.recording.include_microphone = bool_property(video, "Microphone").unwrap_or(false);
        settings.recording.include_system_audio =
            bool_property(video, "SystemAudio").unwrap_or(false);
        if u32_property(video, "Container") == Some(1) {
            settings.video_format = "webm".into();
        }
        settings.panel["video_fps"] = u32_property(video, "Fps")
            .unwrap_or(30)
            .clamp(1, 100)
            .into();
        settings.panel["video_divisor"] = u32_property(video, "Divisor")
            .unwrap_or(1)
            .clamp(1, 100)
            .into();
        settings.panel["video_directory"] = string_property(video, "OutputDirectory")
            .filter(|path| !path.trim().is_empty())
            .into();
        settings.panel["video_quality"] = match u32_property(video, "Quality") {
            Some(18) => 100,
            Some(28) => 45,
            _ => 80,
        }
        .into();
        settings.panel["system"] = string_property(video, "SystemDevice").into();
        settings.panel["microphone"] = string_property(video, "MicrophoneDevice").into();
    }
    settings.set_cursor_visible(settings.capture.cursor_policy == 1);
    if let Some(output) = string_property(value, "outputDirectory").filter(|s| !s.trim().is_empty())
    {
        settings.output_directory = PathBuf::from(output);
    }
    if let Some(fps) = u32_property(value, "fps")
        .or_else(|| u32_property(property(value, "videoRecording")?, "fps"))
    {
        settings.recording.fps = fps.clamp(1, 100);
    }
    if let Some(system_audio) = bool_property(value, "includeSystemAudio") {
        settings.recording.include_system_audio = system_audio;
    }
    if let Some(use_ffmpeg) = bool_property(value, "useFfmpeg") {
        settings.use_ffmpeg = use_ffmpeg;
    }
    if let Some(format) = property(value, "format").and_then(map_legacy_format) {
        settings.quick_format = format;
    }
    if let Some(files) = property(value, "presetFiles").and_then(serde_json::Value::as_array) {
        settings.preset_files = files
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(PathBuf::from)
            .collect();
    }
    if let Some(actions) = property(value, "GlobalActions").and_then(|v| v.as_array()) {
        settings.global_actions.clone_from(actions);
        for item in actions {
            if bool_property(item, "Enabled") == Some(false) {
                continue;
            }
            let Some(gesture) = string_property(item, "Shortcut").filter(|s| !s.is_empty()) else {
                continue;
            };
            let action = match u32_property(item, "Kind") {
                Some(0) => "select_region",
                Some(1) => "toggle_record",
                Some(3) => "stop",
                Some(10) => "show",
                Some(14) => "screenshot_copy",
                Some(20) => "restore_pin",
                Some(24) => "close_pins",
                Some(26) => "toggle_shortcuts",
                Some(4) => "screenshot",
                Some(8) => "video_record",
                Some(15) => "pin_selection",
                Some(21) => "clipboard_pin",
                Some(23) => "long_screenshot",
                Some(25) => "toggle_pins",
                _ => continue,
            };
            settings.shortcuts.push(ShortcutBinding {
                action: action.into(),
                gesture,
            });
        }
    }
    if let Some(shortcuts) =
        property(value, "selectionShortcuts").and_then(serde_json::Value::as_object)
    {
        for (action, gestures) in shortcuts {
            if let Some(gesture) = gestures
                .as_array()
                .and_then(|items| items.first())
                .and_then(serde_json::Value::as_str)
            {
                settings.shortcuts.push(ShortcutBinding {
                    action: action.clone(),
                    gesture: gesture.to_owned(),
                });
            }
        }
    }
    if let Some(hotkeys) = property(value, "presetHotkeys").and_then(serde_json::Value::as_array) {
        for hotkey in hotkeys {
            let preset = string_property(hotkey, "preset");
            let gesture = string_property(hotkey, "shortcut");
            if let (Some(preset), Some(gesture)) = (preset, gesture) {
                settings.shortcuts.push(ShortcutBinding {
                    action: format!("preset:{preset}"),
                    gesture,
                });
            }
        }
    }
    settings
}
pub fn legacy_settings_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = std::env::var_os("RITSUKAGE_DATA_DIRECTORY")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        candidates.push(dir.join("settings.json"));
    }
    for name in ["RitsukageGif", "RitsukageGifRust"] {
        if let Some(local) = dirs::data_local_dir() {
            candidates.push(local.join(name).join("settings.json"));
        }
        if let Some(config) = dirs::config_dir() {
            candidates.push(config.join(name).join("settings.json"));
        }
    }
    if let Some(project) = ProjectDirs::from("cn", "Ritsukage", "RitsukageGifRust") {
        candidates.push(project.data_dir().join("settings.json"));
    }
    candidates
}

pub fn pending_legacy_import(settings: &Settings) -> Option<PathBuf> {
    if settings.legacy_prompt_handled {
        return None;
    }
    let destination = settings_path();
    legacy_settings_candidates()
        .into_iter()
        .find(|p| p != &destination && p.is_file())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn temp_file(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ritsukage-{}-{name}.json", std::process::id()))
    }

    #[test]
    fn saves_and_loads_versioned_settings() {
        let path = temp_file("settings");
        let settings = Settings::default();
        save(&path, &settings).unwrap();
        assert_eq!(load_or_default(&path).unwrap(), settings);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn migration_keeps_source_file() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("old");
        let destination = dir.path().join("new");
        fs::write(
            &source,
            r#"{"theme":"dark","outputDirectory":"C:\\out","fps":48}"#,
        )
        .unwrap();
        let report = migrate_from_old(&source, &destination).unwrap();
        assert_eq!(report.status, MigrationStatus::Migrated);
        assert!(source.exists());
        assert_eq!(load_or_default(&destination).unwrap().theme, "dark");
        let _ = fs::remove_file(source);
        let _ = fs::remove_file(destination);
    }

    #[test]
    fn migration_failure_keeps_source_and_destination_absent() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("invalid-old");
        let destination = dir.path().join("invalid-new");
        let log = destination.parent().unwrap().join("migration.log");
        let _ = fs::remove_file(&log);
        fs::write(&source, b"{invalid json").unwrap();
        assert!(migrate_from_old(&source, &destination).is_err());
        assert!(source.exists());
        assert!(!destination.exists());
        assert!(fs::read_to_string(&log).unwrap().contains("failed"));
        let _ = fs::remove_file(source);
        let _ = fs::remove_file(destination);
        let _ = fs::remove_file(log);
    }

    #[test]
    fn migration_copies_shortcuts_presets_and_recording_flags_and_logs() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("rich-old");
        let destination = dir.path().join("rich-new");
        let log = destination.parent().unwrap().join("migration.log");
        let _ = fs::remove_file(&log);
        fs::write(
            &source,
            r#"{
                "Appearance":{"ThemeMode":"Dark"},
                "OutputDirectory":"C:\\captures",
                "Fps":48,
                "CaptureSource":1,
                "Cursor":false,
                "Sound":false,
                "UseFfmpeg":true,
                "Format":"WebP",
                "PresetFiles":["one.rgpreset"],
                "SelectionShortcuts":{"start":["Ctrl+Shift+S"]},
                "PresetHotkeys":[{"Preset":"one","Shortcut":"Ctrl+1"}]
            }"#,
        )
        .unwrap();
        let report = migrate_from_old(&source, &destination).unwrap();
        let migrated = load_or_default(&destination).unwrap();
        assert_eq!(report.status, MigrationStatus::Migrated);
        assert_eq!(migrated.theme, "dark");
        assert_eq!(migrated.recording.fps, 48);
        assert!(migrated.prefer_window_source);
        assert!(!migrated.recording.include_cursor);
        assert!(!migrated.recording.include_system_audio);
        assert!(migrated.use_ffmpeg);
        assert_eq!(migrated.quick_format, "webp");
        assert!(migrated.presets.is_empty());
        assert_eq!(migrated.preset_files, vec![PathBuf::from("one.rgpreset")]);
        assert_eq!(migrated.shortcuts.len(), 2);
        assert!(migrated
            .shortcuts
            .iter()
            .any(|binding| { binding.action == "preset:one" && binding.gesture == "Ctrl+1" }));
        assert!(log.exists());
        assert!(fs::read_to_string(&log).unwrap().contains("migrated"));
        let _ = fs::remove_file(source);
        let _ = fs::remove_file(destination);
        let _ = fs::remove_file(log);
    }

    #[test]
    fn future_settings_version_is_rejected() {
        let path = temp_file("future");
        fs::write(&path, br#"{"schema_version":999}"#).unwrap();
        assert!(matches!(
            load_or_default(&path),
            Err(SettingsError::FutureVersion(999))
        ));
        let _ = fs::remove_file(path);
    }

    #[test]
    fn older_recording_settings_get_new_input_defaults() {
        let path = temp_file("legacy-recording-fields");
        fs::write(
            &path,
            br#"{"schema_version":1,"theme":"system","shortcuts":[],"presets":[],"output_directory":".","recording":{"fps":30,"include_cursor":true,"include_system_audio":false,"include_microphone":false}}"#,
        )
        .unwrap();
        let settings = load_or_default(&path).unwrap();
        assert_eq!(settings.capture.cursor_policy, 1);
        assert!(!settings.recording.record_input);
        assert!(settings.recording.show_clicks);
        assert_eq!(settings.recording.click_radius, 24);
        let _ = fs::remove_file(path);
    }

    #[test]
    fn default_output_directory_is_application_scoped() {
        assert_eq!(
            default_output_directory().file_name().unwrap(),
            "RitsukageCapture"
        );
    }
}
