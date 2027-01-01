use super::*;

#[derive(Clone, Copy)]
enum Glyph {
    Atlas(usize),
    Table,
    Formula,
    WindowPin,
    Translate,
    CopyText,
    Print,
    Pdf,
}

pub(super) struct Command {
    pub(super) label: &'static str,
    shortcut: &'static str,
    action: Action,
    glyph: Glyph,
}

pub(super) fn command(index: usize) -> Command {
    use Glyph::*;
    let (label, shortcut, action, glyph) = match index {
        0 => (
            tr!(scrolling_capture),
            "scrollvertical",
            Action::Record(Mode::Scroll),
            Atlas(23),
        ),
        1 => (
            tr!(record_screen),
            "record",
            Action::Record(Mode::Video),
            Atlas(24),
        ),
        2 => (tr!(pin_image), "pin", Action::Pin, Atlas(29)),
        3 => (tr!(save_image), "save", Action::SaveAs, Atlas(30)),
        4 => (tr!(close), "cancel", Action::Cancel, Atlas(32)),
        5 => (tr!(copy_and_close), "copy", Action::Copy, Atlas(33)),
        6 => (tr!(extract_table), "recognizetable", Action::Table, Table),
        7 => (tr!(quick_save), "quicksave", Action::Save, Atlas(31)),
        8 => (
            tr!(read_formula),
            "recognizeformula",
            Action::Formula,
            Formula,
        ),
        9 => (tr!(window_pin), "windowpin", Action::WindowPin, WindowPin),
        10 => (
            tr!(extract_and_copy_text),
            "recognizetextandcopy",
            Action::CopyText,
            CopyText,
        ),
        11 => (
            tr!(screenshot_translate),
            "translate",
            Action::Translate,
            Translate,
        ),
        12 => (tr!(print), "print", Action::Print, Print),
        13 => (tr!(image_editor), "", Action::Edit, Atlas(28)),
        14 => (
            tr!(quick_recorder),
            "",
            Action::Record(Mode::Quick),
            Atlas(25),
        ),
        15 => (tr!(extract_text), "", Action::Ocr, Atlas(26)),
        16 => (tr!(scan_codes), "", Action::Codes, Atlas(27)),
        17 => (tr!(export_pdf), "", Action::Pdf, Pdf),
        _ => unreachable!(),
    };
    Command {
        label,
        shortcut,
        action,
        glyph,
    }
}

impl Command {
    pub(super) fn draw(&self, painter: &Painter, atlas: TextureId, icon: Rect, ink: Color32) {
        let stroke = Stroke::new(1.4, ink);
        let c = icon.center();
        match self.glyph {
            Glyph::Atlas(index) => {
                painter.image(atlas, icon, uv(index), ink);
            }
            Glyph::WindowPin => {
                let window = icon.shrink2(vec2(0., 2.));
                painter.rect_stroke(window, 2., stroke, StrokeKind::Inside);
                painter.hline(window.x_range(), window.top() + 3., (1.2, ink));
                painter.image(atlas, icon.shrink(3.).translate(vec2(1., 2.)), uv(29), ink);
            }
            Glyph::CopyText => {
                painter.image(
                    atlas,
                    icon.shrink(1.).translate(-Vec2::splat(1.)),
                    uv(26),
                    ink,
                );
                let corner = Rect::from_min_max(c + Vec2::splat(1.), icon.max);
                painter.rect_stroke(corner, 1., stroke, StrokeKind::Inside);
            }
            Glyph::Table => {
                let table = icon.shrink2(vec2(0., 1.));
                painter.rect_stroke(table, 1., stroke, StrokeKind::Inside);
                painter.vline(c.x, table.y_range(), stroke);
                for t in [1. / 3., 2. / 3.] {
                    painter.hline(table.x_range(), table.top() + t * table.height(), stroke);
                }
            }
            Glyph::Print => {
                let body = icon.shrink2(vec2(0., icon.height() * 0.24));
                let paper = icon.shrink2(vec2(icon.width() * 0.2, 0.));
                painter.rect_stroke(body, 2., stroke, StrokeKind::Inside);
                for (a, b) in [(body.top(), paper.top()), (body.bottom(), paper.bottom())] {
                    painter.add(egui::Shape::line(
                        vec![
                            pos2(paper.left(), a),
                            pos2(paper.left(), b),
                            pos2(paper.right(), b),
                            pos2(paper.right(), a),
                        ],
                        stroke,
                    ));
                }
                painter.circle_filled(body.right_center() - vec2(3., 0.), 0.8, ink);
            }
            Glyph::Formula | Glyph::Translate | Glyph::Pdf => {
                let (text, factor) = match self.glyph {
                    Glyph::Formula => ("fx", 0.86),
                    Glyph::Pdf => ("PDF", 0.51),
                    _ => ("A文", 0.63),
                };
                painter.text(
                    c,
                    Align2::CENTER_CENTER,
                    text,
                    FontId::proportional(icon.width() * factor),
                    ink,
                );
            }
        }
    }

    pub(super) fn button(
        &self,
        ui: &Ui,
        palette: &Palette,
        rect: Rect,
        selection: &mut Selection,
        result: &mut Option<Action>,
        more: bool,
    ) {
        let enabled = match self.action {
            Action::Record(_) => !selection.outline.complete() && selection.history_image.is_none(),
            Action::WindowPin => selection.can_pin_window(),
            _ => true,
        };
        let label = match self.action {
            Action::Record(_) if !enabled && selection.history_image.is_some() => {
                tr!(capture_history_recording_unavailable).to_owned()
            }
            Action::Record(_) if !enabled => tr!(select_a_rectangle_first).to_owned(),
            _ => shortcut_tip(self.label, self.shortcut),
        };
        let hit = palette.hit(ui, rect, &label, false, enabled);
        let ink = if !enabled {
            palette.ink.gamma_multiply(0.38)
        } else if hit.hovered() {
            palette.accent
        } else {
            palette.ink
        };
        self.draw(
            ui.painter(),
            palette.icons,
            rect.shrink(if more { 5. } else { 6. }),
            ink,
        );
        if hit.clicked() {
            if matches!(self.action, Action::Pdf) {
                selection.pdf = Some(Default::default());
            } else {
                *result = Some(self.action);
            }
            if more {
                ui.close();
            }
        }
    }
}
