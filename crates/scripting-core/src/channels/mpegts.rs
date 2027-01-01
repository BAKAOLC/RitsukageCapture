//! Optional, explicitly selected MPEG-TS input. The demuxer reads only stdin.
//! The socket, decoder pipes and process supervisor all run off the UI thread.
use super::{
    clock, hub,
    wire::{Connection, Receiver, Reservation},
    MAX_BYTES, POLL,
};
use image::RgbaImage;
use ritsukage_locale::tr;
use std::{
    io::{self, ErrorKind, Read, Write},
    path::PathBuf,
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
        Mutex,
    },
    thread::{self, ScopedJoinHandle},
    time::{Duration, Instant},
};

pub(super) struct Decoder {
    width: u32,
    height: u32,
    executable: PathBuf,
}

impl Decoder {
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        if !(1..=16384).contains(&width)
            || !(1..=16384).contains(&height)
            || width as usize * height as usize * 4 > MAX_BYTES
        {
            return Err(tr!(mpegts_invalid_frame_dimensions).into());
        }
        let executable = ritsukage_ffmpeg_core::executable_path()
            .ok_or_else(|| tr!(mpegts_requires_ffmpeg).to_owned())?;
        Ok(Self {
            width,
            height,
            executable,
        })
    }

    fn spawn(&self) -> io::Result<Child> {
        let mut command = Command::new(&self.executable);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let filter = format!("scale={}:{},showinfo=checksum=0", self.width, self.height);
        command
            .args([
                "-hide_banner",
                "-nostats",
                "-loglevel",
                "info",
                "-nostdin",
                "-probesize",
                "2048",
                "-analyzeduration",
                "1",
                "-protocol_whitelist",
                "pipe",
                "-threads",
                "1",
                "-max_pixels",
                "16777216",
                "-f",
                "mpegts",
                "-i",
                "pipe:0",
                "-map",
                "0:v:0",
                "-an",
                "-sn",
                "-dn",
                "-filter_threads",
                "1",
                "-vf",
                &filter,
                "-fps_mode",
                "passthrough",
                "-threads",
                "1",
                "-pix_fmt",
                "rgba",
                "-flush_packets",
                "1",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| io::Error::new(error.kind(), tr!(mpegts_decoder_start_failed, error)))
    }

    pub fn serve(&self, receiver: &Receiver, source: &mut impl Connection) -> io::Result<()> {
        if receiver.stopped() {
            return Ok(());
        }
        let state = State::new();
        thread::scope(|scope| {
            // Drop the process guard before scope joins the I/O workers. A
            // blocked pipe read or write is released by terminating FFmpeg.
            let mut process = Process {
                child: self.spawn()?,
                state: &state,
            };
            let input = process.child.stdin.take().unwrap();
            let output = process.child.stdout.take().unwrap();
            let errors = process.child.stderr.take().unwrap();
            let (tx, rx) = mpsc::sync_channel(64);
            let shared = &state;
            let mut timestamps = Some(
                thread::Builder::new()
                    .name("mpegts-pts".into())
                    .spawn_scoped(scope, move || parse_timestamps(errors, tx))?,
            );
            let mut frames = Some(
                thread::Builder::new()
                    .name("mpegts-frames".into())
                    .spawn_scoped(scope, move || self.decode(receiver, shared, output, rx))?,
            );
            let mut feeder = Some(
                thread::Builder::new()
                    .name("mpegts-input".into())
                    .spawn_scoped(scope, move || feed(shared, source, input))?,
            );

            while !receiver.stopped() {
                check(&mut feeder)?;
                check(&mut timestamps)?;
                check(&mut frames)?;
                if frames.is_none() {
                    if let Some(status) = process.child.try_wait()? {
                        return if status.success() {
                            Ok(())
                        } else {
                            Err(invalid())
                        };
                    }
                }
                let progress = state.progress.lock().unwrap();
                if progress
                    .input
                    .is_some_and(|at| at.elapsed() >= receiver.timeout)
                    || progress.output.elapsed() >= receiver.timeout
                {
                    return Err(io::Error::new(
                        ErrorKind::TimedOut,
                        tr!(mpegts_input_timeout),
                    ));
                }
                drop(progress);
                thread::park_timeout(POLL);
            }
            Ok(())
        })
    }

    fn decode(
        &self,
        receiver: &Receiver,
        state: &State,
        mut pipe: ChildStdout,
        timestamps: mpsc::Receiver<f64>,
    ) -> io::Result<()> {
        let length = self.width as usize * self.height as usize * 4;
        let mut timeline = Timeline::default();
        let mut first = [0u8; 1];
        while !state.stopped() && pipe.read(&mut first)? != 0 {
            let _memory = Reservation::acquire(length)?;
            let mut pixels = vec![0; length];
            pixels[0] = first[0];
            pipe.read_exact(&mut pixels[1..])?;
            let pts = loop {
                if state.stopped() {
                    return Ok(());
                }
                match timestamps.recv_timeout(POLL) {
                    Ok(pts) => break pts,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err(invalid()),
                }
            };
            let timestamp = timeline.map(pts, clock())?;
            loop {
                if state.stopped() {
                    return Ok(());
                }
                let ahead = timestamp - clock();
                if ahead <= 0.0 {
                    break;
                }
                thread::sleep(Duration::from_secs_f64(ahead).min(POLL));
            }
            let image = RgbaImage::from_raw(self.width, self.height, pixels).ok_or_else(invalid)?;
            hub::publish_frame(&receiver.name, timestamp, image);
            state.progress.lock().unwrap().output = Instant::now();
        }
        Ok(())
    }
}

fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, tr!(mpegts_decode_failed))
}

struct Progress {
    input: Option<Instant>,
    output: Instant,
}
struct State {
    done: AtomicBool,
    progress: Mutex<Progress>,
}
impl State {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            done: AtomicBool::new(false),
            progress: Mutex::new(Progress {
                input: Some(now),
                output: now,
            }),
        }
    }
    fn stopped(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
}

struct Process<'a> {
    child: Child,
    state: &'a State,
}
impl Drop for Process<'_> {
    fn drop(&mut self) {
        self.state.done.store(true, Ordering::Release);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn check(handle: &mut Option<ScopedJoinHandle<'_, io::Result<()>>>) -> io::Result<()> {
    if handle.as_ref().is_some_and(ScopedJoinHandle::is_finished) {
        handle.take().unwrap().join().map_err(|_| invalid())??;
    }
    Ok(())
}

fn feed(state: &State, source: &mut impl Connection, mut input: ChildStdin) -> io::Result<()> {
    let mut buffer = vec![0u8; 65536];
    while !state.stopped() {
        match source.receive(&mut buffer, Instant::now() + POLL) {
            Ok(0) => {
                state.progress.lock().unwrap().input = None;
                break;
            }
            Ok(n) => {
                input.write_all(&buffer[..n])?;
                state.progress.lock().unwrap().input = Some(Instant::now());
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::Interrupted | ErrorKind::TimedOut | ErrorKind::WouldBlock
                ) =>
            {
                continue
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn parse_timestamps(mut errors: ChildStderr, tx: SyncSender<f64>) -> io::Result<()> {
    let mut bytes = [0; 4096];
    let mut line = Vec::with_capacity(1024);
    loop {
        let count = errors.read(&mut bytes)?;
        if count == 0 {
            return Ok(());
        }
        for chunk in bytes[..count].split_inclusive(|b| *b == b'\n') {
            line.extend_from_slice(&chunk[..chunk.len().min(8192 - line.len())]);
            if chunk.last() == Some(&b'\n') {
                if let Some(pts) = showinfo(&line) {
                    if tx.send(pts).is_err() {
                        return Ok(());
                    }
                }
                line.clear();
            }
        }
    }
}

fn showinfo(line: &[u8]) -> Option<f64> {
    let (prefix, value) = std::str::from_utf8(line).ok()?.split_once("pts_time:")?;
    if !prefix.contains("showinfo") {
        return None;
    }
    value
        .split_ascii_whitespace()
        .next()?
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

#[derive(Default)]
struct Timeline {
    origin: f64,
    previous: Option<f64>,
    last: f64,
}
impl Timeline {
    fn map(&mut self, pts: f64, now: f64) -> io::Result<f64> {
        if self.previous.is_none_or(|prior| pts < prior) {
            self.origin = now.max(self.last + 0.000001) - pts;
        }
        let time = self.origin + pts;
        if !time.is_finite() || time > now + 5.0 {
            return Err(invalid());
        }
        self.previous = Some(pts);
        self.last = time;
        Ok(time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_follow_presentation_intervals_and_rebase_on_discontinuity() {
        let pts = showinfo(b"[Parsed_showinfo_1 @ 0] n: 1 pts: 90000 pts_time:1.25 pos: 0");
        assert_eq!(pts, Some(1.25));
        assert_eq!(showinfo(b"other pts_time:1.0"), None);
        assert_eq!(showinfo(b"showinfo pts_time:NaN"), None);

        let mut timeline = Timeline::default();
        assert_eq!(timeline.map(1.25, 10.0).unwrap(), 10.0);
        assert_eq!(timeline.map(1.5, 10.0).unwrap(), 10.25);
        let resumed = timeline.map(0.0, 10.25).unwrap();
        assert!(resumed > 10.25);
        assert_eq!(timeline.map(0.5, 10.3).unwrap(), resumed + 0.5);
        assert!(timeline.map(10.0, 10.3).is_err());
    }
}
