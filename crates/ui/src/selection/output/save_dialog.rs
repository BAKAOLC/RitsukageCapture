use super::*;

pub(crate) enum SaveChoice {
    Pending,
    Cancel,
    Save(PathBuf, bool),
}

#[derive(Clone)]
pub(crate) struct SaveDialog {
    directory: String,
    name: String,
    extension: &'static str,
    extensions: &'static [&'static str],
    profile: SaveProfile,
    paired: bool,
    system: bool,
    bounds: Rect,
    viewport: ViewportId,
}

impl SaveDialog {
    pub(super) fn new(
        shot: &Shot<'_>,
        hdr: bool,
        pdf: bool,
        png_only: bool,
    ) -> Result<Self, String> {
        let settings = &shot.settings;
        let profile = &settings.manual;
        #[cfg(not(target_os = "linux"))]
        let paired = hdr && shot.both;
        #[cfg(target_os = "linux")]
        let paired = false;
        let extensions: &'static [&'static str] = if pdf {
            &["pdf"]
        } else if paired || png_only {
            &["png"]
        } else if hdr {
            &["png", "exr"]
        } else {
            &["png", "jpg", "bmp", "webp", "avif"]
        };
        let system = shot
            .ctx
            .data(|d| d.get_temp::<u8>(egui::Id::unique("save-dialog-style")))
            == Some(1);
        let last = settings.last_extension.as_deref();
        let preferred = if hdr {
            if settings.remember_extension && last == Some("exr") {
                "exr"
            } else {
                "png"
            }
        } else {
            settings.manual_extension()
        };
        let extension = if preferred == "jpeg" && !hdr && !pdf && !png_only {
            if system {
                "jpeg"
            } else {
                "jpg"
            }
        } else {
            extensions
                .iter()
                .copied()
                .find(|&ext| ext == preferred)
                .unwrap_or(extensions[0])
        };
        let dimensions = if png_only {
            crate::scroll::rows::output_size(shot.name.size, profile, shot.save_scale())?
        } else {
            shot.size(profile)?
        };
        let name = shot.name_for(dimensions);
        let directory = profile.directory(shot.directory, &name)?;
        let directory = std::path::absolute(directory).map_err(|e| e.to_string())?;
        let file = profile.file_name(&name, extension)?;
        let name = Path::new(&file)
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let bounds = crate::tool_bounds(shot.ctx, vec2(620., 260.), vec2(460., 260.));
        Ok(Self {
            viewport: ViewportId::from_hash_of(("screenshot-save-dialog", shot.ctx.viewport_id())),
            directory: directory.display().to_string(),
            name,
            extension,
            extensions,
            profile: profile.clone(),
            paired,
            system,
            bounds,
        })
    }

    pub(crate) fn scroll(
        ctx: &Context,
        directory: &Path,
        size: (u32, u32),
        file_only: bool,
    ) -> Result<Self, String> {
        let shot = Shot::scrolling(ctx, directory, size);
        Self::new(&shot, false, false, file_only)
    }

    fn destination(&self) -> Result<PathBuf, String> {
        let stem = self.name.trim();
        if matches!(stem, "" | "." | "..")
            || stem.contains(['/', '\0'])
            || cfg!(windows)
                && (stem.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
                    || stem.chars().any(|c| c.is_control()))
        {
            return Err(tr!(invalid_file_name).into());
        }
        let directory = std::path::absolute(&self.directory).map_err(|e| e.to_string())?;
        Ok(directory.join(format!("{stem}.{}", self.extension)))
    }

    fn system_path(&self) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new()
            .set_title(tr!(screenshot))
            .set_directory(&self.directory)
            .set_file_name(format!("{}.{}", self.name, self.extension));
        let mut choices = self.extensions.to_owned();
        choices.sort_by_key(|&ext| {
            ext != self.extension && !(ext == "jpg" && self.extension == "jpeg")
        });
        for ext in choices {
            dialog = match ext {
                "jpg" if self.extension == "jpeg" => dialog.add_filter("JPEG", &["jpeg", "jpg"]),
                "jpg" => dialog.add_filter("JPEG", &["jpg", "jpeg"]),
                "exr" => dialog.add_filter("OpenEXR", &["exr"]),
                "webp" => dialog.add_filter("WebP", &["webp"]),
                _ => dialog.add_filter(ext.to_ascii_uppercase(), &[ext]),
            };
        }
        let mut path = dialog.save_file()?;
        if path.extension().is_none() {
            path.set_extension(self.extension);
        }
        Some(path)
    }

    pub(crate) fn poll(&mut self, ctx: &Context) -> Result<SaveChoice, String> {
        let path = if self.system {
            self.system_path()
        } else {
            let builder = ViewportBuilder::default()
                .with_title(tr!(screenshot))
                .with_inner_size(self.bounds.size())
                .with_position(self.bounds.min)
                .with_min_inner_size([460., 260.])
                .with_always_on_top();
            let choice = crate::show_viewport(ctx, self.viewport, builder, |ui, _| self.ui(ui));
            match choice {
                SaveChoice::Save(path, _) => Some(path),
                other => return Ok(other),
            }
        };
        let Some(path) = path else {
            return Ok(SaveChoice::Cancel);
        };
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !self.extensions.contains(&ext.as_str())
            && !(ext == "jpeg" && self.extensions.contains(&"jpg"))
        {
            return Err(tr!(capture_unsupported_format).into());
        }
        let path = if self.paired {
            path
        } else {
            self.profile.resolve_conflict(path)?
        };
        Ok(SaveChoice::Save(
            path,
            self.profile.conflict == Conflict::Overwrite,
        ))
    }

    fn ui(&mut self, ui: &mut Ui) -> SaveChoice {
        let mut choice = SaveChoice::Pending;
        egui::Frame::central_panel(ui.style())
            .inner_margin(20)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(8., 10.);
                ui.spacing_mut().interact_size.y = 30.;
                ui.label(tr!(output_directory));
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 108.).max(80.);
                    ui.add_sized(
                        [width, 30.],
                        egui::TextEdit::singleline(&mut self.directory),
                    );
                    if ui
                        .add_sized([100., 30.], egui::Button::new(tr!(recording_browse)))
                        .clicked()
                    {
                        if let Some(dir) = rfd::FileDialog::new()
                            .set_title(tr!(output_directory))
                            .set_directory(&self.directory)
                            .pick_folder()
                        {
                            self.directory = dir.display().to_string();
                        }
                    }
                });
                ui.label(tr!(file_name_template));
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 108.).max(80.);
                    ui.add_sized([width, 30.], egui::TextEdit::singleline(&mut self.name));
                    egui::ComboBox::from_id_salt("format")
                        .width(100.)
                        .selected_text(format!(".{}", self.extension))
                        .show_ui(ui, |ui| {
                            for &ext in self.extensions {
                                ui.selectable_value(&mut self.extension, ext, format!(".{ext}"));
                            }
                        });
                });
                let path = self.destination();
                let exists = path.as_ref().is_ok_and(|p| {
                    if self.paired {
                        p.with_extension("sdr.png").exists() || p.with_extension("hdr.png").exists()
                    } else {
                        p.exists()
                    }
                });
                let status = match &path {
                    Err(error) => error.to_owned(),
                    Ok(_) if exists => match self.profile.conflict {
                        Conflict::Rename => tr!(capture_file_rename_notice).to_owned(),
                        Conflict::Overwrite => tr!(capture_file_overwrite_notice).to_owned(),
                        Conflict::Fail => tr!(capture_file_name_conflict).to_owned(),
                    },
                    Ok(p) => p.display().to_string(),
                };
                let valid = path.is_ok() && !(exists && self.profile.conflict == Conflict::Fail);
                let color = if valid {
                    ui.visuals().weak_text_color()
                } else {
                    ui.visuals().error_fg_color
                };
                ui.add(egui::Label::new(egui::RichText::new(&status).color(color)).truncate())
                    .on_hover_text(status);
                ui.with_layout(egui::Layout::bottom_up(egui::Align::RIGHT), |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .add_sized([82., 32.], egui::Button::new(tr!(cancel)))
                            .clicked()
                            || ui.input(|i| {
                                i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)
                            })
                        {
                            choice = SaveChoice::Cancel;
                        } else {
                            let save = ui
                                .add_enabled(
                                    valid,
                                    egui::Button::new(tr!(save)).min_size(vec2(82., 32.)),
                                )
                                .clicked();
                            if valid && (save || ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                                if let Ok(path) = path {
                                    choice = SaveChoice::Save(path, false);
                                }
                            }
                        }
                    });
                });
            });
        choice
    }
}

#[derive(Clone)]
pub(super) enum PinPixels {
    Sdr(Arc<RgbaImage>),
    #[cfg(not(target_os = "linux"))]
    Hdr(Arc<HdrPin>),
}

#[derive(Clone)]
pub(super) struct PinSave {
    pub(super) dialog: SaveDialog,
    pub(super) image: PinPixels,
    pub(super) directory: PathBuf,
    pub(super) scale: f32,
}

pub(super) fn poll_pin(ctx: &Context) {
    let id = egui::Id::unique("pin-save-dialog");
    let pending = ctx
        .data_mut(|d| d.remove_temp::<Option<PinSave>>(id))
        .flatten();
    let Some(mut pending) = pending else { return };
    let outcome = pending.dialog.poll(ctx).and_then(|result| match result {
        SaveChoice::Pending => {
            ctx.data_mut(|d| d.insert_temp(id, Some(pending)));
            Ok(())
        }
        SaveChoice::Cancel => Ok(()),
        SaveChoice::Save(path, overwrite) => {
            match pending.image {
                PinPixels::Sdr(image) => {
                    let shot =
                        Shot::new(ctx, &pending.directory, image.dimensions(), pending.scale);
                    shot.save_manual(&path, &image, overwrite, None)?;
                    shot.automatic(&image, triggers::SAVE);
                }
                #[cfg(not(target_os = "linux"))]
                PinPixels::Hdr(image) => {
                    image.save(
                        ctx,
                        &pending.directory,
                        pending.scale,
                        Some((&path, overwrite)),
                    )?;
                }
            }
            Ok(())
        }
    });
    if let Err(error) = outcome {
        post_error(ctx, error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_respects_conflict_policy_in_the_modern_save_dialog() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let shot = Shot::new(&ctx, dir.path(), (32, 24), 1.);
        let mut dialog = SaveDialog::new(&shot, false, false, false).unwrap();
        dialog.profile.conflict = Conflict::Fail;
        dialog.name = "same".into();
        std::fs::write(dir.path().join("same.png"), b"original").unwrap();
        let confirm = |dialog: &mut SaveDialog| {
            let mut decision = SaveChoice::Pending;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(460., 260.))),
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| decision = dialog.ui(ui));
            output.textures_delta.clear();
            decision
        };
        assert!(matches!(confirm(&mut dialog), SaveChoice::Pending));
        dialog.name = "new".into();
        assert!(
            matches!(confirm(&mut dialog),SaveChoice::Save(p,_) if p.file_name().unwrap()=="new.png")
        );
    }
}
