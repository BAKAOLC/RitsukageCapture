use super::*;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) fn session_id() -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{:08x}{stamp:024x}", std::process::id())
}

#[derive(Default)]
pub(super) struct Snapshot {
    file: PathBuf,
    source: PathBuf,
    line: usize,
    column: usize,
    pub(super) variables: BTreeMap<String, String>,
    output: VecDeque<String>,
    pub(super) frames: Vec<String>,
    stack_frames: Vec<Value>,
    diagnostic: Option<Value>,
}

impl Snapshot {
    pub(super) fn new(path: &Path) -> Self {
        Self {
            file: path.to_owned(),
            source: path.to_owned(),
            ..Self::default()
        }
    }

    pub(super) fn print(&mut self, value: &str) {
        if self.output.len() == 300 {
            self.output.pop_front();
        }
        self.output.push_back(value.to_owned());
    }

    pub(super) fn pause(
        &mut self,
        source: PathBuf,
        line: usize,
        column: usize,
        locals: &Value,
        frames: Vec<String>,
    ) {
        self.source = source;
        self.line = line;
        self.column = column;
        self.frames = frames;
        self.variables.clear();
        if let Some(map) = locals.as_object() {
            for (key, value) in map.iter().take(200) {
                let text = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                self.variables.insert(key.clone(), text);
            }
        }
    }

    pub(super) fn error_frame(&mut self, file: PathBuf, line: usize, column: usize, name: String) {
        if self.stack_frames.is_empty() {
            self.source = file.clone();
        }
        self.stack_frames
            .push(json!({"Name":name,"Source":file,"Line":line,"Column":column}));
    }

    pub(super) fn fail(&mut self, error: &ScriptError, message: &str) {
        if let Some(problem) = error.diagnostic() {
            self.line = problem.line;
            self.column = problem.column;
            self.source
                .clone_from(problem.file.as_ref().unwrap_or(&self.file));
            self.diagnostic = Some(json!({
                "Line":self.line, "Column":self.column, "Message":message, "Source":self.source, "Related":[]
            }));
        }
    }

    fn status(&self, running: Option<&Running>, error: Option<&str>) -> Value {
        let paused = running.is_some_and(|r| r.paused.is_some() && r.control.paused());
        json!({
            "Paused":paused, "Finished":running.is_none(), "State":"script",
            "Line":self.line, "Column":self.column, "Variables":self.variables,
            "Output":self.output, "Error":error, "Source":self.source,
            "Frames":self.frames, "ErrorDiagnostic":self.diagnostic,
            "StackFrames":(!self.stack_frames.is_empty()).then_some(&self.stack_frames)
        })
    }
}

impl ScriptTool {
    pub(crate) fn append_status(&self, reply: &mut Value) {
        let active = self.running.as_ref();
        if let (Some(run), Some(streams)) = (active, reply["Streams"].as_array_mut()) {
            run.control.append_streams(streams);
        }
        reply["Preset"] = json!(self.preset_name);
        reply["PresetState"] = json!(self.preset_name.as_ref().map(|_| "script"));
        reply["PresetError"] = json!(self.preset_error);
        reply["ParameterSession"] = json!(active
            .filter(|r| !r.control.cancelled() && !r.worker.is_finished())
            .map(|r| &r.parameter_session));
        if let Some(debugger) = &self.debugger {
            reply["Debug"] = debugger.status(active, self.preset_error.as_deref());
        }
    }

    pub(crate) fn update_params(&self, args: &[String]) -> Result<(), String> {
        let [id, _, ..] = args else {
            return Err(tr!(script_parameter_assignment_hint).into());
        };
        let Some(active) = self.running.as_ref().filter(|run| {
            &run.parameter_session == id && !run.control.cancelled() && !run.worker.is_finished()
        }) else {
            return Err(tr!(script_parameter_session_unavailable).into());
        };
        active
            .control
            .update_params(&args[1..])
            .map_err(|e| e.to_string())
    }

    pub(crate) fn stop_preset(&mut self) {
        if let Some(running) = &self.running {
            running.control.stop_preset();
        }
        self.preset_name = None;
        self.preset_error = None;
        self.debugger = None;
    }

    pub(crate) fn debug_command(
        &mut self,
        ctx: &egui::Context,
        args: &[String],
    ) -> Result<(), String> {
        let invalid = tr!(script_invalid_debug_command);
        match args {
            [_, cmd, file, name, stop] if cmd == "run" => {
                if self.is_running() {
                    return Err(tr!(script_already_running).into());
                }
                let pause = stop.parse::<bool>().map_err(|_| invalid)?;
                let path = std::path::absolute(file).map_err(|e| e.to_string())?;
                let source = fs::read_to_string(&path).map_err(|e| e.to_string())?;
                let choices = check_source(&source, &path).map_err(|e| e.to_string())?;
                let preset = if name.is_empty() {
                    choices.into_iter().next()
                } else if choices.contains(name) {
                    Some(name.clone())
                } else {
                    return Err(tr!(script_preset_not_found, name));
                };
                self.launch(
                    path,
                    source,
                    preset,
                    &[],
                    Some((pause, BTreeSet::new())),
                    ctx.clone(),
                )
                .map(|_| ())
            }
            [_, cmd, rest @ ..] if cmd == "breakpoints" => {
                let (path, lines) = match rest {
                    [lines] => (None, lines),
                    [file, lines] => (Some(Path::new(file)), lines),
                    _ => return Err(invalid.into()),
                };
                if let (Some(run), Some(debugger)) = (&self.running, &self.debugger) {
                    let lines = lines
                        .split(',')
                        .filter(|n| !n.is_empty())
                        .map(|n| {
                            n.trim()
                                .parse::<i32>()
                                .map_err(|_| tr!(invalid_breakpoint_line))
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    run.control.set_breakpoints(
                        path.unwrap_or(&debugger.file),
                        lines
                            .into_iter()
                            .filter(|n| *n > 0)
                            .map(|n| n as usize)
                            .collect(),
                    );
                }
                Ok(())
            }
            [_, cmd] if matches!(cmd.as_str(), "pause" | "continue" | "step" | "stop") => {
                if self.debugger.is_some() {
                    if let Some(run) = &mut self.running {
                        match cmd.as_str() {
                            "pause" => {
                                if !run.control.paused() {
                                    run.control.step();
                                }
                            }
                            "continue" => {
                                run.paused = None;
                                run.control.resume();
                            }
                            "step" => {
                                run.paused = None;
                                run.control.step();
                            }
                            _ => run.control.cancel(),
                        }
                    }
                    if cmd == "stop" {
                        self.debugger = None;
                        self.preset_name = None;
                        self.preset_error = None;
                    }
                }
                Ok(())
            }
            _ => Err(invalid.into()),
        }
    }
}
