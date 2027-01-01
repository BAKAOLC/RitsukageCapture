use super::*;

#[derive(Clone)]
pub(crate) struct HdrPin {
    pub image: desktop::HdrImage,
    pub alpha: Option<Vec<u8>>,
    pub tone: u8,
    pub both: bool,
}

impl Shot<'_> {
    pub(super) fn automatic_hdr(&self, frame: &Frame<'_>, trigger: u8) {
        if self.wants(trigger) {
            if let Err(error) = self.hdr(frame, &self.settings.automatic, None, true) {
                post_error(self.ctx, error);
            }
        }
    }
}

impl HdrPin {
    fn shot<'a>(&self, ctx: &'a Context, directory: &'a Path, scale: f32) -> Shot<'a> {
        let mut shot = Shot::new(
            ctx,
            directory,
            (self.image.width(), self.image.height()),
            scale,
        );
        shot.tone_map = self.tone;
        shot.both = self.both;
        shot
    }

    fn frame(&self) -> Frame<'_> {
        Frame {
            image: Cow::Borrowed(&self.image),
            alpha: self.alpha.clone(),
        }
    }

    pub(crate) fn preview(&self) -> RgbaImage {
        let mut image = tone_map::preview(&self.image, self.tone);
        if let Some(alpha) = &self.alpha {
            for (p, &a) in image.pixels_mut().zip(alpha) {
                p[3] = a;
            }
        }
        image
    }

    pub(crate) fn copy(&self, ctx: &Context, directory: &Path) -> Result<(), String> {
        let shot = self.shot(ctx, directory, ctx.pixels_per_point() / ctx.zoom_factor());
        let frame = self.frame();
        shot.copy_hdr(&frame)?;
        shot.automatic_hdr(&frame, triggers::COPY);
        Ok(())
    }

    pub(crate) fn quick_save(&self, ctx: &Context, directory: &Path) -> Result<PathBuf, String> {
        self.save(
            ctx,
            directory,
            ctx.pixels_per_point() / ctx.zoom_factor(),
            None,
        )
    }

    pub(super) fn save(
        &self,
        ctx: &Context,
        directory: &Path,
        scale: f32,
        selected: Option<(&Path, bool)>,
    ) -> Result<PathBuf, String> {
        let shot = self.shot(ctx, directory, scale);
        let profile = if selected.is_some() {
            &shot.settings.manual
        } else {
            &shot.settings.quick
        };
        let frame = self.frame();
        let path = shot.hdr(&frame, profile, selected, false)?;
        shot.automatic_hdr(&frame, triggers::SAVE);
        Ok(path)
    }

    pub(crate) fn save_as(
        self: &Arc<Self>,
        ctx: &Context,
        directory: &Path,
    ) -> Result<Option<PathBuf>, String> {
        let scale = ctx.pixels_per_point() / ctx.zoom_factor();
        let shot = self.shot(ctx, directory, scale);
        let pending = save_dialog::PinSave {
            dialog: SaveDialog::new(&shot, true, false, false)?,
            image: save_dialog::PinPixels::Hdr(self.clone()),
            directory: directory.to_owned(),
            scale,
        };
        ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Option<save_dialog::PinSave>>(egui::Id::unique(
                "pin-save-dialog",
            ))
            .get_or_insert(pending);
        });
        ctx.request_repaint_of(ViewportId::ROOT);
        Ok(None)
    }
}

pub(super) struct Frame<'a> {
    pub(super) image: Cow<'a, desktop::HdrImage>,
    pub(super) alpha: Option<Vec<u8>>,
}

impl Frame<'_> {
    pub(super) fn preview(&self, tone: u8) -> RgbaImage {
        let mut preview = tone_map::preview(&self.image, tone);
        if let Some(alpha) = &self.alpha {
            for (p, &a) in preview.pixels_mut().zip(alpha) {
                p[3] = a;
            }
        }
        preview
    }

    pub(super) fn pair(&self, base: &Path, policy: Conflict, tone: u8) -> Result<PathBuf, String> {
        let mut pair = Pair::new(base, policy)?;
        ritsukage_recording::write_hdr_png(
            &self.image,
            self.alpha.as_deref(),
            pair.hdr_file.as_file_mut(),
        )
        .map_err(|e| e.to_string())?;
        self.preview(tone)
            .write_to(pair.sdr_file.as_file_mut(), ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        pair.publish()
    }
}

// Both normal screenshots and large, streamed scrolling captures complete
// both encodes before either file is published.
pub(super) struct Pair {
    pub(super) sdr_file: tempfile::NamedTempFile,
    pub(super) hdr_file: tempfile::NamedTempFile,
    base: PathBuf,
    policy: Conflict,
}

impl Pair {
    pub(super) fn new(base: &Path, policy: Conflict) -> Result<Self, String> {
        let directory = base
            .parent()
            .ok_or(tr!(selection_invalid_output_location))?;
        std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
        if policy == Conflict::Fail {
            for path in [
                base.with_extension("sdr.png"),
                base.with_extension("hdr.png"),
            ] {
                if path.exists() {
                    return Err(tr!(output_file_exists, path.display()));
                }
            }
        }
        let stage = || tempfile::NamedTempFile::new_in(directory).map_err(|e| e.to_string());
        Ok(Self {
            sdr_file: stage()?,
            hdr_file: stage()?,
            base: base.to_owned(),
            policy,
        })
    }

    pub(super) fn publish(self) -> Result<PathBuf, String> {
        let Self {
            sdr_file,
            hdr_file,
            base,
            policy,
        } = self;
        // The main output and automatic backup can share a naming template.
        // Resolve their common suffix when publishing each staged pair.
        let stem = base.file_stem().unwrap_or_default().to_string_lossy();
        let (sdr, hdr) = (0..)
            .find_map(|i| {
                let suffix = if i == 0 {
                    String::new()
                } else {
                    format!(" ({i})")
                };
                let sdr = base.with_file_name(format!("{stem}{suffix}.sdr.png"));
                let hdr = base.with_file_name(format!("{stem}{suffix}.hdr.png"));
                (policy != Conflict::Rename || (!sdr.exists() && !hdr.exists()))
                    .then_some((sdr, hdr))
            })
            .unwrap();
        let overwrite = policy == Conflict::Overwrite;
        // A failed second publish restores the original first file, even in overwrite mode.
        let previous = if overwrite && sdr.exists() {
            let backup = tempfile::NamedTempFile::new_in(sdr.parent().unwrap())
                .map_err(|e| e.to_string())?;
            std::fs::copy(&sdr, backup.path()).map_err(|e| e.to_string())?;
            Some(backup)
        } else {
            None
        };
        let publish = |temp: tempfile::NamedTempFile, path: &Path| {
            if overwrite {
                temp.persist(path)
            } else {
                temp.persist_noclobber(path)
            }
            .map(|_| ())
            .map_err(|e| e.to_string())
        };
        publish(sdr_file, &sdr)?;
        if let Err(error) = publish(hdr_file, &hdr) {
            if let Some(backup) = previous {
                if let Err(e) = backup.persist(&sdr) {
                    let backup = e.file.into_temp_path().keep().map_err(|e| e.to_string())?;
                    return Err(tr!(capture_save_failed_backup_path, backup.display()));
                }
            } else {
                let _ = std::fs::remove_file(&sdr);
            }
            return Err(error);
        }
        Ok(hdr)
    }
}

pub(crate) fn resize_hdr(
    image: &desktop::HdrImage,
    alpha: Option<&[u8]>,
    size: (u32, u32),
) -> (desktop::HdrImage, Option<Vec<u8>>) {
    let count = size.0 as usize * size.1 as usize;
    let mut bytes = Vec::with_capacity(count * 6);
    let mut mask = alpha.map(|_| Vec::with_capacity(count));
    let source = |i: u32, from: u32, to: u32| {
        ((u64::from(i) * 2 + 1) * u64::from(from) / (u64::from(to) * 2)) as usize
    };
    for y in 0..size.1 {
        let row = source(y, image.height(), size.1) * image.width() as usize;
        for x in 0..size.0 {
            let at = row + source(x, image.width(), size.0);
            bytes.extend_from_slice(&image.as_bytes()[at * 6..at * 6 + 6]);
            if let (Some(a), Some(mask)) = (alpha, &mut mask) {
                mask.push(a[at]);
            }
        }
    }
    let resized = desktop::HdrImage::new(size.0, size.1, bytes, image.reference_white_nits())
        .with_sdr_white(image.sdr_white_nits());
    (resized, mask)
}

impl Selection {
    pub(super) fn remember_hdr_output(
        &self,
        ctx: &Context,
        area: Rect,
        source: &desktop::HdrImage,
        frame: Frame<'_>,
    ) {
        if self.needs_raw_history() {
            // Release the padded output before allocating another frame.
            drop(frame);
            if let Ok(raw) = self.compose_hdr(ctx, area, source, false) {
                self.remember_hdr(ctx, raw.image, raw.alpha);
            }
        } else {
            self.remember_hdr(ctx, frame.image, frame.alpha);
        }
    }

    pub(super) fn hdr_frame<'a>(
        &self,
        ctx: &Context,
        area: Rect,
        hdr: &'a desktop::HdrImage,
    ) -> Result<Frame<'a>, String> {
        self.compose_hdr(ctx, area, hdr, true)
    }

    fn compose_hdr<'a>(
        &self,
        ctx: &Context,
        area: Rect,
        hdr: &'a desktop::HdrImage,
        decorated: bool,
    ) -> Result<Frame<'a>, String> {
        let [x, y, w, h] = region(area).map(|v| v as u32);
        let marks = if self.hide_marks {
            &[][..]
        } else {
            self.marks.as_slice()
        };
        let unchanged = marks.is_empty()
            && !self.outline.complete()
            && (!decorated || (!self.decoration_enabled && self.corner_radius() == 0.))
            && self.history_image.is_none();
        if unchanged {
            let image = if area == self.clip {
                Cow::Borrowed(hdr)
            } else {
                Cow::Owned(hdr.crop(x, y, w, h).ok_or(tr!(invalid_hdr_selection))?)
            };
            let mut alpha = None;
            if self.source.window.is_some() {
                let stride = self.image.width() as usize;
                let pixels = self.image.as_raw().as_chunks::<4>().0;
                let count = w as usize * h as usize;
                for row in 0..h {
                    let start = (y + row) as usize * stride + x as usize;
                    let line = &pixels[start..start + w as usize];
                    if alpha.is_none() && line.iter().all(|p| p[3] == 255) {
                        continue;
                    }
                    let mask = alpha.get_or_insert_with(|| {
                        let mut mask = Vec::with_capacity(count);
                        mask.resize(row as usize * w as usize, 255);
                        mask
                    });
                    mask.extend(line.iter().map(|p| p[3]));
                }
            }
            return Ok(Frame { image, alpha });
        }

        let paint = ink::paint_coverage(ctx, &self.image, area, marks);
        let output = self.render(ctx, area, false);
        let output = if decorated {
            self.decorate(output)
        } else {
            output
        };
        let (width, height) = output.dimensions();
        let pad = (width - w) / 2;
        let source_width = hdr.width() as usize;
        let source = hdr.as_bytes().as_chunks::<6>().0;
        let table = tone_map::paint_table(hdr);
        let mut bytes = Vec::with_capacity(width as usize * height as usize * 6);
        let mut alpha = Vec::with_capacity(width as usize * height as usize);
        let mut transparent = false;
        // Tone mapping clips highlights. Even identical white preview pixels
        // in a redaction must lose the underlying HDR data.
        let protected: Vec<_> = marks
            .iter()
            .filter(|mark| {
                !mark.pixel_brush()
                    && matches!(
                        mark.tool,
                        Tool::Mosaic | Tool::Blur | Tool::SmartErase | Tool::Magnify
                    )
            })
            .map(|mark| Rect::from_points(&mark.points).round().intersect(area))
            .collect();
        let mut replace = vec![false; w as usize];
        for row in 0..height {
            let source_y = row.wrapping_sub(pad);
            let inside = source_y < h;
            if inside && !protected.is_empty() {
                replace.fill(false);
                let py = (y + source_y) as f32;
                for rect in &protected {
                    if rect.is_positive() && py >= rect.top() && py < rect.bottom() {
                        replace
                            [(rect.left() as u32 - x) as usize..(rect.right() as u32 - x) as usize]
                            .fill(true);
                    }
                }
            }
            for col in 0..width {
                let [r, g, b, a] = output.get_pixel(col, row).0;
                transparent |= a < 255;
                alpha.push(a);
                let source_x = col.wrapping_sub(pad);
                if a == 0 {
                    bytes.extend_from_slice(&[0; 6]);
                    continue;
                }
                if inside
                    && source_x < w
                    && !replace[source_x as usize]
                    && !paint.as_ref().is_some_and(|mask| {
                        mask[(source_y as usize * w as usize) + source_x as usize]
                    })
                {
                    let pos = (x + source_x, y + source_y);
                    let original = self.image.get_pixel(pos.0, pos.1);
                    if original.0[..3] == [r, g, b] {
                        bytes.extend_from_slice(
                            &source[pos.1 as usize * source_width + pos.0 as usize],
                        );
                        continue;
                    }
                }
                for c in [r, g, b] {
                    bytes.extend_from_slice(&table[c as usize]);
                }
            }
        }
        let image = desktop::HdrImage::new(width, height, bytes, hdr.reference_white_nits())
            .with_sdr_white(hdr.sdr_white_nits());
        Ok(Frame {
            image: Cow::Owned(image),
            alpha: transparent.then_some(alpha),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_window_crop_preserves_its_transparent_edge() {
        let hdr = desktop::HdrImage::new(4, 2, 0x4400u16.to_le_bytes().repeat(24), 80.);
        let mut preview = hdr.to_sdr();
        preview.get_pixel_mut(1, 1)[3] = 96;
        preview.get_pixel_mut(2, 1)[3] = 0;
        let mut selection = Selection::frozen(
            Target {
                window: Some(1),
                ..Default::default()
            },
            Mode::Hdr,
            PathBuf::new(),
            preview,
            Rect::from_min_size(Pos2::ZERO, vec2(4., 2.)),
            1.,
        );
        selection.capture.frame_round_enabled = false;
        let area = Rect::from_min_size(pos2(1., 0.), vec2(2., 2.));
        let frame = selection
            .hdr_frame(&Context::default(), area, &hdr)
            .unwrap();
        assert_eq!(frame.image.pixel_f32(0, 1), [4.; 3]);
        assert_eq!(frame.alpha.unwrap(), [255, 255, 96, 0]);
    }

    #[test]
    fn paired_files_share_one_collision_suffix() {
        let folder = tempfile::tempdir().unwrap();
        let frame = Frame {
            image: Cow::Owned(desktop::HdrImage::new(2, 1, vec![0; 12], 80.)),
            alpha: Some(vec![255, 13]),
        };
        let base = folder.path().join("test.png");
        std::fs::write(base.with_extension("sdr.png"), b"prior").unwrap();
        let path = frame.pair(&base, Conflict::Rename, 0).unwrap();
        assert_eq!(path, folder.path().join("test (1).hdr.png"));
        let sdr = image::open(folder.path().join("test (1).sdr.png"))
            .unwrap()
            .to_rgba8();
        assert_eq!(sdr.get_pixel(1, 0)[3], 13);
        assert_eq!(
            std::fs::read(base.with_extension("sdr.png")).unwrap(),
            b"prior"
        );
    }
    #[test]
    fn masked_highlights_never_keep_the_original_values() {
        let raw = [0x4400u16, 0x4800, 0x4400]
            .into_iter()
            .flat_map(|v| v.to_le_bytes().repeat(3))
            .collect();
        let hdr = desktop::HdrImage::new(3, 1, raw, 80.).with_sdr_white(160.);
        let clip = Rect::from_min_size(Pos2::ZERO, vec2(3., 1.));
        let mut selection = Selection::frozen(
            Target::default(),
            Mode::Hdr,
            PathBuf::new(),
            hdr.to_sdr(),
            clip,
            1.,
        );
        selection.marks.push(Mark {
            options: ink::MarkOptions::from(&selection.annotation),
            tool: Tool::Mosaic,
            points: vec![Pos2::ZERO, pos2(2., 1.)],
            width: 4.,
            color: Color32::WHITE,
            fill: false,
            text: String::new(),
        });
        let frame = selection
            .hdr_frame(&Context::default(), clip, &hdr)
            .unwrap();
        assert_eq!(frame.image.pixel_f32(0, 0), [2.; 3]);
        assert_eq!(frame.image.pixel_f32(1, 0), [2.; 3]);
        assert_eq!(frame.image.pixel_f32(2, 0), [4.; 3]);

        let brush = &mut selection.marks[0];
        brush.options.effect.brush = true;
        brush.options.effect.thickness = 2.;
        brush.points = vec![pos2(1., 0.5)];
        let frame = selection
            .hdr_frame(&Context::default(), clip, &hdr)
            .unwrap();
        assert_eq!(frame.image.pixel_f32(0, 0), [2.; 3]);
        assert_eq!(frame.image.pixel_f32(1, 0), [2.; 3]);
        assert_eq!(frame.image.pixel_f32(2, 0), [4.; 3]);
    }
}
