use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
pub mod channels;
mod host;
mod rgscript;
mod video_source;
pub use host::{check_source, run_file, Control, Event, ScriptRun};
pub use rgscript::{preset_names, run_named, Preset};
pub use rgscript::{run_rgscript, RgScriptDiagnostic, RgScriptExecutor, RgScriptValue};
pub const MAX_COMMANDS: usize = 4096;
pub const MAX_ACTION_LENGTH: usize = 128;
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptCommand {
    pub action: String,
    #[serde(default)]
    pub parameters: Value,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptTask {
    pub version: u32,
    pub commands: Vec<ScriptCommand>,
    #[serde(default)]
    pub headless: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskResult {
    pub succeeded: bool,
    pub completed: usize,
    pub message: String,
}
#[derive(Debug, Error)]
pub enum ScriptError {
    #[error("{}", tr!(unsupported_script_version))]
    UnsupportedVersion,
    #[error("{}", tr!(script_empty_action))]
    EmptyAction,
    #[error("{}: {}", tr!(task_failed), .0)]
    Execution(String),
    #[error("{}: {}", tr!(task_failed), .0)]
    Diagnostic(Box<RgScriptDiagnostic>),
}
impl ScriptError {
    pub fn diagnostic(&self) -> Option<&RgScriptDiagnostic> {
        match self {
            Self::Diagnostic(diagnostic) => Some(diagnostic),
            _ => None,
        }
    }

    fn in_file(mut self, file: &std::path::Path) -> Self {
        if let Self::Diagnostic(diagnostic) = &mut self {
            diagnostic.file.get_or_insert_with(|| file.to_owned());
        }
        self
    }
}
pub trait ScriptExecutor {
    fn execute(&mut self, command: &ScriptCommand) -> Result<(), ScriptError>;
}
pub fn validate(task: &ScriptTask) -> Result<(), ScriptError> {
    if task.version != 1 {
        return Err(ScriptError::UnsupportedVersion);
    }
    if task.commands.len() > MAX_COMMANDS {
        return Err(ScriptError::Execution(tr!(
            script_command_limit,
            MAX_COMMANDS
        )));
    }
    for command in &task.commands {
        if command.action.trim().is_empty() {
            return Err(ScriptError::EmptyAction);
        }
        if command.action.chars().count() > MAX_ACTION_LENGTH {
            return Err(ScriptError::Execution(tr!(
                script_action_name_limit,
                MAX_ACTION_LENGTH
            )));
        }
        if !command.parameters.is_null() && !command.parameters.is_object() {
            return Err(ScriptError::Execution(tr!(
                script_action_parameters_object_required,
                command.action
            )));
        }
    }
    Ok(())
}
pub fn run<E: ScriptExecutor>(
    task: &ScriptTask,
    executor: &mut E,
) -> Result<TaskResult, ScriptError> {
    validate(task)?;
    for (index, command) in task.commands.iter().enumerate() {
        executor.execute(command)?;
        if index + 1 == task.commands.len() {
            return Ok(TaskResult {
                succeeded: true,
                completed: index + 1,
                message: tr!(task_finished).into(),
            });
        }
    }
    Ok(TaskResult {
        succeeded: true,
        completed: 0,
        message: tr!(task_no_commands).into(),
    })
}
