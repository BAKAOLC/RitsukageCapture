use super::*;

pub(in crate::selection) struct Pending {
    original: Outline,
    bounds: Rect,
    pub(super) subtract: bool,
}

impl Outline {
    pub(in crate::selection) fn begin_edit(&mut self, bounds: Rect, subtract: bool) {
        let original = std::mem::take(self);
        self.form = original.form;
        self.pending = Some(Box::new(Pending {
            original,
            bounds,
            subtract,
        }));
    }

    pub(in crate::selection) fn editing_area(&self) -> Option<Rect> {
        self.pending.as_ref().map(|edit| edit.bounds)
    }

    pub(in crate::selection) fn cancel_edit(&mut self) -> Option<Rect> {
        let pending = self.pending.take()?;
        *self = pending.original;
        Some(pending.bounds)
    }

    pub(super) fn commit_edit(&mut self, addition: Rect, radius: u32) -> Option<Rect> {
        let Pending {
            mut original,
            bounds,
            subtract,
        } = *self.pending.take()?;
        // Commit against the displayed bounds. Keeping the old source coordinates
        // here would jump back to the original location after a move or resize.
        if let Some(source) = original.source.filter(|&s| s != bounds) {
            let map = RectTransform::from_to(source, bounds);
            for p in original
                .path
                .iter_mut()
                .chain(original.edits.iter_mut().flat_map(|(_, path)| path))
            {
                *p = map.transform_pos(*p);
            }
            for (_, area) in &mut original.windows {
                *area = map.transform_rect(*area);
            }
        }
        let selected = if self.form == Form::Windows {
            for window in self.windows.drain(..) {
                if subtract {
                    original.windows.retain(|w| w.0 != window.0);
                } else if !original.windows.iter().any(|w| w.0 == window.0) {
                    original.windows.push(window);
                }
            }
            original
                .windows
                .iter()
                .map(|&(_, r)| r)
                .fold(Rect::NOTHING, Rect::union)
                .round()
        } else if subtract && !addition.intersects(bounds) {
            bounds
        } else {
            original
                .edits
                .push((subtract, std::mem::take(&mut self.path)));
            if subtract {
                original.trimmed_bounds(bounds, radius)
            } else {
                bounds.union(addition)
            }
        };
        if !selected.is_positive() {
            self.reset();
            return None;
        }
        original.source = Some(selected);
        *self = original;
        Some(selected)
    }

    pub(in crate::selection) fn trimmed_bounds(&self, bounds: Rect, radius: u32) -> Rect {
        let local = Rect::from_min_size(Pos2::ZERO, bounds.size());
        let mask = self.coverage(RectTransform::from_to(bounds, local), radius as f32);
        let mut result = Rect::NOTHING;
        for (y, row) in mask.data().chunks_exact(mask.width() as usize).enumerate() {
            if let Some(x) = row.iter().position(|&a| a != 0) {
                let right = row.iter().rposition(|&a| a != 0).unwrap() + 1;
                result.extend_with(pos2(x as f32, y as f32));
                result.extend_with(pos2(right as f32, (y + 1) as f32));
            }
        }
        result.translate(bounds.min.to_vec2())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f32, y: f32, w: f32) -> Vec<Pos2> {
        vec![
            pos2(x, y),
            pos2(x + w, y),
            pos2(x + w, y + w),
            pos2(x, y + w),
        ]
    }

    #[test]
    fn moving_then_adding_subtracting_and_cancelling_preserves_the_mask() {
        let mut outline = Outline {
            form: Form::Freehand,
            source: Some(Rect::from_min_size(Pos2::ZERO, Vec2::splat(10.))),
            path: square(0., 0., 10.),
            ..Default::default()
        };
        let moved = Rect::from_min_size(pos2(30., 20.), Vec2::splat(20.));
        outline.begin_edit(moved, false);
        outline.path = square(60., 20., 20.);
        let bounds = outline
            .commit_edit(Rect::from_points(&outline.path), 0)
            .unwrap();
        assert_eq!(bounds, Rect::from_min_size(moved.min, vec2(50., 20.)));
        outline.begin_edit(bounds, true);
        outline.path = square(35., 25., 10.);
        assert_eq!(
            outline.commit_edit(Rect::from_points(&outline.path), 0),
            Some(bounds)
        );
        outline.begin_edit(bounds, false);
        outline.path = square(0., 0., 90.);
        assert_eq!(outline.cancel_edit(), Some(bounds));
        assert!(!outline.drawing());
        let mut image = RgbaImage::from_pixel(50, 20, image::Rgba([255; 4]));
        outline.mask(&mut image, false, 0.);
        assert_eq!(image.get_pixel(1, 1)[3], 255);
        assert_eq!(image.get_pixel(10, 10).0, [0; 4]);
        assert_eq!(image.get_pixel(25, 10).0, [0; 4]);
        assert_eq!(image.get_pixel(40, 10)[3], 255);
        outline.begin_edit(bounds, true);
        outline.path = square(60., 20., 20.);
        assert_eq!(
            outline.commit_edit(Rect::from_points(&outline.path), 0),
            Some(moved)
        );
    }
}
