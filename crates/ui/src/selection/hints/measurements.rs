use super::*;

impl Selection {
    fn measurement_reference(&self, area: Rect, point: Pos2) -> (Rect, &'static str) {
        if let Some(window) = self.window_at(point) {
            #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
            if self.controls {
                if let Some(control) = self.control_at(window, point).or_else(|| {
                    self.ax
                        .pressed
                        .filter(|rect| snapping::contains_pixel(*rect, point))
                }) {
                    if control != area && control != window.area {
                        return (control, tr!(control));
                    }
                }
            }
            if window.area != area {
                return (window.area, tr!(window));
            }
        }
        (self.display(point), tr!(screen))
    }

    pub(in crate::selection) fn draw_measurements(
        &self,
        painter: &Painter,
        map: RectTransform,
        area: Rect,
        obstacles: &[Rect],
    ) {
        let pointer = self.hover.unwrap_or(area.center());
        let (reference, kind) = self.measurement_reference(area, pointer);
        let points = cfg!(target_os = "macos") && self.screen;
        let unit = if points { "pt" } else { "px" };
        let scale = if points {
            self.bounds.size() / self.clip.size()
        } else {
            Vec2::splat(1.)
        };
        let stroke = Stroke::new(1., Color32::WHITE);
        let mut labels = [Rect::NOTHING; 4];
        let mut count = 0;
        measurements(area, reference, pointer, |a, b, gap| {
            if a == b {
                return;
            }
            let length = ((b - a) * scale).length();
            let start = map.transform_pos(a);
            let end = map.transform_pos(b);
            let center = start.lerp(end, 0.5);
            let horizontal = (end.x - start.x).abs() >= (end.y - start.y).abs();
            let cap = if horizontal {
                vec2(0., 3.)
            } else {
                vec2(3., 0.)
            };
            painter.extend(egui::Shape::dashed_line(&[start, end], stroke, 2., 2.));
            for point in [start, end] {
                painter.line_segment([point - cap, point + cap], stroke);
            }
            let value = (length * 10.).round() / 10.;
            let text = if gap {
                format!("{kind} {value} {unit}")
            } else {
                format!("{value} {unit}")
            };
            let text = painter.layout(text, FontId::proportional(12.), Color32::WHITE, 220.);
            let mut zone = map.transform_rect(self.display(a.lerp(b, 0.5)));
            if !self.status.is_empty() || self.hide_marks {
                zone.max.y -= 44.;
            }
            let size = text.size() + vec2(8., 4.);
            if size.x > zone.width() || size.y > zone.height() {
                return;
            }
            for step in [0., -1., 1., -2., 2., -3., 3., -4., 4.] {
                for opposite in [false, true] {
                    let origin = center
                        + if horizontal {
                            vec2(
                                step * 36. - size.x * 0.5,
                                if opposite { 3. } else { -size.y - 3. },
                            )
                        } else {
                            vec2(
                                if opposite { -size.x - 5. } else { 5. },
                                step * 22. - size.y - 3.,
                            )
                        };
                    let rect = Rect::from_min_size(origin.clamp(zone.min, zone.max - size), size);
                    if obstacles
                        .iter()
                        .any(|other| rect.expand(4.).intersects(*other))
                        || labels[..count].iter().any(|other| rect.intersects(*other))
                    {
                        continue;
                    }
                    labels[count] = rect;
                    count += 1;
                    painter.rect(
                        rect,
                        3.,
                        Color32::from_rgba_unmultiplied(30, 32, 36, 250),
                        (1., Color32::from_rgb(104, 108, 116)),
                        StrokeKind::Inside,
                    );
                    painter.galley(rect.min + vec2(4., 2.), text, Color32::WHITE);
                    return;
                }
            }
        });
    }
}

fn measurements(
    area: Rect,
    reference: Rect,
    pointer: Pos2,
    mut line: impl FnMut(Pos2, Pos2, bool),
) {
    line(area.left_top(), area.right_top(), false);
    line(area.left_top(), area.left_bottom(), false);
    let center = area.center().floor();
    let right = pointer.x >= center.x;
    let bottom = pointer.y >= center.y;
    if reference.contains_rect(area) {
        if right {
            line(
                pos2(area.right(), center.y),
                pos2(reference.right(), center.y),
                true,
            );
        } else {
            line(
                pos2(reference.left(), center.y),
                pos2(area.left(), center.y),
                true,
            );
        }
        if bottom {
            line(
                pos2(center.x, area.bottom()),
                pos2(center.x, reference.bottom()),
                true,
            );
        } else {
            line(
                pos2(center.x, reference.top()),
                pos2(center.x, area.top()),
                true,
            );
        }
    } else if area.contains_rect(reference) {
        let near = reference.min - area.min;
        let far = area.max - reference.max;
        let middle = reference.center().floor();
        if near.x.min(far.x) <= near.y.min(far.y) {
            if far.x < near.x || far.x == near.x && right {
                line(
                    pos2(reference.right(), middle.y),
                    pos2(area.right(), middle.y),
                    true,
                );
            } else {
                line(
                    pos2(area.left(), middle.y),
                    pos2(reference.left(), middle.y),
                    true,
                );
            }
        } else if far.y < near.y || far.y == near.y && bottom {
            line(
                pos2(middle.x, reference.bottom()),
                pos2(middle.x, area.bottom()),
                true,
            );
        } else {
            line(
                pos2(middle.x, area.top()),
                pos2(middle.x, reference.top()),
                true,
            );
        }
    } else {
        let closest = area.clamp(reference.min);
        line(closest, reference.clamp(closest), true);
    }
}
