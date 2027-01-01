use super::*;
use ritsukage_settings_core::storage::{
    triggers, AfterSave, ClipboardFormat, Conflict, Format, NameContext, OutputSize, SaveProfile,
    SizeMode, StorageSettings,
};

impl CaptureApp {
    pub(super) fn reset_storage_preferences(&mut self) {
        let settings = &mut self.settings.storage;
        *settings = StorageSettings {
            clipboard: std::mem::take(&mut settings.clipboard),
            dpi: settings.dpi,
            ..StorageSettings::default()
        };
        self.settings.output_directory = ritsukage_settings_core::default_output_directory();
    }

    pub(super) fn reset_clipboard_preferences(&mut self) {
        self.settings.storage.dpi = Default::default();
        let clip = &mut self.settings.storage.clipboard;
        clip.format = ClipboardFormat::Auto;
        clip.output_size = OutputSize::default();
    }

    pub(super) fn reset_capture_storage(&mut self) {
        let clip = &mut self.settings.storage.clipboard;
        clip.paste_after_copy = false;
        clip.hdpi_target_percent = 0;
    }

    pub(super) fn capture_clipboard_preferences(&mut self, ui: &mut Ui) {
        let normal = self.settings.system.normal_weight;
        let clip = &mut self.settings.storage.clipboard;
        let paste = text_setting(
            tr!(screenshot_paste_into_original_input),
            clip.paste_after_copy != defaults().storage.clipboard.paste_after_copy,
            normal,
        );
        ui.add_enabled(
            !cfg!(target_os = "linux")
                || (!ritsukage_desktop::portal_session() && std::env::var_os("DISPLAY").is_some()),
            egui::Checkbox::new(&mut clip.paste_after_copy, paste),
        )
        .on_hover_text(tr!(screenshot_auto_paste_requirements))
        .on_disabled_hover_text(tr!(screenshot_auto_paste_unavailable));
        field_row(
            ui,
            text_setting(
                tr!(reduce_high_dpi_copies_to),
                clip.hdpi_target_percent != defaults().storage.clipboard.hdpi_target_percent,
                normal,
            ),
            |ui| {
                choice(
                    ui,
                    "hdpi",
                    &mut clip.hdpi_target_percent,
                    &[
                        (0, tr!(no_reduction)),
                        (100, "100%"),
                        (150, "150%"),
                        (200, "200%"),
                        (250, "250%"),
                        (300, "300%"),
                    ],
                );
            },
        );
    }

    pub(super) fn clipboard_preferences(&mut self, ui: &mut Ui) {
        let normal = self.settings.system.normal_weight;
        let dpi = &mut self.settings.storage.dpi;
        section(ui, tr!(output_pixel_scale), |ui| {
            let physical = tr!(original_pixels);
            let logical = tr!(logical_pixels_follow_display_scale);
            field_row(
                ui,
                text_setting(
                    tr!(default),
                    dpi.logical_pixels != defaults().storage.dpi.logical_pixels,
                    normal,
                ),
                |ui| {
                    choice(
                        ui,
                        "dpi-default",
                        &mut dpi.logical_pixels,
                        &[(false, physical), (true, logical)],
                    );
                },
            );
            for (label, field) in [
                (tr!(save_screenshot), &mut dpi.screenshot_save),
                (tr!(copy_screenshot), &mut dpi.screenshot_copy),
                (
                    tr!(save_scrolling_screenshot),
                    &mut dpi.long_screenshot_save,
                ),
                (
                    tr!(copy_scrolling_screenshot),
                    &mut dpi.long_screenshot_copy,
                ),
                (tr!(quick_recording), &mut dpi.quick_recording),
                (tr!(animation_recording), &mut dpi.screenshot_recording),
                (tr!(video_recording), &mut dpi.video_recording),
            ] {
                field_row(ui, text_setting(label, field.is_some(), normal), |ui| {
                    choice(
                        ui,
                        label,
                        field,
                        &[
                            (None, tr!(use_default)),
                            (Some(false), physical),
                            (Some(true), logical),
                        ],
                    );
                });
            }
        });
        let clip = &mut self.settings.storage.clipboard;
        section(ui, tr!(clipboard), |ui| {
            field_row(
                ui,
                text_setting(
                    tr!(copy_image_as_file),
                    clip.format != defaults().storage.clipboard.format,
                    normal,
                ),
                |ui| {
                    choice(
                        ui,
                        "clipboard-format",
                        &mut clip.format,
                        &[
                            (ClipboardFormat::Disabled, tr!(disabled_status)),
                            (ClipboardFormat::File(Format::Png), tr!(copy_as_png)),
                            (ClipboardFormat::File(Format::Jpeg), tr!(copy_as_jpg)),
                            (ClipboardFormat::File(Format::WebP), tr!(copy_as_webp)),
                            (ClipboardFormat::File(Format::Bmp), tr!(copy_as_bmp)),
                            (ClipboardFormat::File(Format::Avif), tr!(copy_as_avif)),
                            (ClipboardFormat::Auto, tr!(auto)),
                        ],
                    );
                },
            );
            field_row(
                ui,
                text_setting(
                    tr!(output_size),
                    clip.output_size != defaults().storage.clipboard.output_size,
                    normal,
                ),
                |ui| {
                    let size = &mut clip.output_size;
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        choice(
                            ui,
                            "copy-size",
                            &mut size.mode,
                            &[
                                (SizeMode::Original, tr!(original_size)),
                                (SizeMode::Percent, tr!(scale)),
                                (SizeMode::Fit, tr!(fit_within)),
                                (SizeMode::Exact, tr!(exact_size)),
                            ],
                        );
                        match size.mode {
                            SizeMode::Original => {}
                            SizeMode::Percent => {
                                ui.add_sized(
                                    [100., 28.],
                                    egui::DragValue::new(&mut size.percent)
                                        .range(0.01..=10000.)
                                        .max_decimals(2)
                                        .suffix(" %"),
                                );
                            }
                            SizeMode::Fit | SizeMode::Exact => {
                                ui.horizontal(|ui| {
                                    let w = ((ui.available_width() - 56.) / 2.).min(100.);
                                    ui.add_sized(
                                        [w, 28.],
                                        egui::DragValue::new(&mut size.width)
                                            .range(1..=OutputSize::PIXEL_LIMIT),
                                    );
                                    ui.label("×");
                                    ui.add_sized(
                                        [w, 28.],
                                        egui::DragValue::new(&mut size.height)
                                            .range(1..=OutputSize::PIXEL_LIMIT),
                                    );
                                    ui.label("px");
                                });
                            }
                        }
                    });
                },
            );
        });
    }

    pub(super) fn storage_preferences(&mut self, ui: &mut Ui) {
        let normal = self.settings.system.normal_weight;
        let d = &defaults().storage;
        let id = ui.make_persistent_id("save-sample");
        let sample = ui.data_mut(|d| {
            d.get_temp_mut_or_insert_with(id, || NameContext::new((0, 0)))
                .clone()
        });
        let reference = ui.make_persistent_id("save-variables");
        let mut show_variables = ui.data(|d| d.get_temp::<bool>(reference)).unwrap_or(false);
        card(ui, |ui| {
            field_row(
                ui,
                text_setting(
                    tr!(output_directory),
                    self.settings.output_directory != defaults().output_directory,
                    normal,
                ),
                |ui| {
                    let mut text = self.settings.output_directory.display().to_string();
                    path_box(ui, &mut text, 85., false);
                    if ui.button(tr!(browse_dialog)).clicked() {
                        self.choose_directory();
                    }
                },
            );
            if ui.button(tr!(open_recording_folder)).clicked() {
                let folder = &self.settings.output_directory;
                match std::fs::create_dir_all(folder).and_then(|_| open(folder)) {
                    Ok(()) => self.preferences.error.clear(),
                    Err(error) => self.preferences.error = error.to_string(),
                }
            }
        });
        let storage = &mut self.settings.storage;
        let directory = &self.settings.output_directory;
        let error = &mut self.preferences.error;
        card(ui, |ui| {
            field_row(
                ui,
                text_setting(tr!(image_quality), storage.quality != d.quality, normal),
                |ui| {
                    number(ui, &mut storage.quality, 0..=100, "");
                },
            );
            field_row(
                ui,
                text_setting(
                    tr!(save_after_manual_or_quick),
                    storage.after_save != d.after_save,
                    normal,
                ),
                |ui| {
                    let mut mask = match storage.after_save {
                        AfterSave::CopyFile => 1,
                        AfterSave::CopyPath => 2,
                        AfterSave::CopyFileAndPath => 3,
                        _ => 0,
                    };
                    let special = match storage.after_save {
                        AfterSave::CopyImage => Some(tr!(copy_image)),
                        AfterSave::OpenFolder => Some(tr!(show_in_folder)),
                        _ => None,
                    };
                    if multiselect(
                        ui,
                        "after-save",
                        &mut mask,
                        &[(1, tr!(copy_file)), (2, tr!(copy_path))],
                        special,
                    ) {
                        storage.after_save = match mask {
                            1 => AfterSave::CopyFile,
                            2 => AfterSave::CopyPath,
                            3 => AfterSave::CopyFileAndPath,
                            _ => AfterSave::None,
                        };
                    }
                },
            );
        });
        let mut profile = |ui: &mut Ui, id: &str, settings: &mut SaveProfile, manual: bool| {
            ui.push_id(id, |ui| {
                profile_editor(ui, settings, directory, manual, &sample, error, normal)
            });
        };
        heading(ui, tr!(manual_save), None, &mut show_variables);
        card(ui, |ui| {
            profile(ui, "manual", &mut storage.manual, true);
            let label = text_setting(
                tr!(save_remember_last_extension),
                storage.remember_extension != d.remember_extension,
                normal,
            );
            ui.checkbox(&mut storage.remember_extension, label);
        });
        heading(ui, tr!(quick_save), None, &mut show_variables);
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let label = text_setting(
                    tr!(save_show_notification),
                    storage.quick.notify != d.quick.notify,
                    normal,
                );
                ui.checkbox(&mut storage.quick.notify, label);
                ui.add_enabled_ui(storage.quick.notify, |ui| {
                    choice(
                        ui,
                        "notification-action",
                        &mut storage.notification_action,
                        &[
                            (AfterSave::OpenFolder, tr!(show_in_folder)),
                            (AfterSave::CopyFile, tr!(copy_file)),
                            (AfterSave::CopyPath, tr!(copy_path)),
                        ],
                    );
                });
            });
            profile(ui, "quick", &mut storage.quick, false);
        });
        heading(
            ui,
            tr!(automatic_save),
            Some(&mut storage.auto_enabled),
            &mut show_variables,
        );
        card(ui, |ui| {
            ui.add_enabled_ui(storage.auto_enabled, |ui| {
                profile(ui, "automatic", &mut storage.automatic, false);
                field_row(
                    ui,
                    text_setting(tr!(save_after), storage.triggers != d.triggers, normal),
                    |ui| {
                        multiselect(
                            ui,
                            "triggers",
                            &mut storage.triggers,
                            &[
                                (triggers::COPY, tr!(copy)),
                                (triggers::PIN, tr!(pin)),
                                (triggers::RECOGNIZE, tr!(text_recognition)),
                                (triggers::TRANSLATE, tr!(translate)),
                                (triggers::SAVE, tr!(save)),
                                (triggers::SCROLLING, tr!(scrolling_capture)),
                                (triggers::SCREENSHOT, tr!(screenshot)),
                            ],
                            None,
                        );
                    },
                );
                cleanup_input(
                    ui,
                    text_setting(
                        tr!(auto_save_delete_images_older_than),
                        storage.cleanup_days != d.cleanup_days,
                        normal,
                    ),
                    &mut storage.cleanup_days,
                    7,
                    36500,
                    tr!(days_suffix),
                );
            });
        });
        section(ui, tr!(storage), |ui| {
            let rules = &mut storage.recording_cleanup;
            let label = text_setting(
                tr!(recording_auto_cleanup),
                rules.enabled != d.recording_cleanup.enabled,
                normal,
            );
            ui.checkbox(&mut rules.enabled, label);
            ui.add_enabled_ui(rules.enabled, |ui| {
                cleanup_input(
                    ui,
                    text_setting(
                        tr!(cleanup_max_age_days),
                        rules.days != d.recording_cleanup.days,
                        normal,
                    ),
                    &mut rules.days,
                    30,
                    i32::MAX as u32,
                    "",
                );
                cleanup_input(
                    ui,
                    text_setting(
                        tr!(maximum_file_count),
                        rules.files != d.recording_cleanup.files,
                        normal,
                    ),
                    &mut rules.files,
                    100,
                    i32::MAX as u32,
                    "",
                );
                cleanup_input(
                    ui,
                    text_setting(
                        tr!(cleanup_max_total_size_mib),
                        rules.mib != d.recording_cleanup.mib,
                        normal,
                    ),
                    &mut rules.mib,
                    1024,
                    i32::MAX as u32,
                    "",
                );
            });
            ui.weak(tr!(cleanup_limits_and_deletion_hint));
            ui.weak(tr!(recording_cleanup_scope_hint));
        });
        if show_variables {
            show_variables = variables(ui.ctx());
        }
        ui.data_mut(|d| d.insert_temp(reference, show_variables));
    }
}

fn path_box(ui: &mut Ui, path: &mut String, reserve: f32, editable: bool) -> bool {
    let width = (ui.available_width() - reserve).max(48.);
    let mut read_only;
    let field = if editable {
        egui::TextEdit::singleline(path)
    } else {
        read_only = path.as_str();
        egui::TextEdit::singleline(&mut read_only)
    };
    ui.add_sized([width, 28.], field.desired_width(width))
        .on_hover_text(path.as_str())
        .changed()
}

fn cleanup_input(
    ui: &mut Ui,
    label: RichText,
    value: &mut Option<u32>,
    suggested: u32,
    max: u32,
    suffix: &str,
) {
    ui.horizontal(|ui| {
        let mut enabled = value.is_some();
        let mut number = value.unwrap_or(suggested);
        ui.checkbox(&mut enabled, label);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_enabled_ui(enabled, |ui| {
                ui.add_sized(
                    [if suffix.is_empty() { 100. } else { 136. }, 28.],
                    egui::DragValue::new(&mut number)
                        .range(1..=max)
                        .suffix(suffix),
                );
            });
        });
        *value = enabled.then_some(number);
    });
}

fn multiselect(
    ui: &mut Ui,
    id: &str,
    mask: &mut u8,
    items: &[(u8, &str)],
    override_label: Option<&str>,
) -> bool {
    let before = *mask;
    let names = items
        .iter()
        .filter_map(|(bit, name)| (*mask & bit != 0).then_some(*name))
        .collect::<Vec<_>>()
        .join("; ");
    let text = override_label.unwrap_or(if names.is_empty() {
        tr!(do_nothing)
    } else {
        &names
    });
    dropdown(id)
        .width(ui.available_width())
        .truncate()
        .selected_text(text)
        .show_ui(ui, |ui| {
            for &(bit, label) in items {
                let mut checked = *mask & bit != 0;
                if toggle(ui, &mut checked, label) {
                    *mask ^= bit;
                }
            }
        })
        .response
        .on_hover_text(text);
    *mask != before
}

fn heading(ui: &mut Ui, title: &str, enabled: Option<&mut bool>, show: &mut bool) {
    ui.add_space(6.);
    ui.horizontal(|ui| {
        if let Some(enabled) = enabled {
            toggle(ui, enabled, title);
        } else {
            ui.label(emphasis(title));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.link(tr!(variable_reference)).clicked() {
                *show = true;
            }
        });
    });
}

fn profile_editor(
    ui: &mut Ui,
    profile: &mut SaveProfile,
    directory: &Path,
    manual: bool,
    sample: &NameContext,
    error: &mut String,
    normal: bool,
) {
    let title = if manual {
        tr!(file_name_template)
    } else {
        tr!(output_directory)
    };
    let base = &defaults().storage.manual;
    let changed = profile.name != base.name
        || profile.format != base.format
        || (!manual && !profile.directory.is_empty());
    field_row(ui, text_setting(title, changed, normal), |ui| {
        let mut text = if manual {
            profile.name.clone()
        } else {
            let base = if profile.directory.is_empty() {
                directory
            } else {
                Path::new(&profile.directory)
            };
            base.join(&profile.name).display().to_string()
        };
        if path_box(ui, &mut text, 94., true) {
            if manual {
                profile.name = text;
            } else if let Some(index) = text.rfind(['\\', '/']) {
                let (base, name) = text.split_at(index + 1);
                profile.directory = base.to_owned();
                profile.name = name.to_owned();
            } else {
                profile.directory.clear();
                profile.name = text;
            }
        }
        choice(
            ui,
            "file-type",
            &mut profile.format,
            &[
                (Format::Png, ".png"),
                (Format::Jpeg, ".jpg"),
                (Format::Bmp, ".bmp"),
                (Format::WebP, ".webp"),
                (Format::Avif, ".avif"),
            ],
        );
    });
    let preview = if manual {
        profile.file_name(sample, profile.format.extension())
    } else {
        profile
            .path(directory, sample, profile.format.extension())
            .map(|path| path.display().to_string())
    };
    row(ui, tr!(preview), |ui| {
        let text = match preview {
            Ok(text) => RichText::new(text).weak(),
            Err(error) => RichText::new(error).color(ui.visuals().error_fg_color),
        };
        ui.add(egui::Label::new(text).wrap());
    });
    if !manual {
        field_row(
            ui,
            text_setting(
                tr!(name_conflict),
                profile.conflict != defaults().storage.quick.conflict,
                normal,
            ),
            |ui| {
                let w = (ui.available_width() - if english() { 182. } else { 155. }).max(80.);
                ui.allocate_ui(vec2(w, 28.), |ui| {
                    choice(
                        ui,
                        "conflict",
                        &mut profile.conflict,
                        &[
                            (Conflict::Rename, tr!(rename_automatically)),
                            (Conflict::Overwrite, tr!(overwrite)),
                            (Conflict::Fail, tr!(keep_and_report_error)),
                        ],
                    );
                });
                if ui.button(tr!(open_directory)).clicked() {
                    let result = profile.directory(directory, sample).and_then(|path| {
                        std::fs::create_dir_all(&path)
                            .and_then(|()| open(&path))
                            .map_err(|e| e.to_string())
                    });
                    *error = result.err().unwrap_or_default();
                }
                if ui.button(tr!(browse_dialog)).clicked() {
                    let start = profile
                        .directory(directory, sample)
                        .unwrap_or_else(|_| directory.to_owned());
                    if let Some(path) = rfd::FileDialog::new().set_directory(start).pick_folder() {
                        profile.directory = path.display().to_string();
                        error.clear();
                    }
                }
            },
        );
    }
}

fn variables(ctx: &Context) -> bool {
    let title = tr!(save_variables);
    let builder = ViewportBuilder::default()
        .with_title(title)
        .with_inner_size([500., 552.])
        .with_min_inner_size([330., 240.])
        .with_taskbar(false);
    crate::show_viewport(
        ctx,
        ViewportId::from_hash_of("save-variables"),
        builder,
        |ui, _| {
            let mut keep =
                !ui.input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape));
            egui::CentralPanel::default().show(ui, |ui| {
                let copied = egui::Id::unique("variable-copied");
                egui::ScrollArea::vertical()
                    .max_height((ui.available_height() - 40.).max(60.))
                    .show(ui, |ui| {
                        for (key, label) in [
                            ("$yyyy-MM-dd_HH-mm-ss$", tr!(save_time)),
                            ("%title%", tr!(window_title)),
                            ("%process%", tr!(process_name)),
                            ("%width%", tr!(image_width_px)),
                            ("%height%", tr!(image_height_px)),
                            ("%os%", tr!(operating_system)),
                            ("%MYDOCUMENTS%", tr!(documents_folder)),
                            ("%MYDESKTOP%", tr!(desktop_folder)),
                            ("%ONEDRIVE%", tr!(onedrive_folder)),
                            ("%COMPUTERNAME%", tr!(computer_name)),
                            ("%USERNAME%", tr!(user_name)),
                            ("%uuid%", tr!(random_uuid)),
                            ("%uuidv7%", tr!(time_ordered_uuid_v7)),
                            ("%timestampS%", tr!(unix_timestamp_seconds)),
                            ("%timestampMS%", tr!(unix_timestamp_milliseconds)),
                        ] {
                            row(ui, key, |ui| {
                                ui.weak(label);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button(tr!(copy)).clicked() {
                                        ui.ctx().copy_text(key.to_owned());
                                        ui.data_mut(|d| d.insert_temp(copied, Instant::now()));
                                    }
                                });
                            });
                        }
                        ui.separator();
                        ui.weak(tr!(filename_template_modifiers_hint));
                        let pattern = "$yyyy$/$MM$/Screenshot_$yyyy-MM-dd_HH-mm-ss$";
                        if ui.link(pattern).clicked() {
                            ui.ctx().copy_text(pattern.to_owned());
                        }
                        ui.weak(tr!(save_year_month_folders_hint));
                    });
                ui.horizontal(|ui| {
                    if ui
                        .data(|d| d.get_temp::<Instant>(copied))
                        .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
                    {
                        ui.weak(tr!(copied_to_clipboard));
                        ui.ctx().request_repaint_after(Duration::from_secs(2));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(tr!(close)).clicked() {
                            keep = false;
                        }
                    });
                });
            });
            keep
        },
    )
}
