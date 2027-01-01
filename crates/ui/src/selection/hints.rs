use super::*;
mod measurements;
use crate::input_runtime::{current_gesture, BINDINGS};

impl Selection {
    pub(super) fn shortcut_hints(
        &self,
        painter: &Painter,
        mut zone: Rect,
        pointer: Pos2,
        selection: Option<Rect>,
        obstacles: &[Rect],
    ) -> Rect {
        let full = self.capture.selection_hints == 0 && zone.width() >= 520.;
        let text = Color32::from_rgb(204, 207, 212);
        let mut rows = Vec::with_capacity(9);
        let mut key_width = 0_f32;
        let mut label_width = 0_f32;
        let mut add = |id: &str, label: &str| {
            let Some(binding) = BINDINGS.iter().find(|b| b.id == id) else {
                return;
            };
            let Some(mut key) = current_gesture(binding) else {
                return;
            };
            if id == "builtin.selection.move.left.0" && matches!(key.as_str(), "Left" | "ArrowLeft")
            {
                key = "↑↓←→".into();
            }
            let key = painter.layout_no_wrap(key, FontId::proportional(11.), Color32::BLACK);
            let label = painter.layout_no_wrap(label.into(), FontId::proportional(12.), text);
            key_width = key_width.max(key.size().x.ceil() + 10.);
            label_width = label_width.max(label.size().x.ceil());
            rows.push((key, label));
        };
        if self.selected.is_some() || !full && selection.is_some() {
            if self.is_screenshot() {
                add("builtin.selection.copy.0", tr!(copy));
                if full {
                    add("builtin.selection.save.0", tr!(save_as));
                }
            } else {
                add("builtin.selection.confirm.0", tr!(confirm_button));
            }
            if full && self.tool == Tool::Move {
                add("builtin.selection.move.left.0", tr!(move_selection));
            }
        } else if full && self.screen && !self.windows.is_empty() {
            add(
                "builtin.selection.togglecontrols.0",
                if cfg!(any(windows, target_os = "macos", target_os = "linux")) {
                    tr!(capture_windows_and_controls)
                } else {
                    tr!(detect_windows)
                },
            );
        }
        if full {
            if self.history_image.is_none()
                && !desktop::portal_session()
                && (cfg!(windows) || !Snapshot::use_hdr(self.mode, &self.capture))
            {
                add("builtin.selection.togglecursor.0", tr!(include_cursor));
            }
            if self.selected.is_some() {
                add("builtin.selection.clear.0", tr!(clear_selection));
            } else {
                add("builtin.selection.cyclesnapping.0", tr!(cycle_snapping));
            }
        }
        add("builtin.selection.cancel.0", tr!(back_or_exit));
        add("builtin.selection.cyclehints.0", tr!(cycle_hints));
        add("builtin.selection.copycolor.0", tr!(copy_color));
        add(
            "builtin.selection.cyclecolorformat.0",
            tr!(cycle_color_format),
        );
        if !self.status.is_empty() || self.hide_marks {
            zone.max.y -= 44.;
        }
        let size = vec2(key_width + 32. + label_width, 13. + rows.len() as f32 * 29.);
        if rows.is_empty() || size.x + 16. > zone.width() || size.y + 40. > zone.height() {
            return Rect::NOTHING;
        }
        let mut best = None;
        let mut covered = f32::INFINITY;
        for x in [
            zone.left() + 8.,
            zone.center().x - size.x / 2.,
            zone.right() - 8. - size.x,
        ] {
            for y in [zone.bottom() - 20. - size.y, zone.top() + 20.] {
                let r = Rect::from_min_size(pos2(x, y), size);
                if r.expand(18.).contains(pointer)
                    || obstacles
                        .iter()
                        .any(|other| r.expand(4.).intersects(*other))
                    || selection.is_some_and(|s| {
                        Grip::handles(s)
                            .iter()
                            .any(|(_, pt)| r.expand(10.).contains(*pt))
                    })
                {
                    continue;
                }
                let overlap = selection.map_or(0., |s| r.intersect(s).area());
                if overlap < covered {
                    covered = overlap;
                    best = Some(r);
                }
            }
        }
        let Some(frame) = best else {
            return Rect::NOTHING;
        };
        painter.rect(
            frame,
            6.,
            Color32::from_rgba_unmultiplied(30, 32, 36, 250),
            (1., Color32::from_rgb(104, 108, 116)),
            StrokeKind::Inside,
        );
        let mut at = frame.min + vec2(10. + key_width, 10.);
        for (key, label) in rows {
            let width = key.size().x.ceil() + 10.;
            let rect = Rect::from_min_size(at - vec2(width, 0.), vec2(width, 22.));
            painter.rect_filled(rect, 3., Color32::WHITE);
            painter.galley(rect.center() - key.size() * 0.5, key, Color32::BLACK);
            painter.galley(at + vec2(12., 11. - label.size().y * 0.5), label, text);
            at.y += 29.;
        }
        frame
    }
}
