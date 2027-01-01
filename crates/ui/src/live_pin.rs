//! A live pin follows the same client rectangle as its window moves.
use egui::{emath::RectTransform, pos2, vec2, Context, Rect, Ui, ViewportId};
use image::RgbaImage;
use ritsukage_desktop::{self as desktop, LiveSource, Target};
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq)]
struct Source {
    window: u32,
    pid: u32,
    region: [u32; 4],
    cursor: bool,
}

pub(crate) struct Request {
    source: Source,
    position: [i32; 2],
    title: String,
    preview: RgbaImage,
}

impl Request {
    pub(crate) fn new(
        window: Option<u32>,
        [x, y, w, h]: [i32; 4],
        cursor: bool,
        selected: Rect,
        image: &RgbaImage,
    ) -> Result<Self, String> {
        let center = [x + (w - 1) / 2, y + (h - 1) / 2];
        let info = desktop::selection_windows()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|source| {
                if source.minimized || source.pid == std::process::id() {
                    return false;
                }
                if let Some(id) = window {
                    return source.id == id;
                }
                (source.x..source.x + source.width as i32).contains(&center[0])
                    && (source.y..source.y + source.height as i32).contains(&center[1])
            })
            .ok_or(if window.is_some() {
                State::Closed.message()
            } else {
                State::Outside.message()
            })?;
        let origin = pos2(info.x as f32, info.y as f32);
        let bounds = Rect::from_min_size(origin, vec2(info.width as f32, info.height as f32));
        let area = Rect::from_min_size(pos2(x as f32, y as f32), vec2(w as f32, h as f32));
        let clip = area.intersect(bounds);
        if !clip.is_positive() {
            return Err(State::Outside.message().into());
        }
        let offset = clip.min - origin;
        let region = [
            offset.x as u32,
            offset.y as u32,
            clip.width() as u32,
            clip.height() as u32,
        ];
        let preview = RectTransform::from_to(area, selected)
            .transform_rect(clip)
            .round();
        if !preview.is_positive() {
            return Err(State::Outside.message().into());
        }
        let preview = image::imageops::crop_imm(
            image,
            preview.left() as u32,
            preview.top() as u32,
            preview.width() as u32,
            preview.height() as u32,
        )
        .to_image();
        let title = if info.title.is_empty() {
            tr!(window_pin).to_owned()
        } else {
            info.title
        };
        Ok(Self {
            source: Source {
                window: info.id,
                pid: info.pid,
                region,
                cursor,
            },
            position: [clip.left() as i32, clip.top() as i32],
            title,
            preview,
        })
    }

    pub(crate) fn position(&self) -> [i32; 2] {
        self.position
    }

    pub(crate) fn start(self, ctx: &Context) -> Result<(String, RgbaImage, LivePin), String> {
        // The selected pixels stay visible while the native stream starts.
        let stream = Worker::start(ctx, self.source)?;
        let live = LivePin {
            source: self.source,
            stream: Some(stream),
            state: State::Active,
            frozen: false,
            hidden: false,
        };
        Ok((self.title, self.preview, live))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Active,
    Minimized,
    Outside,
    Closed,
}
impl State {
    fn message(self) -> &'static str {
        match self {
            Self::Active => "",
            Self::Minimized => tr!(pin_source_window_minimized),
            Self::Outside => tr!(pin_area_outside_source_window),
            Self::Closed => tr!(pin_source_window_closed),
        }
    }
}

impl Source {
    #[cfg(windows)]
    fn window_size(self) -> Result<[u32; 2], State> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        };
        let hwnd = self.window as usize as _;
        let mut pid = 0;
        unsafe {
            if GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid != self.pid {
                return Err(State::Closed);
            }
            if IsIconic(hwnd) != 0 || IsWindowVisible(hwnd) == 0 {
                return Err(State::Minimized);
            }
        }
        let target = Target {
            window: Some(self.window),
            ..Default::default()
        };
        let [_, _, width, height] = target.bounds().map_err(|_| State::Outside)?;
        Ok([width as u32, height as u32])
    }

    #[cfg(not(windows))]
    fn window_size(self) -> Result<[u32; 2], State> {
        let info = desktop::window_details()
            .map_err(|_| State::Outside)?
            .into_iter()
            .find(|w| w.id == self.window && w.pid == self.pid)
            .ok_or(State::Closed)?;
        if info.minimized {
            Err(State::Minimized)
        } else {
            Ok([info.width, info.height])
        }
    }

    fn target(self) -> Result<Target, State> {
        let [width, height] = self.window_size()?;
        let [x, y, w, h] = self.region;
        if x >= width || y >= height {
            return Err(State::Outside);
        }
        Ok(Target {
            window: Some(self.window),
            region: Some([x, y, w.min(width - x), h.min(height - y)]),
            cursor: self.cursor,
            ..Default::default()
        })
    }
}

enum Update {
    Frame(RgbaImage),
    Status(State),
    Failed(String),
}

struct Worker {
    events: Receiver<Update>,
    buffers: SyncSender<Vec<u8>>,
}

impl Worker {
    fn start(ctx: &Context, source: Source) -> Result<Self, String> {
        // A single queued frame puts back pressure on the native reader. Dropping
        // both channels stops the worker on hide, conversion or close.
        let (tx, events) = mpsc::sync_channel(1);
        let (buffers, rx) = mpsc::sync_channel(2);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("window-pin".into())
            .spawn(move || {
                let publish = |update| {
                    if tx.send(update).is_err() {
                        return false;
                    }
                    ctx.request_repaint_of(ViewportId::ROOT);
                    true
                };
                let mut state = State::Active;
                let mut reconnections = 0;
                'capture: loop {
                    let target = match source.target() {
                        Ok(current) => current,
                        Err(next) => {
                            if next != state && !publish(Update::Status(next)) {
                                break;
                            }
                            state = next;
                            if next == State::Closed
                                || matches!(
                                    rx.recv_timeout(Duration::from_secs(1)),
                                    Err(mpsc::RecvTimeoutError::Disconnected)
                                )
                            {
                                break;
                            }
                            continue;
                        }
                    };
                    let stream = match LiveSource::open(target, 60) {
                        Ok(stream) => stream,
                        Err(e) => {
                            if source.target().is_err() {
                                continue;
                            }
                            publish(Update::Failed(e.to_string()));
                            break;
                        }
                    };
                    let mut next_check = Instant::now() + Duration::from_millis(250);
                    loop {
                        loop {
                            match rx.try_recv() {
                                Ok(bytes) => stream.recycle(bytes),
                                Err(mpsc::TryRecvError::Disconnected) => break 'capture,
                                Err(mpsc::TryRecvError::Empty) => break,
                            }
                        }
                        let now = Instant::now();
                        if now >= next_check {
                            if source.target() != Ok(target) {
                                continue 'capture;
                            }
                            next_check =
                                now + Duration::from_millis(if cfg!(windows) { 250 } else { 750 });
                        }
                        match stream.next(Duration::from_millis(60)) {
                            Ok(Some(frame)) => {
                                let image =
                                    RgbaImage::from_raw(frame.width, frame.height, frame.raw)
                                        .expect("LiveSource returns RGBA frames");
                                if !publish(Update::Frame(image)) {
                                    break 'capture;
                                }
                                state = State::Active;
                                reconnections = 0;
                            }
                            Ok(None) => {}
                            Err(e) => {
                                if source.target() != Ok(target) {
                                    continue 'capture;
                                }
                                if reconnections > 0 {
                                    publish(Update::Failed(e.to_string()));
                                    break 'capture;
                                }
                                reconnections += 1;
                                continue 'capture;
                            }
                        }
                        // X11 is a pull backend. Desktop capture sessions on other
                        // platforms may also have a fresh frame ready immediately.
                        let wait =
                            Duration::from_nanos(1_000_000_000 / 60).saturating_sub(now.elapsed());
                        if !wait.is_zero() {
                            std::thread::sleep(wait);
                        }
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { events, buffers })
    }
}

pub(crate) struct LivePin {
    source: Source,
    stream: Option<Worker>,
    state: State,
    frozen: bool,
    hidden: bool,
}

impl LivePin {
    pub(crate) fn matches(&self, request: &Request) -> bool {
        self.state != State::Closed && self.source == request.source
    }

    pub(crate) fn pause(&mut self, hidden: bool) {
        self.hidden = hidden;
        if hidden {
            self.stream = None;
        }
    }

    pub(crate) fn frozen(&self) -> bool {
        self.frozen || self.state == State::Closed
    }

    pub(crate) fn status(&self) -> Option<&'static str> {
        (!self.frozen && self.state != State::Active).then(|| self.state.message())
    }

    pub(crate) fn menu(&mut self, ui: &mut Ui) -> bool {
        if self.state != State::Closed {
            let label = if self.frozen {
                tr!(resume_updates)
            } else {
                tr!(pause_updates)
            };
            if ui.button(label).clicked() {
                self.frozen = !self.frozen;
                if self.frozen {
                    self.stream = None;
                }
                ui.ctx().request_repaint_of(ViewportId::ROOT);
                ui.close();
            }
        }
        let convert = ui.button(tr!(convert_to_image)).clicked();
        if convert {
            ui.close();
        }
        ui.separator();
        convert
    }

    pub(crate) fn recycle(&self, bytes: Vec<u8>) {
        if let Some(stream) = &self.stream {
            let _ = stream.buffers.try_send(bytes);
        }
    }

    pub(crate) fn poll(&mut self, ctx: &Context) -> Result<Option<RgbaImage>, String> {
        if self.hidden || self.frozen() {
            return Ok(None);
        }
        if self.stream.is_none() {
            self.stream = Some(Worker::start(ctx, self.source)?);
        }
        let event = self.stream.as_ref().unwrap().events.try_recv();
        match event {
            Ok(Update::Frame(image)) => {
                self.state = State::Active;
                Ok(Some(image))
            }
            Ok(Update::Status(state)) => {
                self.state = state;
                if state == State::Closed {
                    self.stream = None;
                }
                Ok(None)
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            failed => {
                self.stream = None;
                self.frozen = true;
                Err(match failed {
                    Ok(Update::Failed(message)) => message,
                    _ => tr!(window_pin_stopped).into(),
                })
            }
        }
    }
}
