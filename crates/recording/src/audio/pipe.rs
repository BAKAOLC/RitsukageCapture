//! Optional decoder for an explicitly enabled audio input. The native video
//! encoder and the recording clock stay in charge of duration and publication.
use super::{AudioInput, Shared, CHANNELS, RATE};
use anyhow::{ensure, Context, Result};
use ritsukage_locale::tr;
use std::{
    io::{self, Read},
    process::{Child, ChildStdout, Stdio},
    sync::{
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

type Block = io::Result<Vec<f32>>;

fn read_block(out: &mut ChildStdout) -> Block {
    let mut raw = [0u8; 960 * CHANNELS * 4];
    let mut offset = 0;
    while offset < raw.len() {
        match out.read(&mut raw[offset..]) {
            Ok(0) => break,
            Ok(n) => offset += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    if !offset.is_multiple_of(CHANNELS * 4) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            tr!(audio_decoder_incomplete_frame),
        ));
    }
    Ok(raw[..offset]
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(f32::from_le_bytes)
        .collect())
}

fn pump(mut out: ChildStdout, tx: SyncSender<Block>) {
    loop {
        let block = read_block(&mut out);
        let done = !matches!(&block,Ok(samples) if !samples.is_empty());
        if tx.send(block).is_err() || done {
            break;
        }
    }
}

pub(super) struct Stream {
    shared: Arc<Shared>,
    child: Child,
    rx: Option<Receiver<Block>>,
    worker: Option<JoinHandle<()>>,
    pending: Vec<f32>,
    cursor: usize,
}

impl Stream {
    pub(super) fn open(input: &AudioInput, frame: u64, shared: &Arc<Shared>) -> Result<Self> {
        let path =
            ritsukage_ffmpeg_core::executable_path().context(tr!(audio_input_ffmpeg_required))?;
        let mut command = ritsukage_ffmpeg_core::hidden_command(&path);
        command.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        if let Some(format) = &input.format {
            command.arg("-f").arg(format);
        }
        if frame != 0 && input.file() {
            command
                .arg("-ss")
                .arg(format!("{:.9}", frame as f64 / RATE as f64));
        }
        let mut child = command
            .arg("-i")
            .arg(&input.input)
            .args([
                "-map",
                "0:a:0",
                "-af",
                "aresample=48000:async=1000:first_pts=0",
                "-ac",
                "2",
                "-ar",
                "48000",
                "-f",
                "f32le",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context(tr!(ffmpeg_audio_decoder_start_failed))?;
        let out = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::sync_channel(8);
        let mut stream = Self {
            shared: shared.clone(),
            child,
            rx: Some(rx),
            worker: None,
            pending: Vec::new(),
            cursor: 0,
        };
        stream.worker = Some(
            thread::Builder::new()
                .name("audio-input".into())
                .spawn(move || pump(out, tx))?,
        );
        Ok(stream)
    }

    fn next(&mut self) -> Result<()> {
        let Some(rx) = &self.rx else { return Ok(()) };
        let deadline =
            Instant::now() + Duration::from_secs(if self.pending.is_empty() { 10 } else { 2 });
        loop {
            self.shared.check_cancel()?;
            ensure!(Instant::now() < deadline, tr!(ffmpeg_audio_input_timeout));
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(block) => {
                    self.pending = block?;
                    self.cursor = 0;
                    if self.pending.is_empty() {
                        let status = loop {
                            if let Some(status) = self.child.try_wait()? {
                                break status;
                            }
                            self.shared.check_cancel()?;
                            ensure!(
                                Instant::now() < deadline,
                                tr!(ffmpeg_audio_decoder_shutdown_failed)
                            );
                            thread::sleep(Duration::from_millis(5));
                        };
                        self.rx = None;
                        ensure!(
                            status.success(),
                            tr!(ffmpeg_audio_decoder_exit_status, status)
                        );
                    }
                    return Ok(());
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    anyhow::bail!(tr!(ffmpeg_audio_pipe_disconnected))
                }
            }
        }
    }

    pub(super) fn fill(&mut self, dest: &mut [f32]) -> Result<usize> {
        let mut n = 0;
        while n < dest.len() {
            if self.cursor == self.pending.len() {
                self.next()?;
                if self.pending.is_empty() {
                    break;
                }
            }
            let copy = (dest.len() - n).min(self.pending.len() - self.cursor);
            dest[n..n + copy].copy_from_slice(&self.pending[self.cursor..self.cursor + copy]);
            n += copy;
            self.cursor += copy;
        }
        Ok(n)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Release a blocked sender, then close the child's side of a blocked read.
        drop(self.rx.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
