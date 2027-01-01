use super::*;
use ritsukage_settings_core::{from_legacy, CURRENT_SCHEMA};
use serde::Deserialize;
use std::io::{Read, Write};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const FOLLOW_THEME: &str = "/Appearance/SelectionBorderFollowsTheme";

// Whole documents always use the Rust schema. Translate old paths only at the
// command boundary, so aliases cannot get out of sync with the actual setting.
fn pointer(path: &str, settings: &Settings) -> Result<String, String> {
    if !path.is_empty() && !path.starts_with('/') {
        return Err(tr!(cli_settings_path_requires_slash).into());
    }
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'~' && !matches!(bytes.next(), Some(b'0' | b'1')) {
            return Err(tr!(cli_settings_invalid_path_escape).into());
        }
    }
    for (old, native) in [
        ("/GlobalActions", "/global_actions"),
        (
            "/ScreenshotRecording/ToolbarCaptureMode",
            "/system/toolbar_capture_mode",
        ),
        (
            "/ScreenshotRecording/AutoExitAfterEncoding",
            "/system/auto_exit_after_encoding",
        ),
        ("/ScreenshotRecording/InputEffects", "/panel/input_effects"),
        ("/ScreenshotRecording", "/panel/screenshot"),
        ("/PresetFiles", "/preset_files"),
        ("/Shortcuts", "/shortcuts"),
    ] {
        if let Some(rest) = path.strip_prefix(old) {
            if rest.is_empty() || rest.starts_with('/') {
                return Ok(format!("{native}{rest}"));
            }
        }
    }
    Ok(match path {
        "/Language" => "/language",
        "/Fps" => "/recording/fps",
        "/CaptureSource" => "/prefer_window_source",
        "/Divisor" => "/panel/quick_divisor",
        "/Format" => "/quick_format",
        "/Quality" => "/panel/quality",
        "/ShowBackground" => "/panel/show_background",
        "/BackgroundImage" => "/panel/custom_background",
        "/Cursor" | "/CapturePreferences/CursorPolicy" => "/recording/include_cursor",
        "/Appearance/ThemeMode" | "/Theme" => "/theme",
        "/Appearance/AccentColor" => "/appearance/accent",
        "/Appearance/ClickThroughShadeColor" => "/appearance/click_through_shade",
        "/Appearance/ColorDialogStyle" => "/appearance/color_dialog_style",
        "/Appearance/SaveDialogStyle" => "/appearance/save_dialog_style",
        "/Appearance/SelectionMaskColor" => "/appearance/mask",
        "/Appearance/LockedWindowColor" => "/appearance/locked",
        "/Appearance/ToolbarIconSize" => "/appearance/toolbar_size",
        "/Appearance/SelectionBorderWidth" => "/appearance/width",
        "/Appearance/SelectionBorderColor" if settings.appearance.border.is_none() => {
            "/appearance/inactive_border"
        }
        "/Appearance/SelectionBorderColor" => "/appearance/border",
        "/Appearance/FontFamily" => "/system/font_family",
        "/Appearance/SelectionAnchors" => "/appearance/anchors",
        "/Appearance/AnimateSelection" => "/appearance/animate",
        "/Appearance/TrayIcon" => "/tray_icon",
        "/Appearance/TrayIconColor" => "/tray_color",
        "/OutputDirectory" => "/output_directory",
        "/VideoRecording/OutputDirectory" => "/panel/video_directory",
        "/VideoRecording/Quality" => "/panel/video_quality",
        "/CloseToTray" => "/close_to_tray",
        "/UseFfmpeg" => "/use_ffmpeg",
        "/HotkeyPolicy/DisableInFullscreen" => "/disable_in_fullscreen",
        "/HotkeyPolicy/ShortcutsEnabled" => "/shortcuts_disabled",
        "/System/StartupHidden" => "/startup_hidden",
        "/MinimizeToTray" => "/system/minimize_to_tray",
        "/CheckForUpdates" => "/system/auto_updates",
        "/System/UpdateChannel" => "/system/preview_updates",
        "/System/IgnoreCopyMacros" => "/system/ignore_copy_macros",
        "/System/ExplorerContextMenu" => "/system/explorer_context_menu",
        "/System/RunAsAdministrator" => "/system/run_as_administrator",
        "/System/TraySingleClick" => "/tray_actions/0",
        "/System/TrayDoubleClick" => "/tray_actions/1",
        "/System/TrayMiddleClick" => "/tray_actions/2",
        "/VideoRecording/Container" => "/video_format",
        "/VideoRecording/Fps" => "/panel/video_fps",
        "/VideoRecording/Divisor" => "/panel/video_divisor",
        "/VideoRecording/SystemAudio" => "/recording/include_system_audio",
        "/VideoRecording/Microphone" => "/recording/include_microphone",
        "/VideoRecording/SystemDevice" => "/panel/system",
        "/VideoRecording/MicrophoneDevice" => "/panel/microphone",
        _ => path,
    }
    .to_owned())
}

fn convert(path: &str, value: Value, to_native: bool) -> Result<Value, String> {
    let pairs: &[(u32, &str)] = match path {
        "/Format" => &[(0, "gif"), (1, "webp"), (2, "apng")],
        "/Appearance/ThemeMode" => &[(0, "system"), (1, "light"), (2, "dark")],
        "/VideoRecording/Container" => &[(0, "mp4"), (1, "webm")],
        "/System/TraySingleClick" | "/System/TrayDoubleClick" | "/System/TrayMiddleClick" => {
            if !to_native && value == "" {
                return Ok(json!(match path {
                    "/System/TraySingleClick" => 1,
                    "/System/TrayMiddleClick" => 2,
                    _ => 0,
                }));
            }
            &[
                (0, "none"),
                (1, "screenshot"),
                (2, "pin"),
                (4, "settings"),
                (8, "shortcuts"),
                (16, "pins"),
            ]
        }
        "/HotkeyPolicy/ShortcutsEnabled" => {
            return value
                .as_bool()
                .map(|v| json!(!v))
                .ok_or_else(|| tr!(cli_settings_boolean_required, path))
        }
        "/CaptureSource" if to_native && value.is_string() => {
            return match value.as_str() {
                Some(name) if name.eq_ignore_ascii_case("window") => Ok(json!(true)),
                Some(name) if name.eq_ignore_ascii_case("screen") => Ok(json!(false)),
                _ => Err(tr!(cli_settings_invalid_recording_source).into()),
            }
        }
        "/System/UpdateChannel" | "/CapturePreferences/CursorPolicy" | "/CaptureSource" => {
            return match (to_native, value.as_u64(), value.as_bool()) {
                (true, Some(n @ 0..=1), _) => Ok(json!(n == 1)),
                (false, _, Some(b)) => Ok(Value::from(u8::from(b))),
                _ => Err(tr!(cli_settings_binary_choice_required, path)),
            }
        }
        "/VideoRecording/Quality" => {
            return match (to_native, value.as_u64()) {
                (true, Some(18)) => Ok(json!(100)),
                (true, Some(23)) => Ok(json!(80)),
                (true, Some(28)) => Ok(json!(45)),
                (false, Some(q)) => Ok(json!(if q >= 90 {
                    18
                } else if q > 62 {
                    23
                } else {
                    28
                })),
                _ => Err(tr!(cli_settings_invalid_video_quality, value)),
            };
        }
        "/Quality" => {
            let presets = [45, 80, 100];
            return match (to_native, value.as_u64()) {
                (true, Some(n @ 0..=2)) => Ok(json!(presets[n as usize])),
                (false, Some(n)) => Ok(json!(match n {
                    0..=62 => 0,
                    63..=89 => 1,
                    _ => 2,
                })),
                _ => Err(tr!(cli_settings_three_way_choice_required, path)),
            };
        }
        "/BackgroundImage" if to_native && value == "" => return Ok(Value::Null),
        "/BackgroundImage" if !to_native && value.is_null() => return Ok(json!("")),
        _ => return Ok(value),
    };
    for &(number, name) in pairs {
        if to_native && value.as_u64() == Some(u64::from(number)) {
            return Ok(json!(name));
        }
        if !to_native && value == name {
            return Ok(json!(number));
        }
    }
    Err(tr!(cli_settings_legacy_conversion_failed, path, value))
}

fn document(settings: &Settings) -> Result<Value, String> {
    let mut root = serde_json::to_value(settings).map_err(|e| e.to_string())?;
    let panel = if settings.panel.is_null() {
        recorder::Recorder::default()
    } else {
        serde_json::from_value(root["panel"].take())
            .map_err(|e| tr!(cli_settings_invalid_recorder, e))?
    };
    root["panel"] = panel.save_preferences();
    Ok(root)
}

fn replace(root: &mut Value, path: &str, new: Option<Value>) -> Result<(), String> {
    let invalid = || tr!(cli_settings_invalid_path, path);
    let (parent, key) = path.rsplit_once('/').ok_or_else(invalid)?;
    let key = key.replace("~1", "/").replace("~0", "~");
    match root.pointer_mut(parent).ok_or_else(invalid)? {
        Value::Object(map) => {
            if let Some(value) = new {
                map.insert(key, value);
            } else {
                map.remove(&key).ok_or_else(invalid)?;
            }
        }
        Value::Array(items) if key == "-" => items.push(new.ok_or_else(invalid)?),
        Value::Array(items) => {
            let index = key.parse::<usize>().map_err(|_| invalid())?;
            if index >= items.len() || index.to_string() != key {
                return Err(invalid());
            }
            if let Some(value) = new {
                items[index] = value;
            } else {
                items.remove(index);
            }
        }
        _ => return Err(invalid()),
    }
    Ok(())
}

// Serde accepts extra fields by default. Reject fields lost by deserializing,
// instead of reporting that a misspelled property was successfully changed.
fn check_fields(input: &Value, parsed: &Value) -> Result<(), String> {
    match input {
        Value::Object(map) => {
            for (name, value) in map {
                let field = parsed
                    .get(name)
                    .ok_or_else(|| tr!(cli_settings_unknown_name, name))?;
                check_fields(value, field)?;
            }
        }
        Value::Array(items) => {
            for (index, value) in items.iter().enumerate() {
                check_fields(value, &parsed[index])?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn decode(root: Value, changed: &str) -> Result<Settings, String> {
    let legacy = root.get("schema_version").is_none() && root.get("Fps").is_some();
    let mut settings: Settings = if legacy {
        if !matches!(root["Fps"].as_u64(), Some(1..=100))
            || !root["OutputDirectory"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
        {
            return Err(tr!(cli_settings_missing_legacy_fields).into());
        }
        for key in ["/Divisor", "/VideoRecording/Fps", "/VideoRecording/Divisor"] {
            if let Some(value) = root.pointer(key) {
                if !matches!(value.as_u64(), Some(1..=100)) {
                    return Err(tr!(cli_settings_percent_out_of_range, key));
                }
            }
        }
        let mut old = from_legacy(&root);
        if let Some(quality) = root.get("Quality") {
            old.panel["quality"] = convert("/Quality", quality.clone(), true)?;
        }
        old
    } else {
        Settings::deserialize(&root).map_err(|e| tr!(cli_settings_invalid_format, e))?
    };
    let mut parsed = document(&settings)?;
    if !legacy {
        check_fields(&root, &parsed)?;
        if settings.capture.cursor_policy > 1 {
            return Err(tr!(cli_settings_invalid_cursor_policy).into());
        }
        settings.set_cursor_visible(
            if matches!(changed, "/recording" | "/recording/include_cursor")
                || root.pointer("/capture/CursorPolicy").is_none()
            {
                settings.recording.include_cursor
            } else {
                settings.capture.cursor_policy == 1
            },
        );
    }
    settings.panel = parsed["panel"].take();
    if settings.schema_version != CURRENT_SCHEMA {
        return Err(tr!(cli_settings_unsupported_version).into());
    }
    if !matches!(settings.language.as_str(), "system" | "zh-Hans" | "en") {
        return Err(tr!(unsupported_language).into());
    }
    if !matches!(settings.theme.as_str(), "system" | "light" | "dark") || settings.tray_icon > 3 {
        return Err(tr!(invalid_theme_or_tray_icon).into());
    }
    for action in &settings.tray_actions {
        if !matches!(
            action.as_str(),
            "" | "none"
                | "screenshot"
                | "pin"
                | "settings"
                | "shortcuts"
                | "pins"
                | "show"
                | "quick"
                | "video"
        ) {
            return Err(tr!(cli_settings_unsupported_tray_action, action));
        }
    }
    if settings
        .output_directory
        .to_string_lossy()
        .trim()
        .is_empty()
    {
        return Err(tr!(cli_settings_output_directory_required).into());
    }
    if !(1..=100).contains(&settings.recording.fps)
        || !(4..=96).contains(&settings.recording.click_radius)
        || settings.capture_delay > 60
    {
        return Err(tr!(cli_settings_invalid_capture_values).into());
    }
    if !matches!(settings.quick_format.as_str(), "gif" | "webp" | "apng")
        || !matches!(
            settings.video_format.as_str(),
            "mp4" | "webm" | "gif" | "webp" | "apng"
        )
    {
        return Err(tr!(invalid_recording_format).into());
    }
    if settings
        .presets
        .iter()
        .any(|item| item.width == 0 || item.height == 0 || !(1..=100).contains(&item.fps))
    {
        return Err(tr!(cli_settings_invalid_preset_dimensions_or_fps).into());
    }
    if settings
        .last_area
        .is_some_and(|[_, _, w, h]| w <= 0 || h <= 0)
    {
        return Err(tr!(cli_settings_invalid_last_area).into());
    }
    for (key, min, max) in [
        ("quick_divisor", 1, 100),
        ("video_divisor", 1, 100),
        ("video_fps", 1, 100),
        ("quality", 0, 100),
        ("countdown", 0, 3600),
        ("limit", 0, 86400),
        ("system_gain", 0, 200),
        ("microphone_gain", 0, 200),
    ] {
        if !settings.panel[key]
            .as_u64()
            .is_some_and(|n| (min..=max).contains(&n))
        {
            return Err(tr!(cli_settings_value_out_of_range, key, min, max));
        }
    }
    Ok(settings)
}

fn parse(data: &[u8]) -> Result<Value, String> {
    if data.len() > MAX_BYTES {
        return Err(tr!(cli_settings_file_too_large).into());
    }
    serde_json::from_slice(data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data))
        .map_err(|e| tr!(cli_settings_invalid_json, e))
}

fn import(path: &str) -> Result<Settings, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut data = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    decode(parse(&data)?, "")
}

fn export(settings: &Settings, path: &str) -> Result<PathBuf, String> {
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    let data = serde_json::to_vec_pretty(&document(settings)?).map_err(|e| e.to_string())?;
    if data.len() > MAX_BYTES {
        return Err(tr!(cli_settings_file_too_large).into());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().ok_or(tr!(invalid_export_path))?)
        .map_err(|e| e.to_string())?;
    tmp.write_all(&data).map_err(|e| e.to_string())?;
    tmp.persist(&path).map_err(|e| e.to_string())?;
    Ok(path)
}

pub(super) fn apply(settings: &mut Settings, args: &[String]) -> Result<Value, String> {
    let mut reply = json!({"Success":true,"ExitCode":0,"State":"idle"});
    let Some((cmd, rest)) = args.split_first() else {
        return Err(tr!(cli_settings_usage).into());
    };
    if cmd != "settings" {
        return Err(tr!(cli_settings_usage).into());
    }
    let was_window = settings.prefer_window_source;
    match rest {
        [op] if op == "show" || op == "get" => reply["SettingsValue"] = document(settings)?,
        [op, path] if path == FOLLOW_THEME && op == "get" => {
            reply["SettingsValue"] = json!(settings.appearance.border.is_none());
        }
        [op, path, text] if path == FOLLOW_THEME && op == "set" => {
            let follow = parse(text.as_bytes())?
                .as_bool()
                .ok_or_else(|| tr!(cli_settings_boolean_required, path))?;
            settings.appearance.follow_theme_border(follow);
        }
        [op, path] if path == FOLLOW_THEME && op == "reset" => {
            settings.appearance.follow_theme_border(true);
        }
        [op, path] if op == "get" => {
            let key = pointer(path, settings)?;
            let mut root = document(settings)?;
            let value = root
                .pointer_mut(&key)
                .ok_or_else(|| tr!(cli_settings_path_not_found, path))?
                .take();
            reply["SettingsValue"] = convert(path, value, false)?;
        }
        [op, path, text] if op == "set" => {
            let key = pointer(path, settings)?;
            let mut value = parse(text.as_bytes())?;
            if !key.is_empty() {
                let mut root = document(settings)?;
                replace(&mut root, &key, Some(convert(path, value, true)?))?;
                value = root;
            }
            *settings = decode(value, &key)?;
        }
        [op, path] if op == "import" => *settings = import(path)?,
        [op, path] if op == "export" => reply["Output"] = json!(export(settings, path)?),
        [op] | [op, _] if op == "reset" => {
            let key = pointer(rest.get(1).map_or("", String::as_str), settings)?;
            let mut defaults = document(&Settings::default())?;
            if key.is_empty() {
                *settings = decode(defaults, "")?;
            } else {
                let mut root = document(settings)?;
                replace(&mut root, &key, defaults.pointer_mut(&key).map(Value::take))?;
                *settings = decode(root, &key)?;
            }
        }
        _ => return Err(tr!(cli_settings_usage).into()),
    }
    if was_window != settings.prefer_window_source
        && matches!(
            rest.get(1).map(String::as_str),
            Some("/CaptureSource" | "/prefer_window_source")
        )
    {
        settings.last_area = None;
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(settings: &mut Settings, args: &[&str]) -> Result<Value, String> {
        let args = std::iter::once("settings")
            .chain(args.iter().copied())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        apply(settings, &args)
    }

    #[test]
    fn aliases_share_state_and_invalid_writes_are_atomic() {
        let mut settings = Settings::default();
        command(&mut settings, &["set", "/Fps", "30"]).unwrap();
        assert_eq!(
            command(&mut settings, &["get", "/recording/fps"]).unwrap()["SettingsValue"],
            30
        );
        command(&mut settings, &["set", "/Appearance/ThemeMode", "2"]).unwrap();
        assert_eq!(settings.theme, "dark");
        command(&mut settings, &["set", "/System/StartupHidden", "true"]).unwrap();
        assert!(settings.startup_hidden);
        settings.last_area = Some([0, 0, 640, 360]);
        command(&mut settings, &["set", "/CaptureSource", r#""Window""#]).unwrap();
        assert!(settings.prefer_window_source);
        assert_eq!(settings.last_area, None);
        assert_eq!(
            command(&mut settings, &["get", "/CaptureSource"]).unwrap()["SettingsValue"],
            1
        );
        command(&mut settings, &["set", "/CaptureSource", "0"]).unwrap();
        assert!(!settings.prefer_window_source);
        command(&mut settings, &["set", "/Cursor", "true"]).unwrap();
        assert_eq!(settings.capture.cursor_policy, 1);
        command(&mut settings, &["set", "/capture/CursorPolicy", "0"]).unwrap();
        assert!(!settings.recording.include_cursor);
        command(
            &mut settings,
            &["set", "/CapturePreferences/CursorPolicy", "1"],
        )
        .unwrap();
        assert!(settings.recording.include_cursor);
        command(&mut settings, &["reset", "/recording/include_cursor"]).unwrap();
        assert_eq!(settings.capture.cursor_policy, 0);
        let before = settings.clone();
        for (path, value) in [
            ("/Fps", "0"),
            ("/fps", "30"),
            ("/VideoRecording/Fps", "101"),
            ("/CaptureSource", "2"),
            ("/Cursor", "1"),
        ] {
            assert!(command(&mut settings, &["set", path, value]).is_err());
        }
        assert_eq!(settings, before);
        command(&mut settings, &["reset", "/Fps"]).unwrap();
        assert_eq!(settings.recording.fps, Settings::default().recording.fps);
    }

    #[test]
    fn theme_switch_keeps_custom_border_across_import_and_reset() {
        let color = "/Appearance/SelectionBorderColor";
        let mut settings = from_legacy(&json!({
            "Appearance": {"SelectionBorderFollowsTheme": true, "SelectionBorderColor": 42}
        }));
        assert_eq!(
            command(&mut settings, &["get", color]).unwrap()["SettingsValue"],
            42
        );
        command(&mut settings, &["set", FOLLOW_THEME, "false"]).unwrap();
        assert_eq!(settings.appearance.border, Some(42));
        command(&mut settings, &["reset", FOLLOW_THEME]).unwrap();
        assert_eq!(settings.appearance.border, None);
        command(&mut settings, &["set", color, "123"]).unwrap();
        settings = decode(document(&settings).unwrap(), "").unwrap();
        assert_eq!(
            command(&mut settings, &["get", FOLLOW_THEME]).unwrap()["SettingsValue"],
            true
        );
        command(&mut settings, &["set", FOLLOW_THEME, "false"]).unwrap();
        assert_eq!(settings.appearance.border, Some(123));
        command(&mut settings, &["reset", "/appearance"]).unwrap();
        assert_eq!(settings.appearance.custom_border(), None);
    }

    #[test]
    fn escaped_keys_and_appended_items_can_be_reset() {
        let mut settings = Settings::default();
        let original_count = settings.global_actions.len();
        command(
            &mut settings,
            &["set", "/GlobalActions/-", r#"{"a/b~c":true}"#],
        )
        .unwrap();
        let key = &format!("/global_actions/{original_count}/a~1b~0c");
        assert_eq!(
            command(&mut settings, &["get", key]).unwrap()["SettingsValue"],
            true
        );
        command(&mut settings, &["reset", key]).unwrap();
        assert!(command(&mut settings, &["get", key]).is_err());
        command(
            &mut settings,
            &["reset", &format!("/GlobalActions/{original_count}")],
        )
        .unwrap();
        assert_eq!(settings.global_actions, Settings::default().global_actions);
    }
}
