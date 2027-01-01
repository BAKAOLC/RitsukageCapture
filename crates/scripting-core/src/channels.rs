//! Process-local input hub shared by the resident command handler and scripts.
mod hub;
mod mpegts;
mod transport;
mod wire;

use crate::{Control, ScriptError};
use image::RgbaImage;
use ritsukage_locale::tr;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, LazyLock, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_CHANNELS: usize = 16;
const MIB: usize = 1024 * 1024;
const MAX_BYTES: usize = 64 * MIB;
const POLL: Duration = Duration::from_millis(50);

pub fn clock() -> f64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_secs_f64()
}

pub fn valid_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

fn name_error() -> &'static str {
    tr!(input_channel_name_rules)
}

pub fn frame(name: &str) -> Option<(f64, Arc<RgbaImage>)> {
    frame_at(name, clock(), f64::INFINITY, false)
}

/// Select on the receiver's time axis. The caller freezes the returned Arc
/// during paused playback, independent of subsequent publisher connections.
pub fn frame_at(
    name: &str,
    target_timestamp: f64,
    stale_after: f64,
    hold_last: bool,
) -> Option<(f64, Arc<RgbaImage>)> {
    hub::frame_at(name, target_timestamp, stale_after, hold_last)
}

struct Listener {
    transport: &'static str,
    format: &'static str,
    endpoint: String,
    stop: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}

impl Listener {
    fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.worker.thread().unpark();
    }
    fn join(self, name: &str) {
        let _ = self.worker.join();
        hub::remove(name);
    }
}

// Workers only access hub state. A command can therefore join a listener
// while holding this registry lock without racing a new listener of the same name.
static LISTENERS: LazyLock<Mutex<BTreeMap<String, Listener>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

pub fn shutdown() {
    let mut active = LISTENERS.lock().unwrap();
    for listener in active.values() {
        listener.request_stop();
    }
    for (name, listener) in std::mem::take(&mut *active) {
        listener.join(&name);
    }
}

fn listen(name: &str, args: &[String]) -> Result<Listener, String> {
    if !valid_name(name) {
        return Err(name_error().into());
    }
    let mut transport = "pipe";
    let mut endpoint = None;
    let mut format = "framed";
    let (mut width, mut height) = (0u32, 0u32);
    let mut idle = 30u64;
    let mut seen = BTreeSet::new();
    for pair in args.chunks(2) {
        let [key, value] = pair else {
            return Err(tr!(input_listener_missing_option_value).into());
        };
        if !seen.insert(key) {
            return Err(tr!(input_listener_duplicate_option, key));
        }
        match key.as_str() {
            "--transport" => {
                transport = match value.as_str() {
                    "tcp" => "tcp",
                    "pipe" => "pipe",
                    _ => return Err(tr!(input_listener_invalid_transport).into()),
                }
            }
            "--endpoint" => endpoint = Some(value.as_str()),
            "--format" if value == "framed" => {}
            "--format" if value == "mpegts" => format = "mpegts",
            "--format" => return Err(tr!(input_listener_invalid_format).into()),
            "--idle-timeout" => {
                idle = value
                    .parse()
                    .ok()
                    .filter(|v| (1..=300).contains(v))
                    .ok_or_else(|| tr!(input_listener_timeout_range).to_owned())?;
            }
            "--width" | "--height" => {
                let dimension = value
                    .parse::<u32>()
                    .map_err(|_| tr!(input_listener_invalid_dimension, key))?;
                if key == "--width" {
                    width = dimension;
                } else {
                    height = dimension;
                }
            }
            _ => return Err(tr!(input_listener_invalid_option, key)),
        }
    }
    let decoder = if format == "mpegts" {
        Some(mpegts::Decoder::new(width, height)?)
    } else {
        None
    };
    let (server, endpoint) = transport::bind(transport, endpoint).map_err(|e| e.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let receiver = wire::Receiver {
        name: name.to_owned(),
        stop: stop.clone(),
        timeout: Duration::from_secs(idle),
        decoder,
    };
    let worker = thread::Builder::new()
        .name(format!("input-{name}"))
        .spawn(move || server.run(receiver))
        .map_err(|e| e.to_string())?;
    Ok(Listener {
        transport,
        format,
        endpoint,
        stop,
        worker,
    })
}

pub fn command(args: &[String]) -> Result<Value, String> {
    let mut active = LISTENERS.lock().unwrap();
    match args {
        [group, verb] if group == "input" && verb == "list" => {}
        [group, verb, name] if group == "input" && verb == "stop" => {
            if let Some(listener) = active.remove(name) {
                listener.request_stop();
                listener.join(name);
            }
        }
        [group, verb, name, options @ ..] if group == "input" && verb == "listen" => {
            if active.contains_key(name) {
                return Err(tr!(input_channel_already_listening, name));
            }
            if active.len() >= MAX_CHANNELS {
                return Err(tr!(input_channel_listener_limit).into());
            }
            active.insert(name.clone(), listen(name, options)?);
        }
        _ => return Err(tr!(input_channel_usage).into()),
    }
    let inputs: Vec<Value> = active
        .iter()
        .map(|(name, listener)| hub::info(name, listener))
        .collect();
    Ok(json!({"Success":true, "ExitCode":0, "Inputs":inputs, "InputClock":clock()}))
}

pub fn script(action: &str, args: &[Value]) -> Result<Value, ScriptError> {
    dispatch(action, args, None)
}

pub fn script_with_control(
    action: &str,
    args: &[Value],
    control: &Control,
) -> Result<Value, ScriptError> {
    dispatch(action, args, Some(control))
}

fn dispatch(action: &str, args: &[Value], control: Option<&Control>) -> Result<Value, ScriptError> {
    let invalid = || ScriptError::Execution(tr!(input_channel_invalid_arguments).into());
    let op = action
        .strip_prefix("inputs.")
        .or_else(|| action.strip_prefix("input."))
        .ok_or_else(invalid)?;
    match (op, args) {
        ("names", []) => Ok(hub::names()),
        ("clock", []) => Ok(json!(clock())),
        ("read", [Value::String(name)]) => hub::read(name, -1, Duration::ZERO, control),
        ("wait", [Value::String(name), rest @ ..]) if rest.len() <= 2 => {
            if !valid_name(name) {
                return Err(ScriptError::Execution(name_error().into()));
            }
            let version = rest
                .first()
                .map_or(Some(-1.), Value::as_f64)
                .ok_or_else(invalid)?;
            let seconds = rest
                .get(1)
                .map_or(Some(30.), Value::as_f64)
                .ok_or_else(invalid)?;
            if !(-1.0..=9_007_199_254_740_991.0).contains(&version)
                || version.fract() != 0.
                || !(0.0..=86400.0).contains(&seconds)
            {
                return Err(invalid());
            }
            hub::read(
                name,
                version as i64,
                Duration::from_secs_f64(seconds),
                control,
            )
        }
        _ => Err(invalid()),
    }
}
