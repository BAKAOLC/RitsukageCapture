use super::*;

#[derive(Default)]
pub(super) struct QuickFiles {
    scanning: Option<Receiver<Vec<PathBuf>>>,
    paths: Vec<(PathBuf, String)>,
}

impl QuickFiles {
    fn scan(root: Option<PathBuf>) -> Self {
        let Some(root) = root else {
            return Self::default();
        };
        let (tx, rx) = sync_channel(12);
        let result = thread::Builder::new()
            .name("script-search".into())
            .spawn(move || {
                let mut folders = vec![root];
                while let Some(path) = folders.pop() {
                    let mut files = Vec::new();
                    if let Ok(entries) = loading::folder_entries(&path) {
                        for (path, directory) in entries {
                            if path
                                .file_name()
                                .is_some_and(|s| s.to_string_lossy().starts_with('.'))
                            {
                                continue;
                            }
                            if directory {
                                folders.push(path);
                            } else {
                                files.push(path);
                            }
                        }
                    }
                    if tx.send(files).is_err() {
                        break;
                    }
                }
            });
        Self {
            scanning: result.ok().map(|_| rx),
            paths: Vec::new(),
        }
    }

    fn update(&mut self, ui: &Ui) {
        let Some(rx) = &self.scanning else { return };
        for _ in 0..24 {
            match rx.try_recv() {
                Ok(paths) => self.paths.extend(paths.into_iter().map(|path| {
                    let key = path.to_string_lossy().to_lowercase();
                    (path, key)
                })),
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.scanning = None;
                    return;
                }
            }
        }
        ui.ctx().request_repaint_after(Duration::from_millis(30));
    }
}

impl Workbench {
    pub(in crate::script) fn loaded_folder(
        &mut self,
        path: PathBuf,
        files: Vec<(PathBuf, bool)>,
        expand: bool,
    ) {
        if !expand {
            self.tree.clear();
            self.root = Some(path.clone());
            self.sidebar = true;
            self.query_finished();
        }
        self.tree.insert(path, files);
    }
}

fn file_title(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
fn open_row(ui: &mut Ui, editor: &ScriptTool, index: usize, tabs: bool) -> Option<Action> {
    let doc = &editor.docs[index];
    let selected = editor.current == index;
    let idle = !editor.is_running();
    let name = doc.name();
    let size = if tabs {
        let width = ui
            .painter()
            .layout_no_wrap(
                name.clone(),
                FontId::proportional(13.),
                Color32::PLACEHOLDER,
            )
            .size()
            .x;
        vec2((width + 62.).clamp(115., 216.), 34.)
    } else {
        vec2(ui.available_width(), 28.)
    };
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if selected && editor.layout.selected != Some(doc.id) {
        ui.scroll_to_rect(rect, None);
    }
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let mut target = rect;
    target.max.x -= 26.;
    let id = ui.make_persistent_id(doc.id);
    let hit = ui.interact(target, id, Sense::click());
    let close_rect = Rect::from_center_size(rect.right_center() - vec2(14., 0.), vec2(21., 21.));
    let close = ui.interact(
        close_rect,
        id.with("close"),
        if idle { Sense::click() } else { Sense::hover() },
    );
    let p = ui.painter();
    let v = ui.visuals();
    let hot = hit.hovered() || close.hovered();
    if selected {
        let color = if tabs {
            v.panel_fill
        } else {
            v.hyperlink_color.gamma_multiply(0.12)
        };
        p.rect_filled(rect, 0., color);
        if tabs {
            p.hline(rect.x_range(), rect.top() + 1., (2., v.hyperlink_color));
        }
    } else if hot {
        p.rect_filled(rect, 0., v.widgets.hovered.weak_bg_fill);
    }
    if tabs {
        p.vline(
            rect.right(),
            rect.y_range(),
            v.widgets.noninteractive.bg_stroke,
        );
    }
    let ink = if selected || hot {
        v.text_color()
    } else {
        v.weak_text_color()
    };
    draw(
        ui,
        rect.left_center() + vec2(16., 0.),
        Glyph::File,
        if selected { v.hyperlink_color } else { ink },
    );
    target.min.x += 31.;
    caption(ui, target, name, 13., ink);
    if idle && close.hovered() {
        p.rect_filled(close_rect, 4., v.widgets.hovered.weak_bg_fill);
    }
    if doc.modified && (!idle || !close.hovered()) {
        p.circle_filled(close_rect.center(), 3.5, ink);
    } else if idle && (selected || hot) {
        draw(ui, close_rect.center(), Glyph::Close, ink);
    }
    let mut action = hit.clicked().then_some(Action::Select(index));
    if idle && (close.on_hover_text(tr!(close_file)).clicked() || hit.middle_clicked()) {
        action = Some(Action::Close(index));
    }
    hit.context_menu(|ui| {
        for (name, command, enabled) in [
            (tr!(close_file), Action::Close(index), idle),
            (
                tr!(close_other_tabs),
                Action::CloseMany { keep: Some(index) },
                idle && editor.docs.len() > 1,
            ),
            (tr!(close_all_tabs), Action::CloseMany { keep: None }, idle),
        ] {
            if ui.add_enabled(enabled, Button::new(name)).clicked() {
                action = Some(command);
                ui.close();
            }
        }
        if let Some(path) = &doc.path {
            ui.separator();
            if ui.button(tr!(copy_path)).clicked() {
                ui.ctx().copy_text(path.display().to_string());
                ui.close();
            }
            if ui.button(tr!(show_in_folder)).clicked() {
                action = Some(Action::Reveal(path.clone()));
                ui.close();
            }
        }
    });
    if let Some(path) = &doc.path {
        hit.on_hover_text(path.display().to_string());
    }
    action
}

fn tree_rows(
    ui: &mut Ui,
    layout: &Workbench,
    path: &Path,
    depth: usize,
    selected: Option<&Path>,
) -> Option<(PathBuf, bool)> {
    let rows = layout.tree.get(path)?;
    let mut click = None;
    for (child, dir) in rows {
        let (row, res) = ui.allocate_exact_size(vec2(ui.available_width(), 26.), Sense::click());
        let expanded = *dir && layout.tree.contains_key(child);
        if ui.is_rect_visible(row) {
            let ink = ui.visuals().text_color();
            let accent = ui.visuals().hyperlink_color;
            if selected == Some(child.as_path()) {
                ui.painter()
                    .rect_filled(row, 0., accent.gamma_multiply(0.12));
            } else if res.hovered() {
                ui.painter()
                    .rect_filled(row, 0., ui.visuals().widgets.hovered.weak_bg_fill);
            }
            let offset = (depth as f32 * 13.).min((row.width() - 95.).max(0.));
            let center = row.left_center() + vec2(offset + 12., 0.);
            if *dir {
                draw(
                    ui,
                    center,
                    if expanded { Glyph::Down } else { Glyph::Right },
                    ink,
                );
            }
            draw(
                ui,
                center + vec2(16., 0.),
                if *dir { Glyph::Folder } else { Glyph::File },
                if *dir { ink } else { accent },
            );
            caption(
                ui,
                Rect::from_min_max(row.min + vec2(offset + 42., 0.), row.max),
                file_title(child),
                12.5,
                ink,
            );
            if res.on_hover_text(child.display().to_string()).clicked() {
                click = Some((child.clone(), *dir));
            }
        }
        if expanded {
            if let Some(next) = tree_rows(ui, layout, child, depth + 1, selected) {
                click = Some(next);
            }
        }
    }
    click
}

impl ScriptTool {
    pub(super) fn explorer(&mut self, ui: &mut Ui, output: &Path) {
        let rect = ui.max_rect();
        strip(ui, rect);
        let mut action = None;
        let mut expand = None;
        let locked = self.is_running();
        let ink = ui.visuals().text_color();
        let muted = ui.visuals().weak_text_color();
        ui.spacing_mut().item_spacing = vec2(0., 0.);
        ScrollArea::vertical()
            .id_salt("files")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let (head, hit) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::click());
                draw(
                    ui,
                    head.left_center() + vec2(13., 0.),
                    if self.layout.open_files {
                        Glyph::Down
                    } else {
                        Glyph::Right
                    },
                    muted,
                );
                caption(
                    ui,
                    Rect::from_min_max(head.min + vec2(28., 0.), head.max - vec2(32., 0.)),
                    tr!(open_editors).into(),
                    12.,
                    muted,
                );
                if hit.clicked() {
                    self.layout.open_files = !self.layout.open_files;
                }
                if tool(
                    ui,
                    Rect::from_center_size(head.right_center() - vec2(17., 0.), vec2(26., 26.)),
                    Glyph::New,
                    tr!(editor_new_shortcut),
                    false,
                    !locked,
                )
                .clicked()
                {
                    action = Some(Action::New);
                }
                if self.layout.open_files {
                    for i in 0..self.docs.len() {
                        if let Some(op) = open_row(ui, self, i, false) {
                            action = Some(op);
                        }
                    }
                    ui.add_space(8.);
                }
                let (head, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover());
                ui.painter().hline(
                    head.x_range(),
                    head.top(),
                    ui.visuals().widgets.noninteractive.bg_stroke,
                );
                let button = |offset| {
                    Rect::from_center_size(head.right_center() - vec2(offset, 0.), vec2(26., 26.))
                };
                if let Some(root) = &self.layout.root {
                    caption(
                        ui,
                        Rect::from_min_max(head.min + vec2(10., 0.), head.max - vec2(59., 0.)),
                        file_title(root),
                        12.5,
                        ink,
                    );
                    if tool(
                        ui,
                        button(46.),
                        Glyph::Refresh,
                        tr!(refresh),
                        false,
                        !locked,
                    )
                    .clicked()
                    {
                        expand = Some((root.clone(), true));
                    }
                    if tool(
                        ui,
                        button(17.),
                        Glyph::Open,
                        tr!(script_open_folder_dialog),
                        false,
                        !locked,
                    )
                    .clicked()
                    {
                        action = Some(Action::Folder);
                    }
                    if let Some((path, is_dir)) = tree_rows(
                        ui,
                        &self.layout,
                        root,
                        0,
                        self.docs[self.current].path.as_deref(),
                    ) {
                        if is_dir {
                            expand = Some((path, false));
                        } else {
                            action = Some(Action::Load(path));
                        }
                    }
                } else {
                    caption(
                        ui,
                        Rect::from_min_max(head.min + vec2(12., 0.), head.max),
                        tr!(workspace).into(),
                        12.,
                        muted,
                    );
                    let (row, hit) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 30.), Sense::click());
                    let background = if hit.hovered() && !locked {
                        ui.visuals().widgets.hovered.weak_bg_fill
                    } else {
                        ui.visuals().widgets.inactive.weak_bg_fill
                    };
                    ui.painter()
                        .rect_filled(row.shrink2(vec2(10., 0.)), 4., background);
                    ui.painter().text(
                        row.center(),
                        Align2::CENTER_CENTER,
                        tr!(script_open_folder_dialog),
                        FontId::proportional(13.),
                        if locked { muted } else { ink },
                    );
                    if !locked && hit.on_hover_text("Ctrl+Shift+O").clicked() {
                        action = Some(Action::Folder);
                    }
                }
            });
        if let Some((path, refresh)) = expand {
            if refresh || self.layout.tree.remove(&path).is_none() {
                self.loader.enqueue(path, !refresh, None);
            }
        }
        self.dispatch(action, output);
    }

    pub(super) fn tabs(&mut self, ui: &mut Ui, output: &Path) {
        let rect = ui.max_rect();
        strip(ui, rect);
        let mut list = area(ui, "files", rect);
        list.spacing_mut().item_spacing = vec2(0., 0.);
        let mut action = None;
        ScrollArea::horizontal()
            .id_salt("tabs")
            .auto_shrink([false, false])
            .show(&mut list, |ui| {
                ui.horizontal(|ui| {
                    for i in 0..self.docs.len() {
                        if let Some(op) = open_row(ui, self, i, true) {
                            action = Some(op);
                        }
                    }
                });
            });
        self.dispatch(action, output);
    }

    pub(super) fn breadcrumb(&mut self, ui: &mut Ui, output: &Path) -> Option<CCursorRange> {
        let rect = ui.max_rect();
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 0.5,
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        if let Some(mode) = self.layout.query {
            return self.prompt(ui, mode, output);
        }
        let doc = &self.docs[self.current];
        let file = doc.name();
        let muted = ui.visuals().weak_text_color();
        let ink = ui.visuals().text_color();
        let mut x = rect.left() + 12.;
        let end = rect.right() - 36.;
        if let Some(parent) = doc.path.as_deref().and_then(Path::parent) {
            let parent = parent
                .strip_prefix(self.layout.root.as_deref().unwrap_or(parent))
                .ok()
                .filter(|p| !p.as_os_str().is_empty())
                .map_or_else(|| file_title(parent), |p| p.display().to_string());
            let width = ui
                .painter()
                .layout_no_wrap(parent.clone(), FontId::proportional(12.), muted)
                .size()
                .x
                .min(rect.width() * 0.43);
            caption(
                ui,
                Rect::from_min_size(pos2(x, rect.top()), vec2(width, rect.height())),
                parent,
                12.,
                muted,
            );
            x += width + 11.;
            draw(ui, pos2(x, rect.center().y), Glyph::Right, muted);
            x += 11.;
        }
        caption(
            ui,
            Rect::from_min_max(pos2(x, rect.top()), pos2(end, rect.bottom())),
            file,
            12.,
            ink,
        );
        let hit = ui.interact(
            Rect::from_min_max(rect.min, pos2(end, rect.bottom())),
            ui.make_persistent_id("jump-file"),
            Sense::click(),
        );
        if hit
            .on_hover_text(doc.path.as_ref().map_or_else(
                || tr!(script_quick_open_shortcut).to_owned(),
                |p| p.display().to_string(),
            ))
            .clicked()
            && !self.is_running()
        {
            self.layout.query(Query::File);
        }
        let search = Rect::from_center_size(rect.right_center() - vec2(17., 0.), vec2(24., 24.));
        if tool(
            ui,
            search,
            Glyph::Search,
            tr!(script_find_shortcut),
            false,
            !self.is_running(),
        )
        .clicked()
        {
            self.layout.query(Query::Find);
        }
        None
    }

    fn prompt(&mut self, ui: &mut Ui, mode: Query, output: &Path) -> Option<CCursorRange> {
        let rect = ui.max_rect();
        let text = match mode {
            Query::Line => tr!(go_to_line),
            Query::Find => tr!(find),
            Query::File => tr!(quick_open),
        };
        let mut close = shortcut(ui, Modifiers::NONE, Key::Escape);
        let input_id = ui.make_persistent_id("script-query");
        let focused = ui.memory(|m| m.has_focus(input_id));
        let mut prev = focused && shortcut(ui, Modifiers::SHIFT, Key::Enter);
        let mut enter = focused && shortcut(ui, Modifiers::NONE, Key::Enter);
        let up = mode == Query::File && focused && shortcut(ui, Modifiers::NONE, Key::ArrowUp);
        let down = mode == Query::File && focused && shortcut(ui, Modifiers::NONE, Key::ArrowDown);
        let n = if mode == Query::Find { 3. } else { 1. };
        let width = (rect.width() - 102. - n * 28.).min(460.);
        let box_rect = Rect::from_min_size(rect.min + vec2(90., 4.), vec2(width, 26.));
        caption(
            ui,
            Rect::from_min_max(
                rect.min + vec2(11., 0.),
                pos2(box_rect.left(), rect.bottom()),
            ),
            text.into(),
            12.,
            ui.visuals().text_color(),
        );
        if self.layout.focus_input && mode == Query::Line {
            self.layout.input = self.docs[self.current].line.to_string();
        }
        let response = ui.place(
            box_rect,
            TextEdit::singleline(&mut self.layout.input)
                .id(input_id)
                .desired_width(width),
        );
        if std::mem::take(&mut self.layout.focus_input) {
            response.request_focus();
            let mut state = TextEdit::load_state(ui.ctx(), input_id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::end_of_str(&self.layout.input),
            )));
            state.store(ui.ctx(), input_id);
        }
        if response.changed() {
            self.layout.found = true;
            self.layout.choice = 0;
        }
        let button = |i: f32| {
            Rect::from_center_size(
                rect.right_center() - vec2(17. + i * 28., 0.),
                vec2(24., 24.),
            )
        };
        close |= tool(ui, button(0.), Glyph::Close, tr!(close_esc), false, true).clicked();
        if mode == Query::Find {
            prev |= tool(ui, button(2.), Glyph::Prev, tr!(previous), false, true).clicked();
            enter |= tool(ui, button(1.), Glyph::Next, tr!(next), false, true).clicked();
        } else if mode == Query::File && !close {
            let query = self.layout.input.trim().to_lowercase();
            let root = self.layout.root.as_deref();
            let quick = self
                .layout
                .quick_files
                .get_or_insert_with(|| QuickFiles::scan(root.map(Path::to_owned)));
            quick.update(ui);
            let mut picks = Vec::new();
            let path_label = |p: &Path| {
                root.and_then(|base| p.strip_prefix(base).ok())
                    .unwrap_or(p)
                    .display()
                    .to_string()
            };
            for (i, doc) in self.docs.iter().enumerate() {
                let name = doc.name();
                let label = doc.path.as_deref().map_or_else(|| name.clone(), path_label);
                if name.to_lowercase().contains(&query) || label.to_lowercase().contains(&query) {
                    picks.push((label, Action::Select(i)));
                }
            }
            for (path, key) in &quick.paths {
                if picks.len() >= 60 {
                    break;
                }
                if key.contains(&query)
                    && !self.docs.iter().any(|doc| doc.path.as_ref() == Some(path))
                {
                    picks.push((path_label(path), Action::Load(path.clone())));
                }
            }
            self.layout.found = !picks.is_empty() || quick.scanning.is_some();
            let last = picks.len().saturating_sub(1);
            let index = &mut self.layout.choice;
            if up {
                *index = index.saturating_sub(1);
            } else if down {
                *index += 1;
            }
            *index = (*index).min(last);
            let mut chosen = (enter && !picks.is_empty()).then_some(*index);
            let popup = egui::Popup::new(
                input_id.with("matches"),
                ui.ctx().clone(),
                box_rect,
                ui.layer_id(),
            )
            .width(box_rect.width())
            .show(|ui| {
                if picks.is_empty() {
                    ui.weak(if quick.scanning.is_some() {
                        tr!(editor_scan_in_progress)
                    } else {
                        tr!(script_no_matching_files)
                    });
                } else {
                    ScrollArea::vertical().max_height(256.).show(ui, |ui| {
                        for (i, (name, _)) in picks.iter().enumerate() {
                            let item = ui.add(
                                Button::selectable(i == *index, name)
                                    .truncate()
                                    .min_size(vec2(ui.available_width(), 26.)),
                            );
                            if i == *index && (up || down || response.changed()) {
                                item.scroll_to_me(None);
                            }
                            if item.on_hover_text(name).clicked() {
                                chosen = Some(i);
                            }
                        }
                    });
                }
            });
            if let Some(index) = chosen {
                self.dispatch(Some(picks.swap_remove(index).1), output);
                close = true;
            } else if !response.gained_focus()
                && response.clicked_elsewhere()
                && popup.is_some_and(|result| result.response.clicked_elsewhere())
            {
                close = true;
            }
        }
        let doc = &self.docs[self.current];
        let mut selection = None;
        if !close && (enter || prev) {
            match mode {
                Query::Line => {
                    let value = self.layout.input.trim().trim_start_matches(':');
                    let (line, column) = value.split_once(':').unwrap_or((value, "1"));
                    if let (Ok(line), Ok(column)) =
                        (line.trim().parse::<usize>(), column.trim().parse::<usize>())
                    {
                        selection = Some(doc.resolve_cursor(line.max(1), column.max(1)));
                        close = true;
                    } else {
                        self.layout.found = false;
                    }
                }
                Query::Find => {
                    selection = doc.find(ui, &self.layout.input, prev);
                    self.layout.found = selection.is_some();
                }
                Query::File => {}
            }
            if !close {
                response.request_focus();
            }
        }
        if !self.layout.found {
            ui.painter().rect_stroke(
                box_rect.shrink(1.),
                3.,
                (1., ui.visuals().error_fg_color),
                egui::StrokeKind::Inside,
            );
        }
        if close {
            self.layout.query_finished();
            ui.memory_mut(|m| m.request_focus(doc.id));
        }
        selection
    }
}
