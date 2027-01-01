use super::*;

/// The other state of just the pointer footprint. Swapping makes repeated
/// toggles lossless even with an XOR cursor or a partially clipped hotspot.
pub(super) struct Patch {
    x: u32,
    y: u32,
    other: RgbaImage,
    #[cfg(windows)]
    linear: Vec<(usize, [u8; 6])>,
}

impl Patch {
    #[cfg(any(windows, target_os = "linux", test))]
    fn save(image: &RgbaImage, (x, y, width, height): (i32, i32, u32, u32)) -> Option<Self> {
        let right = (x + width as i32).min(image.width() as i32);
        let bottom = (y + height as i32).min(image.height() as i32);
        let (x, y) = (x.max(0), y.max(0));
        if x >= right || y >= bottom {
            return None;
        }
        let other = image::imageops::crop_imm(
            image,
            x as u32,
            y as u32,
            (right - x) as u32,
            (bottom - y) as u32,
        )
        .to_image();
        Some(Self {
            x: x as u32,
            y: y as u32,
            other,
            #[cfg(windows)]
            linear: Vec::new(),
        })
    }

    #[cfg(windows)]
    fn save_hdr(&mut self, source: &desktop::HdrImage, painted: &RgbaImage) {
        let table = tone_map::paint_table(source);
        for (x, y, previous) in self.other.enumerate_pixels() {
            let (x, y) = (x + self.x, y + self.y);
            let pixel = painted.get_pixel(x, y);
            if pixel != previous {
                let [r, g, b, _] = pixel.0;
                let [[a, b], [c, d], [e, f]] = [r, g, b].map(|v| table[v as usize]);
                let offset = (y as usize * source.width() as usize + x as usize) * 6;
                self.linear.push((offset, [a, b, c, d, e, f]));
            }
        }
    }

    #[cfg(windows)]
    fn swap_hdr(&mut self, image: &mut Option<desktop::HdrImage>) {
        if self.linear.is_empty() {
            return;
        }
        let Some(current) = image.take() else { return };
        let (w, h) = (current.width(), current.height());
        let (white, sdr) = (current.reference_white_nits(), current.sdr_white_nits());
        // HdrImage exposes the owned bytes. Move the allocation out and
        // back, touching only pixels changed by the cursor.
        let mut data = current.into_bytes();
        for (offset, alternate) in &mut self.linear {
            data[*offset..*offset + 6].swap_with_slice(alternate);
        }
        *image = Some(desktop::HdrImage::new(w, h, data, white).with_sdr_white(sdr));
    }

    fn swap(&mut self, image: &mut RgbaImage) {
        let stride = image.width() as usize * 4;
        let start = self.y as usize * stride + self.x as usize * 4;
        let row_bytes = self.other.width() as usize * 4;
        for (row, saved) in image.as_mut()[start..]
            .chunks_mut(stride)
            .zip(self.other.as_mut().chunks_exact_mut(row_bytes))
        {
            row[..row_bytes].swap_with_slice(saved);
        }
    }
}

pub(super) fn capture(
    target: Target,
    screen: bool,
    bounds: Rect,
    mode: Mode,
    settings: &ritsukage_settings_core::CaptureSettings,
) -> Result<(Snapshot, Option<Patch>), String> {
    #[cfg(any(windows, target_os = "linux"))]
    if screen && (cfg!(windows) || !Snapshot::use_hdr(mode, settings)) {
        let [x, y, w, h] = region(bounds);
        let size = (w as u32, h as u32);
        #[cfg(windows)]
        let frozen = ritsukage_input_core::Cursor::new().and_then(|mut cursor| {
            cursor.sample(false);
            cursor.snapshot((x, y), size)
        });
        #[cfg(target_os = "linux")]
        let frozen = desktop::freeze_cursor(x, y, size);
        let mut snapshot = Snapshot::capture(
            Target {
                cursor: false,
                ..target
            },
            mode,
            settings,
        )?;
        let image = &mut snapshot.preview;
        let mut patch = None;
        if let Some(cursor) = frozen {
            patch = Patch::save(image, cursor.bounds());
            if let Some(patch) = &mut patch {
                #[cfg(windows)]
                {
                    let dimensions = image.dimensions();
                    cursor.paint(image.as_mut(), dimensions, (1., 1.), 1.);
                    if let Some(hdr) = &snapshot.hdr {
                        patch.save_hdr(hdr, image);
                        if target.cursor {
                            patch.swap_hdr(&mut snapshot.hdr);
                        }
                    }
                }
                #[cfg(target_os = "linux")]
                cursor.paint(image.as_mut());
                if !target.cursor {
                    patch.swap(image);
                }
            }
        }
        return Ok((snapshot, patch));
    }
    #[cfg(target_os = "macos")]
    let _ = (screen, bounds);
    Ok((Snapshot::capture(target, mode, settings)?, None))
}

impl Selection {
    pub(super) fn remember_scroll_cursor(&self, ctx: &Context) {
        let mut pixels: Vec<crate::scroll::CursorPixel> = Vec::new();
        if let Some(patch) = self
            .cursor_patch
            .as_ref()
            .filter(|_| self.source.cursor && self.screen)
        {
            let [left, top, ..] = region(self.bounds);
            for (x, y, previous) in patch.other.enumerate_pixels() {
                let (x, y) = (x + patch.x, y + patch.y);
                let current = self.image.get_pixel(x, y);
                if previous == current {
                    continue;
                }
                #[cfg(windows)]
                let linear = self.hdr.as_ref().map_or([0; 6], |hdr| {
                    let at = (y as usize * hdr.width() as usize + x as usize) * 6;
                    hdr.as_bytes()[at..at + 6].try_into().unwrap()
                });
                #[cfg(not(windows))]
                let linear = [0; 6];
                pixels.push(([left + x as i32, top + y as i32], current.0, linear));
            }
        }
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("scroll-capture-cursor"), pixels));
    }

    pub(super) fn toggle_cursor(&mut self, action: &mut Option<Action>) {
        self.source.cursor = !self.source.cursor;
        self.capture.cursor_policy = u8::from(self.source.cursor);
        if !self.screen || cfg!(target_os = "macos") {
            *action = Some(Action::Refresh);
            return;
        }
        let Some(patch) = &mut self.cursor_patch else {
            return;
        };
        patch.swap(&mut self.image);
        #[cfg(windows)]
        patch.swap_hdr(&mut self.hdr);
        self.overlay.clear();
        let dirty = Rect::from_min_size(
            pos2(patch.x as f32, patch.y as f32),
            vec2(patch.other.width() as f32, patch.other.height() as f32),
        );
        for tile in &mut self.backdrop {
            let rect = tile.area.intersect(dirty);
            if !rect.is_positive() {
                continue;
            }
            let local = rect.min - tile.area.min;
            let [x, y, w, h] = region(rect);
            let patch =
                image::imageops::crop_imm(&self.image, x as u32, y as u32, w as u32, h as u32)
                    .to_image();
            tile.image.set_partial(
                [local.x as usize, local.y as usize],
                ColorImage::from_rgba_unmultiplied([w as usize, h as usize], patch.as_raw()),
                if self.capture.smooth_magnifier {
                    TextureOptions::LINEAR
                } else {
                    TextureOptions::NEAREST
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggling_cursor_updates_the_saved_policy_without_a_cursor_patch() {
        let mut selection = Selection::frozen(
            Target::default(),
            Mode::Screenshot,
            PathBuf::new(),
            RgbaImage::new(4, 4),
            Rect::from_min_size(Pos2::ZERO, vec2(4., 4.)),
            1.,
        );
        selection.screen = true;
        let mut saved = Default::default();
        selection.toggle_cursor(&mut None);
        assert!(selection.update_frame_settings(&mut saved));
        assert_eq!(saved.cursor_policy, 1);
        selection.toggle_cursor(&mut None);
        assert!(selection.update_frame_settings(&mut saved));
        assert_eq!(saved.cursor_policy, 0);
    }

    #[test]
    fn toggling_clipped_cursor_leaves_the_frozen_frame_intact() {
        let mut image = RgbaImage::from_fn(6, 4, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
        let original = image.clone();
        let mut patch = Patch::save(&image, (-2, 2, 5, 4)).unwrap();
        for y in 2..4 {
            for x in 0..3 {
                image.get_pixel_mut(x, y)[0] ^= 255;
            }
        }
        let visible = image.clone();
        patch.swap(&mut image);
        assert_eq!(image, original);
        patch.swap(&mut image);
        assert_eq!(image, visible);
    }

    #[cfg(windows)]
    #[test]
    fn toggling_cursor_restores_original_hdr_highlights() {
        let raw = 0x4800u16.to_le_bytes().repeat(6);
        let image = desktop::HdrImage::new(2, 1, raw.clone(), 80.).with_sdr_white(160.);
        let mut preview = tone_map::preview(&image, 0);
        let mut patch = Patch::save(&preview, (0, 0, 2, 1)).unwrap();
        preview.put_pixel(1, 0, image::Rgba([255, 0, 0, 255]));
        patch.save_hdr(&image, &preview);
        let mut frame = Some(image);
        patch.swap_hdr(&mut frame);
        assert_eq!(frame.as_ref().unwrap().pixel_f32(0, 0), [8.; 3]);
        assert_eq!(frame.as_ref().unwrap().pixel_f32(1, 0), [2., 0., 0.]);
        patch.swap_hdr(&mut frame);
        assert_eq!(frame.unwrap().into_bytes(), raw);
    }
}
