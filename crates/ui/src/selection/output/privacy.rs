use super::*;

pub(super) fn detect(image: &RgbaImage, language: &str) -> Result<Vec<RecognitionItem>, String> {
    let text = recognize(image, false, language);
    let mut codes = recognize(image, true, language).unwrap_or_default();
    if codes.is_empty() {
        return text;
    }
    // Code payloads need not be retained. Their bounding boxes are sufficient.
    for code in &mut codes {
        code.text.clear();
    }
    codes.extend(text.unwrap_or_default());
    Ok(codes)
}

pub(super) struct Candidates(Vec<(Rect, bool)>);

impl Candidates {
    pub(super) fn new(items: Vec<RecognitionItem>, area: Rect, auto: bool) -> Self {
        let (codes, words): (Vec<_>, Vec<_>) = items.into_iter().partition(|i| i.text.is_empty());
        let text = lines(words).into_iter().map(|(text, rect)| {
            let sensitive = text.contains('@')
                || text.chars().filter(char::is_ascii_digit).take(7).count() == 7;
            (rect, sensitive)
        });
        let shapes = codes.into_iter().map(|item| {
            let [x, y, w, h] = item.bounds;
            (Rect::from_min_size(pos2(x, y), vec2(w, h)), true)
        });
        Self(
            shapes
                .chain(text)
                .filter_map(|(r, sensitive)| {
                    let absolute = r.expand(3.).translate(area.min.to_vec2()).intersect(area);
                    absolute
                        .is_positive()
                        .then_some((absolute, auto && sensitive))
                })
                .collect(),
        )
    }
    pub(super) fn show(
        &mut self,
        ctx: &Context,
        map: RectTransform,
        area: Rect,
    ) -> Option<Vec<Rect>> {
        let mut cancel =
            ctx.input(|i| i.key_pressed(egui::Key::Escape) || i.pointer.secondary_clicked());
        let mut apply = ctx.input(|i| i.key_pressed(egui::Key::Enter));
        let total = self.0.len();
        let count = self.0.iter().filter(|(_, selected)| *selected).count();
        let frame = map.transform_rect(area);
        let viewport = ctx.content_rect();
        let y = if viewport.bottom() - frame.bottom() > 62. {
            frame.bottom() + 8.
        } else if frame.top() - viewport.top() > 62. {
            frame.top() - 56.
        } else {
            frame.bottom() - 56.
        };
        let panel = egui::Area::new(egui::Id::unique("privacy-controls"))
            .order(egui::Order::Tooltip)
            .movable(false)
            .pivot(Align2::CENTER_TOP)
            .fixed_pos(pos2(frame.center().x, y))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let mut all = total > 0 && count == total;
                        if ui
                            .checkbox(&mut all, tr!(capture_selection_count, count, total))
                            .changed()
                        {
                            for (_, s) in &mut self.0 {
                                *s = all;
                            }
                        }
                        apply |= ui
                            .add_enabled(count != 0, egui::Button::new(tr!(apply_masks)))
                            .clicked();
                        cancel |= ui.button(tr!(cancel)).clicked();
                    });
                });
            })
            .response
            .rect;
        if cancel {
            return Some(vec![]);
        }
        if apply && count != 0 {
            return Some(self.0.iter().filter_map(|(r, s)| s.then_some(*r)).collect());
        }
        let cursor = ctx
            .pointer_hover_pos()
            .filter(|p| !panel.contains(*p))
            .map(|p| map.inverse().transform_pos(p));
        let hit = cursor.and_then(|p| {
            self.0
                .iter()
                .enumerate()
                .filter(|(_, (r, _))| r.contains(p))
                .min_by(|(_, (a, _)), (_, (b, _))| a.area().total_cmp(&b.area()))
                .map(|(i, _)| i)
        });
        if let Some(i) = hit {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            if ctx.input(|i| i.pointer.primary_clicked()) {
                self.0[i].1 = !self.0[i].1;
            }
        }
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("privacy-hitboxes"),
        ));
        for (index, (rect, selected)) in self.0.iter().enumerate() {
            let color = if *selected {
                Color32::from_rgb(240, 100, 55)
            } else {
                Color32::from_rgb(38, 155, 255)
            };
            let border = if hit == Some(index) { 2. } else { 1. };
            let fill = if *selected {
                Color32::from_black_alpha(238)
            } else {
                color.gamma_multiply(0.08)
            };
            painter.rect(
                map.transform_rect(*rect),
                2.,
                fill,
                (border, color),
                StrokeKind::Inside,
            );
        }
        None
    }
}

impl Selection {
    pub(super) fn apply_masks(&mut self, rects: Vec<Rect>) {
        let mut undo = Vec::with_capacity(rects.len());
        let width = self.styles[Tool::Mosaic].width;
        for rect in rects {
            undo.push(Change::Add(self.marks.len()));
            self.marks.push(Mark {
                tool: Tool::Mosaic,
                points: vec![rect.min, rect.max],
                width,
                ..self.mark(rect.min)
            });
        }
        self.hide_marks = false;
        self.undo.push(Change::Batch(undo));
        self.redo.clear();
        self.overlay.clear();
    }
}
