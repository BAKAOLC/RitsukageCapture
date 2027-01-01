use super::{click, Action, CaptureApp, Global, Key, Kind, Label, ShortcutBinding, CLICKS};

pub(super) const HOTKEYS: &[(&str, Label, Key, Action)] = &[
    (
        "screenshot",
        || crate::Tool::Screenshot.title(),
        Key::Screenshot,
        Action::OpenScreenshot,
    ),
    (
        "quick_record",
        || crate::Tool::QuickRecording.title(),
        Key::QuickRecord,
        Action::QuickRecord,
    ),
    (
        "video_record",
        || crate::Tool::VideoRecording.title(),
        Key::VideoRecord,
        Action::OpenRecorder,
    ),
    (
        "screenshot_copy",
        || tr!(capture_and_copy),
        Key::CopySelection,
        Action::CopySelection,
    ),
    (
        "pin_selection",
        || tr!(snip_and_pin),
        Key::PinSelection,
        Action::PinSelection,
    ),
    (
        "long_screenshot",
        || crate::Tool::LongScreenshot.title(),
        Key::LongScreenshot,
        Action::LongScreenshot,
    ),
    (
        "clipboard_pin",
        || tr!(pin_from_clipboard),
        Key::ClipboardPin,
        Action::ClipboardPin,
    ),
    (
        "restore_pin",
        || tr!(restore_last_closed_pin),
        Key::RestorePin,
        Action::RestorePin,
    ),
    (
        "close_pins",
        || tr!(close_all_pins),
        Key::ClosePins,
        Action::ClosePins(false),
    ),
    (
        "toggle_pins",
        || tr!(pin_toggle_all),
        Key::TogglePins,
        Action::TogglePins,
    ),
    (
        "select_region",
        || tr!(select_region),
        Key::SelectRegion,
        Action::SelectRegion,
    ),
    (
        "toggle_record",
        || tr!(start_or_stop_recording),
        Key::ToggleRecord,
        Action::ToggleRecord,
    ),
    (
        "pause",
        || tr!(pause_or_resume_recording),
        Key::Pause,
        Action::Pause,
    ),
    ("stop", || tr!(stop_recording), Key::Stop, Action::Stop),
    (
        "cancel",
        || tr!(cancel_capture),
        Key::Cancel,
        Action::Cancel,
    ),
    (
        "show",
        || tr!(pin_show_main_window),
        Key::ShowDashboard,
        Action::ShowDashboard,
    ),
    (
        "settings",
        || tr!(open_settings),
        Key::Settings,
        Action::Settings,
    ),
    (
        "toggle_shortcuts",
        || tr!(toggle_shortcuts),
        Key::ToggleShortcuts,
        Action::ToggleShortcuts,
    ),
];

fn migrated(kind: u32) -> Option<Key> {
    Some(match kind {
        0 => Key::SelectRegion,
        1 => Key::ToggleRecord,
        3 => Key::Stop,
        4 => Key::Screenshot,
        8 => Key::VideoRecord,
        10 => Key::ShowDashboard,
        14 => Key::CopySelection,
        15 => Key::PinSelection,
        20 => Key::RestorePin,
        21 => Key::ClipboardPin,
        23 => Key::LongScreenshot,
        24 => Key::ClosePins,
        25 => Key::TogglePins,
        26 => Key::ToggleShortcuts,
        _ => return None,
    })
}

impl CaptureApp {
    pub(super) fn editing_shortcuts(&self) -> bool {
        self.preferences.editing_shortcut() || self.recorder.managing_presets()
    }

    pub(crate) fn builtin_shortcuts() -> impl Iterator<Item = (&'static str, &'static str)> {
        HOTKEYS.iter().map(|(k, label, _, _)| (*k, label()))
    }

    pub(crate) fn migrated_shortcut(kind: u32) -> Option<&'static str> {
        let action = migrated(kind)?;
        HOTKEYS.iter().find(|h| h.2 == action).map(|h| h.0)
    }

    pub(crate) fn shortcut_error(&self) -> Option<&str> {
        self.pins.tray.shortcut_error.as_deref()
    }

    pub(crate) fn shortcut_active(&self, gesture: &str) -> bool {
        ritsukage_tray_core::ShortcutGesture::parse(gesture)
            .is_ok_and(|key| self.pins.tray.active_gestures.contains(&key))
    }

    pub(crate) fn tray_click_modified(&self, index: usize) -> bool {
        click(index, &self.settings.tray_actions[index]).0 != super::DEFAULT_CLICKS[index]
    }

    pub(crate) fn tray_click_setting(&mut self, ui: &mut egui::Ui, index: usize) {
        let value = &mut self.settings.tray_actions[index];
        let (key, title, _) = click(index, value);
        crate::preferences::dropdown(("tray-action", index))
            .width(ui.available_width())
            .selected_text(title())
            .truncate()
            .show_ui(ui, |ui| {
                for &(id, name, _) in CLICKS {
                    if ui.selectable_label(id == key, name()).clicked() {
                        *value = id.to_owned();
                    }
                }
            });
    }

    pub(crate) fn apply_shortcuts(&mut self) {
        self.shortcuts_enabled = !self.settings.shortcuts_disabled;
        let globals: Vec<_> = self
            .tray_actions()
            .into_iter()
            .map(|(id, label, gesture, show, kind, custom)| Global {
                id,
                label,
                gesture,
                show,
                kind: Kind::ALL[kind as usize],
                custom,
            })
            .collect();
        let editing = self.editing_shortcuts();
        let tray = &mut self.pins.tray;
        let policy = super::ShortcutPolicy {
            enabled: self.shortcuts_enabled,
            editing,
            fullscreen: tray.fullscreen,
            english: crate::english(),
        };
        if tray.applied == Some(policy)
            && tray.globals == globals
            && tray.bindings == self.settings.shortcuts
            && tray.shortcut_error.is_none()
        {
            return;
        }
        // Older exports mirror a subset of global actions into shortcuts.
        // Register only the authoritative action, retaining its ID and parameters.
        let mut bindings = self.settings.shortcuts.clone();
        for (index, global) in globals.iter().enumerate() {
            if let Some(action) = Self::migrated_shortcut(global.kind as u32) {
                bindings.retain(|b| b.action != action);
            }
            if !global.gesture.is_empty() {
                bindings.push(ShortcutBinding {
                    action: format!("global:{index}"),
                    gesture: global.gesture.clone(),
                });
            }
        }
        tray.applied = Some(policy);
        tray.globals = globals;
        tray.bindings.clone_from(&self.settings.shortcuts);
        tray.last = None;
        tray.shortcut_error = None;
        self.shortcut_actions.clear();
        tray.active_gestures.clear();
        #[cfg(windows)]
        use ritsukage_tray_core::ShortcutService;
        #[cfg(windows)]
        let Some(service) = &mut self._hotkeys
        else {
            tray.shortcut_error = Some(tr!(global_shortcuts_unavailable).into());
            return;
        };
        #[cfg(windows)]
        service.unregister_all();
        #[cfg(not(windows))]
        {
            tray.native = None;
        }
        if tray.fullscreen || policy.editing {
            return;
        }
        #[cfg(not(windows))]
        let mut native = Vec::new();
        #[cfg(not(windows))]
        let mut registered = ritsukage_tray_core::RegisteredShortcuts::default();
        for binding in &bindings {
            let key = if let Some(name) = binding.action.strip_prefix("preset:") {
                let Some(i) = tray.presets.iter().position(|(_, title)| title == name) else {
                    continue;
                };
                Key::Preset(i)
            } else if let Some(index) = binding
                .action
                .strip_prefix("global:")
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|i| *i < tray.globals.len())
            {
                Key::Global(index)
            } else if let Some(&(_, _, key, _)) = HOTKEYS.iter().find(|row| row.0 == binding.action)
            {
                key
            } else {
                continue;
            };
            let toggle = key == Key::ToggleShortcuts
                || matches!(key, Key::Global(i) if tray.globals[i].kind == Kind::ToggleGlobalShortcuts);
            if (!self.shortcuts_enabled && !toggle) || binding.gesture.trim().is_empty() {
                continue;
            }
            #[cfg(windows)]
            let result = service.register(key, &binding.gesture);
            #[cfg(not(windows))]
            let result = registered.register(key, &binding.gesture).map(|gesture| {
                let description = match key {
                    Key::Global(index) => tray.globals[index].label.as_str(),
                    Key::Preset(index) => tray.presets[index].1.as_str(),
                    _ => HOTKEYS
                        .iter()
                        .find(|row| row.2 == key)
                        .map_or(binding.action.as_str(), |row| (row.1)()),
                };
                native.push(ritsukage_tray_core::NativeBinding {
                    id: format!("{}-{}-{}", binding.action, gesture.modifiers, gesture.key),
                    description: description.to_owned(),
                    gesture,
                    action: key,
                });
            });
            match result {
                Ok(()) => {
                    self.shortcut_actions.push(key);
                    if let Ok(gesture) =
                        ritsukage_tray_core::ShortcutGesture::parse(&binding.gesture)
                    {
                        tray.active_gestures.push(gesture);
                    }
                }
                Err(e) => tray.shortcut_error = Some(format!("{} · {e}", binding.gesture)),
            }
        }
        #[cfg(not(windows))]
        if !native.is_empty() {
            let ctx = self.ctx.clone();
            match ritsukage_tray_core::DesktopShortcuts::register(native, move || {
                ctx.request_repaint()
            }) {
                Ok(service) => tray.native = Some(service),
                Err(e) => {
                    tray.shortcut_error = Some(e.to_string());
                    tray.active_gestures.clear();
                    self.shortcut_actions.clear();
                }
            }
        }
    }
}
