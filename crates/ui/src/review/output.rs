use super::{Clip, ColorMode, Format, Review, Save};
use crate::selection;
use ritsukage_settings_core::storage::{CleanupRules, Conflict, NameContext};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

pub(super) struct Target {
    paths: Vec<PathBuf>,
    clipboard: Option<TempDir>,
    overwrite: bool,
}

fn outputs(path: PathBuf, paired: bool, video: bool) -> Vec<PathBuf> {
    if paired {
        let hdr = path.with_extension(if video { "hdr.mp4" } else { "hdr.png" });
        vec![path, hdr]
    } else {
        vec![path]
    }
}

#[cfg(test)]
#[test]
fn dual_export_resolves_both_names_and_leaves_originals_on_failure() {
    let directory = tempfile::tempdir().unwrap();
    let primary = directory.path().join("clip.gif");
    let second = directory.path().join("clip.hdr.png");
    std::fs::write(&second, b"hdr").unwrap();
    let files = quick_paths(primary.clone(), true, false, Conflict::Rename).unwrap();
    assert_eq!(files[0].file_name().unwrap(), "clip (1).gif");
    assert_eq!(files[1].file_name().unwrap(), "clip (1).hdr.png");
    let target = Target {
        paths: outputs(primary.clone(), true, false),
        clipboard: None,
        overwrite: true,
    };
    let result = target.encode(|index, _, file| {
        if index == 1 {
            return Err("stop".into());
        }
        std::fs::write(file, b"frame").map_err(|e| e.to_string())
    });
    assert!(result.is_err() && !primary.exists());
    assert_eq!(std::fs::read(second).unwrap(), b"hdr");
}

fn quick_paths(
    path: PathBuf,
    paired: bool,
    video: bool,
    policy: Conflict,
) -> Result<Vec<PathBuf>, String> {
    let mut files = outputs(path.clone(), paired, video);
    if policy == Conflict::Overwrite {
        return Ok(files);
    }
    let mut n = 0;
    while let Some(used) = files.iter().find(|p| p.exists()) {
        if policy == Conflict::Fail {
            return Err(tr!(review_file_exists, used.display()));
        }
        n += 1;
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        let ext = path.extension().unwrap_or_default().to_string_lossy();
        files = outputs(
            path.with_file_name(format!("{stem} ({n}).{ext}")),
            paired,
            video,
        );
    }
    Ok(files)
}

impl Target {
    pub(super) fn choose(
        review: &Review,
        ui: &egui::Ui,
        clip: &Clip,
        mode: Save,
    ) -> Result<Option<Self>, String> {
        let video = clip.format == Format::Mp4;
        let paired = review.color == ColorMode::Both;
        let hdr_png = review.color == ColorMode::Hdr && !video;
        let ext = if hdr_png {
            "png"
        } else {
            clip.format.extension()
        };
        let source = review
            .workspace
            .as_ref()
            .map_or(&review.path, |w| &w.destination);
        let folder = source.parent().unwrap_or(Path::new("."));
        let settings = selection::save_settings(ui.ctx());
        let mut clipboard = None;
        let mut overwrite = false;
        let (directory, name) = if review.workspace.is_some() {
            let profile = if mode == Save::Quick {
                &settings.quick
            } else {
                &settings.manual
            };
            let info = review.info.unwrap();
            let context = NameContext::new((info.width, info.height));
            let directory = if mode == Save::Copy {
                let base = std::env::temp_dir()
                    .join("RitsukageCapture")
                    .join("Clipboard");
                std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
                let dir = tempfile::Builder::new()
                    .prefix("Screenshot-Recording-")
                    .tempdir_in(base)
                    .map_err(|e| e.to_string())?;
                let path = dir.path().to_owned();
                clipboard = Some(dir);
                path
            } else {
                profile.directory(folder, &context)?
            };
            (directory, profile.file_name(&context, ext)?)
        } else {
            let stem = review
                .path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy();
            (folder.to_owned(), tr!(editor_edited_filename, stem, ext))
        };
        let name = if hdr_png {
            format!("{}.hdr.png", name.trim_end_matches(".png"))
        } else {
            name
        };
        let paths = if mode == Save::As {
            let Some(selected) = rfd::FileDialog::new()
                .set_directory(&directory)
                .set_file_name(name)
                .add_filter(ext.to_uppercase(), &[ext])
                .save_file()
            else {
                return Ok(None);
            };
            let path = selected.with_extension(ext);
            overwrite = path == selected && path != review.path;
            let files = outputs(path, paired, video);
            if paired && files[1].exists() && !(overwrite && files[0].is_file()) {
                return Err(tr!(review_hdr_file_exists, files[1].display()));
            }
            files
        } else if review.workspace.is_none() {
            outputs(
                crate::unique_output_path(folder, "clip", if hdr_png { "hdr.png" } else { ext }),
                paired,
                video,
            )
        } else if mode == Save::Quick {
            overwrite = settings.quick.conflict == Conflict::Overwrite;
            quick_paths(directory.join(name), paired, video, settings.quick.conflict)?
        } else {
            outputs(directory.join(name), paired, video)
        };
        let folder = paths[0].parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        Ok(Some(Self {
            paths,
            clipboard,
            overwrite,
        }))
    }

    pub(super) fn encode(
        self,
        mut render: impl FnMut(usize, usize, &Path) -> Result<(), String>,
    ) -> Result<Self, String> {
        let count = self.paths.len();
        if count == 1 && !self.overwrite {
            render(0, count, &self.paths[0])?;
            return Ok(self);
        }
        let mut stage =
            tempfile::tempdir_in(self.paths[0].parent().unwrap()).map_err(|e| e.to_string())?;
        let mut staged = Vec::new();
        for (i, path) in self.paths.iter().enumerate() {
            let output = stage.path().join(path.file_name().unwrap());
            render(i, count, &output)?;
            staged.push(output);
        }
        // A pair is only published after both encoders have finished. Keep a
        // same-volume backup of replaced files until both moves succeed.
        let mut backups = Vec::new();
        let mut published = 0;
        let result = (|| -> std::io::Result<()> {
            for (index, path) in self.paths.iter().enumerate() {
                if self.overwrite && path.is_file() {
                    let backup = stage.path().join(format!("previous-{index}"));
                    std::fs::rename(path, &backup)?;
                    backups.push((path, backup));
                }
                tempfile::TempPath::try_from_path(&staged[index])?
                    .persist_noclobber(path)
                    .map_err(|e| e.error)?;
                published += 1;
            }
            Ok(())
        })();
        if let Err(e) = result {
            for path in &self.paths[..published] {
                let _ = std::fs::remove_file(path);
            }
            for (path, backup) in backups {
                if std::fs::rename(&backup, path).is_err() {
                    stage.disable_cleanup(true);
                    return Err(tr!(
                        review_restore_failed_with_backups,
                        stage.path().display()
                    ));
                }
            }
            return Err(e.to_string());
        }
        Ok(self)
    }

    pub(super) fn publish(
        self,
        ui: &egui::Ui,
        mode: Save,
        editable: bool,
    ) -> Result<super::Published, String> {
        let paths = self.paths.iter().map(PathBuf::as_path).collect::<Vec<_>>();
        if let Some(folder) = self.clipboard {
            selection::copy_recording(&paths)?;
            let _ = folder.keep();
            let cleanup = CleanupRules {
                enabled: true,
                days: Some(7),
                ..Default::default()
            };
            for path in paths {
                let _ = cleanup.track(path, "clipboard-images");
            }
            return Ok(super::Published::Copied);
        }
        if editable {
            selection::recordings_saved(ui.ctx(), &paths, mode == Save::Quick);
        } else if mode == Save::Copy {
            if let Err(error) = selection::copy_recording(&paths) {
                return Ok(super::Published::Saved(self.paths, Some(error)));
            }
        }
        Ok(super::Published::Saved(self.paths, None))
    }
}
