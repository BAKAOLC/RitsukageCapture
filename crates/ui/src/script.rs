mod code;
mod debug;
mod icons;
mod loading;
mod workbench;
use eframe::egui::{self, Color32, FontId, Key, Modifiers, RichText, Ui};
use loading::AfterCheck;
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult};
use ritsukage_scripting_core::{check_source, Control, Event, ScriptError, ScriptRun};
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{sync_channel, Receiver},
    thread::{self, JoinHandle},
    time::Duration,
};
use workbench::{Page, Workbench};

fn template() -> String {
    r#"preset "$name" {
    area screen(0, 0, 640, 360);
    record { fps 20; scale 1; format Gif; }
    save to "./captures" as "{preset}-{timestamp}.{ext}";
    script {
        select();
        start();
        wait(params.number("seconds", 3));
        stop();
        print(status().output);
    }
}
"#
    .replace("$name", tr!(three_second_recording))
}

fn suggestions() -> impl Iterator<Item = (&'static str, &'static str)> {
    [
        ("select()", tr!(select_preset_area)),
        ("start()", tr!(start_recording)),
        ("stop()", tr!(stop_and_save)),
        ("cancel()", tr!(cancel_recording)),
        ("wait(", tr!(seconds)),
        ("waitUntil(", tr!(script_predicate_timeout_parameters)),
        ("status()", tr!(recording_status)),
        ("capture.save(", tr!(script_path_options_parameters)),
        ("params.get(", tr!(name)),
        ("params.number(", tr!(script_name_default_parameters)),
        ("params.string(", tr!(script_name_default_parameters)),
        ("params.boolean(", tr!(script_name_default_parameters)),
        ("print(", tr!(write_to_log)),
        ("assert(", tr!(condition)),
        ("breakpoint()", tr!(pause_debugger)),
        ("result.ok(", tr!(return_value)),
        ("OutputFormat.Gif", "GIF"),
        ("OutputFormat.APng", "APNG"),
        ("OutputFormat.WebP", "WebP"),
        ("preset ", tr!(script_preset_name)),
        ("area screen(", tr!(script_region_parameters)),
        ("area client(", tr!(script_region_parameters)),
        ("record { ", tr!(recording_options)),
        ("script {", tr!(script)),
    ]
    .into_iter()
}

struct Document {
    id: egui::Id,
    untitled: usize,
    column: usize,
    diagnostic: Option<ScriptError>,
    path: Option<PathBuf>,
    text: String,
    modified: bool,
    choices: Vec<String>,
    preset: usize,
    line: usize,
    breaks: BTreeSet<usize>,
    marker: Option<(usize, usize)>,
    syntax: loading::Syntax,
    highlight: Option<(bool, egui::text::LayoutJob)>,
    completion: Option<code::Completion>,
}
impl Document {
    fn new(path: Option<PathBuf>, text: String) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        let mut doc = Self {
            id: egui::Id::unique((
                "script-buffer",
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            )),
            untitled: 1,
            column: 1,
            diagnostic: None,
            path,
            text,
            modified: false,
            choices: vec![],
            preset: 0,
            line: 1,
            breaks: BTreeSet::new(),
            marker: None,
            syntax: loading::Syntax::default(),
            highlight: None,
            completion: None,
        };
        doc.apply_check(check_source(
            &doc.text,
            doc.path.as_deref().unwrap_or(Path::new("new.rgpreset")),
        ));
        doc
    }
    fn name(&self) -> String {
        if let Some(name) = self.path.as_deref().and_then(Path::file_name) {
            return name.to_string_lossy().into_owned();
        }
        let title = tr!(untitled);
        if self.untitled > 1 {
            format!("{title} {}", self.untitled)
        } else {
            title.into()
        }
    }
    fn problem_position(&self) -> Option<(usize, usize)> {
        let problem = self.diagnostic.as_ref()?.diagnostic()?;
        Some((problem.line, problem.column))
    }
    fn save(&mut self, save_as: bool, output: &Path) -> Result<bool, String> {
        let path = if !save_as && self.path.is_some() {
            self.path.clone()
        } else {
            let initial = self
                .path
                .clone()
                .unwrap_or_else(|| PathBuf::from(format!("{}.rgpreset", self.name())));
            dialog()
                .set_directory(
                    initial
                        .parent()
                        .filter(|v| !v.as_os_str().is_empty())
                        .unwrap_or(output),
                )
                .set_file_name(initial.file_name().unwrap_or_default().to_string_lossy())
                .save_file()
        };
        if let Some(path) = path {
            fs::write(&path, &self.text).map_err(|e| e.to_string())?;
            self.modified = false;
            if self.path.as_ref() != Some(&path) {
                self.path = Some(path);
                self.schedule_check();
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }
    fn toggle(&mut self, line: usize, debugger: Option<&Running>) {
        if !self.breaks.remove(&line) {
            self.breaks.insert(line);
        }
        if let Some(run) = debugger {
            if let Some((origin, path)) = &run.editor {
                if self.id == *origin {
                    run.control.set_breakpoints(path, self.breaks.clone());
                }
            }
        }
    }
    fn confirm_close(&mut self, output: &Path) -> bool {
        if !self.modified {
            return true;
        }
        let save = tr!(save);
        let discard = tr!(discard);
        let answer = MessageDialog::new()
            .set_title(tr!(close_script))
            .set_description(tr!(script_confirm_save_changes, self.name()))
            .set_buttons(MessageButtons::YesNoCancelCustom(
                save.into(),
                discard.into(),
                tr!(cancel).into(),
            ))
            .show();
        if answer == MessageDialogResult::No
            || answer == MessageDialogResult::Custom(discard.into())
        {
            return true;
        }
        if answer != MessageDialogResult::Yes && answer != MessageDialogResult::Custom(save.into())
        {
            return false;
        }
        match self.save(false, output) {
            Ok(saved) => saved,
            Err(error) => {
                MessageDialog::new()
                    .set_title(tr!(save_failed))
                    .set_level(rfd::MessageLevel::Error)
                    .set_description(error)
                    .show();
                false
            }
        }
    }
}

fn dialog() -> FileDialog {
    FileDialog::new()
        .add_filter(tr!(presets_and_scripts), &["rgpreset", "rgs", "json"])
        .add_filter(tr!(recording_presets), &["rgpreset"])
        .add_filter(tr!(scripts), &["rgs"])
        .add_filter(tr!(json_tasks), &["json"])
}

fn shortcut(ui: &Ui, m: Modifiers, key: Key) -> bool {
    ui.input_mut(|i| {
        let Some(index) = i.events.iter().position(|event| {
            matches!(event, egui::Event::Key { key: k, modifiers, pressed: true, .. }
                if *k == key && modifiers.matches_exact(m))
        }) else {
            return false;
        };
        i.events.remove(index);
        true
    })
}

struct Running {
    parameter_session: String,
    control: Control,
    worker: JoinHandle<Result<serde_json::Value, ScriptError>>,
    editor: Option<(egui::Id, PathBuf)>,
    events: Receiver<Event>,
    recording: bool,
    paused: Option<usize>,
}
impl Drop for ScriptTool {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(super) struct ScriptTool {
    docs: Vec<Document>,
    current: usize,
    layout: Workbench,
    loader: loading::Loader,
    log: VecDeque<String>,
    running: Option<Running>,
    preset_name: Option<String>,
    preset_error: Option<String>,
    debugger: Option<debug::Snapshot>,
    arguments: String,
    failed: bool,
}

impl Default for ScriptTool {
    fn default() -> Self {
        Self {
            docs: vec![Document::new(None, String::new())],
            current: 0,
            layout: Workbench::default(),
            loader: loading::Loader::default(),
            log: VecDeque::new(),
            running: None,
            preset_name: None,
            preset_error: None,
            debugger: None,
            arguments: String::new(),
            failed: false,
        }
    }
}

impl ScriptTool {
    pub(super) fn open(&mut self, path: &Path) -> Result<(), String> {
        if self.is_running() {
            return Err(tr!(stop_the_script_first).into());
        }
        fs::metadata(path).map_err(|e| e.to_string())?;
        self.queue_file(path.to_owned(), None);
        Ok(())
    }
    pub(super) fn confirm_close(&mut self, output: &Path) -> bool {
        for (index, doc) in self.docs.iter_mut().enumerate() {
            if !doc.confirm_close(output) {
                self.current = index;
                return false;
            }
        }
        true
    }
    pub(super) fn close_editor(&mut self) {
        self.cancel();
        self.docs = vec![Document::new(None, String::new())];
        self.current = 0;
        self.layout = Workbench::default();
        self.loader = loading::Loader::default();
        self.log.clear();
        self.arguments.clear();
        self.failed = false;
    }
    fn close_tab(&mut self, index: usize, output: &Path) -> bool {
        if !self.docs[index].confirm_close(output) {
            self.current = index;
            return false;
        }
        self.docs.remove(index);
        if self.current > index {
            self.current -= 1;
        }
        if self.docs.is_empty() {
            self.docs.push(Document::new(None, String::new()));
        }
        self.current = self.current.min(self.docs.len() - 1);
        true
    }
    pub(super) fn is_running(&self) -> bool {
        self.running.is_some()
    }
    pub(super) fn preset_name(&self) -> Option<&str> {
        self.running.as_ref().and(self.preset_name.as_deref())
    }
    pub(super) fn append_streams(&self, streams: &mut Vec<serde_json::Value>) {
        if let Some(run) = &self.running {
            run.control.append_streams(streams);
        }
    }
    pub(super) fn cancel(&self) {
        if let Some(run) = &self.running {
            run.control.cancel();
        }
    }
    fn message(&mut self, line: String) {
        if self.log.len() >= 200 {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }
    fn error(&mut self, line: String) {
        self.failed = true;
        self.layout.show_page(Page::Output);
        self.message(line);
    }

    fn reveal_error(&mut self, editor: (egui::Id, PathBuf), error: ScriptError) {
        let Some(diagnostic) = error.diagnostic() else {
            return;
        };
        let (origin, source) = editor;
        let Some(index) = self.docs.iter().position(|doc| doc.id == origin) else {
            return;
        };
        if let Some(module) = diagnostic
            .file
            .as_deref()
            .filter(|file| *file != source.as_path())
        {
            self.queue_file(module.to_owned(), Some(error));
        } else {
            self.current = index;
            self.docs[index].show_error(error);
        }
    }

    pub(super) fn poll(&mut self) -> Vec<PathBuf> {
        let mut saved = Vec::new();
        let Some(mut running) = self.running.take() else {
            return saved;
        };
        let done = running.worker.is_finished();
        for event in running
            .events
            .try_iter()
            .take(if done { usize::MAX } else { 64 })
        {
            match event {
                Event::Saved(path) => {
                    self.message(tr!(review_saved_file, path.display()));
                    saved.push(path);
                }
                Event::Print(line) => {
                    if let Some(debugger) = &mut self.debugger {
                        debugger.print(&line);
                    }
                    self.message(line);
                }
                Event::Recording(active) => running.recording = active,
                Event::ErrorFrame {
                    file,
                    line,
                    column,
                    name,
                } => {
                    if let Some(debugger) = &mut self.debugger {
                        debugger.error_frame(file, line, column, name);
                    }
                }
                Event::Paused {
                    file,
                    line,
                    column,
                    locals,
                    frames,
                } => {
                    if !running.control.paused() {
                        continue;
                    }
                    running.paused = Some(line);
                    self.layout.show_page(Page::Variables);
                    let doc = &mut self.docs[self.current];
                    if doc.path.as_ref().is_none_or(|path| path == &file) {
                        doc.marker = Some((line, column));
                    }
                    if let Some(debugger) = &mut self.debugger {
                        debugger.pause(file, line, column, &locals, frames);
                    }
                    self.message(tr!(script_paused_with_locals, line, locals));
                }
            }
        }
        if done {
            let Ok(result) = running.worker.join() else {
                let message = tr!(script_worker_interrupted).to_owned();
                self.preset_error = Some(message.clone());
                self.error(message);
                return saved;
            };
            match result {
                Ok(value) if value.is_null() => self.message(tr!(finished).into()),
                Ok(value) => self.message(tr!(script_finished_with_value, value)),
                Err(err) if running.control.cancelled() => self.message(err.to_string()),
                Err(err) => {
                    let message = err.to_string();
                    if let Some(debugger) = &mut self.debugger {
                        debugger.fail(&err, &message);
                    }
                    if let Some(editor) = running.editor {
                        self.reveal_error(editor, err);
                    }
                    self.preset_error = Some(message.clone());
                    self.error(message);
                }
            }
        } else {
            self.running = Some(running);
        }
        saved
    }
    pub(super) fn stop(&mut self) {
        self.stop_preset();
    }

    pub(super) fn run_preset(
        &mut self,
        path: &Path,
        preset: Option<&str>,
        args: &[String],
        ctx: &egui::Context,
    ) -> Result<(), String> {
        if self.is_running() {
            return Err(tr!(script_already_running).into());
        }
        let source = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let choices = check_source(&source, path).map_err(|e| e.to_string())?;
        if preset.is_none() && choices.len() > 1 {
            return Err(tr!(cli_preset_name_required).into());
        }
        if let Some(name) = preset {
            if !choices.iter().any(|c| c == name) {
                return Err(tr!(script_preset_not_found, name));
            }
        }
        self.launch(
            path.to_owned(),
            source,
            preset
                .map(str::to_owned)
                .or_else(|| choices.into_iter().next()),
            args,
            None,
            ctx.clone(),
        )
        .map(|_| ())
    }
    fn start(&mut self, debug: bool, output: &Path, ctx: egui::Context) -> Result<(), String> {
        let doc = &mut self.docs[self.current];
        if doc.modified && doc.path.is_some() && !doc.save(false, output)? {
            return Ok(());
        }
        let path = doc
            .path
            .clone()
            .unwrap_or_else(|| output.join("new.rgpreset"));
        let source = doc.text.clone();
        let preset = doc.choices.get(doc.preset).cloned();
        let args: Vec<_> = self
            .arguments
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let debug_breaks = debug.then(|| (true, doc.breaks.clone()));
        let editor = (
            doc.id,
            std::path::absolute(&path).unwrap_or_else(|_| path.clone()),
        );
        self.layout.show_page(Page::Output);
        self.launch(path, source, preset, &args, debug_breaks, ctx)?
            .editor = Some(editor);
        Ok(())
    }
    fn launch(
        &mut self,
        path: PathBuf,
        source: String,
        preset: Option<String>,
        args: &[String],
        debug_breaks: Option<(bool, BTreeSet<usize>)>,
        ctx: egui::Context,
    ) -> Result<&mut Running, String> {
        let control = Control::default();
        control.track_streams();
        if !args.is_empty() {
            control.update_params(args).map_err(|e| e.to_string())?;
        }
        let debugger = debug_breaks.map(|(pause, breaks)| {
            control.set_breakpoints(&path, breaks);
            if pause {
                control.step();
            }
            debug::Snapshot::new(&path)
        });
        let preset_name = preset.clone();
        let run_control = control.clone();
        let (tx, rx) = sync_channel(128);
        let worker = thread::Builder::new()
            .name("script".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let job = ScriptRun {
                    path: &path,
                    source: &source,
                    preset: preset.as_deref(),
                    args: &[],
                    control: run_control,
                    breakpoints: BTreeSet::new(),
                };
                let result = job.execute(|event| {
                    if matches!(event, Event::Print(_)) {
                        let _ = tx.try_send(event);
                    } else {
                        let _ = tx.send(event);
                    }
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                });
                ctx.request_repaint_of(egui::ViewportId::ROOT);
                result
            })
            .map_err(|e| e.to_string())?;
        self.failed = false;
        self.log.clear();
        self.preset_name = preset_name;
        self.preset_error = None;
        self.debugger = debugger;
        Ok(self.running.insert(Running {
            parameter_session: debug::session_id(),
            control,
            worker,
            editor: None,
            events: rx,
            recording: false,
            paused: None,
        }))
    }
}

fn highlight(ui: &Ui, mut text: &str) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let dark = ui.visuals().dark_mode;
    let fg = ui.visuals().text_color();
    let keyword = if dark {
        Color32::from_rgb(146, 186, 255)
    } else {
        Color32::from_rgb(29, 80, 176)
    };
    let string = if dark {
        Color32::from_rgb(176, 215, 162)
    } else {
        Color32::from_rgb(24, 116, 73)
    };
    let number = if dark {
        Color32::from_rgb(241, 177, 108)
    } else {
        Color32::from_rgb(165, 80, 14)
    };
    while let Some(ch) = text.chars().next() {
        let (len, color) = if text.starts_with("//") || ch == '#' {
            (
                text.find('\n').unwrap_or(text.len()),
                ui.visuals().weak_text_color(),
            )
        } else if text.starts_with("/*") {
            (
                text.find("*/").map_or(text.len(), |i| i + 2),
                ui.visuals().weak_text_color(),
            )
        } else if ch == '\'' || ch == '"' {
            let mut escape = false;
            let mut end = text.len();
            for (i, c) in text.char_indices().skip(1) {
                if !escape && c == ch {
                    end = i + 1;
                    break;
                }
                escape = !escape && c == '\\';
            }
            (end, string)
        } else if ch.is_alphanumeric() || ch == '_' {
            let len = text
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(text.len());
            let color = match &text[..len] {
                "let" | "const" | "fn" | "function" | "return" | "if" | "else" | "while"
                | "for" | "preset" | "script" | "area" | "source" | "window" | "record"
                | "save" | "to" | "as" | "follow" | "break" | "continue" | "true" | "false"
                | "null" => keyword,
                _ if ch.is_ascii_digit() => number,
                _ => fg,
            };
            (len, color)
        } else {
            (ch.len_utf8(), fg)
        };
        job.append(
            &text[..len],
            0.,
            egui::TextFormat {
                font_id: FontId::monospace(14.),
                color,
                line_height: Some(20.),
                ..Default::default()
            },
        );
        text = &text[len..];
    }
    job
}
