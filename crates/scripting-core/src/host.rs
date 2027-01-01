//! Each script owns its recording group. Dropping the host cancels unfinished jobs.
mod actions;
mod control;
mod video;
pub use control::Control;
#[path = "media.rs"]
mod media;
#[path = "multi.rs"]
mod multi;
#[cfg(test)]
#[path = "scenario_tests.rs"]
mod scenario_tests;
#[path = "scene.rs"]
mod scene;
use super::rgscript::{run_at, wildcard};
use super::{
    run, validate, Preset, RgScriptExecutor, ScriptCommand, ScriptError, ScriptExecutor, ScriptTask,
};
use chrono::Local;
use ritsukage_document_output::{
    DocumentFormat, DocumentRequest, DocumentWriter, FileDocumentWriter,
};
use ritsukage_locale::tr;
use ritsukage_recognition_core::{
    BuiltinRecognition, RecognitionBackend, RecognitionKind, RecognitionRequest,
};
use ritsukage_recording::{
    desktop::{self, Target, WindowInfo},
    screenshot, ColorMode, Command, Job, Options, StartGroup,
};
use scene::Scene;
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

fn fail(error: impl std::fmt::Display) -> ScriptError {
    ScriptError::Execution(error.to_string())
}
type Result<T> = std::result::Result<T, ScriptError>;

pub enum Event {
    Print(String),
    Paused {
        file: PathBuf,
        line: usize,
        column: usize,
        locals: Value,
        frames: Vec<String>,
    },
    ErrorFrame {
        file: PathBuf,
        line: usize,
        column: usize,
        name: String,
    },
    Recording(bool),
    Saved(PathBuf),
}

pub struct ScriptRun<'a> {
    pub path: &'a Path,
    pub source: &'a str,
    pub preset: Option<&'a str>,
    pub args: &'a [String],
    pub control: Control,
    pub breakpoints: BTreeSet<usize>,
}

pub fn check_source(source: &str, path: &Path) -> Result<Vec<String>> {
    if is_json(path) {
        let task: ScriptTask =
            serde_json::from_str(source.trim_start_matches('\u{feff}')).map_err(fail)?;
        validate(&task)?;
        Ok(vec![])
    } else {
        super::preset_names(source).map_err(|error| error.in_file(path))
    }
}

fn is_json(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("json"))
}

fn parameters(args: &[String]) -> Result<Map<String, Value>> {
    let mut params = Map::new();
    if args.len() > 256 {
        return Err(fail(tr!(script_argument_limit)));
    }
    for item in args {
        let (key, value) = item
            .split_once('=')
            .ok_or_else(|| fail(tr!(script_argument_syntax)))?;
        if key.is_empty()
            || key.chars().any(char::is_control)
            || key.encode_utf16().count() > 128
            || value.encode_utf16().count() > 4096
        {
            return Err(fail(tr!(script_invalid_argument_length)));
        }
        let val = match value {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            "null" => Value::Null,
            _ => match value.trim().parse::<f64>() {
                Ok(n) if !n.is_finite() => return Err(fail(tr!(expected_a_finite_argument))),
                Ok(n) if n.fract() == 0. && n.abs() < 9_007_199_254_740_992. => json!(n as i64),
                Ok(n) => json!(n),
                Err(_) => json!(value),
            },
        };
        if params.insert(key.to_owned(), val).is_some() {
            return Err(fail(tr!(script_duplicate_argument, key)));
        }
    }
    Ok(params)
}

impl ScriptRun<'_> {
    pub fn execute(self, notify: impl FnMut(Event)) -> Result<Value> {
        let _lease = ritsukage_ipc_core::local::acquire(
            &ritsukage_settings_core::data_directory(),
            "capture.lock",
        )
        .map_err(fail)?;
        self.execute_independent(notify)
    }
    pub fn execute_independent(self, mut notify: impl FnMut(Event)) -> Result<Value> {
        if !self.args.is_empty() {
            self.control.update_params(self.args)?;
        }
        if !self.breakpoints.is_empty() {
            self.control.set_breakpoints(self.path, self.breakpoints);
        }
        let mut host = Host {
            debug: self.control.debugging(),
            error_depth: usize::MAX,
            control: self.control,
            notify: &mut notify,
            base: self.path.parent().unwrap_or(Path::new(".")).to_path_buf(),
            source: self.source,
            preset: Preset::default(),
            selected: None,
            active: None,
            video: None,
            capture_sources: Default::default(),
            recording_ended: false,
            scene: Scene::default(),
            results: Vec::new(),
            outputs: Vec::new(),
            sequence: 0,
            clipboard: None,
        };
        let result = if is_json(self.path) {
            let task: ScriptTask =
                serde_json::from_str(self.source.trim_start_matches('\u{feff}')).map_err(fail)?;
            run(&task, &mut host).and_then(|v| serde_json::to_value(v).map_err(fail))
        } else {
            run_at(self.source, self.preset, self.path, &mut host)
        };
        if host.control.ending() {
            host.end_recording(true)?;
            return Ok(Value::Null);
        }
        let returned = result?;
        if returned.get("ok") == Some(&Value::Bool(false)) {
            if let Some(error) = returned.get("error") {
                return Err(fail(
                    error
                        .as_str()
                        .map_or_else(|| error.to_string(), str::to_owned),
                ));
            }
        }
        host.control.check()?;
        host.end_recording(true)?;
        Ok(returned)
    }
}

pub fn run_file(path: &Path, preset: Option<&str>, args: &[String]) -> Result<Value> {
    let src = fs::read_to_string(path).map_err(fail)?;
    ScriptRun {
        path,
        source: &src,
        preset,
        args,
        control: Control::default(),
        breakpoints: BTreeSet::new(),
    }
    .execute_independent(|event| match event {
        Event::Print(s) => eprintln!("{s}"),
        Event::Saved(p) => eprintln!("{} {}", tr!(saved), p.display()),
        _ => {}
    })
}

struct Active {
    jobs: Vec<Track>,
    started: Instant,
    paused: Option<Instant>,
    multiple: bool,
}

struct Track {
    name: String,
    job: Job,
    paths: Vec<PathBuf>,
    paired: bool,
    copy: bool,
    scene: Scene,
    inherited: bool,
    staging: Option<tempfile::TempDir>,
}

struct Host<'a> {
    debug: bool,
    error_depth: usize,
    control: Control,
    notify: &'a mut dyn FnMut(Event),
    base: PathBuf,
    source: &'a str,
    preset: Preset,
    selected: Option<Target>,
    active: Option<Active>,
    video: Option<video::Handle>,
    capture_sources: std::collections::BTreeMap<String, media::CaptureSource>,
    recording_ended: bool,
    scene: Scene,
    results: Vec<Value>,
    outputs: Vec<PathBuf>,
    sequence: u64,
    clipboard: Option<arboard::Clipboard>,
}

fn string<'a>(obj: &'a Value, key: &str) -> Result<&'a str> {
    obj[key]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| fail(tr!(script_missing_key, key)))
}

fn available(path: PathBuf, paired: bool, reserved: &[PathBuf]) -> PathBuf {
    let Some(stem) = path.file_stem().map(|s| s.to_string_lossy()) else {
        return path;
    };
    let ext = path.extension().unwrap_or_default().to_string_lossy();
    let (stem, ext) =
        if ext.eq_ignore_ascii_case("png") && stem.to_ascii_lowercase().ends_with(".hdr") {
            (&stem[..stem.len() - 4], "hdr.png")
        } else {
            (stem.as_ref(), ext.as_ref())
        };
    let mut candidate = path.clone();
    let mut index = 1;
    while candidate.exists()
        || reserved.contains(&candidate)
        || (paired && ritsukage_recording::hdr_path(&candidate).exists())
    {
        candidate = path.with_file_name(format!("{stem}-{index}.{ext}"));
        index += 1;
    }
    candidate
}

fn find_window(preset: &Preset) -> Result<Option<WindowInfo>> {
    if preset.process.is_none() && preset.title.is_none() {
        return Ok(None);
    }
    let process = preset.process.as_deref().unwrap_or("*").to_lowercase();
    let title = preset.title.as_deref().unwrap_or("*").to_lowercase();
    Ok(desktop::window_details()
        .map_err(fail)?
        .into_iter()
        .find(|w| {
            let app = w.app_name.to_lowercase();
            !w.minimized
                && wildcard(
                    app.trim_end_matches(".exe"),
                    process.trim_end_matches(".exe"),
                )
                && wildcard(&w.title.to_lowercase(), &title)
        }))
}

fn region(preset: &Preset, window: Option<&WindowInfo>) -> Result<Target> {
    let mut target = Target::default();
    if let Some(area) = &preset.area {
        if area.kind == "screen" {
            target.desktop_region = Some(area.resolve(0, 0)?);
            return Ok(target);
        }
    }
    if let Some(window) = window {
        let [x, y, w, h] = if let Some(a) = &preset.area {
            a.resolve(window.width, window.height)?
        } else {
            [0, 0, window.width as i32, window.height as i32]
        };
        if preset.source_window {
            if x < 0
                || y < 0
                || x as u32 + w as u32 > window.width
                || y as u32 + h as u32 > window.height
            {
                return Err(fail(tr!(script_selection_outside_window)));
            }
            target.window = Some(window.id);
            target.region = Some([x as u32, y as u32, w as u32, h as u32]);
        } else {
            target.desktop_region =
                Some([window.x.saturating_add(x), window.y.saturating_add(y), w, h]);
        }
    } else if preset.process.is_some() || preset.title.is_some() || preset.source_window {
        return Err(fail(tr!(script_no_matching_window)));
    }
    Ok(target)
}

impl Host<'_> {
    fn select(&mut self) -> Result<Target> {
        let target = region(&self.preset, find_window(&self.preset)?.as_ref())?;
        self.selected = Some(target);
        Ok(target)
    }
    fn target(&mut self) -> Result<Target> {
        if let Some(target) = self.selected {
            Ok(target)
        } else {
            self.select()
        }
    }
    fn paths(&mut self, ext: &str, color: ColorMode) -> Result<Vec<PathBuf>> {
        self.sequence += 1;
        let now = Local::now();
        let name = self.preset.name.as_str();
        let title = find_window(&self.preset)?;
        let clean = |text: &str| text.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
        let template = |file: &str| {
            video::output_name(file, ext, color)
                .replace(
                    "{preset}",
                    &clean(if name.is_empty() { "record" } else { name }),
                )
                .replace("{timestamp}", &now.format("%Y%m%d-%H%M%S-%3f").to_string())
                .replace("{date}", &now.format("%Y-%m-%d").to_string())
                .replace("{time}", &now.format("%H-%M-%S").to_string())
                .replace("{sequence}", &self.sequence.to_string())
                .replace(
                    "{id}",
                    &format!(
                        "{:x}-{:x}",
                        std::process::id(),
                        now.timestamp_nanos_opt().unwrap_or_default()
                    ),
                )
                .replace(
                    "{process}",
                    &clean(title.as_ref().map_or("", |w| &w.app_name)),
                )
                .replace("{title}", &clean(title.as_ref().map_or("", |w| &w.title)))
        };
        let paired = color == ColorMode::Both;
        if self.preset.save.is_empty() {
            return Ok(vec![available(
                self.base.join(template("{preset}-{timestamp}.{ext}")),
                paired,
                &[],
            )]);
        }
        let mut paths = Vec::new();
        for (folder, file) in &self.preset.save {
            let path = available(self.base.join(folder).join(template(file)), paired, &paths);
            paths.push(path);
        }
        Ok(paths)
    }
    fn begin(
        &mut self,
        mut options: Options,
        paths: Vec<PathBuf>,
        copy: bool,
        overwrite: bool,
        args: &Value,
    ) -> Result<Vec<PathBuf>> {
        if self.active.is_some() {
            return Err(fail(tr!(script_already_recording)));
        }
        video::resolve_audio(&mut options, args, &self.base)?;
        let mapped = video::resolve_color(&mut options, self.preset.layout.is_some(), args)?;
        let paired = options.color == ColorMode::Both;
        let outputs = video::paths(&paths, paired);
        video::reserve_paths(&mut BTreeSet::new(), &outputs, overwrite)?;
        let staging = if overwrite {
            let parent = options.path.parent().unwrap();
            fs::create_dir_all(parent).map_err(fail)?;
            let folder = tempfile::tempdir_in(parent).map_err(fail)?;
            options.path = folder.path().join(options.path.file_name().unwrap());
            Some(folder)
        } else {
            None
        };
        let scene = self.scene.clone();
        let group = StartGroup::default();
        let job = if let Some(layout) = self.preset.layout.clone() {
            scene.prepare(&group, options, layout, self.base.clone())
        } else {
            video::prepare(&group, options, mapped)
        };
        let started = group.start(|| self.control.check())?;
        self.results.clear();
        self.outputs.clear();
        self.capture_sources.clear();
        self.active = Some(Active {
            jobs: vec![Track {
                name: "default".into(),
                job,
                paths,
                paired,
                copy,
                scene,
                inherited: false,
                staging,
            }],
            started,
            paused: None,
            multiple: false,
        });
        self.update_streams();
        (self.notify)(Event::Recording(true));
        Ok(outputs)
    }
    fn begin_multiple(&mut self, targets: &Value) -> Result<()> {
        self.start_many(targets)?;
        self.update_streams();
        Ok(())
    }
    fn modify_track(&mut self, operation: &str, name: &str) -> Result<()> {
        let result = self.control_track(operation, name);
        if matches!(operation, "stop" | "cancel") {
            if self.active.is_none() {
                self.complete_video(operation == "stop", &result);
            }
            self.update_streams();
        }
        result
    }
    fn end_recording(&mut self, save: bool) -> Result<()> {
        let result = self.finish(save);
        self.complete_video(save, &result);
        self.update_streams();
        result
    }
    fn start(&mut self, overrides: &Value) -> Result<()> {
        let mut args = video::settings(&self.preset, overrides)?;
        let ext = args["format"].as_str().unwrap_or("Gif").to_lowercase();
        video::animation_settings(&mut args, &ext, self.preset.layout.is_some())?;
        let mut options = Self::options(&args, &ext)?;
        if self.preset.layout.is_none() && args.get("target").is_none() {
            options.target = self.target()?;
        }
        let paths = self.paths(&ext, options.color)?;
        options.path = paths[0].clone();
        let copy = args["copy"].as_bool().unwrap_or(false);
        self.begin(options, paths, copy, false, &args)?;
        Ok(())
    }
    fn options(args: &Value, ext: &str) -> Result<Options> {
        if !matches!(ext, "gif" | "webp" | "apng" | "mp4" | "webm") {
            return Err(fail(tr!(script_unsupported_recording_format)));
        }
        let mut native = video::native_options(args)?;
        if args["quality"].is_string() {
            native.as_object_mut().unwrap().remove("quality");
        }
        let mut options: Options = serde_json::from_value(native).map_err(fail)?;
        for (key, field) in [("fps", &mut options.fps), ("scale", &mut options.divisor)] {
            if let Some(val) = args.get(key) {
                *field = val
                    .as_u64()
                    .filter(|n| (1..=100).contains(n))
                    .ok_or_else(|| fail(tr!(script_recording_percentage_range, key)))?
                    as u32;
            }
        }
        if let Some(quality) = args["quality"].as_str() {
            options.quality = match quality {
                "Best" => 100,
                "Balanced" => 80,
                "Fast" => 55,
                _ => return Err(fail(tr!(unknown_recording_quality))),
            }
        }
        if let Some(cursor) = args["cursor"].as_bool() {
            options.cursor = cursor;
        }
        options.use_ffmpeg = args["ffmpeg"].as_bool().unwrap_or(options.use_ffmpeg);
        if let Some(quality) = args["quality"].as_u64() {
            options.quality = quality.min(100) as u8;
        }
        if args["sound"] == true
            && args.get("systemAudio").is_none()
            && matches!(ext, "mp4" | "webm")
        {
            options.system = Some(100);
        }
        Ok(options)
    }
    fn copy(&mut self) -> Result<()> {
        self.copy_files(&self.outputs.clone())
    }
    fn copy_files(&mut self, paths: &[PathBuf]) -> Result<()> {
        if paths.is_empty() {
            return Err(fail(tr!(no_files_to_copy)));
        }
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new().map_err(fail)?);
        }
        self.clipboard
            .as_mut()
            .unwrap()
            .set()
            .file_list(paths)
            .map_err(fail)
    }
    fn advance(&mut self) -> Result<()> {
        self.control.check()?;
        if self.control.take_save()
            || self
                .active
                .as_ref()
                .is_some_and(|a| a.jobs.iter().all(|t| t.job.done()))
        {
            self.end_recording(true)?;
            self.recording_ended = true;
        }
        Ok(())
    }
    fn wait(&mut self, duration: Duration) -> Result<()> {
        let start = Instant::now();
        while start.elapsed() < duration {
            self.advance()?;
            std::thread::sleep(
                duration
                    .saturating_sub(start.elapsed())
                    .min(Duration::from_millis(20)),
            );
        }
        self.advance()
    }
    fn capture(&mut self, path: &Path, target: Target) -> Result<Value> {
        if self.active.is_some() {
            return Err(fail(tr!(script_stop_before_screenshot)));
        }
        screenshot(target, path).map_err(fail)?;
        (self.notify)(Event::Saved(path.to_owned()));
        self.outputs = vec![path.to_owned()];
        Ok(json!({"path":path,"bytes":fs::metadata(path).map_err(fail)?.len()}))
    }
}

impl ScriptExecutor for Host<'_> {
    fn execute(&mut self, cmd: &ScriptCommand) -> Result<()> {
        self.advance()?;
        let p = &cmd.parameters;
        match cmd.action.as_str() {
            "record.startMany" | "record_many" => {
                self.begin_multiple(&p["outputs"])?;
                if let Some(duration) = p["duration_ms"].as_u64() {
                    self.wait(Duration::from_millis(duration))?;
                    self.end_recording(true)?;
                }
            }
            "record.stop" => self.end_recording(true)?,
            "record.cancel" => self.end_recording(false)?,
            "record.pause" => self.set_paused(true)?,
            "record.resume" => self.set_paused(false)?,
            "record.pauseFor" | "record.resumeFor" | "record.stopFor" | "record.cancelFor" => {
                self.modify_track(&cmd.action[7..cmd.action.len() - 3], string(p, "name")?)?;
            }
            "wait" => self.wait(Duration::from_millis(
                p["duration_ms"]
                    .as_u64()
                    .ok_or_else(|| fail(tr!(duration_ms_is_required)))?,
            ))?,
            "record.outputs" => {
                let text = self.streams().to_string();
                (self.notify)(Event::Print(text));
            }
            "screenshot" => {
                let path = self.base.join(string(p, "path")?);
                if [
                    "color",
                    "hdrFormat",
                    "toneMap",
                    "tone_map",
                    "scalePercent",
                    "includeCursor",
                    "outputName",
                ]
                .iter()
                .any(|key| p.get(*key).is_some())
                {
                    let mut opts = p.clone();
                    if opts.get("scalePercent").is_none() {
                        opts["scalePercent"] = json!(100);
                    }
                    if opts.get("includeCursor").is_none() {
                        opts["includeCursor"] = json!(p["target"]["cursor"] == true);
                    }
                    self.capture_outputs(&p["path"], &opts, false)?;
                } else {
                    let target = if let Some(t) = p.get("target") {
                        serde_json::from_value(t.clone()).map_err(fail)?
                    } else {
                        self.target()?
                    };
                    self.capture(&path, target)?;
                }
            }
            "record" => {
                let raw = string(p, "path")?;
                let mut ext = Path::new(raw)
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_ascii_lowercase();
                let mut args = video::settings(&Preset::default(), p)?;
                if video::hdr_destination(raw, &mut args)? {
                    ext = "apng".into();
                }
                video::animation_settings(&mut args, &ext, false)?;
                let mut options = Self::options(&args, &ext)?;
                let path = self.base.join(video::output_name(raw, &ext, options.color));
                if options.duration_ms.is_none_or(|v| v == 0) {
                    return Err(fail(tr!(script_positive_recording_duration_required)));
                }
                options.path = path.clone();
                if args.get("target").is_none() {
                    options.target = self.target()?;
                }
                self.begin(options, vec![path], false, false, &args)?;
                while self.active.is_some() {
                    self.wait(Duration::from_millis(25))?;
                }
            }
            "recognize" => {
                let kind = match p["kind"].as_str().unwrap_or("qr") {
                    "qr" | "qrcode" => RecognitionKind::QrCode,
                    "ocr" => RecognitionKind::Ocr,
                    "barcode" => RecognitionKind::Barcode,
                    "privacy" => RecognitionKind::Privacy,
                    _ => return Err(fail(tr!(unknown_recognition_type))),
                };
                let response = BuiltinRecognition
                    .recognize(&RecognitionRequest {
                        kind,
                        encoded_image: fs::read(self.base.join(string(p, "path")?))
                            .map_err(fail)?,
                        language: p["language"].as_str().map(str::to_owned),
                    })
                    .map_err(fail)?;
                (self.notify)(Event::Print(
                    serde_json::to_string(&response).map_err(fail)?,
                ));
            }
            "export_document" => {
                let format = match p["format"].as_str().unwrap_or("table") {
                    "table" => DocumentFormat::Table,
                    "formula" => DocumentFormat::Formula,
                    "xlsx" => DocumentFormat::Xlsx,
                    "pdf" => DocumentFormat::Pdf,
                    _ => return Err(fail(tr!(unknown_document_format))),
                };
                let path = self.base.join(string(p, "output_path")?);
                FileDocumentWriter
                    .write(&DocumentRequest {
                        format,
                        content: string(p, "content")?.into(),
                        output_path: path.to_string_lossy().into(),
                    })
                    .map_err(fail)?;
                (self.notify)(Event::Saved(path));
            }
            "check_platform" => {
                (self.notify)(Event::Print(format!(
                    "{} · {:?} · {:?}",
                    desktop::backend_name(),
                    ritsukage_recording::platform::video_capabilities(),
                    ritsukage_recording::platform::audio_capabilities()
                )));
            }
            other => return Err(fail(tr!(script_unknown_task_action, other))),
        }
        Ok(())
    }
}

impl RgScriptExecutor for Host<'_> {
    fn cancelled(&self) -> bool {
        self.control.cancelled()
    }
    fn module_checkpoint(&mut self) -> Result<()> {
        self.advance()
    }
    fn configure(&mut self, p: &Preset) -> Result<()> {
        self.preset = p.clone();
        self.scene = Scene::new(p);
        Ok(())
    }
    fn debug_checkpoint(
        &mut self,
        file: &Path,
        line: usize,
        column: usize,
        forced: bool,
        frames: &[String],
        locals: impl FnOnce() -> Value,
    ) -> Result<()> {
        self.advance()?;
        if self.debug && self.control.pause_at(file, line, forced) {
            (self.notify)(Event::Paused {
                file: file.to_owned(),
                line,
                column,
                locals: locals(),
                frames: frames.to_vec(),
            });
            while self.control.paused() {
                self.control.wait_paused(self.active.is_some());
                self.advance()?;
            }
            self.control.check()?;
        }
        Ok(())
    }
    fn debug_error(&mut self, file: &Path, line: usize, column: usize, name: &str, depth: usize) {
        if self.debug && depth < self.error_depth {
            self.error_depth = depth;
            (self.notify)(Event::ErrorFrame {
                file: file.to_owned(),
                line,
                column,
                name: name.to_owned(),
            });
        }
    }
    fn print(&mut self, values: &[Value]) {
        (self.notify)(Event::Print(
            values
                .iter()
                .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
                .collect::<Vec<_>>()
                .join(" "),
        ));
    }
    fn call(&mut self, action: &str, args: &[Value]) -> Result<Value> {
        self.advance()?;
        let arg = args.first().unwrap_or(&Value::Null);
        match action {
            "wait" => self.wait(
                Duration::try_from_secs_f64(
                    arg.as_f64()
                        .ok_or_else(|| fail(tr!(script_wait_seconds_required)))?,
                )
                .map_err(fail)?,
            )?,
            // A standalone breakpoint is handled by debug_checkpoint before its statement.
            "breakpoint" => {}
            name if name.starts_with("actions.") => {
                return actions::call(name, args, &self.control)
            }
            name if name.starts_with("inputs.") || name.starts_with("input.") => {
                return super::channels::script_with_control(action, args, &self.control)
            }
            "select" => {
                self.select()?;
            }
            "start" | "record.start" => self.start(arg)?,
            "record.startMany" => self.begin_multiple(arg)?,
            "video.capabilities" | "video.start" | "video.stop" | "video.wait" => {
                return self.video_call(action, args)
            }
            "record.outputs" => return Ok(self.streams()),
            "record.pauseFor" | "record.resumeFor" | "record.stopFor" | "record.cancelFor" => {
                let name = arg
                    .as_str()
                    .ok_or_else(|| fail(tr!(an_output_name_is_required)))?;
                self.modify_track(&action[7..action.len() - 3], name)?;
            }
            "stop" | "record.stop" => self.end_recording(true)?,
            "cancel" | "record.cancel" => self.end_recording(false)?,
            "record.pause" | "pause" => self.set_paused(true)?,
            "record.resume" | "resume" => self.set_paused(false)?,
            name if name.starts_with("scene.") => return self.scene_action(&name[6..], args),
            "copy" => self.copy()?,
            "status" | "record.status" => {
                let window = find_window(&self.preset)?;
                let exists = window.is_some()
                    || (self.preset.process.is_none() && self.preset.title.is_none());
                let size = window
                    .as_ref()
                    .map(|w| (w.width, w.height))
                    .or_else(|| self.preset.layout.as_ref().map(|l| (l.width, l.height)))
                    .unwrap_or_default();
                let elapsed = self.active.as_ref().map_or(0., |a| {
                    a.paused
                        .unwrap_or_else(Instant::now)
                        .saturating_duration_since(a.started)
                        .as_secs_f64()
                });
                return Ok(
                    json!({"exists":exists,"width":size.0,"height":size.1,"recording":self.active.is_some(),"paused":self.active.as_ref().is_some_and(|a|a.paused.is_some()),"selected":self.selected.is_some(),"outputs":self.outputs,"streams":self.streams(),"output":self.outputs.first(),"elapsed":elapsed,"window":window}),
                );
            }
            "params.waitChanged" => return self.wait_changed(arg),
            name if name.starts_with("params.") => return self.control.parameter(action, args),
            "capture.save"
            | "capture.saveOutputs"
            | "image.compose"
            | "image.contactSheet"
            | "media.inspect"
            | "media.process"
            | "media.processMany"
            | "files.copy"
            | "files.exists"
            | "files.createDirectory"
            | "files.info" => return self.media(action, args),
            "math.min" | "math.max" | "min" | "max" | "math.round" | "math.floor" | "math.ceil"
            | "math.clamp" | "math.abs" | "math.sin" | "math.cos" | "math.tan" | "math.sqrt"
            | "math.pow" => {
                let vals = args
                    .iter()
                    .map(|a| a.as_f64().ok_or_else(|| fail(tr!(expected_a_number))))
                    .collect::<Result<Vec<_>>>()?;
                let n = *vals
                    .first()
                    .ok_or_else(|| fail(tr!(an_argument_is_required)))?;
                let val = match action {
                    "math.min" | "min" => vals.into_iter().fold(n, f64::min),
                    "math.max" | "max" => vals.into_iter().fold(n, f64::max),
                    "math.floor" => n.floor(),
                    "math.ceil" => n.ceil(),
                    "math.abs" => n.abs(),
                    "math.sin" => n.sin(),
                    "math.cos" => n.cos(),
                    "math.tan" => n.tan(),
                    "math.sqrt" if n >= 0. => n.sqrt(),
                    "math.pow" if vals.len() == 2 => n.powf(vals[1]),
                    "math.round" => n.round(),
                    "math.clamp" if vals.len() == 3 && vals[1] <= vals[2] => {
                        n.clamp(vals[1], vals[2])
                    }
                    _ => return Err(fail(tr!(invalid_numeric_range))),
                };
                return Ok(
                    if val.fract() == 0.0 && val.abs() < 9_007_199_254_740_992.0 {
                        json!(val as i64)
                    } else {
                        json!(val)
                    },
                );
            }
            _ => self.execute(&ScriptCommand {
                action: action.to_owned(),
                parameters: arg.clone(),
            })?,
        }
        Ok(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preset_selection_and_arguments() {
        let source = r#"preset "短片" { area screen(-320,2,320,120); record {fps 24; scale 2; format Gif;} save to "./captures" as "{preset}-{timestamp}.{ext}"; script { select(); return status().selected; } }
        preset "无捕获" {script { let 值=params.number("x",1); return 值 + 3; }}"#;
        let execute = |preset| {
            ScriptRun {
                source,
                path: Path::new("demo.rgpreset"),
                preset,
                args: &["x=4".into()],
                control: Control::default(),
                breakpoints: BTreeSet::new(),
            }
            .execute_independent(|_| {})
        };
        assert!(execute(None).is_err());
        assert_eq!(execute(Some("短片")).unwrap(), json!(true));
        assert_eq!(execute(Some("无捕获")).unwrap(), json!(7));
    }
    #[test]
    fn debug_stops_before_statement_and_can_cancel() {
        let control = Control::default();
        control.step();
        let run = ScriptRun {
            source: "wait(10);",
            path: Path::new("script.rgs"),
            preset: None,
            args: &[],
            control: control.clone(),
            breakpoints: BTreeSet::new(),
        };
        let result = run.execute_independent(|event| {
            if let Event::Paused { line, .. } = event {
                assert_eq!(line, 1);
                control.cancel()
            }
        });
        assert!(result.is_err());
    }
    #[test]
    fn language_examples() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/language");
        for name in [
            "01-values-and-expressions",
            "02-functions-and-control",
            "03-structures-and-collections",
            "04-types-and-patterns",
            "05-results-and-errors",
            "06-modules",
        ] {
            run_file(&dir.join(format!("{name}.rgpreset")), None, &[]).unwrap();
        }
    }
    #[test]
    fn module_paths_are_lexical_and_cycles_do_not_reenter_the_script() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.rgs");
        let lib = dir.path().join("lib");
        fs::create_dir(&lib).unwrap();
        fs::write(&main, "import {read} from './lib/read.rgs'; return read();").unwrap();
        fs::write(
            lib.join("read.rgs"),
            "export fn read(){import './data.rgs' as data; return data;}",
        )
        .unwrap();
        fs::write(lib.join("data.rgs"), "return 42;").unwrap();
        assert_eq!(run_file(&main, None, &[]).unwrap(), json!(42));
        let data = lib.join("data.rgs");
        fs::write(&data, "\n  throw 'test';").unwrap();
        let failure = run_file(&main, None, &[]).unwrap_err();
        let diagnostic = failure.diagnostic().unwrap();
        assert_eq!(diagnostic.file.as_deref(), Some(data.as_path()));
        assert_eq!((diagnostic.line, diagnostic.column), (2, 3));
        fs::write(lib.join("data.rgs"), "import '../main.rgs';").unwrap();
        assert!(run_file(&main, None, &[])
            .unwrap_err()
            .to_string()
            .contains("main.rgs"));
    }

    #[test]
    fn media_examples() {
        let root = tempfile::tempdir().unwrap();
        let assets = root.path().join("examples/assets");
        fs::create_dir_all(&assets).unwrap();
        fs::write(
            assets.join("moving-dot.gif"),
            include_bytes!("../../../examples/assets/moving-dot.gif"),
        )
        .unwrap();
        fs::write(
            assets.join("source-offline.png"),
            include_bytes!("../../../examples/assets/source-offline.png"),
        )
        .unwrap();
        for source in [
            include_str!("../../../examples/image-composition.rgpreset"),
            include_str!("../../../examples/media-processing.rgpreset"),
        ] {
            let result = ScriptRun {
                path: &root.path().join("examples/file.rgpreset"),
                source,
                preset: None,
                args: &[],
                control: Control::default(),
                breakpoints: BTreeSet::new(),
            }
            .execute_independent(|_| {})
            .unwrap();
            assert_eq!(result["ok"], true);
        }
        for output in [
            "images/composite.png",
            "images/frames.png",
            "media/thumbnail.png",
            "media/palette.gif",
            "media/preview.webp",
        ] {
            image::open(root.path().join("captures").join(output)).unwrap();
        }
    }
}
