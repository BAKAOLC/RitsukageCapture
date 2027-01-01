//! Decode an explicit legacy "source ffmpeg" layer. Native file readers stay
//! on their owning thread. The compositor never waits for unbounded I/O.
use image::{ImageBuffer, Rgba, RgbaImage};
use ritsukage_locale::tr;
use ritsukage_review::Reader;
use serde_json::Value;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Child, ChildStderr, ChildStdout, Command, Stdio},
    sync::{mpsc, Arc, Condvar, Mutex},
    thread,
    time::{Duration, Instant},
};

type Size = (u32, u32);
type Picture = Arc<RgbaImage>;
type Result<T> = std::result::Result<T, String>;
const MAX_PIXELS: u64 = 33_554_432;
const TIMEOUT: Duration = Duration::from_secs(10);

fn invalid() -> String {
    tr!(script_video_source_decode_failed).into()
}

fn checked_size((width, height): Size) -> Result<Size> {
    if !(1..=16384).contains(&width)
        || !(1..=16384).contains(&height)
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(tr!(script_invalid_video_source_size).into());
    }
    Ok((width, height))
}

#[derive(Clone, Copy, PartialEq)]
struct Request {
    position: f64,
    looping: bool,
    hold_last: bool,
}

impl Request {
    fn time(self, duration: f64) -> Option<f64> {
        if duration <= 0.0 || self.position < duration {
            Some(self.position)
        } else if self.looping {
            Some(self.position.rem_euclid(duration))
        } else {
            self.hold_last.then_some(duration)
        }
    }
}

pub(crate) struct VideoSource {
    worker: Arc<Worker>,
    live: bool,
    stale_after: f64,
    startup_until: Option<Instant>,
    displayed: Option<Picture>,
}

impl VideoSource {
    pub(crate) fn open(
        root: &Path,
        source: &str,
        live: bool,
        size: Option<Size>,
        stale_after: f64,
    ) -> Result<Self> {
        let size = size.map(checked_size).transpose()?;
        let remote = source.contains("://");
        let path = if remote {
            PathBuf::from(source)
        } else {
            std::path::absolute(root.join(source)).map_err(|e| e.to_string())?
        };
        let worker = Arc::new(Worker::default());
        let task = worker.clone();
        thread::Builder::new()
            .name("scene-video".into())
            .spawn(move || task.run(&path, size, remote, live, stale_after))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            worker,
            live,
            stale_after,
            startup_until: Some(Instant::now() + Duration::from_millis(750)),
            displayed: None,
        })
    }

    pub(crate) fn frame(
        &mut self,
        position: f64,
        looping: bool,
        hold_last: bool,
        paused: bool,
    ) -> Result<Picture> {
        let mut state = self.worker.state.lock().unwrap();
        if state.deadline.is_some_and(|at| Instant::now() >= at) {
            state.deadline = None;
            if let Some(child) = &mut state.child {
                let _ = child.kill();
            }
        }
        if self.live {
            if paused {
                if let Some(image) = &self.displayed {
                    if !state.paused {
                        state.paused = true;
                        if let Some(child) = &mut state.child {
                            let _ = child.kill();
                        }
                    }
                    return Ok(image.clone());
                }
            } else if state.paused {
                state.paused = false;
                self.worker.changed.notify_one();
            }
        } else {
            let request = Request {
                position,
                looping,
                hold_last,
            };
            if state.wanted != Some(request) {
                state.wanted = Some(request);
                self.worker.changed.notify_one();
            }
        }
        let normal = if self.live {
            Duration::ZERO
        } else {
            Duration::from_millis(8)
        };
        let wait = self.startup_until.take().map_or(normal, |deadline| {
            deadline
                .saturating_duration_since(Instant::now())
                .max(normal)
        });
        if !wait.is_zero() {
            state = self
                .worker
                .changed
                .wait_timeout_while(state, wait, |s| {
                    s.error.is_none()
                        && if self.live {
                            s.image.is_none()
                        } else {
                            s.ready != s.wanted
                        }
                })
                .unwrap()
                .0;
        }
        let stale = self.live
            && !hold_last
            && (state.error.is_some()
                || state
                    .updated
                    .is_some_and(|at| at.elapsed().as_secs_f64() > self.stale_after));
        if !stale && (state.error.is_none() || hold_last) {
            if let Some(image) = &state.image {
                if self.live {
                    self.displayed = Some(image.clone());
                }
                return Ok(image.clone());
            }
        }
        self.displayed = None;
        Err(state
            .error
            .clone()
            .unwrap_or_else(|| tr!(script_video_source_no_frame).into()))
    }
}

impl Drop for VideoSource {
    fn drop(&mut self) {
        let mut state = self.worker.state.lock().unwrap();
        state.stop = true;
        self.worker.changed.notify_all();
        let child = state.child.take();
        drop(state);
        if let Some(child) = child {
            terminate(child);
        }
    }
}

// A newer request replaces an unconsumed seek. No decoded frame queue builds
// up while a recording pauses or its encoder falls behind.
#[derive(Default)]
struct State {
    wanted: Option<Request>,
    ready: Option<Request>,
    image: Option<Picture>,
    updated: Option<Instant>,
    error: Option<String>,
    stop: bool,
    paused: bool,
    child: Option<Child>,
    deadline: Option<Instant>,
}

#[derive(Default)]
struct Worker {
    state: Mutex<State>,
    changed: Condvar,
}

impl Worker {
    fn next(&self) -> Option<Request> {
        let state = self.state.lock().unwrap();
        let state = self
            .changed
            .wait_while(state, |s| !s.stop && s.ready == s.wanted)
            .unwrap();
        if state.stop {
            None
        } else {
            state.wanted
        }
    }

    fn publish(&self, request: Option<Request>, image: Option<Picture>) {
        let mut state = self.state.lock().unwrap();
        state.image = image;
        state.ready = request;
        state.updated = Some(Instant::now());
        state.error = None;
        self.changed.notify_one();
    }

    fn run(&self, path: &Path, size: Option<Size>, remote: bool, live: bool, stale_after: f64) {
        let mut delay = 1;
        loop {
            let start = Instant::now();
            let result = if live {
                self.stream(path, size, stale_after)
            } else {
                self.file(path, size, remote)
            };
            let mut state = self.state.lock().unwrap();
            if state.stop {
                return;
            }
            if state.paused {
                let state = self
                    .changed
                    .wait_while(state, |s| s.paused && !s.stop)
                    .unwrap();
                if state.stop {
                    return;
                }
                continue;
            }
            if state.updated.is_some_and(|at| at >= start) {
                delay = 1;
            }
            state.error = Some(result.err().unwrap_or_else(invalid));
            self.changed.notify_one();
            let (state, _) = self
                .changed
                .wait_timeout_while(state, Duration::from_secs(delay), |s| !s.stop)
                .unwrap();
            if state.stop {
                return;
            }
            delay = (delay * 2).min(30);
        }
    }

    fn file(&self, path: &Path, size: Option<Size>, remote: bool) -> Result<()> {
        if !remote {
            if let Ok(mut reader) = Reader::open(path) {
                let info = reader.info;
                let native = checked_size((info.width, info.height))?;
                let duration = info.duration_ms as f64 / 1000.0;
                loop {
                    let Some(request) = self.next() else {
                        return Ok(());
                    };
                    let Some(time) = request.time(duration) else {
                        self.publish(Some(request), None);
                        continue;
                    };
                    // A platform may recognize the container but reject its
                    // video track when the first sample is requested.
                    let Ok(pixels) = reader.frame_at((time * 1000.0) as u64) else {
                        break;
                    };
                    let frame = native_frame(pixels, native, size.unwrap_or(native))?;
                    self.publish(Some(request), Some(Arc::new(frame)));
                }
            }
        }
        let exe = executable()?;
        let source = self.probe(&exe, path)?;
        let mut movie = Movie {
            worker: self,
            exe: &exe,
            path,
            size: size.unwrap_or(source.size),
            source,
            stream: None,
            current: None,
            next: None,
            ended: false,
        };
        while let Some(request) = self.next() {
            self.publish(Some(request), movie.frame(request)?);
        }
        Ok(())
    }

    fn stream(&self, path: &Path, size: Option<Size>, stale_after: f64) -> Result<()> {
        let exe = executable()?;
        let size = match size {
            Some(size) => size,
            None => self.probe(&exe, path)?.size,
        };
        let mut stream = self.decode(&exe, path, size, None)?;
        let timeout = Duration::from_secs_f64(stale_after.clamp(5.0, 86400.0));
        while let Some(image) = stream.pixels(size, timeout)? {
            self.publish(None, Some(Arc::new(image)));
        }
        Ok(())
    }
}

fn native_frame(pixels: &[u8], input: Size, output: Size) -> Result<RgbaImage> {
    if input == output {
        return RgbaImage::from_raw(input.0, input.1, pixels.to_vec()).ok_or_else(invalid);
    }
    let image =
        ImageBuffer::<Rgba<u8>, _>::from_raw(input.0, input.1, pixels).ok_or_else(invalid)?;
    Ok(RgbaImage::from_fn(output.0, output.1, |x, y| {
        *image.get_pixel(x * input.0 / output.0, y * input.1 / output.1)
    }))
}

fn executable() -> Result<PathBuf> {
    ritsukage_ffmpeg_core::executable_path()
        .ok_or_else(|| tr!(script_video_source_requires_ffmpeg).into())
}

fn command(path: &Path) -> Command {
    let mut command = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

fn terminate(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

struct Process<'a> {
    worker: &'a Worker,
    out: ChildStdout,
    timestamps: Option<mpsc::Receiver<Timing>>,
}

impl Drop for Process<'_> {
    fn drop(&mut self) {
        let mut state = self.worker.state.lock().unwrap();
        state.deadline = None;
        let child = state.child.take();
        drop(state);
        if let Some(child) = child {
            terminate(child);
        }
    }
}

impl Process<'_> {
    fn pixels(&mut self, size: Size, timeout: Duration) -> Result<Option<RgbaImage>> {
        self.worker.state.lock().unwrap().deadline = Some(Instant::now() + timeout);
        let mut first = [0; 1];
        if self.out.read(&mut first).map_err(|_| invalid())? == 0 {
            return Ok(None);
        }
        let mut image = RgbaImage::new(size.0, size.1);
        image.as_mut()[0] = first[0];
        self.out
            .read_exact(&mut image.as_mut()[1..])
            .map_err(|_| invalid())?;
        self.worker.state.lock().unwrap().deadline = None;
        Ok(Some(image))
    }
}

struct VideoInfo {
    size: Size,
    start: f64,
    seek_offset: f64,
    duration: f64,
    frame_duration: f64,
}

impl Worker {
    fn launch(&self, command: &mut Command) -> Result<Process<'_>> {
        if self.state.lock().unwrap().stop {
            return Err(invalid());
        }
        let mut child = command.spawn().map_err(|error| error.to_string())?;
        let out = child.stdout.take().unwrap();
        let errors = child.stderr.take();
        let mut state = self.state.lock().unwrap();
        if state.stop || state.paused {
            drop(state);
            terminate(child);
            return Err(invalid());
        }
        state.child = Some(child);
        state.deadline = Some(Instant::now() + TIMEOUT);
        drop(state);
        let mut process = Process {
            worker: self,
            out,
            timestamps: None,
        };
        if let Some(errors) = errors {
            let (tx, rx) = mpsc::sync_channel(16);
            thread::Builder::new()
                .name("scene-pts".into())
                .spawn(move || timestamps(errors, tx))
                .map_err(|e| e.to_string())?;
            process.timestamps = Some(rx);
        }
        Ok(process)
    }

    fn probe(&self, exe: &Path, path: &Path) -> Result<VideoInfo> {
        let probe = exe.with_file_name(if cfg!(windows) {
            "ffprobe.exe"
        } else {
            "ffprobe"
        });
        if !probe.is_file() {
            return Err(tr!(script_video_source_requires_ffprobe).into());
        }
        let mut process = self.launch(command(&probe).args([
            "-v", "error", "-select_streams", "v:0", "-show_entries",
            "stream=width,height,start_time,duration,avg_frame_rate:format=start_time,duration",
            "-of", "json", "-i"
        ]).arg(path))?;
        let mut bytes = Vec::new();
        process
            .out
            .by_ref()
            .take(65536)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid())?;
        let info: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let stream = &info["streams"][0];
        let dimension = |field: &str| {
            stream[field]
                .as_u64()
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(invalid)
        };
        let number = |value: &Value| {
            value
                .as_str()
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|n| n.is_finite())
                .unwrap_or(0.0)
        };
        let start = number(&stream["start_time"]);
        let offset = start - number(&info["format"]["start_time"]);
        let mut duration = number(&stream["duration"]);
        if duration <= 0.0 {
            duration = (number(&info["format"]["duration"]) - offset.max(0.0)).max(0.0);
        }
        let frame_duration = stream["avg_frame_rate"]
            .as_str()
            .and_then(|s| s.split_once('/'))
            .and_then(|(n, d)| Some(d.parse::<f64>().ok()? / n.parse::<f64>().ok()?))
            .filter(|d| d.is_finite() && *d > 0.0)
            .unwrap_or(0.04);
        Ok(VideoInfo {
            size: checked_size((dimension("width")?, dimension("height")?))?,
            start,
            seek_offset: offset,
            duration,
            frame_duration,
        })
    }

    fn decode(
        &self,
        exe: &Path,
        path: &Path,
        size: Size,
        position: Option<(f64, f64)>,
    ) -> Result<Process<'_>> {
        let mut cmd = command(exe);
        cmd.args([
            "-hide_banner",
            "-nostats",
            "-nostdin",
            "-threads",
            "1",
            "-max_pixels",
        ])
        .arg(MAX_PIXELS.to_string());
        let mut filter = format!("scale={}:{}", size.0, size.1);
        if let Some((seek, start)) = position {
            cmd.stderr(Stdio::piped())
                .args(["-loglevel", "info", "-copyts"]);
            if seek > 0.0 {
                cmd.args(["-noaccurate_seek", "-ss"]).arg(seek.to_string());
            }
            filter.push_str(&format!(",setpts=PTS-({start})/TB,showinfo=checksum=0"));
        }
        self.launch(cmd.arg("-i").arg(path).args([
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
        ]))
    }
}

#[derive(Clone, Copy)]
struct Timing {
    time: f64,
    duration: f64,
}

fn timing(line: &[u8]) -> Option<Timing> {
    let line = std::str::from_utf8(line).ok()?;
    if !line.contains("showinfo") {
        return None;
    }
    let value = |key: &str| {
        let n = line
            .split_once(key)?
            .1
            .split_ascii_whitespace()
            .next()?
            .parse::<f64>()
            .ok()?;
        n.is_finite().then_some(n)
    };
    Some(Timing {
        time: value("pts_time:")?,
        duration: value("duration_time:").unwrap_or(0.0),
    })
}

fn timestamps(mut errors: ChildStderr, tx: mpsc::SyncSender<Timing>) {
    let mut buffer = [0; 4096];
    let mut line = Vec::with_capacity(512);
    while let Ok(n) = errors.read(&mut buffer) {
        if n == 0 {
            break;
        }
        for part in buffer[..n].split_inclusive(|b| *b == b'\n') {
            line.extend_from_slice(&part[..part.len().min(8192 - line.len())]);
            if part.last() == Some(&b'\n') {
                if let Some(stamp) = timing(&line) {
                    if tx.send(stamp).is_err() {
                        return;
                    }
                }
                line.clear();
            }
        }
    }
}

// Use presentation timestamps instead of frame numbers for variable-rate
// clips. Keep only the current frame and its successor, even at speed zero.
struct Movie<'a> {
    worker: &'a Worker,
    exe: &'a Path,
    path: &'a Path,
    size: Size,
    source: VideoInfo,
    stream: Option<Process<'a>>,
    current: Option<(Timing, Picture)>,
    next: Option<(Timing, Picture)>,
    ended: bool,
}

impl Movie<'_> {
    fn restart(&mut self, target: f64) -> Result<()> {
        self.stream = None;
        self.current = None;
        self.next = None;
        self.ended = false;
        let offset = if target > 0.0 {
            target + self.source.seek_offset
        } else {
            0.0
        };
        self.stream = Some(self.worker.decode(
            self.exe,
            self.path,
            self.size,
            Some((offset, self.source.start)),
        )?);
        Ok(())
    }

    fn read(&mut self) -> Result<Option<(Timing, Picture)>> {
        let Some(stream) = &mut self.stream else {
            return Ok(None);
        };
        if let Some(image) = stream.pixels(self.size, TIMEOUT)? {
            let stamp = stream
                .timestamps
                .as_ref()
                .unwrap()
                .recv_timeout(TIMEOUT)
                .map_err(|_| invalid())?;
            return Ok(Some((stamp, Arc::new(image))));
        }
        self.stream = None;
        self.ended = true;
        if let Some((stamp, _)) = self.current {
            if stamp.duration > 0.0 {
                self.source.duration = stamp.time + stamp.duration;
            } else if self.source.duration <= stamp.time {
                self.source.duration = stamp.time + self.source.frame_duration;
            }
        }
        Ok(None)
    }

    fn frame(&mut self, request: Request) -> Result<Option<Picture>> {
        let Some(mut target) = request.time(self.source.duration) else {
            return Ok(None);
        };
        let previous = self.current.as_ref().map_or(0.0, |(t, _)| t.time);
        let mut seek = if self.source.duration > 0.0 {
            target.min((self.source.duration - 1.0).max(0.0))
        } else {
            target
        };
        if self.current.is_none() || target < previous || (!self.ended && target - previous > 5.0) {
            if target >= previous && target - previous <= 5.0 {
                seek = 0.0;
            }
            self.restart(seek)?;
        }
        loop {
            if self.current.is_none() {
                self.current = self.read()?;
                if seek > 0.0
                    && self
                        .current
                        .as_ref()
                        .is_none_or(|(t, _)| t.time > target + 1e-7)
                {
                    seek = 0.0;
                    self.restart(0.0)?;
                    continue;
                }
                if self.current.is_none() {
                    return Err(invalid());
                }
            }
            if self.next.is_none() && !self.ended {
                self.next = self.read()?;
            }
            while self
                .next
                .as_ref()
                .is_some_and(|(t, _)| t.time <= target + 1e-7)
            {
                self.current = self.next.take();
                self.next = self.read()?;
            }
            if self.ended && self.source.duration > 0.0 && target >= self.source.duration {
                if !request.looping {
                    if !request.hold_last {
                        return Ok(None);
                    }
                } else {
                    target = request.position.rem_euclid(self.source.duration);
                    seek = 0.0;
                    self.restart(0.0)?;
                    continue;
                }
            }
            return Ok(self.current.as_ref().map(|(_, image)| image.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_wraps_or_exposes_the_missing_layer() {
        let mut request = Request {
            position: 5.25,
            looping: true,
            hold_last: false,
        };
        assert_eq!(request.time(2.5), Some(0.25));
        request.looping = false;
        assert_eq!(request.time(2.5), None);
        request.hold_last = true;
        assert_eq!(request.time(2.5), Some(2.5));
        let stamp =
            timing(b"[Parsed_showinfo_2 @ 0] n: 1 pts_time:0.3 duration_time:0.08").unwrap();
        assert_eq!(stamp.time, 0.3);
        assert_eq!(stamp.duration, 0.08);
        assert!(checked_size((16384, 16384)).is_err());
    }
}
