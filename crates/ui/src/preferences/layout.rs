use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub(super) enum Page {
    #[default]
    General,
    Appearance,
    Screenshot,
    Annotation,
    Pins,
    Storage,
    Actions,
    Input,
    Mouse,
    GlobalMouse,
    Transfer,
    About,
}

impl Page {
    const ALL: [Self; 12] = [
        Self::General,
        Self::Appearance,
        Self::Screenshot,
        Self::Annotation,
        Self::Pins,
        Self::Storage,
        Self::Actions,
        Self::Input,
        Self::Mouse,
        Self::GlobalMouse,
        Self::Transfer,
        Self::About,
    ];
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::General => tr!(general),
            Self::Appearance => tr!(appearance),
            Self::Screenshot => tr!(screenshots),
            Self::Annotation => tr!(annotations),
            Self::Pins => tr!(pins),
            Self::Storage => tr!(save),
            Self::Actions => tr!(actions),
            Self::Input => tr!(built_in_shortcuts),
            Self::Mouse => tr!(mouse_actions),
            Self::GlobalMouse => tr!(global_mouse),
            Self::Transfer => tr!(settings_import_export),
            Self::About => tr!(about),
        }
    }

    fn navigation(self, ui: &mut Ui, selected: bool) -> bool {
        let color = if selected {
            ui.visuals().hyperlink_color
        } else {
            ui.visuals().text_color()
        };
        let width = ui.available_width();
        let title = ui.painter().layout(
            self.title().to_owned(),
            FontId::proportional(13.),
            color,
            (width - 46.).max(1.),
        );
        let height = (title.size().y + 12.).max(32.);
        let (bounds, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, selected, self.title())
        });
        let active = response.hovered() || response.has_focus();
        let painter = ui.painter();
        if selected || active {
            let fill = if active {
                ui.visuals().widgets.hovered.weak_bg_fill
            } else {
                ui.visuals().panel_fill
            };
            let stroke = if selected {
                Stroke::new(1., color)
            } else {
                Stroke::NONE
            };
            painter.rect(bounds, 4., fill, stroke, StrokeKind::Inside);
        }
        self.icon(painter, bounds.left_center() + vec2(19., 0.), color);
        let text = bounds.left_center() + vec2(36., -title.size().y * 0.5);
        painter.galley(text, title, color);
        response.clicked()
    }

    fn icon(self, painter: &egui::Painter, center: egui::Pos2, color: Color32) {
        let stroke = Stroke::new(1.3, color);
        let p = |x: f32, y: f32| center + vec2(x, y);
        let line = |points: &[(f32, f32)]| {
            painter.add(egui::Shape::line(
                points.iter().map(|&(x, y)| p(x, y)).collect(),
                stroke,
            ));
        };
        let rect = |x: f32, y: f32, w: f32, h: f32| {
            painter.rect_stroke(
                Rect::from_min_size(p(x, y), vec2(w, h)),
                1.5,
                stroke,
                StrokeKind::Middle,
            );
        };
        match self {
            Self::General => {
                let mut gear = Vec::with_capacity(32);
                for i in 0..8 {
                    for (offset, radius) in [(-0.2, 5.7), (-0.15, 7.3), (0.15, 7.3), (0.2, 5.7)] {
                        let angle = i as f32 * std::f32::consts::FRAC_PI_4 + offset;
                        gear.push(center + egui::Vec2::angled(angle) * radius);
                    }
                }
                painter.add(egui::Shape::closed_line(gear, stroke));
                painter.circle_stroke(center, 2.5, stroke);
            }
            Self::Appearance => {
                painter.add(egui::Shape::closed_line(
                    [
                        (-6., -4.),
                        (-3., -7.),
                        (2., -7.),
                        (6., -4.),
                        (7., 0.),
                        (6., 4.),
                        (3., 6.),
                        (0., 5.),
                        (0., 2.),
                        (-2., 2.),
                        (-4., 4.),
                        (-6., 3.),
                        (-7., 0.),
                    ]
                    .map(|(x, y)| p(x, y))
                    .to_vec(),
                    stroke,
                ));
                for (x, y) in [(-4., -1.), (-2., -4.), (2., -4.), (4., -1.)] {
                    painter.circle_filled(p(x, y), 1., color);
                }
            }
            Self::Screenshot => {
                for a in [-1., 1.] {
                    for b in [-1., 1.] {
                        line(&[(a * 3., b * 6.), (a * 7., b * 6.), (a * 7., b * 2.)]);
                    }
                }
                painter.circle_stroke(center, 2.5, stroke);
            }
            Self::Annotation => {
                line(&[
                    (-7., 7.),
                    (-6., 3.),
                    (4., -7.),
                    (6., -7.),
                    (7., -6.),
                    (7., -4.),
                    (-3., 6.),
                    (-7., 7.),
                ]);
                line(&[(2., -5.), (5., -2.)]);
            }
            Self::Pins => {
                line(&[
                    (-5., -6.),
                    (5., -6.),
                    (4., -5.),
                    (4., 0.),
                    (6., 2.),
                    (-6., 2.),
                    (-4., 0.),
                    (-4., -5.),
                    (-5., -6.),
                ]);
                line(&[(0., 2.), (0., 7.)]);
            }
            Self::Storage => {
                line(&[
                    (-6., -6.),
                    (3., -6.),
                    (6., -3.),
                    (6., 6.),
                    (-6., 6.),
                    (-6., -6.),
                ]);
                line(&[(-3., -6.), (-3., -2.), (2., -2.), (2., -6.)]);
                line(&[(-3., 6.), (-3., 1.), (3., 1.), (3., 6.)]);
            }
            Self::Actions => line(&[
                (3., -7.),
                (-2., -7.),
                (-6., 1.),
                (-1., 1.),
                (-3., 7.),
                (6., -2.),
                (1., -2.),
                (3., -7.),
            ]),
            Self::Input => {
                rect(-7., -5., 14., 10.);
                for y in [-2.5, 0.] {
                    for x in [-4.5, -1.5, 1.5, 4.5] {
                        painter.circle_filled(p(x, y), 0.8, color);
                    }
                }
                line(&[(-3., 2.5), (3., 2.5)]);
            }
            Self::Mouse => {
                line(&[
                    (-3., -3.),
                    (7., 1.),
                    (3., 2.),
                    (6., 6.),
                    (4., 7.),
                    (1., 3.),
                    (-1., 6.),
                    (-3., -3.),
                ]);
                for (x, y) in [(-6., -6.), (-3., -7.), (1., -6.), (-7., -2.)] {
                    line(&[(x, y), (-3. + (x + 3.) * 0.5, -3. + (y + 3.) * 0.5)]);
                }
            }
            Self::GlobalMouse => {
                rect(-7., -6., 12., 9.);
                line(&[(-4., 6.), (1., 6.)]);
                line(&[(-1., 3.), (-1., 6.)]);
                let mouse = Rect::from_center_size(p(5., 3.), vec2(5., 8.));
                painter.rect(
                    mouse,
                    2.5,
                    painter.ctx().global_style().visuals.panel_fill,
                    stroke,
                    StrokeKind::Middle,
                );
                line(&[(5., 1.), (5., 2.)]);
            }
            Self::Transfer => {
                for sign in [-1., 1.] {
                    line(&[(-6. * sign, -3. * sign), (6. * sign, -3. * sign)]);
                    line(&[
                        (3. * sign, -6. * sign),
                        (6. * sign, -3. * sign),
                        (3. * sign, 0.),
                    ]);
                }
            }
            Self::About => {
                painter.circle_stroke(center, 7., stroke);
                painter.circle_filled(p(0., -3.), 0.9, color);
                line(&[(0., -0.5), (0., 4.)]);
            }
        }
    }
}

impl CaptureApp {
    pub(super) fn settings_layout(&mut self, ui: &mut Ui) {
        let all = ui.available_rect_before_wrap();
        let tray_error = self.tray_error.as_ref().map(ToString::to_string);
        let error = if self.preferences.error.is_empty() {
            self.shortcut_error()
                .or(tray_error.as_deref())
                .unwrap_or("")
        } else {
            self.preferences.error.as_str()
        };
        let error = (!error.is_empty()).then(|| {
            let button_width = [tr!(close), tr!(reset_page_defaults)]
                .iter()
                .map(|text| {
                    ui.painter()
                        .layout_no_wrap(
                            (*text).into(),
                            egui::TextStyle::Button.resolve(ui.style()),
                            ui.visuals().text_color(),
                        )
                        .size()
                        .x
                        + 2. * ui.spacing().button_padding.x
                })
                .sum::<f32>();
            ui.painter().layout(
                error.to_owned(),
                egui::TextStyle::Body.resolve(ui.style()),
                ui.visuals().error_fg_color,
                (all.width() - button_width - 64.).max(1.),
            )
        });
        let footer_height = error
            .as_ref()
            .map_or(48., |text| text.size().y.clamp(30., 72.) + 18.);
        let footer = Rect::from_min_max(pos2(all.left(), all.bottom() - footer_height), all.max);
        let sidebar = Rect::from_min_max(all.min, pos2(all.left() + 164., footer.top()));
        let header = Rect::from_min_max(sidebar.right_top(), pos2(all.right(), all.top() + 41.));
        let content = Rect::from_min_max(header.left_bottom(), footer.right_top());
        let workspace = if ui.visuals().dark_mode {
            Color32::from_rgb(23, 24, 26)
        } else {
            Color32::from_gray(245)
        };
        let outline = ui.visuals().widgets.noninteractive.bg_stroke;
        ui.painter().rect_filled(sidebar, 0., workspace);
        ui.painter()
            .rect_filled(footer, 0., ui.visuals().extreme_bg_color);
        ui.painter()
            .line_segment([sidebar.right_top(), sidebar.right_bottom()], outline);
        ui.painter()
            .line_segment([header.left_bottom(), header.right_bottom()], outline);
        ui.painter()
            .line_segment([footer.left_top(), footer.right_top()], outline);

        let mut navigation = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_max(
            sidebar.min + vec2(6., 8.),
            sidebar.max - vec2(6., 42.),
        )));
        navigation.spacing_mut().item_spacing.y = 1.;
        egui::ScrollArea::vertical()
            .id_salt("settings-nav")
            .show(&mut navigation, |ui| {
                for page in Page::ALL {
                    if page.navigation(ui, self.preferences.page == page)
                        && self.preferences.page != page
                    {
                        self.preferences.input.cancel();
                        self.preferences.actions.cancel_shortcut();
                        self.preferences.page = page;
                        ui.ctx().request_repaint();
                        ui.ctx().request_repaint_of(ViewportId::ROOT);
                    }
                }
            });
        let reset_rect =
            Rect::from_min_size(sidebar.left_bottom() + vec2(6., -36.), vec2(152., 30.));
        let reset =
            Button::new(RichText::new(tr!(reset_all_defaults)).color(ui.visuals().error_fg_color));
        if ui
            .place(reset_rect, reset.min_size(reset_rect.size()))
            .on_hover_text(tr!(settings_reset_all_details))
            .clicked()
        {
            self.preferences.reset = Some(Reset::All);
        }

        let page = self.preferences.page;
        let mut title = ui.new_child(
            UiBuilder::new()
                .max_rect(header.shrink2(vec2(12., 0.)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        title.label(emphasis(page.title()).size(18.));
        let mut view = ui.new_child(
            UiBuilder::new()
                .id_salt(("settings-page", page))
                .max_rect(content),
        );
        view.set_clip_rect(content);
        let mut page_content = |ui: &mut Ui| {
            egui::Frame::new().inner_margin(12).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(8., 8.);
                self.settings_page(ui);
            });
        };
        if matches!(page, Page::Actions | Page::Input) {
            page_content(&mut view);
        } else {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(&mut view, page_content);
        }

        let mut actions = ui.new_child(
            UiBuilder::new()
                .max_rect(footer.shrink2(vec2(14., 9.)))
                .layout(Layout::right_to_left(Align::Center)),
        );
        actions.spacing_mut().item_spacing.x = 8.;
        if actions.button(tr!(close)).clicked() {
            self.close_settings(ui.ctx());
        }
        let reset = actions.add_enabled(page != Page::About, Button::new(tr!(reset_page_defaults)));
        if reset
            .on_hover_text(if page == Page::Actions {
                tr!(settings_reset_actions_details)
            } else {
                tr!(settings_reset_page_details)
            })
            .clicked()
        {
            self.preferences.reset = Some(Reset::Page(page));
        }
        if let Some(error) = error {
            let bounds = actions.available_rect_before_wrap();
            if error.size().y <= bounds.height() {
                let pos = bounds.left_center() - vec2(0., error.size().y * 0.5);
                actions
                    .painter()
                    .galley(pos, error, actions.visuals().error_fg_color);
            } else {
                let mut message = actions.new_child(
                    UiBuilder::new()
                        .max_rect(bounds)
                        .layout(Layout::top_down(Align::Min)),
                );
                egui::ScrollArea::vertical()
                    .id_salt("settings-errors")
                    .max_height(bounds.height())
                    .show(&mut message, |ui| {
                        ui.label(error);
                    });
            }
        } else if !self.preferences.error.is_empty() {
            ui.ctx().request_repaint();
        }
    }

    pub(super) fn confirm_reset(&mut self, ctx: &Context) {
        let Some(reset) = self.preferences.reset else {
            return;
        };
        let result = egui::Modal::new(egui::Id::unique("reset-settings")).show(ctx, |ui| {
            ui.set_min_width(300.);
            ui.spacing_mut().item_spacing = vec2(8., 12.);
            ui.label(emphasis(tr!(confirm_button)).size(17.));
            ui.label(match reset {
                Reset::All => tr!(settings_confirm_reset_all),
                Reset::Page(_) => tr!(settings_confirm_reset_page),
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr!(cancel)).clicked() {
                    ui.close();
                }
                ui.button(tr!(confirm_button)).clicked()
            })
            .inner
        });
        if result.inner {
            self.preferences.reset = None;
            self.restore_defaults(reset);
        } else if result.should_close() {
            self.preferences.reset = None;
        }
    }
}
