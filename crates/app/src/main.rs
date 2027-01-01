#![cfg_attr(windows, windows_subsystem = "windows")]

use ritsukage_ipc_core::local::{connect, Server};
use ritsukage_locale::tr;
use ritsukage_update_core::{check_for_updates, VERSION};
use std::{env, io::Read, path::PathBuf, process::Command};

#[cfg(windows)]
fn attach_console() {
    use windows_sys::Win32::System::Console::*;
    // Explorer launches have no console. Preserve pipe redirections for CLI callers.
    unsafe {
        let handles = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE]
            .map(|kind| (kind, GetStdHandle(kind)));
        if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
            for (kind, handle) in handles {
                if !handle.is_null()
                    && handle != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE
                {
                    SetStdHandle(kind, handle);
                }
            }
        }
    }
}

fn print_diagnostics() {
    println!("{}", tr!(cli_diagnostics_heading));
    println!("version={VERSION}");
    println!("default_video_backend=system-platform");
    println!("ffmpeg_default=false");
    println!("targets=windows-x64,linux-x64,linux-arm64,macos-arm64");
    println!("capture_backend={}", ritsukage_desktop::backend_name());
    println!(
        "video={:?}",
        ritsukage_recording::platform::video_capabilities()
    );
    println!(
        "audio={:?}",
        ritsukage_recording::platform::audio_capabilities()
    );
    match ritsukage_desktop::monitor_details() {
        Ok(monitors) => println!("monitors={}", monitors.len()),
        Err(error) => println!("monitors_error={error}"),
    }
    match ritsukage_desktop::window_details() {
        Ok(windows) => println!("windows={}", windows.len()),
        Err(error) => println!("windows_error={error}"),
    }
    println!(
        "input_backend={}",
        if cfg!(windows) {
            tr!(cli_windows_input)
        } else if cfg!(target_os = "macos") {
            "Core Graphics"
        } else if !ritsukage_desktop::portal_session() {
            "X11 XInput2"
        } else {
            tr!(cli_wayland_no_global_input)
        }
    );
}

fn main() {
    #[cfg(windows)]
    if env::args_os().len() > 1 {
        attach_console();
    }
    let args: Vec<_> = env::args().skip(1).collect();
    if matches!(args.as_slice(), [flag] if flag == "--language-server") {
        if let Err(e) = ritsukage_ui::language_server::run() {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if let Err(e) = launch(args) {
        reply(
            serde_json::json!({"Success":false, "State":"error", "ExitCode":1, "Message":e.to_string()}),
        );
    }
}

fn reply(mut value: serde_json::Value) {
    if let Some([x, y, w, h]) = value
        .get("Region")
        .and_then(|r| r.as_array())
        .map(Vec::as_slice)
    {
        value["Region"] = serde_json::json!({"X":x, "Y":y, "Width":w, "Height":h});
    }
    println!("{value}");
    let code = value["ExitCode"].as_i64().unwrap_or(0) as i32;
    if code != 0 {
        std::process::exit(code);
    }
}
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn resolve(argument: &mut String) -> Result<()> {
    *argument = std::path::absolute(&*argument)?
        .to_string_lossy()
        .into_owned();
    Ok(())
}

fn prepare(args: &mut Vec<String>) -> Result<()> {
    let Some(first) = args.first() else {
        return Ok(());
    };
    match first.as_str() {
        "debug"
            if (args.len() == 5 && args[1] == "run")
                || (args.len() == 4 && args[1] == "breakpoints") =>
        {
            resolve(&mut args[2])?
        }
        "settings" if args.len() > 2 && matches!(args[1].as_str(), "import" | "export") => {
            resolve(&mut args[2])?
        }
        "editor" | "image-editor" | "animation-editor" | "pin-files" | "video-review" | "start" => {
            for path in args.iter_mut().skip(1) {
                resolve(path)?;
            }
        }
        "preset" if args.get(1).is_some_and(|a| a == "run") && args.len() > 2 => {
            resolve(&mut args[2])?
        }
        "script" if args.len() > 1 => {
            if args[1] == "stdin" {
                let mut text = String::new();
                std::io::stdin()
                    .take(1024 * 1024 + 1)
                    .read_to_string(&mut text)?;
                args[1] = "eval".into();
                args.insert(2, text);
            }
            match args[1].as_str() {
                "file" if args.len() > 2 => resolve(&mut args[2])?,
                "eval" => args.extend([
                    "--base".into(),
                    env::current_dir()?.to_string_lossy().into_owned(),
                ]),
                _ => {}
            }
        }
        "actions" | "action" => {
            if let Some(i) = args.iter().position(|s| s == "--parameter") {
                if let Some(value) = args.get_mut(i + 1) {
                    if PathBuf::from(&*value).is_file() {
                        resolve(value)?;
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn launch(mut args: Vec<String>) -> Result<()> {
    let startup =
        ritsukage_settings_core::load_or_default(&ritsukage_settings_core::settings_path());
    if let Ok(settings) = &startup {
        ritsukage_locale::set_language(&settings.language);
        if ritsukage_settings_core::system::relaunch_if_required(&settings.system, &args)? {
            return Ok(());
        }
    }
    if let [flag] = args.as_mut_slice() {
        match flag.as_str() {
            "--startup" => {
                let settings = startup.as_ref().map_err(|error| error.to_string())?;
                *flag = if settings.startup_hidden {
                    "--silent"
                } else {
                    "show"
                }
                .into();
            }
            "--tray" | "--hidden" => *flag = "--silent".into(),
            _ => {}
        }
    }
    let task = args.first().is_some_and(|a| a == "--task");
    let mut keep = false;
    let mut reuse = false;
    let mut session = None;
    if args.first().is_some_and(|a| a == "--session") {
        if args.len() < 3 {
            return Err(tr!(cli_session_requires_id_and_command).into());
        }
        args.remove(0);
        session = Some(args.remove(0));
    }
    if task {
        args.remove(0);
        loop {
            match args.first().map(String::as_str) {
                Some("--keep-alive") => keep = true,
                Some("--exit-when-done") => keep = false,
                Some("--reuse-core") => reuse = true,
                _ => break,
            }
            args.remove(0);
        }
        if args.is_empty() {
            return Err(tr!(cli_task_requires_command_or_file).into());
        }
        if PathBuf::from(&args[0]).is_file() {
            args.splice(..0, ["script".to_owned(), "file".to_owned()]);
        }
    }
    if (task || session.as_deref().is_some_and(|id| id != "interactive"))
        && args.len() > 2
        && args[0] == "preset"
        && args[1] == "run"
    {
        args[0] = "script".into();
        args[1] = "file".into();
        if args.get(3).is_some_and(|s| s != "--arg") {
            args.insert(3, "--preset".into());
        }
    }
    if task {
        if !keep
            && !reuse
            && args[0] == "script"
            && args
                .get(1)
                .is_some_and(|s| matches!(s.as_str(), "file" | "eval" | "stdin"))
        {
            prepare(&mut args)?;
            reply(ritsukage_ui::scripting::run_once(&args)?);
            return Ok(());
        }
    }
    prepare(&mut args)?;
    let command_name = args.first().cloned().unwrap_or_else(|| "show".into());
    let command = command_name.as_str();
    match command {
        "--version" => {
            reply(
                serde_json::json!({"Success":true,"State":"version","ExitCode":0,"Message":format!("RitsukageCapture {VERSION}")}),
            );
            return Ok(());
        }
        "--help" | "help" | "-h" => {
            let help = tr!(cli_help);
            reply(serde_json::json!({"Success":true,"State":"help","Message":help,"ExitCode":0}));
            return Ok(());
        }
        "--diagnostics" => {
            print_diagnostics();
            return Ok(());
        }
        "--check-update" => {
            let settings = startup?;
            let mut manifest = None;
            let mut preview = settings.system.preview_updates;
            for arg in &args[1..] {
                match arg.as_str() {
                    "--preview" => preview = true,
                    path if !path.starts_with("--") && manifest.is_none() => {
                        manifest = Some(PathBuf::from(path))
                    }
                    _ => return Err(tr!(cli_update_usage).into()),
                }
            }
            match check_for_updates(&settings.network, preview, manifest)? {
                Some(update) => println!(
                    "update_available=true version={} url={}",
                    update.version, update.url
                ),
                None => println!("update_available=false"),
            }
            return Ok(());
        }
        "show" | "hide" | "--silent" | "--serve" | "status" | "exit" | "screenshot" | "scroll"
        | "quick-recorder" | "video-recorder" | "select" | "select-window" | "windows"
        | "preset" | "start" | "pause" | "resume" | "stop" | "cancel" | "editor"
        | "image-editor" | "animation-editor" | "pin-files" | "pins" | "settings" | "presets"
        | "video-review" | "actions" | "action" | "script" | "logs" | "debug" | "input" => {}
        _ => return Err(tr!(cli_unknown_command, command).into()),
    }
    let dir = ritsukage_settings_core::data_directory();
    let existing = connect(&dir).ok();
    let isolate = task && (!reuse || existing.is_none());
    if isolate {
        args.insert(0, if keep { "--new-session" } else { "--one-shot" }.into());
    }
    if let Some(id) = &session {
        args.splice(..0, ["--session".into(), id.clone()]);
    }
    let call = |client: ritsukage_ipc_core::local::Client| -> Result<()> {
        let response = client.call(&args)?;
        if isolate && !keep && command != "exit" {
            if let Some(id) = response["SessionId"].as_str() {
                connect(&dir)?.call(&["--session".into(), id.into(), "exit".into()])?;
            }
        }
        if !args.is_empty() {
            reply(response);
        }
        Ok(())
    };
    if let Some(client) = existing {
        return call(client);
    }
    if session.is_some()
        || (!isolate
            && matches!(
                command,
                "exit" | "pause" | "resume" | "stop" | "cancel" | "status"
            ))
    {
        return Err(tr!(cli_dashboard_not_running).into());
    }
    if isolate || !matches!(command, "show" | "--silent" | "--serve" | "hide") {
        // The client stays attached to the invoking shell until the operation ends.
        // Only the listener owns windows, hotkeys and the tray icon.
        let mut server = Command::new(env::current_exe()?);
        use std::process::Stdio;
        server
            .arg("--serve")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            server.creation_flags(0x08000000);
        }
        if isolate {
            server.env("RITSUKAGE_TASK_HOST", "1");
        }
        let mut child = server.spawn()?;
        for _ in 0..160 {
            if let Ok(client) = connect(&dir) {
                return call(client);
            }
            if child.try_wait()?.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        return Err(tr!(cli_background_start_failed).into());
    }
    let server = Server::listen(&dir)?;
    let icon = image::load_from_memory_with_format(
        include_bytes!("../Icon.ico"),
        image::ImageFormat::Ico,
    )?
    .into_rgba8();
    let visible = command == "show";
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(ritsukage_ui::dashboard_title())
            .with_icon(egui::IconData {
                width: icon.width(),
                height: icon.height(),
                rgba: icon.into_raw(),
            })
            .with_transparent(cfg!(windows))
            .with_visible(visible)
            .with_active(visible)
            .with_inner_size([648.0, 430.0])
            .with_min_inner_size([552.0, 360.0]),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        "RitsukageCapture",
        options,
        Box::new(move |cc| Ok(Box::new(ritsukage_ui::CaptureApp::new(cc, server, args)))),
    )?;
    Ok(())
}
