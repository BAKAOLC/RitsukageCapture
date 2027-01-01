use super::icons::{draw, labeled_tool, tool, Glyph};
use super::*;
use egui::{
    pos2, text::CCursorRange, vec2, Align2, Button, Id, Rect, ScrollArea, Sense, TextEdit,
    UiBuilder,
};
use std::collections::BTreeMap;

mod navigation;
mod panels;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Page {
    Problems,
    Output,
    Variables,
}
#[derive(Clone, Copy, PartialEq)]
enum Query {
    Line,
    Find,
    File,
}
enum Action {
    New,
    Sample,
    QuickOpen,
    Find,
    Open,
    Folder,
    Save,
    SaveAs,
    Close(usize),
    CloseMany { keep: Option<usize> },
    Reveal(PathBuf),
    Select(usize),
    Load(PathBuf),
}

pub(super) struct Workbench {
    sidebar: bool,
    side_width: f32,
    panel_height: f32,
    panel_open: bool,
    page: Page,
    root: Option<PathBuf>,
    tree: BTreeMap<PathBuf, Vec<(PathBuf, bool)>>,
    open_files: bool,
    selected: Option<Id>,
    query: Option<Query>,
    input: String,
    focus_input: bool,
    found: bool,
    choice: usize,
    quick_files: Option<navigation::QuickFiles>,
}

impl Default for Workbench {
    fn default() -> Self {
        Self {
            sidebar: true,
            side_width: 210.,
            panel_height: 150.,
            panel_open: true,
            page: Page::Problems,
            root: None,
            tree: BTreeMap::new(),
            open_files: true,
            selected: None,
            query: None,
            input: String::new(),
            focus_input: false,
            found: true,
            choice: 0,
            quick_files: None,
        }
    }
}
impl Workbench {
    pub(super) fn show_page(&mut self, page: Page) {
        self.page = page;
        self.panel_open = true;
    }
    fn query(&mut self, mode: Query) {
        if self.query != Some(mode) {
            self.input.clear();
            self.quick_files = None;
        }
        self.query = Some(mode);
        self.choice = 0;
        self.found = true;
        self.focus_input = true;
    }

    pub(super) fn query_finished(&mut self) {
        self.query = None;
        self.quick_files = None;
    }
}

fn area(ui: &mut Ui, id: &'static str, rect: Rect) -> Ui {
    let mut inner = ui.new_child(UiBuilder::new().id_salt(id).max_rect(rect));
    inner.shrink_clip_rect(rect);
    inner
}

fn caption(ui: &Ui, rect: Rect, text: String, size: f32, color: Color32) {
    if rect.width() <= 0. {
        return;
    }
    let galley = ui.painter().layout_job(egui::text::LayoutJob {
        wrap: egui::text::TextWrapping::truncate_at_width(rect.width()),
        ..egui::text::LayoutJob::simple_singleline(text, FontId::proportional(size), color)
    });
    ui.painter().galley(
        rect.left_center() - vec2(0., galley.size().y / 2.),
        galley,
        color,
    );
}

fn strip(ui: &Ui, rect: Rect) {
    ui.painter()
        .rect_filled(rect, 0., ui.visuals().extreme_bg_color);
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
}

fn splitter(ui: &Ui, rect: Rect, vertical: bool) -> f32 {
    let hit = ui
        .interact(
            rect,
            ui.make_persistent_id(("script-split", vertical)),
            Sense::drag(),
        )
        .on_hover_cursor(if vertical {
            egui::CursorIcon::ResizeHorizontal
        } else {
            egui::CursorIcon::ResizeVertical
        });
    let hot = hit.hovered() || hit.dragged();
    let stroke = if hot {
        egui::Stroke::new(2., ui.visuals().hyperlink_color)
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke
    };
    if vertical {
        ui.painter().vline(rect.center().x, rect.y_range(), stroke);
        hit.drag_delta().x
    } else {
        ui.painter().hline(rect.x_range(), rect.center().y, stroke);
        -hit.drag_delta().y
    }
}

impl ScriptTool {
    fn perform(&mut self, action: Action, output: &Path) -> Result<(), String> {
        match action {
            Action::Reveal(path) => crate::selection::file_action(
                &[&path],
                ritsukage_settings_core::storage::AfterSave::OpenFolder,
            )?,
            _ if self.is_running() => return Ok(()),
            Action::QuickOpen => self.layout.query(Query::File),
            Action::Find => self.layout.query(Query::Find),
            Action::New | Action::Sample => {
                let sample = matches!(action, Action::Sample);
                let mut doc = Document::new(None, if sample { template() } else { String::new() });
                doc.untitled = self
                    .docs
                    .iter()
                    .filter(|d| d.path.is_none())
                    .map(|d| d.untitled)
                    .max()
                    .unwrap_or(0)
                    + 1;
                self.current = self.docs.len();
                self.docs.push(doc);
            }
            Action::Open | Action::Folder => {
                let mut picker = dialog();
                if let Some(path) = self.docs[self.current]
                    .path
                    .as_deref()
                    .and_then(Path::parent)
                    .or(self.layout.root.as_deref())
                {
                    picker = picker.set_directory(path);
                }
                if matches!(action, Action::Open) {
                    for path in picker.pick_files().unwrap_or_default() {
                        self.queue_file(path, None);
                    }
                } else if let Some(path) = picker.pick_folder() {
                    self.loader.enqueue(path, false, None);
                }
            }
            Action::Save | Action::SaveAs => {
                if self.docs[self.current].save(matches!(action, Action::SaveAs), output)? {
                    self.failed = false;
                    self.message(tr!(saved).into());
                    if let Some(folder) = self.docs[self.current]
                        .path
                        .as_deref()
                        .and_then(Path::parent)
                    {
                        if self.layout.tree.contains_key(folder) {
                            self.loader.enqueue(folder.to_owned(), true, None);
                        }
                    }
                }
            }
            Action::Close(index) => {
                self.close_tab(index, output);
            }
            Action::CloseMany { keep } => {
                for index in (0..self.docs.len()).rev() {
                    if Some(index) != keep && !self.close_tab(index, output) {
                        break;
                    }
                }
            }
            Action::Select(index) => self.current = index,
            Action::Load(path) => self.queue_file(path, None),
        }
        Ok(())
    }
    fn dispatch(&mut self, action: Option<Action>, output: &Path) {
        if let Some(action) = action {
            if let Err(message) = self.perform(action, output) {
                self.error(message);
            }
        }
    }

    fn shortcuts(&mut self, ui: &Ui) -> Option<Action> {
        let ctrl = Modifiers::COMMAND;
        let shift = ctrl | Modifiers::SHIFT;
        if shortcut(ui, ctrl, Key::B) {
            self.layout.sidebar = !self.layout.sidebar;
        }
        if shortcut(ui, ctrl, Key::J) {
            self.layout.panel_open = !self.layout.panel_open;
        }
        if shortcut(ui, shift, Key::M) {
            self.layout.show_page(Page::Problems);
        }
        if shortcut(ui, shift, Key::U) {
            self.layout.show_page(Page::Output);
        }
        if self.is_running() {
            return None;
        }
        if shortcut(ui, ctrl, Key::G) {
            self.layout.query(Query::Line);
        }
        if shortcut(ui, ctrl, Key::F) {
            self.layout.query(Query::Find);
        }
        if shortcut(ui, ctrl, Key::P) {
            self.layout.query(Query::File);
        }
        if shortcut(ui, shift, Key::O) {
            Some(Action::Folder)
        } else if shortcut(ui, ctrl, Key::O) {
            Some(Action::Open)
        } else if shortcut(ui, ctrl, Key::N) {
            Some(Action::New)
        } else if shortcut(ui, shift, Key::S) {
            Some(Action::SaveAs)
        } else if shortcut(ui, ctrl, Key::S) {
            Some(Action::Save)
        } else if shortcut(ui, ctrl, Key::W) {
            Some(Action::Close(self.current))
        } else if shortcut(ui, shift, Key::Tab) {
            Some(Action::Select(
                (self.current + self.docs.len() - 1) % self.docs.len(),
            ))
        } else if shortcut(ui, ctrl, Key::Tab) {
            Some(Action::Select((self.current + 1) % self.docs.len()))
        } else {
            None
        }
    }

    fn poll_syntax(&mut self, ctx: &egui::Context, capture_busy: bool, output: &Path) {
        let doc = &mut self.docs[self.current];
        if self.layout.selected != Some(doc.id) || self.running.is_some() || self.loader.pending() {
            doc.syntax.request = None;
        }
        let Some(request) = doc.poll_check(ctx) else {
            return;
        };
        if doc.diagnostic.is_some() {
            doc.marker = doc.problem_position();
            self.layout.show_page(Page::Problems);
            return;
        }
        match request {
            AfterCheck::Report => {
                self.failed = false;
                self.message(tr!(syntax_ok).into());
            }
            AfterCheck::Run { debug } => {
                if !capture_busy {
                    if let Err(error) = self.start(debug, output, ctx.clone()) {
                        self.error(error);
                    }
                }
            }
        }
    }

    pub(crate) fn panel(&mut self, ui: &mut Ui, capture_busy: bool, output: &Path) {
        self.poll_files(ui.ctx());
        if self.is_running() {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        let action = self.shortcuts(ui);
        self.dispatch(action, output);
        self.poll_syntax(ui.ctx(), capture_busy, output);
        let rect = ui.max_rect();
        let mut top = rect;
        top.max.y = top.top() + 40.;
        self.toolbar(&mut area(ui, "tools", top), capture_busy, output);
        let mut status = rect;
        status.min.y = status.bottom() - 25.;
        let mut body = Rect::from_min_max(top.left_bottom(), status.right_top());
        if self.layout.sidebar {
            let max_width = (body.width() - 410.).clamp(148., 480.);
            let mut side = body;
            side.max.x = side.left() + self.layout.side_width.min(max_width);
            self.explorer(&mut area(ui, "explorer", side), output);
            let split = Rect::from_min_size(side.right_top(), vec2(5., side.height()));
            body.min.x = split.right();
            let delta = splitter(ui, split, true);
            if delta != 0. {
                self.layout.side_width = (side.width() + delta).clamp(148., max_width);
            }
        }
        let mut tabs = body;
        tabs.max.y = tabs.top() + 34.;
        self.tabs(&mut area(ui, "tabs", tabs), output);
        body.min.y = tabs.bottom();
        if self.layout.panel_open {
            let max_height = (body.height() - 172.).max(82.);
            let mut bottom = body;
            bottom.min.y = bottom.bottom() - self.layout.panel_height.min(max_height);
            self.bottom_panel(&mut area(ui, "bottom", bottom));
            let split =
                Rect::from_min_size(bottom.left_top() - vec2(0., 5.), vec2(bottom.width(), 5.));
            body.max.y = split.top();
            let delta = splitter(ui, split, false);
            if delta != 0. {
                self.layout.panel_height = (bottom.height() + delta).clamp(82., max_height);
            }
        }
        let selection = if self.layout.query.is_some() || self.docs[self.current].path.is_some() {
            let mut path = body;
            path.max.y = path.top()
                + if self.layout.query.is_some() {
                    34.
                } else {
                    26.
                };
            body.min.y = path.bottom();
            self.breadcrumb(&mut area(ui, "path", path), output)
        } else {
            None
        };
        let locked = self.is_running();
        let debugger = self.debugger.as_ref().and(self.running.as_ref());
        let doc = &mut self.docs[self.current];
        if self.layout.selected != Some(doc.id) {
            doc.syntax.request = None;
            self.layout.selected = Some(doc.id);
            if !locked && self.layout.query.is_none() {
                ui.memory_mut(|m| m.request_focus(doc.id));
            }
        }
        doc.edit(&mut area(ui, "buffer", body), locked, debugger, selection);
        self.status_bar(&mut area(ui, "status", status));
    }

    fn toolbar(&mut self, ui: &mut Ui, capture_busy: bool, output: &Path) {
        let rect = ui.max_rect();
        strip(ui, rect);
        let button = |x| Rect::from_center_size(pos2(x, rect.center().y), vec2(30., 30.));
        let left = rect.left() + 23.;
        let right = rect.right() - 23.;
        let mut action = None;
        let idle = !self.is_running();
        if tool(
            ui,
            button(left),
            Glyph::Sidebar,
            tr!(script_toggle_sidebar_shortcut),
            self.layout.sidebar,
            true,
        )
        .clicked()
        {
            self.layout.sidebar = !self.layout.sidebar;
        }
        if tool(
            ui,
            button(right),
            Glyph::Panel,
            tr!(script_toggle_panel_shortcut),
            self.layout.panel_open,
            true,
        )
        .clicked()
        {
            self.layout.panel_open = !self.layout.panel_open;
        }
        let separator = |x| {
            ui.painter().vline(
                x,
                rect.top() + 10.0..=rect.bottom() - 10.,
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
        };
        separator(left + 22.);
        separator(right - 22.);
        let labels = rect.width() >= 816.;
        let wide = |label: &'static str| if labels { label } else { "" };
        let mut file_x = left + 28.;
        for (glyph, title, label, cmd) in [
            (Glyph::New, tr!(editor_new_shortcut), "", Action::New),
            (
                Glyph::Open,
                tr!(script_open_file_shortcut),
                tr!(open),
                Action::Open,
            ),
            (
                Glyph::Folder,
                tr!(script_open_folder_shortcut),
                "",
                Action::Folder,
            ),
            (
                Glyph::Save,
                tr!(script_save_shortcut),
                tr!(save),
                Action::Save,
            ),
            (
                Glyph::SaveAs,
                tr!(script_save_as_shortcut),
                "",
                Action::SaveAs,
            ),
            (
                Glyph::Search,
                tr!(script_quick_open_shortcut),
                "",
                Action::QuickOpen,
            ),
        ] {
            let label = wide(label);
            let width = if label.is_empty() { 30. } else { 72. };
            let rect = Rect::from_min_size(pos2(file_x, rect.center().y - 15.), vec2(width, 30.));
            if labeled_tool(ui, rect, glyph, title, label, false, idle).clicked() {
                action = Some(cmd);
            }
            file_x += width + 2.;
        }
        let menu = tool(
            ui,
            button(file_x + 15.),
            Glyph::More,
            tr!(more_actions),
            false,
            idle,
        );
        egui::Popup::menu(&menu).show(|ui| {
            for (name, key, cmd) in [
                (tr!(script_new_from_example), "", Action::Sample),
                (tr!(find), "Ctrl+F", Action::Find),
                (tr!(close_file), "Ctrl+W", Action::Close(self.current)),
            ] {
                if ui.add(Button::new(name).shortcut_text(key)).clicked() {
                    action = Some(cmd);
                    ui.close();
                }
            }
        });
        self.dispatch(action, output);
        let run_x = right - 44.;
        let can_start = idle
            && !capture_busy
            && !self.loader.pending()
            && !self.docs[self.current].text.trim().is_empty();
        let mut picker_right = run_x - 180.;
        let doc = &mut self.docs[self.current];
        if matches!(doc.syntax.request, Some(AfterCheck::Run { .. }))
            && shortcut(ui, Modifiers::SHIFT, Key::F5)
        {
            doc.syntax.request = None;
        }
        let breakpoint = tool(
            ui,
            button(run_x - 32.),
            Glyph::Breakpoint,
            tr!(toggle_breakpoint_f9),
            doc.breaks.contains(&doc.line),
            true,
        );
        if breakpoint.clicked() || shortcut(ui, Modifiers::NONE, Key::F9) {
            doc.toggle(doc.line, self.debugger.as_ref().and(self.running.as_ref()));
        }
        if tool(
            ui,
            button(run_x),
            Glyph::Check,
            tr!(check_syntax),
            false,
            idle,
        )
        .clicked()
        {
            self.layout.show_page(Page::Problems);
            doc.syntax.submit(AfterCheck::Report);
            ui.ctx().request_repaint();
        }
        if idle {
            let debug_width = if labels { 82. } else { 30. };
            let run_width = if labels { 68. } else { 30. };
            let debug_rect = Rect::from_min_size(
                pos2(run_x - 49. - debug_width, rect.center().y - 15.),
                vec2(debug_width, 30.),
            );
            let run_rect = Rect::from_min_size(
                pos2(debug_rect.left() - 2. - run_width, debug_rect.top()),
                vec2(run_width, 30.),
            );
            picker_right = run_rect.left() - 8.;
            let run = labeled_tool(
                ui,
                run_rect,
                Glyph::Run,
                tr!(script_run_shortcut),
                wide(tr!(run)),
                false,
                can_start,
            )
            .clicked()
                || shortcut(ui, Modifiers::COMMAND, Key::F5);
            let debug = labeled_tool(
                ui,
                debug_rect,
                Glyph::Debug,
                tr!(debug_f5),
                wide(tr!(script_debug)),
                false,
                can_start,
            )
            .clicked()
                || shortcut(ui, Modifiers::NONE, Key::F5);
            if can_start && (run || debug) {
                self.layout.query_finished();
                doc.syntax.submit(AfterCheck::Run { debug });
                ui.ctx().request_repaint();
            }
        } else if let Some(run) = &mut self.running {
            let run_x = run_x - 63.;
            if tool(
                ui,
                button(run_x),
                Glyph::Cancel,
                tr!(script_cancel_shortcut),
                false,
                true,
            )
            .clicked()
                || shortcut(ui, Modifiers::SHIFT, Key::F5)
            {
                run.control.cancel();
            }
            if tool(
                ui,
                button(run_x - 31.),
                Glyph::Stop,
                tr!(stop_and_save_recording),
                false,
                run.recording,
            )
            .clicked()
            {
                run.control.stop();
            }
            let paused = run.control.paused();
            if tool(
                ui,
                button(run_x - 62.),
                Glyph::Step,
                tr!(step_f10),
                false,
                paused,
            )
            .clicked()
                || (paused && shortcut(ui, Modifiers::NONE, Key::F10))
            {
                run.paused = None;
                run.control.step();
            }
            if paused {
                if tool(
                    ui,
                    button(run_x - 93.),
                    Glyph::Run,
                    tr!(resume_f5),
                    false,
                    true,
                )
                .clicked()
                    || shortcut(ui, Modifiers::NONE, Key::F5)
                {
                    run.paused = None;
                    run.control.resume();
                }
            } else if tool(
                ui,
                button(run_x - 93.),
                Glyph::Pause,
                tr!(pause),
                false,
                self.debugger.is_some(),
            )
            .clicked()
            {
                run.control.step();
            }
        }
        let width = (picker_right - file_x - 38.).min(420.);
        let mut middle = Rect::from_min_size(
            pos2(picker_right - width, rect.center().y - 13.),
            vec2(width, 26.),
        );
        let mut config = area(ui, "run-config", middle);
        if self.is_running() {
            config.disable();
        }
        config.spacing_mut().interact_size.y = 26.;
        let doc = &mut self.docs[self.current];
        {
            let w = (width * 0.53).min(220.);
            let mut preset = area(
                &mut config,
                "choice",
                Rect::from_min_size(middle.min, vec2(w, middle.height())),
            );
            let selected = doc
                .choices
                .get(doc.preset)
                .map(String::as_str)
                .unwrap_or(tr!(script_select_preset));
            if doc.choices.is_empty() {
                preset.disable();
            }
            egui::ComboBox::from_id_salt("preset")
                .width(w)
                .truncate()
                .selected_text(selected)
                .show_ui(&mut preset, |ui| {
                    ui.set_max_width(320.);
                    for (i, name) in doc.choices.iter().enumerate() {
                        ui.selectable_value(&mut doc.preset, i, name);
                    }
                })
                .response
                .on_hover_text(selected);
            middle.min.x += w + 7.;
        }
        config
            .place(
                middle,
                TextEdit::singleline(&mut self.arguments)
                    .hint_text(tr!(run_arguments))
                    .align(Align2::LEFT_CENTER)
                    .desired_width(middle.width()),
            )
            .on_hover_text("seconds=3; x=20");
    }
}
