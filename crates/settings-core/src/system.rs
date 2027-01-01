use super::{bool_property, property, string_property, u32_property};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io;

#[cfg(windows)]
pub mod explorer;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemPreferences {
    pub minimize_to_tray: bool,
    pub ignore_copy_macros: bool,
    pub explorer_context_menu: u8,
    pub run_as_administrator: bool,
    pub font_family: String,
    pub normal_weight: bool,
    pub auto_updates: bool,
    pub preview_updates: bool,
    pub auto_exit_after_encoding: bool,
    pub toolbar_capture_mode: u8,
    pub sound: bool,
    pub start_sound: String,
    pub stop_sound: String,
}

impl Default for SystemPreferences {
    fn default() -> Self {
        Self {
            minimize_to_tray: false,
            ignore_copy_macros: true,
            explorer_context_menu: 0,
            run_as_administrator: false,
            font_family: String::new(),
            normal_weight: false,
            auto_updates: true,
            preview_updates: false,
            auto_exit_after_encoding: false,
            toolbar_capture_mode: 0,
            sound: false,
            start_sound: String::new(),
            stop_sound: String::new(),
        }
    }
}

impl SystemPreferences {
    pub fn from_legacy(value: &Value) -> Self {
        let system = property(value, "System").unwrap_or(&Value::Null);
        Self {
            minimize_to_tray: bool_property(value, "MinimizeToTray").unwrap_or(false),
            ignore_copy_macros: bool_property(system, "IgnoreCopyMacros").unwrap_or(true),
            explorer_context_menu: u32_property(system, "ExplorerContextMenu")
                .filter(|n| *n <= 2)
                .unwrap_or_else(|| {
                    match string_property(system, "ExplorerContextMenu").as_deref() {
                        Some("ImagesOnly") => 1,
                        Some("AllFiles") => 2,
                        _ => 0,
                    }
                }) as u8,
            run_as_administrator: bool_property(system, "RunAsAdministrator").unwrap_or(false),
            font_family: property(value, "Appearance")
                .and_then(|a| string_property(a, "FontFamily"))
                .unwrap_or_default(),
            normal_weight: bool_property(value, "NonDefaultConfigItemsFontNotBold")
                .unwrap_or(false),
            auto_updates: bool_property(value, "CheckForUpdates").unwrap_or(true),
            preview_updates: u32_property(system, "UpdateChannel") == Some(1)
                || string_property(system, "UpdateChannel")
                    .is_some_and(|v| v.eq_ignore_ascii_case("preview")),
            auto_exit_after_encoding: property(value, "ScreenshotRecording")
                .and_then(|r| bool_property(r, "AutoExitAfterEncoding"))
                .unwrap_or(false),
            toolbar_capture_mode: property(value, "ScreenshotRecording")
                .and_then(|r| u32_property(r, "ToolbarCaptureMode"))
                .filter(|v| *v <= 2)
                .unwrap_or(0) as u8,
            sound: bool_property(value, "Sound").unwrap_or(false),
            start_sound: string_property(value, "StartSound").unwrap_or_default(),
            stop_sound: string_property(value, "StopSound").unwrap_or_default(),
        }
    }
}

pub fn relaunch_if_required(system: &SystemPreferences, args: &[String]) -> io::Result<bool> {
    if !system.run_as_administrator {
        return Ok(false);
    }
    let argument = match args {
        [] => "",
        [flag] if matches!(flag.as_str(), "--serve" | "--silent" | "--startup") => flag,
        _ => return Ok(false),
    };
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::UI::{
            Shell::{IsUserAnAdmin, ShellExecuteW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        };
        if unsafe { IsUserAnAdmin() } != 0 {
            return Ok(false);
        }
        let exe = std::env::current_exe()?;
        let exe: Vec<_> = exe.as_os_str().encode_wide().chain([0]).collect();
        let argument: Vec<_> = argument.encode_utf16().chain([0]).collect();
        let result = unsafe {
            ShellExecuteW(
                null_mut(),
                windows_sys::w!("runas"),
                exe.as_ptr(),
                argument.as_ptr(),
                null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if result <= 32 {
            return Err(io::Error::last_os_error());
        }
        Ok(true)
    }
    #[cfg(not(windows))]
    {
        let _ = argument;
        Ok(false)
    }
}
