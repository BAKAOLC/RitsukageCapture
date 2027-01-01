use super::*;
use egui::{
    pos2,
    text::{CCursor, CCursorRange},
    vec2, Align, Align2, Rect, ScrollArea, Sense, Shape, TextBuffer, TextEdit,
};

pub(super) struct Completion {
    items: Vec<(&'static str, &'static str)>,
    start: usize,
    caret: usize,
    selected: usize,
}

impl Completion {
    fn new(source: &dyn TextBuffer, cursor: CCursor, manual: bool) -> Option<Self> {
        let end = source.byte_index_from_char_index(cursor.index).0;
        let word = source.as_str()[..end]
            .rsplit(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '.'))
            .next()?;
        if !manual && word.len() < 2 {
            return None;
        }
        let items: Vec<_> = suggestions()
            .filter(|(name, _)| name.starts_with(word) && *name != word)
            .collect();
        (!items.is_empty()).then(|| Self {
            items,
            start: cursor.index.0 - word.chars().count(),
            caret: cursor.index.0,
            selected: 0,
        })
    }

    fn edit(
        ui: &mut Ui,
        id: egui::Id,
        edit: TextEdit<'_>,
        completion: &mut Option<Self>,
    ) -> egui::text_edit::TextEditOutput {
        let popup_id = id.with("suggestions");
        let focused = ui.memory(|m| m.has_focus(id));
        let manual = focused && shortcut(ui, Modifiers::COMMAND, Key::Space);
        let mut accept = false;
        let mut moved = false;
        if focused {
            if completion.is_some() && shortcut(ui, Modifiers::NONE, Key::Escape) {
                *completion = None;
            } else if let Some(list) = completion.as_mut() {
                let count = list.items.len();
                if shortcut(ui, Modifiers::NONE, Key::ArrowDown) {
                    list.selected = (list.selected + 1) % count;
                    moved = true;
                } else if shortcut(ui, Modifiers::NONE, Key::ArrowUp) {
                    list.selected = (list.selected + count - 1) % count;
                    moved = true;
                }
                accept = shortcut(ui, Modifiers::NONE, Key::Tab)
                    || shortcut(ui, Modifiers::NONE, Key::Enter);
            }
        }
        let filter = edit.get_event_filter();
        let (mut out, text) = edit
            .id(id)
            .event_filter(egui::EventFilter {
                escape: completion.is_some(),
                ..filter
            })
            .show_returning_text(ui);
        let pointer_on_list = completion.is_some()
            && ui
                .ctx()
                .pointer_interact_pos()
                .and_then(|pos| ui.ctx().layer_id_at(pos))
                == Some(egui::LayerId::new(egui::Order::Foreground, popup_id));
        let Some(range) = out
            .cursor_range
            .or_else(|| out.state.cursor.char_range())
            .filter(|r| r.is_empty() && (out.response.has_focus() || pointer_on_list))
        else {
            *completion = None;
            return out;
        };
        let cursor = range.primary;
        if manual || out.response.changed() {
            *completion = Self::new(text, cursor, manual);
        }
        let Some(list) = completion else {
            return out;
        };
        let anchor = out
            .galley
            .pos_from_cursor(cursor)
            .translate(out.galley_pos.to_vec2());
        if cursor.index.0 != list.caret || !ui.clip_rect().intersects(anchor) {
            *completion = None;
            return out;
        }
        if !accept {
            egui::Popup::new(popup_id, ui.ctx().clone(), anchor, ui.layer_id())
                .width(348.)
                .align_alternatives(&[egui::RectAlign::TOP_START])
                .show(|ui| {
                    ScrollArea::vertical().max_height(194.).show(ui, |ui| {
                        for (index, (text, hint)) in list.items.iter().enumerate() {
                            let selected = list.selected == index;
                            let row = ui.add(
                                egui::Button::selectable(
                                    selected,
                                    RichText::new(*text).monospace(),
                                )
                                .shortcut_text(*hint)
                                .min_size(vec2(ui.available_width(), 23.)),
                            );
                            if moved && selected {
                                row.scroll_to_me(None);
                            }
                            if row.clicked() {
                                list.selected = index;
                                accept = true;
                            }
                        }
                    });
                });
        }
        if accept {
            let insert = list.items[list.selected].0;
            let mut position = CCursor::new(list.start);
            text.delete_char_range(position.index..cursor.index);
            text.insert_text_at(&mut position, insert, usize::MAX);
            let mut state = out.state.clone();
            state
                .cursor
                .set_char_range(Some(CCursorRange::one(position)));
            state.store(ui.ctx(), id);
            out.response.request_focus();
            *completion = None;
            out.response.mark_changed();
        }
        out
    }
}
impl Document {
    pub(super) fn resolve_cursor(&self, line: usize, column: usize) -> CCursorRange {
        let mut start = 0;
        for (index, text) in self.text.split('\n').enumerate() {
            let length = text.chars().count();
            if index + 1 >= line {
                return CCursorRange::one(CCursor::new(
                    start + column.saturating_sub(1).min(length),
                ));
            }
            start += length + 1;
        }
        CCursorRange::one(CCursor::end_of_str(&self.text))
    }

    pub(super) fn find(&self, ui: &Ui, query: &str, backwards: bool) -> Option<CCursorRange> {
        if query.is_empty() {
            return None;
        }
        let range = TextEdit::load_state(ui.ctx(), self.id)
            .and_then(|s| s.cursor.char_range())
            .unwrap_or_default()
            .as_sorted_char_range();
        let index = if backwards { range.start } else { range.end };
        let at = self
            .text
            .char_indices()
            .nth(index.0)
            .map_or(self.text.len(), |(b, _)| b);
        let pos = if backwards {
            self.text[..at]
                .rfind(query)
                .or_else(|| self.text.rfind(query))
        } else {
            self.text[at..]
                .find(query)
                .map(|pos| pos + at)
                .or_else(|| self.text.find(query))
        }?;
        let start = self.text[..pos].chars().count();
        Some(CCursorRange::two(
            CCursor::new(start),
            CCursor::new(start + query.chars().count()),
        ))
    }

    pub(super) fn edit(
        &mut self,
        ui: &mut Ui,
        locked: bool,
        debugger: Option<&Running>,
        selection: Option<CCursorRange>,
    ) {
        let paused = debugger.and_then(|run| run.paused);
        let id = self.id;
        let selection = selection.or_else(|| {
            self.marker
                .take()
                .map(|(line, column)| self.resolve_cursor(line, column))
        });
        if let Some(range) = selection {
            let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(range));
            state.store(ui.ctx(), id);
        }
        if locked || selection.is_some() {
            self.completion = None;
        }
        let viewport = ui.max_rect();
        let gutter_width = 56.;
        let mut gutter = viewport;
        gutter.max.x = gutter.left() + gutter_width;
        let mut body = viewport;
        body.min.x = gutter.right() + 8.;
        let line_color = if paused.is_some() {
            Color32::from_rgba_unmultiplied(235, 154, 22, 36)
        } else {
            ui.visuals().hyperlink_color.gamma_multiply(0.065)
        };
        let p = ui.painter().clone();
        let background = p.add(Shape::Noop);
        p.vline(
            gutter.right(),
            gutter.y_range(),
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        let mut code = ui.new_child(egui::UiBuilder::new().max_rect(body));
        code.shrink_clip_rect(body);
        let out = ScrollArea::both()
            .id_salt(id.with("scroll"))
            .auto_shrink([false, false])
            .show(&mut code, |ui| {
                ui.add_space(6.);
                let cache = &mut self.highlight;
                let mut layout = |ui: &Ui, buffer: &dyn egui::TextBuffer, _: f32| {
                    let dark = ui.visuals().dark_mode;
                    let source = buffer.as_str();
                    if cache
                        .as_ref()
                        .is_none_or(|(theme, job)| *theme != dark || job.text != source)
                    {
                        *cache = Some((dark, highlight(ui, source)));
                    }
                    ui.painter().layout_job(cache.as_ref().unwrap().1.clone())
                };
                let edit = TextEdit::multiline(&mut self.text)
                    .code_editor()
                    .interactive(!locked)
                    .frame(egui::Frame::NONE)
                    .desired_rows(1)
                    .cursor_at_end(false)
                    .desired_width((body.width() - 12.).max(80.))
                    .min_size(vec2(0., (body.height() - 8.).max(20.)))
                    .layouter(&mut layout);
                let out = if locked || selection.is_some() {
                    edit.id(id).show(ui)
                } else {
                    Completion::edit(ui, id, edit, &mut self.completion)
                };
                if out.response.changed() {
                    self.modified = true;
                    self.schedule_check();
                    ui.ctx().request_repaint();
                }
                if let Some(range) = selection {
                    let cursor = out
                        .galley
                        .pos_from_cursor(range.primary)
                        .translate(out.galley_pos.to_vec2());
                    ui.scroll_to_rect(cursor, Some(Align::Center));
                }
                out
            })
            .inner;
        if let Some(range) = out.cursor_range.or_else(|| out.state.cursor.char_range()) {
            if !out.response.has_focus() && range.primary != range.secondary {
                let [start, end] = range.sorted_cursors();
                let left = out.galley.pos_from_cursor(start);
                let right = out.galley.pos_from_cursor(end);
                if left.top() == right.top() {
                    let selection = left.union(right).translate(out.galley_pos.to_vec2());
                    p.with_clip_rect(body).rect_filled(
                        selection,
                        1.,
                        ui.visuals().hyperlink_color.gamma_multiply(0.2),
                    );
                }
            }
            let caret = out.galley.layout_from_cursor(range.primary);
            self.line = caret.row + 1;
            self.column = caret.column.0 + 1;
        }
        let error = self.problem_position().map(|(line, _)| line);
        let rows = &out.galley.rows;
        let top = out.galley_pos.y;
        let first = rows.partition_point(|row| top + row.rect().bottom() < viewport.top());
        for (index, row) in rows.iter().enumerate().skip(first) {
            if top + row.rect().top() > viewport.bottom() {
                break;
            }
            let line = index + 1;
            let y = top + row.rect().center().y;
            let rect = Rect::from_center_size(
                pos2(gutter.center().x, y),
                vec2(gutter.width(), row.rect().height()),
            );
            if paused.unwrap_or(self.line) == line {
                let mut active = rect;
                active.max.x = viewport.right();
                p.set(background, Shape::rect_filled(active, 0., line_color));
            }
            let hit = ui.interact(rect, id.with(("break", line)), Sense::click());
            if hit
                .clone()
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tr!(toggle_breakpoint_f9))
                .clicked()
            {
                self.toggle(line, debugger);
            }
            let red = Color32::from_rgb(212, 66, 61);
            if self.breaks.contains(&line) || hit.hovered() {
                p.circle_filled(
                    pos2(rect.left() + 10., y),
                    4.5,
                    if self.breaks.contains(&line) {
                        red
                    } else {
                        red.gamma_multiply(0.35)
                    },
                );
            }
            let color = if paused == Some(line) {
                Color32::from_rgb(220, 139, 22)
            } else if error == Some(line) {
                ui.visuals().error_fg_color
            } else if line == self.line {
                ui.visuals().text_color()
            } else {
                ui.visuals().weak_text_color()
            };
            p.text(
                pos2(rect.right() - 7., y),
                Align2::RIGHT_CENTER,
                line,
                FontId::monospace(12.),
                color,
            );
        }
    }
}
