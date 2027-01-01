use super::*;
use ritsukage_settings_core::startup::{self, Status};

impl CaptureApp {
    pub(super) fn general_preferences(&mut self, ui: &mut Ui) {
        section(ui, Page::General.title(), |ui| {
            let normal = self.settings.system.normal_weight;
            let mut lang = self.settings.language.as_str();
            if field_row(
                ui,
                text_setting(tr!(language), lang != "system", normal),
                |ui| {
                    choice(
                        ui,
                        "language",
                        &mut lang,
                        &[
                            ("system", tr!(system_language)),
                            ("zh-Hans", tr!(language_simplified_chinese)),
                            ("en", tr!(language_english)),
                        ],
                    )
                },
            ) {
                self.settings.language = lang.to_owned();
            }
            let macros = text_setting(
                tr!(ignore_copy_key_macros),
                !self.settings.system.ignore_copy_macros,
                normal,
            );
            ui.checkbox(&mut self.settings.system.ignore_copy_macros, macros);
            self.startup_settings(ui);
            let admin = text_setting(
                tr!(run_as_administrator),
                self.settings.system.run_as_administrator,
                normal,
            );
            ui.add_enabled(
                cfg!(windows),
                egui::Checkbox::new(&mut self.settings.system.run_as_administrator, admin),
            )
            .on_hover_text(tr!(startup_request_admin_next_launch))
            .on_disabled_hover_text(tr!(available_on_windows_only));
            self.explorer_setting(ui);
            field_row(
                ui,
                text_setting(
                    tr!(desktop_toolbar_display),
                    self.settings.desktop_toolbar.mode != defaults().desktop_toolbar.mode,
                    normal,
                ),
                |ui| {
                    use ritsukage_settings_core::desktop_toolbar::DesktopToolbarMode;
                    let mut mode = self.settings.desktop_toolbar.mode;
                    let width = (ui.available_width() - 86.).max(0.);
                    ui.allocate_ui_with_layout(
                        vec2(width, 28.),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            if choice(
                                ui,
                                "desktop-toolbar",
                                &mut mode,
                                &[
                                    (DesktopToolbarMode::FloatingBall, tr!(floating_ball)),
                                    (DesktopToolbarMode::Toolbar, tr!(toolbar)),
                                    (DesktopToolbarMode::Disabled, tr!(disabled)),
                                ],
                            ) {
                                self.settings.desktop_toolbar.set_mode(mode);
                            }
                        },
                    );
                    if ui
                        .add_enabled(
                            mode != DesktopToolbarMode::Disabled,
                            Button::new(tr!(adjust)).min_size(vec2(80., 28.)),
                        )
                        .clicked()
                    {
                        self.desktop_toolbar.adjust();
                    }
                },
            );
            let close = text_setting(
                tr!(tray_hide_on_main_window_close),
                self.settings.close_to_tray != defaults().close_to_tray,
                normal,
            );
            ui.checkbox(&mut self.settings.close_to_tray, close);
            let minimize = text_setting(
                tr!(tray_hide_on_minimize),
                self.settings.system.minimize_to_tray,
                normal,
            );
            ui.checkbox(&mut self.settings.system.minimize_to_tray, minimize);
        });
        self.clipboard_preferences(ui);
        self.translation_preferences(ui);
        section(ui, tr!(system_tray), |ui| {
            for (index, name) in [
                tr!(single_click_action),
                tr!(double_click_action),
                tr!(tray_middle_click_action),
            ]
            .into_iter()
            .enumerate()
            {
                let name = text_setting(
                    name,
                    self.tray_click_modified(index),
                    self.settings.system.normal_weight,
                );
                field_row(ui, name, |ui| {
                    ui.add_enabled_ui(index != 1 || !cfg!(target_os = "linux"), |ui| {
                        self.tray_click_setting(ui, index)
                    })
                    .response
                    .on_disabled_hover_text(tr!(tray_double_click_unavailable));
                });
            }
        });
        section(ui, tr!(updates), |ui| {
            let system = &mut self.settings.system;
            let auto_updates = text_setting(
                tr!(updates_check_automatically),
                !system.auto_updates,
                system.normal_weight,
            );
            ui.checkbox(&mut system.auto_updates, auto_updates);
            let channel = text_setting(
                tr!(update_channel),
                system.preview_updates,
                system.normal_weight,
            );
            field_row(ui, channel, |ui| {
                choice(
                    ui,
                    "update-channel",
                    &mut system.preview_updates,
                    &[(false, tr!(stable)), (true, tr!(preview_release))],
                );
            });
            self.update_buttons(ui);
        });
        self.network_preferences(ui);
        self.diagnostic_settings(ui);
        section(ui, tr!(sounds), |ui| {
            let system = &mut self.settings.system;
            let sound = text_setting(tr!(play_sounds), system.sound, system.normal_weight);
            ui.checkbox(&mut system.sound, sound);
            sound_picker(
                ui,
                tr!(recording_start_sound),
                &mut system.start_sound,
                system.normal_weight,
            );
            sound_picker(
                ui,
                tr!(recording_stop_sound),
                &mut system.stop_sound,
                system.normal_weight,
            );
        });
    }

    fn explorer_setting(&mut self, ui: &mut Ui) {
        let mode = &mut self.settings.system.explorer_context_menu;
        let label = text_setting(
            tr!(explorer_context_menu),
            *mode != 0,
            self.settings.system.normal_weight,
        );
        let preferences = &mut self.preferences;
        // Importing another installation's preferences never writes the registry.
        // Offer an explicit Apply action if the shell still points elsewhere.
        #[cfg(windows)]
        let needs_apply = !matches!(
            preferences.explorer_applied.get_or_insert_with(|| {
                ritsukage_settings_core::system::explorer::is_applied(*mode)
                    .map_err(|e| e.to_string())
            }),
            Ok(true)
        );
        #[cfg(not(windows))]
        let needs_apply = false;
        field_row(ui, label, |ui| {
            ui.add_enabled_ui(cfg!(windows), |ui| {
                let width = (ui.available_width() - if needs_apply { 78. } else { 0. }).max(0.);
                ui.allocate_ui_with_layout(
                    vec2(width, 28.),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        if choice(
                            ui,
                            "explorer-menu",
                            mode,
                            &[
                                (0, tr!(disabled)),
                                (1, tr!(image_files_only)),
                                (2, tr!(all_files)),
                            ],
                        ) {
                            preferences.apply_explorer = true;
                        }
                    },
                );
                if needs_apply
                    && ui
                        .add_sized(vec2(72., 28.), Button::new(tr!(apply)))
                        .clicked()
                {
                    preferences.apply_explorer = true;
                }
            })
            .response
            .on_disabled_hover_text(tr!(available_on_windows_only));
        });
    }

    fn startup_settings(&mut self, ui: &mut Ui) {
        if self.tasks.foreground().is_some() {
            return;
        }
        let state = self
            .login
            .get_or_insert_with(|| startup::status().map_err(|e| e.to_string()));
        let mut enabled = matches!(state, Ok(Status::Enabled));
        let available = matches!(state, Ok(Status::Disabled | Status::Enabled));
        let title = text_setting(
            tr!(launch_at_login),
            enabled,
            self.settings.system.normal_weight,
        );
        if ui
            .add_enabled(available, egui::Checkbox::new(&mut enabled, title))
            .on_hover_text(if self.settings.startup_hidden {
                tr!(startup_tray_next_login)
            } else {
                tr!(startup_show_window_next_login)
            })
            .changed()
        {
            match startup::set_enabled(enabled) {
                Ok(status) => {
                    *state = Ok(status);
                    self.preferences.error.clear();
                }
                Err(e) => self.preferences.error = e.to_string(),
            }
        }
        ui.horizontal(|ui| {
            ui.add_space(24.);
            let hidden = text_setting(
                tr!(startup_hide_main_window),
                !self.settings.startup_hidden,
                self.settings.system.normal_weight,
            );
            ui.add_enabled(
                matches!(state, Ok(Status::Enabled)),
                egui::Checkbox::new(&mut self.settings.startup_hidden, hidden),
            );
        });
        match state {
            Ok(Status::Other) => {
                ui.small(tr!(startup_managed_by_other_installation));
            }
            Ok(Status::Legacy) => {
                ui.small(tr!(startup_disable_previous_version_first));
            }
            Err(e) => {
                ui.colored_label(ui.visuals().error_fg_color, e.as_str());
            }
            _ => {}
        }
    }

    pub(crate) fn play_recording_sound(&self, start: bool) {
        let system = &self.settings.system;
        let path = if start {
            &system.start_sound
        } else {
            &system.stop_sound
        };
        if system.sound && !path.trim().is_empty() {
            let path = PathBuf::from(path);
            std::thread::spawn(move || {
                if path.is_file() {
                    play_file(&path);
                }
            });
        }
    }
}

fn sound_picker(ui: &mut Ui, title: &str, value: &mut String, normal: bool) {
    field_row(ui, text_setting(title, !value.is_empty(), normal), |ui| {
        let w = (ui.available_width() - 142.).max(36.);
        ui.add(egui::TextEdit::singleline(value).desired_width(w));
        if ui.button(tr!(browse_dialog)).clicked() {
            if let Some(file) = rfd::FileDialog::new()
                .set_title(tr!(choose_sound))
                .add_filter(tr!(audio_files), &["wav", "mp3", "ogg", "flac"])
                .pick_file()
            {
                *value = file.to_string_lossy().into_owned();
            }
        }
        if ui.button(tr!(clear)).clicked() {
            value.clear();
        }
    });
}

#[cfg(windows)]
fn play_file(path: &Path) {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "winmm")]
    extern "system" {
        fn PlaySoundW(name: *const u16, module: isize, flags: u32) -> i32;
        fn mciSendStringW(cmd: *const u16, result: *mut u16, len: u32, hwnd: isize) -> u32;
    }
    if path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("wav"))
    {
        let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        // SND_FILENAME | SND_NODEFAULT, synchronous on the short-lived playback thread.
        unsafe {
            PlaySoundW(name.as_ptr(), 0, 0x0002_0002);
        }
    } else {
        let command: Vec<_> = format!("play \"{}\" wait", path.display())
            .encode_utf16()
            .chain([0])
            .collect();
        unsafe {
            mciSendStringW(command.as_ptr(), std::ptr::null_mut(), 0, 0);
        }
    }
}

#[cfg(not(windows))]
fn play_file(path: &Path) {
    let players: &[&str] = if cfg!(target_os = "macos") {
        &["/usr/bin/afplay"]
    } else {
        &["paplay", "aplay"]
    };
    for player in players {
        if std::process::Command::new(player)
            .arg(path)
            .status()
            .is_ok_and(|s| s.success())
        {
            break;
        }
    }
}
