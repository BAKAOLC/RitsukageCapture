use crate::{
    annotation::Updates,
    clock::{Clock, Tick},
    desktop, record, Command, FrameSource, Options, Report,
};
use anyhow::{bail, ensure, Result};
use ritsukage_locale::tr;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[cfg(windows)]
mod timer;

#[derive(Debug, thiserror::Error)]
#[error("{}", tr!(canceled))]
pub struct Cancelled;

struct Request {
    command: Command,
    at: Instant,
}

#[derive(Default)]
pub(super) struct Shared {
    #[cfg(windows)]
    timer: Option<timer::FrameTimer>,
    cancelled: AtomicBool,
    progress: Mutex<Report>,
    pub annotation: Updates,
    input_enabled: AtomicU8,
    pub(super) review_input: Mutex<Option<crate::ReviewInput>>,
    camera_pending: AtomicBool,
    camera: Mutex<CameraUpdate>,
}

#[derive(Default)]
struct CameraUpdate {
    pending: Option<crate::camera::CameraOptions>,
    error: Option<String>,
}

impl Shared {
    pub(super) fn input_tracks(&self) -> u8 {
        self.input_enabled.load(Ordering::Relaxed)
    }

    pub(super) fn camera_change(&self) -> Option<crate::camera::CameraOptions> {
        if !self.camera_pending.load(Ordering::Acquire) {
            return None;
        }
        let mut camera = self.camera.lock().unwrap();
        self.camera_pending.store(false, Ordering::Relaxed);
        camera.pending.take()
    }

    pub(super) fn camera_failed(&self, error: anyhow::Error) {
        let mut camera = self.camera.lock().unwrap();
        if camera.pending.is_none() {
            camera.error = Some(format!("{error:#}"));
        }
    }

    pub fn check_cancel(&self) -> Result<()> {
        ensure!(!self.cancelled.load(Ordering::Relaxed), Cancelled);
        Ok(())
    }

    pub fn update(&self, report: Report) {
        *self.progress.lock().unwrap() = report;
    }
}

pub struct Job {
    tx: Sender<Request>,
    shared: Arc<Shared>,
    available_tracks: u8,
    can_pause: bool,
    handle: Option<JoinHandle<Result<Report>>>,
}

// Each worker drops its sender when it reaches the first frame or fails.
// A failed output therefore cannot strand the other members of the group.
pub struct StartGroup {
    tx: Sender<Sender<Instant>>,
    rx: Receiver<Sender<Instant>>,
}

impl Default for StartGroup {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx }
    }
}

impl StartGroup {
    pub fn prepare(&self, options: Options) -> Job {
        let open = desktop_source(&options, false);
        Job::spawn(options, open, Some(self.tx.clone()))
    }

    pub fn prepare_with_factory(
        &self,
        options: Options,
        open: impl FnOnce() -> Result<Box<dyn FrameSource>> + Send + 'static,
    ) -> Job {
        Job::spawn(
            options,
            move || open().map(Source::plain),
            Some(self.tx.clone()),
        )
    }

    #[cfg(windows)]
    pub fn prepare_hdr_with_factory(
        &self,
        options: Options,
        open: impl FnOnce() -> Result<Box<dyn crate::HdrFrameSource>> + Send + 'static,
    ) -> Job {
        Job::spawn(
            options,
            move || {
                Ok(Source::Hdr(
                    crate::hdr_video::Input::Scene(open()?),
                    InputSource::default(),
                ))
            },
            Some(self.tx.clone()),
        )
    }

    pub fn start<E>(self, mut check: impl FnMut() -> Result<(), E>) -> Result<Instant, E> {
        drop(self.tx);
        let mut ready = Vec::new();
        loop {
            check()?;
            match self.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(worker) => ready.push(worker),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let origin = Instant::now();
        for worker in ready {
            let _ = worker.send(origin);
        }
        Ok(origin)
    }
}

pub(super) enum Source {
    Rgba(Box<dyn FrameSource>, InputSource),
    #[cfg(windows)]
    Hdr(crate::hdr_video::Input, InputSource),
}

#[derive(Default)]
pub(super) struct InputSource {
    pub(super) review: bool,
    #[cfg(windows)]
    pub(super) cursor: Option<(ritsukage_input_core::Cursor, (i32, i32))>,
    #[cfg(target_os = "macos")]
    pub(super) desktop_size: Option<(u32, u32)>,
}

impl Source {
    fn plain(frames: Box<dyn FrameSource>) -> Self {
        Self::Rgba(frames, InputSource::default())
    }
}

fn desktop_source(
    options: &Options,
    review: bool,
) -> impl FnOnce() -> Result<Source> + Send + 'static {
    let target = desktop::Target {
        cursor: options.cursor,
        ..options.target
    };
    let fps = options.fps;
    #[cfg(target_os = "macos")]
    let track_mouse = options.record_input && options.show_clicks;
    #[cfg(windows)]
    let hdr = options.color != crate::ColorMode::Sdr;
    #[cfg(windows)]
    let sample_cursor = options.cursor
        && (review
            || (options.record_input && options.show_clicks && options.input_effects.smooth_track))
        && target.window.is_none()
        && target.control.is_none();
    move || {
        // Keep native cursor capture unless Windows can supply an editable
        // pointer or a smoothed track on a fixed desktop rectangle.
        #[cfg(windows)]
        let cursor = if sample_cursor {
            match ritsukage_input_core::Cursor::new() {
                Some(pointer) => Some((pointer, target.desktop_origin()?)),
                None => None,
            }
        } else {
            None
        };
        #[cfg(windows)]
        let target = desktop::Target {
            cursor: target.cursor && cursor.is_none(),
            ..target
        };
        let input = InputSource {
            review,
            #[cfg(windows)]
            cursor,
            #[cfg(target_os = "macos")]
            desktop_size: if track_mouse {
                let [_, _, width, height] = target.bounds()?;
                Some((width as u32, height as u32))
            } else {
                None
            },
        };
        #[cfg(windows)]
        if hdr {
            return Ok(Source::Hdr(crate::hdr_video::Input::Desktop(target), input));
        }
        let frames = Box::new(desktop::LiveSource::open(target, fps)?);
        Ok(Source::Rgba(frames, input))
    }
}

impl Job {
    pub fn start(options: Options) -> Self {
        let open = desktop_source(&options, false);
        Self::spawn(options, open, None)
    }

    pub fn start_for_review(options: Options) -> Self {
        let open = desktop_source(&options, true);
        Self::spawn(options, open, None)
    }

    pub fn take_review_input(&self) -> Option<crate::ReviewInput> {
        self.shared.review_input.lock().unwrap().take()
    }

    /// Construct the source on the recording thread. Desktop capture sessions
    /// can own native handles that cannot move between threads.
    pub fn start_with_factory(
        options: Options,
        open: impl FnOnce() -> Result<Box<dyn FrameSource>> + Send + 'static,
    ) -> Self {
        Self::spawn(options, move || open().map(Source::plain), None)
    }

    fn spawn(
        options: Options,
        open: impl FnOnce() -> Result<Source> + Send + 'static,
        ready: Option<Sender<Sender<Instant>>>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let available_tracks = if options.record_input {
            u8::from(options.show_keys) | (u8::from(options.show_clicks) << 1)
        } else {
            0
        };
        let shared = Arc::new(Shared {
            #[cfg(windows)]
            timer: timer::FrameTimer::new(),
            input_enabled: AtomicU8::new(available_tracks),
            ..Default::default()
        });
        let control = Control {
            rx,
            ready,
            shared: shared.clone(),
        };
        Self {
            tx,
            shared,
            available_tracks,
            can_pause: options.audio_inputs.is_empty(),
            handle: Some(thread::spawn(move || record(options, control, open))),
        }
    }

    pub fn can_pause(&self) -> bool {
        self.can_pause
    }

    pub fn send(&self, command: Command) {
        if command == Command::Cancel {
            self.shared.cancelled.store(true, Ordering::Relaxed);
        }
        let _ = self.tx.send(Request {
            command,
            at: Instant::now(),
        });
        #[cfg(windows)]
        if let Some(timer) = &self.shared.timer {
            timer.wake();
        }
    }

    /// Replace the entire annotation layer using straight-alpha RGBA pixels
    /// in source coordinates. Passing None removes the layer.
    pub fn set_annotation(&self, image: Option<image::RgbaImage>) {
        self.shared.annotation.replace(image);
    }

    /// Only tracks explicitly enabled at the start can be resumed.
    pub fn input_tracks(&self) -> [bool; 2] {
        [
            self.available_tracks & 1 != 0,
            self.available_tracks & 2 != 0,
        ]
    }

    pub fn set_input_tracks(&self, keyboard: bool, mouse: bool) {
        let enabled = u8::from(keyboard) | (u8::from(mouse) << 1);
        self.shared
            .input_enabled
            .store(enabled & self.available_tracks, Ordering::Relaxed);
    }

    pub fn set_camera(&self, options: &crate::camera::CameraOptions) {
        let mut camera = self.shared.camera.lock().unwrap();
        camera.pending = Some(options.clone());
        camera.error = None;
        self.shared.camera_pending.store(true, Ordering::Release);
    }

    pub fn take_camera_error(&self) -> Option<String> {
        self.shared.camera.lock().unwrap().error.take()
    }

    pub fn done(&self) -> bool {
        self.handle.as_ref().unwrap().is_finished()
    }

    pub fn progress(&self) -> Report {
        *self.shared.progress.lock().unwrap()
    }

    pub fn progress_reader(&self) -> impl Fn() -> Report + Send + Sync + 'static {
        let shared = self.shared.clone();
        move || *shared.progress.lock().unwrap()
    }

    pub fn wait(mut self) -> Result<Report> {
        self.handle
            .take()
            .unwrap()
            .join()
            .map_err(|_| anyhow::anyhow!(tr!(recording_thread_unexpected_exit)))?
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.send(Command::Cancel);
            let _ = handle.join();
        }
    }
}

pub(super) struct Control {
    rx: Receiver<Request>,
    ready: Option<Sender<Sender<Instant>>>,
    pub shared: Arc<Shared>,
}

impl Control {
    // Each segment ends at a pause or stop. If the source disappears, flush
    // the last accepted frame through the same path as an explicit stop.
    pub fn record_segments(
        &mut self,
        stats: &mut Report,
        mut segment: impl FnMut(&mut Self, &mut Report) -> Result<bool>,
    ) -> Result<()> {
        loop {
            self.shared.check_cancel()?;
            let stop = match segment(self, stats) {
                Ok(stop) => stop,
                Err(e) => {
                    let source = e.downcast_ref::<desktop::CaptureError>();
                    if stats.frames == 0
                        || !matches!(source, Some(desktop::CaptureError::SourceClosed))
                    {
                        return Err(e);
                    }
                    self.shared.check_cancel()?;
                    stats.source_lost = true;
                    true
                }
            };
            if stop || !self.resume(*stats)? {
                return Ok(());
            }
        }
    }

    pub fn start_time(&mut self) -> Result<Instant> {
        let Some(ready) = self.ready.take() else {
            return Ok(Instant::now());
        };
        let (start, wait) = mpsc::channel();
        ready.send(start).map_err(|_| Cancelled)?;
        drop(ready);
        loop {
            self.shared.check_cancel()?;
            match wait.recv_timeout(Duration::from_millis(20)) {
                Ok(origin) => return Ok(origin),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => bail!(Cancelled),
            }
        }
    }

    fn receive(&self, timeout: Duration) -> Result<Option<Request>> {
        self.shared.check_cancel()?;
        match self.rx.recv_timeout(timeout) {
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected)
            | Ok(Request {
                command: Command::Cancel,
                ..
            }) => bail!(Cancelled),
            Ok(req) => Ok(Some(req)),
        }
    }

    pub fn countdown(&self, mut remaining: Duration) -> Result<()> {
        while !remaining.is_zero() {
            let started = Instant::now();
            let Some(request) = self.receive(remaining)? else {
                break;
            };
            remaining = remaining.saturating_sub(request.at.saturating_duration_since(started));
            match request.command {
                Command::Resume => {}
                Command::Pause if self.resume(Report::default())? => {}
                _ => bail!(Cancelled),
            }
        }
        self.shared.check_cancel()
    }

    fn wait_for_frame(&self, clock: &Clock) -> Result<Option<Request>> {
        #[cfg(windows)]
        if let Some(timer) = &self.shared.timer {
            loop {
                // The channel owns requests and timestamps. A notification can
                // be coalesced or left over after resuming from a pause.
                if let Some(request) = self.receive(Duration::ZERO)? {
                    return Ok(Some(request));
                }
                let remaining = clock.wait_time();
                if remaining.is_zero() {
                    return Ok(None);
                }
                if !timer.wait(remaining) {
                    break;
                }
            }
        }
        self.receive(clock.wait_time())
    }

    pub fn tick(&self, clock: &mut Clock) -> Result<Tick> {
        loop {
            match self.wait_for_frame(clock)? {
                Some(Request {
                    command: Command::Resume,
                    ..
                }) => continue,
                Some(req) => return Ok(clock.tick(req.at, Some(req.command))),
                None => return Ok(clock.tick(Instant::now(), None)),
            }
        }
    }

    pub fn resume(&self, mut report: Report) -> Result<bool> {
        report.paused = true;
        self.shared.update(report);
        loop {
            match self.rx.recv().map(|req| req.command) {
                Ok(Command::Pause) => {}
                Ok(Command::Resume) => {
                    report.paused = false;
                    self.shared.update(report);
                    return Ok(true);
                }
                Ok(Command::Stop) => return Ok(false),
                _ => bail!(Cancelled),
            }
        }
    }
}
