//! Live picture-in-picture sources. Devices are only opened for enabled slots.
use ritsukage_locale::tr;

mod overlay;
mod preview;
pub use preview::{Preview, PreviewFrame, PreviewLink};

#[cfg(windows)]
#[path = "windows.rs"]
mod backend;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod backend;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod backend;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraDevice {
    pub id: String,
    pub name: String,
}

pub fn list_devices() -> Result<Vec<CameraDevice>> {
    backend::list_devices()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CameraShape {
    #[default]
    Rectangle,
    Circle,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraSlot {
    pub device_id: Option<String>,
    pub shape: CameraShape,
    /// Height in output pixels before rotation, excluding the border.
    pub size: u32,
    pub mirrored: bool,
    /// Clockwise degrees, in multiples of 90.
    pub rotation: u16,
    pub border_width: u32,
    pub border_color: [u8; 3],
    /// Top-left of the outside border. Automatic positions use opposite corners.
    pub position: Option<[u32; 2]>,
    /// Offset of the visible crop in output pixels.
    pub pan: [i32; 2],
}

impl Default for CameraSlot {
    fn default() -> Self {
        Self {
            device_id: None,
            shape: CameraShape::Rectangle,
            size: 300,
            mirrored: false,
            rotation: 0,
            border_width: 2,
            border_color: [255; 3],
            position: None,
            pan: [0; 2],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraOptions {
    pub enabled: bool,
    pub slots: [CameraSlot; 2],
    #[serde(skip)]
    pub preview: PreviewLink,
}

impl CameraOptions {
    pub fn validate(&self) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let [a, b] = &self.slots;
        ensure!(
            a.device_id.is_some() || b.device_id.is_some(),
            tr!(select_a_camera)
        );
        ensure!(
            a.device_id != b.device_id,
            tr!(camera_views_require_distinct_devices)
        );
        for slot in &self.slots {
            if let Some(id) = &slot.device_id {
                ensure!(!id.is_empty(), tr!(select_a_camera));
                ensure!(
                    matches!(slot.rotation, 0 | 90 | 180 | 270),
                    tr!(camera_invalid_rotation)
                );
                ensure!(
                    (1..=480).contains(&slot.size),
                    tr!(camera_size_out_of_range)
                );
                ensure!(
                    slot.border_width <= 10,
                    tr!(camera_border_width_out_of_range)
                );
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Frame {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

#[derive(Default)]
struct State {
    next: Arc<Frame>,
    spare: Arc<Frame>,
    pending: bool,
    updated: Option<Instant>,
    failure: Option<String>,
}

impl State {
    fn has_stalled(&self) -> bool {
        self.updated
            .is_some_and(|time| time.elapsed() >= Duration::from_secs(5))
    }

    fn check(&self) -> Result<()> {
        if let Some(message) = &self.failure {
            bail!(tr!(camera_capture_failed, message));
        }
        ensure!(self.updated.is_some(), tr!(camera_start_timeout));
        ensure!(!self.has_stalled(), tr!(camera_frames_stopped));
        Ok(())
    }
}

/// A preview and an encoder can briefly hold the same camera frame. Recycle
/// the previous allocation as soon as both readers have released it.
#[derive(Default)]
struct Latest {
    state: Mutex<State>,
    ready: Condvar,
}

impl Latest {
    fn publish(&self, pixels: &[u8], width: u32, height: u32, stride: i32) -> Result<()> {
        let row = width as usize * 4;
        let pitch = stride.unsigned_abs() as usize;
        ensure!(
            width > 0
                && height > 0
                && pitch >= row
                && pixels.len() >= pitch * (height as usize - 1) + row,
            tr!(camera_invalid_frame_layout)
        );
        let mut state = self.state.lock().unwrap();
        let State { next, spare, .. } = &mut *state;
        std::mem::swap(next, spare);
        if Arc::strong_count(next) != 1 {
            *next = Arc::default();
        }
        let frame = Arc::get_mut(next).unwrap();
        frame.width = width;
        frame.height = height;
        frame.bgra.resize(row * height as usize, 0);
        if stride > 0 && pitch == row {
            frame.bgra.copy_from_slice(&pixels[..row * height as usize]);
        } else {
            for (y, dest) in frame.bgra.chunks_exact_mut(row).enumerate() {
                let src_y = if stride < 0 {
                    height as usize - 1 - y
                } else {
                    y
                };
                dest.copy_from_slice(&pixels[src_y * pitch..][..row]);
            }
        }
        state.pending = true;
        if state.updated.replace(Instant::now()).is_none() {
            self.ready.notify_one();
        }
        Ok(())
    }

    fn fail(&self, error: impl ToString) {
        self.state.lock().unwrap().failure = Some(error.to_string());
        self.ready.notify_one();
    }

    fn wait_for_frame(&self) -> Result<()> {
        let (state, _) = self
            .ready
            .wait_timeout_while(self.state.lock().unwrap(), Duration::from_secs(8), |s| {
                s.updated.is_none() && s.failure.is_none()
            })
            .unwrap();
        state.check()
    }

    fn needs_render(&self, opened: Instant) -> bool {
        let state = self.state.lock().unwrap();
        state.pending
            || state.failure.is_some()
            || state.has_stalled()
            || state.updated.is_none() && opened.elapsed() >= Duration::from_secs(8)
    }

    fn read(&self, opened: Instant) -> Result<Option<Arc<Frame>>> {
        let mut state = self.state.lock().unwrap();
        if state.updated.is_none()
            && state.failure.is_none()
            && opened.elapsed() < Duration::from_secs(8)
        {
            return Ok(None);
        }
        state.check()?;
        state.pending = false;
        Ok(Some(state.next.clone()))
    }
}

// The native handles stay on their owning thread. A camera added during a
// recording must not block frame submission while the device warms up.
enum StreamOwner {
    Preview {
        _device: Arc<preview::Device>,
    },
    Initial {
        _stream: backend::Stream,
    },
    Added {
        stop: std::sync::mpsc::Sender<()>,
        worker: Option<std::thread::JoinHandle<()>>,
    },
}

impl Drop for StreamOwner {
    fn drop(&mut self) {
        if let Self::Added { stop, worker } = self {
            let _ = stop.send(());
            if let Some(worker) = worker.take() {
                let _ = worker.join();
            }
        }
    }
}

struct Source {
    _stream: StreamOwner,
    opened: Instant,
    latest: Arc<Latest>,
    slot: CameraSlot,
    index: usize,
}

impl Source {
    fn needs_render(&self) -> bool {
        self.latest.needs_render(self.opened)
    }
}

pub struct Session {
    sources: Vec<Source>,
}

impl Session {
    /// Wait for the first frame before the recording clock starts.
    pub fn open(options: &CameraOptions) -> Result<Option<Self>> {
        if !options.enabled {
            return Ok(None);
        }
        options.validate()?;
        let mut sources = Vec::new();
        for (index, slot) in options.slots.iter().enumerate() {
            let Some(id) = &slot.device_id else { continue };
            if let Some(source) = options.preview.source(slot, index) {
                sources.push(source);
                continue;
            }
            let latest = Arc::new(Latest::default());
            let stream = backend::Stream::open(id, latest.clone())
                .with_context(|| tr!(camera_open_failed, index + 1))?;
            sources.push(Source {
                _stream: StreamOwner::Initial { _stream: stream },
                opened: Instant::now(),
                latest,
                slot: slot.clone(),
                index,
            });
        }
        for source in &sources {
            source.latest.wait_for_frame()?;
        }
        Ok(Some(Self { sources }))
    }

    /// Reuse open devices for moves, mirror, crop, border, and size changes.
    pub fn reconfigure(session: &mut Option<Self>, options: &CameraOptions) -> Result<()> {
        options.validate()?;
        if !options.enabled {
            *session = None;
            return Ok(());
        }
        let mut sources = Vec::with_capacity(2);
        for (index, slot) in options.slots.iter().enumerate() {
            let Some(id) = slot.device_id.as_ref() else {
                continue;
            };
            if let Some(existing) = session.as_mut() {
                if let Some(i) = existing
                    .sources
                    .iter()
                    .position(|s| s.slot.device_id.as_ref() == Some(id))
                {
                    let mut source = existing.sources.swap_remove(i);
                    source.slot = slot.clone();
                    source.index = index;
                    sources.push(source);
                    continue;
                }
            }
            if let Some(source) = options.preview.source(slot, index) {
                sources.push(source);
                continue;
            }
            let latest = Arc::new(Latest::default());
            let sink = latest.clone();
            let id = id.clone();
            let (stop, closed) = std::sync::mpsc::channel();
            let worker = std::thread::Builder::new()
                .name("camera-switch".into())
                .spawn(move || match backend::Stream::open(&id, sink.clone()) {
                    Ok(_stream) => {
                        let _ = closed.recv();
                    }
                    Err(e) => sink.fail(e),
                })?;
            sources.push(Source {
                _stream: StreamOwner::Added {
                    stop,
                    worker: Some(worker),
                },
                opened: Instant::now(),
                latest,
                slot: slot.clone(),
                index,
            });
        }
        *session = Some(Self { sources });
        Ok(())
    }

    /// If all other layers are unchanged, reuse the last output until a frame
    /// or an error arrives. Only compositing consumes the pending frames.
    pub fn needs_render(&self) -> bool {
        self.sources.iter().any(Source::needs_render)
    }

    pub fn composite(&self, rgba: &mut [u8], width: u32, height: u32) -> Result<()> {
        let pixels = u64::from(width) * u64::from(height);
        ensure!(
            pixels > 0 && pixels.checked_mul(4) == Some(rgba.len() as u64),
            tr!(pip_invalid_output_dimensions)
        );
        for source in &self.sources {
            let Some(frame) = source.latest.read(source.opened)? else {
                continue;
            };
            overlay::draw(
                rgba,
                width,
                height,
                &frame,
                &source.slot,
                source.index,
                self.sources.len() > 1,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_and_invalid_settings_never_open_hardware() {
        let mut options = CameraOptions::default();
        options.slots[0].device_id = Some("one".into());
        assert!(Session::open(&options).unwrap().is_none());
        options.enabled = true;
        options.slots[1].device_id = Some("one".into());
        assert!(options.validate().is_err());
        options.slots[1].device_id = Some("two".into());
        assert!(options.validate().is_ok());
    }

    #[test]
    fn latest_frame_wins_and_bottom_up_padded_rows_are_normalized() {
        let latest = Latest::default();
        latest.publish(&[0; 4], 1, 1, 4).unwrap();
        latest
            .publish(&[4, 5, 6, 7, 0, 0, 0, 0, 1, 2, 3, 4], 1, 2, -8)
            .unwrap();
        let opened = Instant::now();
        latest.wait_for_frame().unwrap();
        assert!(latest.needs_render(opened));
        let frame = latest.read(opened).unwrap().unwrap();
        assert!(!latest.needs_render(opened));
        assert!(Arc::ptr_eq(&frame, &latest.read(opened).unwrap().unwrap()));
        assert_eq!(frame.bgra, [1, 2, 3, 4, 4, 5, 6, 7]);
        latest.fail("断开");
        assert!(latest.needs_render(opened));
        assert!(latest.read(opened).is_err());
    }
}
