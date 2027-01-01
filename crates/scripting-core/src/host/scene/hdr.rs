//! Linear-light composition is isolated from the regular byte-oriented path.
use super::*;
use half::f16;
use ritsukage_recording::HdrFrameSource;
use ritsukage_review::Reader;

#[path = "display.rs"]
mod display;
#[path = "effects.rs"]
mod effects;
#[path = "pixels.rs"]
mod pixels;
#[path = "stills.rs"]
mod stills;
use pixels::linear_sdr;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[derive(Clone)]
enum LayerFrame {
    Sdr(Picture),
    Display(desktop::HdrSnapshot),
    Half {
        width: u32,
        height: u32,
        rgba: Arc<Vec<u16>>,
    },
}

enum Feed {
    Sdr(Input),
    Still(LayerFrame),
    Movie(Box<Reader>),
    Desktop(display::Display),
}

#[derive(Default)]
struct Cache {
    stills: HashMap<PathBuf, LayerFrame>,
    media: HashMap<PathBuf, Arc<Media>>,
}
impl Cache {
    fn file(&mut self, path: &Path, ffmpeg: bool) -> Result<Option<Feed>> {
        if let Some(image) = self.stills.get(path) {
            return Ok(Some(Feed::Still(image.clone())));
        }
        if let Some(media) = self.media.get(path) {
            return Ok(Some(Feed::Sdr(Input::Media(media.clone()))));
        }
        let ext = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        if matches!(ext.as_str(), "png" | "apng" | "exr") {
            if let Some((width, height, rgba)) = stills::open(path).map_err(fail)? {
                let image = LayerFrame::Half {
                    width,
                    height,
                    rgba: Arc::new(rgba),
                };
                self.stills.insert(path.to_owned(), image.clone());
                return Ok(Some(Feed::Still(image)));
            }
        }
        if ffmpeg
            || matches!(
                ext.as_str(),
                "png" | "apng" | "mp4" | "m4v" | "mov" | "mkv" | "webm" | "wmv" | "avi"
            )
        {
            if let Ok(reader) = Reader::open(path) {
                if reader.is_hdr() || !ffmpeg && !matches!(ext.as_str(), "png" | "apng") {
                    return Ok(Some(Feed::Movie(Box::new(reader))));
                }
            }
        }
        if ffmpeg {
            return Ok(None);
        }
        let media = Arc::new(Media::open(path)?);
        self.media.insert(path.to_owned(), media.clone());
        Ok(Some(Feed::Sdr(Input::Media(media))))
    }

    fn input(&mut self, layer: &Layer, source: &Source) -> Result<Feed> {
        if let Some(file) = &layer.file {
            if !file.live && !file.path.contains("://") {
                if let Some(feed) = self.file(&source.root.join(&file.path), file.ffmpeg)? {
                    return Ok(feed);
                }
            }
            return Ok(Feed::Sdr(Input::Video(
                VideoSource::open(
                    &source.root,
                    &file.path,
                    file.live,
                    file.size,
                    file.stale_after,
                )
                .map_err(fail)?,
            )));
        }
        if layer.channel.is_some() {
            return Ok(Feed::Sdr(Input::Channel { last: None }));
        }
        Ok(Feed::Desktop(display::Display::new(
            layer,
            source.fps,
            source.cursor,
        )))
    }

    fn fallback(&mut self, layer: &Layer, root: &Path) -> Result<Option<LayerFrame>> {
        Ok(match &layer.missing {
            Missing::Color(color) => Some(LayerFrame::Sdr(Picture::solid(media::color(color)?))),
            Missing::Image(path) => match self.file(&root.join(path), false)?.unwrap() {
                Feed::Still(image) => Some(image),
                Feed::Sdr(Input::Media(doc)) => Some(LayerFrame::Sdr(doc.frames[0].1.clone())),
                Feed::Movie(mut reader) => {
                    let mut first = None;
                    movie(&mut reader, 0, &mut first)?;
                    first
                }
                _ => unreachable!(),
            },
            _ => None,
        })
    }
}

fn movie(reader: &mut Reader, time: u64, frame: &mut Option<LayerFrame>) -> Result<bool> {
    let (width, height) = (reader.info.width, reader.info.height);
    if reader.is_hdr() {
        let LayerFrame::Half { rgba, .. } = frame.get_or_insert_with(|| LayerFrame::Half {
            width,
            height,
            rgba: Arc::default(),
        }) else {
            unreachable!()
        };
        return reader.read_hdr_at(time, Arc::make_mut(rgba)).map_err(fail);
    }
    let data = reader.frame_at(time).map_err(fail)?;
    let LayerFrame::Sdr(Picture::Raw { data: buffer, .. }) = frame.get_or_insert_with(|| {
        LayerFrame::Sdr(Picture::Raw {
            width,
            height,
            data: Arc::default(),
        })
    }) else {
        unreachable!()
    };
    let buffer = Arc::make_mut(buffer);
    buffer.clear();
    buffer.extend_from_slice(data);
    Ok(true)
}

impl Feed {
    fn read<'a>(
        &mut self,
        frame: &mut Option<LayerFrame>,
        source: &Source,
        layer: &'a Layer,
        view: &View,
        context: &mut FrameContext<'a>,
        now: Instant,
        timeout: Duration,
    ) -> Result<bool> {
        match self {
            Self::Desktop(display) => display.read(now, timeout, frame),
            Self::Still(image) => {
                if frame.is_some() {
                    return Ok(false);
                }
                *frame = Some(image.clone());
                Ok(true)
            }
            Self::Sdr(input) => {
                let picture = input.get(layer, now, view, source.fps, source.cursor, context)?;
                let same = match (frame.as_ref(), &picture) {
                    (Some(LayerFrame::Sdr(Picture::Channel(a))), Picture::Channel(b)) => {
                        Arc::ptr_eq(a, b)
                    }
                    (
                        Some(LayerFrame::Sdr(Picture::Raw { data: a, .. })),
                        Picture::Raw { data: b, .. },
                    ) => Arc::ptr_eq(a, b),
                    _ => false,
                };
                *frame = Some(LayerFrame::Sdr(picture));
                Ok(!same)
            }
            Self::Movie(reader) => {
                let state = view.playback.unwrap();
                let mut time =
                    (state.position_at(context.elapsed) * 1e9).round() as u64 / 1_000_000;
                let duration = reader.info.duration_ms;
                if state.looping {
                    time %= duration;
                } else if time >= duration && !state.hold_last {
                    return Err(fail(tr!(media_playback_has_ended)));
                }
                movie(reader, time.min(duration - 1), frame)
            }
        }
    }
}

#[derive(Default)]
struct Slot {
    input: Option<Feed>,
    picture: Option<LayerFrame>,
    fallback: Option<LayerFrame>,
    retry: Option<Instant>,
    place: Rect,
    sampled: bool,
}
impl Slot {
    fn picture(&self) -> Option<&LayerFrame> {
        self.picture.as_ref().or(self.fallback.as_ref())
    }
}

#[derive(Default)]
struct State {
    cache: Cache,
    slots: Vec<Slot>,
    revision: Option<u64>,
    produced: bool,
    scratch: pixels::Scratch,
}

pub(super) enum Requirement {
    First,
    All,
    Optional,
}
pub(super) struct Source {
    scene: Scene,
    layout: Layout,
    root: PathBuf,
    fps: u32,
    cursor: bool,
    background: [u16; 4],
    state: RefCell<State>,
    requirement: Requirement,
}
impl Source {
    pub(super) fn new(
        scene: Scene,
        layout: Layout,
        root: PathBuf,
        fps: u32,
        cursor: bool,
        requirement: Requirement,
    ) -> Result<Self> {
        let mut state = State::default();
        state.slots.resize_with(layout.layers.len(), Slot::default);
        let background =
            linear_sdr(media::color(&layout.background)?.0).map(|v| f16::from_f32(v).to_bits());
        Ok(Self {
            scene,
            layout,
            root,
            fps,
            cursor,
            background,
            state: RefCell::new(state),
            requirement,
        })
    }

    fn sample<'a>(
        &'a self,
        index: usize,
        state: &mut State,
        views: &HashMap<String, View>,
        context: &mut FrameContext<'a>,
        now: Instant,
        timeout: Duration,
    ) -> Result<Option<bool>> {
        let layer = &self.layout.layers[index];
        let view = &views[&layer.name];
        let slot = &mut state.slots[index];
        if slot.sampled {
            return Ok(Some(false));
        }
        slot.sampled = true;
        let place = view.place(now);
        let moved = slot.place != place;
        slot.place = place;
        if slot.retry.is_some_and(|t| t > now) {
            return Ok(Some(moved));
        }
        let outcome = (|| {
            if slot.input.is_none() {
                slot.input = Some(state.cache.input(layer, self)?);
            }
            slot.input.as_mut().unwrap().read(
                &mut slot.picture,
                self,
                layer,
                view,
                context,
                now,
                timeout,
            )
        })();
        match outcome {
            Ok(fresh) => {
                if slot.picture.is_none() {
                    return Ok(None);
                }
                slot.retry = None;
                Ok(Some(moved || fresh))
            }
            Err(error)
                if matches!(layer.missing, Missing::Stop)
                    || matches!(layer.missing, Missing::Unspecified) && slot.input.is_none() =>
            {
                Err(error)
            }
            Err(_) => {
                let lost = slot.picture.take().is_some();
                if slot.input.is_none() {
                    slot.retry = Some(now + Duration::from_secs(1));
                }
                if slot.fallback.is_none() {
                    slot.fallback = state.cache.fallback(layer, &self.root)?;
                }
                Ok(Some(lost || moved))
            }
        }
    }

    fn compose(&self, elapsed: Duration, timeout: Duration, rgba: &mut Vec<u16>) -> Result<bool> {
        let now = Instant::now();
        let snapshot = {
            let mut scene = self.scene.0.lock().unwrap();
            scene.elapsed = elapsed;
            scene.clone()
        };
        let mut state = self.state.borrow_mut();
        let mut context = FrameContext {
            elapsed,
            timestamp: crate::channels::clock(),
            frames: HashMap::new(),
        };
        for slot in &mut state.slots {
            slot.sampled = false;
        }
        let first = !state.produced;
        let mut changed = state.revision != Some(snapshot.revision);
        let mut hdr = false;
        for (i, layer) in self.layout.layers.iter().enumerate() {
            let view = &snapshot.views[&layer.name];
            if !view.visible || view.opacity == 0. {
                continue;
            }
            let mut index = i;
            loop {
                let Some(fresh) = self.sample(
                    index,
                    &mut state,
                    &snapshot.views,
                    &mut context,
                    now,
                    timeout,
                )?
                else {
                    state.revision = None;
                    return Ok(false);
                };
                changed |= fresh;
                if let Some(frame) = state.slots[index].picture() {
                    hdr |= !matches!(frame, LayerFrame::Sdr(_));
                    break;
                }
                let Some(next) = self.layout.fallback_sources[index] else {
                    break;
                };
                index = next;
            }
        }
        if !hdr
            && (matches!(self.requirement, Requirement::All)
                || first && matches!(self.requirement, Requirement::First))
        {
            return Err(fail(tr!(script_layout_visible_hdr_source_required)));
        }
        if !changed {
            return Ok(false);
        }
        let State { slots, scratch, .. } = &mut *state;
        pixels::compose(
            &self.layout,
            &snapshot.views,
            slots,
            self.background,
            scratch,
            rgba,
        )?;
        state.revision = Some(snapshot.revision);
        state.produced = true;
        Ok(true)
    }
}

impl HdrFrameSource for Source {
    fn dimensions(&self) -> (u32, u32) {
        (self.layout.width, self.layout.height)
    }
    fn next(
        &self,
        elapsed: Duration,
        timeout: Duration,
        rgba: &mut Vec<u16>,
    ) -> anyhow::Result<bool> {
        if !self.compose(elapsed, timeout, rgba)? {
            return Ok(false);
        }
        // The GPU consumes the same associated scRGB as WGC. Keep the
        // original layer samples and the screenshot path straight.
        if self.background[3] != f16::ONE.to_bits() {
            for pixel in rgba.as_chunks_mut::<4>().0 {
                if pixel[3] == f16::ONE.to_bits() {
                    continue;
                }
                let alpha = f16::from_bits(pixel[3]).to_f32();
                for channel in &mut pixel[..3] {
                    *channel = f16::from_f32(f16::from_bits(*channel).to_f32() * alpha).to_bits();
                }
            }
        }
        Ok(true)
    }
}

impl Source {
    pub(super) fn snapshot(&self, elapsed: Duration) -> Result<desktop::HdrSnapshot> {
        let mut rgba = Vec::new();
        if !self.compose(elapsed, Duration::from_secs(3), &mut rgba)? {
            return Err(fail(tr!(no_scene_frame_received)));
        }
        let (width, height) = self.dimensions();
        let count = width as usize * height as usize;
        let mut rgb = Vec::with_capacity(count * 6);
        let mut mask = None;
        for (i, &[r, g, b, a]) in rgba.as_chunks::<4>().0.iter().enumerate() {
            rgb.extend_from_slice([r, g, b].map(u16::to_le_bytes).as_flattened());
            if a != f16::ONE.to_bits() {
                mask.get_or_insert_with(|| vec![255; count])[i] =
                    (f16::from_bits(a).to_f32() * 255.).round() as u8;
            }
        }
        Ok((
            desktop::HdrImage::new(width, height, rgb, 80.).with_sdr_white(203.),
            mask,
        ))
    }
}

pub(super) struct Mapped {
    scene: Source,
    elapsed: std::cell::Cell<Duration>,
    pixels: RefCell<Vec<u16>>,
    spare: RefCell<Vec<u8>>,
    mapper: ritsukage_image_codecs::ToneMapper,
}
impl Mapped {
    pub(super) fn new(scene: Source, tone: u8) -> Self {
        Self {
            scene,
            elapsed: Default::default(),
            pixels: Default::default(),
            spare: Default::default(),
            mapper: ritsukage_image_codecs::ToneMapper::new(80. / 203., tone == 0),
        }
    }
}
impl FrameSource for Mapped {
    fn set_elapsed(&self, elapsed: Duration) {
        self.elapsed.set(elapsed);
    }
    fn next(&self, timeout: Duration) -> anyhow::Result<Option<Frame>> {
        let mut pixels = self.pixels.borrow_mut();
        if !self
            .scene
            .compose(self.elapsed.get(), timeout, &mut pixels)?
        {
            return Ok(None);
        }
        let (width, height) = self.scene.dimensions();
        let mut raw = self.spare.take();
        raw.resize(pixels.len(), 0);
        for (&[r, g, b, a], dest) in pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(raw.as_chunks_mut::<4>().0)
        {
            let [r, g, b] = self.mapper.rgb([r, g, b]);
            *dest = [r, g, b, (f16::from_bits(a).to_f32() * 255.).round() as u8];
        }
        Ok(Some(Frame { width, height, raw }))
    }
    fn recycle(&self, pixels: Vec<u8>) {
        self.spare.replace(pixels);
    }
}
