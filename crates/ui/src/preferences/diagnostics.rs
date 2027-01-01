use super::*;
use flate2::{write::DeflateEncoder, Compression, Crc};
use std::io::{self, Write};

const REPORT: &str = "diagnostics.json";

impl CaptureApp {
    fn diagnostic_report(&self) -> io::Result<String> {
        let report = json!({
            "version": ritsukage_update_core::VERSION,
            "os": std::env::consts::OS,
            "architecture": std::env::consts::ARCH,
            "display_scale": self.ctx.pixels_per_point(),
            "schema_version": self.settings.schema_version,
            "language": if english() { "en" } else { "zh-Hans" },
            "theme": if self.ctx.global_style().visuals.dark_mode { "dark" } else { "light" },
            "tray_available": self.tray_error.is_none(),
            "shortcuts_enabled": self.shortcuts_enabled,
            "shortcut_registration_error": self.shortcut_error().is_some(),
            "ffmpeg_available": ritsukage_ffmpeg_core::executable_path().is_some(),
        });
        Ok(serde_json::to_string_pretty(&report)?)
    }

    pub(crate) fn log_directory(&self, show: bool) -> io::Result<PathBuf> {
        let folder = ritsukage_settings_core::data_directory().join("logs");
        if show {
            std::fs::create_dir_all(&folder)?;
            save_report(&folder.join(REPORT), self.diagnostic_report()?.as_bytes())?;
            open(&folder)?;
        }
        Ok(folder)
    }

    pub(super) fn diagnostic_settings(&mut self, ui: &mut Ui) {
        section(ui, tr!(diagnostics), |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr!(open_log_folder)).clicked() {
                    if let Err(error) = self.log_directory(true) {
                        self.preferences.error = error.to_string();
                    }
                }
                if let Some(folder) = self.preserved_pin_folder() {
                    if ui.button(tr!(open_preserved_pin_data)).clicked() {
                        if let Err(error) = open(&folder) {
                            self.preferences.error = error.to_string();
                        }
                    }
                }
                let title = tr!(export_diagnostics);
                if ui.button(title).clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title(title)
                        .set_file_name(tr!(diagnostics_filename))
                        .add_filter("ZIP", &["zip"])
                        .add_filter("JSON", &["json"])
                        .save_file()
                    {
                        match self
                            .diagnostic_report()
                            .and_then(|data| save_report(&path, data.as_bytes()))
                        {
                            Ok(()) => {
                                self.preferences.error.clear();
                                self.preferences.diagnostic_status = Some((Instant::now(), false));
                            }
                            Err(error) => self.preferences.error = error.to_string(),
                        }
                    }
                }
                if ui.button(tr!(copy_diagnostics)).clicked() {
                    match self.diagnostic_report() {
                        Ok(report) => {
                            ui.ctx().copy_text(report);
                            self.preferences.error.clear();
                            self.preferences.diagnostic_status = Some((Instant::now(), true));
                        }
                        Err(error) => self.preferences.error = error.to_string(),
                    }
                }
            });
            let folder = ritsukage_settings_core::data_directory().join("logs");
            ui.add(egui::Label::new(RichText::new(folder.to_string_lossy()).weak()).truncate())
                .on_hover_text(folder.display().to_string());
            if let Some((left, copied)) =
                self.preferences
                    .diagnostic_status
                    .and_then(|(time, copied)| {
                        Duration::from_secs(5)
                            .checked_sub(time.elapsed())
                            .map(|left| (left, copied))
                    })
            {
                ui.weak(if copied {
                    tr!(diagnostics_copied)
                } else {
                    tr!(diagnostics_saved_review_before_sharing)
                });
                ui.ctx().request_repaint_after(left);
            }
        });
    }
}

fn save_report(path: &Path, report: &[u8]) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        file.write_all(report)?;
    } else {
        write_archive(&mut file, report)?;
    }
    file.persist(path)?;
    Ok(())
}

// Package only the generated report. Never enumerate settings, user files or capture history.
fn write_archive(output: &mut impl Write, report: &[u8]) -> io::Result<()> {
    let mut compressed = DeflateEncoder::new(Vec::new(), Compression::fast());
    compressed.write_all(report)?;
    let compressed = compressed.finish()?;
    let mut crc = Crc::new();
    crc.update(report);

    // ZIP 2.0, DEFLATE, 1980-01-01. Both directory entries share these fields.
    let mut header = Vec::with_capacity(26);
    for field in [20u16, 0, 8, 0, 33] {
        header.extend(field.to_le_bytes());
    }
    header.extend(crc.sum().to_le_bytes());
    header.extend((compressed.len() as u32).to_le_bytes());
    header.extend(crc.amount().to_le_bytes());
    header.extend((REPORT.len() as u16).to_le_bytes());
    header.extend(0u16.to_le_bytes());

    output.write_all(b"PK\x03\x04")?;
    output.write_all(&header)?;
    output.write_all(REPORT.as_bytes())?;
    output.write_all(&compressed)?;
    let offset = (30 + REPORT.len() + compressed.len()) as u32;
    output.write_all(b"PK\x01\x02")?;
    output.write_all(&20u16.to_le_bytes())?;
    output.write_all(&header)?;
    output.write_all(&[0; 14])?;
    output.write_all(REPORT.as_bytes())?;
    let directory_size = (46 + REPORT.len()) as u32;
    output.write_all(b"PK\x05\x06")?;
    for field in [0u16, 0, 1, 1] {
        output.write_all(&field.to_le_bytes())?;
    }
    output.write_all(&directory_size.to_le_bytes())?;
    output.write_all(&offset.to_le_bytes())?;
    output.write_all(&0u16.to_le_bytes())
}
