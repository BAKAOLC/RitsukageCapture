use super::*;
use ritsukage_recording::{hdr_path, platform};

pub(super) struct Handle {
    id: String,
    outputs: Vec<PathBuf>,
    completion: Option<std::result::Result<bool, String>>,
}

impl Handle {
    fn value(&self) -> Result<Value> {
        let cancelled = match &self.completion {
            Some(Err(message)) => return Err(fail(message)),
            Some(Ok(cancelled)) => *cancelled,
            None => false,
        };
        Ok(
            json!({"id":self.id,"path":self.outputs[0],"outputs":self.outputs,"cancelled":cancelled}),
        )
    }
}

pub(super) fn settings(preset: &Preset, overrides: &Value) -> Result<Value> {
    let mut args = preset.record.clone();
    if let Some(nested) = overrides.get("videoSettings") {
        let nested = nested
            .as_object()
            .ok_or_else(|| fail(tr!(script_video_settings_object_required)))?;
        args.extend(nested.clone());
    }
    if let Some(overrides) = overrides.as_object() {
        args.extend(overrides.clone());
    } else if !overrides.is_null() {
        return Err(fail(tr!(script_recording_options_object_required)));
    }
    if let Some(divisor) = args.remove("divisor") {
        args.insert("scale".into(), divisor);
    }
    if let Some(cursor) = args.remove("includeCursor") {
        args.insert("cursor".into(), cursor);
    }
    Ok(Value::Object(args))
}

pub(super) fn tone_map(value: &Value) -> Result<u8> {
    match value {
        Value::String(s) if s == "HighlightCompression" => Ok(0),
        Value::String(s) if s == "ReferenceWhite" => Ok(1),
        Value::Number(n) if n.as_u64().is_some_and(|v| v <= 1) => Ok(n.as_u64().unwrap() as u8),
        _ => Err(fail(tr!(script_invalid_tone_mapping))),
    }
}

pub(super) fn native_options(args: &Value) -> Result<Value> {
    let mut values = args.clone();
    if let Some(tone) = args.get("toneMap").or_else(|| args.get("tone_map")) {
        values["tone_map"] = json!(tone_map(tone)?);
    }
    for (key, native) in [
        ("systemDevice", "system_device"),
        ("microphoneDevice", "microphone_device"),
    ] {
        if let Some(device) = args.get(key) {
            values[native] = device.clone();
        }
    }
    for (key, native) in [("systemAudio", "system"), ("microphone", "microphone")] {
        if let Some(on) = args[key].as_bool() {
            values[native] = if on { json!(100) } else { Value::Null };
        } else if key == "systemAudio" && args.get(key).is_some() {
            return Err(fail(tr!(script_system_audio_boolean_required)));
        }
    }
    Ok(values)
}

pub(super) fn resolve_audio(options: &mut Options, args: &Value, base: &Path) -> Result<()> {
    if options.audio_inputs.is_empty() {
        return Ok(());
    }
    let allowed = args["ffmpeg"] != false
        && args["use_ffmpeg"] != false
        && ritsukage_settings_core::load_or_default(&ritsukage_settings_core::settings_path())
            .map_err(fail)?
            .use_ffmpeg;
    for input in &mut options.audio_inputs {
        input.resolve(base, allowed).map_err(fail)?;
    }
    options.validate_audio().map_err(fail)
}

pub(super) fn paths(primary: &[PathBuf], paired: bool) -> Vec<PathBuf> {
    let mut paths = primary.to_vec();
    if paired {
        paths.extend(primary.iter().map(|path| hdr_path(path)));
    }
    paths
}

pub(super) fn reserve_paths(
    seen: &mut BTreeSet<PathBuf>,
    paths: &[PathBuf],
    overwrite: bool,
) -> Result<()> {
    for path in paths {
        let full = std::path::absolute(path).map_err(fail)?;
        #[cfg(windows)]
        let full = PathBuf::from(full.to_string_lossy().to_lowercase());
        if !seen.insert(full)
            || (path.try_exists().map_err(fail)? && (!overwrite || !path.is_file()))
        {
            return Err(fail(tr!(script_output_path_conflict, path.display())));
        }
    }
    Ok(())
}

// An overwrite is committed only after the recording has finished. A failed
// or cancelled recording leaves the old files untouched.
pub(super) fn publish(staging: tempfile::TempDir, destinations: &[PathBuf]) -> Result<()> {
    let staged = |path: &Path| staging.path().join(path.file_name().unwrap());
    let primary = &destinations[0];
    if let Some(companion) = destinations.get(1) {
        let backup = staging.path().join("previous");
        let existing = companion.try_exists().map_err(fail)?;
        if existing {
            fs::rename(companion, &backup).map_err(fail)?;
        }
        let mut published = false;
        let result = fs::rename(staged(companion), companion).and_then(|_| {
            published = true;
            fs::rename(staged(primary), primary)
        });
        if let Err(error) = result {
            if existing {
                if let Err(restore) = fs::rename(&backup, companion) {
                    let backup = staging.keep().join("previous");
                    return Err(fail(tr!(
                        script_output_restore_failed,
                        restore,
                        backup.display()
                    )));
                }
            } else if published {
                fs::remove_file(companion).map_err(fail)?;
            }
            return Err(fail(error));
        }
    } else {
        fs::rename(staged(primary), primary).map_err(fail)?;
    }
    Ok(())
}

fn animation(ext: &str) -> bool {
    matches!(ext, "gif" | "webp" | "apng")
}

pub(super) fn hdr_destination(raw: &str, args: &mut Value) -> Result<bool> {
    if !raw.to_ascii_lowercase().ends_with(".hdr.png") {
        return Ok(false);
    }
    if let Some(color) = args.get("color") {
        if serde_json::from_value::<ColorMode>(color.clone()).map_err(fail)? != ColorMode::Hdr {
            return Err(fail(tr!(script_primary_animation_formats)));
        }
    } else {
        args["color"] = json!(ColorMode::Hdr);
    }
    Ok(true)
}

pub(super) fn animation_settings(args: &mut Value, ext: &str, layout: bool) -> Result<()> {
    if layout && !cfg!(windows) || !animation(ext) {
        return Ok(());
    }
    let settings =
        ritsukage_settings_core::load_or_default(&ritsukage_settings_core::settings_path())
            .map_err(fail)?;
    inherit_colors(args, &settings.capture);
    Ok(())
}

fn inherit_colors(args: &mut Value, config: &ritsukage_settings_core::CaptureSettings) {
    if args.get("color").is_none() {
        args["color"] = json!(match config.color_mode {
            1 => ColorMode::Hdr,
            2 => ColorMode::Both,
            _ => ColorMode::Sdr,
        });
    }
    if args.get("toneMap").is_none() && args.get("tone_map").is_none() && config.tone_map != 0 {
        args["toneMap"] = json!(config.tone_map);
    }
}

/// A single HDR animation keeps an explicit APNG name. A format placeholder
/// uses the same .hdr.png suffix as the HDR side of a paired recording.
pub(super) fn output_name(raw: &str, ext: &str, color: ColorMode) -> String {
    let mut file = raw.replace("{ext}", ext);
    if color == ColorMode::Hdr && animation(ext) {
        let lower = file.to_ascii_lowercase();
        if lower.ends_with(".hdr.png") || raw.to_ascii_lowercase().ends_with(".apng") {
            return file;
        }
        if let Some(suffix) = [".gif", ".webp", ".png", ".apng"]
            .into_iter()
            .find(|s| lower.ends_with(s))
        {
            file.truncate(file.len() - suffix.len());
        }
        file.push_str(if file.to_ascii_lowercase().ends_with(".hdr") {
            ".png"
        } else {
            ".hdr.png"
        });
    } else if !Path::new(&file)
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case(ext))
    {
        file.push('.');
        file.push_str(ext);
    }
    file
}

// Both may omit its companion only when the target is known to be SDR.
pub(super) fn resolve_color(opts: &mut Options, layout: bool, args: &Value) -> Result<bool> {
    #[cfg(not(windows))]
    let _ = (args, layout);
    #[cfg(windows)]
    if !layout
        && (opts.color != ColorMode::Sdr
            || args.get("toneMap").is_some()
            || args.get("tone_map").is_some())
    {
        if !opts.target.supports_hdr().map_err(fail)? {
            if opts.color == ColorMode::Hdr {
                return Err(fail(tr!(script_display_hdr_disabled)));
            }
            opts.color = ColorMode::Sdr;
            return Ok(false);
        }
        if opts.color == ColorMode::Sdr {
            return Ok(true);
        }
    }
    if opts.color != ColorMode::Sdr {
        let ext = opts
            .path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        let supported = ext == "mp4"
            || if opts.color == ColorMode::Both {
                animation(&ext)
            } else {
                ext == "apng"
                    || opts
                        .path
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .ends_with(".hdr.png")
            };
        if !cfg!(windows) || !supported {
            return Err(fail(tr!(script_windows_hdr_recording_formats)));
        }
    }
    Ok(false)
}

pub(super) fn prepare(group: &StartGroup, opts: Options, mapped: bool) -> Job {
    #[cfg(windows)]
    if mapped {
        let target = Target {
            cursor: opts.cursor,
            ..opts.target
        };
        let fps = opts.fps;
        let tone = opts.tone_map;
        return group.prepare_with_factory(opts, move || {
            let [_, _, w, h] = target.bounds()?;
            let (width, height) = (w as u32, h as u32);
            let source = desktop::HdrLiveSource::open(target, fps, width, height, Some(tone))?;
            Ok(Box::new(MappedSource {
                source,
                width,
                height,
                frame: Default::default(),
            }))
        });
    }
    #[cfg(not(windows))]
    let _ = mapped;
    group.prepare(opts)
}

#[cfg(windows)]
struct MappedSource {
    source: desktop::HdrLiveSource,
    width: u32,
    height: u32,
    frame: std::cell::RefCell<desktop::HdrFrame>,
}

#[cfg(windows)]
impl ritsukage_recording::FrameSource for MappedSource {
    fn next(&self, timeout: Duration) -> anyhow::Result<Option<ritsukage_recording::Frame>> {
        if !self.source.capture(timeout)? {
            return Ok(None);
        }
        let mut frame = self.frame.borrow_mut();
        self.source.render_cached(&mut frame)?;
        let mut raw = std::mem::take(&mut frame.sdr);
        let row = self.width as usize * 4;
        let stride = frame.width as usize * 4;
        if row != stride {
            for y in 1..self.height as usize {
                raw.copy_within(y * stride..y * stride + row, y * row);
            }
        }
        raw.truncate(row * self.height as usize);
        Ok(Some(ritsukage_recording::Frame {
            width: self.width,
            height: self.height,
            raw,
        }))
    }
    fn recycle(&self, pixels: Vec<u8>) {
        self.frame.borrow_mut().sdr = pixels;
    }
    fn desktop_origin(&self) -> anyhow::Result<(i32, i32)> {
        Ok(self.source.desktop_origin()?)
    }
}

fn capabilities() -> Result<Value> {
    let mut formats = vec!["wav".to_owned()];
    if ritsukage_settings_core::load_or_default(&ritsukage_settings_core::settings_path())
        .map_err(fail)?
        .use_ffmpeg
    {
        formats.extend(ritsukage_ffmpeg_core::input_devices());
        formats.sort_unstable();
        formats.dedup();
    }
    let video = platform::video_capabilities();
    let audio = platform::audio_capabilities();
    #[cfg(target_os = "linux")]
    let (webm, webm_audio) = {
        use ritsukage_video_core::{AudioCodec, VideoCodec, VideoContainer, VideoProfile};
        let probe = |audio| {
            platform::validate_system_profile(&VideoProfile {
                container: VideoContainer::WebM,
                codec: VideoCodec::Vp9,
                width: 1280,
                height: 720,
                fps: 30,
                audio,
            })
            .is_ok()
        };
        (probe(None), probe(Some(AudioCodec::Opus)))
    };
    #[cfg(not(target_os = "linux"))]
    let (webm, webm_audio) = (true, true);
    Ok(json!({"available":video.h264 || webm || video.hdr,
        "mp4":video.h264,"webm":webm,"mp4Audio":video.h264 && video.aac,
        "webmAudio":webm_audio,"nativeAudio":audio.system || audio.microphone,
        "audioInputFormats":formats,"mp4Hdr":cfg!(windows) && video.hdr,"webmHdr":false}))
}

fn quality(crf: u64) -> Result<u8> {
    // Use the same presets as the C# settings importer (18, 23 and 28).
    Ok(match crf {
        0..=18 => 100,
        19..=23 => 100 - (crf as u8 - 18) * 4,
        24..=28 => 80 - (crf as u8 - 23) * 7,
        29..=51 => ((51 - crf) * 45 / 23) as u8,
        _ => return Err(fail(tr!(script_video_quality_range))),
    })
}

impl Host<'_> {
    fn start_video(&mut self, output: &str, opts: &Value) -> Result<Value> {
        let path = std::path::absolute(self.base.join(output)).map_err(fail)?;
        let mut args = settings(&self.preset, opts)?;
        let ext = opts["format"]
            .as_str()
            .or_else(|| opts["videoSettings"]["format"].as_str())
            .or_else(|| path.extension()?.to_str())
            .unwrap_or("mp4")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "mp4" | "webm")
            || !path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case(&ext))
        {
            return Err(fail(tr!(script_video_extension_mismatch)));
        }
        let config =
            ritsukage_settings_core::load_or_default(&ritsukage_settings_core::settings_path())
                .map_err(fail)?;
        inherit_colors(&mut args, &config.capture);
        if args.get("fps").is_none() {
            args["fps"] = json!(config.recording.fps);
        }
        if args.get("cursor").is_none() {
            args["cursor"] = json!(config.recording.include_cursor);
        }
        if args.get("scale").is_none() {
            args["scale"] = json!(config.panel["quick_divisor"].as_u64().unwrap_or(1));
        }
        let crf = opts
            .get("quality")
            .or_else(|| opts["videoSettings"].get("quality"))
            .map_or(23, |v| v.as_u64().unwrap_or(u64::MAX));
        args["quality"] = json!(quality(crf)?);
        let mut options = Self::options(&args, &ext)?;
        if self.preset.layout.is_none() && args.get("target").is_none() {
            options.target = self.target()?;
        }
        options.path = path.clone();
        let outputs = self.begin(options, vec![path], false, args["overwrite"] == true, &args)?;
        if self
            .active
            .as_ref()
            .is_some_and(|session| session.jobs[0].job.done())
        {
            self.end_recording(true)?;
        }
        let handle = Handle {
            id: format!(
                "{:08x}{:024x}",
                std::process::id(),
                Local::now().timestamp_nanos_opt().unwrap_or_default()
            ),
            outputs,
            completion: self.active.is_none().then_some(Ok(false)),
        };
        let value = handle.value()?;
        self.video = Some(handle);
        Ok(value)
    }

    pub(super) fn complete_video(&mut self, save: bool, result: &Result<()>) {
        if let Some(handle) = self.video.as_mut().filter(|h| h.completion.is_none()) {
            handle.completion = Some(result.as_ref().map(|_| !save).map_err(ToString::to_string));
        }
    }

    fn video_result(&mut self, action: &str, args: &[Value]) -> Result<Value> {
        if action == "video.capabilities" {
            return capabilities();
        }
        let key = args
            .first()
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| fail(tr!(script_video_path_or_recording_id_required)))?;
        let option = args.get(1).unwrap_or(&Value::Null);
        if action == "video.start" {
            return self.start_video(key, option);
        }
        let handle = self
            .video
            .as_ref()
            .filter(|h| h.id == key)
            .ok_or_else(|| fail(tr!(invalid_video_recording_id)))?;
        if handle.completion.is_none() {
            if action == "video.stop" {
                self.end_recording(option != true)?;
            } else {
                while self.active.is_some() {
                    self.wait(Duration::from_millis(20))?;
                }
            }
        }
        self.video.as_ref().unwrap().value()
    }

    pub(super) fn video_call(&mut self, action: &str, args: &[Value]) -> Result<Value> {
        let path = if action == "video.start" {
            args.first().and_then(Value::as_str).unwrap_or_default()
        } else {
            ""
        };
        let outcome = self.video_result(action, args);
        self.control.check()?;
        Ok(media::result(outcome, Path::new(path)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animation_color_uses_the_capture_defaults_and_keeps_explicit_names() {
        let config = ritsukage_settings_core::CaptureSettings {
            color_mode: 1,
            tone_map: 1,
            ..Default::default()
        };
        let mut args = json!({});
        inherit_colors(&mut args, &config);
        let options = Host::options(&args, "gif").unwrap();
        assert_eq!((options.color, options.tone_map), (ColorMode::Hdr, 1));
        for ext in ["gif", "webp", "apng"] {
            assert_eq!(
                output_name("选区.{ext}", ext, options.color),
                "选区.hdr.png"
            );
            assert_eq!(
                output_name("选区.hdr.{ext}", ext, options.color),
                "选区.hdr.png"
            );
            assert_eq!(output_name("选区.APNG", ext, options.color), "选区.APNG");
            assert_eq!(
                output_name("选区.hdr.png", ext, options.color),
                "选区.hdr.png"
            );
            let primary = PathBuf::from(output_name("选区.{ext}", ext, ColorMode::Both));
            let outputs = paths(&[primary], true);
            assert_eq!(outputs[0], PathBuf::from(format!("选区.{ext}")));
            assert_eq!(outputs[1], PathBuf::from("选区.hdr.png"));
        }
        let mut args = json!({"color":"Sdr","toneMap":"HighlightCompression"});
        inherit_colors(&mut args, &config);
        let options = Host::options(&args, "webp").unwrap();
        assert_eq!((options.color, options.tone_map), (ColorMode::Sdr, 0));
        assert!(hdr_destination("clip.hdr.png", &mut args).is_err());
        let mut args = json!({});
        assert!(hdr_destination("clip.hdr.png", &mut args).unwrap());
        assert_eq!(args["color"], "Hdr");
    }

    #[test]
    fn nested_video_options_reach_the_recorder_and_reserve_both_paths() {
        let args = settings(
            &Preset::default(),
            &json!({"videoSettings":{
                "color":"Both","toneMap":"ReferenceWhite","divisor":2,"includeCursor":false,
                "systemAudio":true,"systemDevice":"speaker","microphone":false
            }}),
        )
        .unwrap();
        let opts = Host::options(&args, "mp4").unwrap();
        assert_eq!(opts.color, ColorMode::Both);
        assert_eq!((opts.tone_map, opts.cursor, opts.divisor), (1, false, 2));
        assert_eq!((opts.system, opts.microphone), (Some(100), None));
        assert_eq!(opts.system_device.as_deref(), Some("speaker"));
        let dir = tempfile::tempdir().unwrap();
        let outputs = paths(&[dir.path().join("video.mp4")], true);
        let mut seen = BTreeSet::new();
        reserve_paths(&mut seen, &outputs, false).unwrap();
        assert!(reserve_paths(&mut seen, &[dir.path().join("video.hdr.mp4")], false).is_err());
    }
}
