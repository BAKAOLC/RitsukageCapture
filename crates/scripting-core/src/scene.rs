//! Desktop, file and input channel layers share the same compositor.
use super::*;
use crate::rgscript::layout::{ChannelSource, Layer, Layout, Missing, Shape};
use crate::video_source::VideoSource;
use image::{imageops, ImageBuffer, Rgba, RgbaImage};
use ritsukage_animation_editor::{AnimationDocument, EffectSpace, PixelEffect};
use ritsukage_recording::{Frame, FrameSource};
use std::{cell::RefCell, collections::HashMap, sync::Mutex};

#[cfg(windows)]
#[path = "host/scene/hdr.rs"]
mod hdr;

type Rect = [i32; 4];

#[derive(Clone)]
struct Tween {
    start: Instant,
    duration: f64,
    from: Rect,
    to: Rect,
    easing: String,
}
impl Tween {
    fn sample(&self, now: Instant) -> Rect {
        let t = (now.saturating_duration_since(self.start).as_secs_f64() / self.duration).min(1.);
        let factor = match self.easing.as_str() {
            "ease-in" | "EaseIn" => t * t,
            "ease-out" | "EaseOut" => t * (2. - t),
            "ease-in-out" | "EaseInOut" => t * t * (3. - 2. * t),
            _ => t,
        };
        std::array::from_fn(|i| {
            (self.from[i] as f64 * (1. - factor) + self.to[i] as f64 * factor).round() as i32
        })
    }
}

#[derive(Clone)]
struct View {
    place: Rect,
    crop: Option<Rect>,
    visible: bool,
    opacity: f32,
    effects: Vec<PixelEffect>,
    playback: Option<Playback>,
    tween: Option<Tween>,
}

#[derive(Clone, Copy, PartialEq)]
struct Playback {
    position: f64,
    speed: f64,
    looping: bool,
    paused: bool,
    hold_last: bool,
    anchor: Duration,
    max_speed: f64,
    channel: bool,
    live: bool,
}

impl Playback {
    fn new(layer: &Layer) -> Option<Self> {
        if let Some(file) = &layer.file {
            Some(Self {
                position: file.position,
                speed: file.speed,
                looping: file.looping,
                paused: false,
                hold_last: file.hold_last,
                anchor: Duration::ZERO,
                max_speed: file.max_speed(),
                channel: false,
                live: file.live,
            })
        } else {
            layer.channel.as_ref().map(|source| Self {
                position: 0.,
                speed: 1.,
                looping: false,
                paused: false,
                hold_last: source.hold_last,
                anchor: Duration::ZERO,
                max_speed: 1.,
                channel: true,
                live: true,
            })
        }
    }

    fn position_at(self, elapsed: Duration) -> f64 {
        if self.paused {
            self.position
        } else {
            self.position + elapsed.saturating_sub(self.anchor).as_secs_f64() * self.speed
        }
    }
}

impl View {
    fn place(&self, now: Instant) -> Rect {
        self.tween.as_ref().map_or(self.place, |t| t.sample(now))
    }

    fn update_playback(&mut self, opts: &Value, elapsed: Duration) -> Result<()> {
        let mut state = self
            .playback
            .ok_or_else(|| fail(tr!(script_region_has_no_media)))?;
        let options = opts
            .as_object()
            .ok_or_else(|| fail(tr!(script_playback_options_object_required)))?;
        state.position = state.position_at(elapsed);
        state.anchor = elapsed;
        for (key, value) in options {
            let flag = || {
                value
                    .as_bool()
                    .ok_or_else(|| fail(tr!(script_boolean_required, key)))
            };
            match key.as_str() {
                "paused" => state.paused = flag()?,
                "holdLast" => state.hold_last = flag()?,
                _ if state.channel => {
                    return Err(fail(tr!(script_channel_playback_option_unsupported, key)))
                }
                "loop" => state.looping = flag()?,
                "speed" => {
                    let max = state.max_speed;
                    state.speed = number(value)?;
                    if !(0.0..=max).contains(&state.speed) {
                        return Err(fail(tr!(script_playback_speed_range, max)));
                    }
                }
                "position" => {
                    if state.live {
                        return Err(fail(tr!(script_live_source_cannot_seek)));
                    }
                    state.position = number(value)?;
                    if state.position < 0. {
                        return Err(fail(tr!(script_negative_playback_position)));
                    }
                }
                _ => return Err(fail(tr!(script_unknown_playback_option, key))),
            }
        }
        self.playback = Some(state);
        Ok(())
    }
}

#[derive(Clone, Default)]
struct SceneState {
    views: HashMap<String, View>,
    elapsed: Duration,
    revision: u64,
}

#[derive(Clone, Default)]
pub(super) struct Scene(Arc<Mutex<SceneState>>);

fn number(value: &Value) -> Result<f64> {
    value
        .as_f64()
        .ok_or_else(|| fail(tr!(script_scene_numbers_required)))
}
fn rectangle(values: [&Value; 4]) -> Result<Rect> {
    let mut rect = [0; 4];
    for (i, v) in values.iter().enumerate() {
        rect[i] = number(v)?.round() as i32;
    }
    if rect[2] < 1 || rect[3] < 1 || i64::from(rect[2]) * i64::from(rect[3]) > 16 * 1024 * 1024 {
        return Err(fail(tr!(script_scene_invalid_region_size)));
    }
    Ok(rect)
}
fn object_rect(value: &Value) -> Result<Rect> {
    rectangle([&value["x"], &value["y"], &value["width"], &value["height"]])
}

impl Scene {
    pub fn new(preset: &Preset) -> Self {
        let mut views = HashMap::new();
        if let Some(layout) = &preset.layout {
            for layer in &layout.layers {
                views.insert(
                    layer.name.clone(),
                    View {
                        place: layer.place,
                        crop: None,
                        visible: true,
                        opacity: 1.,
                        effects: vec![],
                        playback: Playback::new(layer),
                        tween: None,
                    },
                );
            }
        }
        Self(Arc::new(Mutex::new(SceneState {
            views,
            elapsed: Duration::ZERO,
            revision: 0,
        })))
    }
    pub fn fork(&self) -> Self {
        Self(Arc::new(Mutex::new(self.0.lock().unwrap().clone())))
    }
    pub fn update(&self, action: &str, args: &[Value]) -> Result<Value> {
        let arg = |i: usize| args.get(i).unwrap_or(&Value::Null);
        let id = arg(0)
            .as_str()
            .ok_or_else(|| fail(tr!(a_region_name_is_required)))?;
        let mut scene = self.0.lock().unwrap();
        let elapsed = scene.elapsed;
        let view = scene
            .views
            .get_mut(id)
            .ok_or_else(|| fail(tr!(script_layout_region_not_found, id)))?;
        let now = Instant::now();
        let rect = || rectangle([arg(1), arg(2), arg(3), arg(4)]);
        match action {
            "get" => {
                let [x, y, width, height] = view.place(now);
                let crop = view.crop.map(
                    |[x, y, width, height]| json!({"x":x,"y":y,"width":width,"height":height}),
                );
                let position = view.playback.map_or(0., |state| state.position_at(elapsed));
                let speed = view.playback.map_or(1., |state| state.speed);
                let playback = view.playback.map(|state| {
                    json!({
                        "position":position, "speed":speed, "paused":state.paused,
                        "loop":state.looping, "holdLast":state.hold_last
                    })
                });
                return Ok(json!({
                    "x":x,"y":y,"width":width,"height":height,
                    "placement":{"x":x,"y":y,"width":width,"height":height},"crop":crop,
                    "visible":view.visible,"opacity":view.opacity,"effects":media::effect_values(&view.effects),
                    "position":position,"speed":speed,"playback":playback
                }));
            }
            "move" => {
                view.place = rect()?;
                view.tween = None;
            }
            "crop" => view.crop = Some(rect()?),
            "opacity" => view.opacity = number(arg(1))?.clamp(0., 1.) as f32,
            "visible" => {
                view.visible = arg(1)
                    .as_bool()
                    .ok_or_else(|| fail(tr!(visible_requires_a_boolean)))?
            }
            "effects" => view.effects = media::effects(&json!({"effects":arg(1)}))?,
            "playback" => view.update_playback(arg(1), elapsed)?,
            "animate" => {
                let duration = number(arg(5))?;
                if duration <= 0. {
                    return Err(fail(tr!(script_positive_animation_duration_required)));
                }
                view.tween = Some(Tween {
                    start: now,
                    duration,
                    from: view.place(now),
                    to: rect()?,
                    easing: arg(6).as_str().unwrap_or("Linear").to_owned(),
                });
            }
            "set" => {
                let opts = arg(1);
                let mut updated = view.clone();
                if let Some(v) = opts.get("playback") {
                    updated.update_playback(v, elapsed)?;
                }
                if let Some(v) = opts.get("placement") {
                    updated.place = object_rect(v)?;
                    updated.tween = None;
                }
                if let Some(v) = opts.get("crop") {
                    updated.crop = Some(object_rect(v)?);
                }
                if let Some(v) = opts["opacity"].as_f64() {
                    updated.opacity = v.clamp(0., 1.) as f32;
                }
                if let Some(v) = opts["visible"].as_bool() {
                    updated.visible = v;
                }
                if opts.get("effects").is_some() {
                    updated.effects = media::effects(opts)?;
                }
                *view = updated;
            }
            _ => return Err(fail(tr!(script_unknown_scene_action, action))),
        }
        scene.revision += 1;
        Ok(Value::Null)
    }

    fn reset_playback(&self) {
        let mut state = self.0.lock().unwrap();
        state.elapsed = Duration::ZERO;
        for view in state.views.values_mut() {
            if let Some(playback) = &mut view.playback {
                playback.anchor = Duration::ZERO;
            }
        }
    }

    #[cfg(windows)]
    pub(super) fn snapshot_hdr(
        &self,
        layout: Layout,
        root: PathBuf,
        fps: u32,
        cursor: bool,
        required: bool,
    ) -> Result<desktop::HdrSnapshot> {
        let scene = self.fork();
        let elapsed = scene.0.lock().unwrap().elapsed;
        let requirement = if required {
            hdr::Requirement::First
        } else {
            hdr::Requirement::Optional
        };
        hdr::Source::new(scene, layout, root, fps, cursor, requirement)?.snapshot(elapsed)
    }

    pub fn prepare(&self, group: &StartGroup, opts: Options, layout: Layout, root: PathBuf) -> Job {
        let scene = self.clone();
        let fps = opts.fps;
        let cursor = opts.cursor;
        #[cfg(windows)]
        if opts.color != ColorMode::Sdr {
            let requirement = if opts
                .path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("mp4"))
            {
                hdr::Requirement::All
            } else {
                hdr::Requirement::First
            };
            return group.prepare_hdr_with_factory(opts, move || {
                scene.reset_playback();
                Ok(Box::new(hdr::Source::new(
                    scene,
                    layout,
                    root,
                    fps,
                    cursor,
                    requirement,
                )?))
            });
        }
        #[cfg(windows)]
        if opts.tone_map != 0 {
            let tone = opts.tone_map;
            return group.prepare_with_factory(opts, move || {
                scene.reset_playback();
                let source =
                    hdr::Source::new(scene, layout, root, fps, cursor, hdr::Requirement::Optional)?;
                Ok(Box::new(hdr::Mapped::new(source, tone)))
            });
        }
        group.prepare_with_factory(opts, move || {
            Ok(Box::new(Source::open(layout, root, scene, fps, cursor)?))
        })
    }

    pub fn snapshot(
        &self,
        layout: Layout,
        root: PathBuf,
        fps: u32,
        cursor: bool,
    ) -> Result<RgbaImage> {
        let scene = self.fork();
        let state = scene.0.lock().unwrap().clone();
        let source = Source::open(layout, root, scene.clone(), fps, cursor)?;
        *scene.0.lock().unwrap() = state;
        let frame = source
            .next(Duration::ZERO)
            .map_err(fail)?
            .ok_or_else(|| fail(tr!(no_scene_frame_received)))?;
        RgbaImage::from_raw(frame.width, frame.height, frame.raw)
            .ok_or_else(|| fail(tr!(script_scene_invalid_image_size)))
    }
}

#[derive(Clone)]
enum Picture {
    Raw {
        width: u32,
        height: u32,
        data: Arc<Vec<u8>>,
    },
    Channel(Arc<RgbaImage>),
}
impl Picture {
    fn image(&self) -> ImageBuffer<Rgba<u8>, &[u8]> {
        let (width, height, bytes) = match self {
            Self::Raw {
                width,
                height,
                data,
            } => (*width, *height, data.as_slice()),
            Self::Channel(image) => (image.width(), image.height(), image.as_raw().as_slice()),
        };
        ImageBuffer::from_raw(width, height, bytes).unwrap()
    }

    fn solid(color: Rgba<u8>) -> Self {
        Self::Raw {
            width: 1,
            height: 1,
            data: Arc::new(color.0.to_vec()),
        }
    }
}

struct Media {
    frames: Vec<(u64, Picture)>,
}

impl Media {
    fn open(path: &Path) -> Result<Self> {
        use std::io::Seek;

        let mut file = fs::File::open(path).map_err(fail)?;
        let (width, height) = image::ImageReader::new(io::BufReader::new(&file))
            .with_guessed_format()
            .map_err(fail)?
            .into_dimensions()
            .map_err(fail)?;
        let max_frames = 512 * 1024 * 1024 / 4 / width.max(1) / height.max(1);
        let too_large = || fail(tr!(script_decoded_media_size_limit));
        if max_frames == 0 {
            return Err(too_large());
        }
        file.rewind().map_err(fail)?;
        let doc = AnimationDocument::open_with_progress(file, |count| count <= max_frames as usize)
            .map_err(|err| match err {
                ritsukage_animation_editor::AnimationError::Cancelled => too_large(),
                other => fail(other),
            })?;
        let mut end_ms = 0;
        let frames = doc
            .frames
            .into_iter()
            .map(|frame| {
                end_ms += frame.delay_ms;
                (
                    end_ms,
                    Picture::Raw {
                        width: doc.geometry.width,
                        height: doc.geometry.height,
                        data: frame.pixels,
                    },
                )
            })
            .collect();
        Ok(Self { frames })
    }

    fn at(&self, position: f64, looping: bool, hold_last: bool) -> Option<Picture> {
        let (duration, last) = self.frames.last()?;
        if self.frames.len() == 1 {
            return Some(last.clone());
        }
        // Round to the recorder's nanosecond precision before comparing millisecond boundaries.
        let mut at = (position * 1_000_000_000.).round() as u64 / 1_000_000;
        if looping {
            at %= *duration;
        } else if at >= *duration {
            return hold_last.then(|| last.clone());
        }
        let i = self.frames.partition_point(|(end, _)| *end <= at);
        Some(self.frames[i].1.clone())
    }
}

struct FrameContext<'a> {
    elapsed: Duration,
    timestamp: f64,
    frames: HashMap<(&'a str, u64, u64, bool), Option<Arc<RgbaImage>>>,
}

impl<'a> FrameContext<'a> {
    fn read(&mut self, source: &'a ChannelSource, hold_last: bool) -> Option<Arc<RgbaImage>> {
        let key = (
            source.name.as_str(),
            source.delay.to_bits(),
            source.stale_after.to_bits(),
            hold_last,
        );
        self.frames
            .entry(key)
            .or_insert_with(|| {
                crate::channels::frame_at(
                    &source.name,
                    self.timestamp - source.delay,
                    source.stale_after,
                    hold_last,
                )
                .map(|(_, image)| image)
            })
            .clone()
    }
}

enum Input {
    Media(Arc<Media>),
    Video(VideoSource),
    PendingFile {
        path: PathBuf,
        retry: Instant,
    },
    Channel {
        last: Option<Arc<RgbaImage>>,
    },
    Desktop {
        preset: Preset,
        current: Option<(Target, desktop::LiveSource)>,
        last: Option<Picture>,
        next_check: Instant,
    },
}

impl Input {
    fn get<'a>(
        &mut self,
        layer: &'a Layer,
        now: Instant,
        view: &View,
        fps: u32,
        cursor: bool,
        frame: &mut FrameContext<'a>,
    ) -> Result<Picture> {
        if let Self::PendingFile { path, retry } = self {
            if now >= *retry {
                *retry = now + Duration::from_secs(1);
                *self = Self::Media(Arc::new(Media::open(path)?));
            }
        }
        match self {
            Self::PendingFile { .. } => Err(fail(tr!(media_file_unavailable))),
            Self::Media(media) => {
                let state = view.playback.unwrap();
                media
                    .at(
                        state.position_at(frame.elapsed),
                        state.looping,
                        state.hold_last,
                    )
                    .ok_or_else(|| fail(tr!(media_playback_has_ended)))
            }
            Self::Video(video) => {
                let state = view.playback.unwrap();
                video
                    .frame(
                        state.position_at(frame.elapsed),
                        state.looping,
                        state.hold_last,
                        state.paused || state.speed == 0.,
                    )
                    .map(Picture::Channel)
                    .map_err(fail)
            }
            Self::Channel { last } => {
                let channel = layer.channel.as_ref().unwrap();
                let state = view.playback.unwrap();
                if !state.paused || last.is_none() {
                    *last = frame.read(channel, state.hold_last);
                }
                last.clone()
                    .map(Picture::Channel)
                    .ok_or_else(|| fail(tr!(script_input_channel_no_frame, channel.name)))
            }
            Self::Desktop {
                preset,
                current,
                last,
                next_check,
            } => {
                if now >= *next_check && (current.is_none() || layer.follow) {
                    *next_check = now + Duration::from_millis(250);
                    let target =
                        find_window(preset).and_then(|window| region(preset, window.as_ref()));
                    let mut target = match target {
                        Ok(t) => t,
                        Err(error) => {
                            *current = None;
                            *last = None;
                            return Err(error);
                        }
                    };
                    target.cursor = cursor;
                    if current.as_ref().is_none_or(|(old, _)| *old != target) {
                        *current = None;
                        *last = None;
                        *current = Some((
                            target,
                            desktop::LiveSource::open(target, fps).map_err(fail)?,
                        ));
                    }
                }
                let (_, source) = current
                    .as_ref()
                    .ok_or_else(|| fail(tr!(visual_source_unavailable)))?;
                let timeout = if last.is_some() {
                    Duration::ZERO
                } else {
                    Duration::from_millis(150)
                };
                match source.next(timeout) {
                    Ok(Some(frame)) => {
                        if let Some(Picture::Raw { data, .. }) = last.take() {
                            if let Some(old) = Arc::into_inner(data) {
                                source.recycle(old);
                            }
                        }
                        *last = Some(Picture::Raw {
                            width: frame.width,
                            height: frame.height,
                            data: Arc::new(frame.raw),
                        });
                    }
                    Ok(None) => {}
                    Err(error) => {
                        *current = None;
                        *last = None;
                        return Err(fail(error));
                    }
                }
                last.clone().ok_or_else(|| fail(tr!(no_frame_received)))
            }
        }
    }
}

struct Source {
    layout: Layout,
    scene: Scene,
    background: Rgba<u8>,
    inputs: RefCell<Vec<Input>>,
    fallback: Vec<Option<Picture>>,
    fps: u32,
    cursor: bool,
    spare: RefCell<Option<Vec<u8>>>,
    layer_buffer: RefCell<LayerBuffer>,
}

impl Source {
    fn open(layout: Layout, root: PathBuf, scene: Scene, fps: u32, cursor: bool) -> Result<Self> {
        let mut inputs = Vec::new();
        let mut fallback = Vec::new();
        let mut files: HashMap<PathBuf, Arc<Media>> = HashMap::new();
        let mut load = |path: &str| -> Result<Arc<Media>> {
            let full = root.join(path);
            if let Some(doc) = files.get(&full) {
                return Ok(doc.clone());
            }
            let doc = Arc::new(
                Media::open(&full).map_err(|err| fail(format!("{}: {err}", full.display())))?,
            );
            files.insert(full, doc.clone());
            Ok(doc)
        };
        for layer in &layout.layers {
            inputs.push(
                if let Some(file) = layer.file.as_ref().filter(|file| file.ffmpeg) {
                    Input::Video(
                        VideoSource::open(
                            &root,
                            &file.path,
                            file.live,
                            file.size,
                            file.stale_after,
                        )
                        .map_err(fail)?,
                    )
                } else if let Some(file) = &layer.file {
                    match load(&file.path) {
                        Ok(media) => Input::Media(media),
                        Err(error)
                            if matches!(layer.missing, Missing::Stop | Missing::Unspecified) =>
                        {
                            return Err(error)
                        }
                        Err(_) => Input::PendingFile {
                            path: root.join(&file.path),
                            retry: Instant::now() + Duration::from_secs(1),
                        },
                    }
                } else if layer.channel.is_some() {
                    Input::Channel { last: None }
                } else {
                    let preset = Preset {
                        process: layer.process.clone(),
                        title: layer.title.clone(),
                        source_window: layer.window,
                        area: layer
                            .area
                            .as_ref()
                            .filter(|area| area.kind == "screen")
                            .cloned(),
                        ..Default::default()
                    };
                    Input::Desktop {
                        preset,
                        current: None,
                        last: None,
                        next_check: Instant::now(),
                    }
                },
            );
            fallback.push(match &layer.missing {
                Missing::Image(path) => Some(load(path)?.frames[0].1.clone()),
                Missing::Color(value) => Some(Picture::solid(media::color(value)?)),
                _ => None,
            });
        }
        scene.reset_playback();
        Ok(Self {
            background: media::color(&layout.background)?,
            layout,
            scene,
            inputs: RefCell::new(inputs),
            fallback,
            fps,
            cursor,
            spare: RefCell::default(),
            layer_buffer: RefCell::default(),
        })
    }
}

impl FrameSource for Source {
    fn set_elapsed(&self, elapsed: Duration) {
        self.scene.0.lock().unwrap().elapsed = elapsed;
    }

    fn next(&self, _timeout: Duration) -> anyhow::Result<Option<Frame>> {
        let now = Instant::now();
        let SceneState { views, elapsed, .. } = self.scene.0.lock().unwrap().clone();
        let mut frame = FrameContext {
            elapsed,
            timestamp: crate::channels::clock(),
            frames: HashMap::new(),
        };
        let (width, height) = (self.layout.width, self.layout.height);
        let mut raw = self.spare.take().unwrap_or_default();
        raw.resize(width as usize * height as usize * 4, 0);
        for pixel in raw.chunks_exact_mut(4) {
            pixel.copy_from_slice(&self.background.0);
        }
        let mut canvas = RgbaImage::from_raw(width, height, raw).unwrap();
        let mut pictures = Vec::with_capacity(self.layout.layers.len());
        let mut inputs = self.inputs.borrow_mut();
        for (index, layer) in self.layout.layers.iter().enumerate() {
            let view = &views[&layer.name];
            let result = inputs[index].get(layer, now, view, self.fps, self.cursor, &mut frame);
            pictures.push(match result {
                Ok(picture) => Some(picture),
                Err(error) if matches!(layer.missing, Missing::Stop) => return Err(error.into()),
                Err(_) => None,
            });
        }
        for (index, layer) in self.layout.layers.iter().enumerate() {
            let view = &views[&layer.name];
            if !view.visible || view.opacity <= 0. {
                continue;
            }
            let mut source = index;
            while pictures[source].is_none() {
                let Some(next) = self.layout.fallback_sources[source] else {
                    break;
                };
                source = next;
            }
            if let Some(picture) = pictures[source].as_ref().or(self.fallback[source].as_ref()) {
                draw(
                    &mut canvas,
                    &mut self.layer_buffer.borrow_mut(),
                    picture,
                    layer,
                    view,
                    now,
                    pictures[index].is_none(),
                )?;
            }
        }
        Ok(Some(Frame {
            width,
            height,
            raw: canvas.into_raw(),
        }))
    }
    fn recycle(&self, bytes: Vec<u8>) {
        self.spare.replace(Some(bytes));
    }
}

#[derive(Default)]
struct LayerBuffer {
    pixels: Vec<u8>,
    columns: Vec<usize>,
}

// Map a source-space rectangle outwards so a thin mask survives downscaling.
fn map_effect(mut effect: PixelEffect, src: (u32, u32), dst: (u32, u32)) -> PixelEffect {
    if effect.space == EffectSpace::Output || src == dst {
        return effect;
    }
    let axis = |pos: u32, len: u32, from: u32, to: u32| {
        let scaled = |n: u32| u64::from(n.min(from)) * u64::from(to);
        let start = scaled(pos) / u64::from(from);
        let end = scaled(pos.saturating_add(len)).div_ceil(u64::from(from));
        (start as u32, (end - start) as u32)
    };
    (effect.x, effect.width) = axis(effect.x, effect.width, src.0, dst.0);
    (effect.y, effect.height) = axis(effect.y, effect.height, src.1, dst.1);
    let ratio = (dst.0 as f64 / src.0 as f64).min(dst.1 as f64 / src.1 as f64);
    let scaled = |n| (n as f64 * ratio).round_ties_even() as u32;
    effect.block_size = scaled(effect.block_size).clamp(1, 4096);
    effect.radius = scaled(effect.radius).clamp(1, 256);
    effect
}

fn draw(
    canvas: &mut RgbaImage,
    scratch: &mut LayerBuffer,
    picture: &Picture,
    layer: &Layer,
    view: &View,
    now: Instant,
    fallback: bool,
) -> Result<()> {
    let [x, y, width, height] = view.place(now);
    if width <= 0 || height <= 0 || i64::from(width) * i64::from(height) > 16 * 1024 * 1024 {
        return Err(fail(tr!(script_layout_invalid_region_size)));
    }
    let source = picture.image();
    let full = [0, 0, source.width() as i32, source.height() as i32];
    let [sx, sy, sw, sh] = if fallback {
        full
    } else if let Some(rect) = view.crop {
        rect
    } else if let Some(area) = layer.area.as_ref().filter(|area| area.kind != "screen") {
        area.resolve(source.width(), source.height())?
    } else {
        full
    };
    let left = sx.max(0) as u32;
    let top = sy.max(0) as u32;
    let right = (sx.saturating_add(sw).max(0) as u32).min(source.width());
    let bottom = (sy.saturating_add(sh).max(0) as u32).min(source.height());
    if left >= right || top >= bottom {
        return Ok(());
    }
    if right - left == width as u32
        && bottom - top == height as u32
        && view.effects.is_empty()
        && view.opacity == 1.
        && matches!(layer.shape, Shape::Rectangle)
    {
        let crop = imageops::crop_imm(&source, left, top, right - left, bottom - top);
        imageops::overlay(canvas, &*crop, x as i64, y as i64);
        return Ok(());
    }
    let (w, h) = (width as usize, height as usize);
    let (sw, sh) = ((right - left) as usize, (bottom - top) as usize);
    scratch.pixels.resize(w * h * 4, 0);
    if w != sw {
        scratch.columns.clear();
        scratch.columns.extend((0..w).map(|i| (i * sw / w) * 4));
    }
    for (row, dest) in scratch.pixels.chunks_exact_mut(w * 4).enumerate() {
        let sy = top as usize + row * sh / h;
        let from = (sy * source.width() as usize + left as usize) * 4;
        let line = &source.as_raw()[from..from + sw * 4];
        if w == sw {
            dest.copy_from_slice(line);
        } else {
            for (pixel, &i) in dest.chunks_exact_mut(4).zip(&scratch.columns) {
                pixel.copy_from_slice(&line[i..i + 4]);
            }
        }
    }
    let mut image = RgbaImage::from_raw(
        width as u32,
        height as u32,
        std::mem::take(&mut scratch.pixels),
    )
    .unwrap();
    for effect in &view.effects {
        map_effect(*effect, (right - left, bottom - top), image.dimensions())
            .apply_to(&mut image)
            .map_err(fail)?;
    }
    if view.opacity < 1. || !matches!(layer.shape, Shape::Rectangle) {
        for (px, py, pixel) in image.enumerate_pixels_mut() {
            pixel[3] = if inside(
                &layer.shape,
                px as f32 + 0.5,
                py as f32 + 0.5,
                width as f32,
                height as f32,
            ) {
                (pixel[3] as f32 * view.opacity).round() as u8
            } else {
                0
            };
        }
    }
    imageops::overlay(canvas, &image, x as i64, y as i64);
    scratch.pixels = image.into_raw();
    Ok(())
}

fn inside(shape: &Shape, x: f32, y: f32, width: f32, height: f32) -> bool {
    match shape {
        Shape::Rectangle => true,
        Shape::Ellipse => (2. * x / width - 1.).powi(2) + (2. * y / height - 1.).powi(2) <= 1.,
        Shape::Rounded(radius) => {
            let r = (*radius as f32).min(width.min(height) / 2.);
            (r - x.min(width - x)).max(0.).powi(2) + (r - y.min(height - y)).max(0.).powi(2)
                <= r * r
        }
        Shape::Polygon(vertices) => {
            let mut hit = false;
            let mut previous = vertices.last().unwrap();
            for point in vertices {
                let (ax, ay) = (previous.0 as f32, previous.1 as f32);
                let (bx, by) = (point.0 as f32, point.1 as f32);
                if (ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax {
                    hit = !hit;
                }
                previous = point;
            }
            hit
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rgscript::read_preset;

    #[test]
    fn file_playback_uses_recorded_time_across_pauses_and_seeks() {
        let preset = read_preset(
            r#"preset "playback" {
                layout(1, 1) {
                    region "animation" {
                        source file "clip.gif" {
                            position 0.25; speed 2; loop false; holdLast false;
                        };
                    }
                }
                script {}
            }"#,
            None,
        )
        .unwrap();
        let scene = Scene::new(&preset);
        let layer = json!("animation");
        let state =
            || scene.update("get", std::slice::from_ref(&layer)).unwrap()["playback"].clone();
        let change = |args| scene.update("playback", &[layer.clone(), args]);
        assert_eq!(state()["loop"], false);
        assert_eq!(state()["holdLast"], false);
        scene.0.lock().unwrap().elapsed = Duration::from_millis(500);
        assert_eq!(state()["position"], 1.25);
        change(json!({"paused":true})).unwrap();
        scene.0.lock().unwrap().elapsed = Duration::from_secs(3);
        assert_eq!(state()["position"], 1.25);
        change(json!({"position":0.5,"speed":0.5})).unwrap();
        assert_eq!(state()["paused"], true);
        change(json!({"paused":false})).unwrap();
        scene.0.lock().unwrap().elapsed = Duration::from_secs(4);
        assert_eq!(state()["position"], 1.0);
        change(json!({"speed":0})).unwrap();
        scene.0.lock().unwrap().elapsed = Duration::from_secs(5);
        assert!(change(json!({"position":3,"speed":101})).is_err());
        assert_eq!(state()["position"], 1.0);
    }

    #[test]
    fn media_end_respects_loop_hold_and_static_images() {
        let mut media = Media {
            frames: vec![(100, Picture::solid(Rgba([1; 4])))],
        };
        assert!(media.at(10., false, false).is_some());
        media.frames.push((300, Picture::solid(Rgba([2; 4]))));
        let pixel = |position, looping, hold| {
            media
                .at(position, looping, hold)
                .map(|p| p.image().get_pixel(0, 0)[0])
        };
        assert_eq!(pixel(0.1, false, false), Some(2));
        assert_eq!(pixel(0.3, false, false), None);
        assert_eq!(pixel(0.3, false, true), Some(2));
        assert_eq!(pixel(0.3, true, false), Some(1));
    }

    #[test]
    fn live_source_accepts_dimensions_and_rejects_seeks() {
        let preset = read_preset(
            r#"preset "video" {
                layout(1, 1) {
                    region "live" {
                        source ffmpeg "video.ts" {
                            live true; size(640, 480); staleAfter 2.5; holdLast false;
                        };
                    }
                }
                script {}
            }"#,
            None,
        )
        .unwrap();
        let source = preset.layout.as_ref().unwrap().layers[0]
            .file
            .as_ref()
            .unwrap();
        assert!(source.ffmpeg && source.live);
        assert_eq!(source.size, Some((640, 480)));
        assert_eq!(source.stale_after, 2.5);
        let scene = Scene::new(&preset);
        for opts in [json!({"position":1}), json!({"speed":17})] {
            assert!(scene.update("playback", &[json!("live"), opts]).is_err());
        }
    }

    #[test]
    fn channel_options_and_playback_constraints() {
        let preset = read_preset(
            include_str!("../../../examples/external-channel.rgpreset"),
            None,
        )
        .unwrap();
        let scene = Scene::new(&preset);
        let layer = json!("detail");
        let state =
            || scene.update("get", std::slice::from_ref(&layer)).unwrap()["playback"].clone();
        assert_eq!(state()["holdLast"], false);
        scene
            .update(
                "set",
                &[
                    layer.clone(),
                    json!({"playback":{"paused":true,"holdLast":true}}),
                ],
            )
            .unwrap();
        assert_eq!(state()["holdLast"], true);
        assert_eq!(state()["paused"], true);
        for opts in [
            json!({"position":0}),
            json!({"speed":1}),
            json!({"loop":false}),
        ] {
            assert!(scene.update("playback", &[layer.clone(), opts]).is_err());
        }
    }

    #[test]
    fn paused_channel_keeps_pixels_and_resumes_with_forward_fallback() {
        let preset = read_preset(
            r##"preset "paused" {
            layout(1, 1) {
                region "crop" { source channel "test.paused"; missing source "offline"; }
                region "offline" { source channel "test.offline"; missing color "#204080"; }
            }
            script {}
        }"##,
            None,
        )
        .unwrap();
        let scene = Scene::new(&preset);
        let source = Source::open(
            preset.layout.unwrap(),
            PathBuf::new(),
            scene.clone(),
            30,
            false,
        )
        .unwrap();
        scene
            .update("visible", &[json!("offline"), json!(false)])
            .unwrap();
        scene
            .update("playback", &[json!("crop"), json!({"paused":true})])
            .unwrap();
        scene
            .update(
                "crop",
                &[json!("crop"), json!(1), json!(0), json!(1), json!(1)],
            )
            .unwrap();
        let image = RgbaImage::from_raw(2, 1, vec![255, 0, 0, 255, 0, 255, 0, 255]).unwrap();
        source.inputs.borrow_mut()[0] = Input::Channel {
            last: Some(Arc::new(image)),
        };
        let frame = || source.next(Duration::ZERO).unwrap().unwrap().raw;
        assert_eq!(frame(), [0, 255, 0, 255]);
        scene
            .update("playback", &[json!("crop"), json!({"paused":false})])
            .unwrap();
        assert_eq!(frame(), [32, 64, 128, 255]);
    }
}
