#[macro_use]
extern crate ritsukage_locale;

use eframe::egui;
use egui::{Context, ViewportBuilder, ViewportCommand as V, ViewportId};
use ritsukage_desktop::Target;
use ritsukage_ipc_core::local::{self, Server};
use ritsukage_locale::{english, set_language};
use selection::{Mode, Outcome, Selection};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

use ritsukage_recording::{Command, Job, Options};
use ritsukage_settings_core::{load_or_default, pending_legacy_import, settings_path, Settings};
#[cfg(not(target_os = "macos"))]
use ritsukage_tray_core::TrayService;
use ritsukage_tray_core::{ShortcutAction, TrayAction};

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{SystemTime, UNIX_EPOCH};

mod actions;
mod commands;
mod config_command;
mod dashboard;
mod desktop_toolbar;
mod editor;
mod global_gesture;
mod input_runtime;
pub mod language_server;
mod live_pin;
mod pins;
mod preferences;
mod recorder;
mod review;
mod script;
pub mod scripting;
mod scroll;
mod selection;
mod sessions;
mod translation;
#[cfg(windows)]
mod window_shell;
#[cfg(windows)]
use window_shell::show_viewport;

#[cfg(not(windows))]
fn show_viewport<T>(
    ctx: &Context,
    id: ViewportId,
    builder: ViewportBuilder,
    draw: impl FnMut(&mut egui::Ui, egui::ViewportClass) -> T,
) -> T {
    ctx.show_viewport_immediate(id, builder, draw)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tool {
    Screenshot,
    QuickRecording,
    LongScreenshot,
    VideoRecording,
    VideoReview,
    AnimationEditor,
    ImageEditor,
    ImageDocument(u64),
    ScriptEditor,
    Translation,
    Pins,
    Settings,
}

impl Tool {
    pub fn title(self) -> &'static str {
        match self {
            Self::Screenshot => tr!(screenshot),
            Self::QuickRecording => tr!(quick_recorder_title),
            Self::LongScreenshot => tr!(scrolling_capture_title),
            Self::VideoRecording => tr!(video_recorder),
            Self::VideoReview => tr!(video_editor_title),
            Self::AnimationEditor => tr!(animation_editor_title),
            Self::ImageEditor | Self::ImageDocument(_) => tr!(image_editor_title),
            Self::ScriptEditor => tr!(script_editor_title),
            Self::Translation => tr!(translation_title),
            Self::Pins => tr!(pin_manager_title),
            Self::Settings => tr!(settings),
        }
    }
    pub fn description(self) -> &'static str {
        match self {
            Self::Screenshot => tr!(dashboard_screenshot_hint),
            Self::QuickRecording => "GIF · WebP · APNG",
            Self::LongScreenshot => tr!(capture_while_scrolling),
            Self::VideoRecording => tr!(dashboard_video_recording_hint),
            Self::VideoReview => tr!(dashboard_video_review_hint),
            Self::AnimationEditor => tr!(edit_frames_and_timing),
            Self::ImageEditor | Self::ImageDocument(_) => tr!(dashboard_image_editor_hint),
            Self::ScriptEditor => tr!(dashboard_script_editor_hint),
            Self::Translation => tr!(dashboard_translation_hint),
            Self::Pins => tr!(pin_images_to_the_desktop),
            Self::Settings => tr!(dashboard_settings_hint),
        }
    }
}

enum Action {
    Select(Mode, Target),
    #[cfg(windows)]
    Freezing(Receiver<Result<Box<Selection>, String>>),
    Record(Box<Options>),
    Grab(Target),
}

struct ToolPlacement {
    rect: egui::Rect,
    #[cfg(windows)]
    window: window_shell::ToolWindow,
}

pub struct CaptureApp {
    #[cfg(windows)]
    window_shell: window_shell::WindowShell,
    settings: Settings,
    selected: Option<Tool>,
    navigation: Vec<Tool>,
    settings_open: bool,
    desktop_toolbar: desktop_toolbar::DesktopToolbar,
    preferences: preferences::Preferences,
    import_candidate: Option<PathBuf>,
    import_error: Option<String>,
    mouse_observer: input_runtime::MouseObserver,
    tool_placement: std::collections::BTreeMap<Tool, ToolPlacement>,
    recording_panel: Option<Tool>,
    review: review::Review,
    ctx: Context,
    output_message: String,
    recording: bool,
    paused: bool,
    target: Target,
    tasks: sessions::Tasks,
    script: script::ScriptTool,
    recorder: recorder::Recorder,
    pins: pins::Pins,
    launcher: dashboard::Launcher,
    server: Server,
    initial: Option<Vec<String>>,
    waiting: Option<mpsc::Sender<Value>>,
    hidden: bool,
    root_visible: bool,
    focus: Option<Tool>,
    lease: Option<std::fs::File>,
    waiting_for_hide: bool,
    action: Option<(Instant, Action)>,
    action_options: actions::ActionOptions,
    operations: Vec<scripting::Operation>,
    selection: Option<Selection>,
    recognition: Option<Box<selection::RecognitionWindow>>,
    recording_path: Option<PathBuf>,
    recording_companion: Option<PathBuf>,
    cancelled: bool,
    quit: bool,
    previous_settings: Settings,
    last_output: Option<PathBuf>,
    last_companion: Option<PathBuf>,
    last_screenshot: Option<([i32; 4], Option<u32>)>,
    scroll_tool: scroll::ScrollTool,
    translation_tool: translation::TranslationTool,
    editor_tools: editor::EditorTools,
    shortcuts_enabled: bool,
    shortcut_actions: Vec<ShortcutAction>,
    shortcut_rx: Receiver<ShortcutAction>,
    tray_rx: Receiver<TrayAction>,
    tray_error: Option<ritsukage_tray_core::TrayError>,
    login: Option<Result<ritsukage_settings_core::startup::Status, String>>,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    tray_tx: mpsc::Sender<TrayAction>,
    quick_format: String,
    video_format: String,
    #[cfg(windows)]
    _hotkeys: Option<ritsukage_tray_core::WindowsGlobalHotkeys>,
    #[cfg(windows)]
    _tray: Option<ritsukage_tray_core::WindowsTray>,
    #[cfg(target_os = "linux")]
    _linux_tray: Option<ritsukage_tray_core::LinuxTray>,
    #[cfg(target_os = "macos")]
    _macos_tray: Option<ritsukage_tray_core::MacosTray>,
}

impl CaptureApp {
    fn apply_language(&mut self) {
        let was_english = english();
        set_language(&self.settings.language);
        if was_english != english() {
            self.ctx
                .send_viewport_cmd_to(ViewportId::ROOT, V::Title(dashboard_title().into()));
            if !self.busy() {
                self.output_message = tr!(ready).into();
            }
            self.ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    pub fn new(cc: &eframe::CreationContext<'_>, server: Server, args: Vec<String>) -> Self {
        #[cfg(windows)]
        let window_shell = window_shell::WindowShell::new(cc);
        let ctx = &cc.egui_ctx;
        let wake = ctx.clone();
        server.set_waker(move || wake.request_repaint());
        let startup = load_or_default(&settings_path());
        if let Ok(settings) = &startup {
            set_language(&settings.language);
        }
        let status = startup
            .as_ref()
            .err()
            .map(|e| e.to_string())
            .unwrap_or_else(|| tr!(ready).into());
        ctx.send_viewport_cmd_to(ViewportId::ROOT, V::Title(dashboard_title().into()));
        let settings = startup.unwrap_or_default();
        dashboard::apply_style(ctx, &settings);
        let mut recorder = recorder::Recorder::default();
        recorder.restore_preferences(&settings.panel);
        let target = Target {
            desktop_region: settings
                .last_area
                .filter(|_| !settings.prefer_window_source),
            ..Default::default()
        };
        let quick_format = match settings.quick_format.as_str() {
            "webp" | "apng" => settings.quick_format.clone(),
            _ => "gif".into(),
        };
        let video_format = match settings.video_format.as_str() {
            "webm" | "gif" | "webp" | "apng" => settings.video_format.clone(),
            _ => "mp4".into(),
        };
        let mut tasks = sessions::Tasks::default();
        if std::env::var_os("RITSUKAGE_TASK_HOST").is_some() {
            tasks.session_host();
        }
        let shortcuts_enabled = !settings.shortcuts_disabled;
        let hidden = matches!(
            args.first().map(String::as_str),
            Some("--silent" | "--serve" | "hide")
        );
        let (_shortcut_tx, shortcut_rx) = mpsc::channel();
        let (tray_tx, tray_rx) = mpsc::channel();
        #[cfg(windows)]
        let hotkeys = {
            let wake = ctx.clone();
            let callback_tx = _shortcut_tx.clone();
            ritsukage_tray_core::WindowsGlobalHotkeys::new(move |action| {
                let _ = callback_tx.send(action);
                wake.request_repaint();
            })
            .ok()
        };
        #[cfg(windows)]
        let (tray, tray_error) = {
            let wake = ctx.clone();
            let callback_tx = tray_tx.clone();
            match ritsukage_tray_core::WindowsTray::new(move |action| {
                let _ = callback_tx.send(action);
                wake.request_repaint();
            }) {
                Ok(mut tray) => {
                    let error = tray.install().err();
                    (Some(tray), error)
                }
                Err(error) => (None, Some(error)),
            }
        };
        #[cfg(target_os = "linux")]
        let (linux_tray, tray_error) = {
            let wake = ctx.clone();
            let callback_tx = tray_tx.clone();
            let mut tray = ritsukage_tray_core::LinuxTray::new(move |action| {
                let _ = callback_tx.send(action);
                wake.request_repaint();
            });
            let error = tray.install().err();
            (Some(tray), error)
        };
        #[cfg(target_os = "macos")]
        let tray_error = None;
        #[cfg(target_os = "macos")]
        let macos_tray = None;
        let mut app = Self {
            #[cfg(windows)]
            window_shell,
            settings_open: false,
            desktop_toolbar: desktop_toolbar::DesktopToolbar::new(hidden),
            preferences: Default::default(),
            import_candidate: pending_legacy_import(&settings),
            import_error: None,
            mouse_observer: Default::default(),
            tool_placement: Default::default(),
            recording_panel: None,
            previous_settings: settings.clone(),
            recorder,
            launcher: dashboard::Launcher::new(settings.history_since),
            pins: Default::default(),
            script: Default::default(),
            server,
            initial: Some(args),
            waiting: None,
            hidden,
            // eframe unconditionally shows the root after the first frame.
            root_visible: true,
            focus: None,
            lease: None,
            waiting_for_hide: false,
            action: None,
            action_options: Default::default(),
            operations: Vec::new(),
            selection: None,
            recognition: None,
            recording_path: None,
            recording_companion: None,
            cancelled: false,
            quit: false,
            selected: None,
            navigation: Vec::new(),
            ctx: ctx.clone(),
            review: Default::default(),
            settings,
            output_message: status,
            recording: false,
            paused: false,
            target,
            tasks,
            last_output: None,
            last_companion: None,
            last_screenshot: None,
            scroll_tool: scroll::ScrollTool::default(),
            translation_tool: translation::TranslationTool::default(),
            editor_tools: editor::EditorTools::default(),
            shortcuts_enabled,
            shortcut_actions: Vec::new(),
            shortcut_rx,
            tray_rx,
            tray_error,
            login: None,
            tray_tx,
            quick_format,
            video_format,
            #[cfg(windows)]
            _hotkeys: hotkeys,
            #[cfg(windows)]
            _tray: tray,
            #[cfg(target_os = "linux")]
            _linux_tray: linux_tray,
            #[cfg(target_os = "macos")]
            _macos_tray: macos_tray,
        };
        app.apply_system_preferences();
        app.reset_update_check();
        if std::env::var_os("RITSUKAGE_TASK_HOST").is_none() {
            selection::sync_history(ctx, &app.settings.capture);
            app.restore_pin_session();
        }
        app.sync_pin_preferences();
        app
    }

    fn offer_import(&mut self, ctx: &Context) {
        if self.settings.legacy_prompt_handled
            || self.busy()
            || self.tasks.foreground().is_some()
            || self.tasks.should_exit()
        {
            return;
        }
        let Some(path) = self.import_candidate.as_ref() else {
            self.settings.legacy_prompt_handled = true;
            self.persist();
            return;
        };
        let mut choice = None;
        egui::Modal::new(egui::Id::unique("legacy-import")).show(ctx, |ui| {
            ui.set_width(328.);
            ui.heading(tr!(import_previous_settings));
            ui.add_space(6.);
            ui.label(tr!(dashboard_import_previous_settings_prompt));
            ui.add(
                egui::Label::new(
                    egui::RichText::new(path.display().to_string())
                        .weak()
                        .small(),
                )
                .wrap(),
            );
            if let Some(error) = &self.import_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.add_space(8.);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(tr!(import)).clicked() {
                    choice = Some(true);
                }
                if ui.button(tr!(skip)).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    choice = Some(false);
                }
            });
        });
        if let Some(import) = choice {
            self.import_error = None;
            if import {
                match preferences::import(path) {
                    Ok(settings) => self.apply_imported_settings(settings),
                    Err(error) => self.import_error = Some(error),
                }
            } else {
                self.settings.legacy_prompt_handled = true;
                self.persist();
            }
            ctx.request_repaint_of(ViewportId::ROOT);
        }
    }

    fn close_settings(&mut self, ctx: &Context) {
        self.settings_open = false;
        self.preferences.closed();
        self.tool_placement.remove(&Tool::Settings);
        self.login = None;
        self.persist();
        ctx.request_repaint_of(ViewportId::ROOT);
    }

    fn children_changed(&self) -> bool {
        self.selected.is_some()
            || self.settings_open
            || self.desktop_toolbar.visible(&self.settings.desktop_toolbar)
            || self.recording
            || self.selection.is_some()
            || self.recognition.is_some()
            || self.tray_window_open()
            || self.pins.has_pending_viewport()
    }
    fn busy(&self) -> bool {
        self.lease.is_some() || self.script.is_running()
    }
    fn show_dashboard(&mut self, ctx: &Context) {
        self.hidden = false;
        ctx.request_repaint_of(ViewportId::ROOT);
        if !self.busy() && self.recorder.screenshot_target.is_none() {
            self.focus = None;
            #[cfg(windows)]
            self.window_shell.activate_dashboard();
            #[cfg(not(windows))]
            {
                ctx.send_viewport_cmd_to(ViewportId::ROOT, V::Minimized(false));
                ctx.send_viewport_cmd_to(ViewportId::ROOT, V::Focus);
            }
        }
    }
    fn open_tool(&mut self, tool: Tool) {
        match tool {
            Tool::Screenshot => self.select_interactive(Mode::Screenshot),
            Tool::LongScreenshot => self.select_interactive(Mode::Scroll),
            Tool::QuickRecording | Tool::VideoRecording if self.busy() => {
                self.output_message = tr!(dashboard_finish_current_capture).into()
            }
            _ => self.present(tool),
        }
    }
    fn review_path(&mut self, path: &Path) {
        if self.review.editable_capture() {
            self.focus = Some(Tool::VideoReview);
            return;
        }
        match self.review.open(path) {
            Ok(()) => {
                if self.recorder.screenshot_target.is_some() {
                    self.back();
                }
                self.present(Tool::VideoReview)
            }
            Err(e) => self.output_message = e,
        }
    }
    fn present(&mut self, tool: Tool) {
        if self.lease.is_some() && tool != Tool::LongScreenshot {
            return;
        }
        if self.recorder.screenshot_target.is_some()
            && !matches!(tool, Tool::VideoReview | Tool::LongScreenshot)
        {
            if self.selected == Some(Tool::VideoReview) {
                return;
            }
            self.back();
        }
        if tool == Tool::Settings {
            self.settings_open = true;
        } else if self.selected != Some(tool) {
            if matches!(tool, Tool::QuickRecording | Tool::VideoRecording) {
                self.recorder.reset_video_panel();
                if tool == Tool::VideoRecording {
                    self.close_quick_recorder();
                }
            }
            if let Some(previous) = self.selected {
                if previous == Tool::VideoReview {
                    self.review.pause();
                }
                let replacing = matches!(
                    (previous, tool),
                    (Tool::QuickRecording, Tool::VideoRecording)
                        | (Tool::VideoRecording, Tool::QuickRecording)
                );
                self.navigation.retain(|&t| t != tool);
                if !replacing {
                    self.navigation.push(previous);
                }
            }
            self.selected = Some(tool);
        }
        self.focus = Some(tool);
        self.ctx.request_repaint();
    }
    fn back(&mut self) {
        let temporary = self.recorder.screenshot_target.is_some()
            && self.selected == Some(Tool::VideoRecording);
        if self.selected == Some(Tool::QuickRecording) {
            self.close_quick_recorder();
        }
        if matches!(
            self.selected,
            Some(Tool::QuickRecording | Tool::VideoRecording)
        ) {
            self.recorder.screenshot_target = None;
            self.recorder.release_overlay();
        }
        if let Some(tool) = self.selected.filter(|_| !temporary) {
            self.tool_placement.remove(&tool);
        }
        self.selected = self.navigation.pop();
        self.focus = self.selected;
        self.ctx.request_repaint_of(ViewportId::ROOT);
    }
    fn select_recording_area(&mut self, video: bool) {
        self.select_interactive(if video { Mode::Video } else { Mode::Quick })
    }
    fn select_interactive(&mut self, mode: Mode) {
        if self.enqueue(Action::Select(mode, Target::default())) {
            self.action_options.pick_window = self.prefers_window_selection();
        }
    }
    fn select(&mut self, mode: Mode, target: Target) {
        self.enqueue(Action::Select(mode, target));
    }
    fn enqueue(&mut self, action: Action) -> bool {
        if self.busy() || self.review.export_dialog_open() {
            self.output_message = tr!(dashboard_finish_current_capture).into();
            return false;
        }
        match local::acquire(&ritsukage_settings_core::data_directory(), "capture.lock") {
            Ok(lease) => self.lease = Some(lease),
            Err(e) => {
                self.output_message = e.to_string();
                return false;
            }
        }
        if !matches!(action, Action::Record(_)) {
            selection::capture_paste_target(&self.ctx);
        }
        // Preserve the last position even when a tool viewport is recreated.
        #[cfg(windows)]
        let zoom = self.ctx.zoom_factor();
        self.ctx.input(|i| {
            for (&tool, placement) in &mut self.tool_placement {
                let id = ViewportId::from_hash_of(("tool", tool, false));
                if let Some(view) = i.raw.viewports.get(&id) {
                    #[cfg(windows)]
                    if let Some(rect) = placement.window.placement(zoom) {
                        placement.rect = rect;
                        continue;
                    }
                    if view.minimized != Some(true) && view.maximized != Some(true) {
                        if let (Some(outer), Some(inner)) = (view.outer_rect, view.inner_rect) {
                            placement.rect = egui::Rect::from_min_size(outer.min, inner.size());
                        }
                    }
                }
            }
        });
        self.recording_panel = self.selected.filter(|&tool| {
            let Action::Record(options) = &action else {
                return false;
            };
            matches!(tool, Tool::QuickRecording | Tool::VideoRecording)
                && self.recorder.screenshot_target.is_none()
                && self.ctx.viewport_id() == ViewportId::from_hash_of(("tool", tool, false))
                && recorder::capture_visibility::panel_clear(&self.ctx, options.target)
        });
        #[cfg(windows)]
        if self.recording_panel.is_some() {
            // Keep the live controls out of the capture if moved over the source.
            self.ctx.send_viewport_cmd(V::ContentProtected(true));
        }
        let delay = if matches!(
            action,
            Action::Select(Mode::Screenshot | Mode::Hdr, _) | Action::Grab(_)
        ) {
            self.settings.capture_delay.min(60)
        } else {
            0
        };
        self.cancelled = false;
        self.output_message = if delay > 0 {
            tr!(dashboard_capture_countdown, delay)
        } else {
            tr!(preparing_capture).into()
        };
        self.waiting_for_hide = self.root_visible || self.children_changed();
        let settle = if cfg!(windows) { 0 } else { 145 };
        self.action = Some((
            Instant::now() + Duration::from_millis(settle + u64::from(delay) * 1000),
            action,
        ));
        self.ctx.request_repaint_of(ViewportId::ROOT);
        true
    }
    fn start_recording(&mut self, options: Options) {
        if !self.has_target() {
            self.output_message = tr!(action_select_recording_area_first).into();
            return;
        }
        if std::iter::once(&options.path)
            .chain(options.companion().iter())
            .any(|path| path.exists() || self.tasks.path_occupied(path))
        {
            self.output_message = tr!(dashboard_output_file_in_use).into();
            return;
        }
        if let Err(e) = options.camera.validate() {
            self.output_message = e.to_string();
            return;
        }
        if self.enqueue(Action::Record(Box::new(options))) {
            self.persist();
        }
    }
    fn stop_recording(&mut self) {
        if let Some(job) = self.tasks.interactive() {
            job.send(Command::Stop);
            self.recorder.finishing();
            self.output_message = tr!(saving).into();
        } else if matches!(self.action, Some((_, Action::Record(_)))) {
            self.cancel_recording();
        }
    }
    fn cancel_recording(&mut self) {
        self.cancelled = true;
        if let Some(job) = self.tasks.interactive() {
            job.send(Command::Cancel);
            self.recorder.finishing();
            self.output_message = tr!(cancelling).into();
        } else if self.script.is_running() {
            self.script.cancel();
        } else {
            self.action = None;
            self.selection = None;
            self.recognition = None;
            if self.selected == Some(Tool::LongScreenshot) {
                self.back();
            }
            self.scroll_tool.reset();
            self.complete(130, tr!(cancelled).into(), None);
        }
    }
    fn toggle_pause(&mut self) {
        if let Some(job) = self.tasks.interactive() {
            self.paused = !self.paused;
            job.send(if self.paused {
                Command::Pause
            } else {
                Command::Resume
            });
            self.recorder.set_paused(self.paused);
            self.output_message = if self.paused {
                tr!(recording_paused)
            } else {
                tr!(recording_in_progress)
            }
            .into();
        }
    }
    fn publish(&mut self, path: PathBuf) {
        self.launcher.add(path.clone());
        self.last_output = Some(path);
        self.last_companion = None;
    }
    fn publish_review(&mut self, files: Vec<PathBuf>, managed: bool) {
        for path in files.iter().rev() {
            if managed {
                let _ = self
                    .settings
                    .storage
                    .recording_cleanup
                    .track(path, "recordings");
            }
            self.launcher.add(path.clone());
        }
        let mut files = files.into_iter();
        self.last_output = files.next();
        self.last_companion = files.next();
    }
    fn complete(&mut self, code: i32, message: String, path: Option<PathBuf>) {
        self.complete_outputs(code, message, path, None);
    }
    fn complete_outputs(
        &mut self,
        code: i32,
        message: String,
        path: Option<PathBuf>,
        companion: Option<PathBuf>,
    ) {
        if code == 0 {
            if let Some(bounds) = self
                .action_options
                .region
                .or_else(|| self.selection.as_ref().and_then(Selection::selected_bounds))
            {
                self.last_screenshot = Some((
                    bounds,
                    self.selection
                        .as_ref()
                        .and_then(|s| s.source.window)
                        .or(self.action_options.window),
                ));
            }
        }
        self.lease = None;
        #[cfg(windows)]
        if let Some(panel) = self.recording_panel {
            self.ctx.send_viewport_cmd_to(
                ViewportId::from_hash_of(("tool", panel, false)),
                V::ContentProtected(false),
            );
        }
        self.recording_panel = None;
        self.output_message = message;
        if self.recorder.screenshot_target.is_some() && code == 1 {
            self.recorder.recording_notice = Some(self.output_message.clone());
        }
        if let Some(tx) = self.waiting.take() {
            let bounds = self
                .action_options
                .region
                .or_else(|| self.selection.as_ref().and_then(Selection::selected_bounds))
                .or(self.settings.last_area);
            let _ = tx.send(json!({
                "Success":code==0, "ExitCode":code, "Message":self.output_message,
                "State":"idle", "Output":path, "Outputs":path.iter().chain(companion.iter()).collect::<Vec<_>>(),
                "OperationId":self.action_options.id,
                "SessionId":self.tasks.foreground().unwrap_or(sessions::DEFAULT),
                "Region":bounds
            }));
        }
        self.settings.appearance.toolbar_size = selection::appearance(&self.ctx).toolbar_size;
        self.action_options = Default::default();
        if let Some(path) = path {
            if let Some(second) = &companion {
                self.launcher.add(second.clone());
            }
            self.publish(path);
            self.last_companion = companion;
        }
        self.focus = self.selected;
    }
    fn capture_tick(&mut self, ctx: &Context) {
        #[cfg(windows)]
        if let Some((_, Action::Freezing(rx))) = &self.action {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(tr!(dashboard_screen_capture_failed).into())
                }
            };
            self.action = None;
            match result {
                Ok(selection) => self.selection = Some(*selection),
                Err(error) => self.complete(1, error, None),
            }
            ctx.request_repaint();
            return;
        }
        if let Some((when, _)) = &self.action {
            if self.waiting_for_hide {
                self.waiting_for_hide = false;
                ctx.request_repaint_of(ViewportId::ROOT);
                return;
            }
            if *when > Instant::now() {
                ctx.request_repaint_after(when.saturating_duration_since(Instant::now()));
                return;
            }
            #[cfg(windows)]
            if !matches!(self.action, Some((_, Action::Select(..)))) {
                unsafe {
                    windows_sys::Win32::Graphics::Dwm::DwmFlush();
                }
            }
            match self.action.take().unwrap().1 {
                #[cfg(windows)]
                Action::Freezing(_) => unreachable!(),
                #[cfg(windows)]
                Action::Select(mode, target) => {
                    // Keep IPC, cancellation and the tray responsive while waiting for
                    // DWM or a window's first capture. Only publish a complete frame.
                    let (tx, rx) = mpsc::channel();
                    let ctx = ctx.clone();
                    let settings = self.settings.clone();
                    let options = self.action_options.clone();
                    self.action = Some((Instant::now(), Action::Freezing(rx)));
                    std::thread::spawn(move || {
                        unsafe {
                            windows_sys::Win32::Graphics::Dwm::DwmFlush();
                        }
                        let result = Self::configured_selection(&settings, &options, target, mode)
                            .map(|mut selection| {
                                selection.prepare_backdrop(&ctx);
                                selection
                            });
                        if tx.send(result.map(Box::new)).is_ok() {
                            ctx.request_repaint_of(ViewportId::ROOT);
                        }
                    });
                }
                #[cfg(not(windows))]
                Action::Select(mode, target) => match self.open_action_selection(target, mode) {
                    Ok(s) => self.selection = Some(s),
                    Err(e) => self.complete(1, e, None),
                },
                Action::Grab(target) => self.grab_action(ctx, target),
                Action::Record(mut options) => {
                    let path = options.path.clone();
                    let companion = options.companion();
                    if let Some(target) = self.recorder.screenshot_target {
                        self.action_options.region = target.bounds().ok();
                        self.action_options.window = target.window;
                    }
                    if self.recorder.screenshot_target.is_some()
                        && !self.recorder.screenshot.quick
                        && self.tasks.foreground().is_none()
                        && self.waiting.is_none()
                    {
                        match review::Workspace::prepare(&mut options.path, options.color) {
                            Ok(workspace) => self.tasks.workspace = Some(workspace),
                            Err(e) => {
                                self.complete(1, tr!(dashboard_prepare_review_failed, e), None);
                                return;
                            }
                        }
                    }
                    self.recorder.started(&options);
                    self.play_recording_sound(true);
                    self.recording_path = Some(path);
                    self.recording_companion = companion;
                    if self.tasks.workspace.is_some() {
                        self.tasks.start_review(*options);
                    } else {
                        self.tasks.start(sessions::DEFAULT, *options);
                    }
                    self.recording = true;
                    self.paused = false;
                    self.output_message = tr!(recording_in_progress).into();
                }
            }
            ctx.request_repaint();
        }
        if self.tasks.interactive().is_some_and(Job::done) {
            let job = self.tasks.take(sessions::DEFAULT);
            let input = job.take_review_input();
            let workspace = self.tasks.workspace.take();
            let path = self.recording_path.take();
            let companion = self.recording_companion.take();
            self.recording = false;
            self.play_recording_sound(false);
            self.recorder.release_overlay();
            self.paused = false;
            let close = std::mem::take(&mut self.recorder.closing_screenshot);
            match job.wait() {
                Ok(report) => {
                    if let Some(workspace) = workspace {
                        let area = self.action_options.region;
                        let message = if report.source_lost {
                            tr!(dashboard_source_closed_recording_retained)
                        } else {
                            tr!(recording_finished)
                        };
                        self.complete(0, message.into(), None);
                        match self.review.open_capture(
                            &workspace.source,
                            area,
                            input,
                            Some((&self.recorder, workspace.clone())),
                        ) {
                            Ok(()) => self.present(Tool::VideoReview),
                            Err(error) => {
                                let files = workspace.recover();
                                self.output_message = tr!(
                                    dashboard_original_recording_saved,
                                    error,
                                    files[0].display()
                                );
                                self.publish_review(files, true);
                            }
                        }
                        ctx.request_repaint();
                        return;
                    }
                    self.recorder.completed(&report);
                    if self.tasks.foreground().is_none() && !self.tasks.should_exit() {
                        for path in path.iter().chain(companion.iter()) {
                            let _ = self
                                .settings
                                .storage
                                .recording_cleanup
                                .track(path, "recordings");
                        }
                    }
                    let message = if report.source_lost {
                        tr!(dashboard_source_closed_recording_saved).to_owned()
                    } else {
                        tr!(
                            dashboard_recording_summary,
                            report.frames,
                            report.duration_ms as f64 / 1000.,
                            report.missed
                        )
                    };
                    self.complete_outputs(0, message, path, companion);
                    if self.recorder.screenshot_target.is_some() && self.recorder.screenshot.quick {
                        self.back();
                    }
                }
                Err(e) if self.cancelled || e.is::<ritsukage_recording::Cancelled>() => {
                    self.complete(130, tr!(recording_cancelled).into(), None);
                    if close {
                        self.back();
                    }
                }
                Err(e) => self.complete(1, tr!(dashboard_recording_failed, e), None),
            }
            ctx.request_repaint();
        }
    }
    fn outcome(&mut self, outcome: Outcome) {
        if let Some(s) = self.selection.as_ref() {
            s.update_frame_settings(&mut self.settings.capture);
            s.update_annotation_settings(&self.ctx, &mut self.settings);
            self.settings
                .translation
                .recognition
                .clone_from(&s.translation.recognition);
        }
        match outcome {
            Outcome::Cancel => self.complete(130, tr!(cancelled).into(), None),
            Outcome::Recognize(window) => {
                self.action_options.region = self
                    .selection
                    .as_ref()
                    .and_then(Selection::selected_bounds)
                    .or(self.action_options.region);
                self.action_options.window = self
                    .selection
                    .as_ref()
                    .and_then(|s| s.source.window)
                    .or(self.action_options.window);
                self.recognition = Some(window);
                self.selection = None;
                return;
            }
            Outcome::TranslatePin(image) => {
                let [x, y, ..] = self
                    .action_options
                    .region
                    .or_else(|| self.selection.as_ref().and_then(Selection::selected_bounds))
                    .unwrap_or_default();
                self.pin_for_translation(image, x, y);
                selection::capture_sound(&self.settings.capture, 2);
                self.complete(0, tr!(translation_pinned).into(), None);
            }
            Outcome::Translate(text) => {
                self.complete(0, tr!(text_extracted).into(), None);
                self.translation_tool.set_text(text);
                self.present(Tool::Translation);
            }
            Outcome::Printed => self.complete(0, tr!(screenshot_sent_to_printer).into(), None),
            Outcome::Copied => {
                selection::capture_sound(&self.settings.capture, 16);
                self.complete(0, tr!(copied_to_clipboard).into(), None)
            }
            Outcome::Saved(path) => self.complete(0, tr!(screenshot_saved).into(), Some(path)),
            #[cfg(not(target_os = "linux"))]
            Outcome::SavedPair(sdr, hdr) => {
                self.complete_outputs(0, tr!(screenshot_saved).into(), Some(sdr), Some(hdr))
            }
            Outcome::WindowPin(request) => {
                self.pin_window(request);
                selection::capture_sound(&self.settings.capture, 2);
                self.complete(0, tr!(window_pinned).into(), None);
            }
            #[cfg(not(target_os = "linux"))]
            Outcome::PinHdr(image) => {
                selection::capture_sound(&self.settings.capture, 2);
                let origin = self
                    .action_options
                    .region
                    .or_else(|| self.selection.as_ref().and_then(Selection::selected_bounds))
                    .map(|[x, y, ..]| [x, y]);
                self.pin_hdr(image, origin);
                self.complete(0, tr!(image_pinned).into(), None);
            }
            Outcome::Pin(image) => {
                selection::capture_sound(&self.settings.capture, 2);
                if let Some([x, y, ..]) = self
                    .action_options
                    .region
                    .or_else(|| self.selection.as_ref().and_then(Selection::selected_bounds))
                {
                    self.pin_image_at(image, x, y);
                } else {
                    self.pin_image(image);
                }
                self.complete(0, tr!(image_pinned).into(), None);
            }
            Outcome::Edit(image) => {
                self.complete(0, tr!(screenshot_opened).into(), None);
                self.edit_image(image);
            }
            Outcome::Region(mode, target) => {
                let selection = self.selection.take();
                let from_screenshot = selection.as_ref().is_some_and(Selection::is_screenshot);
                if from_screenshot || mode == Mode::Scroll {
                    self.action_options.region = target.bounds().ok();
                    self.action_options.window = target.window;
                }
                match mode {
                    Mode::Quick | Mode::Video if self.review.editable_capture() => {
                        self.complete(1, tr!(dashboard_finish_editing_recording).into(), None);
                    }
                    Mode::Scroll => {
                        self.scroll_tool.prepare(target);
                        self.present(Tool::LongScreenshot);
                        self.output_message = tr!(scroll_area_selected).into();
                    }
                    Mode::Video if from_screenshot => {
                        if self.tasks.one_shot() {
                            self.lease = None;
                        } else {
                            self.complete(0, tr!(area_selected).into(), None);
                        }
                        // The floating recorder overlays the open panels, even
                        // when the underlying panel is itself the video recorder.
                        if self.recorder.screenshot_target.is_none() {
                            if let Some(previous) = self.selected {
                                if previous == Tool::VideoReview {
                                    self.review.pause();
                                }
                                self.navigation.push(previous);
                            }
                        }
                        self.recorder.release_overlay();
                        self.recorder.screenshot_target = Some(target);
                        self.recorder.screenshot_color =
                            selection.as_ref().map_or(0, Selection::output_color_mode);
                        self.selected = Some(Tool::VideoRecording);
                        self.focus = self.selected;
                    }
                    _ => {
                        self.target = target;
                        self.remember_recording_source();
                        self.settings.last_area = target.bounds().ok();
                        self.complete(0, tr!(area_selected).into(), None);
                        self.present(if mode == Mode::Video {
                            Tool::VideoRecording
                        } else {
                            Tool::QuickRecording
                        });
                    }
                }
            }
        }
        self.selection = None;
        self.persist();
    }
    fn edit_image(&mut self, image: image::RgbaImage) {
        match self.editor_tools.open_image(image) {
            Ok(tool) => self.present(tool),
            Err(e) => self.output_message = e,
        }
    }
    fn long_screenshot_panel(&mut self, ui: &mut egui::Ui) {
        let result = self.scroll_tool.ui(ui, &mut self.settings);
        self.action_options.region = self.scroll_tool.region().or(self.action_options.region);
        match result {
            Ok(Some(path)) => {
                let (path, companion) = if self.scroll_tool.paired_output() {
                    (
                        path.with_extension("").with_extension("sdr.png"),
                        Some(path),
                    )
                } else {
                    (path, None)
                };
                self.scroll_tool.reset();
                self.back();
                self.complete_outputs(
                    0,
                    tr!(scrolling_capture_saved).into(),
                    Some(path),
                    companion,
                );
                return;
            }
            Ok(None) => {}
            Err(e) => self.output_message = e,
        }
        if let Some(action) = self.scroll_tool.take_action() {
            self.scroll_tool.reset();
            if self.selected == Some(Tool::LongScreenshot) {
                self.back();
            }
            if matches!(action, scroll::ScrollAction::Cancel) {
                self.complete(130, tr!(dashboard_scrolling_capture_cancelled).into(), None);
                return;
            }
            self.complete(0, tr!(scrolling_capture_complete).into(), None);
            match action {
                scroll::ScrollAction::Copied | scroll::ScrollAction::Cancel => {}
                scroll::ScrollAction::Edit(img) => self.edit_image(img),
                scroll::ScrollAction::Pin(img) => self.pin_image(img),
                #[cfg(not(target_os = "linux"))]
                scroll::ScrollAction::PinHdr(img) => self.pin_hdr(img, None),
            }
        }
    }
    fn tool_viewport(&mut self, ctx: &Context, tool: Tool) {
        let screenshot_recording = self.recorder.screenshot_target.is_some()
            && matches!(tool, Tool::VideoRecording | Tool::QuickRecording);
        let (size, min) = match tool {
            _ if screenshot_recording => ([720., 44.], [160., 44.]),
            Tool::VideoReview => ([900., 636.], [620., 450.]),
            Tool::QuickRecording => ([287., 420.], [287., 420.]),
            Tool::VideoRecording => ([650., 540.], [560., 460.]),
            Tool::LongScreenshot => ([546., 68.], [280., 44.]),
            Tool::ImageEditor | Tool::ImageDocument(_) | Tool::AnimationEditor => {
                ([1280., 800.], [840., 560.])
            }
            Tool::ScriptEditor => ([1000., 720.], [650., 420.]),
            Tool::Translation => self.translation_tool.window_size(),
            Tool::Settings => ([1120., 800.], [800., 540.]),
            _ => ([650., 520.], [470., 340.]),
        };
        let id = ViewportId::from_hash_of(("tool", tool, screenshot_recording));
        let placement = if screenshot_recording {
            tool_bounds(ctx, size.into(), min.into())
        } else {
            self.tool_placement
                .entry(tool)
                .or_insert_with(|| ToolPlacement {
                    rect: tool_bounds(ctx, size.into(), min.into()),
                    #[cfg(windows)]
                    window: Default::default(),
                })
                .rect
        };
        let title = if tool == Tool::QuickRecording && !screenshot_recording {
            tr!(quick_recorder_window).to_owned()
        } else {
            format!("RitsukageCapture · {}", tool.title())
        };
        let mut builder = ViewportBuilder::default()
            .with_title(title)
            .with_inner_size(placement.size())
            .with_position(placement.min)
            .with_min_inner_size(egui::Vec2::from(min).min(placement.size()))
            .with_resizable(tool != Tool::QuickRecording);
        if screenshot_recording {
            builder = builder
                .with_inner_size(size)
                .with_resizable(false)
                .with_always_on_top()
                .with_taskbar(false)
                .with_decorations(false)
                .with_transparent(true);
        } else if tool == Tool::VideoReview {
            builder = self.review.viewport(ctx, builder);
        } else if tool == Tool::LongScreenshot {
            builder = self.scroll_tool.viewport(ctx, builder);
        }
        let focus = self.focus == Some(tool);
        let mut close = false;
        crate::show_viewport(ctx, id, builder, |ui, _| {
            #[cfg(windows)]
            if !screenshot_recording {
                if let Some(placement) = self.tool_placement.get_mut(&tool) {
                    placement.window.bind();
                }
            }
            let ctx = ui.ctx().clone();
            if !matches!(tool, Tool::QuickRecording | Tool::VideoRecording) {
                input_runtime::remap(&ctx, tool, &self.settings.input);
            }
            if focus {
                #[cfg(not(windows))]
                {
                    ctx.send_viewport_cmd(V::Minimized(false));
                    ctx.send_viewport_cmd(V::Focus);
                }
                self.focus = None;
            }
            egui::Frame::central_panel(ui.style())
                .inner_margin(
                    if screenshot_recording
                        || matches!(
                            tool,
                            Tool::QuickRecording
                                | Tool::LongScreenshot
                                | Tool::Settings
                                | Tool::ImageEditor
                                | Tool::ImageDocument(_)
                                | Tool::AnimationEditor
                                | Tool::ScriptEditor
                                | Tool::VideoReview
                        )
                    {
                        0
                    } else {
                        10
                    },
                )
                .show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    match tool {
                        Tool::Screenshot => {}
                        Tool::VideoReview => {
                            if let Some((result, exit_recording)) = self.review.ui(
                                ui,
                                &mut self.recorder,
                                &mut self.settings.recording.include_cursor,
                                &mut self.settings.system.auto_exit_after_encoding,
                            ) {
                                if let review::Published::Saved(files, _) = result {
                                    self.publish_review(files, self.review.editable_capture());
                                }
                                if exit_recording {
                                    self.review = Default::default();
                                    close = true;
                                }
                            }
                        }
                        Tool::QuickRecording | Tool::VideoRecording => {
                            self.recorder_panel(ui, tool == Tool::VideoRecording)
                        }
                        Tool::LongScreenshot => self.long_screenshot_panel(ui),
                        Tool::ImageEditor | Tool::ImageDocument(_) => {
                            if let Some(child) = self.editor_tools.image_ui(
                                tool,
                                ui,
                                self.target,
                                &self.settings.output_directory,
                            ) {
                                self.present(child);
                            }
                        }
                        Tool::AnimationEditor => self.editor_tools.animation_ui(
                            ui,
                            self.target,
                            &self.settings.output_directory,
                        ),
                        Tool::Pins => self.pins_panel_real(ui),
                        Tool::Translation => {
                            if let Err(e) = self.translation_tool.ui(
                                ui,
                                &mut self.settings.translation,
                                &self.settings.network,
                            ) {
                                self.output_message = e;
                            }
                        }
                        Tool::ScriptEditor => self.script.panel(
                            ui,
                            self.lease.is_some(),
                            &self.settings.output_directory,
                        ),
                        Tool::Settings => {
                            self.settings_panel(ui);
                            if !self.root_visible {
                                self.offer_import(ui.ctx());
                            }
                        }
                    }
                });
            close |= ctx.input(|i| i.viewport().close_requested());
        });
        #[cfg(windows)]
        if !screenshot_recording && !close {
            if let Some(placement) = self.tool_placement.get_mut(&tool) {
                placement.window.restore(focus);
            }
        }
        if close {
            if tool == Tool::VideoReview && self.review.export_dialog_open() {
                ctx.send_viewport_cmd_to(id, V::CancelClose);
                return;
            }
            if self.recording && matches!(tool, Tool::QuickRecording | Tool::VideoRecording) {
                ctx.send_viewport_cmd_to(id, V::CancelClose);
                if !self.saving_capture() {
                    self.stop_recording();
                }
                return;
            }
            if tool == Tool::LongScreenshot {
                self.scroll_tool.reset();
                self.complete(130, tr!(dashboard_scrolling_capture_cancelled).into(), None);
            }
            if tool == Tool::Settings {
                self.close_settings(ctx);
                return;
            }
            if tool == Tool::ScriptEditor {
                if !self.script.confirm_close(&self.settings.output_directory) {
                    ctx.send_viewport_cmd_to(id, V::CancelClose);
                    return;
                }
                self.script.close_editor();
            }
            if matches!(
                tool,
                Tool::ImageEditor | Tool::ImageDocument(_) | Tool::AnimationEditor
            ) && !self.editor_tools.close(tool)
            {
                ctx.send_viewport_cmd_to(id, V::CancelClose);
                return;
            }
            if tool == Tool::VideoReview {
                if self.recorder.screenshot_target.is_some() && !self.review.rerecord() {
                    self.navigation.pop();
                    self.recorder.screenshot_target = None;
                    self.recorder.release_overlay();
                }
                self.review = review::Review::default();
            }
            if self.selected == Some(tool) {
                self.back();
            } else {
                if tool == Tool::QuickRecording {
                    self.close_quick_recorder();
                }
                self.tool_placement.remove(&tool);
                self.navigation.retain(|t| *t != tool);
            }
            self.persist();
        }
    }
    fn controls(&mut self, ctx: &Context) {
        self.drawing_overlay(ctx);
        if self.recorder.hide_capture_controls() {
            return;
        }
        let screenshot = self.recorder.screenshot_target.is_some();
        let id = ViewportId::from_hash_of("recording-controls");
        let builder = ViewportBuilder::default()
            .with_title(recording_title())
            .with_resizable(false)
            .with_inner_size(if screenshot {
                [720., 44.]
            } else {
                [424., self.recorder.controls_height()]
            })
            .with_taskbar(false)
            .with_transparent(screenshot)
            .with_always_on_top()
            .with_decorations(false)
            .with_active(false);
        crate::show_viewport(ctx, id, builder, |ui, _| {
            if screenshot {
                if !self.recorder.allow_capture_toolbar(ui.ctx()) {
                    return;
                }
                self.screenshot_recorder(ui);
            } else {
                egui::Frame::central_panel(ui.style())
                    .inner_margin(7)
                    .show(ui, |ui| self.recorder_controls(ui));
            }
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                if screenshot {
                    self.close_screenshot_recorder();
                } else {
                    self.stop_recording();
                }
            }
        });
    }
}
fn tool_bounds(ctx: &Context, size: egui::Vec2, minimum: egui::Vec2) -> egui::Rect {
    let (center, display) = ctx.input(|i| {
        (
            i.viewport().outer_rect.map(|r| r.center()),
            i.viewport().monitor_size,
        )
    });
    let display = display.unwrap_or(size + egui::vec2(24., 48.));
    let work = egui::Rect::from_center_size(center.unwrap_or((display * 0.5).to_pos2()), display);
    #[cfg(windows)]
    let work = {
        let mut work = work;
        use windows_sys::Win32::{
            Foundation::POINT,
            Graphics::Gdi::{
                GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
            },
        };
        let ppp = ctx.pixels_per_point();
        let p = work.center() * ppp;
        let point = POINT {
            x: p.x as i32,
            y: p.y as i32,
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            if GetMonitorInfoW(MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST), &mut info) != 0 {
                let r = info.rcWork;
                work = egui::Rect::from_min_max(
                    egui::pos2(r.left as f32, r.top as f32) / ppp,
                    egui::pos2(r.right as f32, r.bottom as f32) / ppp,
                );
            }
        }
        work
    };
    let size = size.min((work.size() - egui::vec2(24., 48.)).max(minimum.min(work.size())));
    egui::Rect::from_center_size(work.center() - egui::vec2(0., 14.), size)
}

pub fn dashboard_title() -> &'static str {
    tr!(dashboard_window_title)
}
fn recording_title() -> &'static str {
    tr!(dashboard_recording_window_title)
}
fn unique_output_path(directory: &Path, stem: &str, extension: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    directory.join(format!("RitsukageCapture-{stem}-{stamp}.{extension}"))
}
impl eframe::App for CaptureApp {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.; 4]
    }
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.poll_update_check();
        self.launcher.poll(&mut self.output_message);
        self.editor_tools.poll(ctx);
        if let Some(text) = self.editor_tools.take_translation() {
            self.translation_tool.set_text(text);
            self.present(Tool::Translation);
        }
        while let Some(path) = self.editor_tools.take_last_export() {
            self.publish(path);
            self.output_message = tr!(exported).into();
        }
        let outputs = self.script.poll();
        self.recorder
            .collect_script_outputs(self.script.is_running(), &outputs);
        for path in outputs {
            self.publish(path);
        }
        self.poll_global_mouse(ctx);
        self.sync_pin_preferences();
        input_runtime::set_current(&self.settings.input);
        selection::storage_frame(
            ctx,
            &mut self.settings.storage,
            &mut self.output_message,
            self.tasks.foreground().is_some() || self.tasks.should_exit(),
        );
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::unique("recognition-settings"),
                self.settings.translation.recognition.clone(),
            )
        });
        self.process_tray_and_shortcuts(ctx);
        self.poll_operation();
        self.poll_sessions();
        self.release_tools();
        self.commands(ctx);
        #[cfg(windows)]
        self.window_shell.sync_theme(ctx);
        self.capture_tick(ctx);
        self.release_tools();
        if self.selected != Some(Tool::Translation)
            || self.selection.is_some()
            || self.recording
            || self.action.is_some()
        {
            self.translation_tool.stop_speech();
        }
        if self.root_visible
            && self.settings.system.minimize_to_tray
            && self.settings.tray_icon != 3
            && self.tray_error.is_none()
            && ctx.input(|i| i.viewport().minimized == Some(true))
        {
            self.hidden = true;
        }
        let visible =
            !self.hidden && self.lease.is_none() && self.recorder.screenshot_target.is_none();
        if self.root_visible != visible {
            #[cfg(windows)]
            self.window_shell.cloak_dashboard(!visible);
            ctx.send_viewport_cmd(V::Visible(visible));
            self.root_visible = visible;
        }
        self.sync_tray(ctx);
        if self.tasks.should_exit() && self.operations.is_empty() && !self.busy() {
            self.quit = true;
        }
        let closing = ctx.input(|i| i.viewport().close_requested());
        if !self.quit
            && closing
            && (!self.tasks.empty()
                || (self.settings.close_to_tray
                    && self.settings.tray_icon != 3
                    && self.tray_error.is_none()))
        {
            ctx.send_viewport_cmd(V::CancelClose);
            self.hidden = true;
            ctx.request_repaint();
            return;
        }
        if self.quit || closing {
            if self.tasks.background_busy() || !self.operations.is_empty() {
                ctx.send_viewport_cmd(V::CancelClose);
                self.quit = true;
                self.tasks.stop_background();
                for op in &self.operations {
                    op.control.cancel();
                }
            } else if closing && !self.busy() {
                if !self.editor_tools.confirm_exit()
                    || !self.script.confirm_close(&self.settings.output_directory)
                {
                    self.quit = false;
                    ctx.send_viewport_cmd(V::CancelClose);
                    return;
                }
            } else if self.quit && !self.busy() {
                ctx.send_viewport_cmd(V::Close);
            }
        }
        if closing && self.busy() {
            ctx.send_viewport_cmd(V::CancelClose);
            self.quit = true;
            if self.recording {
                self.stop_recording();
            } else {
                self.cancel_recording();
            }
        }
        // A visible child keeps the parent UI alive. Only ask for the first pass
        // when a tray/IPC action opens a tool while the dashboard is hidden.
        if !visible
            && self.children_changed()
            && (self.selection.is_some()
                || ctx.input(|i| {
                    i.raw.viewports.len() == 1
                        || i.raw.viewports.values().all(|v| v.visible() != Some(true))
                }))
        {
            ctx.send_viewport_cmd(V::RequestPaintWhileHidden);
        }
        if self.busy() || self.tasks.active() || !self.operations.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(65));
        } else if self.settings.disable_in_fullscreen {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.show_clear_records(&ctx);
        self.show_group_picker(&ctx);
        if self.root_visible {
            if self.clear_records_open() {
                ui.disable();
            }
            self.dashboard(ui);
            self.offer_import(&ctx);
        }
        self.show_desktop_toolbar(&ctx);
        let saving = self.recording && self.saving_capture();
        let panel = if saving && self.recorder.screenshot_target.is_none() {
            self.selected
                .filter(|tool| matches!(tool, Tool::VideoRecording | Tool::QuickRecording))
        } else {
            self.recording_panel
        };
        #[cfg(windows)]
        if self.lease.is_some() || self.recorder.screenshot_target.is_some() {
            let active_tool = if self.action.is_some()
                || self.recording
                || self.selection.is_some()
                || self.recognition.is_some()
            {
                panel
            } else {
                self.selected
                    .filter(|tool| matches!(tool, Tool::LongScreenshot | Tool::VideoReview))
            };
            for (&tool, placement) in &mut self.tool_placement {
                if active_tool == Some(tool) {
                    continue;
                }
                let id = ViewportId::from_hash_of(("tool", tool, false));
                if ctx.input(|i| i.raw.viewports.contains_key(&id)) {
                    placement.window.hide_for_capture(&ctx, id);
                }
            }
        }
        if let Some(s) = self.selection.as_mut() {
            if let Some(out) = s.show(&ctx) {
                self.outcome(out);
                ctx.request_repaint();
            }
        } else if let Some(window) = self.recognition.as_mut() {
            if let Some(out) =
                window.show(&ctx, &mut self.settings.translation, &self.settings.capture)
            {
                self.recognition = None;
                self.outcome(out);
                ctx.request_repaint();
            }
        } else if self.recording {
            if let Some(tool) = panel {
                self.tool_viewport(&ctx, tool);
            }
            if panel.is_none() || !saving {
                self.controls(&ctx);
            }
        } else if let Some(panel) = self.recording_panel {
            self.tool_viewport(&ctx, panel);
        } else if self.action.is_none() {
            if self.selected != Some(Tool::LongScreenshot)
                && self.recorder.screenshot_target.is_none()
            {
                self.show_pins(&ctx);
                let mut tools = self.navigation.clone();
                tools.extend(self.selected);
                for tool in tools {
                    self.tool_viewport(&ctx, tool);
                }
            } else if let Some(tool) = self.selected {
                self.tool_viewport(&ctx, tool);
            }
            if self.settings_open
                && self.lease.is_none()
                && self.recorder.screenshot_target.is_none()
            {
                self.tool_viewport(&ctx, Tool::Settings);
            }
        }
    }
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.script.cancel();
        if std::env::var_os("RITSUKAGE_TASK_HOST").is_none() {
            self.save_pin_session();
        }
        ritsukage_scripting_core::channels::shutdown();
        self.persist();
    }
}

pub(crate) fn is_animated_webp(path: &Path) -> bool {
    use std::io::Read;

    // The animation flag is in the first VP8X byte. Opening a WebP decoder would
    // scan the frame chunks of the entire recording just to choose the editor.
    let mut header = [0; 21];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .is_ok()
        && &header[..4] == b"RIFF"
        && &header[8..16] == b"WEBPVP8X"
        && header[20] & 0x02 != 0
}
