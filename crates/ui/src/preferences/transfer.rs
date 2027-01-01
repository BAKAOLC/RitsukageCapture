use super::*;
use std::io::{Read, Write};

const MAXIMUM_BYTES: u64 = 4 * 1024 * 1024;

fn size_limit(size: u64) -> Result<(), String> {
    if size > MAXIMUM_BYTES {
        Err(tr!(settings_file_too_large).into())
    } else {
        Ok(())
    }
}

pub(crate) fn import(path: &Path) -> Result<Settings, String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|file| file.take(MAXIMUM_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    size_limit(bytes.len() as u64)?;
    let raw: Value =
        serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
            .map_err(|e| e.to_string())?;
    if raw.get("schema_version").is_some() {
        let mut imported =
            ritsukage_settings_core::from_document(raw).map_err(|e| e.to_string())?;
        imported.network.mark_unverified();
        return Ok(imported);
    }
    if raw
        .get("Fps")
        .or_else(|| raw.get("fps"))
        .and_then(Value::as_u64)
        .is_none_or(|fps| !(1..=100).contains(&fps))
        || raw
            .get("OutputDirectory")
            .or_else(|| raw.get("outputDirectory"))
            .and_then(Value::as_str)
            .is_none_or(|path| path.trim().is_empty())
    {
        return Err(tr!(invalid_settings).into());
    }
    Ok(ritsukage_settings_core::from_legacy(&raw))
}

fn export(path: &Path, settings: &Settings) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
    size_limit(bytes.len() as u64)?;
    let folder = path.parent().ok_or(tr!(choose_a_local_file))?;
    let mut file = tempfile::NamedTempFile::new_in(folder).map_err(|e| e.to_string())?;
    file.write_all(&bytes).map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}

impl CaptureApp {
    pub(super) fn transfer_preferences(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let title = tr!(import_settings);
            if ui.button(title).clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title(title)
                    .add_filter("JSON", &["json"])
                    .pick_file()
                {
                    self.preferences.error.clear();
                    self.preferences.transfer_status = None;
                    match import(&path) {
                        Ok(settings) => {
                            self.apply_imported_settings(settings);
                            if self.preferences.error.is_empty() {
                                self.preferences.transfer_status = Some((Instant::now(), true));
                            }
                        }
                        Err(e) => self.preferences.error = e,
                    }
                }
            }
            let title = tr!(export_settings);
            if ui.button(title).clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title(title)
                    .set_file_name(tr!(settings_filename))
                    .add_filter("JSON", &["json"])
                    .save_file()
                {
                    self.preferences.error.clear();
                    self.preferences.transfer_status = None;
                    let mut snapshot = self.settings.clone();
                    snapshot.network.mark_unverified();
                    snapshot.panel = self.recorder.save_preferences();
                    snapshot.quick_format.clone_from(&self.quick_format);
                    snapshot.video_format.clone_from(&self.video_format);
                    match export(&path, &snapshot) {
                        Ok(()) => self.preferences.transfer_status = Some((Instant::now(), false)),
                        Err(e) => self.preferences.error = e,
                    }
                }
            }
        });
        if let Some((time, imported)) = self.preferences.transfer_status {
            if let Some(left) = Duration::from_secs(2).checked_sub(time.elapsed()) {
                ui.weak(if imported {
                    tr!(settings_import_success)
                } else {
                    tr!(settings_exported)
                });
                ui.ctx().request_repaint_after(left);
            } else {
                self.preferences.transfer_status = None;
            }
        }
        toggle(
            ui,
            &mut self.settings.system.normal_weight,
            tr!(settings_disable_bold_for_changes),
        );
    }

    pub(crate) fn apply_system_preferences(&mut self) {
        copy_filter::configure(&self.ctx, self.settings.system.ignore_copy_macros);
        self.apply_theme_font();
        self.apply_dialog_styles();
    }

    pub(super) fn about_preferences(&mut self, ui: &mut Ui) {
        ui.heading("RitsukageCapture");
        ui.label(ritsukage_update_core::VERSION);
        ui.label(tr!(about_app_description));
        ui.label(tr!(about_design_credits));
        ui.label(env!("CARGO_PKG_LICENSE"));
        ui.add_space(4.);
        let actions = self.tray_actions();
        for (kind, key, title) in [
            (0, "select_region", tr!(select_region)),
            (1, "toggle_record", tr!(start_or_stop_recording)),
        ] {
            let gesture = actions
                .iter()
                .find(|a| a.4 == kind)
                .map(|a| a.2.as_str())
                .or_else(|| {
                    self.settings
                        .shortcuts
                        .iter()
                        .find(|b| b.action == key)
                        .map(|b| b.gesture.as_str())
                });
            if let Some(gesture) = gesture.filter(|s| !s.is_empty()) {
                ui.horizontal(|ui| {
                    ui.label(title);
                    ui.monospace(gesture);
                });
            }
        }
        self.update_buttons(ui);
        ui.separator();
        ui.label(emphasis(tr!(release_notes)));
        let changelog = if english() {
            include_str!("../../../locale/resources/CHANGELOG.en.md")
        } else {
            include_str!("../../../../CHANGELOG.md")
        };
        for line in changelog.lines() {
            if let Some(version) = line.strip_prefix("### ") {
                ui.strong(version);
            } else if let Some(note) = line.strip_prefix("- ") {
                ui.horizontal_top(|ui| {
                    ui.label("•");
                    ui.label(note);
                });
            }
        }
    }
}
