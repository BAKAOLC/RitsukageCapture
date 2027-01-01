use super::*;
use ritsukage_desktop::window_details;

pub(super) fn progress(reply: &mut Value, p: ritsukage_recording::Report) {
    let elapsed = p.duration_ms as f64 / 1000.;
    reply["Captured"] = json!(p.captured);
    reply["Encoded"] = json!(p.frames);
    reply["Frames"] = json!(p.frames);
    reply["Missed"] = json!(p.missed);
    reply["DurationMs"] = json!(p.duration_ms);
    reply["ElapsedSeconds"] = json!(elapsed);
    reply["CapturedFps"] = json!(if elapsed > 0. {
        p.captured as f64 / elapsed
    } else {
        0.
    });
    reply["Finalizing"] = json!(p.finalizing);
}

pub(super) fn matches(pattern: &str, value: &str) -> bool {
    let pattern = pattern.to_lowercase();
    let value: Vec<char> = value.to_lowercase().chars().collect();
    let mut row = vec![false; value.len() + 1];
    row[0] = true;
    for ch in pattern.chars() {
        if ch == '*' {
            for j in 1..row.len() {
                row[j] |= row[j - 1];
            }
        } else {
            for j in (1..row.len()).rev() {
                row[j] = row[j - 1] && (ch == '?' || ch == value[j - 1]);
            }
            row[0] = false;
        }
    }
    row[value.len()]
}

impl CaptureApp {
    pub(super) fn commands(&mut self, ctx: &Context) {
        if let Some(args) = self.initial.take() {
            if !args.is_empty() {
                if let Err(e) = self.execute(ctx, &args) {
                    self.output_message = e;
                    self.hidden = false;
                }
            }
        }
        while let Ok(request) = self.server.inbox.try_recv() {
            let count = self.operations.len();
            let response = match self.dispatch(ctx, &request.args, request.reply.clone()) {
                Err(msg) => json!({"Success":false,"Message":msg,"ExitCode":1}),
                Ok(None) => {
                    if self.operations.len() > count {
                        self.operations.last_mut().unwrap().reply = Some(request.reply);
                    } else if !matches!(
                        request.args.first().map(String::as_str),
                        Some("--session" | "--new-session" | "--one-shot")
                    ) || request
                        .args
                        .get(1)
                        .is_some_and(|id| id == sessions::DEFAULT)
                    {
                        self.waiting = Some(request.reply);
                    }
                    continue;
                }
                Ok(Some(value)) => value,
            };
            let _ = request.reply.send(response);
        }
    }
    pub(super) fn execute(
        &mut self,
        ctx: &Context,
        args: &[String],
    ) -> Result<Option<Value>, String> {
        let arg = |i: usize| args.get(i).map(String::as_str);
        let cmd = arg(0).unwrap_or("show");
        let mut message = String::from(tr!(ready));
        match cmd {
            "actions" | "action" => return self.actions(ctx, args),
            "script" => return self.script_command(ctx, args),
            "input" => return ritsukage_scripting_core::channels::command(args).map(Some),
            "debug" if arg(1) != Some("run") || !self.busy() => {
                self.script.debug_command(ctx, args)?
            }
            "logs" if matches!(arg(1), Some("path" | "open")) => {
                let dir = self
                    .log_directory(arg(1) == Some("open"))
                    .map_err(|e| e.to_string())?;
                return Ok(Some(json!({"Success":true,"ExitCode":0,"Output":dir})));
            }
            "show" => self.show_dashboard(ctx),
            "hide" => self.hidden = true,
            "--serve" | "--silent" => {}
            "exit" => {
                self.quit = true;
                if self.recording {
                    self.stop_recording();
                } else if self.busy() {
                    self.cancel_recording();
                }
            }
            "status" => {
                let p = self
                    .tasks
                    .interactive()
                    .map(Job::progress)
                    .unwrap_or_default();
                let state = if self.quit {
                    "closing"
                } else if p.finalizing {
                    "processing"
                } else if self.recording {
                    if self.paused {
                        "paused"
                    } else {
                        "recording"
                    }
                } else if self.action.is_some() {
                    "waiting"
                } else if self.selection.is_some() {
                    "selecting"
                } else if self.script.is_running() {
                    "processing"
                } else if self.selected.is_some() || self.settings_open {
                    "configuring"
                } else {
                    "idle"
                };
                let mut status = json!({"Success":true,"ExitCode":0,"State":state,
                    "Message":self.output_message,"SessionId":sessions::DEFAULT,
                    "Busy":self.busy(),"Recording":self.recording,"Paused":self.paused,
                    "Output":self.last_output,"Outputs":self.last_output.iter().chain(self.last_companion.iter()).collect::<Vec<_>>(),
                    "Region":Self::status_region(self.target),"ScriptRunning":self.script.is_running()||self.operations.iter().any(|op| op.session.is_none()),
                    "Streams":self.tasks.streams()});
                progress(&mut status, p);
                self.script.append_status(&mut status);
                return Ok(Some(status));
            }
            "settings" | "editor" | "image-editor" | "animation-editor" | "pin-files"
                if self.busy() =>
            {
                return Err(tr!(cli_finish_current_task).into())
            }
            "settings" if arg(1) == Some("open") => self.open_tool(Tool::Settings),
            "video-review" if !self.busy() => {
                self.review
                    .open(Path::new(arg(1).ok_or(tr!(missing_video_file))?))?;
                self.present(Tool::VideoReview);
            }
            "settings"
                if arg(2) == Some("/System/StartWithWindows")
                    && self.tasks.foreground().is_none() =>
            {
                use ritsukage_settings_core::startup::{self, Status};
                let status = match (arg(1), arg(3)) {
                    (Some("get"), None) => startup::status(),
                    (Some("set"), Some("true")) => startup::set_enabled(true),
                    (Some("set"), Some("false")) | (Some("reset"), None) => {
                        startup::set_enabled(false)
                    }
                    _ => return Err(tr!(cli_startup_requires_boolean).into()),
                }
                .map_err(|e| e.to_string())?;
                let reply = json!({"Success":true,"ExitCode":0,"SettingsValue":status==Status::Enabled,"Registration":format!("{status:?}")});
                self.login = Some(Ok(status));
                return Ok(Some(reply));
            }
            "settings" => {
                self.settings.panel = self.recorder.save_preferences();
                let area = self.settings.last_area;
                let window = self.settings.prefer_window_source;
                let value = config_command::apply(&mut self.settings, args)?;
                if matches!(arg(1), Some("set" | "reset" | "import")) {
                    if self.settings.last_area != area
                        || self.settings.prefer_window_source != window
                    {
                        self.target = Target {
                            desktop_region: self
                                .settings
                                .last_area
                                .filter(|_| !self.settings.prefer_window_source),
                            ..Default::default()
                        };
                    }
                    self.recorder.restore_preferences(&self.settings.panel);
                    self.quick_format.clone_from(&self.settings.quick_format);
                    self.video_format.clone_from(&self.settings.video_format);
                    self.shortcuts_enabled = !self.settings.shortcuts_disabled;
                    self.apply_language();
                    dashboard::apply_style(ctx, &self.settings);
                    self.apply_theme_font();
                    self.apply_dialog_styles();
                    self.apply_shortcuts();
                    self.persist();
                }
                return Ok(Some(value));
            }
            "editor" => {
                if let Some(path) = arg(1) {
                    self.script.open(Path::new(path))?;
                }
                self.present(Tool::ScriptEditor);
            }
            "image-editor" | "animation-editor" => {
                let animated = cmd == "animation-editor";
                let tool = if let Some(path) = arg(1) {
                    self.editor_tools.open_file(Path::new(path), animated)?
                } else if animated {
                    Tool::AnimationEditor
                } else {
                    Tool::ImageEditor
                };
                self.present(tool);
            }
            "windows" => {
                message = window_details()
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .take(100)
                    .map(|w| {
                        format!(
                            "{}\t{}\t{}\t{},{},{},{}",
                            w.id, w.app_name, w.title, w.x, w.y, w.width, w.height
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            "presets" => {
                message = self
                    .settings
                    .preset_files
                    .iter()
                    .filter_map(|p| {
                        std::fs::read_to_string(p)
                            .ok()
                            .and_then(|s| ritsukage_scripting_core::check_source(&s, p).ok())
                    })
                    .flatten()
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            "pins" if matches!(arg(1), Some("show" | "hide")) => {
                self.set_pins_visible(arg(1) == Some("show"))
            }
            "pin-files" if args.len() > 1 => {
                for path in &args[1..] {
                    self.pin_file(path.into())?;
                }
            }
            "stop" if self.recording || matches!(self.action, Some((_, Action::Record(_)))) => {
                self.stop_recording()
            }
            "pause" | "resume" if self.recording => {
                if self.paused != (cmd == "pause") {
                    self.toggle_pause();
                }
            }
            "cancel" if self.busy() => self.cancel_recording(),
            "preset" if arg(1) == Some("stop") => self.script.stop_preset(),
            "preset" if arg(1) == Some("params") => self.script.update_params(&args[2..])?,
            "start" | "select" | "select-window" | "screenshot" | "scroll" | "preset"
            | "quick-recorder" | "video-recorder" | "debug"
                if self.busy() =>
            {
                return Err(tr!(capture_in_progress).into())
            }
            "preset" if arg(1) == Some("activate") => {
                let name = arg(2).ok_or(tr!(missing_preset_name))?;
                let path = self
                    .settings
                    .preset_files
                    .iter()
                    .find(|path| {
                        std::fs::read_to_string(path)
                            .ok()
                            .and_then(|src| ritsukage_scripting_core::check_source(&src, path).ok())
                            .is_some_and(|names| names.iter().any(|n| n == name))
                    })
                    .ok_or(tr!(preset_not_found))?;
                self.script.run_preset(path, Some(name), &[], ctx)?;
            }
            "preset" if arg(1) == Some("run") => {
                let path = Path::new(arg(2).ok_or(tr!(missing_preset_path))?);
                let name = arg(3).filter(|s| *s != "--arg");
                let mut params = Vec::new();
                for pair in args[3 + usize::from(name.is_some())..].chunks(2) {
                    if pair.len() != 2 || pair[0] != "--arg" {
                        return Err(tr!(cli_action_argument_usage).into());
                    }
                    params.push(pair[1].clone());
                }
                self.script.run_preset(path, name, &params, ctx)?;
            }
            "quick-recorder" | "video-recorder" => self.open_tool(if cmd == "quick-recorder" {
                Tool::QuickRecording
            } else {
                Tool::VideoRecording
            }),
            "select" | "select-window" if cmd == "select-window" || args.len() > 1 => {
                let (target, area) = resolve_target(args)?;
                self.target = target;
                self.remember_recording_source();
                self.settings.last_area = Some(area);
                message = tr!(region_selected).into();
            }
            "select" | "screenshot" | "scroll" | "start" => {
                match cmd {
                    "select" if args.len() == 1 => self.select_recording_area(false),
                    "screenshot" if arg(1) == Some("hdr") => {
                        let monitor = arg(2)
                            .map(str::parse)
                            .transpose()
                            .map_err(|_| tr!(invalid_display_id))?;
                        self.select(
                            Mode::Hdr,
                            Target {
                                monitor,
                                ..Default::default()
                            },
                        );
                    }
                    "screenshot"
                        if arg(1).is_none()
                            && !self.has_target()
                            && self.prefers_window_selection() =>
                    {
                        self.select_interactive(Mode::Screenshot);
                    }
                    "screenshot" => {
                        let t = match arg(1) {
                            None if self.target.window.is_some() => self.target,
                            None | Some("screen") => Target::default(),
                            Some("window") if self.target.window.is_some() => self.target,
                            Some("window") => {
                                return self.actions(
                                    ctx,
                                    &[
                                        "actions".into(),
                                        "run".into(),
                                        "kind".into(),
                                        "Screenshot".into(),
                                        "--parameter".into(),
                                        "window".into(),
                                    ],
                                )
                            }
                            _ => return Err(tr!(cli_invalid_screenshot_source).into()),
                        };
                        self.select(Mode::Screenshot, t);
                    }
                    "scroll" => self.open_tool(Tool::LongScreenshot),
                    "start" => {
                        let path = arg(1).map(PathBuf::from).unwrap_or_else(|| {
                            unique_output_path(
                                &self.settings.output_directory,
                                "capture",
                                &self.quick_format,
                            )
                        });
                        self.start_recording(self.recorder_options(path));
                    }
                    _ => return Err(tr!(cli_select_usage).into()),
                }
                if self.action.is_none() {
                    return Err(self.output_message.clone());
                }
                return Ok(None);
            }
            _ => return Err(tr!(cli_command_unavailable, cmd)),
        }
        Ok(Some(
            json!({"Success":true,"ExitCode":0,"Message":message,"Region":self.settings.last_area.filter(|_| Self::target_selected(self.target))}),
        ))
    }

    // Status describes the session's selected source even while a floating
    // recorder uses a temporary screenshot selection.
    pub(super) fn status_region(target: Target) -> Option<[i32; 4]> {
        if !Self::target_selected(target) {
            return None;
        }
        if let Some(rect) = target.desktop_region.filter(|_| target.region.is_none()) {
            return Some(rect);
        }
        target.bounds().ok()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn title_match() {
        assert!(matches("*编辑?", "A编辑器"));
        assert!(!matches("??", "X"));
        assert!(matches("FOO*", "foo"));
    }

    #[test]
    fn status_uses_the_selected_source_without_defaulting_to_a_display() {
        assert_eq!(CaptureApp::status_region(Target::default()), None);
        let area = [-640, 32, 480, 360];
        let target = Target {
            desktop_region: Some(area),
            ..Default::default()
        };
        assert_eq!(CaptureApp::status_region(target), Some(area));
    }
}

pub(super) fn resolve_target(args: &[String]) -> Result<(Target, [i32; 4]), String> {
    match args.first().map(String::as_str) {
        Some("select") if args.len() == 5 => {
            let mut area = [0; 4];
            for (slot, input) in area.iter_mut().zip(&args[1..]) {
                *slot = input
                    .parse::<i32>()
                    .map_err(|_| tr!(cli_region_requires_integers))?;
            }
            let target = Target {
                desktop_region: Some(area),
                ..Default::default()
            };
            Ok((target, target.bounds().map_err(|e| e.to_string())?))
        }
        Some("select-window") if args.len() >= 2 => {
            let w = window_details()
                .map_err(|e| e.to_string())?
                .into_iter()
                .find(|w| {
                    !w.minimized
                        && matches(
                            args[1]
                                .strip_suffix(".exe")
                                .or_else(|| args[1].strip_suffix(".EXE"))
                                .unwrap_or(&args[1]),
                            &w.app_name,
                        )
                        && matches(args.get(2).map_or("*", String::as_str), &w.title)
                })
                .ok_or(tr!(no_matching_window))?;
            Ok((
                Target {
                    window: Some(w.id),
                    ..Default::default()
                },
                [w.x, w.y, w.width as i32, w.height as i32],
            ))
        }
        _ => Err(tr!(cli_region_or_window_usage).into()),
    }
}
