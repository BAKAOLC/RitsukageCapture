use super::*;

impl CaptureApp {
    pub(super) fn recording_preferences(&mut self, ui: &mut Ui) {
        let r = &mut self.recorder;
        let normal = self.settings.system.normal_weight;
        section(ui, tr!(animated_capture), |ui| {
            let system = &mut self.settings.system;
            field_row(
                ui,
                text_setting(
                    tr!(recording_toolbar_visibility),
                    system.toolbar_capture_mode != 0,
                    normal,
                ),
                |ui| {
                    choice(
                        ui,
                        "recording-visibility",
                        &mut system.toolbar_capture_mode,
                        &[
                            (0, tr!(ask_each_time)),
                            (1, tr!(show_toolbar)),
                            (2, tr!(hide_toolbar)),
                        ],
                    )
                },
            );
            let auto_exit = text_setting(
                tr!(recording_close_review_after_encoding),
                system.auto_exit_after_encoding != defaults().system.auto_exit_after_encoding,
                normal,
            );
            ui.checkbox(&mut system.auto_exit_after_encoding, auto_exit);
            let fx = &mut r.input_effects;
            ui.add_enabled_ui(!ritsukage_desktop::portal_session(), |ui| {
                let label = text_setting(tr!(smooth_mouse_trail), fx.smooth_track, normal);
                ui.checkbox(&mut fx.smooth_track, label);
                for (label, value, default, max) in [
                    (
                        tr!(keyboard_history_count),
                        &mut fx.keyboard_max_history,
                        5,
                        10,
                    ),
                    (
                        tr!(recording_key_display_seconds),
                        &mut fx.keyboard_keep_seconds,
                        2,
                        10,
                    ),
                    (
                        tr!(maximum_merged_characters),
                        &mut fx.keyboard_max_characters,
                        5,
                        50,
                    ),
                ] {
                    field_row(ui, text_setting(label, *value != default, normal), |ui| {
                        number(ui, value, 1..=max, "")
                    });
                }
                let label = text_setting(
                    tr!(simplify_mouse_animation),
                    !fx.simplify_mouse_animation,
                    normal,
                );
                ui.checkbox(&mut fx.simplify_mouse_animation, label);
            });
        });
        section(ui, tr!(color_tone), |ui| {
            let capture = &mut self.settings.capture;
            ui.add_enabled_ui(cfg!(any(windows, target_os = "macos")), |ui| {
                field_row(
                    ui,
                    text_setting(tr!(color_output), capture.color_mode != 0, normal),
                    |ui| {
                        choice(
                            ui,
                            "screenshot-color-mode",
                            &mut capture.color_mode,
                            &[(0, "SDR"), (1, "HDR"), (2, "SDR + HDR")],
                        );
                    },
                );
                field_row(
                    ui,
                    text_setting(tr!(hdr_to_sdr), capture.tone_map != 0, normal),
                    |ui| {
                        choice(
                            ui,
                            "screenshot-tone-map",
                            &mut capture.tone_map,
                            &[
                                (0, tr!(compress_highlights)),
                                (1, tr!(hdr_reference_white_clip_highlights)),
                            ],
                        );
                    },
                );
            });
        });
        section(ui, tr!(recording), |ui| {
            field_row(
                ui,
                text_setting(tr!(gif_quality), r.quality != 80, normal),
                |ui| {
                    let label = match r.quality {
                        45 => tr!(fast).to_owned(),
                        80 => tr!(balanced).to_owned(),
                        100 => tr!(high_quality).to_owned(),
                        _ => format!("{}%", r.quality),
                    };
                    dropdown("record-quality")
                        .width(ui.available_width())
                        .selected_text(label)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut r.quality, 45, tr!(fast));
                            ui.selectable_value(&mut r.quality, 80, tr!(balanced));
                            ui.selectable_value(&mut r.quality, 100, tr!(high_quality));
                        });
                },
            );
            let ffmpeg = text_setting(
                tr!(use_ffmpeg),
                self.settings.use_ffmpeg != defaults().use_ffmpeg,
                normal,
            );
            let changed = ui
                .checkbox(&mut self.settings.use_ffmpeg, ffmpeg)
                .on_hover_text(tr!(recording_webm_vp9_no_audio))
                .changed();
            if changed {
                self.preferences.ffmpeg_found = None;
            }
            let found = *self
                .preferences
                .ffmpeg_found
                .get_or_insert_with(|| ritsukage_ffmpeg_core::executable_path().is_some());
            ui.horizontal(|ui| {
                ui.add_space(24.);
                ui.weak(if found {
                    tr!(ffmpeg_found)
                } else {
                    tr!(ffmpeg_not_found)
                });
            });
        });
    }
    pub(super) fn reset_recording_preferences(&mut self) {
        let defaults = Settings::default();
        self.settings.recording.include_cursor = defaults.recording.include_cursor;
        self.settings.system.auto_exit_after_encoding = defaults.system.auto_exit_after_encoding;
        self.settings.system.toolbar_capture_mode = defaults.system.toolbar_capture_mode;
        self.settings.use_ffmpeg = defaults.use_ffmpeg;
        let r = &mut self.recorder;
        let d = crate::recorder::Recorder::default();
        r.quality = d.quality;
        let effects = &mut r.input_effects;
        effects.smooth_track = d.input_effects.smooth_track;
        effects.keyboard_max_history = d.input_effects.keyboard_max_history;
        effects.keyboard_keep_seconds = d.input_effects.keyboard_keep_seconds;
        effects.keyboard_max_characters = d.input_effects.keyboard_max_characters;
        effects.simplify_mouse_animation = d.input_effects.simplify_mouse_animation;
    }
}

pub(crate) fn recording_effects(ui: &mut Ui, fx: &mut ritsukage_recording::InputEffects) {
    ui.collapsing(tr!(input_effects), |ui| {
        row(ui, tr!(mouse_color), |ui| {
            color_field(ui, &mut fx.mouse_color)
        });
        row(ui, tr!(keyboard_position), |ui| {
            choice(
                ui,
                "keyboard-position",
                &mut fx.keyboard_position,
                &[
                    (2, tr!(bottom_left)),
                    (1, tr!(bottom_center)),
                    (3, tr!(bottom_right)),
                ],
            )
        });
        row(ui, tr!(key_font_size), |ui| {
            number(ui, &mut fx.keyboard_font_size, 12..=48, " px")
        });
        row(ui, tr!(key_text_color), |ui| {
            color_field(ui, &mut fx.keyboard_text_color)
        });
        row(ui, tr!(key_background), |ui| {
            color_field(ui, &mut fx.keyboard_background)
        });
    });
}
