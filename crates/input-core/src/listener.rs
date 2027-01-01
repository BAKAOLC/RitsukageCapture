use super::{InputError, InputEvent, InputEventKind, InputRecorder};
use ritsukage_locale::tr;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    mpsc::{self, Receiver, SyncSender},
    Arc,
};
use std::thread::{self, JoinHandle};

#[cfg(target_os = "linux")]
#[path = "listener/x11.rs"]
mod native;
#[cfg(target_os = "macos")]
#[path = "listener/macos.rs"]
mod native;
#[cfg(windows)]
use super::windows_listener as native;
#[cfg(windows)]
use native::Stop;
#[cfg(any(target_os = "linux", target_os = "macos", test))]
mod shortcuts;

const CLICKS: u8 = 1;
const KEYS: u8 = 2;

fn tracks(clicks: bool, keys: bool) -> u8 {
    (u8::from(clicks) * CLICKS) | (u8::from(keys) * KEYS)
}

fn track(event: &InputEvent) -> u8 {
    match event.kind {
        InputEventKind::KeyDown | InputEventKind::KeyUp => KEYS,
        _ => CLICKS,
    }
}

pub(super) struct Output {
    allowed: u8,
    enabled: Arc<AtomicU8>,
    queue: SyncSender<InputEvent>,
}

impl Output {
    pub(super) fn wants_clicks(&self) -> bool {
        self.allowed & CLICKS != 0
    }
    #[cfg(not(target_os = "macos"))]
    pub(super) fn wants_keys(&self) -> bool {
        self.allowed & KEYS != 0
    }
    pub(super) fn keys(&self) -> bool {
        self.enabled.load(Ordering::Relaxed) & KEYS != 0
    }
    pub(super) fn clicks(&self) -> bool {
        self.enabled.load(Ordering::Relaxed) & CLICKS != 0
    }
    pub(super) fn send(&self, event: InputEvent) {
        if self.enabled.load(Ordering::Relaxed) & track(&event) != 0 {
            let _ = self.queue.try_send(event);
        }
    }

    #[cfg(not(windows))]
    fn mouse(&self, x: f32, y: f32, code: u32) {
        self.send(InputEvent {
            kind: if code >= 8 {
                InputEventKind::MouseWheel
            } else {
                InputEventKind::MouseButtonDown
            },
            x,
            y,
            key_code: Some(code),
            timestamp_ns: super::monotonic_timestamp_ns(),
        });
    }
}

/// Each recording owns its worker. A live toggle can only narrow the set of
/// effects explicitly enabled at startup. No input data is written to disk.
#[derive(Debug)]
pub struct InputListener {
    events: Receiver<InputEvent>,
    allowed: u8,
    enabled: Arc<AtomicU8>,
    stop: Stop,
    worker: Option<JoinHandle<()>>,
}

impl InputListener {
    pub fn start(clicks: bool, keys: bool) -> Result<Self, InputError> {
        let listener = Self::prepare(clicks, keys)?;
        listener.set_enabled(clicks, keys);
        Ok(listener)
    }

    /// Open the native service without accepting events during device setup
    /// or a recording group's wait for its shared start time.
    pub fn prepare(clicks: bool, keys: bool) -> Result<Self, InputError> {
        let allowed = tracks(clicks, keys);
        if allowed == 0 {
            return Err(InputError::Unavailable(
                tr!(input_feedback_effect_required).into(),
            ));
        }
        let (queue, events) = mpsc::sync_channel(32);
        let enabled = Arc::new(AtomicU8::new(0));
        let output = Output {
            allowed,
            enabled: enabled.clone(),
            queue,
        };
        let (ready_tx, ready_rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("RitsukageCapture input feedback".into())
            .spawn(move || native::worker(output, ready_tx))
            .map_err(|error| InputError::Unavailable(error.to_string()))?;
        let stop = ready_rx
            .recv()
            .map_err(|_| InputError::Unavailable(tr!(input_listener_start_failed).into()))??;
        Ok(Self {
            events,
            allowed,
            enabled,
            stop,
            worker: Some(worker),
        })
    }

    pub fn set_enabled(&self, clicks: bool, keys: bool) {
        self.enabled
            .store(self.allowed & tracks(clicks, keys), Ordering::Relaxed);
    }

    pub fn try_recv(&self) -> Option<InputEvent> {
        let enabled = self.enabled.load(Ordering::Relaxed);
        self.events.try_iter().find(|e| enabled & track(e) != 0)
    }

    pub fn drain(&self, recorder: &mut InputRecorder) -> Result<usize, InputError> {
        let mut count = 0;
        while let Some(event) = self.try_recv() {
            recorder.push(event)?;
            count += 1;
        }
        Ok(count)
    }
}

impl Drop for InputListener {
    fn drop(&mut self) {
        self.set_enabled(false, false);
        self.stop.stop();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(not(windows))]
#[derive(Debug)]
struct Stop(mpsc::Sender<()>);

#[cfg(not(windows))]
impl Stop {
    fn stop(&self) {
        let _ = self.0.send(());
    }
}
