use egui::{vec2, Color32, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui};

#[derive(Clone, Copy, Hash, PartialEq, Eq, Debug)]
pub(super) enum Glyph {
    Sidebar,
    Panel,
    New,
    Open,
    Folder,
    File,
    Save,
    SaveAs,
    More,
    Check,
    Run,
    Debug,
    Pause,
    Step,
    Stop,
    Cancel,
    Breakpoint,
    Close,
    Clear,
    Refresh,
    Search,
    Down,
    Right,
    Prev,
    Next,
    Problem,
}

pub(super) fn draw(ui: &Ui, center: Pos2, glyph: Glyph, color: Color32) {
    let p = ui.painter();
    let xy = |x: f32, y: f32| center + vec2(x - 9., y - 9.);
    let line = Stroke::new(1.4, color);
    let path = |points: &[(f32, f32)]| {
        p.line(points.iter().map(|&(x, y)| xy(x, y)).collect(), line);
    };
    let rect = |x, y, w, h| {
        p.rect_stroke(
            Rect::from_min_size(xy(x, y), vec2(w, h)),
            1.5,
            line,
            StrokeKind::Middle,
        );
    };
    let play = |x| {
        p.add(Shape::convex_polygon(
            vec![xy(x, 3.), xy(x + 10., 9.), xy(x, 15.)],
            color,
            Stroke::NONE,
        ));
    };
    match glyph {
        Glyph::Sidebar | Glyph::Panel => {
            rect(2., 2.5, 14., 13.);
            if glyph == Glyph::Sidebar {
                path(&[(6.5, 3.), (6.5, 15.)])
            } else {
                path(&[(2., 11.), (16., 11.)])
            }
        }
        Glyph::File => {
            path(&[(5., 4.), (1., 9.), (5., 14.)]);
            path(&[(11., 2.), (7., 16.)]);
            path(&[(13., 4.), (17., 9.), (13., 14.)]);
        }
        Glyph::New => {
            path(&[
                (9., 16.),
                (3., 16.),
                (3., 2.),
                (10., 2.),
                (15., 7.),
                (15., 9.),
            ]);
            path(&[(10., 2.), (10., 7.), (15., 7.)]);
            path(&[(10., 13.), (16., 13.)]);
            path(&[(13., 10.), (13., 16.)]);
        }
        Glyph::Open | Glyph::Folder => {
            path(&[
                (2., 15.),
                (2., 3.),
                (7., 3.),
                (9., 5.),
                (15., 5.),
                (15., 8.),
            ]);
            if glyph == Glyph::Open {
                path(&[(2., 15.), (5., 8.), (17., 8.), (14., 15.), (2., 15.)]);
            } else {
                path(&[(2., 15.), (15., 15.), (15., 8.)]);
                rect(5., 8., 4., 4.);
            }
        }
        Glyph::Save => {
            path(&[
                (2.5, 2.),
                (12., 2.),
                (15.5, 5.5),
                (15.5, 16.),
                (2.5, 16.),
                (2.5, 2.),
            ]);
            path(&[(6., 2.), (6., 7.), (11., 7.), (11., 2.)]);
            rect(5.5, 10.5, 7., 5.);
        }
        Glyph::SaveAs => {
            path(&[
                (6., 16.),
                (2., 16.),
                (2., 2.),
                (12., 2.),
                (16., 6.),
                (16., 7.),
            ]);
            path(&[(6., 2.), (6., 7.), (11., 7.), (11., 2.)]);
            path(&[
                (8., 16.),
                (8.5, 13.),
                (14.5, 7.),
                (17., 9.5),
                (11., 15.5),
                (8., 16.),
            ]);
        }
        Glyph::More => {
            for x in [3., 9., 15.] {
                p.circle_filled(xy(x, 9.), 1.3, color);
            }
        }
        Glyph::Check => path(&[(2., 9.), (7., 14.), (16., 4.)]),
        Glyph::Run => play(5.),
        Glyph::Debug => {
            rect(4.5, 6., 9., 10.);
            path(&[(6.5, 6.), (6.5, 3.), (11.5, 3.), (11.5, 6.)]);
            path(&[(9., 10.), (9., 16.)]);
            for y in [7., 11., 14.] {
                path(&[(1.5, y), (4., y)]);
                path(&[(14., y), (16.5, y)]);
            }
        }
        Glyph::Pause => {
            for x in [6., 12.] {
                p.line_segment([xy(x, 3.), xy(x, 15.)], Stroke::new(2.7, color));
            }
        }
        Glyph::Step => {
            play(2.);
            path(&[(14., 3.), (14., 15.)]);
        }
        Glyph::Stop => {
            p.rect_filled(Rect::from_min_max(xy(3., 3.), xy(15., 15.)), 2., color);
        }
        Glyph::Cancel | Glyph::Close | Glyph::Problem => {
            if glyph != Glyph::Close {
                p.circle_stroke(center, 7., line);
            }
            let w = if glyph == Glyph::Close { 4. } else { 2.6 };
            path(&[(9. - w, 9. - w), (9. + w, 9. + w)]);
            path(&[(9. - w, 9. + w), (9. + w, 9. - w)]);
        }
        Glyph::Breakpoint => {
            p.circle_stroke(center, 6., line);
        }
        Glyph::Clear => {
            path(&[(2., 5.), (16., 5.)]);
            path(&[(6., 2.), (12., 2.)]);
            path(&[(4., 6.), (5., 16.), (13., 16.), (14., 6.)]);
        }
        Glyph::Refresh => {
            let arc: Vec<_> = (0..19)
                .map(|i| {
                    let a = i as f32 * 0.29 + 0.37;
                    center + vec2(a.cos(), a.sin()) * 6.5
                })
                .collect();
            p.line(arc, line);
            path(&[(15., 2.), (15., 6.), (11., 6.)]);
        }
        Glyph::Search => {
            p.circle_stroke(xy(7.5, 7.5), 5., line);
            path(&[(11., 11.), (16., 16.)]);
        }
        Glyph::Down => path(&[(5., 7.), (9., 11.), (13., 7.)]),
        Glyph::Right => path(&[(7., 5.), (11., 9.), (7., 13.)]),
        Glyph::Prev => path(&[(11., 5.), (7., 9.), (11., 13.)]),
        Glyph::Next => path(&[(7., 5.), (11., 9.), (7., 13.)]),
    }
}

pub(super) fn tool(
    ui: &Ui,
    rect: Rect,
    glyph: Glyph,
    title: &str,
    active: bool,
    enabled: bool,
) -> Response {
    labeled_tool(ui, rect, glyph, title, "", active, enabled)
}

pub(super) fn labeled_tool(
    ui: &Ui,
    rect: Rect,
    glyph: Glyph,
    title: &str,
    label: &str,
    active: bool,
    enabled: bool,
) -> Response {
    let res = ui.interact(
        rect,
        ui.make_persistent_id(glyph),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    res.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, active, title));
    let accent = ui.visuals().hyperlink_color;
    let hover = enabled && (res.hovered() || res.has_focus());
    let primary = enabled && glyph == Glyph::Run;
    if primary {
        ui.painter().rect_filled(
            rect,
            4.,
            if hover {
                accent.gamma_multiply(0.86)
            } else {
                accent
            },
        );
    } else if hover || active {
        ui.painter().rect_filled(
            rect,
            4.,
            if hover {
                ui.visuals().widgets.hovered.weak_bg_fill
            } else {
                accent.gamma_multiply(0.10)
            },
        );
    }
    let ink = if !enabled {
        ui.visuals().text_color().gamma_multiply(0.32)
    } else if matches!(glyph, Glyph::Stop | Glyph::Breakpoint | Glyph::Cancel) {
        ui.visuals().error_fg_color
    } else if primary {
        if accent.intensity() > 0.6 {
            Color32::BLACK
        } else {
            Color32::WHITE
        }
    } else if hover || active {
        accent
    } else {
        ui.visuals().text_color()
    };
    if label.is_empty() {
        draw(ui, rect.center(), glyph, ink);
    } else {
        draw(ui, rect.left_center() + vec2(16., 0.), glyph, ink);
        ui.painter().text(
            rect.left_center() + vec2(30., 0.),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(13.),
            ink,
        );
    }
    let res = if enabled {
        res.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        res
    };
    res.on_hover_text(title)
}
