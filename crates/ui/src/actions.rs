//! Legacy action IDs and shortcut bindings enter the same command dispatcher as
//! the launcher. Per-invocation geometry and output overrides never enter settings.
use super::*;
use std::collections::BTreeMap;

// Persisted C# enum values are ordinal. Keep this order even when the tray
// presents related commands in a different order.
macro_rules! catalog {
    ($($kind:ident => $label:expr),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u32)]
        pub(super) enum Kind { $($kind),+ }

        impl Kind {
            pub(super) const ALL: &'static [Self] = &[$(Self::$kind),+];
            pub(super) fn label(self) -> &'static str { match self { $(Self::$kind => $label),+ } }
            pub(super) fn name(self) -> &'static str { match self { $(Self::$kind => stringify!($kind)),+ } }
        }
    }
}

catalog! {
    SelectRegion => tr!(select_region),
    ToggleRecording => tr!(start_or_stop_recording),
    StartRecording => tr!(start_recording),
    StopRecording => tr!(stop_recording),
    Screenshot => tr!(screenshot),
    RunPreset => tr!(run_preset),
    OpenScriptEditor => tr!(open_script_editor),
    OpenImageEditor => tr!(open_image_editor),
    OpenVideoRecorder => tr!(open_video_recorder),
    OpenOutputDirectory => tr!(open_output_folder),
    ShowMainWindow => tr!(show_main_window),
    HideMainWindow => tr!(hide_main_window),
    ShowPinnedImages => tr!(show_pinned_images),
    HidePinnedImages => tr!(hide_pinned_images),
    ScreenshotAndCopy => tr!(screenshot_and_copy),
    ScreenshotAndPin => tr!(screenshot_and_pin),
    ScreenshotAndSave => tr!(screenshot_and_save_as),
    ScreenshotQuickSave => tr!(screenshot_and_quick_save),
    CaptureActiveWindow => tr!(capture_active_window),
    CaptureLastRegion => tr!(capture_last_region),
    RestoreLastPinnedImage => tr!(restore_last_closed_pin),
    PinClipboard => tr!(pin_clipboard_image),
    ScreenshotAndCopyText => tr!(screenshot_and_copy_text),
    ScreenshotAndScroll => tr!(scrolling_screenshot),
    ClosePinnedImages => tr!(close_all_pinned_images),
    TogglePinnedImages => tr!(action_toggle_all_pins),
    ToggleGlobalShortcuts => tr!(action_suspend_other_shortcuts),
    ScreenshotAndTranslate => tr!(screenshot_and_translate),
    TranslateClipboard => tr!(translate_clipboard_text),
    ScreenshotAndRecognizeText => tr!(capture_and_recognize_text),
    ScreenshotAndRecognizeTable => tr!(action_capture_table),
    ScreenshotAndRecognizeFormula => tr!(action_capture_formula),
    OpenAnimationEditor => tr!(open_animation_editor),
    ToggleOtherPinnedImages => tr!(action_toggle_unselected_pins),
    SwitchPinnedGroup => tr!(switch_pin_group),
    RunScript => tr!(run_script),
    ScreenshotAndCopyCodeText => tr!(action_capture_and_copy_code),
    ScreenshotAndRecord => tr!(screen_recording_title),
    TogglePinnedMouseThrough => tr!(action_toggle_pin_click_through_at_pointer),
    PinFile => tr!(pin_from_files),
    PinSelectedFiles => tr!(pin_selected_file),
    ToggleWindowTopmostAtPointer => tr!(action_toggle_topmost_at_pointer),
}

impl Kind {
    fn parse(s: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|k| k.name().eq_ignore_ascii_case(s))
    }

    pub(super) fn file_parameter(self) -> bool {
        matches!(
            self,
            Self::PinFile
                | Self::RunPreset
                | Self::OpenScriptEditor
                | Self::OpenImageEditor
                | Self::OpenAnimationEditor
        )
    }

    pub(super) fn direct(self) -> bool {
        matches!(self, Self::CaptureActiveWindow | Self::CaptureLastRegion)
    }

    pub(super) fn screenshot(self) -> Option<Mode> {
        use Kind::*;
        Some(match self {
            Screenshot => Mode::Screenshot,
            ScreenshotAndCopy | CaptureActiveWindow | CaptureLastRegion => Mode::Copy,
            ScreenshotAndPin => Mode::Pin,
            ScreenshotAndSave => Mode::SaveAs,
            ScreenshotQuickSave => Mode::Save,
            ScreenshotAndCopyText => Mode::CopyText,
            ScreenshotAndCopyCodeText => Mode::Codes,
            ScreenshotAndTranslate => Mode::Translate,
            ScreenshotAndRecognizeText => Mode::Ocr,
            ScreenshotAndRecognizeTable => Mode::Table,
            ScreenshotAndRecognizeFormula => Mode::Formula,
            ScreenshotAndScroll => Mode::Scroll,
            ScreenshotAndRecord => Mode::Video,
            _ => return None,
        })
    }
}

struct Binding<'a> {
    id: Option<&'a str>,
    kind: Kind,
    name: &'a str,
    enabled: bool,
    parameter: &'a str,
    preset: &'a str,
    script: &'a str,
    arguments: BTreeMap<String, String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ActionState {
    pub(super) recording: bool,
    pub(super) busy: bool,
    pub(super) has_target: bool,
    pub(super) last_screenshot: Option<([i32; 4], Option<u32>)>,
    pub(super) pins: (bool, bool),
    pub(super) quit: bool,
}

impl From<&CaptureApp> for ActionState {
    fn from(app: &CaptureApp) -> Self {
        Self {
            recording: app.recording || matches!(app.action, Some((_, Action::Record(_)))),
            busy: app.busy(),
            has_target: app.has_target(),
            last_screenshot: app.last_screenshot,
            pins: app.pin_status(),
            quit: app.quit,
        }
    }
}

pub(super) fn field<'a>(item: &'a Value, name: &str) -> Option<&'a Value> {
    item.as_object()?
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, v)| v)
}

pub(super) fn text<'a>(item: &'a Value, name: &str) -> &'a str {
    field(item, name)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

pub(super) fn enabled(item: &Value, name: &str) -> bool {
    field(item, name).and_then(Value::as_bool).unwrap_or(true)
}

pub(super) fn saved_kind(item: &Value) -> Option<Kind> {
    match field(item, "Kind") {
        Some(Value::String(s)) => Kind::parse(s),
        Some(n) => Kind::ALL.get(n.as_u64()? as usize).copied(),
        None => Some(Kind::Screenshot),
    }
}

pub(super) fn display_name(item: &Value, kind: Kind) -> &str {
    let name = text(item, "Name").trim();
    if name.is_empty() {
        kind.label()
    } else {
        name
    }
}

impl<'a> Binding<'a> {
    fn new(kind: Kind) -> Self {
        Self {
            id: None,
            kind,
            name: kind.label(),
            enabled: true,
            parameter: "",
            preset: "",
            script: "",
            arguments: BTreeMap::new(),
        }
    }

    fn saved(item: &'a Value) -> Option<Self> {
        let kind = saved_kind(item)?;
        let arguments = field(item, "Arguments")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(k, v)| {
                (
                    k.clone(),
                    v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string()),
                )
            })
            .collect();
        Some(Self {
            id: Some(text(item, "Id")),
            kind,
            name: display_name(item, kind),
            enabled: enabled(item, "Enabled"),
            parameter: text(item, "Parameter"),
            preset: text(item, "PresetName"),
            script: text(item, "Script"),
            arguments,
        })
    }

    fn unavailable(&self, app: ActionState) -> Option<&'static str> {
        if !self.enabled {
            return Some(tr!(action_disabled));
        }
        self.kind.unavailable(app)
    }
}

impl Kind {
    pub(super) fn unavailable(self, app: ActionState) -> Option<&'static str> {
        use Kind::*;
        if app.quit {
            return Some(tr!(the_app_is_closing));
        }
        let (pins, restorable) = app.pins;
        match self {
            StopRecording | ToggleRecording if app.recording => None,
            StopRecording => Some(tr!(no_recording_in_progress)),
            ToggleGlobalShortcuts => None,
            _ if app.busy => Some(tr!(capture_in_progress)),
            StartRecording | ToggleRecording if !app.has_target => {
                Some(tr!(action_select_recording_area_first))
            }
            CaptureLastRegion if app.last_screenshot.is_none() => Some(tr!(no_previous_region)),
            CaptureLastRegion | CaptureActiveWindow if ritsukage_desktop::portal_session() => {
                Some(tr!(action_use_system_source_picker))
            }
            RestoreLastPinnedImage if !restorable => Some(tr!(no_pins_to_restore)),
            ShowPinnedImages
            | HidePinnedImages
            | TogglePinnedImages
            | ToggleOtherPinnedImages
            | ClosePinnedImages
            | TogglePinnedMouseThrough
                if !pins =>
            {
                Some(tr!(no_pinned_images))
            }
            PinSelectedFiles if cfg!(target_os = "linux") => {
                Some(tr!(action_file_selection_unavailable))
            }
            TogglePinnedMouseThrough if ritsukage_desktop::portal_session() => {
                Some(tr!(action_pin_click_through_unavailable))
            }
            ToggleWindowTopmostAtPointer
                if cfg!(target_os = "macos") || ritsukage_desktop::portal_session() =>
            {
                Some(tr!(action_window_topmost_unavailable))
            }
            _ => None,
        }
    }
}

impl<'a> Binding<'a> {
    fn describe(&self, app: ActionState) -> Value {
        let reason = self.unavailable(app);
        json!({
            "Id": self.id, "Kind": self.kind.name(), "Name": self.name,
            "Enabled": self.enabled, "Available": reason.is_none(),
            "FileParameter": self.kind.file_parameter(), "Parameter": self.parameter,
            "PresetName": self.preset, "Arguments": self.arguments, "UnavailableReason":reason,
        })
    }

    fn overrides(&mut self, options: &'a [String], id: &mut String) -> Result<(), String> {
        for pair in options.chunks(2) {
            let [key, val] = pair else {
                return Err(tr!(missing_option_value).into());
            };
            match key.as_str() {
                "--parameter" => self.parameter = val,
                "--preset" => self.preset = val,
                "--id" if !val.trim().is_empty() => id.clone_from(val),
                "--arg" => {
                    let (key, value) = val
                        .split_once('=')
                        .filter(|(k, _)| !k.trim().is_empty())
                        .ok_or(tr!(cli_action_argument_usage))?;
                    self.arguments.insert(key.to_owned(), value.to_owned());
                }
                _ => return Err(tr!(cli_invalid_action_option, key)),
            }
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(super) struct ActionOptions {
    pub(super) id: Option<String>,
    pub(super) started: u64,
    pub(super) region: Option<[i32; 4]>,
    pub(super) window: Option<u32>,
    directory: Option<String>,
    direct: Option<Mode>,
    fixed_output: Option<Mode>,
    pub(super) pick_window: bool,
    x: Option<i32>,
    y: Option<i32>,
    width: Option<u32>,
    height: Option<u32>,
    ratio: Option<f32>,
}

fn direct_output(s: &str) -> Result<Mode, String> {
    match s.to_ascii_lowercase().as_str() {
        "copy" => Ok(Mode::Copy),
        "pin" => Ok(Mode::Pin),
        "save" => Ok(Mode::SaveAs),
        "quicksave" => Ok(Mode::Save),
        "copytext" => Ok(Mode::CopyText),
        "copycodetext" => Ok(Mode::Codes),
        "translate" => Ok(Mode::Translate),
        "recognizetext" => Ok(Mode::Ocr),
        "recognizetable" => Ok(Mode::Table),
        "recognizeformula" => Ok(Mode::Formula),
        _ => Err(tr!(cli_invalid_screenshot_output, s)),
    }
}

pub(super) fn validate_action(item: &Value) -> Result<(), String> {
    let action = Binding::saved(item).ok_or(tr!(unknown_action_kind))?;
    if let Some(mode) = action.kind.screenshot() {
        if !matches!(action.parameter, "" | "screen" | "window") {
            return Err(tr!(cli_invalid_capture_source).into());
        }
        ActionOptions::default().screenshot(&action, mode)?;
    }
    match action.kind {
        Kind::RunPreset | Kind::PinFile if action.parameter.trim().is_empty() => {
            return Err(tr!(select_a_file).into());
        }
        Kind::RunScript => {
            if action.script.trim().is_empty() {
                return Err(tr!(enter_a_script).into());
            }
            ritsukage_scripting_core::check_source(action.script, Path::new("action.rgscript"))
                .map_err(|e| e.to_string())?;
        }
        _ => {}
    }
    Ok(())
}

fn excluded(item: Option<&Value>, common: &[String]) -> bool {
    let rules = item
        .and_then(|v| field(v, "IgnoredPrograms"))
        .and_then(Value::as_array);
    if common.is_empty() && rules.is_none_or(Vec::is_empty) {
        return false;
    }
    let Some(program) = crate::input_runtime::foreground_program() else {
        return true;
    };
    if crate::input_runtime::ignored(&program, common) {
        return true;
    }
    let specific: Vec<_> = rules
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    crate::input_runtime::ignored(&program, &specific)
}

impl ActionOptions {
    fn screenshot(
        &mut self,
        binding: &Binding<'_>,
        mut mode: Mode,
    ) -> Result<(Mode, Option<Duration>), String> {
        let mut delay = None;
        if binding.kind.direct() {
            if let Some(value) = binding.arguments.get("output") {
                mode = direct_output(value)?;
            }
            self.direct = Some(mode);
        }
        for (key, value) in &binding.arguments {
            let integer = |min| {
                value
                    .parse::<i32>()
                    .ok()
                    .filter(|n| (min..=99999).contains(n))
                    .ok_or_else(|| tr!(cli_region_parameter_out_of_range, key))
            };
            match key.as_str() {
                "x" => self.x = Some(integer(-99999)?),
                "y" => self.y = Some(integer(-99999)?),
                "width" => self.width = Some(integer(1)? as u32),
                "height" => self.height = Some(integer(1)? as u32),
                "ratio" => {
                    self.ratio = Some(
                        value
                            .parse::<f32>()
                            .ok()
                            .filter(|n| n.is_finite() && *n > 0.)
                            .ok_or(tr!(cli_positive_aspect_ratio_required))?,
                    )
                }
                "delay" => {
                    delay = Some(Duration::from_secs_f64(
                        value
                            .parse::<f64>()
                            .ok()
                            .filter(|n| (0.0..=86400.).contains(n))
                            .ok_or(tr!(cli_delay_out_of_range))?,
                    ))
                }
                "output" if binding.kind.direct() => {}
                "directory" if mode == Mode::Save => {
                    if !value.trim().is_empty() {
                        self.directory = Some(value.into());
                    }
                }
                _ => return Err(tr!(cli_unsupported_action_parameter, key)),
            }
        }
        if self.x.is_some() != self.y.is_some() || self.width.is_some() != self.height.is_some() {
            return Err(tr!(cli_region_requires_paired_coordinates).into());
        }
        Ok((mode, delay))
    }
}

type TrayBinding = (String, String, String, bool, u32, bool);

fn lookup<'a>(settings: &'a Settings, id: &str) -> Result<&'a Value, String> {
    settings
        .global_actions
        .iter()
        .find(|v| !id.is_empty() && text(v, "Id") == id)
        .ok_or_else(|| tr!(cli_action_not_found, id))
}

fn query_action(
    settings: &Settings,
    args: &[String],
    state: ActionState,
) -> Result<Option<Value>, String> {
    let actions: Vec<_> = match args {
        [cmd, op] if cmd == "actions" && op == "list" => Kind::ALL
            .iter()
            .copied()
            .map(Binding::new)
            .chain(settings.global_actions.iter().filter_map(Binding::saved))
            .map(|action| action.describe(state))
            .collect(),
        [cmd, op, id] if cmd == "actions" && op == "get" => {
            vec![Binding::saved(lookup(settings, id)?)
                .ok_or(tr!(unknown_action_kind))?
                .describe(state)]
        }
        _ => return Ok(None),
    };
    Ok(Some(json!({"Success":true,"ExitCode":0,"Actions":actions})))
}

fn action_selector(args: &[String]) -> Result<(&str, &str, &[String]), String> {
    match args {
        [cmd, id] if cmd == "action" => Ok(("id", id, &[])),
        [cmd, op, selector, name, options @ ..]
            if cmd == "actions" && op == "run" && matches!(selector.as_str(), "id" | "kind") =>
        {
            Ok((selector, name, options))
        }
        _ => Err(tr!(cli_actions_usage).into()),
    }
}

pub(super) enum SessionAction {
    Query(Value),
    Record { command: &'static str, id: String },
    Capture(SessionCapture),
    Script(ScriptAction),
    Interactive,
}

pub(super) struct ScriptAction {
    args: Vec<String>,
    saved: Option<String>,
    id: String,
}

impl ScriptAction {
    fn new(binding: &Binding<'_>, id: String) -> Result<Self, String> {
        let mut args = vec!["script".into()];
        if binding.kind == Kind::RunScript {
            if binding.script.trim().is_empty() {
                return Err(tr!(cli_script_action_required).into());
            }
            args.extend(["eval".into(), binding.script.to_owned()]);
        } else {
            if binding.parameter.trim().is_empty() {
                return Err(tr!(select_a_preset_file).into());
            }
            args.extend(["file".into(), binding.parameter.to_owned()]);
            if !binding.preset.is_empty() {
                args.extend(["--preset".into(), binding.preset.to_owned()]);
            }
        }
        args.extend(["--id".into(), id.clone()]);
        for (name, value) in &binding.arguments {
            args.extend(["--arg".into(), format!("{name}={value}")]);
        }
        Ok(Self {
            args,
            id,
            saved: binding.id.map(str::to_owned),
        })
    }
}

pub(super) struct SessionCapture {
    pub(super) id: String,
    pub(super) deadline: Instant,
    target: Target,
    mode: Mode,
    options: ActionOptions,
}

impl SessionCapture {
    pub(super) fn execute(
        &self,
        settings: &mut Settings,
    ) -> Result<([i32; 4], Option<u32>, Vec<PathBuf>), String> {
        let mut selection =
            CaptureApp::configured_selection(settings, &self.options, self.target, self.mode)?;
        let area = selection.selected_bounds().ok_or(tr!(no_selected_region))?;
        // A private context carries the session's output profile. Task captures
        // must not update the dashboard's clipboard or notification settings.
        let ctx = Context::default();
        selection::storage_frame(&ctx, &mut settings.storage, &mut String::new(), true);
        let output = match selection.publish_full(&ctx)? {
            Some(Outcome::Saved(path)) => vec![path],
            #[cfg(not(target_os = "linux"))]
            Some(Outcome::SavedPair(sdr, hdr)) => vec![sdr, hdr],
            Some(Outcome::Copied) => Vec::new(),
            _ => return Err(tr!(cli_screenshot_incomplete).into()),
        };
        Ok((area, selection.source.window, output))
    }
}

pub(super) fn session_action(
    settings: &Settings,
    source: Target,
    state: ActionState,
    args: &[String],
) -> Result<SessionAction, String> {
    if let Some(response) = query_action(settings, args, state)? {
        return Ok(SessionAction::Query(response));
    }
    let (selector, name, options) = action_selector(args)?;
    let mut binding = if selector == "kind" {
        Kind::parse(name).map(Binding::new)
    } else {
        Binding::saved(lookup(settings, name)?)
    }
    .ok_or(tr!(unknown_action_kind))?;
    let mut id = format!(
        "{:032x}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    binding.overrides(options, &mut id)?;
    if let Some(reason) = binding.unavailable(state) {
        return Err(reason.into());
    }
    if matches!(binding.kind, Kind::RunScript | Kind::RunPreset) {
        return ScriptAction::new(&binding, id).map(SessionAction::Script);
    }
    if matches!(
        binding.kind,
        Kind::StartRecording | Kind::ToggleRecording | Kind::StopRecording
    ) {
        return Ok(SessionAction::Record {
            command: if state.recording { "stop" } else { "start" },
            id,
        });
    }
    if let Some(mode) = binding.kind.screenshot() {
        let mut options = ActionOptions::default();
        let (mode, delay) = options.screenshot(&binding, mode)?;
        if matches!(mode, Mode::Save | Mode::Copy)
            && !ritsukage_desktop::portal_session()
            && (binding.kind.direct() || options.width.is_some())
        {
            let target = CaptureApp::screenshot_target(&binding, source, state.last_screenshot)?;
            options.pick_window = binding.parameter == "window" && target.window.is_none();
            return Ok(SessionAction::Capture(SessionCapture {
                id,
                target,
                mode,
                options,
                deadline: Instant::now() + delay.unwrap_or_default(),
            }));
        }
    }
    Ok(SessionAction::Interactive)
}

impl CaptureApp {
    pub(super) fn run_action_script(
        &mut self,
        ctx: &Context,
        script: ScriptAction,
        session: Option<String>,
    ) -> Result<Option<Value>, String> {
        if script.id.starts_with("rgscript-")
            && script.saved.as_deref().is_some_and(|saved| {
                self.operations
                    .iter()
                    .any(|op| op.session == session && op.control.runs_action(saved))
            })
        {
            return Err(tr!(cli_recursive_script_action).into());
        }
        let result = self.script_in_session(ctx, &script.args, session)?;
        if let Some(saved) = script.saved {
            self.operations.last().unwrap().control.set_action(&saved);
        }
        Ok(result)
    }

    pub(super) fn shortcuts_ignored(&self, global_id: Option<&str>) -> bool {
        self.settings_open
            || excluded(
                global_id.and_then(|id| self.saved_action(id).ok()),
                &self.settings.input.ignored_programs,
            )
    }

    pub(super) fn global_mouse_actions(&self) -> Vec<(String, String, bool)> {
        self.settings
            .global_actions
            .iter()
            .filter_map(|item| {
                let kind = saved_kind(item)?;
                Some((
                    text(item, "Id").to_owned(),
                    display_name(item, kind).to_owned(),
                    enabled(item, "Enabled"),
                ))
            })
            .collect()
    }

    pub(super) fn global_mouse_action(
        &mut self,
        ctx: &Context,
        action: &str,
        region: [i32; 4],
    ) -> Result<(), String> {
        let saved = self.saved_action(action).ok().cloned();
        let binding = if let Some(item) = &saved {
            Binding::saved(item)
        } else {
            Kind::parse(action.strip_prefix("builtin.mouse.").unwrap_or(action)).map(Binding::new)
        }
        .ok_or(tr!(unknown_action_kind))?;
        if !binding.enabled
            || self.quit
            || self.settings_open
            || (self.settings.shortcuts_disabled && binding.kind != Kind::ToggleGlobalShortcuts)
            || excluded(saved.as_ref(), &[])
        {
            return Ok(());
        }
        let area = (region[2] > 0 && region[3] > 0).then_some(region);
        if area.is_some()
            && !self.recording
            && matches!(
                binding.kind,
                Kind::SelectRegion | Kind::StartRecording | Kind::ToggleRecording
            )
        {
            let mut args = vec!["select".to_owned()];
            args.extend(region.map(|n| n.to_string()));
            self.execute(ctx, &args)?;
            if binding.kind == Kind::SelectRegion {
                return Ok(());
            }
        }
        self.dispatch_action(ctx, binding, &[], area).map(|_| ())
    }

    pub(crate) fn tray_actions(&self) -> Vec<TrayBinding> {
        self.settings
            .global_actions
            .iter()
            .filter(|action| enabled(action, "Enabled"))
            .filter_map(|item| {
                let kind = saved_kind(item)?;
                let id = text(item, "Id");
                if id.is_empty() {
                    return None;
                }
                Some((
                    id.to_owned(),
                    display_name(item, kind).to_owned(),
                    text(item, "Shortcut").to_owned(),
                    enabled(item, "ShowInTray"),
                    kind as u32,
                    !text(item, "Parameter").trim().is_empty()
                        || !text(item, "PresetName").trim().is_empty()
                        || !text(item, "Script").trim().is_empty()
                        || field(item, "Arguments")
                            .and_then(Value::as_object)
                            .is_some_and(|args| !args.is_empty()),
                ))
            })
            .collect()
    }

    fn saved_action(&self, id: &str) -> Result<&Value, String> {
        lookup(&self.settings, id)
    }

    pub(super) fn actions(
        &mut self,
        ctx: &Context,
        args: &[String],
    ) -> Result<Option<Value>, String> {
        if let Some(query) = query_action(&self.settings, args, ActionState::from(&*self))? {
            return Ok(Some(query));
        }
        let (selector, name, options) = action_selector(args)?;
        let saved;
        let binding = if selector == "kind" {
            Binding::new(Kind::parse(name).ok_or(tr!(unknown_action_kind))?)
        } else {
            saved = self.saved_action(name)?.clone();
            Binding::saved(&saved).ok_or(tr!(unknown_action_kind))?
        };
        self.dispatch_action(ctx, binding, options, None)
    }
    fn dispatch_action<'a>(
        &mut self,
        ctx: &Context,
        mut binding: Binding<'a>,
        options: &'a [String],
        requested_area: Option<[i32; 4]>,
    ) -> Result<Option<Value>, String> {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let mut id = format!("{:032x}", timestamp.as_nanos());
        binding.overrides(options, &mut id)?;
        if self.action_options.id.as_ref() == Some(&id)
            || self
                .operations
                .iter()
                .any(|op| op.id == id && op.session.as_deref() == self.tasks.foreground())
        {
            return Err(tr!(cli_action_id_in_use).into());
        }
        if let Some(reason) = binding.unavailable(ActionState::from(&*self)) {
            return Err(reason.into());
        }
        let mut options = ActionOptions {
            id: Some(id.clone()),
            started: timestamp.as_millis() as u64,
            ..Default::default()
        };
        if let Some(mode) = binding.kind.screenshot() {
            let (mode, mut delay) = options.screenshot(&binding, mode)?;
            let area = requested_area.filter(|_| !binding.kind.direct());
            let mut target = if area.is_some() {
                Target::default()
            } else {
                Self::screenshot_target(&binding, self.target, self.last_screenshot)?
            };
            if let Some([x, y, w, h]) = area {
                if mode == Mode::Screenshot {
                    options.x = Some(x);
                    options.y = Some(y);
                    options.width = Some(w as u32);
                    options.height = Some(h as u32);
                } else {
                    target.desktop_region = area;
                    options.x = None;
                    options.y = None;
                    options.width = None;
                    options.height = None;
                    options.direct = Some(mode);
                }
            } else if binding.parameter == "window"
                && target.window.is_none()
                && !binding.kind.direct()
            {
                options.pick_window = true;
            }
            // Fixed-size actions already have an automatic result. Resolve the
            // same geometry without creating a selection viewport for one frame.
            if options.direct.is_none()
                && options.width.is_some()
                && matches!(mode, Mode::Copy | Mode::Pin | Mode::Save)
                && !ritsukage_desktop::portal_session()
            {
                options.fixed_output = Some(mode);
                delay.get_or_insert(Duration::ZERO);
            }
            let action = if options.direct.is_some() || options.fixed_output.is_some() {
                Action::Grab(target)
            } else {
                Action::Select(mode, target)
            };
            if !self.enqueue(action) {
                return Err(self.output_message.clone());
            }
            if let (Some(delay), Some((when, _))) = (delay, self.action.as_mut()) {
                let settle = if cfg!(windows) { 1 } else { 145 };
                *when = Instant::now() + Duration::from_millis(settle) + delay;
            }
            self.action_options = options;
            return Ok(None);
        }
        let response = self.run_action(ctx, &binding, &id)?;
        if let Some(mut value) = response {
            value["OperationId"] = Value::String(id);
            return Ok(Some(value));
        }
        if !self
            .operations
            .iter()
            .any(|op| op.id == id && op.session.as_deref() == self.tasks.foreground())
        {
            self.action_options = options;
        }
        Ok(None)
    }

    fn run_action(
        &mut self,
        ctx: &Context,
        binding: &Binding<'_>,
        id: &str,
    ) -> Result<Option<Value>, String> {
        use Kind::*;
        let kind = binding.kind;
        let path = binding.parameter;
        if kind == PinFile && path.trim().is_empty() {
            return Err(tr!(cli_file_parameter_required).into());
        }
        let mut message = binding.name.to_owned();
        match kind {
            SelectRegion => return self.execute(ctx, &["select".into()]),
            StartRecording | ToggleRecording | StopRecording => {
                let stop = kind == StopRecording
                    || self.recording
                    || matches!(self.action, Some((_, Action::Record(_))));
                return self.execute(ctx, &[if stop { "stop".into() } else { "start".into() }]);
            }
            RunPreset | RunScript => {
                return self.run_action_script(
                    ctx,
                    ScriptAction::new(binding, id.to_owned())?,
                    self.tasks.foreground().map(str::to_owned),
                );
            }
            OpenScriptEditor | OpenImageEditor | OpenAnimationEditor => {
                let command = match kind {
                    OpenScriptEditor => "editor",
                    OpenImageEditor => "image-editor",
                    _ => "animation-editor",
                };
                let mut args = vec![command.to_owned()];
                if !path.trim().is_empty() {
                    args.push(path.to_owned());
                }
                return self.execute(ctx, &args);
            }
            OpenVideoRecorder => self.open_tool(Tool::VideoRecording),
            OpenOutputDirectory => {
                if let Some(directory) = self
                    .last_output
                    .as_deref()
                    .and_then(Path::parent)
                    .map(Path::to_owned)
                {
                    self.open_path(&directory);
                } else {
                    self.open_folder();
                }
            }
            ShowMainWindow => self.show_dashboard(ctx),
            HideMainWindow => self.hidden = true,
            ShowPinnedImages | HidePinnedImages => self.set_pins_visible(kind == ShowPinnedImages),
            PinClipboard => self.pin_clipboard()?,
            RestoreLastPinnedImage => self.tray_action(ctx, TrayAction::RestorePin),
            TogglePinnedImages => self.tray_action(ctx, TrayAction::TogglePins),
            ToggleOtherPinnedImages => self.tray_action(ctx, TrayAction::ToggleOtherPins),
            TogglePinnedMouseThrough => self.tray_action(ctx, TrayAction::ToggleMouseThrough),
            SwitchPinnedGroup => self.tray_action(ctx, TrayAction::SwitchGroup),
            ClosePinnedImages => self.tray_action(ctx, TrayAction::ClosePins(false)),
            ToggleGlobalShortcuts => self.tray_action(ctx, TrayAction::ToggleShortcuts),
            PinFile => return self.execute(ctx, &["pin-files".into(), path.into()]),
            PinSelectedFiles => {
                let files = ritsukage_desktop::selected_files()?;
                if files.is_empty() {
                    return Err(tr!(cli_select_image_in_file_manager).into());
                }
                let mut args = vec!["pin-files".into()];
                args.extend(
                    files
                        .into_iter()
                        .map(|file| file.to_string_lossy().into_owned()),
                );
                return self.execute(ctx, &args);
            }
            ToggleWindowTopmostAtPointer => {
                message = if ritsukage_desktop::toggle_topmost_at_pointer()? {
                    tr!(always_on_top_enabled).into()
                } else {
                    tr!(always_on_top_disabled).into()
                };
            }
            TranslateClipboard => {
                let text = arboard::Clipboard::new()
                    .and_then(|mut c| c.get_text())
                    .map_err(|e| e.to_string())?;
                if text.trim().is_empty() {
                    return Err(tr!(no_text_on_the_clipboard).into());
                }
                self.translation_tool.set_text(text);
                self.present(Tool::Translation);
            }
            _ => unreachable!("screenshot actions are dispatched before run_action"),
        }
        Ok(Some(
            json!({"Success":true, "ExitCode":0, "Message":message, "Region":self.settings.last_area}),
        ))
    }

    fn screenshot_target(
        binding: &Binding<'_>,
        source: Target,
        last: Option<([i32; 4], Option<u32>)>,
    ) -> Result<Target, String> {
        let window = match binding.parameter {
            "" => source.window.is_some(),
            "screen" => false,
            "window" => true,
            _ => return Err(tr!(cli_screenshot_screen_or_window_required).into()),
        };
        let mut target = Target::default();
        if binding.kind == Kind::CaptureActiveWindow {
            // Resolve the source before the requested delay. A focus change
            // during the countdown must not select a different window.
            let windows = ritsukage_desktop::selection_windows().map_err(|e| e.to_string())?;
            let active = windows
                .iter()
                .find(|w| w.focused && !w.minimized)
                .ok_or(tr!(no_active_window_found))?;
            if window {
                target.window = Some(active.id);
            } else {
                target.desktop_region = Some([
                    active.x,
                    active.y,
                    active.width as i32,
                    active.height as i32,
                ]);
            }
            return Ok(target);
        }
        if window {
            target.window = source.window;
        }
        if binding.kind == Kind::CaptureLastRegion {
            let ([x, y, width, height], previous_window) =
                last.ok_or(tr!(cli_no_previous_region))?;
            if window {
                target.window =
                    Some(previous_window.ok_or(tr!(cli_previous_capture_has_no_window))?);
                let [left, top, w, h] = target.bounds().map_err(|e| e.to_string())?;
                let x0 = x.max(left);
                let y0 = y.max(top);
                let x1 = (x + width).min(left + w);
                let y1 = (y + height).min(top + h);
                if x1 <= x0 || y1 <= y0 {
                    return Err(tr!(cli_previous_region_outside_window).into());
                }
                target.region = Some([
                    (x0 - left) as u32,
                    (y0 - top) as u32,
                    (x1 - x0) as u32,
                    (y1 - y0) as u32,
                ]);
            } else {
                target.desktop_region = Some([x, y, width, height]);
            }
        }
        Ok(target)
    }

    pub(super) fn open_action_selection(
        &self,
        target: Target,
        mode: Mode,
    ) -> Result<Selection, String> {
        Self::configured_selection(&self.settings, &self.action_options, target, mode)
    }

    pub(super) fn configured_selection(
        settings: &Settings,
        options: &ActionOptions,
        mut target: Target,
        mode: Mode,
    ) -> Result<Selection, String> {
        let directory = settings.output_directory.clone();
        if !matches!(mode, Mode::Quick | Mode::Video | Mode::Scroll | Mode::Hdr) {
            target.cursor = settings.capture.cursor_policy == 1;
        }
        let (mut x, mut y) = (options.x, options.y);
        if let (None, Some(w), Some(h)) = (options.direct, options.width, options.height) {
            if x.is_none() && !ritsukage_desktop::portal_session() {
                if let Ok((px, py)) = ritsukage_desktop::cursor_position() {
                    x = Some(px - w as i32 / 2);
                    y = Some(py - h as i32 / 2);
                }
            }
            if let (Some(px), Some(py)) = (x, y) {
                if options.pick_window && !ritsukage_desktop::portal_session() {
                    let center_x = px + w as i32 / 2;
                    let center_y = py + h as i32 / 2;
                    target.window = ritsukage_desktop::selection_windows()
                        .map_err(|e| e.to_string())?
                        .into_iter()
                        .find(|window| {
                            !window.minimized
                                && window.pid != std::process::id()
                                && !window.title.trim().is_empty()
                                && (window.x..window.x + window.width as i32).contains(&center_x)
                                && (window.y..window.y + window.height as i32).contains(&center_y)
                        })
                        .map(|window| window.id);
                    if target.window.is_none() && mode != Mode::Screenshot {
                        return Err(tr!(cli_no_window_at_position).into());
                    }
                }
                if target.window.is_some() {
                    let [left, top, ..] = target.bounds().map_err(|e| e.to_string())?;
                    x = Some(px - left);
                    y = Some(py - top);
                }
            }
        }
        // A fixed, non-interactive capture only needs the pixels in its ROI.
        // Keep the window lookup when the filename depends on what is under it.
        let direct = options.direct.is_some();
        #[cfg(windows)]
        let direct = if let (false, Some(left), Some(top), Some(w), Some(h)) =
            (direct, x, y, options.width, options.height)
        {
            if matches!(mode, Mode::Save | Mode::Copy | Mode::Pin)
                && target.window.is_none()
                && !options.pick_window
                && !settings
                    .storage
                    .needs_window_metadata(options.directory.as_deref())
                && ritsukage_desktop::selection_monitors().is_ok_and(|monitors| {
                    monitors.iter().any(|m| {
                        target.monitor.is_none_or(|id| id == m.id)
                            && left >= m.x
                            && top >= m.y
                            && left + w as i32 <= m.x + m.width as i32
                            && top + h as i32 <= m.y + m.height as i32
                    })
                })
            {
                target.desktop_region = Some([left, top, w as i32, h as i32]);
                true
            } else {
                false
            }
        } else {
            direct
        };
        let mut selection = if direct {
            Selection::open_direct(target, mode, directory, &settings.capture)?
        } else {
            Selection::open(target, mode, directory, &settings.capture)?
        };
        selection.configure(settings);
        selection.quick_directory.clone_from(&options.directory);
        if direct {
            // A direct capture already contains the resolved window or prior
            // region. Its bounds take precedence over the initial geometry.
            return Ok(selection);
        }
        if options.pick_window && target.window.is_none() && !ritsukage_desktop::portal_session() {
            selection.set_geometry(None, None, None, None, options.ratio)?;
            selection.begin_window_pick();
            return Ok(selection);
        }
        selection.set_geometry(x, y, options.width, options.height, options.ratio)?;
        Ok(selection)
    }

    pub(super) fn grab_action(&mut self, ctx: &Context, target: Target) {
        let result = self.direct_capture(ctx, target);
        match result {
            Ok(Some(outcome)) => self.outcome(outcome),
            Ok(None) => {}
            Err(error) => self.complete(1, error, None),
        }
    }

    fn direct_capture(&mut self, ctx: &Context, target: Target) -> Result<Option<Outcome>, String> {
        self.action_options.window = target.window;
        let Some(mode) = self
            .action_options
            .direct
            .or(self.action_options.fixed_output)
        else {
            let path = unique_output_path(&self.settings.output_directory, "screenshot", "png");
            ritsukage_recording::screenshot(target, &path).map_err(|e| e.to_string())?;
            self.action_options.region = target.bounds().ok();
            return Ok(Some(Outcome::Saved(path)));
        };
        if matches!(mode, Mode::Video | Mode::Scroll) {
            self.action_options.region = target.desktop_region;
            return Ok(Some(Outcome::Region(mode, target)));
        }
        let mut selection = self.open_action_selection(target, mode)?;
        self.action_options.region = selection.selected_bounds();
        if self.action_options.fixed_output.is_some() {
            if self.action_options.region.is_none() {
                return Err(tr!(no_selected_region).into());
            }
            self.action_options.window = selection.source.window;
            selection::capture_sound(&self.settings.capture, 1);
        }
        let result = selection.publish_full(ctx)?;
        if result.is_none() {
            self.selection = Some(selection);
        }
        Ok(result)
    }
}
