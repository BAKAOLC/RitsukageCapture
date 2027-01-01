//! CLI scripts run independently of the interactive editor's capture session.
use super::*;
use ritsukage_scripting_core::{Control, Event, ScriptRun};
use std::thread::JoinHandle;

pub(super) struct Operation {
    pub(super) control: Control,
    pub(super) id: String,
    pub(super) reply: Option<mpsc::Sender<Value>>,
    pub(super) session: Option<String>,
    started: u64,
    source: String,
    worker: JoinHandle<Value>,
}

struct Script {
    path: PathBuf,
    source: String,
    preset: Option<String>,
    args: Vec<String>,
    id: String,
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl Script {
    fn parse(args: &[String]) -> Result<Self, String> {
        let [_, kind, value, options @ ..] = args else {
            return Err(tr!(cli_script_usage).into());
        };
        let mut path = PathBuf::from("command.rgs");
        let source = match kind.as_str() {
            "file" => {
                path = PathBuf::from(value);
                std::fs::read_to_string(&path).map_err(|e| e.to_string())?
            }
            "eval" => value.clone(),
            _ => return Err(tr!(cli_invalid_script_source).into()),
        };
        if source.len() > 1024 * 1024 {
            return Err(tr!(script_exceeds_1_mib).into());
        }
        let mut params = Vec::new();
        let mut preset = None;
        let mut id = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_string();
        for option in options.chunks(2) {
            let [key, val] = option else {
                return Err(tr!(missing_argument_value).into());
            };
            match key.as_str() {
                "--id" => id = val.clone(),
                "--arg" => params.push(val.clone()),
                "--preset" => preset = Some(val.clone()),
                "--base" if kind == "eval" => path = Path::new(val).join("command.rgs"),
                _ => return Err(tr!(cli_unsupported_script_option, key)),
            }
        }
        Ok(Self {
            path,
            source,
            preset,
            args: params,
            id,
        })
    }
    fn execute(self, control: Control, live: Option<mpsc::Sender<String>>) -> Value {
        let mut paths = Vec::new();
        let mut log = Vec::new();
        let mut log_size = 0;
        let script = ScriptRun {
            path: &self.path,
            source: &self.source,
            preset: self.preset.as_deref(),
            args: &self.args,
            control: control.clone(),
            breakpoints: Default::default(),
        };
        let value = script.execute_independent(|event| match event {
            Event::Saved(path) => paths.push(path),
            Event::Print(text) if log_size < 1024 * 1024 => {
                log_size += text.len() + 1;
                if let Some(output) = &live {
                    let _ = output.send(text.clone());
                }
                log.push(text);
            }
            _ => {}
        });
        let (code, result, message) = match value {
            Ok(v) => (0, v, tr!(script_finished).to_owned()),
            Err(e) => {
                let msg = e.to_string();
                (if control.cancelled() { 130 } else { 1 }, Value::Null, msg)
            }
        };
        json!({"OperationId":self.id,"Success":code==0,"Message":message,"ExitCode":code,"Value":result,"Outputs":paths,"Output":paths.first(),"Debug":{"Output":log},"Diagnostic":if code==0{None}else{Some(&message)}})
    }
}

fn open_action_session() -> std::io::Result<String> {
    let response = if let Ok(client) = local::connect(&ritsukage_settings_core::data_directory()) {
        client.call(&["--new-session".into(), "status".into()])?
    } else {
        // Ask the launcher to start the normal hidden task host, including its
        // single-instance handling. A purely local script never takes this path.
        let mut command = std::process::Command::new(std::env::current_exe()?);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        let output = command
            .args(["--task", "--keep-alive", "status"])
            .output()?;
        serde_json::from_slice::<Value>(&output.stdout)?
    };
    response["SessionId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| {
            std::io::Error::other(
                response["Message"]
                    .as_str()
                    .unwrap_or(tr!(cli_script_session_creation_failed))
                    .to_owned(),
            )
        })
}

pub fn run_once(args: &[String]) -> Result<Value, String> {
    use std::sync::{Arc, OnceLock};
    let script = Script::parse(args)?;
    let control = Control::default();
    let session = Arc::new(OnceLock::new());
    let owner = session.clone();
    control.route_actions(move || {
        let id = owner
            .get_or_init(open_action_session)
            .as_ref()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(vec!["--session".into(), id.clone()])
    });
    let result = script.execute(control, None);
    if let Some(Ok(id)) = session.get() {
        local::connect(&ritsukage_settings_core::data_directory())
            .and_then(|client| client.call(&["--session".into(), id.clone(), "exit".into()]))
            .map_err(|e| e.to_string())?;
    }
    Ok(result)
}

impl CaptureApp {
    pub(super) fn script_command(
        &mut self,
        ctx: &Context,
        args: &[String],
    ) -> Result<Option<Value>, String> {
        self.script_in_session(ctx, args, None)
    }

    pub(super) fn script_in_session(
        &mut self,
        ctx: &Context,
        args: &[String],
        session: Option<String>,
    ) -> Result<Option<Value>, String> {
        self.script_request(ctx, args, session, None)
    }

    pub(super) fn script_request(
        &mut self,
        ctx: &Context,
        args: &[String],
        session: Option<String>,
        live: Option<mpsc::Sender<String>>,
    ) -> Result<Option<Value>, String> {
        match args.get(1).map(String::as_str) {
            Some("list") => {
                let mut operations = self
                    .operations
                    .iter()
                    .filter(|op| op.session == session)
                    .map(|op| {
                        json!({
                            "Id": op.id,
                            "Started": op.started,
                            "Source": op.source,
                            "State": if op.control.cancelled() { "cancelling" } else { "running" },
                            "Kind": "script"
                        })
                    })
                    .collect::<Vec<_>>();
                if let Some(id) = self
                    .action_options
                    .id
                    .as_ref()
                    .filter(|_| self.tasks.foreground() == session.as_deref())
                {
                    operations.push(json!({"Id":id,"Started":self.action_options.started,"Kind":"action","State":"running"}));
                }
                Ok(Some(
                    json!({"Success":true,"ExitCode":0,"Operations":operations}),
                ))
            }
            Some("cancel") => {
                if self.action_options.id.is_some()
                    && self.tasks.foreground() == session.as_deref()
                    && args.get(2) == self.action_options.id.as_ref()
                {
                    self.cancel_recording();
                    return Ok(Some(
                        json!({"Success":true,"ExitCode":0,"OperationId":args[2]}),
                    ));
                }
                let op = self
                    .operations
                    .iter()
                    .find(|op| op.session == session && args.get(2) == Some(&op.id))
                    .ok_or(tr!(operation_not_found))?;
                op.control.cancel();
                Ok(Some(
                    json!({"Success":true,"ExitCode":0,"OperationId":op.id}),
                ))
            }
            _ if self.operations.len() >= 4 => Err(tr!(cli_script_concurrency_limit).into()),
            _ => {
                let script = Script::parse(args)?;
                if self
                    .operations
                    .iter()
                    .any(|op| op.id == script.id && op.session == session)
                    || self.action_options.id.as_ref() == Some(&script.id)
                        && self.tasks.foreground() == session.as_deref()
                {
                    return Err(tr!(cli_script_operation_id_in_use).into());
                }
                let control = Control::default();
                let worker_control = control.clone();
                let id = script.id.clone();
                if let Some(owner) = session.clone() {
                    let parent = id.clone();
                    control.route_actions(move || {
                        Ok(vec![
                            "--session".into(),
                            owner.clone(),
                            "--script-operation".into(),
                            parent.clone(),
                        ])
                    });
                }
                let source = script.path.display().to_string();
                let wake = ctx.clone();
                let worker = std::thread::Builder::new()
                    .name("command-script".into())
                    .spawn(move || {
                        let response = script.execute(worker_control, live);
                        wake.request_repaint();
                        response
                    })
                    .map_err(|e| e.to_string())?;
                self.operations.push(Operation {
                    id,
                    reply: None,
                    session,
                    started: timestamp(),
                    source,
                    worker,
                    control,
                });
                Ok(None)
            }
        }
    }
    pub(super) fn poll_operation(&mut self) {
        for index in (0..self.operations.len()).rev() {
            if !self.operations[index].worker.is_finished() {
                continue;
            }
            let operation = self.operations.swap_remove(index);
            let mut result = operation.worker.join().unwrap_or_else(
                |_| json!({"Success":false,"ExitCode":1,"Message":tr!(script_worker_interrupted)}),
            );
            if let Some(id) = operation.session {
                self.tasks.script_finished(&id, result["Output"].as_str());
                result["SessionId"] = json!(id);
            } else {
                if let Some(paths) = result["Outputs"].as_array() {
                    for path in paths.iter().filter_map(Value::as_str) {
                        self.publish(path.into());
                    }
                }
                self.output_message = result["Message"].as_str().unwrap_or_default().to_owned();
            }
            if let Some(tx) = operation.reply {
                let _ = tx.send(result);
            }
        }
    }
}
