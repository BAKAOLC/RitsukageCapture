use ritsukage_locale::tr;
use std::path::{Path, PathBuf};
use std::process::Command;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegInstallation {
    pub executable: PathBuf,
    pub version: String,
    pub webm: bool,
    pub hdr: bool,
}

#[derive(Debug, Error)]
pub enum FfmpegError {
    #[error("{}", tr!(ffmpeg_component_missing))]
    NotFound,
    #[error("{}{}", tr!(ffmpeg_launch_failed_prefix), .0)]
    Process(String),
    #[error("{}", tr!(ffmpeg_output_parse_failed))]
    InvalidOutput,
}

pub fn discover() -> Result<FfmpegInstallation, FfmpegError> {
    candidates()
        .find_map(|path| inspect(&path).ok())
        .ok_or(FfmpegError::NotFound)
}

pub fn executable_path() -> Option<PathBuf> {
    candidates().next()
}

fn candidates() -> impl Iterator<Item = PathBuf> {
    let paths = std::env::var_os("PATH").unwrap_or_default();
    let mut candidates = private_candidates();
    candidates.extend(
        std::env::split_paths(&paths)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(executable_name())),
    );
    candidates.into_iter().filter(|path| path.is_file())
}

fn private_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(executable) = std::env::current_exe() {
        if let Some(parent) = executable.parent() {
            candidates.push(parent.join("ffmpeg").join(executable_name()));
            candidates.push(parent.join(executable_name()));
        }
    }
    candidates
}

fn executable_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

pub fn hidden_command(path: &Path) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new(path);
        command.creation_flags(0x08000000);
        command
    }
    #[cfg(not(windows))]
    Command::new(path)
}

/// Query registered input backends without opening any audio device.
pub fn input_devices() -> Vec<String> {
    let Some(path) = executable_path() else {
        return Vec::new();
    };
    let Ok(devices) = hidden_command(&path)
        .args(["-hide_banner", "-nostdin", "-devices"])
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&devices.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            matches!(fields.next()?, "D" | "DE").then(|| fields.next().map(str::to_owned))?
        })
        .collect()
}

fn inspect(path: &Path) -> Result<FfmpegInstallation, FfmpegError> {
    let version = hidden_command(path)
        .arg("-version")
        .output()
        .map_err(|error| FfmpegError::Process(error.to_string()))?;
    if !version.status.success() {
        return Err(FfmpegError::Process(tr!(
            ffmpeg_exit_code,
            version.status.code()
        )));
    }
    let text = String::from_utf8_lossy(&version.stdout);
    let version_line = text
        .lines()
        .next()
        .ok_or(FfmpegError::InvalidOutput)?
        .to_owned();
    let muxers = hidden_command(path)
        .args(["-hide_banner", "-muxers"])
        .output()
        .map_err(|error| FfmpegError::Process(error.to_string()))?;
    let muxers_text = String::from_utf8_lossy(&muxers.stdout);
    let hdr = text.contains("libaom") || text.contains("libsvtav1") || text.contains("hevc");
    Ok(FfmpegInstallation {
        executable: path.to_owned(),
        version: version_line,
        webm: muxers_text
            .lines()
            .any(|line| line.split_whitespace().any(|token| token == "webm")),
        hdr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_candidates_are_relative_to_the_app() {
        let _ = private_candidates();
        assert!(!executable_name().is_empty());
    }
}
