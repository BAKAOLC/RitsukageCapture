use super::*;
use egui::{
    pos2, vec2, Align, Button, Color32, FontId, Layout, Rect, RichText, Sense, Stroke, StrokeKind,
    Ui, UiBuilder,
};

mod actions;
mod annotation;
mod appearance;
mod capture;
mod color;
mod controls;
mod copy_filter;
mod diagnostics;
mod general;
mod global_mouse;
mod input;
mod layout;
mod mouse;
mod network;
mod pins;
mod recording;
mod storage;
mod transfer;
mod translation;
mod updates;

pub(crate) use actions::key_event;
pub(crate) use appearance::emphasis_family;
use controls::*;
pub(crate) use controls::{chevron, dropdown, step_pressed};
use layout::Page;
pub(crate) use recording::recording_effects;
pub(crate) use transfer::import;

fn defaults() -> &'static Settings {
    static SETTINGS: std::sync::OnceLock<Settings> = std::sync::OnceLock::new();
    SETTINGS.get_or_init(Settings::default)
}

#[derive(Default)]
pub(super) struct Preferences {
    page: Page,
    input: input::InputPage,
    mouse: Option<ritsukage_settings_core::MouseSettings>,
    global_mouse: global_mouse::MousePage,
    actions: actions::ActionPage,
    translation: translation::TranslationDraft,
    network: network::NetworkDraft,
    reset: Option<Reset>,
    error: String,
    transfer_status: Option<(Instant, bool)>,
    diagnostic_status: Option<(Instant, bool)>,
    updates: updates::Updates,
    font: appearance::Fonts,
    accent_preview: Option<u32>,
    icon: Option<egui::TextureHandle>,
    ffmpeg_found: Option<bool>,
    explorer_applied: Option<Result<bool, String>>,
    apply_explorer: bool,
}

impl Preferences {
    pub(super) fn select_pins(&mut self) {
        self.input.cancel();
        self.actions.cancel_shortcut();
        self.page = Page::Pins;
    }

    pub(super) fn available_update(&self) -> Option<&ritsukage_update_core::UpdateInfo> {
        self.updates.available()
    }

    pub(super) fn editing_shortcut(&self) -> bool {
        match self.page {
            Page::Actions => self.actions.editing_shortcut(),
            Page::Input => self.input.recording(),
            _ => false,
        }
    }

    pub(super) fn closed(&mut self) {
        self.input = Default::default();
        self.mouse = None;
        self.global_mouse = Default::default();
        self.actions = Default::default();
        self.translation = Default::default();
        self.network = Default::default();
        self.page = Page::default();
        self.reset = None;
        self.transfer_status = None;
        self.diagnostic_status = None;
        self.error.clear();
        self.ffmpeg_found = None;
        self.explorer_applied = None;
        self.icon = None;
        self.accent_preview = None;
        self.font.release();
    }
}

#[derive(Clone, Copy)]
enum Reset {
    All,
    Page(Page),
}

impl CaptureApp {
    pub(super) fn persist(&mut self) {
        if self.settings.capture.cursor_policy != self.previous_settings.capture.cursor_policy {
            self.settings
                .set_cursor_visible(self.settings.capture.cursor_policy == 1);
        } else if self.settings.recording.include_cursor
            != self.previous_settings.recording.include_cursor
        {
            self.settings
                .set_cursor_visible(self.settings.recording.include_cursor);
        }
        if self.tasks.should_exit() || self.tasks.foreground().is_some() {
            return;
        }
        self.settings.panel = self.recorder.save_preferences();
        self.settings.quick_format.clone_from(&self.quick_format);
        self.settings.video_format.clone_from(&self.video_format);
        if self.settings == self.previous_settings && !self.preferences.apply_explorer {
            return;
        }
        if self.settings.capture != self.previous_settings.capture {
            selection::sync_history(&self.ctx, &self.settings.capture);
        }
        let save = || {
            ritsukage_settings_core::save(&settings_path(), &self.settings)
                .map_err(|e| e.to_string())
        };
        #[cfg(windows)]
        let saved = if std::mem::take(&mut self.preferences.apply_explorer) {
            self.preferences.explorer_applied = None;
            let result = ritsukage_settings_core::system::explorer::apply(
                self.settings.system.explorer_context_menu,
                save,
            );
            if result.is_err() {
                self.settings.system.explorer_context_menu =
                    self.previous_settings.system.explorer_context_menu;
            } else {
                self.preferences.error.clear();
            }
            result
        } else {
            save()
        };
        #[cfg(not(windows))]
        let saved = save();
        match saved {
            Ok(()) => {
                let previous = &self.previous_settings;
                if previous.system.auto_updates != self.settings.system.auto_updates
                    || previous.system.preview_updates != self.settings.system.preview_updates
                    || previous.network != self.settings.network
                    || (self.import_candidate.is_some()
                        && !previous.legacy_prompt_handled
                        && self.settings.legacy_prompt_handled)
                {
                    self.reset_update_check();
                }
                self.previous_settings = self.settings.clone();
            }
            Err(e) => {
                self.output_message = e;
                self.preferences.error.clone_from(&self.output_message);
            }
        }
    }
    pub(super) fn choose_directory(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title(tr!(recording_choose_output_folder))
            .set_directory(&self.settings.output_directory)
            .pick_folder()
        {
            self.settings.output_directory = path;
            self.launcher
                .refresh(&self.ctx, &self.settings.output_directory);
        }
    }
    pub(super) fn open_path(&mut self, path: &Path) {
        if let Err(e) = open(path) {
            self.output_message = tr!(open_failed_with_error, e);
        }
    }
    pub(super) fn open_folder(&mut self) {
        let path = self.settings.output_directory.clone();
        match std::fs::create_dir_all(&path) {
            Ok(()) => self.open_path(&path),
            Err(e) => self.output_message = e.to_string(),
        }
    }

    pub(super) fn settings_panel(&mut self, ui: &mut Ui) {
        if ui.input(|i| {
            i.events
                .iter()
                .any(|event| matches!(event, egui::Event::WindowFocused(true)))
        }) {
            self.login = None;
            self.preferences.explorer_applied = None;
        }
        appearance::configure_settings_fonts(ui);
        let preview = self.preferences.accent_preview.take();
        if let Some(argb) = preview {
            let visuals = ui.visuals_mut();
            let mut color = dashboard::color(argb);
            if visuals.dark_mode {
                color = color.lerp_to_gamma(Color32::WHITE, 0.38);
            }
            visuals.hyperlink_color = color;
            visuals.selection.stroke.color = color;
            visuals.selection.bg_fill = color.gamma_multiply(0.28);
            visuals.widgets.hovered.bg_stroke.color = color;
        }
        self.settings_layout(ui);
        if preview != self.preferences.accent_preview {
            ui.ctx().request_repaint();
        }
        self.confirm_reset(ui.ctx());
        let previous = &self.previous_settings;
        let language = previous.language != self.settings.language;
        let shortcuts = previous.shortcuts_disabled != self.settings.shortcuts_disabled
            || previous.shortcuts != self.settings.shortcuts
            || previous.global_actions != self.settings.global_actions;
        if language {
            self.preferences.explorer_applied = None;
            self.apply_language();
        }
        if self.previous_settings.system.ignore_copy_macros
            != self.settings.system.ignore_copy_macros
        {
            copy_filter::configure(&self.ctx, self.settings.system.ignore_copy_macros);
        }
        if shortcuts || language {
            self.apply_shortcuts();
        }
        if self.previous_settings.theme != self.settings.theme
            || self.previous_settings.appearance != self.settings.appearance
        {
            dashboard::apply_style(ui.ctx(), &self.settings);
            self.apply_dialog_styles();
        }
        if self.previous_settings.system.font_family != self.settings.system.font_family {
            self.apply_theme_font();
        }
        if !ui.ctx().input(|i| i.pointer.any_down()) {
            let recorder_page =
                matches!(self.preferences.page, Page::Appearance | Page::Screenshot);
            if self.previous_settings != self.settings
                || self.preferences.apply_explorer
                || recorder_page && ui.input(|i| !i.events.is_empty())
            {
                self.persist();
                ui.ctx().request_repaint_of(ViewportId::ROOT);
            }
        }
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        match self.preferences.page {
            Page::General => self.general_preferences(ui),
            Page::Appearance => self.appearance_preferences(ui),
            Page::Screenshot => {
                self.capture_preferences(ui);
                self.recording_preferences(ui);
            }
            Page::Annotation => self.annotation_preferences(ui),
            Page::Pins => self.pins_preferences(ui),
            Page::Storage => self.storage_preferences(ui),
            Page::Actions => self.actions_preferences(ui),
            Page::Input => self.input_preferences(ui),
            Page::Mouse => self.mouse_preferences(ui),
            Page::GlobalMouse => self.global_mouse_preferences(ui),
            Page::Transfer => self.transfer_preferences(ui),
            Page::About => self.about_preferences(ui),
        }
    }

    pub(super) fn apply_imported_settings(&mut self, settings: Settings) {
        self.preferences.input = Default::default();
        self.preferences.mouse = None;
        self.preferences.global_mouse = Default::default();
        self.preferences.actions = Default::default();
        self.preferences.translation = Default::default();
        self.preferences.network = Default::default();
        self.recorder = Default::default();
        self.recorder.restore_preferences(&settings.panel);
        self.quick_format = match settings.quick_format.as_str() {
            "webp" | "apng" => settings.quick_format.clone(),
            _ => "gif".into(),
        };
        self.video_format = match settings.video_format.as_str() {
            "webm" | "gif" | "webp" | "apng" => settings.video_format.clone(),
            _ => "mp4".into(),
        };
        self.target = Target {
            desktop_region: settings
                .last_area
                .filter(|_| !settings.prefer_window_source),
            ..Default::default()
        };
        self.launcher.clear(settings.history_since);
        self.launcher.refresh(&self.ctx, &settings.output_directory);
        self.settings = settings;
        self.preferences.explorer_applied = None;
        self.settings.legacy_prompt_handled = true;
        self.apply_language();
        self.apply_shortcuts();
        dashboard::apply_style(&self.ctx, &self.settings);
        self.apply_system_preferences();
        self.persist();
        self.ctx.request_repaint_of(ViewportId::ROOT);
    }

    fn restore_defaults(&mut self, reset: Reset) {
        self.preferences.error.clear();
        if cfg!(windows)
            && matches!(reset, Reset::All | Reset::Page(Page::General))
            && self.settings.system.explorer_context_menu != 0
        {
            self.preferences.apply_explorer = true;
        }
        let page = match reset {
            Reset::Page(page) => page,
            Reset::All => {
                let defaults = Settings {
                    history_since: self.settings.history_since,
                    last_area: self.settings.last_area,
                    ..Settings::default()
                };
                let target = self.target;
                self.apply_imported_settings(defaults);
                self.target = target;
                self.remember_recording_source();
                return;
            }
        };
        match page {
            Page::General => {
                let d = Settings::default();
                self.settings.desktop_toolbar = d.desktop_toolbar;
                self.settings.language = d.language;
                self.settings.startup_hidden = d.startup_hidden;
                self.settings.close_to_tray = d.close_to_tray;
                self.settings.tray_actions = d.tray_actions;
                let system = &mut self.settings.system;
                *system = ritsukage_settings_core::system::SystemPreferences {
                    normal_weight: system.normal_weight,
                    auto_exit_after_encoding: system.auto_exit_after_encoding,
                    toolbar_capture_mode: system.toolbar_capture_mode,
                    font_family: std::mem::take(&mut system.font_family),
                    ..Default::default()
                };
                self.reset_translation_preferences();
                self.reset_clipboard_preferences();
                // Network credential changes commit the whole draft. Refresh live controls first.
                self.apply_language();
                self.apply_shortcuts();
                self.apply_system_preferences();
                self.reset_network_preferences();
            }
            Page::Appearance => self.reset_appearance_preferences(),
            Page::Screenshot => {
                self.reset_capture_preferences();
                self.reset_recording_preferences();
            }
            Page::Annotation => self.reset_annotation_preferences(),
            Page::Pins => self.reset_pins_preferences(),
            Page::Storage => {
                self.reset_storage_preferences();
                self.launcher
                    .refresh(&self.ctx, &self.settings.output_directory);
            }
            Page::Actions => self.reset_actions_preferences(),
            Page::Input => self.reset_input_preferences(),
            Page::Mouse => self.reset_mouse_preferences(),
            Page::GlobalMouse => self.reset_global_mouse_preferences(),
            Page::Transfer => self.settings.system.normal_weight = false,
            Page::About => {}
        }
    }
}

pub(super) fn open(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let code = unsafe {
            windows_sys::Win32::UI::Shell::ShellExecuteW(
                std::ptr::null_mut(),
                std::ptr::null(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        } as isize;
        if code <= 32 {
            return Err(std::io::Error::other(tr!(system_error_code, code)));
        }
    }
    #[cfg(not(windows))]
    std::process::Command::new(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    })
    .arg(path)
    .spawn()?;
    Ok(())
}
