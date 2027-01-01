//! One application owns the desktop surface. An explicit CLI session only owns
//! its source, recording options and job. It never installs a second tray icon.
use super::*;
use crate::actions::{ActionState, SessionAction, SessionCapture};
use std::collections::BTreeMap;
use std::sync::mpsc::Sender;

pub(super) const DEFAULT: &str = "interactive";

#[derive(Default)]
pub(super) struct Tasks {
    jobs: BTreeMap<String, Job>,
    pub(super) workspace: Option<std::sync::Arc<review::Workspace>>,
    sessions: BTreeMap<String, Session>,
    sequence: u64,
    auto_close: bool,
    foreground: Option<Box<Foreground>>,
}

// The selection overlay and tool windows are exclusive. Borrow them for a
// task without copying the dashboard's devices, textures or recording state.
struct Foreground {
    id: String,
    one_shot: bool,
    closing: bool,
    settings: Settings,
    recorder: recorder::Recorder,
    target: Target,
    hidden: bool,
    output: Option<PathBuf>,
    companion: Option<PathBuf>,
    screenshot: Option<([i32; 4], Option<u32>)>,
    message: String,
}

struct Session {
    settings: Settings,
    target: Target,
    screenshot: Option<([i32; 4], Option<u32>)>,
    capture: Option<(SessionCapture, Sender<Value>)>,
    pending: Option<Pending>,
    output: Option<PathBuf>,
    companion: Option<PathBuf>,
    one_shot: bool,
}

struct Pending {
    reply: Sender<Value>,
    exit: Option<Sender<Value>>,
    path: PathBuf,
    companion: Option<PathBuf>,
    paused: bool,
    cancelled: bool,
    operation: Option<String>,
}

impl Session {
    fn cancel_capture(&mut self, id: &str) {
        if let Some((capture, reply)) = self.capture.take() {
            let _ = reply.send(json!({"Success":false,"ExitCode":130,
                "SessionId":id,"OperationId":capture.id,"Message":tr!(cancelled)}));
        }
    }

    fn poll_capture(&mut self, id: &str, ctx: &Context) {
        let Some((capture, _)) = &self.capture else {
            return;
        };
        let wait = capture.deadline.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        let (capture, reply) = self.capture.take().unwrap();
        let result = match capture.execute(&mut self.settings) {
            Ok((area, window, files)) => {
                self.screenshot = Some((area, window));
                if !files.is_empty() {
                    self.output = files.first().cloned();
                    self.companion = files.get(1).cloned();
                }
                json!({"Success":true,"ExitCode":0,"SessionId":id,"OperationId":capture.id,
                    "Region":area,"Output":files.first(),"Outputs":files})
            }
            Err(error) => {
                json!({"Success":false,"ExitCode":1,"SessionId":id,"OperationId":capture.id,"Message":error})
            }
        };
        let _ = reply.send(result);
    }
}

impl Tasks {
    pub(super) fn script_finished(&mut self, id: &str, output: Option<&str>) {
        if let (Some(session), Some(path)) = (self.sessions.get_mut(id), output) {
            session.output = Some(path.into());
            session.companion = None;
        }
    }

    pub(super) fn foreground(&self) -> Option<&str> {
        self.foreground.as_ref().map(|f| f.id.as_str())
    }
    pub(super) fn one_shot(&self) -> bool {
        self.foreground.as_ref().is_some_and(|f| f.one_shot)
    }
    pub(super) fn streams(&self) -> Vec<Value> {
        self.jobs.iter().map(|(id,job)| {
            let p = job.progress();
            let path = self.sessions.get(id).and_then(|s|s.pending.as_ref()).map(|s|&s.path);
            let name = if id == DEFAULT {self.foreground().unwrap_or(DEFAULT)} else {id.as_str()};
            json!({"Name":name, "State":if p.finalizing {"processing"} else if p.paused {"paused"} else {"recording"},
                "Captured":p.captured, "Encoded":p.frames, "Elapsed":p.duration_ms as f64 / 1000., "Path":path})
        }).collect()
    }
    pub(super) fn interactive(&self) -> Option<&Job> {
        self.jobs.get(DEFAULT)
    }
    pub(super) fn empty(&self) -> bool {
        self.sessions.is_empty()
    }
    pub(super) fn should_exit(&self) -> bool {
        self.auto_close && self.sequence > 0 && self.empty()
    }
    pub(super) fn session_host(&mut self) {
        self.auto_close = true;
    }
    pub(super) fn path_occupied(&self, path: &Path) -> bool {
        self.sessions
            .values()
            .filter_map(|s| s.pending.as_ref())
            .any(|p| p.path == path || p.companion.as_deref() == Some(path))
    }
    pub(super) fn activity(&self) -> usize {
        self.jobs.keys().filter(|id| id.as_str() != DEFAULT).count()
    }
    pub(super) fn active(&self) -> bool {
        !self.jobs.is_empty()
    }
    pub(super) fn background_busy(&self) -> bool {
        self.jobs.keys().any(|id| id != DEFAULT)
    }
    pub(super) fn stop_background(&self) {
        for (key, job) in &self.jobs {
            if key != DEFAULT {
                job.send(Command::Stop);
            }
        }
    }
    pub(super) fn start(&mut self, id: &str, options: Options) {
        self.jobs.insert(id.to_owned(), Job::start(options));
    }
    pub(super) fn start_review(&mut self, options: Options) {
        self.jobs
            .insert(DEFAULT.to_owned(), Job::start_for_review(options));
    }
    pub(super) fn take(&mut self, id: &str) -> Job {
        self.jobs.remove(id).unwrap()
    }
    fn new_session(&mut self, settings: Settings, one_shot: bool) -> String {
        self.sequence += 1;
        let id = format!("{:x}-{:x}", std::process::id(), self.sequence);
        let target = Target {
            desktop_region: settings
                .last_area
                .filter(|_| !settings.prefer_window_source),
            ..Default::default()
        };
        self.sessions.insert(
            id.clone(),
            Session {
                settings,
                target,
                screenshot: None,
                capture: None,
                pending: None,
                output: None,
                companion: None,
                one_shot,
            },
        );
        id
    }
}

impl CaptureApp {
    fn borrow_tools(&mut self, id: &str) -> Result<(), String> {
        if self.busy()
            || self.tasks.foreground.is_some()
            || self.selected.is_some()
            || self.settings_open
        {
            return Err(tr!(cli_session_finish_interactive_operation).into());
        }
        let session = &self.tasks.sessions[id];
        let mut recorder = recorder::Recorder::default();
        recorder.restore_preferences(&session.settings.panel);
        self.settings.panel = self.recorder.save_preferences();
        self.settings.quick_format.clone_from(&self.quick_format);
        self.settings.video_format.clone_from(&self.video_format);
        self.tasks.foreground = Some(Box::new(Foreground {
            id: id.to_owned(),
            one_shot: session.one_shot,
            closing: false,
            settings: std::mem::replace(&mut self.settings, session.settings.clone()),
            recorder: std::mem::replace(&mut self.recorder, recorder),
            target: std::mem::replace(&mut self.target, session.target),
            output: std::mem::replace(&mut self.last_output, session.output.clone()),
            companion: std::mem::replace(&mut self.last_companion, session.companion.clone()),
            screenshot: std::mem::replace(&mut self.last_screenshot, session.screenshot),
            hidden: std::mem::replace(&mut self.hidden, true),
            message: std::mem::take(&mut self.output_message),
        }));
        self.quick_format.clone_from(&self.settings.quick_format);
        self.video_format.clone_from(&self.settings.video_format);
        self.apply_language();
        dashboard::apply_style(&self.ctx, &self.settings);
        Ok(())
    }

    pub(super) fn release_tools(&mut self) {
        let Some(scope) = self.tasks.foreground.as_ref() else {
            return;
        };
        if self.busy()
            || (!scope.closing
                && self.selected.is_some()
                && (!scope.one_shot || self.waiting.is_some()))
        {
            return;
        }
        if self.waiting.is_some() {
            self.complete(130, tr!(cancelled).into(), None);
        }
        let scope = self.tasks.foreground.take().unwrap();
        let mut settings = std::mem::replace(&mut self.settings, scope.settings);
        if scope.closing {
            self.tasks.sessions.remove(&scope.id);
        } else if let Some(session) = self.tasks.sessions.get_mut(&scope.id) {
            settings.panel = self.recorder.save_preferences();
            settings.quick_format.clone_from(&self.quick_format);
            settings.video_format.clone_from(&self.video_format);
            session.settings = settings;
            session.target = self.target;
            session.screenshot = self.last_screenshot;
            session.output = self.last_output.take();
            session.companion = self.last_companion.take();
        }
        self.shortcuts_enabled = !self.settings.shortcuts_disabled;
        self.target = scope.target;
        self.last_output = scope.output;
        self.last_companion = scope.companion;
        self.last_screenshot = scope.screenshot;
        self.recorder = scope.recorder;
        self.hidden = scope.hidden;
        self.selected = None;
        self.navigation.clear();
        self.focus = None;
        self.quick_format.clone_from(&self.settings.quick_format);
        self.video_format.clone_from(&self.settings.video_format);
        self.apply_language();
        dashboard::apply_style(&self.ctx, &self.settings);
        self.output_message = scope.message;
        self.ctx.request_repaint();
    }

    fn tool_command(
        &mut self,
        ctx: &Context,
        id: &str,
        args: &[String],
        tx: Sender<Value>,
    ) -> Result<Option<Value>, String> {
        if args.first().is_some_and(|v| v == "exit") {
            for op in self
                .operations
                .iter()
                .filter(|op| op.session.as_deref() == Some(id))
            {
                op.control.cancel();
            }
            self.tasks.foreground.as_mut().unwrap().closing = true;
            if self.recording {
                self.stop_recording();
            } else if self.busy() {
                self.cancel_recording();
            }
            self.release_tools();
            return Ok(Some(json!({"Success":true,"SessionId":id,"ExitCode":0})));
        }
        let count = self.operations.len();
        let result = if args.first().is_some_and(|v| v == "script") {
            self.script_in_session(ctx, args, Some(id.to_owned()))
        } else {
            self.execute(ctx, args)
        };
        let mut result = match result {
            Err(e) => {
                self.release_tools();
                return Err(e);
            }
            Ok(value) => value,
        };
        if let Some(value) = &mut result {
            value["SessionId"] = json!(id);
        } else if self.operations.len() > count {
            self.operations.last_mut().unwrap().session = Some(id.to_owned());
        } else {
            self.waiting = Some(tx);
        }
        self.release_tools();
        Ok(result)
    }

    pub(super) fn dispatch(
        &mut self,
        ctx: &Context,
        args: &[String],
        tx: Sender<Value>,
    ) -> Result<Option<Value>, String> {
        let (id, cmd, created) = match args {
            [mode, cmd @ ..] if mode == "--new-session" || mode == "--one-shot" => {
                let settings = if let Some(scope) = &self.tasks.foreground {
                    scope.settings.clone()
                } else {
                    let mut settings = self.settings.clone();
                    settings.panel = self.recorder.save_preferences();
                    settings.quick_format.clone_from(&self.quick_format);
                    settings.video_format.clone_from(&self.video_format);
                    settings
                };
                (
                    self.tasks.new_session(settings, mode == "--one-shot"),
                    cmd,
                    true,
                )
            }
            [mode, id, cmd @ ..] if mode == "--session" => (id.clone(), cmd, false),
            _ => {
                if !matches!(
                    args.first().map(String::as_str),
                    Some("status" | "exit" | "windows")
                ) {
                    self.tasks.auto_close = false;
                }
                (DEFAULT.to_owned(), args, false)
            }
        };
        if id == DEFAULT {
            if let Some(scope) = &self.tasks.foreground {
                if cmd.first().is_some_and(|s| s == "status") {
                    return Ok(Some(
                        json!({"Success":true,"SessionId":DEFAULT,"ForegroundSession":scope.id,"ExitCode":0,"Busy":true,"State":"waiting",
                      "Recording":false,"Paused":false,"Region":Self::status_region(scope.target),"Output":scope.output,"Streams":self.tasks.streams()}),
                    ));
                }
                if !matches!(
                    cmd.first().map(String::as_str),
                    Some("exit" | "windows" | "input" | "script" | "--silent" | "--serve")
                ) {
                    return Err(tr!(cli_session_capture_controls_in_use).into());
                }
            }
            return self.execute(ctx, cmd);
        }
        let (cmd, script_child) = match cmd {
            [flag, owner, nested @ ..] if flag == "--script-operation" => {
                let parent = self
                    .operations
                    .iter()
                    .find(|op| op.session.as_deref() == Some(id.as_str()) && op.id == *owner)
                    .ok_or(tr!(the_script_has_finished))?;
                let cancel =
                    matches!(nested, [script, cancel, _] if script=="script" && cancel=="cancel");
                if !cancel
                    && (parent.control.cancelled()
                        || !matches!(
                            nested.first().map(String::as_str),
                            Some("actions" | "pin-files")
                        ))
                {
                    return Err(tr!(script_canceled).into());
                }
                (nested, true)
            }
            _ => (cmd, false),
        };
        if self.tasks.foreground() == Some(id.as_str()) {
            return self.tool_command(ctx, &id, cmd, tx);
        }
        let result = self.route_session(ctx, &id, cmd, tx, script_child);
        if created && result.is_err() {
            self.tasks.sessions.remove(&id);
        }
        result
    }

    fn route_session(
        &mut self,
        ctx: &Context,
        id: &str,
        args: &[String],
        reply: Sender<Value>,
        script_child: bool,
    ) -> Result<Option<Value>, String> {
        let arg = |i: usize| args.get(i).map(String::as_str);
        let mut cmd = arg(0).ok_or(tr!(missing_session_command))?;
        let mut value = json!({"Success":true,"ExitCode":0,"SessionId":id});
        let pins = self.pin_status();
        let session = self
            .tasks
            .sessions
            .get_mut(id)
            .ok_or(tr!(cli_session_missing_or_closed))?;
        let running = self
            .operations
            .iter()
            .any(|op| op.session.as_deref() == Some(id));
        let job = self.tasks.jobs.get(id);
        let mut operation = None;
        if matches!(cmd, "actions" | "action") {
            let state = ActionState {
                recording: job.is_some(),
                busy: job.is_some() || running && !script_child || session.capture.is_some(),
                last_screenshot: session.screenshot,
                has_target: Self::target_selected(session.target),
                pins,
                quit: self.quit,
            };
            match actions::session_action(&session.settings, session.target, state, args)? {
                SessionAction::Query(mut response) => {
                    response["SessionId"] = json!(id);
                    return Ok(Some(response));
                }
                SessionAction::Record {
                    command,
                    id: operation_id,
                } => {
                    cmd = command;
                    value["OperationId"] = json!(operation_id);
                    operation = Some(operation_id);
                }
                SessionAction::Capture(capture) => {
                    session.capture = Some((capture, reply));
                    session.poll_capture(id, ctx);
                    return Ok(None);
                }
                SessionAction::Script(script) => {
                    return self.run_action_script(ctx, script, Some(id.to_owned()))
                }
                SessionAction::Interactive => {}
            }
        }
        match cmd {
            "status" => {
                let progress = job.map(Job::progress).unwrap_or_default();
                value["Busy"] = json!(job.is_some() || running || session.capture.is_some());
                value["ScriptRunning"] = json!(running);
                value["Recording"] = json!(job.is_some());
                value["Paused"] = json!(session.pending.as_ref().is_some_and(|s| s.paused));
                commands::progress(&mut value, progress);
                value["State"] = json!(if progress.finalizing {
                    "processing"
                } else if progress.paused {
                    "paused"
                } else if job.is_some() {
                    "recording"
                } else if session.capture.is_some() {
                    "waiting"
                } else if running {
                    "processing"
                } else {
                    "idle"
                });
                value["Output"] = json!(session.output);
                value["Outputs"] = json!(session
                    .output
                    .iter()
                    .chain(session.companion.iter())
                    .collect::<Vec<_>>());
                value["Region"] = json!(Self::status_region(session.target));
            }
            "exit" => {
                session.cancel_capture(id);
                for op in self
                    .operations
                    .iter()
                    .filter(|op| op.session.as_deref() == Some(id))
                {
                    op.control.cancel();
                }
                if let (Some(job), Some(pending)) = (job, &mut session.pending) {
                    if pending.exit.is_some() {
                        return Err(tr!(session_is_closing).into());
                    }
                    pending.exit = Some(reply);
                    job.send(Command::Stop);
                    return Ok(None);
                }
                self.tasks.sessions.remove(id);
            }
            "stop" | "cancel" | "pause" | "resume" if job.is_some() => {
                let pending = session.pending.as_mut().unwrap();
                let command = match cmd {
                    "pause" => {
                        pending.paused = true;
                        Command::Pause
                    }
                    "resume" => {
                        pending.paused = false;
                        Command::Resume
                    }
                    "stop" => Command::Stop,
                    _ => {
                        pending.cancelled = true;
                        Command::Cancel
                    }
                };
                job.unwrap().send(command);
            }
            "cancel" if session.capture.is_some() => session.cancel_capture(id),
            "cancel" if running => {
                for op in self
                    .operations
                    .iter()
                    .filter(|op| op.session.as_deref() == Some(id))
                {
                    op.control.cancel();
                }
            }
            "script" if matches!(arg(1), Some("cancel" | "list")) => {
                let child_id = session
                    .capture
                    .as_ref()
                    .map(|(s, _)| s.id.clone())
                    .or_else(|| session.pending.as_ref()?.operation.clone());
                if arg(1) == Some("cancel")
                    && child_id.as_deref().is_some_and(|op| arg(2) == Some(op))
                {
                    if let (Some(job), Some(pending)) = (job, &mut session.pending) {
                        pending.cancelled = true;
                        job.send(Command::Cancel);
                    } else {
                        session.cancel_capture(id);
                    }
                    value["OperationId"] = json!(child_id);
                    return Ok(Some(value));
                }
                let mut response = self
                    .script_in_session(ctx, args, Some(id.to_owned()))?
                    .unwrap();
                if let (Some(operations), Some(operation)) =
                    (response["Operations"].as_array_mut(), child_id)
                {
                    operations.push(json!({"Id":operation,"Kind":"action","State":"running"}));
                }
                response["SessionId"] = json!(id);
                value = response;
            }
            _ if running && !script_child || job.is_some() || session.capture.is_some() => {
                return Err(tr!(this_session_is_busy).into())
            }
            "settings" => {
                let area = session.settings.last_area;
                let window = session.settings.prefer_window_source;
                value = config_command::apply(&mut session.settings, args)?;
                if session.settings.last_area != area
                    || session.settings.prefer_window_source != window
                {
                    session.target = Target {
                        desktop_region: session
                            .settings
                            .last_area
                            .filter(|_| !session.settings.prefer_window_source),
                        ..Default::default()
                    };
                }
                value["SessionId"] = json!(id);
            }
            "select" | "select-window" if args.len() > 1 => {
                let (target, bounds) = commands::resolve_target(args)?;
                session.settings.last_area = Some(bounds);
                session.settings.prefer_window_source =
                    target.window.is_some() || target.control.is_some();
                session.target = target;
                value["Region"] = json!(bounds);
            }
            "start" => {
                if !Self::target_selected(session.target) {
                    return Err(tr!(cli_session_select_region_or_window).into());
                }
                let settings = &session.settings;
                let path = arg(1)
                    .filter(|_| operation.is_none())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| {
                        unique_output_path(
                            &settings.output_directory,
                            &format!("capture-{id}"),
                            &settings.quick_format,
                        )
                    });
                let mut recorder = recorder::Recorder::default();
                recorder.restore_preferences(&session.settings.panel);
                let options =
                    recorder::recording_options(&recorder, &session.settings, session.target, path);
                let path = options.path.clone();
                let companion = options.companion();
                if std::iter::once(&path).chain(companion.iter()).any(|p| {
                    p.exists()
                        || self.recording_path.as_ref() == Some(p)
                        || self.recording_companion.as_ref() == Some(p)
                        || self.tasks.path_occupied(p)
                }) {
                    return Err(tr!(cli_session_output_file_in_use).into());
                }
                let session = self.tasks.sessions.get_mut(id).unwrap();
                session.pending = Some(Pending {
                    reply,
                    exit: None,
                    path,
                    companion,
                    paused: false,
                    cancelled: false,
                    operation,
                });
                self.tasks.start(id, options);
                return Ok(None);
            }
            "script" => {
                self.script_in_session(ctx, args, Some(id.to_owned()))?;
                return Ok(None);
            }
            "windows" | "presets" | "logs" | "input" => {
                value = self.execute(ctx, args)?.unwrap();
                value["SessionId"] = json!(id);
            }
            "select" | "screenshot" | "scroll" | "action" | "actions" | "video-recorder"
            | "quick-recorder" | "editor" | "image-editor" | "animation-editor"
            | "video-review" | "debug" | "preset" | "pin-files" | "pins" => {
                self.borrow_tools(id)?;
                return self.tool_command(ctx, id, args, reply);
            }
            _ => return Err(tr!(cli_session_command_unavailable).into()),
        }
        Ok(Some(value))
    }

    pub(super) fn poll_sessions(&mut self) {
        for (id, session) in &mut self.tasks.sessions {
            if self.quit {
                session.cancel_capture(id);
            } else {
                session.poll_capture(id, &self.ctx);
            }
        }
        if !self.tasks.background_busy() {
            return;
        }
        let done: Vec<_> = self
            .tasks
            .jobs
            .iter()
            .filter(|(id, job)| id.as_str() != DEFAULT && job.done())
            .map(|(id, _)| id.clone())
            .collect();
        for id in done {
            let report = self.tasks.take(&id).wait();
            let session = self.tasks.sessions.get_mut(&id).unwrap();
            let pending = session.pending.take().unwrap();
            let mut result = match report {
                Ok(report) => {
                    session.output = Some(pending.path.clone());
                    session.companion = pending.companion;
                    let mut value = json!({"Success":true,"ExitCode":0,"SessionId":id,"State":"idle","Output":pending.path,
                        "Outputs":session.output.iter().chain(session.companion.iter()).collect::<Vec<_>>()});
                    commands::progress(&mut value, report);
                    value
                }
                Err(e) => {
                    json!({"Success":false,"ExitCode":if pending.cancelled{130}else{1},"SessionId":id,"Message":e.to_string()})
                }
            };
            if let Some(operation) = pending.operation {
                result["OperationId"] = json!(operation);
            }
            let _ = pending.reply.send(result);
            if let Some(exit) = pending.exit {
                self.tasks.sessions.remove(&id);
                let _ = exit
                    .send(json!({"Success":true,"ExitCode":0,"SessionId":id,"State":"closing"}));
            }
        }
    }
}
