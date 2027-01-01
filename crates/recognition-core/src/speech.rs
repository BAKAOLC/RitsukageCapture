//! One local synthesizer per open tool. Voice discovery and playback stay on
//! the same worker so native handles never cross thread or apartment boundaries.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender, TryRecvError},
    Arc,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use self::windows::Engine;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::Engine;
#[cfg(all(unix, not(target_os = "macos")))]
mod linux;
#[cfg(all(unix, not(target_os = "macos")))]
use linux::Engine;

struct Request {
    text: Arc<str>,
    voice: usize,
    cancel: Arc<AtomicBool>,
    finished: Sender<bool>,
}

struct Playback {
    text: Arc<str>,
    cancel: Arc<AtomicBool>,
    finished: Receiver<bool>,
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

pub struct SpeechSession {
    commands: Sender<Request>,
    ready: Receiver<Vec<String>>,
    languages: Option<Vec<String>>,
    active: Option<Playback>,
}

fn voice(languages: &[String], tag: &str) -> Option<usize> {
    let tag = tag.trim();
    if tag.is_empty() || tag.eq_ignore_ascii_case("auto") {
        return (!languages.is_empty()).then_some(0);
    }
    let normalized = tag.replace('_', "-");
    let tag = if normalized.eq_ignore_ascii_case("zh-Hans") {
        "zh-CN"
    } else if normalized.eq_ignore_ascii_case("zh-Hant") {
        "zh-TW"
    } else {
        &normalized
    };
    let neutral = tag.split('-').next()?;
    languages
        .iter()
        .position(|v| v.eq_ignore_ascii_case(tag))
        .or_else(|| {
            languages.iter().position(|v| {
                v.split('-')
                    .next()
                    .is_some_and(|lang| lang.eq_ignore_ascii_case(neutral))
            })
        })
}

impl Default for SpeechSession {
    fn default() -> Self {
        let (commands, requests) = mpsc::channel::<Request>();
        let (discovered, ready) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("speech".into())
            .spawn(move || {
                let Some(mut engine) = Engine::open() else {
                    return;
                };
                if discovered.send(engine.languages()).is_err() {
                    return;
                }
                for task in requests {
                    if !task.cancel.load(Ordering::Acquire) {
                        let ok = engine.play(task.voice, &task.text, &task.cancel);
                        let _ = task.finished.send(ok);
                    }
                }
            });
        Self {
            commands,
            ready,
            languages: None,
            active: None,
        }
    }
}

impl SpeechSession {
    pub fn checking(&self) -> bool {
        self.languages.is_none()
    }

    pub fn supports(&self, language: &str) -> bool {
        self.languages
            .as_ref()
            .and_then(|tags| voice(tags, language))
            .is_some()
    }

    pub fn speaking(&self) -> Option<&str> {
        self.active.as_ref().map(|p| p.text.as_ref())
    }

    pub fn stop(&mut self) {
        self.active = None;
    }

    /// No audio is requested until the user explicitly activates Read Aloud.
    pub fn speak(&mut self, text: &str, language: &str) -> bool {
        let Some(voice) = self.languages.as_ref().and_then(|v| voice(v, language)) else {
            return false;
        };
        self.stop();
        let text: Arc<str> = text.into();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, finished) = mpsc::channel();
        if self
            .commands
            .send(Request {
                voice,
                text: text.clone(),
                cancel: cancel.clone(),
                finished: tx,
            })
            .is_err()
        {
            return false;
        }
        self.active = Some(Playback {
            text,
            cancel,
            finished,
        });
        true
    }

    /// Returns the outcome of a completed request once, without blocking.
    pub fn poll(&mut self) -> Option<bool> {
        if self.checking() {
            match self.ready.try_recv() {
                Ok(tags) => self.languages = Some(tags),
                Err(TryRecvError::Disconnected) => self.languages = Some(Vec::new()),
                Err(TryRecvError::Empty) => return None,
            }
        }
        let result = match self.active.as_ref()?.finished.try_recv() {
            Ok(ok) => ok,
            Err(TryRecvError::Disconnected) => false,
            Err(TryRecvError::Empty) => return None,
        };
        self.active = None;
        Some(result)
    }
}
