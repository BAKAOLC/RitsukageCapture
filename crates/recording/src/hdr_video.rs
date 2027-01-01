use super::*;
use desktop::HdrLiveSource;

pub(super) enum Input {
    Desktop(desktop::Target),
    Scene(Box<dyn HdrFrameSource>),
}

enum Source {
    Desktop(HdrLiveSource),
    Scene {
        frames: Box<dyn HdrFrameSource>,
        rgba: Vec<u16>,
        renderer: desktop::HdrRenderer,
    },
}

impl Source {
    fn capture(&mut self, elapsed: Duration, timeout: Duration) -> Result<bool> {
        match self {
            Self::Desktop(source) => Ok(source.capture(timeout)?),
            Self::Scene {
                frames,
                rgba,
                renderer,
            } => {
                let fresh = frames.next(elapsed, timeout, rgba)?;
                if fresh {
                    renderer.upload(rgba)?;
                }
                Ok(fresh)
            }
        }
    }

    fn desktop_origin(&self) -> Result<(i32, i32)> {
        match self {
            Self::Desktop(source) => Ok(source.desktop_origin()?),
            Self::Scene { .. } => Ok((0, 0)),
        }
    }

    fn prepare_overlay(&self) -> Result<()> {
        match self {
            Self::Desktop(source) => source.prepare_overlay()?,
            Self::Scene { renderer, .. } => renderer.prepare_overlay()?,
        }
        Ok(())
    }

    fn render(&self, overlay: Option<&[u8]>, frame: &mut desktop::HdrFrame) -> Result<()> {
        match self {
            Self::Desktop(source) => source.render(overlay, frame)?,
            Self::Scene { renderer, .. } => renderer.render(overlay, frame)?,
        }
        Ok(())
    }

    fn render_cached(&self, frame: &mut desktop::HdrFrame) -> Result<()> {
        match self {
            Self::Desktop(source) => source.render_cached(frame)?,
            Self::Scene { renderer, .. } => renderer.render_cached(frame)?,
        }
        Ok(())
    }
}

enum Writers {
    Video {
        hdr: platform::Mp4Writer,
        sdr: Option<platform::Mp4Writer>,
    },
    Animation {
        hdr: stream::Queue<u16>,
        sdr: Option<stream::Queue>,
    },
}

impl Writers {
    fn ready(&mut self) -> Result<bool> {
        match self {
            Self::Video { .. } => Ok(true),
            Self::Animation { hdr, sdr } => {
                // Reserve both representations before touching the source. When
                // either worker lags they will extend the same preceding frame.
                Ok(hdr.reserve()?
                    && match sdr {
                        Some(queue) => queue.reserve()?,
                        None => true,
                    })
            }
        }
    }

    fn write(
        &mut self,
        frame: &mut desktop::HdrFrame,
        geometry: FrameGeometry,
        tick: &Tick,
        audio: &mut Audio,
    ) -> Result<()> {
        match self {
            Self::Video { hdr, sdr } => {
                hdr.write_p010(tick.start, tick.end, &frame.raw)?;
                if let Some(writer) = sdr {
                    writer.write_frame(tick.start, tick.end, geometry, &frame.sdr)?;
                }
                audio.write_with(tick.end, tick.boundary, |index, pcm| {
                    hdr.write_audio_track(index, pcm)?;
                    if let Some(writer) = sdr {
                        writer.write_audio_track(index, pcm)?;
                    }
                    Ok(())
                })?;
            }
            Self::Animation { hdr, sdr } => {
                hdr.submit(&mut frame.raw, tick, false)?;
                if let Some(queue) = sdr {
                    queue.submit(&mut frame.sdr, tick, false)?;
                }
            }
        }
        Ok(())
    }

    fn finish(self, end_ms: u64, hdr_path: &Path, sdr_path: &Path) -> Result<()> {
        match self {
            Self::Video { hdr, sdr } => {
                hdr.finish()?;
                if let Some(writer) = sdr {
                    writer.finish()?;
                }
            }
            Self::Animation { hdr, sdr } => {
                hdr.finish(end_ms)?.persist(hdr_path)?;
                if let Some(queue) = sdr {
                    queue.finish(end_ms)?.persist(sdr_path)?;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn record(
    options: &Options,
    format: Format,
    mut control: Control,
    destination: &Path,
    directory: &Path,
    target: Input,
    input: control::InputSource,
) -> Result<Report> {
    let paired = options.color == ColorMode::Both;
    let animated = matches!(format, Format::Animation(_));
    let second = paired.then(|| hdr_path(destination));
    if let Some(path) = &second {
        ensure!(
            !path.try_exists()?,
            tr!(file_exists_at_path, path.display())
        );
    }
    let (width, height) = match &target {
        Input::Desktop(target) => {
            let [_, _, w, h] = target.bounds()?;
            (w as u32, h as u32)
        }
        Input::Scene(frames) => frames.dimensions(),
    };
    let scale = Scale::with_density(
        FrameGeometry {
            width,
            height,
            format: PixelFormat::Rgba8,
        },
        options.output_scale,
        options.divisor,
        !animated,
    )?;
    let geometry = scale.output;
    let tracks = options.tracks();
    let staging = tempfile::Builder::new()
        .prefix(".record-")
        .tempdir_in(directory)?;
    let hdr_path = staging
        .path()
        .join(if animated { "hdr.png" } else { "hdr.mp4" });
    let sdr_path = staging
        .path()
        .join(if animated { "sdr.anim" } else { "sdr.mp4" });
    let writer = |path: &Path, codec| {
        platform::Mp4Writer::create_tracks_with_quality(
            path,
            VideoProfile {
                width: geometry.width,
                height: geometry.height,
                fps: options.fps,
                container: VideoContainer::Mp4,
                codec,
                audio: (tracks > 0).then_some(AudioCodec::Aac),
            },
            tracks,
            options.quality,
        )
    };
    let mut writers = if let Format::Animation(kind) = format {
        Writers::Animation {
            hdr: stream::Queue::hdr(staging.path(), geometry, control.shared.clone())?,
            sdr: paired
                .then(|| {
                    stream::Queue::new(
                        staging.path(),
                        Some(kind),
                        geometry,
                        options,
                        control.shared.clone(),
                    )
                })
                .transpose()?,
        }
    } else {
        Writers::Video {
            hdr: writer(&hdr_path, VideoCodec::Hevc)?,
            sdr: paired
                .then(|| writer(&sdr_path, VideoCodec::H264))
                .transpose()?,
        }
    };
    let open = if animated {
        HdrLiveSource::open_animation
    } else {
        HdrLiveSource::open
    };
    let tone = paired.then_some(options.tone_map);
    let mut source = match target {
        Input::Desktop(target) => Source::Desktop(open(
            target,
            options.fps,
            scale.visible.width,
            scale.visible.height,
            tone,
        )?),
        Input::Scene(frames) => Source::Scene {
            frames,
            rgba: Vec::new(),
            renderer: desktop::HdrRenderer::new(
                width,
                height,
                scale.visible.width,
                scale.visible.height,
                tone,
                animated,
            )?,
        },
    };
    let mut overlays = Overlays::new(options, input, (width, height), &scale);
    let mut layer = Vec::new();
    let mut current = desktop::HdrFrame::default();
    let wait = Instant::now();
    while !source.capture(Duration::ZERO, Duration::from_millis(80))? {
        control.shared.check_cancel()?;
        ensure!(
            wait.elapsed() < Duration::from_secs(3),
            tr!(hdr_capture_no_frame)
        );
    }
    let mut stats = Report {
        paired,
        captured: 1,
        ..Default::default()
    };
    let mut end = 0;
    let mut clock = Clock::new(options);
    control.record_segments(&mut stats, |control, stats| {
        overlays.prepare(&control.shared, end)?;
        if end == 0 && (options.camera.enabled || overlays.paints_input()) {
            source.prepare_overlay()?;
        }
        let mut audio = Audio::open(options, end, &control.shared)?;
        let started = control.start_time()?;
        audio.reset()?;
        clock.resume(started);
        overlays.set_tracks(control.shared.input_tracks());
        let mut redraw = true;
        let mut pending = true;
        let stop = loop {
            let tick = control.tick(&mut clock)?;
            let fresh = tick.start != 0
                && source.capture(Duration::from_nanos(tick.start), Duration::ZERO)?;
            let origin = || source.desktop_origin();
            let changed = overlays.advance(&control.shared, &scale, tick.start, origin)?;
            if fresh {
                stats.captured += 1;
            }
            redraw |= changed;
            pending |= fresh || redraw;
            let submit = !animated || pending;
            let ready = submit && writers.ready()?;
            if !submit {
                stats.repeated += 1;
            } else if !ready {
                stats.missed += 1;
            } else if redraw {
                // Compose once in straight-alpha sRGB. The GPU blends the
                // same layer into both outputs before chroma subsampling.
                if overlays.is_empty() && !overlays.paints_cursor() {
                    source.render(None, &mut current)?;
                } else {
                    layer.clear();
                    layer.resize(geometry.byte_len()?, 0);
                    overlays.composite(&mut layer, &scale, &control.shared, origin, |pixels| {
                        pixels.fill(0);
                        Ok(())
                    })?;
                    overlays.with_cursor(
                        &mut layer,
                        (geometry.width, geometry.height),
                        false,
                        |pixels| source.render(Some(pixels), &mut current),
                    )?;
                }
            } else if pending {
                source.render_cached(&mut current)?;
            } else {
                stats.repeated += 1;
            }
            if ready {
                writers.write(&mut current, geometry, &tick, &mut audio)?;
                stats.frames += 1;
                redraw = false;
                pending = false;
            }
            end = tick.end;
            stats.duration_ms = end / MS;
            stats.missed += tick.missed;
            control.shared.update(*stats);
            if tick.stop || tick.pause {
                break tick.stop;
            }
        };
        if !stop {
            overlays.pause();
        }
        Ok(stop)
    })?;
    drop(layer);
    drop(current);
    drop(source);
    overlays.finish(&control.shared);
    stats.finalizing = true;
    control.shared.update(stats);
    control.shared.check_cancel()?;
    writers.finish(stats.duration_ms, &hdr_path, &sdr_path)?;
    control.shared.check_cancel()?;
    stats.disk_bytes = std::fs::metadata(&hdr_path)?.len();
    let publish = |from: PathBuf, to: &Path| -> Result<()> {
        TempPath::try_from_path(from)?
            .persist_noclobber(to)
            .map_err(|e| e.error)?;
        Ok(())
    };
    if let Some(second) = second {
        stats.disk_bytes += std::fs::metadata(&sdr_path)?.len();
        publish(hdr_path, &second)?;
        if let Err(err) = publish(sdr_path, destination) {
            let _ = std::fs::remove_file(&second);
            return Err(err);
        }
    } else {
        publish(hdr_path, destination)?;
    }
    stats.finalizing = false;
    control.shared.update(stats);
    Ok(stats)
}
