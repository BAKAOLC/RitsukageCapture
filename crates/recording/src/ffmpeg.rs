//! Optional external VP9 encoder. The default WebM paths use no child process.
use crate::{Options, Shared};
use anyhow::{bail, ensure, Context, Result};
use ritsukage_frame_core::FrameGeometry;
use ritsukage_locale::tr;
use std::{
    fs::File,
    io::{Read, Seek, Write},
    path::Path,
    process::{Child, ChildStdin, Stdio},
};
use tempfile::NamedTempFile;

pub(super) struct Writer {
    child: Child,
    input: Option<ChildStdin>,
    errors: File,
    file: Option<NamedTempFile>,
    written: u64,
    fps: u32,
}

impl Writer {
    pub fn create(directory: &Path, geometry: FrameGeometry, opts: &Options) -> Result<Self> {
        let installation =
            ritsukage_ffmpeg_core::discover().context(tr!(ffmpeg_webm_backend_unavailable))?;
        ensure!(installation.webm, tr!(ffmpeg_webm_muxer_missing));
        let file = NamedTempFile::new_in(directory)?;
        let errors = tempfile::tempfile()?;
        let mut command = ritsukage_ffmpeg_core::hidden_command(&installation.executable);
        let crf = 63 - u32::from(opts.quality) * 55 / 100;
        let mut child = command
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-s",
                &format!("{}x{}", geometry.width, geometry.height),
                "-r",
                &opts.fps.to_string(),
                "-i",
                "pipe:0",
                "-an",
                "-pix_fmt",
                "yuv420p",
                "-c:v",
                "libvpx-vp9",
                "-b:v",
                "0",
                "-crf",
                &crf.to_string(),
                "-deadline",
                "realtime",
                "-cpu-used",
                "6",
                "-row-mt",
                "1",
                "-lag-in-frames",
                "0",
                "-f",
                "webm",
                "-y",
            ])
            .arg(file.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(errors.try_clone()?)
            .spawn()
            .context(tr!(ffmpeg_webm_start_failed))?;
        let input = child.stdin.take();
        Ok(Self {
            child,
            input,
            errors,
            file: Some(file),
            written: 0,
            fps: opts.fps,
        })
    }

    fn diagnostics(&mut self) -> String {
        let mut log = Vec::new();
        let _ = self.errors.rewind();
        let _ = (&mut self.errors).take(4096).read_to_end(&mut log);
        String::from_utf8_lossy(&log).trim().to_owned()
    }

    pub fn write(&mut self, pixels: &[u8], end_ns: u64, shared: &Shared) -> Result<()> {
        // The raw-video pipe has a fixed frame rate. Count from the cumulative
        // media time so short pauses never add an extra full frame each.
        let target = ((u128::from(end_ns) * u128::from(self.fps) + 500_000_000) / 1_000_000_000)
            .max(1) as u64;
        while self.written < target {
            shared.check_cancel()?;
            if let Err(error) = self.input.as_mut().unwrap().write_all(pixels) {
                bail!(tr!(
                    ffmpeg_webm_pipe_write_failed,
                    error,
                    self.diagnostics()
                ));
            }
            self.written += 1;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<NamedTempFile> {
        drop(self.input.take());
        if !self.child.wait()?.success() {
            bail!(tr!(ffmpeg_webm_encoding_failed, self.diagnostics()));
        }
        Ok(self.file.take().unwrap())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if self.file.is_some() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
