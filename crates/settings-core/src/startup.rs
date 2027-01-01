//! Per-user registration is deliberately separate from imported preferences.
//! Only an explicit change to the login switch may write a system entry.
use ritsukage_locale::tr;
use std::{env, io};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Disabled,
    Enabled,
    Other,
    Legacy,
}

pub fn status() -> io::Result<Status> {
    let expected = platform::command(&env::current_exe()?);
    Ok(match platform::read()? {
        Some(value) if value == expected => Status::Enabled,
        Some(_) => Status::Other,
        None if platform::legacy()? => Status::Legacy,
        None => Status::Disabled,
    })
}

pub fn set_enabled(enabled: bool) -> io::Result<Status> {
    let current = status()?;
    match (&current, enabled) {
        (Status::Enabled, true) | (Status::Disabled, false) | (Status::Legacy, false) => {
            return Ok(current)
        }
        (Status::Other, _) => return Err(io::Error::other(tr!(startup_other_installation))),
        (Status::Legacy, true) => {
            return Err(io::Error::other(tr!(startup_disable_previous_version)))
        }
        _ => {}
    }
    if enabled {
        platform::write(Some(&platform::command(&env::current_exe()?)))?;
    } else {
        platform::write(None)?;
    }
    status()
}

#[cfg(windows)]
mod platform {
    use super::io;
    use std::path::Path;
    use windows_sys::Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::*,
    };
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const NAME: &str = "RitsukageCapture";
    const LEGACY_NAMES: [&str; 2] = ["RitsukageGif", "RitsukageGifRust"];
    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain([0]).collect()
    }
    pub fn command(path: &Path) -> String {
        format!("\"{}\" --startup", path.display())
    }
    fn get(root: HKEY, name: &str) -> io::Result<Option<String>> {
        let key = wide(KEY);
        let name = wide(name);
        let mut bytes = 0;
        unsafe {
            let code = RegGetValueW(
                root,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut bytes,
            );
            if code == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if code != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            let mut data = vec![0u16; bytes as usize / 2];
            let code = RegGetValueW(
                root,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                data.as_mut_ptr().cast(),
                &mut bytes,
            );
            if code != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(code as i32));
            }
            Ok(Some(
                String::from_utf16_lossy(&data)
                    .trim_end_matches('\0')
                    .to_owned(),
            ))
        }
    }
    pub fn read() -> io::Result<Option<String>> {
        get(HKEY_CURRENT_USER, NAME)
    }
    pub fn legacy() -> io::Result<bool> {
        for name in LEGACY_NAMES {
            if get(HKEY_CURRENT_USER, name)?.is_some() || get(HKEY_LOCAL_MACHINE, name)?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }
    pub fn write(entry: Option<&str>) -> io::Result<()> {
        let key = wide(KEY);
        let name = wide(NAME);
        let code = unsafe {
            if let Some(value) = entry {
                let data = wide(value);
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    REG_SZ,
                    data.as_ptr().cast(),
                    (data.len() * 2) as u32,
                )
            } else {
                RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr())
            }
        };
        if code == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(code as i32))
        }
    }
}

#[cfg(unix)]
mod platform {
    use super::io;
    use std::{
        fs,
        path::{Path, PathBuf},
    };
    #[cfg(target_os = "linux")]
    fn path() -> io::Result<PathBuf> {
        Ok(dirs::config_dir()
            .ok_or_else(|| {
                io::Error::other(ritsukage_locale::tr!(settings_config_directory_missing))
            })?
            .join("autostart/ritsukagecapture.desktop"))
    }
    #[cfg(target_os = "macos")]
    fn path() -> io::Result<PathBuf> {
        Ok(dirs::home_dir()
            .ok_or_else(|| {
                io::Error::other(ritsukage_locale::tr!(settings_home_directory_missing))
            })?
            .join("Library/LaunchAgents/cn.ritsukage.RitsukageCapture.plist"))
    }
    #[cfg(target_os = "linux")]
    pub fn command(path: &Path) -> String {
        let exe = path
            .to_string_lossy()
            .replace('\\', "\\\\\\\\")
            .replace('"', "\\\\\"")
            .replace('$', "\\\\$")
            .replace('`', "\\\\`")
            .replace('%', "%%");
        format!("[Desktop Entry]\nType=Application\nName=RitsukageCapture\nExec=\"{exe}\" --startup\nTerminal=false\nHidden=false\n")
    }
    #[cfg(target_os = "macos")]
    pub fn command(path: &Path) -> String {
        let exe = path
            .to_string_lossy()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>Label</key><string>cn.ritsukage.RitsukageCapture</string><key>ProgramArguments</key><array><string>{exe}</string><string>--startup</string></array><key>RunAtLoad</key><true/></dict></plist>\n")
    }
    pub fn read() -> io::Result<Option<String>> {
        match fs::read_to_string(path()?) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn legacy() -> io::Result<bool> {
        #[cfg(target_os = "linux")]
        {
            for name in ["ritsukagegif.desktop", "ritsukagegifrust.desktop"] {
                let old = path()?.with_file_name(name);
                if fs::read_to_string(old).is_ok_and(|text| {
                    !text
                        .lines()
                        .any(|line| line.trim().eq_ignore_ascii_case("Hidden=true"))
                }) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        #[cfg(target_os = "macos")]
        {
            Ok([
                "local.ritsukagegif.login.plist",
                "local.ritsukagegifrust.login.plist",
            ]
            .into_iter()
            .map(|name| path().map(|path| path.with_file_name(name)))
            .any(|path| path.is_ok_and(|path| path.exists())))
        }
    }
    pub fn write(entry: Option<&str>) -> io::Result<()> {
        let path = path()?;
        if let Some(value) = entry {
            use std::io::Write;
            fs::create_dir_all(path.parent().unwrap())?;
            fs::File::create_new(path)?.write_all(value.as_bytes())
        } else {
            fs::remove_file(path)
        }
    }
}
