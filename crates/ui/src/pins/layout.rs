use super::{Pin, Pins};
use egui::{pos2, vec2, Context, Pos2, Rect};

pub(super) fn actions() -> [(&'static str, &'static str); 8] {
    [
        ("builtin.pinned.selection-aligntop", tr!(pin_align_top)),
        ("builtin.pinned.selection-alignmiddle", tr!(align_middle)),
        (
            "builtin.pinned.selection-alignbottom",
            tr!(pin_align_bottom),
        ),
        ("builtin.pinned.selection-alignleft", tr!(align_left)),
        ("builtin.pinned.selection-alignright", tr!(align_right)),
        (
            "builtin.pinned.selection-distributehorizontal",
            tr!(pin_distribute_horizontally),
        ),
        (
            "builtin.pinned.selection-distributevertical",
            tr!(pin_distribute_vertically),
        ),
        ("builtin.pinned.selection-compact", tr!(compact_layout)),
    ]
}

fn spacing(rects: &[Rect], axis: usize) -> (Vec<usize>, f32) {
    let mut order = (0..rects.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| {
        rects[a].min[axis]
            .total_cmp(&rects[b].min[axis])
            .then_with(|| rects[a].min[1 - axis].total_cmp(&rects[b].min[1 - axis]))
    });
    let length = rects[order[order.len() - 1]].max[axis] - rects[order[0]].min[axis];
    let used = rects.iter().map(|rect| rect.size()[axis]).sum::<f32>();
    (order, (length - used) / (rects.len() - 1) as f32)
}

fn arrange(
    rects: &[Rect],
    reference: usize,
    screen: Rect,
    action: &str,
) -> Result<Vec<Pos2>, String> {
    let anchor = rects[reference];
    let bounds = rects.iter().copied().reduce(Rect::union).unwrap();
    let mut points = rects.iter().map(|rect| rect.min).collect::<Vec<_>>();
    match action {
        "distributehorizontal" | "distributevertical" => {
            if rects.len() < 3 {
                return Err(tr!(select_at_least_three_pins).into());
            }
            let axis = usize::from(action.ends_with("vertical"));
            let (order, gap) = spacing(rects, axis);
            if gap < 0.
                && rfd::MessageDialog::new()
                    .set_title(tr!(distribute_pins))
                    .set_description(tr!(pin_confirm_distribution_overlap))
                    .set_buttons(rfd::MessageButtons::OkCancel)
                    .show()
                    != rfd::MessageDialogResult::Ok
            {
                return Ok(points);
            }
            let mut next = rects[order[0]].max[axis] + gap;
            for &index in &order[1..order.len() - 1] {
                points[index][axis] = next.round();
                next += rects[index].size()[axis] + gap;
            }
        }
        "compacthorizontal" | "compactvertical" => {
            let axis = usize::from(action.ends_with("vertical"));
            let mut cursor = bounds.min;
            for (point, rect) in points.iter_mut().zip(rects) {
                *point = cursor;
                cursor[axis] += rect.size()[axis];
            }
        }
        "compact" => {
            let mut order = (0..rects.len()).collect::<Vec<_>>();
            order.sort_by(|&a, &b| rects[b].height().total_cmp(&rects[a].height()));
            let mut cursor = Pos2::ZERO;
            let mut size = egui::Vec2::ZERO;
            let mut row_height = 0.;
            for index in order {
                let rect = rects[index];
                if cursor.x + rect.width() > screen.width() {
                    cursor.x = 0.;
                    cursor.y += row_height;
                    row_height = 0.;
                }
                row_height = f32::max(row_height, rect.height());
                points[index] = cursor;
                cursor.x += rect.width();
                size = size.max(vec2(cursor.x, cursor.y + row_height));
            }
            if size.x > screen.width() || size.y > screen.height() {
                return Err(tr!(not_enough_screen_space).into());
            }
            let offset = bounds.min.clamp(screen.min, screen.max - size).to_vec2();
            for point in &mut points {
                *point += offset;
            }
        }
        _ => {
            for (point, rect) in points.iter_mut().zip(rects) {
                match action {
                    "alignleft" => point.x = anchor.left(),
                    "aligncenter" => point.x = (bounds.center().x - rect.width() * 0.5).round(),
                    "alignright" => point.x = anchor.right() - rect.width(),
                    "aligntop" => point.y = anchor.top(),
                    "alignmiddle" => point.y = (anchor.center().y - rect.height() * 0.5).round(),
                    "alignbottom" => point.y = anchor.bottom() - rect.height(),
                    _ => unreachable!(),
                }
            }
        }
    }
    Ok(points)
}

impl Pins {
    pub(super) fn apply_selection(
        &mut self,
        ctx: &Context,
        id: u64,
        command: &str,
    ) -> Result<(), String> {
        let Some(source) = self.active.iter().find(|pin| pin.id == id && pin.selected) else {
            return Ok(());
        };
        let action = command.trim_start_matches("builtin.pinned.selection-");
        if self.active.iter().filter(|pin| pin.selected).count() < 2 {
            return Err(tr!(select_at_least_two_pins).into());
        }
        if action == "save" {
            return self.save_selection(ctx, id);
        }
        let Some(reference) = source.pixel_rect() else {
            return Ok(());
        };
        let monitors = ritsukage_desktop::monitor_details().map_err(|e| e.to_string())?;
        let screen_for = |rect: Rect| {
            monitors
                .iter()
                .map(|m| {
                    Rect::from_min_size(
                        pos2(m.x as f32, m.y as f32),
                        vec2(m.width as f32, m.height as f32),
                    )
                })
                .filter(|monitor| monitor.intersects(rect))
                .max_by(|a, b| {
                    a.intersect(rect)
                        .area()
                        .total_cmp(&b.intersect(rect).area())
                })
        };
        let Some(screen) = screen_for(reference) else {
            return Ok(());
        };
        let (items, rects): (Vec<_>, Vec<_>) = self
            .active
            .iter_mut()
            .filter(|pin| pin.selected && pin.visible)
            .filter_map(|pin| {
                let rect = Pin::pixel_rect(pin)?;
                (screen_for(rect) == Some(screen)).then_some((pin, rect))
            })
            .unzip();
        let Some(index) = items.iter().position(|p| p.id == id) else {
            return Ok(());
        };
        if items.len() < 2 {
            return Err(tr!(pin_select_two_on_same_screen).into());
        }
        let positions = arrange(&rects, index, screen, action)?;
        for ((pin, rect), point) in items.into_iter().zip(rects).zip(positions) {
            pin.arrange_by_pixels(ctx, point - rect.min);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alignment_uses_the_active_pin_and_distribution_preserves_outer_positions() {
        let rects = [
            Rect::from_min_size(pos2(100., 40.), vec2(15., 50.)),
            Rect::from_min_size(pos2(20., 12.), vec2(35., 25.)),
            Rect::from_min_size(pos2(70., 15.), vec2(10., 15.)),
        ];
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(300., 180.));
        let right = arrange(&rects, 1, screen, "alignright").unwrap();
        assert_eq!(right, [pos2(40., 40.), pos2(20., 12.), pos2(45., 15.)]);
        let distributed = arrange(&rects, 2, screen, "distributehorizontal").unwrap();
        assert_eq!(distributed, [rects[0].min, rects[1].min, pos2(73., 15.)]);
    }
}
