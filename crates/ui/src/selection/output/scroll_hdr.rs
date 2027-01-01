use super::*;
use crate::scroll::rows::{output_size, rows, sample, write_sdr};
use ritsukage_capture_core::ScrollCapture;
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy)]
pub(crate) struct Color {
    pub(crate) tone: u8,
    pub(crate) both: bool,
    white: [f32; 2],
    translucent: bool,
}

fn id() -> egui::Id {
    egui::Id::unique("scroll-capture-color")
}

// The selection toolbar can override the global color mode for this shot.
pub(super) fn select(ctx: &Context, mode: u8, tone: u8) {
    let color = (mode != 0).then_some(Color {
        tone,
        both: mode == 2,
        white: [0.; 2],
        translucent: false,
    });
    ctx.data_mut(|d| d.insert_temp(id(), color));
}

pub(crate) fn take(ctx: &Context) -> Option<Color> {
    ctx.data_mut(|d| d.remove_temp::<Option<Color>>(id()))
        .flatten()
}

fn dimensions(capture: &ScrollCapture) -> (u32, u32) {
    (capture.width() as u32, capture.height() as u32)
}

impl Color {
    pub(crate) fn update(
        &mut self,
        image: &desktop::HdrImage,
        translucent: bool,
        first: bool,
    ) -> Result<(), String> {
        let white = [image.reference_white_nits(), image.sdr_white_nits()];
        if !first && self.white != white {
            return Err(tr!(capture_hdr_white_level_changed).into());
        }
        self.white = white;
        self.translucent = translucent || (!first && self.translucent);
        Ok(())
    }

    fn shot<'a>(self, ctx: &'a Context, dir: &'a Path, capture: &ScrollCapture) -> Shot<'a> {
        Shot {
            both: self.both,
            tone_map: self.tone,
            ..Shot::scrolling(ctx, dir, dimensions(capture))
        }
    }

    pub(crate) fn dialog(
        self,
        ctx: &Context,
        dir: &Path,
        capture: &ScrollCapture,
        file_only: bool,
    ) -> Result<SaveDialog, String> {
        SaveDialog::new(&self.shot(ctx, dir, capture), true, false, file_only)
    }

    fn frame(self, capture: &ScrollCapture) -> Result<hdr::Frame<'static>, String> {
        let mut raw = Vec::with_capacity(capture.width() * capture.height() * 6);
        capture
            .visit_hdr_rows(|row| {
                raw.extend_from_slice(row);
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        let (w, h) = dimensions(capture);
        let image = desktop::HdrImage::new(w, h, raw, self.white[0]).with_sdr_white(self.white[1]);
        let alpha = self.translucent.then(|| {
            (0..capture.height())
                .flat_map(|y| (0..capture.width()).map(move |x| capture.alpha_at(x, y)))
                .collect()
        });
        Ok(hdr::Frame {
            image: Cow::Owned(image),
            alpha,
        })
    }

    pub(crate) fn pin_or_copy(
        self,
        ctx: &Context,
        dir: &Path,
        capture: &ScrollCapture,
        copy: bool,
    ) -> Result<crate::selection::HdrPin, String> {
        let shot = self.shot(ctx, dir, capture);
        let frame = self.frame(capture)?;
        if copy {
            shot.copy_hdr(&frame)?;
        }
        shot.automatic_hdr(&frame, triggers::SCROLLING);
        Ok(crate::selection::HdrPin {
            image: frame.image.into_owned(),
            alpha: frame.alpha,
            tone: self.tone,
            both: self.both,
        })
    }

    pub(crate) fn backup_on_edit(
        self,
        ctx: &Context,
        dir: &Path,
        capture: &ScrollCapture,
    ) -> Result<(), String> {
        let shot = self.shot(ctx, dir, capture);
        if shot.wants(triggers::SCROLLING) {
            shot.automatic_hdr(&self.frame(capture)?, triggers::SCROLLING);
        }
        Ok(())
    }

    pub(crate) fn save(
        self,
        ctx: &Context,
        dir: &Path,
        capture: &ScrollCapture,
        selected: Option<(&Path, bool)>,
        file_only: bool,
    ) -> Result<Save, String> {
        let shot = self.shot(ctx, dir, capture);
        let profile = if selected.is_some() {
            &shot.settings.manual
        } else {
            &shot.settings.quick
        };
        let exr = selected.is_some_and(|(path, _)| {
            path.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exr"))
        });
        if !file_only && (exr || shot.settings.after_save == AfterSave::CopyImage) {
            let frame = self.frame(capture)?;
            let path = shot.hdr(&frame, profile, selected, false)?;
            shot.automatic_hdr(&frame, triggers::SCROLLING);
            return Ok(Save::Complete(path));
        }
        let destination = |profile: &SaveProfile,
                           selected: Option<(&Path, bool)>|
         -> Result<Destination, String> {
            let size = output_size(shot.name.size, profile, shot.save_scale())?;
            let path = match selected {
                Some((path, _)) => path.to_owned(),
                None => profile.path(dir, &shot.name_for(size), "png")?,
            };
            Ok(Destination {
                path,
                size,
                policy: profile.conflict,
            })
        };
        Ok(Save::Stream(Plan {
            primary: destination(profile, selected)?,
            backup: shot
                .wants(triggers::SCROLLING)
                .then(|| destination(&shot.settings.automatic, None)),
            color: self,
        }))
    }
}

pub(crate) enum Save {
    Complete(PathBuf),
    Stream(Plan),
}

struct Destination {
    path: PathBuf,
    size: (u32, u32),
    policy: Conflict,
}

pub(crate) struct Plan {
    primary: Destination,
    backup: Option<Result<Destination, String>>,
    color: Color,
}

enum Files {
    Single(tempfile::NamedTempFile, PathBuf, Conflict),
    Pair(hdr::Pair),
}

pub(crate) struct Staged {
    primary: Files,
    backup: Option<Result<Files, String>>,
    color: Color,
}

impl Plan {
    pub(crate) fn stage(
        self,
        capture: &ScrollCapture,
        cancelled: &AtomicBool,
    ) -> Result<Staged, String> {
        let size = self.primary.size;
        let primary = self.primary.stage(self.color, capture, cancelled, None)?;
        // A differently sized backup reads the original cached rows. Matching
        // dimensions can reuse both encodes, still off the UI thread.
        let backup = self.backup.map(|result| {
            let destination = result?;
            let reuse = (destination.size == size).then_some(&primary);
            destination.stage(self.color, capture, cancelled, reuse)
        });
        Ok(Staged {
            primary,
            backup,
            color: self.color,
        })
    }
}

impl Destination {
    fn stage(
        self,
        color: Color,
        capture: &ScrollCapture,
        cancelled: &AtomicBool,
        reuse: Option<&Files>,
    ) -> Result<Files, String> {
        let encode = |out: &mut std::fs::File| {
            let mut mask = color.translucent.then(|| vec![0; self.size.0 as usize]);
            ritsukage_recording::write_hdr_png_rows(self.size, color.white[0], out, |send| {
                rows::<6>(capture, self.size, cancelled, &mut |row, y| {
                    if let Some(mask) = &mut mask {
                        for (x, alpha) in mask.iter_mut().enumerate() {
                            let at = sample(x as u32, capture.width() as u32, self.size.0);
                            *alpha = capture.alpha_at(at as usize, y as usize);
                        }
                    }
                    send(row, mask.as_deref())
                })
            })
            .map_err(|e| e.to_string())
        };
        let copy = |src: &tempfile::NamedTempFile, dest: &mut tempfile::NamedTempFile| {
            src.reopen()
                .and_then(|mut file| std::io::copy(&mut file, dest.as_file_mut()))
                .map(|_| ())
                .map_err(|e| e.to_string())
        };
        if color.both {
            let mut pair = hdr::Pair::new(&self.path, self.policy)?;
            if let Some(Files::Pair(source)) = reuse {
                copy(&source.hdr_file, &mut pair.hdr_file)?;
                copy(&source.sdr_file, &mut pair.sdr_file)?;
            } else {
                encode(pair.hdr_file.as_file_mut())?;
                write_sdr(self.size, capture, pair.sdr_file.as_file_mut(), cancelled)
                    .map_err(|e| e.to_string())?;
            }
            Ok(Files::Pair(pair))
        } else {
            let directory = self
                .path
                .parent()
                .ok_or(tr!(selection_invalid_output_location))?;
            std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
            let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string())?;
            if let Some(Files::Single(source, ..)) = reuse {
                copy(source, &mut file)?;
            } else {
                encode(file.as_file_mut())?;
            }
            Ok(Files::Single(file, self.path, self.policy))
        }
    }
}

impl Files {
    fn publish(
        self,
        shot: &Shot<'_>,
        profile: &SaveProfile,
        automatic: bool,
    ) -> Result<PathBuf, String> {
        let path = match self {
            Files::Pair(pair) => pair.publish()?,
            Files::Single(file, path, policy) => {
                let path = profile.resolve_conflict(path)?;
                if policy == Conflict::Overwrite {
                    file.persist(&path)
                } else {
                    file.persist_noclobber(&path)
                }
                .map_err(|e| e.to_string())?;
                path
            }
        };
        let sdr = path.with_extension("").with_extension("sdr.png");
        let paths = [sdr.as_path(), path.as_path()];
        let paths = if shot.both { &paths[..] } else { &paths[1..] };
        shot.saved_paths(paths, profile, automatic, || {
            file_action(paths, AfterSave::CopyFile)
        });
        Ok(path)
    }
}

impl Staged {
    pub(crate) fn publish(
        self,
        ctx: &Context,
        dir: &Path,
        capture: &ScrollCapture,
        quick: bool,
    ) -> Result<PathBuf, String> {
        let shot = self.color.shot(ctx, dir, capture);
        let profile = if quick {
            &shot.settings.quick
        } else {
            &shot.settings.manual
        };
        let path = self.primary.publish(&shot, profile, false)?;
        if !quick {
            shot.remember(&path);
        }
        if let Some(backup) = self.backup {
            if let Err(error) =
                backup.and_then(|files| files.publish(&shot, &shot.settings.automatic, true))
            {
                post_error(ctx, error);
            }
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_pair_preserves_highlights_and_uses_the_same_crop_and_size() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut settings = StorageSettings::default();
        settings.quick.notify = false;
        settings.quick.name = "scroll".into();
        settings.quick.output_size.mode = SizeMode::Percent;
        settings.quick.output_size.percent = 50.;
        settings.auto_enabled = true;
        settings.triggers = triggers::SCROLLING;
        settings.automatic.name = "scroll".into();
        storage_frame(&ctx, &mut settings, &mut String::new(), false);
        select(&ctx, 2, 0);
        let mut color = take(&ctx).unwrap();
        let mut capture = ScrollCapture::new(16, 16, Default::default()).unwrap();
        for y in [0, 8] {
            let raw = (y..y + 16)
                .flat_map(|row| {
                    half::f16::from_f32(row as f32 / 4.)
                        .to_le_bytes()
                        .repeat(16 * 3)
                })
                .collect();
            let image = desktop::HdrImage::new(16, 16, raw, 80.);
            color.update(&image, true, y == 0).unwrap();
            let mut preview = tone_map::preview(&image, 0);
            for (x, row, pixel) in preview.enumerate_pixels_mut() {
                pixel[3] = (x + row + y as u32) as u8;
            }
            capture
                .append_sample(&preview, Some(image.as_bytes()), Some(y))
                .unwrap();
        }
        let Save::Stream(plan) = color.save(&ctx, dir.path(), &capture, None, false).unwrap()
        else {
            panic!("Expected a streaming save");
        };
        let mut staged = plan.stage(&capture, &AtomicBool::new(false)).unwrap();
        // Publish directly to the test directory, without registering the
        // temporary backup in the user's automatic cleanup manifest.
        let Files::Pair(backup) = staged.backup.take().unwrap().unwrap() else {
            panic!("Expected a paired backup");
        };
        let path = staged.publish(&ctx, dir.path(), &capture, true).unwrap();
        assert_eq!(path, dir.path().join("scroll.hdr.png"));
        let original = backup.publish().unwrap();
        assert_eq!(original, dir.path().join("scroll (1).hdr.png"));
        assert_eq!(image::image_dimensions(original).unwrap(), (16, 24));
        let file = std::io::BufReader::new(std::fs::File::open(&path).unwrap());
        let mut decoder = png::Decoder::new(file).read_info().unwrap();
        let info = decoder.info();
        assert_eq!((info.width, info.height), (8, 12));
        assert_eq!(info.bit_depth, png::BitDepth::Sixteen);
        assert_eq!(
            info.coding_independent_code_points
                .unwrap()
                .transfer_function,
            16
        );
        let mut raw = vec![0; 8 * 12 * 8];
        decoder.next_frame(&mut raw).unwrap();
        let codes = raw
            .chunks_exact(8 * 8)
            .map(|row| u16::from_be_bytes([row[0], row[1]]))
            .collect::<Vec<_>>();
        assert!(codes.windows(2).all(|pair| pair[0] < pair[1]));
        let sdr = image::open(dir.path().join("scroll.sdr.png"))
            .unwrap()
            .into_rgba8();
        let frame = color.frame(&capture).unwrap();
        let (scaled, alpha) = hdr::resize_hdr(&frame.image, frame.alpha.as_deref(), (8, 12));
        let mut expected = tone_map::preview(&scaled, color.tone);
        for ((pixel, rgba), a) in expected
            .pixels_mut()
            .zip(raw.chunks_exact(8))
            .zip(alpha.unwrap())
        {
            pixel[3] = a;
            assert_eq!(&rgba[6..], &[a, a]);
        }
        assert_eq!(sdr, expected);
    }
}
