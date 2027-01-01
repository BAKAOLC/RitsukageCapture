//! The menu and global hotkeys share one dispatcher. Nothing on the shell's
//! event thread owns an editor, a capture target or a frame buffer.
use crate::actions::{ActionState, Kind};
use crate::{CaptureApp, Mode, Tool};
use egui::Context;
use ritsukage_settings_core::ShortcutBinding;
use ritsukage_tray_core::{
    ShortcutAction as Key, TrayAction as Action, TrayAppearance, TrayService,
};
use std::path::PathBuf;
mod groups;
mod menu;
mod records;
mod shortcuts;
use shortcuts::HOTKEYS;

type Label = fn() -> &'static str;
const CLICKS: &[(&str, Label, Action)] = &[
    ("none", || tr!(no_action), Action::None),
    (
        "screenshot",
        || Tool::Screenshot.title(),
        Action::OpenScreenshot,
    ),
    ("pin", || tr!(pin_to_screen), Action::PinSelection),
    ("settings", || tr!(open_configuration), Action::Settings),
    (
        "shortcuts",
        || tr!(disable_shortcuts),
        Action::ToggleShortcuts,
    ),
    ("pins", || tr!(pin_toggle_all_windows), Action::TogglePins),
    ("show", || tr!(pin_show_main_window), Action::ShowDashboard),
    (
        "quick",
        || Tool::QuickRecording.title(),
        Action::QuickRecord,
    ),
    (
        "video",
        || Tool::VideoRecording.title(),
        Action::OpenRecorder,
    ),
];
const DEFAULT_CLICKS: [&str; 3] = ["screenshot", "none", "pin"];

fn click(index: usize, value: &str) -> (&'static str, Label, Action) {
    CLICKS
        .iter()
        .find(|c| c.0 == value)
        .or_else(|| CLICKS.iter().find(|c| c.0 == DEFAULT_CLICKS[index]))
        .copied()
        .unwrap()
}

#[derive(PartialEq, Eq)]
struct Global {
    id: String,
    label: String,
    gesture: String,
    show: bool,
    kind: Kind,
    custom: bool,
}

#[derive(PartialEq, Eq, Clone, Copy)]
struct ShortcutPolicy {
    enabled: bool,
    editing: bool,
    fullscreen: bool,
    english: bool,
}

#[derive(Default)]
pub(super) struct State {
    last: Option<Status>,
    bindings: Vec<ShortcutBinding>,
    active_gestures: Vec<ritsukage_tray_core::ShortcutGesture>,
    files: Vec<PathBuf>,
    managing_presets: bool,
    presets: Vec<(PathBuf, String)>,
    pin_groups: Vec<String>,
    records: Option<records::ClearRecords>,
    picker: Option<groups::Picker>,
    shortcut_error: Option<String>,
    globals: Vec<Global>,
    groups: Vec<super::PinGroup>,
    group_revision: u64,
    active_group: String,
    update_version: Option<String>,
    applied: Option<ShortcutPolicy>,
    #[cfg(not(windows))]
    native: Option<ritsukage_tray_core::DesktopShortcuts>,
    fullscreen: bool,
    #[cfg(target_os = "macos")]
    initialized: bool,
}

#[derive(PartialEq, Eq)]
struct Availability {
    actions: ActionState,
    can_hide: bool,
    configuring: bool,
    saving: bool,
}

impl Availability {
    fn allows(&self, kind: Kind) -> bool {
        if self.configuring
            && !matches!(
                kind,
                Kind::ShowPinnedImages
                    | Kind::HidePinnedImages
                    | Kind::ClosePinnedImages
                    | Kind::TogglePinnedImages
                    | Kind::ToggleOtherPinnedImages
                    | Kind::SwitchPinnedGroup
            )
        {
            return false;
        }
        match kind {
            Kind::HideMainWindow if !self.can_hide => false,
            Kind::StopRecording | Kind::ToggleRecording if self.saving => false,
            _ => kind.unavailable(self.actions).is_none(),
        }
    }
}

#[derive(PartialEq, Eq)]
struct Status {
    appearance: TrayAppearance,
    dark: bool,
    accent: [u8; 3],
    english: bool,
    gestures: [Action; 3],
    hidden: bool,
    availability: Availability,
    recording: bool,
    screenshot_recording: bool,
    paused: bool,
    shortcuts: bool,
    disable_in_fullscreen: bool,
    open_pins: usize,
    deferred_pins: usize,
    can_save_all: bool,
}

impl CaptureApp {
    pub(crate) fn tray_window_open(&self) -> bool {
        self.pins.tray.records.is_some() || self.pins.tray.picker.is_some()
    }

    pub(crate) fn process_tray_and_shortcuts(&mut self, ctx: &Context) {
        #[cfg(target_os = "macos")]
        if !self.pins.tray.initialized {
            self.pins.tray.initialized = true;
            let tx = self.tray_tx.clone();
            let wake = ctx.clone();
            let mut tray = ritsukage_tray_core::MacosTray::new(move |action| {
                let _ = tx.send(action);
                wake.request_repaint();
            });
            match tray.install() {
                Ok(()) => self._macos_tray = Some(tray),
                Err(e) => self.tray_error = Some(e),
            }
        }
        let editing = self.editing_shortcuts();
        let tray = &mut self.pins.tray;
        let managing_presets = self.recorder.managing_presets();
        let changed_files = tray.files != self.settings.preset_files
            || (tray.managing_presets && !managing_presets);
        tray.managing_presets = managing_presets;
        if changed_files {
            tray.applied = None;
            tray.files.clone_from(&self.settings.preset_files);
            tray.presets.clear();
            for path in &tray.files {
                if let Ok(source) = std::fs::read_to_string(path) {
                    if let Ok(names) = ritsukage_scripting_core::check_source(&source, path) {
                        tray.presets
                            .extend(names.into_iter().map(|name| (path.clone(), name)));
                    }
                }
            }
        }
        #[cfg(windows)]
        let fullscreen = self.settings.disable_in_fullscreen
            && crate::global_gesture::foreground_is_fullscreen();
        #[cfg(not(windows))]
        let fullscreen = false;
        if tray
            .applied
            .is_none_or(|policy| policy.english != crate::english() || policy.editing != editing)
            || fullscreen != tray.fullscreen
            || (!self.settings_open && tray.bindings != self.settings.shortcuts)
        {
            tray.fullscreen = fullscreen;
            self.apply_shortcuts();
        }
        loop {
            let event = self.shortcut_rx.try_recv().ok().map(Ok::<_, String>);
            #[cfg(not(windows))]
            let event = event.or_else(|| self.pins.tray.native.as_ref().and_then(|s| s.try_next()));
            let key = match event {
                Some(Ok(key)) => key,
                Some(Err(e)) => {
                    self.pins.tray.shortcut_error = Some(e);
                    continue;
                }
                None => break,
            };
            if !self.shortcut_actions.contains(&key) {
                continue;
            }
            // X11 and macOS enumerate windows to identify the foreground app.
            // Only do that when a registered shortcut actually fires.
            #[cfg(not(windows))]
            if self.settings.disable_in_fullscreen
                && crate::global_gesture::supported()
                && crate::global_gesture::foreground_is_fullscreen()
            {
                continue;
            }
            let global_id = match key {
                Key::Global(index) => self.pins.tray.globals.get(index).map(|g| g.id.as_str()),
                _ => None,
            };
            if self.shortcuts_ignored(global_id) {
                continue;
            }
            let action = match key {
                Key::Preset(n) => Action::Preset(n),
                Key::Global(n) => Action::Global(n),
                _ => HOTKEYS
                    .iter()
                    .find(|row| row.2 == key)
                    .map_or(Action::None, |row| row.3),
            };
            self.tray_action(ctx, action);
        }
        while let Ok(action) = self.tray_rx.try_recv() {
            self.tray_action(ctx, action);
        }
    }
    pub(crate) fn sync_tray(&mut self, ctx: &Context) {
        let appearance = match self.settings.tray_icon {
            2 => TrayAppearance::Monochrome(
                self.settings
                    .tray_color
                    .filter(|argb| argb >> 24 != 0)
                    .unwrap_or(0xffffffff),
            ),
            3 if !self.hidden => TrayAppearance::Hidden,
            _ => TrayAppearance::Original,
        };
        let style = ctx.global_style();
        let [r, g, b, _] = style.visuals.hyperlink_color.to_array();
        let status = Status {
            appearance,
            dark: style.visuals.dark_mode,
            accent: [r, g, b],
            english: crate::english(),
            gestures: std::array::from_fn(|i| click(i, &self.settings.tray_actions[i]).2),
            hidden: !self.root_visible,
            availability: self.tray_availability(),
            recording: self.recording,
            screenshot_recording: self.recording && self.recorder.screenshot_target.is_some(),
            paused: self.paused,
            shortcuts: self.shortcuts_enabled,
            disable_in_fullscreen: self.settings.disable_in_fullscreen,
            open_pins: self.pins.active.len(),
            deferred_pins: self.pins.deferred.len(),
            can_save_all: self.pins.can_save_all(),
        };
        let update = self
            .preferences
            .available_update()
            .map(|info| &info.version);
        let membership = self
            .pins
            .active
            .iter()
            .chain(&self.pins.deferred)
            .chain(&self.pins.closed)
            .map(|pin| &pin.group);
        let tray = &mut self.pins.tray;
        let groups_changed = tray.groups != self.settings.pins.groups;
        let membership_changed = !tray.pin_groups.iter().eq(membership.clone());
        if tray.last.as_ref() == Some(&status)
            && !groups_changed
            && !membership_changed
            && tray.active_group == self.pins.active_group
            && tray.update_version.as_ref() == update
        {
            return;
        }
        if membership_changed {
            tray.pin_groups = membership.cloned().collect();
        }
        if groups_changed {
            tray.groups.clone_from(&self.settings.pins.groups);
            tray.group_revision += 1;
        }
        tray.active_group.clone_from(&self.pins.active_group);
        tray.update_version = update.cloned();
        let model = self.pins.tray.menu(&status, &self.pins);
        self.pins.tray.last = Some(status);
        #[cfg(windows)]
        let service = self._tray.as_mut();
        #[cfg(target_os = "linux")]
        let service = self._linux_tray.as_mut();
        #[cfg(target_os = "macos")]
        let service = self._macos_tray.as_mut();
        if let Some(service) = service {
            if let Err(e) = service.update_menu(model) {
                self.tray_error = Some(e);
            }
        }
    }

    pub(crate) fn pin_file(&mut self, path: PathBuf) -> Result<(), String> {
        self.sync_pin_preferences();
        let (name, content) = super::Pins::decode(path, self.pins.hdr_settings)?;
        self.pins.add(super::PinName::User(name), content);
        self.ctx.request_repaint();
        Ok(())
    }

    pub(crate) fn pin_clipboard(&mut self) -> Result<(), String> {
        self.sync_pin_preferences();
        if !self.pins.paste() {
            return Err(self.pins.message.clone());
        }
        self.ctx.request_repaint();
        Ok(())
    }

    pub(crate) fn pin_status(&self) -> (bool, bool) {
        (
            self.pins
                .active
                .iter()
                .any(|pin| pin.group == self.pins.active_group),
            self.pins.restorable_count() > 0,
        )
    }

    fn can_hide_to_tray(&self) -> bool {
        self.tray_error.is_none() && self.settings.tray_icon != 3 && !self.clear_records_open()
    }

    fn tray_availability(&self) -> Availability {
        Availability {
            actions: ActionState::from(self),
            configuring: self.recorder.managing_presets(),
            can_hide: self.can_hide_to_tray(),
            saving: self.recording && self.saving_capture(),
        }
    }

    pub(crate) fn tray_action(&mut self, ctx: &Context, action: Action) {
        if self.quit {
            return;
        }
        match action {
            #[cfg(windows)]
            Action::IconAvailable(available) => {
                self.tray_error =
                    (!available).then_some(ritsukage_tray_core::TrayError::IconUnavailable);
                if !available && self.hidden && !self.busy() && !self.children_changed() {
                    self.show_dashboard(ctx);
                }
                return;
            }
            Action::Quit => {
                self.quit = true;
                if self.recording {
                    self.stop_recording();
                } else if self.busy() {
                    self.cancel_recording();
                }
            }
            Action::Pause | Action::Stop | Action::ToggleRecord | Action::Cancel
                if self.recording && self.saving_capture() =>
            {
                return
            }
            Action::Pause if self.recording => self.toggle_pause(),
            Action::Stop | Action::ToggleRecord if self.recording => self.stop_recording(),
            Action::Cancel if self.busy() => self.cancel_recording(),
            Action::Settings
            | Action::ToggleShortcuts
            | Action::ToggleFullscreen
            | Action::Preset(_)
            | Action::HideDashboard
            | Action::OpenScreenshot
            | Action::PinSelection
            | Action::CopySelection
            | Action::LongScreenshot
                if self.recorder.managing_presets() =>
            {
                return
            }
            Action::ToggleShortcuts => {
                self.settings.shortcuts_disabled = !self.settings.shortcuts_disabled;
                self.apply_shortcuts();
                self.persist();
            }
            Action::Global(index) => {
                let Some(global) = self.pins.tray.globals.get(index) else {
                    return;
                };
                if !self.tray_availability().allows(global.kind) {
                    return;
                }
                if !global.custom && !global.kind.direct() {
                    if let Some(mode) = global.kind.screenshot() {
                        self.select_interactive(mode);
                        return;
                    }
                }
                if let Err(e) = self.actions(ctx, &["action".to_owned(), global.id.clone()]) {
                    self.output_message = e;
                }
            }
            Action::ToggleFullscreen => {
                self.settings.disable_in_fullscreen = !self.settings.disable_in_fullscreen;
                self.persist();
            }
            // The tray thread can still deliver commands from a menu that was
            // opened before a selection or recording acquired the capture lease.
            _ if self.busy() => return,
            Action::ShowDashboard => self.show_dashboard(ctx),
            Action::HideDashboard => {
                if self.can_hide_to_tray() {
                    self.hidden = true;
                }
            }
            Action::OpenScreenshot => self.select_interactive(Mode::Screenshot),
            Action::CopySelection => self.select_interactive(Mode::Copy),
            Action::PinSelection => self.select_interactive(Mode::Pin),
            Action::LongScreenshot => self.select_interactive(Mode::Scroll),
            Action::QuickRecord => self.open_tool(Tool::QuickRecording),
            Action::OpenRecorder => self.open_tool(Tool::VideoRecording),
            Action::SelectRegion => {
                self.select_recording_area(self.selected == Some(Tool::VideoRecording))
            }
            Action::ToggleRecord => {
                let video = self.selected == Some(Tool::VideoRecording);
                if self.has_target() {
                    self.begin_capture(video);
                } else {
                    self.select_recording_area(video);
                }
            }
            Action::ClipboardPin => {
                if self.pin_clipboard().is_err() {
                    self.open_tool(Tool::Pins);
                }
            }
            Action::ManagePins => self.manage_pin_groups(),
            Action::CreateGroup => self.create_pin_group(),
            Action::RestorePin => self.pins.restore(),
            Action::RestoreSession => {
                let pins = &mut self.pins;
                pins.active.append(&mut pins.deferred);
                pins.hidden_by_pin.clear();
                pins.suspended = false;
                for pin in &mut pins.active {
                    pin.visible = pin.group == pins.active_group;
                    pin.set_preferences(pins.prefs.clone(), pins.output_directory.clone());
                }
            }
            Action::TogglePins | Action::ToggleOtherPins => {
                let pins = &mut self.pins;
                if !pins.hidden_by_pin.is_empty() {
                    pins.reveal_peers();
                } else if pins.suspended || !pins.active.iter().any(|p| p.visible) {
                    for pin in &mut pins.active {
                        pin.visible = pin.group == pins.active_group;
                    }
                } else {
                    let protect = action == Action::ToggleOtherPins;
                    if protect && !pins.active.iter().any(|p| p.visible && p.selected) {
                        self.output_message = tr!(pin_select_to_keep_visible).into();
                        return;
                    }
                    pins.hide_pins(|pin| protect && pin.selected);
                }
                pins.suspended = false;
            }
            Action::SwitchGroup => self.advance_group_picker(ctx),
            Action::ToggleMouseThrough => {
                let (x, y) = match ritsukage_desktop::cursor_position() {
                    Ok(point) => point,
                    Err(e) => {
                        self.output_message = e.to_string();
                        return;
                    }
                };
                let pointer = egui::pos2(x as f32, y as f32) / ctx.zoom_factor();
                let hit = ctx.input(|i| {
                    self.pins.active.iter().position(|p| {
                        if self.pins.suspended || !p.visible {
                            return false;
                        }
                        let id = egui::ViewportId::from_hash_of(("pin", p.id));
                        let Some(view) = i.raw.viewports.get(&id) else {
                            return false;
                        };
                        #[cfg(not(target_os = "macos"))]
                        let pointer = pointer / view.native_pixels_per_point.unwrap_or(1.);
                        view.outer_rect.is_some_and(|r| r.contains(pointer))
                    })
                });
                if let Some(i) = hit {
                    let pin = &mut self.pins.active[i];
                    pin.passthrough = !pin.passthrough;
                } else {
                    for p in &mut self.pins.active {
                        p.passthrough = false;
                    }
                }
            }
            Action::UnlockPins | Action::ArrangePins => {
                let unlock = action == Action::UnlockPins;
                if unlock {
                    self.set_pins_visible(true);
                    for pin in self.pins.active.iter_mut().filter(|pin| pin.visible) {
                        pin.passthrough = false;
                        pin.locked = false;
                        ctx.send_viewport_cmd_to(
                            egui::ViewportId::from_hash_of(("pin", pin.id)),
                            egui::ViewportCommand::Minimized(false),
                        );
                    }
                } else {
                    self.pins.reveal_peers();
                    self.pins.suspended = false;
                }
                let Ok(displays) = ritsukage_desktop::selection_monitors() else {
                    return;
                };
                let Some(primary) = displays.iter().position(|display| display.primary) else {
                    return;
                };
                let areas: Vec<_> = displays
                    .iter()
                    .map(|display| {
                        let origin = egui::pos2(display.x as f32, display.y as f32);
                        #[cfg(windows)]
                        return crate::desktop_toolbar::work_area(origin);
                        #[cfg(not(windows))]
                        egui::Rect::from_min_size(
                            origin,
                            egui::vec2(display.width as f32, display.height as f32),
                        )
                    })
                    .collect();
                let target = areas[primary];
                if !target.is_finite() {
                    return;
                }
                for pin in self
                    .pins
                    .active
                    .iter_mut()
                    .filter(|pin| !unlock || pin.visible)
                {
                    pin.arrange(ctx, &areas, target.center());
                }
            }
            Action::Thumbnail(on) => {
                for pin in &mut self.pins.active {
                    pin.thumbnail(on);
                }
            }
            Action::SavePins => {
                if let Err(error) = self.pins.save_all(ctx) {
                    self.output_message = error;
                }
            }
            Action::ClosePins(discard) | Action::CloseAllPins(discard) => {
                let all_groups = matches!(action, Action::CloseAllPins(_));
                let ids: Vec<_> = self
                    .pins
                    .active
                    .iter()
                    .filter(|pin| all_groups || pin.group == self.pins.active_group)
                    .map(|pin| pin.id)
                    .collect();
                for id in ids {
                    self.pins.close(id, discard);
                }
            }
            Action::Group { index, revision } => {
                let tray = &self.pins.tray;
                if revision != tray.group_revision {
                    return;
                }
                if let Some((id, _, _)) = super::groups::rows(&tray.groups).get(index).copied() {
                    self.activate_pin_group(id.to_owned());
                }
            }
            Action::Preset(id) => {
                if let Some((path, name)) = self.pins.tray.presets.get(id) {
                    self.output_message = match self.script.run_preset(path, Some(name), &[], ctx) {
                        Ok(()) => tr!(pin_running_action, name),
                        Err(e) => e,
                    };
                }
            }
            Action::ScriptEditor => self.open_tool(Tool::ScriptEditor),
            Action::ImageEditor => self.open_tool(Tool::ImageEditor),
            Action::AnimationEditor => self.open_tool(Tool::AnimationEditor),
            Action::VideoReview => {
                if let Some(path) = self.last_output.clone().filter(|path| {
                    path.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
                }) {
                    self.review_path(&path);
                } else {
                    self.open_tool(Tool::VideoReview);
                }
            }
            Action::Settings => self.open_tool(Tool::Settings),
            Action::ClearHistory => self.open_clear_records(ctx),
            Action::OpenFolder => self.open_folder(),
            Action::DownloadUpdate => {
                if let Some(update) = self.preferences.available_update() {
                    self.open_path(&PathBuf::from(&update.url));
                }
            }
            Action::Help => self.open_path(std::path::Path::new(
                "https://github.com/BAKAOLC/RitsukageGif/blob/HEAD/docs/README.md",
            )),
            Action::None | Action::Pause | Action::Cancel | Action::Stop => return,
        }
        ctx.request_repaint();
    }
}
