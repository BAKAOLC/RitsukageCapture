use super::*;
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc, Condvar, Mutex,
};

const RUNNING: u8 = 0;
const CANCEL: u8 = 1;
const SAVE: u8 = 2;
const STEP: u8 = 3;
const PAUSED: u8 = 4;
const STOP_PRESET: u8 = 5;

#[derive(Default)]
struct State {
    action: Option<String>,
    action_route: Option<Box<dyn Fn() -> io::Result<Vec<String>> + Send + Sync>>,
    params: Map<String, Value>,
    revision: u64,
    breakpoints: Option<BTreeMap<PathBuf, BTreeSet<usize>>>,
    streams: Option<Vec<Stream>>,
}

struct Stream {
    name: String,
    path: PathBuf,
    progress: Box<dyn Fn() -> ritsukage_recording::Report + Send + Sync>,
}

#[derive(Default)]
struct Shared {
    command: AtomicU8,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Clone, Default)]
pub struct Control(Arc<Shared>);

impl Control {
    pub fn route_actions(
        &self,
        route: impl Fn() -> io::Result<Vec<String>> + Send + Sync + 'static,
    ) {
        self.0.state.lock().unwrap().action_route = Some(Box::new(route));
    }

    pub(super) fn action_route(&self) -> io::Result<Vec<String>> {
        match &self.0.state.lock().unwrap().action_route {
            Some(route) => route(),
            None => Ok(Vec::new()),
        }
    }

    pub fn set_action(&self, id: &str) {
        self.0.state.lock().unwrap().action = Some(id.to_owned());
    }

    pub fn runs_action(&self, id: &str) -> bool {
        self.0.state.lock().unwrap().action.as_deref() == Some(id)
    }

    pub fn track_streams(&self) {
        self.0.state.lock().unwrap().streams = Some(Vec::new());
    }

    pub fn append_streams(&self, destination: &mut Vec<Value>) {
        let state = self.0.state.lock().unwrap();
        if let Some(streams) = &state.streams {
            destination.extend(streams.iter().map(|stream| {
                let report = (stream.progress)();
                let phase = if report.finalizing {
                    "encoding"
                } else if report.paused {
                    "paused"
                } else {
                    "recording"
                };
                json!({
                    "Name": stream.name,
                    "State": phase,
                    "Path": stream.path,
                    "Error": null,
                    "Captured": report.captured,
                    "Encoded": report.frames,
                    "Elapsed": report.duration_ms as f64 / 1000.
                })
            }));
        }
    }

    fn command(&self) -> u8 {
        self.0.command.load(Ordering::Acquire)
    }

    fn send(&self, command: u8) {
        let _state = self.0.state.lock().unwrap();
        if !self.cancelled() {
            self.0.command.store(command, Ordering::Release);
            self.0.changed.notify_one();
        }
    }

    pub fn cancel(&self) {
        self.send(CANCEL);
    }
    pub fn stop(&self) {
        self.send(SAVE);
    }
    pub fn stop_preset(&self) {
        self.send(STOP_PRESET);
    }
    pub fn resume(&self) {
        self.send(RUNNING);
    }
    pub fn step(&self) {
        self.send(STEP);
    }
    pub fn paused(&self) -> bool {
        self.command() == PAUSED
    }
    pub fn cancelled(&self) -> bool {
        matches!(self.command(), CANCEL | STOP_PRESET)
    }
    pub(super) fn ending(&self) -> bool {
        self.command() == STOP_PRESET
    }
    pub(super) fn take_save(&self) -> bool {
        self.command() == SAVE
            && self
                .0
                .command
                .compare_exchange(SAVE, RUNNING, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }
    pub(super) fn check(&self) -> Result<()> {
        if self.cancelled() {
            Err(fail(tr!(script_canceled)))
        } else {
            Ok(())
        }
    }

    pub fn set_breakpoints(&self, file: &Path, lines: BTreeSet<usize>) {
        let mut state = self.0.state.lock().unwrap();
        let points = state.breakpoints.get_or_insert_with(BTreeMap::new);
        let file = std::path::absolute(file).unwrap_or_else(|_| file.to_owned());
        points.insert(file, lines);
    }

    pub(super) fn debugging(&self) -> bool {
        self.command() == STEP || self.0.state.lock().unwrap().breakpoints.is_some()
    }

    pub(super) fn pause_at(&self, file: &Path, line: usize, forced: bool) -> bool {
        let state = self.0.state.lock().unwrap();
        if self.command() == RUNNING && !forced {
            let Some(files) = &state.breakpoints else {
                return false;
            };
            let mut points = files.get(file);
            if cfg!(windows) && points.is_none() {
                points = files.iter().find_map(|(path, lines)| {
                    path.as_os_str()
                        .eq_ignore_ascii_case(file.as_os_str())
                        .then_some(lines)
                });
            }
            if points.is_none_or(|lines| !lines.contains(&line)) {
                return false;
            }
        }
        if !matches!(self.command(), RUNNING | STEP) {
            return false;
        }
        self.0.command.store(PAUSED, Ordering::Release);
        true
    }

    pub fn update_params(&self, args: &[String]) -> Result<()> {
        let changes = parameters(args)?;
        let mut state = self.0.state.lock().unwrap();
        let added = changes
            .keys()
            .filter(|key| !state.params.contains_key(*key))
            .count();
        if state.params.len() + added > 256 {
            return Err(fail(tr!(script_argument_limit)));
        }
        state.params.extend(changes);
        state.revision += 1;
        self.0.changed.notify_one();
        Ok(())
    }

    pub(super) fn parameter(&self, action: &str, args: &[Value]) -> Result<Value> {
        let state = self.0.state.lock().unwrap();
        match action {
            "params.all" | "params.snapshot" => return Ok(Value::Object(state.params.clone())),
            "params.state" => return Ok(json!({"revision":state.revision,"values":state.params})),
            "params.revision" => return Ok(json!(state.revision)),
            _ => {}
        }
        let key = args
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| fail(tr!(script_argument_name_required)))?;
        let value = state.params.get(key);
        let default = match action {
            "params.has" => return Ok(json!(value.is_some())),
            "params.number" if !value.is_some_and(Value::is_number) => json!(0),
            "params.string" if !value.is_some_and(Value::is_string) => json!(""),
            "params.boolean" | "params.bool" if !value.is_some_and(Value::is_boolean) => {
                json!(false)
            }
            "params.number" | "params.string" | "params.boolean" | "params.bool" | "params.get" => {
                return Ok(value.or_else(|| args.get(1)).cloned().unwrap_or_default())
            }
            _ => return Err(fail(tr!(script_unknown_parameter_operation, action))),
        };
        Ok(args.get(1).cloned().unwrap_or(default))
    }

    // An active recorder can finish without an IPC wake-up. Idle scripts sleep until signalled.
    fn wait_while(&self, recording: bool, pending: impl Fn(&State) -> bool) {
        let state = self.0.state.lock().unwrap();
        if recording {
            drop(
                self.0
                    .changed
                    .wait_timeout_while(state, Duration::from_millis(50), |s| pending(s))
                    .unwrap(),
            );
        } else {
            drop(self.0.changed.wait_while(state, |s| pending(s)).unwrap());
        }
    }

    pub(super) fn wait_paused(&self, recording: bool) {
        self.wait_while(recording, |_| self.paused());
    }
}

impl Host<'_> {
    pub(super) fn update_streams(&self) {
        let mut state = self.control.0.state.lock().unwrap();
        let Some(streams) = state.streams.as_mut() else {
            return;
        };
        streams.clear();
        if let Some(active) = &self.active {
            streams.extend(active.jobs.iter().map(|track| Stream {
                name: track.name.clone(),
                path: track.paths[0].clone(),
                progress: Box::new(track.job.progress_reader()),
            }));
        }
    }

    pub(super) fn wait_changed(&mut self, revision: &Value) -> Result<Value> {
        let revision = revision
            .as_f64()
            .filter(|n| *n >= 0. && n.fract() == 0.)
            .ok_or_else(|| fail(tr!(invalid_parameter_revision)))?;
        loop {
            self.advance()?;
            let current = self.control.0.state.lock().unwrap().revision;
            if std::mem::take(&mut self.recording_ended) || current as f64 != revision {
                return Ok(json!(current));
            }
            self.control.wait_while(self.active.is_some(), |s| {
                s.revision as f64 == revision && matches!(self.control.command(), RUNNING | STEP)
            });
        }
    }
}
