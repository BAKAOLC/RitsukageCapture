use super::{backend, overlay, CameraOptions, CameraSlot, Latest, Source, StreamOwner};
use anyhow::Result;
use std::{
    sync::{mpsc, Arc, Weak},
    time::{Duration, Instant},
};

pub(super) struct Device {
    id: String,
    latest: Arc<Latest>,
    opened: Instant,
    _lifetime: mpsc::Sender<()>,
}

impl Device {
    fn open(id: &str) -> Result<Arc<Self>> {
        let (lifetime, closed) = mpsc::channel();
        let device = Arc::new(Self {
            id: id.into(),
            latest: Arc::default(),
            opened: Instant::now(),
            _lifetime: lifetime,
        });
        let id = device.id.clone();
        let latest = device.latest.clone();
        std::thread::Builder::new()
            .name("camera-preview".into())
            .spawn(move || match backend::Stream::open(&id, latest.clone()) {
                Ok(_stream) => {
                    let _ = closed.recv();
                }
                Err(e) => latest.fail(e),
            })?;
        Ok(device)
    }
}

/// Lives only in the originating toolbar and the recording it starts.
#[derive(Default)]
pub struct Preview([Option<Arc<Device>>; 2]);

/// Copies of recording settings must never keep an unused camera open.
#[derive(Clone, Debug, Default)]
pub struct PreviewLink([Weak<Device>; 2]);

impl PartialEq for PreviewLink {
    fn eq(&self, other: &Self) -> bool {
        self.0.iter().zip(&other.0).all(|(a, b)| a.ptr_eq(b))
    }
}

impl Eq for PreviewLink {}

#[derive(Default)]
pub struct PreviewFrame {
    pub bounds: [u32; 4],
    pub rgba: Vec<u8>,
    rendered: Option<(Instant, CameraSlot)>,
}

impl Preview {
    pub fn configure(&mut self, options: &CameraOptions) -> Result<()> {
        options.validate()?;
        let mut next = Self::default();
        if options.enabled {
            for (index, slot) in options.slots.iter().enumerate() {
                let Some(id) = slot.device_id.as_deref() else {
                    continue;
                };
                let device = self.0.iter().flatten().find(|d| d.id == id);
                next.0[index] = Some(match device {
                    Some(device) => device.clone(),
                    None => Device::open(id)?,
                });
            }
        }
        *self = next;
        Ok(())
    }

    pub fn link(&self) -> PreviewLink {
        PreviewLink(
            self.0
                .each_ref()
                .map(|d| d.as_ref().map(Arc::downgrade).unwrap_or_default()),
        )
    }
}

impl PreviewLink {
    pub(super) fn source(&self, slot: &CameraSlot, index: usize) -> Option<Source> {
        let device = self.0[index].upgrade()?;
        if Some(&device.id) != slot.device_id.as_ref() {
            return None;
        }
        Some(Source {
            _stream: StreamOwner::Preview {
                _device: device.clone(),
            },
            opened: device.opened,
            latest: device.latest.clone(),
            slot: slot.clone(),
            index,
        })
    }
}

impl Preview {
    /// Preview reads never consume the encoder's pending update.
    pub fn render(
        &self,
        index: usize,
        slot: &CameraSlot,
        size: [u32; 2],
        output: &mut PreviewFrame,
    ) -> Result<bool> {
        let Some(device) = &self.0[index] else {
            return Ok(false);
        };
        let (frame, stamp) = {
            let state = device.latest.state.lock().unwrap();
            if state.updated.is_none()
                && state.failure.is_none()
                && device.opened.elapsed() < Duration::from_secs(8)
            {
                return Ok(false);
            }
            state.check()?;
            (state.next.clone(), state.updated.unwrap())
        };
        let dual = self.0.iter().all(Option::is_some);
        let mut layout = overlay::layout(size[0], size[1], &frame, slot, index, dual);
        let same_size = output.bounds[2..] == layout.bounds[2..];
        output.bounds = layout.bounds;
        if same_size
            && output
                .rendered
                .as_ref()
                .is_some_and(|(t, s)| *t == stamp && s == slot)
        {
            return Ok(false);
        }
        let [_, _, w, h] = layout.bounds;
        layout.bounds = [0, 0, w, h];
        output.rgba.clear();
        output.rgba.resize(w as usize * h as usize * 4, 0);
        overlay::render(&mut output.rgba, w, &frame, slot, layout);
        output.rendered = Some((stamp, slot.clone()));
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CameraShape, Session};

    #[test]
    fn preview_and_recording_share_frames_and_release_the_device() -> Result<()> {
        let (lifetime, closed) = mpsc::channel();
        let device = Arc::new(Device {
            id: "grid".into(),
            latest: Arc::default(),
            opened: Instant::now(),
            _lifetime: lifetime,
        });
        let slot = CameraSlot {
            device_id: Some(device.id.clone()),
            shape: CameraShape::Circle,
            size: 5,
            position: Some([3, 1]),
            pan: [1, 0],
            border_width: 1,
            ..Default::default()
        };
        let pixels: Vec<_> = (0..45).flat_map(|i| [i, 0, 0, 255]).collect();
        device.latest.publish(&pixels, 9, 5, 36)?;
        let preview = Preview([Some(device), None]);
        let link = preview.link();
        let session = Session {
            sources: vec![link.source(&slot, 0).unwrap()],
        };
        let mut frame = PreviewFrame::default();
        assert!(preview.render(0, &slot, [12, 10], &mut frame)?);
        assert!(!preview.render(0, &slot, [12, 10], &mut frame)?);
        assert_eq!(frame.bounds, [3, 1, 7, 7]);
        assert!(session.needs_render());
        let mut output = vec![0; 12 * 10 * 4];
        session.composite(&mut output, 12, 10)?;
        for (i, row) in frame.rgba.chunks_exact(7 * 4).enumerate() {
            let start = ((i + 1) * 12 + 3) * 4;
            assert_eq!(row, &output[start..start + row.len()]);
        }
        drop(preview);
        assert!(matches!(closed.try_recv(), Err(mpsc::TryRecvError::Empty)));
        drop(session);
        assert!(matches!(
            closed.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        assert!(link.source(&slot, 0).is_none());
        Ok(())
    }
}
