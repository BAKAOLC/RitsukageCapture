use super::*;

impl ScriptTool {
    pub(super) fn bottom_panel(&mut self, ui: &mut Ui) {
        let mut head = ui.max_rect();
        head.max.y = head.top() + 32.;
        let ink = ui.visuals().text_color();
        let weak = ui.visuals().weak_text_color();
        let accent = ui.visuals().hyperlink_color;
        let p = ui.painter();
        p.hline(
            head.x_range(),
            head.bottom(),
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        let mut x = head.left() + 12.;
        let errors = self
            .docs
            .iter()
            .filter(|doc| doc.diagnostic.is_some())
            .count();
        for (page, name) in [
            (Page::Problems, tr!(problems)),
            (Page::Output, tr!(output)),
            (Page::Variables, tr!(variables)),
        ] {
            let selected = page == self.layout.page;
            let text = if page == Page::Problems && errors > 0 {
                format!("{name}  {errors}")
            } else {
                name.into()
            };
            let color = if selected { ink } else { weak };
            let caption = p.layout_no_wrap(text, FontId::proportional(12.5), color);
            let button =
                Rect::from_min_size(pos2(x, head.top()), vec2(caption.size().x, head.height()));
            if ui
                .interact(
                    button.expand2(vec2(6., 0.)),
                    ui.make_persistent_id(page),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                self.layout.page = page;
            }
            p.galley(
                button.left_center() - vec2(0., caption.size().y / 2.),
                caption,
                color,
            );
            if selected {
                p.hline(button.x_range(), head.bottom() - 1., (2., accent));
            }
            x = button.right() + 21.;
        }
        let close = Rect::from_center_size(head.right_center() - vec2(18., 0.), vec2(25., 25.));
        if tool(
            ui,
            close,
            Glyph::Close,
            tr!(script_hide_panel_shortcut),
            false,
            true,
        )
        .clicked()
        {
            self.layout.panel_open = false;
        }
        if self.layout.page == Page::Output
            && tool(
                ui,
                close.translate(vec2(-30., 0.)),
                Glyph::Clear,
                tr!(clear_all),
                false,
                !self.log.is_empty(),
            )
            .clicked()
        {
            self.log.clear();
            self.failed = false;
        }
        let mut body = ui.max_rect().shrink2(vec2(12., 5.));
        body.min.y = head.bottom() + 6.;
        let mut data = area(ui, "data", body);
        let page = self.layout.page;
        if page == Page::Problems && errors == 0 {
            ui.painter().text(
                body.center(),
                Align2::CENTER_CENTER,
                tr!(no_problems_found),
                FontId::proportional(13.),
                weak,
            );
            return;
        }
        ScrollArea::vertical()
            .id_salt(page)
            .auto_shrink([false, false])
            .stick_to_bottom(page == Page::Output)
            .show(&mut data, |ui| {
                ui.spacing_mut().interact_size.y = 20.;
                match page {
                    Page::Problems => {
                        let locked = self.is_running();
                        for (index, doc) in self.docs.iter_mut().enumerate() {
                            if let Some(error) = &doc.diagnostic {
                                let description = format!("{}   {error}", doc.name());
                                let jump = ui.add(
                                    Button::new(
                                        RichText::new(description)
                                            .color(ui.visuals().error_fg_color),
                                    )
                                    .frame(false)
                                    .wrap(),
                                );
                                if jump.clicked() && !locked {
                                    self.current = index;
                                    doc.marker = doc.problem_position();
                                    ui.memory_mut(|m| m.request_focus(doc.id));
                                }
                            }
                        }
                    }
                    Page::Output => {
                        for (i, line) in self.log.iter().enumerate() {
                            let color = if self.failed && i + 1 == self.log.len() {
                                ui.visuals().error_fg_color
                            } else {
                                ink
                            };
                            ui.add(
                                egui::Label::new(RichText::new(line).monospace().color(color))
                                    .selectable(true)
                                    .wrap(),
                            );
                        }
                    }
                    Page::Variables => {
                        if let Some(snapshot) = &self.debugger {
                            for (key, value) in &snapshot.variables {
                                ui.horizontal_top(|ui| {
                                    let width = (ui.available_width() * 0.35).min(180.);
                                    ui.add_sized(
                                        [width, 18.],
                                        egui::Label::new(
                                            RichText::new(key).monospace().color(accent),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(key);
                                    ui.add(
                                        egui::Label::new(RichText::new(value).monospace())
                                            .selectable(true)
                                            .wrap(),
                                    );
                                });
                            }
                            if !snapshot.frames.is_empty() {
                                ui.separator();
                                ui.weak(tr!(call_stack));
                                for frame in &snapshot.frames {
                                    ui.monospace(frame);
                                }
                            }
                        } else {
                            ui.weak(tr!(no_variables));
                        }
                    }
                }
            });
    }

    pub(super) fn status_bar(&mut self, ui: &mut Ui) {
        let rect = ui.max_rect();
        let v = ui.visuals();
        let p = ui.painter();
        p.rect_filled(rect, 0., v.extreme_bg_color);
        p.hline(
            rect.x_range(),
            rect.top(),
            v.widgets.noninteractive.bg_stroke,
        );
        let count = self.docs.iter().filter(|d| d.diagnostic.is_some()).count();
        let weak = v.weak_text_color();
        let color = if count > 0 { v.error_fg_color } else { weak };
        draw(
            ui,
            rect.left_center() + vec2(19., 0.),
            Glyph::Problem,
            color,
        );
        p.text(
            rect.left_center() + vec2(32., 0.),
            Align2::LEFT_CENTER,
            count,
            FontId::proportional(12.),
            color,
        );
        let errors = Rect::from_min_size(rect.min, vec2(56., rect.height()));
        if ui
            .interact(errors, ui.make_persistent_id("problems"), Sense::click())
            .on_hover_text(tr!(script_problems_shortcut))
            .clicked()
        {
            self.layout.show_page(Page::Problems);
        }
        let doc = &self.docs[self.current];
        let (line, column) = (doc.line, doc.column);
        let lang = if doc
            .path
            .as_ref()
            .and_then(|p| p.extension())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            "JSON"
        } else {
            "rgscript"
        };
        let right = p.text(
            rect.right_center() - vec2(12., 0.),
            Align2::RIGHT_CENTER,
            format!("UTF-8      {lang}"),
            FontId::proportional(12.),
            weak,
        );
        let cursor = p.text(
            right.left_center() - vec2(18., 0.),
            Align2::RIGHT_CENTER,
            tr!(script_cursor_position, line, column),
            FontId::proportional(12.),
            v.text_color(),
        );
        p.vline(
            right.left() - 9.,
            rect.top() + 5.0..=rect.bottom() - 5.,
            v.widgets.noninteractive.bg_stroke,
        );
        if ui
            .interact(cursor, ui.make_persistent_id("line"), Sense::click())
            .on_hover_text(tr!(script_go_to_line_shortcut))
            .clicked()
            && !self.is_running()
        {
            self.layout.query(Query::Line);
        }
        let mut label =
            Rect::from_min_max(errors.right_top(), pos2(cursor.left() - 12., rect.bottom()));
        let loading;
        let (message, ink) = if let Some(run) = &self.running {
            let label = if run.paused.is_some() {
                tr!(paused)
            } else if run.recording {
                tr!(recording_in_progress)
            } else {
                tr!(running)
            };
            (label, v.hyperlink_color)
        } else if let Some((name, completed, total)) = self.loader.progress() {
            egui::Spinner::new().color(v.hyperlink_color).paint_at(
                ui,
                Rect::from_center_size(label.left_center() + vec2(8., 0.), vec2(14., 14.)),
            );
            label.min.x += 22.;
            loading = if total > 1 {
                p.hline(
                    rect.left()..=rect.left() + rect.width() * completed as f32 / total as f32,
                    rect.top(),
                    (2., v.hyperlink_color),
                );
                format!("{} / {total}   {name}", completed + 1)
            } else {
                name
            };
            (loading.as_str(), v.text_color())
        } else if doc.syntax.analyzing() {
            egui::Spinner::new().color(v.hyperlink_color).paint_at(
                ui,
                Rect::from_center_size(label.left_center() + vec2(8., 0.), vec2(14., 14.)),
            );
            label.min.x += 22.;
            (tr!(script_analyzing), v.text_color())
        } else if let Some(last) = self.log.back() {
            (
                last.as_str(),
                if self.failed { v.error_fg_color } else { weak },
            )
        } else {
            (tr!(ready), weak)
        };
        caption(
            ui,
            label,
            message.lines().next().unwrap_or_default().to_owned(),
            12.,
            ink,
        );
        if ui
            .interact(label, ui.make_persistent_id("output"), Sense::click())
            .on_hover_text(tr!(script_output_shortcut))
            .clicked()
        {
            self.layout.show_page(Page::Output);
        }
    }
}
