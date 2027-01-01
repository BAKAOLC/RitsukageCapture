use super::*;

enum Stream {
    Hdr(desktop::HdrImageSource),
    Sdr(desktop::LiveSource),
}

struct Capture {
    target: Target,
    stream: Stream,
    opened: Instant,
}

impl Stream {
    fn read(&self, timeout: Duration, frame: &mut Option<LayerFrame>) -> Result<bool> {
        match self {
            Self::Hdr(source) => {
                let Some(snapshot) = source.next(timeout).map_err(fail)? else {
                    return Ok(false);
                };
                *frame = Some(LayerFrame::Display(snapshot));
            }
            Self::Sdr(source) => {
                let Some(next) = source.next(timeout).map_err(fail)? else {
                    return Ok(false);
                };
                if let Some(LayerFrame::Sdr(Picture::Raw { data, .. })) = frame.take() {
                    if let Some(bytes) = Arc::into_inner(data) {
                        source.recycle(bytes);
                    }
                }
                *frame = Some(LayerFrame::Sdr(Picture::Raw {
                    width: next.width,
                    height: next.height,
                    data: Arc::new(next.raw),
                }));
            }
        }
        Ok(true)
    }
}

pub(super) struct Display {
    preset: Preset,
    follow: bool,
    fps: u32,
    cursor: bool,
    current: Option<Capture>,
    next_check: Option<Instant>,
}

impl Display {
    pub(super) fn new(layer: &Layer, fps: u32, cursor: bool) -> Self {
        // Absolute screen areas are independent of any inherited window filter.
        let preset = match layer.area.as_ref() {
            Some(area) if area.kind == "screen" => Preset {
                area: Some(area.clone()),
                ..Default::default()
            },
            _ => Preset {
                process: layer.process.clone(),
                title: layer.title.clone(),
                source_window: layer.window,
                ..Default::default()
            },
        };
        Self {
            follow: layer.follow && (preset.process.is_some() || preset.title.is_some()),
            preset,
            fps,
            cursor,
            current: None,
            next_check: None,
        }
    }

    fn refresh(&mut self, frame: &mut Option<LayerFrame>) -> Result<()> {
        let target = match &self.current {
            Some(current) if !self.follow => current.target,
            _ => {
                let window = find_window(&self.preset)?;
                let mut target = region(&self.preset, window.as_ref())?;
                target.cursor = self.cursor;
                target
            }
        };
        // A window can move between HDR and SDR outputs without changing its handle.
        let hdr = target.supports_hdr().map_err(fail)?;
        if let Some(current) = &self.current {
            if current.target == target && matches!(current.stream, Stream::Hdr(_)) == hdr {
                return Ok(());
            }
        }
        self.current = None;
        let stream = if hdr {
            Stream::Hdr(desktop::HdrImageSource::open_with_fps(target, self.fps).map_err(fail)?)
        } else {
            Stream::Sdr(desktop::LiveSource::open(target, self.fps).map_err(fail)?)
        };
        self.current = Some(Capture {
            target,
            stream,
            opened: Instant::now(),
        });
        *frame = None;
        Ok(())
    }

    pub(super) fn read(
        &mut self,
        now: Instant,
        timeout: Duration,
        frame: &mut Option<LayerFrame>,
    ) -> Result<bool> {
        if self.next_check.is_none_or(|at| now >= at) {
            self.next_check = Some(now + Duration::from_millis(250));
            if let Err(error) = self.refresh(frame) {
                self.current = None;
                return Err(error);
            }
            if !self.follow && !self.preset.source_window {
                self.next_check = Some(now + Duration::from_secs(1));
            }
        }
        let Some(current) = &self.current else {
            return Err(fail(tr!(visual_source_unavailable)));
        };
        let timeout = if frame.is_some() {
            Duration::ZERO
        } else {
            timeout
        };
        let error = match current.stream.read(timeout, frame) {
            // A new session must eventually produce its first frame. A static
            // window can then legitimately remain unchanged indefinitely.
            Ok(false) if frame.is_none() && current.opened.elapsed() >= Duration::from_secs(3) => {
                fail(tr!(no_frame_received))
            }
            Ok(fresh) => return Ok(fresh),
            Err(error) => error,
        };
        self.current = None;
        self.next_check = Some(now + Duration::from_millis(250));
        Err(error)
    }
}
