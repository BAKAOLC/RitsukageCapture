use super::*;
use ritsukage_settings_core::annotation::DEFAULT_VISIBILITY;

#[derive(Clone)]
struct Draft {
    icons: TextureHandle,
    columns: Vec<Vec<ToolbarTool>>,
    actions: Vec<u8>,
    visibility: [ButtonVisibility; ACTION_COUNT],
}

pub(crate) fn customization_changed(settings: &AnnotationSettings, tools: bool) -> bool {
    if tools {
        settings
            .tool_columns
            .as_ref()
            .is_some_and(|columns| !columns.iter().map(Vec::as_slice).eq(ToolbarTool::COLUMNS))
            || order::<7>(&settings.tool_order) != [0, 1, 2, 3, 4, 5, 6]
    } else {
        settings.action_visibility != DEFAULT_VISIBILITY
            || order::<ACTION_COUNT>(&settings.action_order)
                .into_iter()
                .ne(0..ACTION_COUNT)
    }
}

pub(crate) fn customize_toolbar(
    ctx: &Context,
    settings: &mut AnnotationSettings,
    tools: bool,
    open: bool,
) {
    let id = egui::Id::unique(("toolbar-customization", ctx.viewport_id(), tools));
    let mut draft = if open {
        Draft {
            icons: atlas(ctx),
            columns: settings.tool_columns.clone().unwrap_or_else(|| {
                order::<7>(&settings.tool_order)
                    .map(|i| ToolbarTool::COLUMNS[i].to_vec())
                    .to_vec()
            }),
            actions: order::<ACTION_COUNT>(&settings.action_order)
                .map(|i| i as u8)
                .to_vec(),
            visibility: settings.action_visibility,
        }
    } else if let Some(draft) = ctx
        .data_mut(|data| data.remove_temp::<Option<Draft>>(id))
        .flatten()
    {
        draft
    } else {
        return;
    };
    let mut save = false;
    let mut cancel = false;
    let modal = egui::Modal::new(id).show(ctx, |ui| {
        let viewport = ctx.content_rect();
        ui.set_width(
            (viewport.width() - 48.)
                .max(220.)
                .min(if tools { 600. } else { 426. }),
        );
        ui.strong(if tools {
            tr!(annotation_customize_buttons)
        } else {
            tr!(customize_action_buttons)
        });
        ui.weak(if tools {
            tr!(capture_tool_grouping_hint)
        } else {
            tr!(capture_action_order_visibility_hint)
        });
        let height = (viewport.height() - 198.).max(80.);
        if tools {
            draft.tools(ui, (height - 86.).clamp(80., 252.));
        } else {
            egui::ScrollArea::vertical()
                .max_height(height.min(560.))
                .show(ui, |ui| draft.actions(ui));
        }
        ui.add_space(6.);
        ui.horizontal(|ui| {
            if ui.button(tr!(restore_defaults)).clicked() {
                draft.columns = ToolbarTool::COLUMNS.map(|column| column.to_vec()).to_vec();
                draft.visibility = DEFAULT_VISIBILITY;
                draft.actions = (0..ACTION_COUNT as u8).collect();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                save = ui.button(tr!(save)).clicked();
                cancel = ui.button(tr!(cancel)).clicked();
            });
        });
    });
    if save {
        if tools {
            settings.set_tool_columns(draft.columns);
        } else {
            settings.action_order = draft.actions;
            settings.action_visibility = draft.visibility;
        }
    } else if !cancel && !modal.should_close() {
        ctx.data_mut(|d| d.insert_temp(id, Some(draft)));
    }
}

#[derive(Debug, Clone, Copy)]
enum DragItem {
    Column(usize),
    Tool(ToolbarTool),
}

fn grip(ui: &mut Ui, size: Vec2) {
    let (_, rect) = ui.allocate_space(size);
    for i in [-2., 2.] {
        for j in [-5., 0., 5.] {
            ui.painter().circle_filled(
                rect.center() + vec2(i, j),
                1.15,
                ui.visuals().weak_text_color(),
            );
        }
    }
}

impl Draft {
    fn tool(&self, ui: &mut Ui, tool: ToolbarTool, first: bool, width: f32) -> Response {
        let (index, label, _) = tool_info(tool);
        ui.dnd_drag_source(
            egui::Id::unique(("tool-button", tool as u8)),
            DragItem::Tool(tool),
            |ui| {
                let (_, rect) = ui.allocate_space(vec2(width, 32.));
                if first {
                    ui.painter().rect_stroke(
                        rect,
                        3.,
                        (1., ui.visuals().hyperlink_color),
                        StrokeKind::Inside,
                    );
                }
                let rect = Rect::from_center_size(rect.center(), Vec2::splat(18.));
                ui.painter()
                    .image(self.icons.id(), rect, uv(index), ui.visuals().text_color());
            },
        )
        .response
        .on_hover_text(label)
    }

    fn tools(&mut self, ui: &mut Ui, height: f32) {
        let frame = Frame::group(ui.style()).inner_margin(6).corner_radius(4);
        let mut drop = None;
        egui::ScrollArea::both()
            .max_height(height)
            .min_scrolled_height(height.min(128.))
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.;
                    for (i, column) in self.columns.iter().enumerate() {
                        let mut insert = 0;
                        let row = frame
                            .show(ui, |ui| {
                                ui.set_min_size(vec2(48., 98.));
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 2.;
                                    ui.dnd_drag_source(
                                        egui::Id::unique(("tool-column", i)),
                                        DragItem::Column(i),
                                        |ui| grip(ui, vec2(48., 20.)),
                                    )
                                    .response
                                    .on_hover_text(tr!(drag_group));
                                    for (j, &tool) in column.iter().enumerate() {
                                        let cell = self.tool(ui, tool, j == 0, 48.);
                                        if ui
                                            .ctx()
                                            .pointer_hover_pos()
                                            .is_some_and(|p| p.y > cell.rect.center().y)
                                        {
                                            insert = j + 1;
                                        }
                                    }
                                });
                            })
                            .response;
                        if let Some(item) = row.dnd_hover_payload::<DragItem>() {
                            let stroke = Stroke::new(2., ui.visuals().hyperlink_color);
                            let after = ui
                                .ctx()
                                .pointer_hover_pos()
                                .is_some_and(|p| p.x >= row.rect.center().x);
                            let target = if matches!(*item, DragItem::Column(_)) {
                                ui.painter().vline(
                                    if after {
                                        row.rect.right()
                                    } else {
                                        row.rect.left()
                                    },
                                    row.rect.y_range(),
                                    stroke,
                                );
                                i + usize::from(after)
                            } else {
                                ui.painter().hline(
                                    row.rect.x_range(),
                                    row.rect.top() + 28. + insert as f32 * 34.,
                                    stroke,
                                );
                                i
                            };
                            if row.dnd_release_payload::<DragItem>().is_some() {
                                drop = Some((*item, Some(target), insert));
                            }
                        }
                    }
                    let (_, new) = ui.dnd_drop_zone::<DragItem, _>(frame, |ui| {
                        let (_, rect) = ui.allocate_space(vec2(48., 98.));
                        ui.painter().text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            tr!(add_new),
                            FontId::proportional(12.),
                            ui.visuals().text_color(),
                        );
                    });
                    if let Some(item) = new {
                        drop = Some((*item, Some(self.columns.len()), 0));
                    }
                });
            });
        let (_, outside) = ui.dnd_drop_zone::<DragItem, _>(frame, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(58.);
            ui.label(tr!(outside_the_toolbar));
            ui.horizontal_wrapped(|ui| {
                for &tool in ToolbarTool::COLUMNS.iter().copied().flatten() {
                    if !self.columns.iter().any(|c| c.contains(&tool)) {
                        self.tool(ui, tool, false, 36.);
                    }
                }
            });
        });
        if let Some(item) = outside {
            drop = Some((*item, None, 0));
        }
        if let Some((item, column, mut row)) = drop {
            match item {
                DragItem::Column(from) => {
                    let c = self.columns.remove(from);
                    if let Some(to) = column {
                        self.columns.insert(to - usize::from(from < to), c);
                    }
                }
                DragItem::Tool(tool) => {
                    for (i, group) in self.columns.iter_mut().enumerate() {
                        if let Some(pos) = group.iter().position(|&t| t == tool) {
                            group.remove(pos);
                            if Some(i) == column && pos < row {
                                row -= 1;
                            }
                            break;
                        }
                    }
                    if let Some(to) = column {
                        if to == self.columns.len() {
                            self.columns.push(vec![tool]);
                        } else {
                            self.columns[to].insert(row, tool);
                        }
                    }
                    self.columns.retain(|c| !c.is_empty());
                }
            }
        }
    }

    fn actions(&mut self, ui: &mut Ui) {
        use ButtonVisibility::*;
        let title = |place| match place {
            Toolbar => tr!(show_on_toolbar),
            MoreMenu => tr!(move_to_more),
            Hidden => tr!(always_hide),
        };
        let mut movement = None;
        ui.spacing_mut().item_spacing.y = 2.;
        for (i, &n) in self.actions.iter().enumerate() {
            let command = commands::command(n as usize);
            let visibility = &mut self.visibility[n as usize];
            let before = *visibility;
            let row = ui
                .horizontal(|ui| {
                    ui.dnd_drag_source(egui::Id::unique(("action-button", n)), i, |ui| {
                        grip(ui, vec2(18., 36.));
                        let (_, rect) = ui.allocate_space(Vec2::splat(20.));
                        command.draw(
                            ui.painter(),
                            self.icons.id(),
                            rect,
                            ui.visuals().text_color(),
                        );
                        let width = (ui.available_width() - 155.).max(12.);
                        ui.add_sized([width, 28.], egui::Label::new(command.label).truncate())
                            .on_hover_text(command.label);
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        egui::ComboBox::from_id_salt(("visibility", n))
                            .width(140.)
                            .selected_text(title(*visibility))
                            .show_ui(ui, |ui| {
                                for place in [Toolbar, MoreMenu, Hidden] {
                                    ui.selectable_value(visibility, place, title(place));
                                }
                            });
                    });
                })
                .response;
            if before != *visibility {
                movement = Some((i, None));
            }
            if row.dnd_hover_payload::<usize>().is_some() {
                let after = ui
                    .ctx()
                    .pointer_hover_pos()
                    .is_some_and(|p| p.y > row.rect.center().y);
                ui.painter().hline(
                    row.rect.x_range(),
                    if after {
                        row.rect.bottom()
                    } else {
                        row.rect.top()
                    },
                    (2., ui.visuals().hyperlink_color),
                );
                if let Some(source) = row.dnd_release_payload::<usize>() {
                    movement = Some((*source, Some(i + usize::from(after))));
                }
            }
        }
        if let Some((from, to)) = movement {
            let action = self.actions.remove(from);
            let current = self.visibility[action as usize];
            let place = |&n: &u8| self.visibility[n as usize];
            let target = if let Some(index) = to {
                let index = index - usize::from(from < index);
                let prev = index.checked_sub(1).map(|i| place(&self.actions[i]));
                let next = self.actions.get(index).map(place);
                self.visibility[action as usize] = match (prev, next) {
                    (None, Some(n)) => n,
                    (Some(p), Some(n)) if p == n || (p != current && n != current) => p,
                    _ => current,
                };
                index
            } else {
                self.actions
                    .iter()
                    .rposition(|n| place(n) == current)
                    .or_else(|| self.actions.iter().rposition(|n| place(n) < current))
                    .map_or(0, |i| i + 1)
            };
            self.actions.insert(target, action);
        }
    }
}
